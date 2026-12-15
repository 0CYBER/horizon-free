//! Identity hashing and row retention helpers for the installed mods culled list.
use crate::cull::Cull;
use gpui::{Div, IntoElement, ScrollHandle};
use horizon_launcher::browser::installed;
use horizon_launcher::native_status;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Renders the installed mods culled column, invalidating cached heights when row identities
/// (including archive paths) change and keeping confirm-remove rows built.
pub(super) fn column<E: IntoElement>(
    cull: &Cull,
    scroll: &ScrollHandle,
    entries: &[&installed::Entry],
    native_entries: &[native_status::Installed],
    confirm_remove: Option<&str>,
    native_confirm_remove: Option<&str>,
    row: impl FnMut(usize) -> E,
) -> Div {
    cull.items(items_key(entries, native_entries));
    cull.column(
        scroll,
        entries.len() + native_entries.len(),
        8.,
        |i| {
            keep_row(
                entries,
                native_entries,
                confirm_remove,
                native_confirm_remove,
                i,
            )
        },
        row,
    )
}

/// Identity hash of the installed list rows, including each row's archive path/file so swapping
/// a local archive with the same mod ID at the same row index invalidates cached row heights.
pub(super) fn items_key(
    entries: &[&installed::Entry],
    native_entries: &[native_status::Installed],
) -> u64 {
    let mut hasher = DefaultHasher::new();
    entries.len().hash(&mut hasher);
    for e in entries {
        0u8.hash(&mut hasher);
        e.source.hash(&mut hasher);
        e.project.hash(&mut hasher);
        e.file.hash(&mut hasher);
        e.version.hash(&mut hasher);
        e.checksum.hash(&mut hasher);
    }
    native_entries.len().hash(&mut hasher);
    for n in native_entries {
        1u8.hash(&mut hasher);
        n.id.hash(&mut hasher);
        n.file.hash(&mut hasher);
        n.version.hash(&mut hasher);
        n.legacy.hash(&mut hasher);
        n.inject.hash(&mut hasher);
    }
    hasher.finish()
}

/// Keeps rows with an active remove confirmation built even when scrolled off screen.
pub(super) fn keep_row(
    entries: &[&installed::Entry],
    native_entries: &[native_status::Installed],
    confirm_remove: Option<&str>,
    native_confirm_remove: Option<&str>,
    index: usize,
) -> bool {
    entries
        .get(index)
        .is_some_and(|e| confirm_remove == Some(e.project.as_str()))
        || index.checked_sub(entries.len()).is_some_and(|i| {
            native_entries
                .get(i)
                .is_some_and(|n| native_confirm_remove == Some(n.file.as_str()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_items_key_distinguishes_local_archives_sharing_a_mod_id() {
        let local = |file: &str| native_status::Installed {
            file: file.into(),
            id: "example_mod".into(),
            name: "example_mod".into(),
            version: "1.0.0".into(),
            internals: Vec::new(),
            origin: None,
            icon: Ok(None),
            switch: true,
            legacy: false,
            inject: false,
        };
        let first = [local("horizon-native-mods/example-a.hmod")];
        let second = [local("horizon-native-mods/example-b.hmod")];
        assert_eq!(items_key(&[], &first), items_key(&[], &first));
        assert_ne!(
            items_key(&[], &first),
            items_key(&[], &second),
            "swapping a local archive with the same mod id must change the cull items key"
        );
    }
}
