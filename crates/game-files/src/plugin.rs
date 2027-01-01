//! Reads records straight from Skyrim's plugins, for what the converted data does not hold.

use color_eyre::eyre::{Result, WrapErr, bail, ensure, eyre};
use flate2::read::ZlibDecoder;
use memmap2::Mmap;
use shared::plugin_selection::normalize_plugin_name;
use std::{borrow::Cow, collections::HashMap, fs::File, io::Read, path::Path};

const HEADER: usize = 24;
const LIGHT: u32 = 0x200;
const DELETED: u32 = 0x20;
const COMPRESSED: u32 = 0x4_0000;

pub type Kind = [u8; 4];

struct Plugin {
    name: String,
    map: Mmap,
    /// What the first byte of a form ID in this file stands for. The last one is the file itself.
    spaces: Vec<Space>,
}

/// Where the form IDs of a plugin start in the load order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Space {
    Full(u32),
    Light(u32),
}

/// The plugins of a game, mapped for reading.
pub struct Plugins(Vec<Plugin>);

/// A record as the last plugin that has it leaves it.
#[derive(Clone, Copy)]
pub struct Record<'a> {
    pub kind: Kind,
    pub id: u32,
    flags: u32,
    body: &'a [u8],
    plugin: &'a Plugin,
}

impl Plugins {
    /// `names` is the load order.
    pub fn open(data: &Path, names: &[String]) -> Result<Self> {
        let mut plugins = Vec::with_capacity(names.len());
        let mut spaces = HashMap::new();
        let (mut full, mut light) = (0, 0);
        for name in names {
            let plugin = Plugin::open(data, name, &mut spaces, &mut full, &mut light);
            plugins.push(plugin.wrap_err_with(|| format!("reading {name}"))?);
        }
        Ok(Self(plugins))
    }

    /// Every record of these kinds that is not deleted, by its form ID in the load order.
    pub fn records(&self, kinds: &[Kind]) -> Result<HashMap<u32, Record<'_>>> {
        let mut found = HashMap::new();
        for plugin in &self.0 {
            plugin
                .walk(
                    HEADER + plugin.header_size()?,
                    plugin.map.len(),
                    0,
                    kinds,
                    &mut found,
                )
                .wrap_err_with(|| format!("reading {}", plugin.name))?;
        }
        found.retain(|_, record| record.flags & DELETED == 0);
        Ok(found)
    }
}

impl Plugin {
    fn open(
        data: &Path,
        name: &str,
        spaces: &mut HashMap<String, Space>,
        full: &mut u32,
        light: &mut u32,
    ) -> Result<Self> {
        let file = File::open(data.join(name))?;
        // SAFETY: a read-only mapping of a file that this process does not write. Another program
        // that shortens it meanwhile would end the game; the converter accepts the same.
        let map = unsafe { Mmap::map(&file)? };
        ensure!(
            map.len() >= HEADER && map.starts_with(b"TES4"),
            "it is no plugin"
        );
        let mut plugin = Self {
            name: name.to_owned(),
            map,
            spaces: Vec::new(),
        };
        let key = normalize_plugin_name(name);
        let flags = number(&plugin.map, 8)?;
        let (space, count) = if flags & LIGHT != 0 || key.ends_with(".esl") {
            (Space::Light(*light), light)
        } else {
            (Space::Full(*full), full)
        };
        *count += 1;
        let head = plugin.map.get(HEADER..HEADER + plugin.header_size()?);
        let head = head.ok_or_else(|| eyre!("it ends in its header"))?;
        for field in fields(head) {
            let (kind, master) = field?;
            if &kind == b"MAST" {
                let end = master
                    .iter()
                    .position(|byte| *byte == 0)
                    .unwrap_or(master.len());
                let master = String::from_utf8_lossy(&master[..end]);
                let master_space = spaces.get(&normalize_plugin_name(&master));
                let missing = || eyre!("it needs {master}, which is not loaded before it");
                plugin.spaces.push(*master_space.ok_or_else(missing)?);
            }
        }
        plugin.spaces.push(space);
        spaces.insert(key, space);
        Ok(plugin)
    }

    fn header_size(&self) -> Result<usize> {
        Ok(number(&self.map, 4)? as usize)
    }

    fn form(&self, id: u32) -> u32 {
        // Anything beyond the masters belongs to the file itself.
        let at = ((id >> 24) as usize).min(self.spaces.len() - 1);
        match self.spaces[at] {
            Space::Full(slot) => slot << 24 | id & 0xff_ffff,
            Space::Light(slot) => 0xfe00_0000 | slot << 12 | id & 0xfff,
        }
    }

    /// Groups lie in groups: a worldspace holds blocks, which hold cells, which hold their things.
    fn walk<'a>(
        &'a self,
        mut at: usize,
        end: usize,
        depth: usize,
        kinds: &[Kind],
        found: &mut HashMap<u32, Record<'a>>,
    ) -> Result<()> {
        ensure!(depth < 16, "its groups are nested too deeply");
        while at < end {
            ensure!(end - at >= HEADER, "it or a group ends in a header");
            let head = self
                .map
                .get(at..at + HEADER)
                .ok_or_else(|| eyre!("it ends in a header"))?;
            let kind = [head[0], head[1], head[2], head[3]];
            let size = number(head, 4)? as usize;
            if &kind == b"GRUP" {
                ensure!(
                    size >= HEADER && size <= end - at,
                    "a group is {size} bytes long"
                );
                // Only the groups at the top are named after the kind of their records.
                let wanted = number(head, 12)? != 0
                    || matches!(&head[8..12], b"CELL" | b"WRLD") && in_cells(kinds)
                    || kinds.iter().any(|kind| *kind == head[8..12]);
                if wanted {
                    self.walk(at + HEADER, at + size, depth + 1, kinds, found)?;
                }
                at += size;
                continue;
            }
            ensure!(size <= end - at - HEADER, "a record is {size} bytes long");
            if kinds.contains(&kind) {
                let id = self.form(number(head, 12)?);
                let body = &self.map[at + HEADER..at + HEADER + size];
                let flags = number(head, 8)?;
                found.insert(
                    id,
                    Record {
                        kind,
                        id,
                        flags,
                        body,
                        plugin: self,
                    },
                );
            }
            at += HEADER + size;
        }
        Ok(())
    }
}

/// The only kind in the groups of cells that anybody asks for.
fn in_cells(kinds: &[Kind]) -> bool {
    kinds.contains(b"NAVM")
}

impl<'a> Record<'a> {
    /// The fields of the record, unpacked where the plugin has them packed.
    pub fn body(&self) -> Result<Cow<'a, [u8]>> {
        if self.flags & COMPRESSED == 0 {
            return Ok(Cow::Borrowed(self.body));
        }
        let size = number(self.body, 0)? as usize;
        ensure!(
            size <= 1 << 28,
            "the record {:08X} unpacks to {size} bytes",
            self.id
        );
        let mut body = Vec::with_capacity(size);
        ZlibDecoder::new(&self.body[4..])
            .take(size as u64 + 1)
            .read_to_end(&mut body)?;
        ensure!(body.len() == size, "the record {:08X} is damaged", self.id);
        Ok(Cow::Owned(body))
    }

    /// The first bytes of the fields, or all of them if there are fewer.
    pub fn start(&self, count: usize) -> Result<Vec<u8>> {
        if self.flags & COMPRESSED == 0 {
            return Ok(self.body[..count.min(self.body.len())].to_vec());
        }
        let packed = self.body.get(4..).ok_or_else(|| eyre!("a record is cut"))?;
        let mut start = Vec::with_capacity(count);
        ZlibDecoder::new(packed)
            .take(count as u64)
            .read_to_end(&mut start)?;
        Ok(start)
    }

    /// A form ID in the record as the whole load order knows it. Zero stays zero.
    pub fn form(&self, id: u32) -> u32 {
        if id == 0 { 0 } else { self.plugin.form(id) }
    }
}

/// The fields of a record: their kind and what they hold.
pub fn fields(body: &[u8]) -> impl Iterator<Item = Result<(Kind, &[u8])>> {
    let mut left = body;
    std::iter::from_fn(move || {
        if left.is_empty() {
            return None;
        }
        let field = next_field(&mut left);
        if field.is_err() {
            left = &[];
        }
        Some(field)
    })
}

fn next_field<'a>(left: &mut &'a [u8]) -> Result<(Kind, &'a [u8])> {
    let mut long = None;
    loop {
        let Some((head, rest)) = left.split_at_checked(6) else {
            bail!("a field has no header");
        };
        let kind = [head[0], head[1], head[2], head[3]];
        let size = long
            .take()
            .unwrap_or(usize::from(u16::from_le_bytes([head[4], head[5]])));
        let Some((value, rest)) = rest.split_at_checked(size) else {
            bail!(
                "the field {} is {size} bytes long",
                String::from_utf8_lossy(&kind)
            );
        };
        *left = rest;
        // The size of a field that is too long for its own header stands in one before it.
        if &kind == b"XXXX" {
            long = Some(number(value, 0)? as usize);
            continue;
        }
        return Ok((kind, value));
    }
}

fn number(bytes: &[u8], at: usize) -> Result<u32> {
    let bytes = bytes
        .get(at..at + 4)
        .ok_or_else(|| eyre!("a number is missing"))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(kind: &Kind, value: &[u8]) -> Vec<u8> {
        [&kind[..], &(value.len() as u16).to_le_bytes(), value].concat()
    }

    fn record(kind: &Kind, flags: u32, id: u32, body: &[u8]) -> Vec<u8> {
        let size = (body.len() as u32).to_le_bytes();
        [
            &kind[..],
            &size,
            &flags.to_le_bytes(),
            &id.to_le_bytes(),
            &[0; 8],
            body,
        ]
        .concat()
    }

    fn group(label: &[u8; 4], kind: u32, body: &[u8]) -> Vec<u8> {
        let size = (body.len() as u32 + 24).to_le_bytes();
        [
            b"GRUP",
            &size[..],
            label,
            &kind.to_le_bytes(),
            &[0; 8],
            body,
        ]
        .concat()
    }

    fn plugins(files: &[(&str, u32, &[&str], Vec<u8>)]) -> Result<Plugins> {
        let directory = tempfile::tempdir()?;
        for (name, flags, masters, body) in files {
            let masters: Vec<_> = masters
                .iter()
                .flat_map(|name| field(b"MAST", format!("{name}\0").as_bytes()))
                .collect();
            let file = [record(b"TES4", *flags, 0, &masters), body.clone()].concat();
            std::fs::write(directory.path().join(name), file)?;
        }
        let names: Vec<_> = files.iter().map(|file| file.0.to_owned()).collect();
        let opened = Plugins::open(directory.path(), &names);
        // The mapped files cannot be deleted while they are open.
        let _ = directory.keep();
        opened
    }

    #[test]
    fn the_last_plugin_wins_and_form_ids_fit_the_load_order() {
        let pack = |id, body: &[u8]| record(b"PACK", 0, id, &field(b"DATA", body));
        let plugins = plugins(&[
            (
                "A.esm",
                0,
                &[],
                group(b"PACK", 0, &[pack(1, b"a"), pack(2, b"b")].concat()),
            ),
            (
                "L.esl",
                0,
                &["A.esm"],
                group(b"PACK", 0, &pack(0x0100_0005, b"l")),
            ),
            (
                "B.esp",
                0,
                &["A.esm", "L.esl"],
                group(
                    b"PACK",
                    0,
                    &[
                        pack(1, b"c"),
                        record(b"PACK", DELETED, 2, &[]),
                        pack(0x0200_0007, b"d"),
                    ]
                    .concat(),
                ),
            ),
        ])
        .unwrap();
        let found = plugins.records(&[*b"PACK"]).unwrap();
        let mut ids: Vec<_> = found.keys().copied().collect();
        ids.sort_unstable();
        assert_eq!(ids, [1, 0x0100_0007, 0xfe00_0005]);
        let body = found[&1].body().unwrap();
        let (kind, value) = fields(&body).next().unwrap().unwrap();
        assert_eq!((&kind, value), (b"DATA", &b"c"[..]));
        assert_eq!(found[&1].form(0x0100_0005), 0xfe00_0005);
        assert_eq!(found[&1].form(0), 0);
    }

    #[test]
    fn records_in_cells_and_packed_ones_are_found() {
        let mut packed = flate2::read::ZlibEncoder::new(&b"long"[..], flate2::Compression::fast());
        let mut body = 4_u32.to_le_bytes().to_vec();
        packed.read_to_end(&mut body).unwrap();
        let mesh = record(b"NAVM", COMPRESSED, 9, &body);
        let cells = group(b"CELL", 0, &group(&[0; 4], 2, &group(&[0; 4], 6, &mesh)));
        let plugins = plugins(&[("A.esm", 0, &[], cells)]).unwrap();
        assert_eq!(
            &*plugins.records(&[*b"NAVM"]).unwrap()[&9].body().unwrap(),
            b"long"
        );
        assert_eq!(
            plugins.records(&[*b"NAVM"]).unwrap()[&9].start(2).unwrap(),
            b"lo"
        );
        assert!(plugins.records(&[*b"PACK"]).unwrap().is_empty());
    }

    #[test]
    fn a_long_field_has_its_size_before_it() {
        let long = vec![7; 70_000];
        let mut body = field(b"XXXX", &70_000_u32.to_le_bytes());
        body.extend(field(b"NVNM", &[]));
        body.extend(&long);
        body.extend(field(b"ONAM", b"x"));
        let fields: Vec<_> = fields(&body).collect::<Result<_>>().unwrap();
        assert_eq!(fields, [(*b"NVNM", &long[..]), (*b"ONAM", b"x")]);
    }

    #[test]
    fn a_missing_master_and_a_cut_file_are_refused() {
        assert!(plugins(&[("B.esp", 0, &["A.esm"], Vec::new())]).is_err());
        let mut body = group(b"PACK", 0, &record(b"PACK", 0, 1, &[1, 2, 3]));
        body.pop();
        let cut = plugins(&[("A.esm", 0, &[], body)]).unwrap();
        assert!(cut.records(&[*b"PACK"]).is_err());
        // A group with a single byte, which must not take its header from what follows.
        let body = [group(b"PACK", 0, b"P"), record(b"PACK", 0, 1, &[])].concat();
        let short = plugins(&[("A.esm", 0, &[], body)]).unwrap();
        assert!(short.records(&[*b"PACK"]).is_err());
    }
}
