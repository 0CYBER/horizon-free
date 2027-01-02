//! Source-only test identities for CI. Input: PACKAGE<TAB>TARGET<TAB>crate-root<TAB>manifest-directory.
//! Output: JSONL records with package, target, path, line, name, ignored and reason.
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
use syn::{Attribute, Expr, Item, Lit, Meta, parse::Parser};

fn literal(attribute: &Attribute) -> Option<String> {
    let Meta::NameValue(value) = &attribute.meta else {
        return None;
    };
    let Expr::Lit(value) = &value.value else {
        return None;
    };
    let Lit::Str(value) = &value.lit else {
        return None;
    };
    Some(value.value())
}

fn expand_items(
    root: &Path,
    manifest: &Path,
    exports: Option<&BTreeMap<String, String>>,
    path: &Path,
    original: Vec<Item>,
) -> Result<Vec<Item>, String> {
    let mut items = Vec::new();
    for mut item in original {
        if let Item::Mod(child) = &mut item
            && let Some((_, inner)) = &mut child.content
        {
            *inner = expand_items(root, manifest, exports, path, std::mem::take(inner))?;
        }
        if let Item::Macro(included) = &mut item
            && included.mac.path.is_ident("include")
        {
            let tokens = included.mac.tokens.to_string();
            if tokens.contains(horizon_game_discovery::exports::PREFIX) {
                let sources =
                    exports.ok_or("vocabulary exports include without its source fragments")?;
                let (_, source) = sources
                    .iter()
                    .find(|(name, _)| tokens.contains(name.as_str()))
                    .ok_or_else(|| format!("unknown vocabulary export include: {tokens}"))?;
                items.extend(syn::parse_file(source).map_err(|e| e.to_string())?.items);
                continue;
            }
            let generated = if tokens.contains("game_modules.rs")
                && path.ends_with("crates/horizon-client/src/game.rs")
            {
                Some(horizon_game_discovery::declarations(
                    &root.join("crates/horizon-client/src/game"),
                    &["native_hooks", "host", "creatures"],
                )?)
            } else if tokens.contains("builtin_ingredient_test_modules.rs") {
                Some(horizon_game_discovery::folder_modules(&root.join(
                    "crates/horizon-client/src/crafting/ingredient/builtin_kinds_tests/families",
                ))?)
            } else if tokens.contains("native_hook_modules.rs") {
                Some(horizon_game_discovery::native_hook_modules(root)?)
            } else if tokens.contains("game_host_modules.rs") {
                Some(horizon_game_discovery::host_modules(root)?)
            } else if tokens.contains("lan_action_modules.rs") {
                let directory = path.parent().ok_or("LAN actions source has no parent")?;
                Some(horizon_game_discovery::lan_action_modules(
                    directory,
                    horizon_game_discovery::module_files(directory)?,
                )?)
            } else {
                None
            };
            if let Some(generated) = generated {
                items.extend(
                    syn::parse_file(&generated)
                        .map_err(|e| e.to_string())?
                        .items,
                );
                continue;
            }
            if let Some(path) = manifest_include(included.mac.tokens.clone(), manifest)? {
                let path = syn::LitStr::new(&path, included.mac.path.segments[0].ident.span());
                included.mac.tokens = quote::quote!(#path);
            }
        }
        items.push(item);
    }
    Ok(items)
}

// Evaluate only the compiler's literal concat!(env!("CARGO_MANIFEST_DIR"), "...") form.
// Other build-time includes are not arbitrary code for this source-only tool to execute.
fn manifest_include(
    tokens: proc_macro2::TokenStream,
    manifest: &Path,
) -> Result<Option<String>, String> {
    let Ok(Expr::Macro(expression)) = syn::parse2::<Expr>(tokens) else {
        return Ok(None);
    };
    if !expression.mac.path.is_ident("concat") {
        return Ok(None);
    }
    let arguments = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated
        .parse2(expression.mac.tokens)
        .map_err(|e| e.to_string())?;
    let mut path = String::new();
    for argument in arguments {
        match argument {
            Expr::Lit(syn::ExprLit {
                lit: Lit::Str(value),
                ..
            }) => {
                path.push_str(&value.value());
            }
            Expr::Macro(value) if value.mac.path.is_ident("env") => {
                let name =
                    syn::parse2::<syn::LitStr>(value.mac.tokens).map_err(|e| e.to_string())?;
                if name.value() != "CARGO_MANIFEST_DIR" {
                    return Ok(None);
                }
                path.push_str(manifest.to_str().ok_or("manifest directory is not UTF-8")?);
            }
            _ => return Ok(None),
        }
    }
    // Windows canonical paths use a verbatim prefix, which requires backslash separators.
    if cfg!(windows) {
        path = path.replace('/', std::path::MAIN_SEPARATOR_STR);
    }
    Ok(Some(path))
}

struct Test {
    name: String,
    line: usize,
    ignored: bool,
    reason: Option<String>,
}

fn collect_tests(
    file: &Path,
    module: &str,
    items: &[Item],
    tests: &mut Vec<Test>,
) -> Result<(), String> {
    for item in items {
        match item {
            Item::Mod(child) => {
                if let Some((_, items)) = &child.content {
                    let name = if module.is_empty() {
                        child.ident.to_string()
                    } else {
                        format!("{module}::{}", child.ident)
                    };
                    collect_tests(file, &name, items, tests)?;
                }
            }
            Item::Fn(function)
                if function
                    .attrs
                    .iter()
                    .any(|a| a.path().segments.last().is_some_and(|s| s.ident == "test")) =>
            {
                let name = if module.is_empty() {
                    function.sig.ident.to_string()
                } else {
                    format!("{module}::{}", function.sig.ident)
                };
                let attribute = function.attrs.iter().find(|a| a.path().is_ident("ignore"));
                let reason = match attribute {
                    None => None,
                    Some(attribute) if matches!(attribute.meta, Meta::Path(_)) => None,
                    Some(attribute) => Some(literal(attribute).ok_or_else(|| {
                        format!("{}: {name}: ignore reason must be a string", file.display())
                    })?),
                };
                tests.push(Test {
                    name,
                    line: function.sig.fn_token.span.start().line,
                    ignored: attribute.is_some(),
                    reason,
                });
            }
            _ => {}
        }
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let usage = "usage: horizon-game-discovery ROOT [--jobs 1..8] < targets.tsv";
    let root = args.next().ok_or(usage)?;
    let jobs = if let Some(flag) = args.next() {
        if flag != "--jobs" {
            return Err(usage.into());
        }
        let jobs = args
            .next()
            .and_then(|value| value.to_str()?.parse::<usize>().ok())
            .filter(|jobs| (1..=8).contains(jobs))
            .ok_or(usage)?;
        if args.next().is_some() {
            return Err(usage.into());
        }
        jobs
    } else {
        1
    };
    let root = PathBuf::from(root)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let export_directory = root.join("crates/horizon-mod-vocab/src/exports");
    let exports = if export_directory.is_dir() {
        let (scopes, _, _) = horizon_game_discovery::exports::fragments(
            &root,
            horizon_game_discovery::module_files(&export_directory)?,
        )?;
        Some(
            scopes
                .into_iter()
                .map(|(scope, source)| {
                    (
                        format!("{}{scope}.rs", horizon_game_discovery::exports::PREFIX),
                        source,
                    )
                })
                .collect::<BTreeMap<_, _>>(),
        )
    } else {
        None
    };
    let lines = io::stdin().lock().lines();
    let mut output = io::stdout().lock();
    if jobs == 1 {
        for line in lines {
            scan_target(
                &root,
                exports.as_ref(),
                &line.map_err(|e| e.to_string())?,
                &mut output,
            )?;
        }
        return Ok(());
    }
    scan_parallel(&root, exports.as_ref(), lines, jobs, &mut output)
}

// Scan bounded batches in parallel without sharing syn trees between threads. The queue hands out
// one target at a time so that a large library does not hold up a fixed shard of small targets.
fn scan_parallel(
    root: &Path,
    exports: Option<&BTreeMap<String, String>>,
    mut lines: impl Iterator<Item = io::Result<String>>,
    jobs: usize,
    output: &mut impl Write,
) -> Result<(), String> {
    const BATCH_SIZE: usize = 128;
    // syn and the module walker recurse through nested source. Give workers at least the typical
    // main-thread stack instead of Rust's smaller default, while honoring a larger requested stack.
    let stack_size = std::env::var("RUST_MIN_STACK")
        .ok()
        .and_then(|size| size.parse::<usize>().ok())
        .unwrap_or(0)
        .max(8 * 1024 * 1024);
    loop {
        let batch: Vec<_> = lines.by_ref().take(BATCH_SIZE).collect();
        if batch.is_empty() {
            return Ok(());
        }
        let next = AtomicUsize::new(0);
        let stop = AtomicUsize::new(batch.len());
        let mut finished = std::thread::scope(|scope| -> Result<_, String> {
            let workers = (0..jobs.min(batch.len()))
                .map(|_| {
                    std::thread::Builder::new()
                        .stack_size(stack_size)
                        .spawn_scoped(scope, || {
                            let mut found = Vec::new();
                            loop {
                                let index = next.fetch_add(1, Ordering::Relaxed);
                                if index >= stop.load(Ordering::Relaxed) {
                                    break;
                                }
                                let line = &batch[index];
                                let mut bytes = Vec::new();
                                let result = line
                                    .as_ref()
                                    .map_err(|e| e.to_string())
                                    .and_then(|line| scan_target(root, exports, line, &mut bytes));
                                // Nothing after the first failed target will be emitted. Avoid starting more
                                // of the batch once a failure is known; already-running earlier targets finish.
                                if result.is_err() {
                                    stop.fetch_min(index, Ordering::Relaxed);
                                }
                                found.push((index, bytes, result));
                            }
                            found
                        })
                        .map_err(|error| {
                            stop.store(0, Ordering::Relaxed);
                            format!("could not start inventory worker: {error}")
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(workers
                .into_iter()
                .flat_map(|thread| thread.join().expect("inventory worker panicked"))
                .collect::<Vec<_>>())
        })?;
        // Emit exactly the serial order, including successful output before the first failing target.
        finished.sort_by_key(|(index, _, _)| *index);
        for (_, bytes, result) in finished {
            output.write_all(&bytes).map_err(|e| e.to_string())?;
            result?;
        }
    }
}

fn scan_target(
    root: &Path,
    exports: Option<&BTreeMap<String, String>>,
    line: &str,
    output: &mut impl Write,
) -> Result<(), String> {
    let fields: Vec<_> = line.split('\t').collect();
    let [package, target, path, manifest] = fields.as_slice() else {
        return Err("expected PACKAGE<TAB>TARGET<TAB>crate-root<TAB>manifest-directory".into());
    };
    let manifest = root.join(manifest);
    let file = root.join(path);
    let directory = file
        .parent()
        .ok_or("crate root has no parent")?
        .to_path_buf();
    // The walker visits in discovery order and returns files in path order. Keep just
    // their local test names and attributes, before generated includes are expanded.
    let mut tests = BTreeMap::new();
    let files = mod_source::modules::walk_module_files(
        "root".into(),
        file,
        directory,
        false,
        true,
        |path, source| {
            let mut parsed =
                syn::parse_file(source).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut local = Vec::new();
            collect_tests(path, "", &parsed.items, &mut local)?;
            tests.insert(path.to_owned(), local);
            parsed.items = expand_items(root, &manifest, exports, path, parsed.items)?;
            Ok(parsed)
        },
    )?;
    for file in files {
        let path = file
            .path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", file.path.display()))?;
        let relative = path
            .strip_prefix(root)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let module = if file.module == "root" {
            ""
        } else {
            file.module
                .strip_prefix("root::")
                .ok_or("module walker returned an unexpected root")?
        };
        for test in &tests[&file.path] {
            let name = if module.is_empty() {
                test.name.clone()
            } else {
                format!("{module}::{}", test.name)
            };
            writeln!(
                output,
                "{}",
                serde_json::json!({
                    "package": package, "target": target, "path": relative,
                    "line": test.line, "name": name,
                    "ignored": test.ignored, "reason": test.reason,
                })
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
