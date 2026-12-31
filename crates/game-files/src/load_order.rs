//! Which archives a set of plugins activates, and which archive wins when several hold one file.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// Record installed direct-Data archive owners, including disabled and recovered-away plugins.
/// Plugins sharing a stem can share companions; any surviving plugin with that stem activates them.
pub fn installed_archive_owners(
    data_dir: &Path,
    files: &[PathBuf],
    plugins: &[PathBuf],
) -> BTreeMap<String, bool> {
    let active_stems: BTreeSet<_> = plugins
        .iter()
        .filter_map(|path| path.file_stem())
        .map(|stem| shared::plugin_selection::normalize_plugin_name(&stem.to_string_lossy()))
        .collect();
    files
        .iter()
        .filter(|path| extension(path, &["esm", "esp", "esl"]))
        .filter(|path| {
            path.strip_prefix(data_dir)
                .is_ok_and(|relative| relative.components().count() == 1)
        })
        .filter_map(|path| path.file_stem())
        .map(|stem| {
            let stem = shared::plugin_selection::normalize_plugin_name(&stem.to_string_lossy());
            let active = active_stems.contains(&stem);
            (stem, active)
        })
        .collect()
}

/// Apply selection to owned companions while retaining unowned standalone and base archives.
/// The longest matching installed stem owns the archive, so an active prefix cannot activate
/// a more specifically named disabled or recovered-away plugin's companion.
pub fn non_mo2_archive_is_active(archive: &Path, owners: &BTreeMap<String, bool>) -> bool {
    let stem = shared::plugin_selection::normalize_plugin_name(
        &archive.file_stem().unwrap_or_default().to_string_lossy(),
    );
    owners
        .iter()
        .filter(|(owner, _)| archive_stem_matches_plugin(&stem, owner))
        .max_by_key(|(owner, _)| owner.len())
        .is_none_or(|(_, active)| *active)
}

/// Match an exact normalized stem or an owner followed by a space, dash or underscore.
/// Ownership, MO2 activity and priority share this companion-name boundary.
pub fn archive_stem_matches_plugin(stem: &str, plugin: &str) -> bool {
    stem == plugin
        || stem
            .strip_prefix(plugin)
            .and_then(|suffix| suffix.chars().next())
            .is_some_and(|separator| matches!(separator, ' ' | '-' | '_'))
}

/// Sort archives by their longest matching active stem's load order, then lowercase stem.
/// Priority retains the legacy space/dash/underscore suffixes; unmatched archives sort last
/// and same-stem plugins retain the first owner's priority.
/// Ties follow normalized path order, with the raw path deciding normalized collisions.
pub fn sort_archives_by_load_order(archives: &mut [PathBuf], plugins: &[PathBuf]) {
    archives.sort_by_cached_key(|archive| {
        (
            archive_load_order_priority(archive, plugins).unwrap_or(usize::MAX),
            shared::plugin_selection::normalize_plugin_name(
                &archive.file_stem().unwrap_or_default().to_string_lossy(),
            ),
            archive
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase(),
            archive.clone(),
        )
    });
}

/// Resolve the most specific active owner, retaining the first slot when owner stems are equal.
pub fn archive_load_order_priority(archive: &Path, plugins: &[PathBuf]) -> Option<usize> {
    let plugin_stems = plugins
        .iter()
        .filter_map(|path| path.file_stem())
        .map(|stem| shared::plugin_selection::normalize_plugin_name(&stem.to_string_lossy()))
        .collect::<Vec<_>>();
    let stem = shared::plugin_selection::normalize_plugin_name(
        &archive.file_stem().unwrap_or_default().to_string_lossy(),
    );
    plugin_stems
        .iter()
        .enumerate()
        .filter(|(_, plugin)| archive_stem_matches_plugin(&stem, plugin))
        .max_by_key(|(index, plugin)| (plugin.len(), std::cmp::Reverse(*index)))
        .map(|(index, _)| index)
}

fn extension(path: &Path, expected: &[&str]) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            expected
                .iter()
                .any(|expected| value.eq_ignore_ascii_case(expected))
        })
}
