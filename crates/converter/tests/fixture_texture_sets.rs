//! Synthetic physical TXST slots exercised through the real exporter.

use converter::esm::EsmParser;
use dummy_content::esm;
use std::{fs, path::Path};

const TEXTURE_SET_ID: u32 = 0x0000_0809;
const SLOT_PATHS: [&str; 8] = [
    "textures/txst_slot_00.dds",
    "textures/txst_slot_01.dds",
    "textures/txst_slot_02.dds",
    "textures/txst_slot_03.dds",
    "textures/txst_slot_04.dds",
    "textures/txst_slot_05.dds",
    "textures/txst_slot_06.dds",
    "textures/txst_slot_07.dds",
];

/// Appends a distinct TXST record whose FormID cannot alias the generated one.
fn append_texture_set(plugin: &Path, slots: [Option<&str>; 8]) {
    let mut bytes = fs::read(plugin).unwrap();
    bytes.extend(esm::texture_set(TEXTURE_SET_ID, slots).unwrap());
    fs::write(plugin, bytes).unwrap();
}

/// Every TX00-TX07 path must reach its own column, including unchanged slots.
#[test]
fn texture_set_physical_slots_reach_the_correct_database_columns() {
    let directory = tempfile::tempdir().unwrap();
    let plugin = directory.path().join("Skyrim.esm");
    fs::write(
        &plugin,
        esm::plugin(&esm::Plugin {
            author: "Mudcrab texture-set regression",
            worldspace: "GeneratedWorld",
            cells: &[esm::Cell {
                grid_x: 0,
                grid_y: 0,
            }],
            model_path: "meshes/generated.nif",
            diffuse: "textures/generated_color.dds",
            normal_texture: "textures/generated_normal.dds",
        })
        .unwrap(),
    )
    .unwrap();
    append_texture_set(&plugin, SLOT_PATHS.map(Some));
    let database = directory.path().join("skyrim_world.db");
    EsmParser::convert_plugins(&[plugin], &database).unwrap();
    let connection = rusqlite::Connection::open(database).unwrap();
    for (column, physical_slot) in [
        ("diffuse_path", 0),
        ("normal_path", 1),
        ("mask_path", 2),
        ("glow_path", 3),
        ("height_path", 4),
        ("environment_path", 5),
        ("specular_path", 7),
        ("detail_path", 6),
    ] {
        let stored: String = connection
            .query_row(
                &format!("SELECT {column} FROM texture_sets WHERE id=?1"),
                [TEXTURE_SET_ID],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, SLOT_PATHS[physical_slot], "{column}");
    }
}
