# Packed world files

The converter keeps its work in SQLite (`skyrim_world.db`, see the [database schema](db-schema.md)).
At the end it writes what the game reads into files that are mapped into memory. A lookup there is a
binary search over sorted keys, with no statement, no lock and no page cache in between.

| File | Holds | Code |
| --- | --- | --- |
| `world_areas.pack` | The finished references of every cell and of every square with large references, and where each reference is | `crates/world-data/src/packed.rs` |
| `world_records.pack` | Records by id and by type, how references were placed, condition lists, topics and their lines, reference details and links, cells by square, locations and regions of cells, scripts and their properties | `crates/world-data/src/records.rs` |
| `world_tables.pack` | The converted tables, column by column, with the orders in which the game searches them: actors, movement, rooms, weather, water, image spaces, distant land, materials | `crates/world-tables`, opened by `crates/world-data/src/tables.rs` |

## Rules

- **The game contains no SQLite.** `crates/engine/tests/no_sqlite.rs` fails when the crate comes back
  through any dependency. A new reader asks `world_data::tables::open` for a table, or, for a lookup that
  happens all the time, gets a table of its own in `world_records.pack` or another file.
- **Raise `VERSION`** in the module with every change of the layout, a stored type or how a value is
  made. The game refuses a file of another version.
- Each file names the database it was made from (length, SQLite's change counter and a sum over 64 of its pages). After a change of
  the database, `converter pack <converted folder>` makes all three again.
- `converter repair`, `apply-room-placements` and `room-model-bounds-refresh` change the database and make
  the files again themselves.
- A table that the database lacks is absent in the file, and a question about it is an error, not an
  empty answer.
- `LAND` and `NAVM` records are listed without their data. The ground and the paths come from elsewhere.
- Without a usable `world_tables.pack` the engine does not start, and it says which command makes the
  file. Without `world_areas.pack` it starts, and every request for a cell is answered with the error.
  Without `world_records.pack` the systems that need records stay off: conditions, dialogue, quests
  and scripts. Each says so in the log.
- Programs that contain the converter's side pack in memory instead. These are its own tools, the tests,
  and an engine that was built together with the converter. That is why a release builds the engine on its own. `cargo build -p engine` makes the one
  without SQLite.
- A damaged list of areas makes the whole file unusable, so that no place seems to be missing. An area
  that is damaged inside a file is an error for that place. A damaged value among the
  records is an error in the log and an unknown answer: making them all again would stop the game for
  seconds. `converter pack` repairs the file.
- `converter pack` takes the exclusive lock of the folder, so it does not run beside the game, and it
  refuses a registered pack like every other command that writes into one.
- Tests build a small database, and `Records::from_connection` packs it the same way before the code
  under test reads it.

## Looking into the files

`world-inspect` answers questions about cells, references and models. For anything else, query
`skyrim_world.db`, which the files name as their source: it holds the same rows.

`--streaming-fixture` makes a small world for itself, which needs the converter's side of these crates.
It works only in a build with `--features streaming-fixture`.
