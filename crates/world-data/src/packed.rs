//! `world_areas.pack`: the finished answer of [`load_cell`] and [`load_large_references`] for every
//! cell, side by side in one mapped file.
//!
//! A header, the packed cells, then two sorted lists: where each cell is, and in which cell each
//! reference is. Finding a cell or a reference is a binary search in memory; nothing is parsed when
//! the file is opened. All numbers are little-endian.

use crate::{
    areas::{CellKey, CellPayload, LargeReferenceRows, NoExteriorCell, ReferenceRow},
    database::{ReferenceQuery, WorldDatabaseFeatures, load_cell, load_large_references},
};
use color_eyre::{
    Result,
    eyre::{WrapErr, ensure},
};
use memmap2::Mmap;
use rkyv::{rancor::Error, util::AlignedVec};
use rusqlite::Connection;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
};

/// The name of the file beside the database.
pub const FILE_NAME: &str = "world_areas.pack";

const MAGIC: [u8; 8] = *b"MCAREAS\0";
/// Raise this with every change of the layout, of [`ReferenceRow`], or of how a row is made.
const VERSION: u32 = 3;
/// Magic, version, the source stamp, the start and length of the two lists, the sample of the source,
/// and the sum of the lists. A multiple of 16, so that the first area is aligned.
const HEADER: usize = 80;
const AREA_ENTRY: usize = 32;
const REFERENCE_ENTRY: usize = 12;

const EXTERIOR: u32 = 0;
const INTERIOR: u32 = 1;
const LARGE: u32 = 2;

/// A cell as the file holds it.
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
struct Area {
    cell_id: u32,
    land_hide_flags: u8,
    authors_land: bool,
    /// Rows that belong here and could not be read. Only the large references count them.
    missing: u32,
    references: Vec<ReferenceRow>,
}

type Key = (u32, u32, i32, i32);

/// A sum of the lists. A damaged key would otherwise look like a place that does not exist.
fn sum(lists: &[u8]) -> u64 {
    lists.chunks(8).fold(0xcbf2_9ce4_8422_2325, |sum, part| {
        let mut word = [0; 8];
        word[..part.len()].copy_from_slice(part);
        (sum ^ u64::from_le_bytes(word))
            .wrapping_mul(0x100_0000_01b3)
            .rotate_left(29)
    })
}

fn key_of(key: CellKey) -> Key {
    match key {
        CellKey::Exterior {
            worldspace_id,
            grid_x,
            grid_y,
        } => (EXTERIOR, worldspace_id, grid_x, grid_y),
        CellKey::Interior(cell) => (INTERIOR, cell, 0, 0),
    }
}

/// What tells one database from another: its length, SQLite's count of changes, and a sum over pages
/// spread through the file, because two databases can agree in the first two. A copy keeps them all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) length: u64,
    pub(crate) changes: u32,
    pub(crate) sample: u64,
}

/// The pages that a stamp reads. A small database is read whole.
const SAMPLED_PAGES: u64 = 64;
const PAGE: usize = 4096;

impl Stamp {
    pub(crate) fn of(database: &Path) -> Result<Self> {
        let mut file = File::open(database)?;
        let mut header = [0; 28];
        file.read_exact(&mut header)
            .wrap_err("the database has no header")?;
        let length = file.metadata()?.len();
        let pages = length.div_ceil(PAGE as u64);
        let mut sample = 0xcbf2_9ce4_8422_2325_u64;
        let mut page = Vec::with_capacity(PAGE);
        for number in 0..pages.min(SAMPLED_PAGES) {
            let place = number * pages / pages.min(SAMPLED_PAGES);
            file.seek(SeekFrom::Start(place * PAGE as u64))?;
            page.clear();
            Read::by_ref(&mut file)
                .take(PAGE as u64)
                .read_to_end(&mut page)?;
            // FNV-1a.
            for byte in &page {
                sample = (sample ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
            }
        }
        Ok(Self {
            length,
            changes: u32::from_be_bytes([header[24], header[25], header[26], header[27]]),
            sample,
        })
    }
}

/// How much [`write`] packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packed {
    pub cells: usize,
    pub references: usize,
    pub bytes: u64,
}

/// Packs `database` into `path`, which appears under its name only when it is complete.
pub fn write(database: &Path, path: &Path) -> Result<Packed> {
    let connection = shared::database::open_read_only(database)?;
    let stamp = Stamp::of(database)?;
    let mut query = ReferenceQuery::for_connection(&connection, WorldDatabaseFeatures::default())?;
    let partial = path.with_extension("partial");
    let mut file = BufWriter::with_capacity(1 << 20, File::create(&partial)?);
    file.write_all(&[0; HEADER])?;
    let mut at = HEADER as u64;
    let mut areas: Vec<(Key, u64, u64)> = Vec::new();
    let mut places: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    let mut put = |key: Key, area: &Area| -> Result<()> {
        let bytes = rkyv::to_bytes::<Error>(area)?;
        file.write_all(&bytes)?;
        let padding = bytes.len().next_multiple_of(16) - bytes.len();
        file.write_all(&[0; 16][..padding])?;
        areas.push((key, at, bytes.len() as u64));
        at += (bytes.len() + padding) as u64;
        Ok(())
    };
    let cells = cell_keys(&connection)?;
    for (number, &key) in cells.iter().enumerate() {
        let payload = load_cell(&connection, &mut query, 0, key)
            .wrap_err_with(|| format!("cannot pack {key:?}"))?;
        for (row, reference) in payload.references.iter().enumerate() {
            places
                .entry(reference.form_id)
                .or_insert((u32::try_from(number)?, u32::try_from(row)?));
        }
        put(
            key_of(key),
            &Area {
                cell_id: payload.cell_id,
                land_hide_flags: payload.land_hide_flags,
                authors_land: payload.authors_land,
                missing: 0,
                references: payload.references,
            },
        )?;
    }
    for (worldspace_id, grid_x, grid_y) in large_buckets(&connection)? {
        let key = CellKey::Exterior {
            worldspace_id,
            grid_x,
            grid_y,
        };
        let rows = load_large_references(&connection, &mut query, key, 0)?;
        put(
            (LARGE, worldspace_id, grid_x, grid_y),
            &Area {
                cell_id: 0,
                land_hide_flags: 0,
                authors_land: false,
                missing: u32::try_from(rows.missing)?,
                references: rows.references,
            },
        )?;
    }
    // The references name cells by their place in the sorted list.
    let mut order: Vec<usize> = (0..areas.len()).collect();
    order.sort_by_key(|&number| areas[number].0);
    let mut sorted_place = vec![0_u32; areas.len()];
    for (place, &number) in order.iter().enumerate() {
        sorted_place[number] = u32::try_from(place)?;
    }
    let areas_at = at;
    let mut lists = Vec::with_capacity(areas.len() * AREA_ENTRY + places.len() * REFERENCE_ENTRY);
    for number in order {
        let ((kind, id, x, y), start, length) = areas[number];
        for value in [kind, id, x.cast_unsigned(), y.cast_unsigned()] {
            lists.extend(value.to_le_bytes());
        }
        lists.extend(start.to_le_bytes());
        lists.extend(length.to_le_bytes());
    }
    let references_at = areas_at + (areas.len() * AREA_ENTRY) as u64;
    for (id, (number, row)) in &places {
        for value in [*id, sorted_place[*number as usize], *row] {
            lists.extend(value.to_le_bytes());
        }
    }
    file.write_all(&lists)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&MAGIC)?;
    file.write_all(&VERSION.to_le_bytes())?;
    file.write_all(&stamp.changes.to_le_bytes())?;
    for value in [
        stamp.length,
        areas_at,
        areas.len() as u64,
        references_at,
        places.len() as u64,
        stamp.sample,
        sum(&lists),
    ] {
        file.write_all(&value.to_le_bytes())?;
    }
    file.into_inner()
        .map_err(std::io::IntoInnerError::into_error)?
        .sync_all()?;
    ensure!(
        Stamp::of(database)? == stamp,
        "the database changed while it was packed"
    );
    std::fs::rename(&partial, path)?;
    Ok(Packed {
        cells: cells.len(),
        references: places.len(),
        bytes: std::fs::metadata(path)?.len(),
    })
}

/// Every key that the game can ask for: one for each exterior square, and every other cell, also one
/// that only its references name.
pub fn cell_keys(connection: &Connection) -> Result<Vec<CellKey>> {
    let mut statement = connection.prepare(
        "SELECT DISTINCT worldspace_id,grid_x,grid_y,NULL FROM cells
         WHERE worldspace_id IS NOT NULL AND grid_x IS NOT NULL AND grid_y IS NOT NULL
         UNION ALL SELECT NULL,NULL,NULL,id FROM cells
         WHERE worldspace_id IS NULL OR grid_x IS NULL OR grid_y IS NULL
         UNION ALL SELECT DISTINCT NULL,NULL,NULL,r.cell_id FROM \"references\" r
         WHERE r.cell_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM cells c WHERE c.id=r.cell_id)",
    )?;
    let keys = statement
        .query_map([], |row| {
            Ok(match row.get::<_, Option<u32>>(3)? {
                Some(cell) => CellKey::Interior(cell),
                None => CellKey::Exterior {
                    worldspace_id: row.get(0)?,
                    grid_x: row.get(1)?,
                    grid_y: row.get(2)?,
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(keys)
}

/// The squares that have large references. A database from before them has none.
pub fn large_buckets(connection: &Connection) -> Result<Vec<(u32, i32, i32)>> {
    let present: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='large_references')",
        [],
        |row| row.get(0),
    )?;
    if !present {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare(
        "SELECT DISTINCT worldspace_id,grid_x,grid_y FROM large_references
         WHERE typeof(worldspace_id)='integer' AND typeof(grid_x)='integer' AND typeof(grid_y)='integer'",
    )?;
    let buckets = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(buckets)
}

/// The mapped file.
#[derive(Debug)]
pub struct Areas {
    map: Mmap,
    areas: (usize, usize),
    references: (usize, usize),
}

pub(crate) fn array<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    let mut value = [0; N];
    value.copy_from_slice(&bytes[at..at + N]);
    value
}

impl Areas {
    /// Maps the file beside `database`. Fails when it was packed from another database.
    pub fn open(database: &Path) -> Result<Self> {
        Self::open_file(&database.with_file_name(FILE_NAME), database)
    }

    /// Maps the file at `path`, which must be packed from `database`.
    pub fn open_file(path: &Path, database: &Path) -> Result<Self> {
        let file = File::open(path).wrap_err_with(|| format!("cannot open {}", path.display()))?;
        // SAFETY: the converter moves the finished file into place and never writes to it again.
        let map = unsafe { Mmap::map(&file) }?;
        ensure!(map.len() >= HEADER && map[..8] == MAGIC, "no packed areas");
        let version = u32::from_le_bytes(array(&map, 8));
        ensure!(
            version == VERSION,
            "packed areas of version {version}, and this program reads {VERSION}"
        );
        let number = |at| -> Result<usize> { Ok(u64::from_le_bytes(array(&map, at)).try_into()?) };
        let stamp = Stamp {
            changes: u32::from_le_bytes(array(&map, 12)),
            length: u64::from_le_bytes(array(&map, 16)),
            sample: u64::from_le_bytes(array(&map, 56)),
        };
        ensure!(
            stamp == Stamp::of(database)?,
            "the areas were packed from another database"
        );
        let (areas, references) = ((number(24)?, number(32)?), (number(40)?, number(48)?));
        for ((start, count), size) in [(areas, AREA_ENTRY), (references, REFERENCE_ENTRY)] {
            let end = count
                .checked_mul(size)
                .and_then(|length| length.checked_add(start));
            ensure!(
                end.is_some_and(|end| end <= map.len()),
                "the packed areas are cut short"
            );
        }
        // A smaller count would hide areas, and the sum covers only what lies between the ends.
        ensure!(
            areas.0 + areas.1 * AREA_ENTRY == references.0,
            "the lists of the packed areas are damaged"
        );
        let lists = areas.0..references.0 + references.1 * REFERENCE_ENTRY;
        ensure!(
            map.get(lists).map(sum) == Some(u64::from_le_bytes(array(&map, 64))),
            "the lists of the packed areas are damaged"
        );
        Ok(Self {
            map,
            areas,
            references,
        })
    }

    pub fn cell_count(&self) -> usize {
        self.areas.1
    }

    fn u32_at(&self, at: usize) -> u32 {
        u32::from_le_bytes(array(&self.map, at))
    }

    fn area_key(&self, place: usize) -> Key {
        let at = self.areas.0 + place * AREA_ENTRY;
        (
            self.u32_at(at),
            self.u32_at(at + 4),
            self.u32_at(at + 8).cast_signed(),
            self.u32_at(at + 12).cast_signed(),
        )
    }

    fn find(&self, key: Key) -> Option<usize> {
        let place = first_not_before(self.areas.1, |place| self.area_key(place) < key);
        (place < self.areas.1 && self.area_key(place) == key).then_some(place)
    }

    fn area(&self, place: usize) -> Result<Area> {
        let at = self.areas.0 + place * AREA_ENTRY;
        let start = usize::try_from(u64::from_le_bytes(array(&self.map, at + 16)))?;
        let length = usize::try_from(u64::from_le_bytes(array(&self.map, at + 24)))?;
        let bytes = start
            .checked_add(length)
            .and_then(|end| self.map.get(start..end))
            .ok_or_else(|| color_eyre::eyre::eyre!("a packed area reaches outside the file"))?;
        // The file keeps every area on a multiple of 16, and a mapping starts on a page.
        if bytes.as_ptr().align_offset(16) == 0 {
            return Ok(rkyv::from_bytes::<Area, Error>(bytes)?);
        }
        let mut aligned = AlignedVec::<16>::with_capacity(bytes.len());
        aligned.extend_from_slice(bytes);
        Ok(rkyv::from_bytes::<Area, Error>(&aligned)?)
    }

    /// The same answer as [`load_cell`], except that an interior cell which is not one is an error.
    pub fn cell(
        &self,
        features: WorldDatabaseFeatures,
        generation: u64,
        key: CellKey,
    ) -> Result<CellPayload> {
        let area = match (self.find(key_of(key)), key) {
            (Some(place), _) => self.area(place)?,
            (
                None,
                CellKey::Exterior {
                    worldspace_id,
                    grid_x,
                    grid_y,
                },
            ) => {
                return Err(NoExteriorCell {
                    worldspace_id,
                    grid_x,
                    grid_y,
                }
                .into());
            }
            (None, CellKey::Interior(cell_id)) => {
                color_eyre::eyre::bail!("no interior cell {cell_id:08X} in the packed areas")
            }
        };
        Ok(CellPayload {
            generation,
            key,
            cell_id: area.cell_id,
            references: with_features(area.references, features),
            land_hide_flags: area.land_hide_flags,
            authors_land: area.authors_land,
            for_looks: Default::default(),
        })
    }

    /// The same answer as [`load_large_references`].
    pub fn large_references(
        &self,
        features: WorldDatabaseFeatures,
        key: CellKey,
        omissions: usize,
    ) -> Result<LargeReferenceRows> {
        let CellKey::Exterior {
            worldspace_id,
            grid_x,
            grid_y,
        } = key
        else {
            color_eyre::eyre::bail!("large-reference request for interior {key:?}");
        };
        let Some(place) = self.find((LARGE, worldspace_id, grid_x, grid_y)) else {
            return Ok(LargeReferenceRows {
                references: Vec::new(),
                missing: omissions,
            });
        };
        let area = self.area(place)?;
        Ok(LargeReferenceRows {
            missing: omissions.saturating_add(area.missing as usize),
            references: with_features(area.references, features),
        })
    }

    /// One placed reference by its FormID.
    pub fn reference(&self, id: u32) -> Result<Option<ReferenceRow>> {
        let (start, count) = self.references;
        let id_at = |place: usize| self.u32_at(start + place * REFERENCE_ENTRY);
        let place = first_not_before(count, |place| id_at(place) < id);
        if place == count || id_at(place) != id {
            return Ok(None);
        }
        let at = start + place * REFERENCE_ENTRY;
        let (area, row) = (self.u32_at(at + 4) as usize, self.u32_at(at + 8) as usize);
        ensure!(area < self.areas.1, "a reference in no packed area");
        let references = self.area(area)?.references;
        Ok(references.into_iter().nth(row))
    }
}

/// A pack whose extension declaration is not usable has no load doors, whatever its tables say.
fn with_features(
    mut references: Vec<ReferenceRow>,
    features: WorldDatabaseFeatures,
) -> Vec<ReferenceRow> {
    if !features.reads_doors() {
        for reference in &mut references {
            reference.door = None;
        }
    }
    references
}

/// The first of `count` places that does not pass `before`.
pub(crate) fn first_not_before(count: usize, before: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (0, count);
    while low < high {
        let middle = low + (high - low) / 2;
        if before(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORLD: u32 = 60;
    const HERE: CellKey = CellKey::Exterior {
        worldspace_id: WORLD,
        grid_x: 2,
        grid_y: -3,
    };

    /// One outdoor square with a tree and a load door, and an inside cell with a chair.
    fn database(folder: &Path) -> std::path::PathBuf {
        let path = folder.join("skyrim_world.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE cells (id INTEGER PRIMARY KEY, worldspace_id INTEGER, grid_x INTEGER,
                    grid_y INTEGER);
                 CREATE TABLE land (cell_id INTEGER);
                 CREATE TABLE \"references\" (id INTEGER PRIMARY KEY, cell_id INTEGER, base_form_id INTEGER,
                    pos_x REAL, pos_y REAL, pos_z REAL, rot_x REAL, rot_y REAL, rot_z REAL, scale REAL);
                 CREATE TABLE statics (id INTEGER PRIMARY KEY, model_path TEXT, flags INTEGER,
                    bounds_min_x REAL, bounds_min_y REAL, bounds_min_z REAL,
                    bounds_max_x REAL, bounds_max_y REAL, bounds_max_z REAL, bounds_valid INTEGER);
                 CREATE TABLE door_links (ref_id INTEGER, destination_ref_id INTEGER,
                    destination_cell_id INTEGER, destination_worldspace_id INTEGER,
                    pos_x REAL, pos_y REAL, pos_z REAL, rot_x REAL, rot_y REAL, rot_z REAL);
                 CREATE VIRTUAL TABLE exterior_spatial USING rtree(id,minX,maxX,minY,maxY,minZ,maxZ,
                    +cell_id,+worldspace_id);
                 INSERT INTO cells VALUES (10, 60, 2, -3), (99, NULL, NULL, NULL);
                 INSERT INTO statics VALUES (5, 'meshes/tree.glb', 0, -1, -1, 0, 1, 1, 9, 1);
                 INSERT INTO \"references\" VALUES (30, 10, 5, 8200, -12200, 50, 0, 0, 1.5, 1),
                    (31, 10, 6, 8300, -12100, 50, 0, 0, 0, 2), (4000000000, 99, 5, 1, 2, 3, 0, 0, 0, 1);
                 INSERT INTO exterior_spatial VALUES (30,8200,8200,-12200,-12200,50,50,10,60),
                    (31,8300,8300,-12100,-12100,50,50,10,60);
                 INSERT INTO door_links VALUES (31, 77, 99, NULL, 1, 2, 3, 0, 0, 0);",
            )
            .unwrap();
        path
    }

    #[test]
    fn cells_and_references_are_found_by_their_keys() {
        let folder = tempfile::tempdir().unwrap();
        let path = database(folder.path());
        let packed = write(&path, &folder.path().join(FILE_NAME)).unwrap();
        assert_eq!((packed.cells, packed.references), (2, 3));
        let areas = Areas::open(&path).unwrap();
        let features = WorldDatabaseFeatures::default();
        let here = areas.cell(features, 7, HERE).unwrap();
        assert_eq!((here.generation, here.cell_id), (7, 10));
        let ids: Vec<_> = here.references.iter().map(|row| row.form_id).collect();
        assert_eq!(ids, [30, 31]);
        assert_eq!(
            here.references[0].model_path.as_deref(),
            Some("meshes/tree.glb")
        );
        assert_eq!(
            here.references[1].door.as_ref().unwrap().destination_ref_id,
            77
        );
        let no_doors = WorldDatabaseFeatures {
            door_links: crate::database::DoorLinksAccess::Disabled,
        };
        let here = areas.cell(no_doors, 7, HERE).unwrap();
        assert!(here.references.iter().all(|row| row.door.is_none()));

        let chair = areas.reference(4_000_000_000).unwrap().unwrap();
        assert_eq!((chair.cell_id, chair.position), (99, [1.0, 2.0, 3.0]));
        assert!(areas.reference(29).unwrap().is_none());
        assert!(areas.reference(u32::MAX).unwrap().is_none());
        // A square past the edge of the world is not an empty one.
        let nowhere = CellKey::Exterior {
            worldspace_id: WORLD,
            grid_x: 3,
            grid_y: -3,
        };
        let error = areas.cell(features, 7, nowhere).unwrap_err();
        assert!(error.downcast_ref::<NoExteriorCell>().is_some());
        // An exterior cell is not an interior one.
        assert!(areas.cell(features, 7, CellKey::Interior(10)).is_err());
    }

    #[test]
    fn a_file_of_another_database_or_a_cut_one_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = database(folder.path());
        let file = folder.path().join(FILE_NAME);
        assert!(Areas::open(&path).is_err());
        write(&path, &file).unwrap();
        assert!(Areas::open(&path).is_ok());
        let whole = std::fs::read(&file).unwrap();
        std::fs::write(&file, &whole[..whole.len() - 4]).unwrap();
        assert!(Areas::open(&path).is_err());
        let mut damaged = whole.clone();
        let areas_at = u64::from_le_bytes(array(&whole, 24)) as usize;
        damaged[areas_at + 4] ^= 1;
        let mut no_areas = whole.clone();
        no_areas[32] = 0;
        for damaged in [damaged, no_areas] {
            std::fs::write(&file, &damaged).unwrap();
            let error = Areas::open(&path).unwrap_err().to_string();
            assert!(error.contains("damaged"), "{error}");
        }
        std::fs::write(&file, &whole).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute("UPDATE \"references\" SET scale = 3 WHERE id = 30", [])
            .unwrap();
        let error = Areas::open(&path).unwrap_err().to_string();
        assert!(error.contains("another database"), "{error}");
    }
}
