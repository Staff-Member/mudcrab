# ADR-0016: Read the game's own textures

- **Status:** Accepted
- **Date:** 2026-12-30
- **Replaces:** the DDS rows of [ADR-0014](0014-phase1-desktop-texture-contract.md)

## Context

The converter turned every `.dds` into a KTX2 file. On a full Skyrim Special Edition install:

- By size, 98% of the textures were already in a format the graphics card reads. The converter copied
  their blocks byte for byte into another container. Nothing about the picture changed.
- The other 2%, about 10,200 files, were uncompressed and were compressed with quality loss. About
  9,300 of them are distant-ground tiles.
- The result was a second copy of the game's textures on disk, made again by every full conversion.
- Loading was not faster. In a file-reading test the converted files were slower than the originals,
  because each level had to be decompressed on the processor.
- A changed or added mod texture needed another conversion before it showed up.

## Decision

The engine reads textures from the game's own archives and loose files. The converter writes only the
list of places to read from. Pictures the converter makes itself (LOD atlases, default land,
merged-terrain arrays) stay KTX2.

## Consequences

- Uncompressed originals take about four times the graphics memory of the compressed copies. All 9,572
  counted files together are about 300 MB uncompressed against 104 MB, and only the ones in view are
  loaded.
- The engine needs the game's data folder at run time, not only the converted pack.
- A replaced texture shows up without converting again when it is in one of the listed files or loose
  in the game's `Data` folder. A new archive needs a conversion, and so does a texture that a model
  missed at the last one, because the model's reference to it was dropped.
- The portable profile that ADR-0014 deferred ([#548](https://github.com/Mudcrab-Team/mudcrab/issues/548))
  would need its own step for devices that cannot read BC textures.
- The `--texture-*` settings no longer affect the game's textures. `--texture-fallback-quality`,
  `--texture-uastc-level` and `--texture-zstd-level` still apply to the default land pictures. All of
  them are recorded, so that a pack made with them can be matched and its other files reused.
