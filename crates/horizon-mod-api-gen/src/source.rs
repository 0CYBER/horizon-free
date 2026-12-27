//! The game's source tree as the generator walks it: each crate's files with their module paths
//! and the `cfg`s they are compiled under, following `mod` declarations, `#[path]`s and inline
//! modules.

use crate::game_modules::Parses;
use mod_source::modules::{ModuleFile, walk_module_files};
use quote::ToTokens;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
use syn::Type;

/// The files of the game's module `module` ([`walk_module_files`]), each parsed with the game's
/// generated module lists expanded. With `every_build`, the replaceable functions: those every
/// build compiles; without, the internals, listed with the builds they exist in.
pub(crate) fn module_files(
    module: String,
    path: PathBuf,
    dir: PathBuf,
    every_build: bool,
) -> Result<Vec<ModuleFile>, String> {
    let files = walk_module_files(
        module,
        path,
        dir,
        every_build,
        false,
        crate::game_modules::parse_layout,
    )?;
    Ok(files)
}

/// [`module_files`], in every build they exist in, parsed through `parses` for a caller that reads
/// the files again.
pub(crate) fn shared_module_files(
    module: String,
    path: PathBuf,
    dir: PathBuf,
    parses: &Parses,
) -> Result<Vec<ModuleFile>, String> {
    walk_module_files(module, path, dir, false, false, |path, source| {
        parses.parse(path, source)
    })
}

/// Sources nest deep, so a thread that parses them gets a deep stack.
const READER_STACK: usize = 64 << 20;

/// `read` of every item, in their order, on every core. A thread drops each syntax tree and its
/// spans before the next item, so what `read` returns holds text, never spans. Of several errors,
/// the first item's is returned, as a plain loop would.
pub(crate) fn side_by_side<I: Sync, T: Send>(
    items: &[I],
    read: impl Fn(&I) -> Result<T, String> + Sync,
) -> Result<Vec<T>, String> {
    let next = AtomicUsize::new(0);
    let worker = || {
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else {
                return done;
            };
            done.push((at, read(item)));
            proc_macro2::extra::invalidate_current_thread_spans();
        }
    };
    let mut done = std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for _ in 0..reader_count().min(items.len()) {
            let reader = std::thread::Builder::new()
                .name("source reader".to_owned())
                .stack_size(READER_STACK)
                .spawn_scoped(scope, worker);
            match reader {
                Ok(thread) => threads.push(thread),
                Err(error) => {
                    // Joined here: the scope would panic over a reader's panic and lose the error.
                    for thread in threads {
                        let _ = thread.join();
                    }
                    return Err(format!("a source reader: {error}"));
                }
            }
        }
        let mut done = Vec::with_capacity(items.len());
        for thread in threads {
            match thread.join() {
                Ok(read) => done.extend(read),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok::<_, String>(done)
    })?;
    done.sort_unstable_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, result)| result).collect()
}

/// How many files [`side_by_side`] reads at once.
pub(crate) fn reader_count() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// The files of `horizon_client::game`; see [`module_files`] for `every_build`.
pub(crate) fn game_files(src: &Path, every_build: bool) -> Result<Vec<ModuleFile>, String> {
    module_files(
        "horizon_client::game".to_owned(),
        src.join("game.rs"),
        src.join("game"),
        every_build,
    )
}

/// The crate `krate`'s package folder and library root, from its manifest.
pub(crate) fn crate_root(root: &Path, krate: &str) -> Result<(PathBuf, PathBuf), String> {
    let package = root.join("crates").join(krate.replace('_', "-"));
    let manifest = package.join("Cargo.toml");
    let text = fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let manifest: toml::Value = toml::from_str(&text).map_err(|e| e.to_string())?;
    let lib = manifest
        .get("lib")
        .and_then(|lib| lib.get("path"))
        .and_then(toml::Value::as_str)
        .unwrap_or("src/lib.rs");
    let lib = package.join(lib);
    Ok((package, lib))
}

/// The files of the crate `krate` that every build compiles.
pub(crate) fn crate_files(root: &Path, krate: &str) -> Result<Vec<ModuleFile>, String> {
    let (_, lib) = crate_root(root, krate)?;
    let dir = lib.parent().expect("a source file has a folder").to_owned();
    module_files(krate.to_owned(), lib, dir, true)
}

/// `r#type` as `type`.
pub(crate) fn unraw(ident: &syn::Ident) -> String {
    ident.to_string().trim_start_matches("r#").to_owned()
}

/// A type as a target names it: lifetimes as `'_`, no spaces.
pub(crate) fn owner(ty: &Type) -> String {
    struct EraseLifetimes;
    impl syn::visit_mut::VisitMut for EraseLifetimes {
        fn visit_lifetime_mut(&mut self, lifetime: &mut syn::Lifetime) {
            *lifetime = syn::Lifetime::new("'_", lifetime.span());
        }
    }
    let mut ty = ty.clone();
    syn::visit_mut::VisitMut::visit_type_mut(&mut EraseLifetimes, &mut ty);
    ty.to_token_stream().to_string().replace(' ', "")
}

/// The byte offset of `at` in `source`, whose line starts are `lines`.
pub(crate) fn offset(source: &str, lines: &[usize], at: proc_macro2::LineColumn) -> usize {
    let line = lines[at.line - 1];
    source[line..]
        .char_indices()
        .nth(at.column)
        .map_or(source.len(), |(i, _)| line + i)
}

/// A function marker shared by source-discovery passes.
pub(crate) fn marker<'a>(attrs: &'a [syn::Attribute], name: &str) -> Option<&'a syn::Attribute> {
    attrs
        .iter()
        .find(|attr| attr.path().segments.last().is_some_and(|s| s.ident == name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_by_side_keeps_the_order_and_returns_the_first_error() {
        let items: Vec<usize> = (0..200).collect();
        assert_eq!(
            side_by_side(&items, |item| Ok(item * 2)).unwrap(),
            items.iter().map(|item| item * 2).collect::<Vec<_>>()
        );
        let error = side_by_side(&items, |item| match item {
            7 | 150 => Err(format!("item {item}")),
            _ => Ok(()),
        });
        assert_eq!(error.unwrap_err(), "item 7");
        assert!(side_by_side(&[] as &[u8], |_| Ok(())).unwrap().is_empty());
    }

    /// A module whose file each target names with `cfg_attr(…, path = …)` is read from each
    /// target's file under its condition; it has no default file, and none is needed.
    #[test]
    fn per_target_module_paths_are_followed_and_need_no_default_file() {
        let dir = std::env::temp_dir().join(format!("source-cfg-attr-{}", std::process::id()));
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("control")).unwrap();
        std::fs::write(
            src.join("lib.rs"),
            "#[cfg_attr(unix, path = \"control/unix.rs\")]\n#[cfg_attr(windows, path = \"control/windows.rs\")]\nmod platform;\n",
        )
        .unwrap();
        std::fs::write(src.join("control/unix.rs"), "pub fn a() {}").unwrap();
        std::fs::write(src.join("control/windows.rs"), "pub fn b() {}").unwrap();
        let files = module_files("k".into(), src.join("lib.rs"), src.clone(), false).unwrap();
        let mut found: Vec<_> = files
            .iter()
            .map(|f| {
                (
                    f.module.as_str(),
                    f.path.strip_prefix(&src).unwrap().to_owned(),
                    f.cfg.clone(),
                )
            })
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                ("k", "lib.rs".into(), vec![]),
                (
                    "k::platform",
                    "control/unix.rs".into(),
                    vec!["unix".to_owned()]
                ),
                (
                    "k::platform",
                    "control/windows.rs".into(),
                    vec!["windows".to_owned()]
                ),
            ]
        );
        // Every build compiles neither, so the point walk leaves the module out.
        let every = module_files("k".into(), src.join("lib.rs"), src, true).unwrap();
        assert_eq!(every.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
