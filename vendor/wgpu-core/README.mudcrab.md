# Vendored `wgpu-core` 29.0.4, with textures checked once per pass

Source: the published [`wgpu-core` 29.0.4 crate](https://crates.io/crates/wgpu-core/29.0.4), SHA-256
`2f519832254e56965a9940c4af57dcb75f702b6f6fa4a0b172f685395843a4d7`. Upstream provenance is kept in
`.cargo_vcs_info.json` (wgpu commit `e99f5305ded96ff7006f0714d043a7f735bd45c2`, `wgpu-core`), and
the unmodified published manifest is `Cargo.toml.orig`. The manifest and both license files
(`MIT OR Apache-2.0`) are unchanged. The crate's own lockfile and its `.cargo-ok` marker are omitted,
so Mudcrab's root `Cargo.lock` controls resolution.

The first commit that added this directory is identical to the published crate, except for those two
omitted files. To see every Mudcrab change, download the published crate
(`https://static.crates.io/crates/wgpu-core/wgpu-core-29.0.4.crate`), unpack it and run `diff -r`
against this directory. `grep -rn "mudcrab:" src` lists the touched spots.
The ledger of all carried changes is [`../BEVY_PATCHES.md`](../BEVY_PATCHES.md).

## Why

With bindless materials one bind group holds hundreds of textures. For every bind, wgpu asked each
of them whether it still needs its first contents (behind a lock per texture), merged its usage into
the pass, and looked whether it was destroyed. In a flight over the world the first question alone
was about a quarter of the time spent encoding commands.

## Carried change

| Change | Where it comes from | Files |
|---|---|---|
| A pass merges and checks each bind group once. | Mudcrab only | `src/command/pass.rs`, `src/command/render.rs`, `src/command/compute.rs` |
| A bind group remembers that all its textures are initialized. Only a render pass that discards an attachment takes contents away again, so a group with a texture that can be an attachment is never settled. | Mudcrab only | `src/binding_model.rs`, `src/device/resource.rs` |

A destroyed texture still fails the pass: the snatch guard is held for the whole pass, so nothing can
be destroyed between the first check of a group and the next bind.

The test `texture_init_gpu_survives_checking_a_group_once` in
`crates/engine/src/texture_init_gpu_tests.rs` checks textures before their first contents and after a
discard. It needs a GPU: `cargo test -p engine texture_init_gpu -- --ignored`.

## Updating or removing this copy

This copy must have the exact version that `wgpu` asks for. Drop this directory and the `wgpu-core`
entry in the root `[patch.crates-io]` when a wgpu release avoids these repeated checks.
