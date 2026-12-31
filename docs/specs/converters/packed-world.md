# Packed world files

The converter keeps its work in SQLite (`skyrim_world.db`, see the [database schema](db-schema.md)).
At the end it writes what the game reads into files that are mapped into memory. A lookup there is a
binary search over sorted keys, with no statement, no lock and no page cache in between.

| File | Holds | Code |
| --- | --- | --- |
| `world_areas.pack` | The finished references of every cell and of every square with large references, and where each reference is | `crates/world-data/src/packed.rs` |
| `world_records.pack` | Records by id and by type, how references were placed, condition lists, topics and their lines, reference details and links, cells by square, locations and regions of cells, scripts and their properties | `crates/world-data/src/records.rs` |

## Rules

- **New readers in the engine use a packed file.** When it does not hold what they need, add a table to
  `world_records.pack` or make another file for a hot lookup. Do not add a query to the engine.
- **Raise `VERSION`** in the module with every change of the layout, a stored type or how a value is
  made. The game refuses a file of another version.
- Each file names the database it was made from (length, SQLite's change counter and a sum over 64 of its pages). After a change of
  the database, `converter pack <converted folder>` makes both again.
- A table that the database lacks is absent in the file, and a question about it is an error, not an
  empty answer.
- `LAND` and `NAVM` records are listed without their data. The ground and the paths come from elsewhere.
- Without a usable file, the areas come from the database and the records are packed in memory at the
  start. Both are slow and log a warning.
- A damaged list of areas makes the whole file unusable, so that no place seems to be missing. An area
  that is damaged inside a file comes from the database as well. A damaged value among the
  records is an error in the log and an unknown answer: making them all again would stop the game for
  seconds. `converter pack` repairs the file.
- `converter pack` takes the exclusive lock of the folder, so it does not run beside the game, and it
  refuses a registered pack like every other command that writes into one.
- Tests build a small database, and `Records::from_connection` packs it the same way before the code
  under test reads it.

## What still reads the database

Actors and their gear, physics and carried weight, movement speeds, room visibility, weather, water,
light, image spaces, distant land, materials of objects, the startup checks and the diagnostic tools.
