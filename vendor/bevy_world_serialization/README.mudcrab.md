# Vendored `bevy_world_serialization` 0.19.0, with a faster scene copy

Source: the published [`bevy_world_serialization` 0.19.0 crate](https://crates.io/crates/bevy_world_serialization/0.19.0),
SHA-256 `de58ae74410d4f940e3f00484f58603b4f1a53a7d84ebe3fca258d2a3aa96620`. Upstream provenance is
kept in `.cargo_vcs_info.json` (Bevy commit `c6f634ca9f406d68ba5109d921247b654cb42c10`,
`crates/bevy_world_serialization`), and the unmodified published manifest is `Cargo.toml.orig`. The
manifest, both license files (`MIT OR Apache-2.0`) and `README.md` are unchanged. The crate's own
lockfile and its `.cargo-ok` marker are omitted, so Mudcrab's root `Cargo.lock` controls resolution.

The first commit that added this directory is identical to the published crate, except for those two
omitted files. `grep -rn "mudcrab:" src` lists the touched spots. The ledger of all carried Bevy
changes is [`../BEVY_PATCHES.md`](../BEVY_PATCHES.md).

## Why

Every placed model is a copy of its loaded scene, made on the main thread. Bevy looks up each
component type again for every entity and inserts the components one by one, and each insert moves the
entity to another table. In a small release-build comparison, 2000 copies of a scene with 9 entities
took 49 to 54 ms with the published crate and 27 to 34 ms with this one.

## Carried change

| Change | Where it comes from | Files |
|---|---|---|
| `WorldAsset::write_to_world_with` looks the component types up once per archetype and inserts all components of an entity in one step. Relationships still go in one by one, because only that insert can skip their hooks. | Mudcrab only | `src/world_asset.rs` |

`crates/engine/tests/scene_copy.rs` compares a copy with its source. The crate's own tests need a copy
of this directory outside the workspace.

## Updating or removing this copy

Drop this directory and the `bevy_world_serialization` entry in the root `[patch.crates-io]` when a
Bevy release inserts the components of a copied entity together.
