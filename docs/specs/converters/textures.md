# Textures

The converter does not convert Skyrim's textures. The engine reads the game's own `.dds` files, from
the archives and the loose files, at run time. [ADR-0016](../../adr/0016-read-the-games-own-textures.md)
records why.

## What the converter writes

- `texture-sources.json`: the archives and loose folders textures come from, in priority order, after
  load order and the MO2 profile are applied. It also names the game's `Data` folder. The engine
  lists the loose textures in that folder again at every start, and `--data` tells it where the folder
  has moved to.
- Material references: a GLB, a texture set or a terrain row still names a texture by its converted
  key, for example `textures/a/b.ktx2`, with the sampler and transfer suffixes of
  `shared::texture_aliases`. The key is a name, not a file. The engine maps it to `textures/a/b.dds`.
- Generated pictures: the terrain, object and tree LOD atlases, the two default land pictures and the
  merged-terrain arrays. These have no single source file, so they are still encoded to KTX2.

A reference stays when the game data holds its `.dds`. A reference to a texture the game data does not
hold is dropped from the GLB and listed under that mesh's `pruned_texture_references` in
`conversion-manifest.json`. The converter does not open the textures it keeps references to, so a
damaged file shows up in the engine's log, not in the conversion report.

## What the engine does with a `.dds`

[`crates/game-files`](../../../crates/game-files/src) opens the archives and reads one texture at a
time; [`game_textures.rs`](../../../crates/engine/src/game_textures.rs) puts it in front of the pack.

| Source | Result |
| --- | --- |
| BC1 to BC7 | Blocks are handed to the graphics card unchanged. |
| Packed RGB(A), 8 bits a channel | Pixels are reordered to RGBA8. No compression, so no quality loss. Space between rows is skipped. |
| BC4 or BC5 used as an sRGB color | Unpacked to RGBA8, because these formats have no sRGB form. |
| A block-compressed picture whose size is not a multiple of 4 | Unpacked to RGBA8, because the graphics API refuses the size. |

The suffix of the key, set from the material slot, decides sRGB or linear. File names do not.
Cubemaps and authored mip levels are kept.

Textures in BA2 archives are not read yet, so a reference to one is dropped like any missing texture.

## Generated pictures

Encoders are the same as before: `--lod-encoder` picks CPU or GPU for the terrain LOD atlases, and
native block formats are kept where a generated picture is made of them. Every level is
Zstandard-compressed. Before a file is published, the converter checks its KTX2 signature, transfer
function, level table and size.
