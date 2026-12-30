//! Directory-backed resource discovery. Only the current chain of ancestors
//! counts for cycle detection, so aliases can expose the same files by other names.
use super::stays_inside;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy)]
struct Scope<'a> {
    top: &'a Path,
    kinds: &'a [&'a str],
}

fn walk(
    root: &Path,
    dir: &Path,
    scope: Option<Scope<'_>>,
    matches: &dyn Fn(&str) -> bool,
    active: &mut BTreeSet<PathBuf>,
    out: &mut Vec<String>,
) {
    let Ok(canonical) = fs::canonicalize(dir) else {
        return;
    };
    if !active.insert(canonical.clone()) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        active.remove(&canonical);
        return;
    };
    // Callers sort the complete relative names once, across directories.
    for entry in entries.flatten() {
        let path = entry.path();
        let directory = match entry.file_type() {
            Ok(kind) if !kind.is_symlink() => kind.is_dir(),
            _ => path.is_dir(),
        };
        if directory {
            // Follow the same ancestors and actual spellings as a full walk,
            // even on case-insensitive filesystems. Drop the filter once we
            // reach a requested kind under the namespace.
            let mut child = scope;
            if let Some(Scope { top, kinds }) = scope {
                let Ok(relative) = path.strip_prefix(top) else {
                    continue;
                };
                let mut components = relative.components();
                components.next(); // namespace
                let subdir = components.as_path();
                if kinds.iter().any(|kind| Path::new(kind) == subdir) {
                    child = None;
                } else if !kinds.iter().any(|kind| Path::new(kind).starts_with(subdir)) {
                    continue;
                }
            }
            walk(root, &path, child, matches, active, out);
        } else if scope.is_none()
            && let Ok(relative) = path.strip_prefix(root)
        {
            let name = relative.to_string_lossy().replace('\\', "/");
            if stays_inside(&name) && matches(&name) {
                out.push(name);
            }
        }
    }
    active.remove(&canonical);
}

pub(super) fn list(root: &Path, prefix: &str, matches: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    let directory = if prefix.ends_with('/') || prefix.is_empty() {
        prefix
    } else {
        prefix.rsplit_once('/').map_or("", |(parent, _)| parent)
    };
    walk(
        root,
        &root.join(directory),
        None,
        &|name| name.starts_with(prefix) && matches(name),
        &mut BTreeSet::new(),
        &mut out,
    );
    out.sort_unstable();
    out
}

pub(super) fn list_under(root: &Path, top: &str, kinds: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let top = root.join(top);
    let scope = Scope { top: &top, kinds };
    walk(
        root,
        &top,
        Some(scope),
        &|_| true,
        &mut BTreeSet::new(),
        &mut out,
    );
    out.sort_unstable();
    out
}

/// NTFS can leave an entry's cached stamps stale after a write via another hard
/// link. Query the actual files concurrently, then hash in sorted name order.
#[cfg(windows)]
pub(super) fn fingerprint(root: &Path, names: &[String]) -> Option<u64> {
    use super::metadata_fingerprint;
    use std::{
        hash::{DefaultHasher, Hash, Hasher},
        thread,
    };

    let fill = |names: &[String], stamps: &mut [Option<u64>]| {
        for (name, stamp) in names.iter().zip(stamps) {
            *stamp = fs::metadata(root.join(name))
                .and_then(|m| metadata_fingerprint(&m))
                .ok();
        }
    };
    // Keep small packs on the caller and cap the number of simultaneous reads.
    let readers = thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let batch = names.len().div_ceil(readers).max(512);
    let mut stamps = vec![None; names.len()];
    let mut chunks = names.chunks(batch).zip(stamps.chunks_mut(batch));
    if let Some((first, dest)) = chunks.next() {
        thread::scope(|scope| {
            for (files, out) in chunks {
                thread::Builder::new()
                    .spawn_scoped(scope, move || fill(files, out))
                    .ok()?;
            }
            fill(first, dest);
            Some(())
        })?;
    }
    let mut hash = DefaultHasher::new();
    for (name, stamp) in names.iter().zip(stamps) {
        name.hash(&mut hash);
        stamp?.hash(&mut hash);
    }
    Some(hash.finish())
}
