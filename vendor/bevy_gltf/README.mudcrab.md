# Vendored `bevy_gltf` 0.19.0, with scenes that make no node assets

Source: the published [`bevy_gltf` 0.19.0 crate](https://crates.io/crates/bevy_gltf/0.19.0),
SHA-256 `84e21ad83b7dc8d456491ea3d50057685d8c4cca8bc52a1b4a7161c86c369842`. Upstream provenance is
kept in `.cargo_vcs_info.json` (Bevy commit `c6f634ca9f406d68ba5109d921247b654cb42c10`,
`crates/bevy_gltf`), and the unmodified published manifest is `Cargo.toml.orig`. The manifest, both
license files (`MIT OR Apache-2.0`) and `README.md` are unchanged. The crate's own lockfile and its
`.cargo-ok` marker are omitted, so Mudcrab's root `Cargo.lock` controls resolution.

The first commit that added this directory is identical to the published crate, except for those two
omitted files. To see every Mudcrab change, download the published crate
(`https://static.crates.io/crates/bevy_gltf/bevy_gltf-0.19.0.crate`), unpack it and run `diff -r`
against this directory. `grep -rn "mudcrab:" src` lists the touched spots.
The ledger of all carried Bevy changes is [`../BEVY_PATCHES.md`](../BEVY_PATCHES.md).

## Why

The loader makes a `GltfNode` asset for every node and a `GltfMesh` asset for every mesh, although a
scene is complete without them. Each one takes the write lock of the asset server, which all loading
threads share. A distant land file has about 176 nodes and 117 meshes. In a profile of the start,
threads that load models spent a third of their time waiting for that lock.

## Carried change

| Change | Where it comes from | Files |
|---|---|---|
| `GltfLoaderSettings::load_nodes`. When false, no `GltfNode`, `GltfMesh` or `GltfSkin` assets are made. The default is true, as in Bevy. | Mudcrab only | `src/loader/mod.rs` |

`load_model_scene` in `crates/engine/src/streaming/requests.rs` turns it off for distant land. The test
`a_distant_land_scene_loads_without_node_assets` in `crates/engine/src/app.rs` checks it.

## Updating or removing this copy

Drop this directory and the `bevy_gltf` entry in the root `[patch.crates-io]` when a Bevy release can
load a scene without those assets, or when Mudcrab loads its models another way.
