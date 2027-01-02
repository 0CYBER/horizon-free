//! Cargo-facing generation: the mod API's and the game's generated files.
use super::{Catalog, Target, free_function_source, host, sources};
use std::{fs, path::Path};
mod vocab_boundary;

fn write_vocab_output(
    out_dir: &Path,
    name: &str,
    code: &str,
    inventory: &vocab_boundary::Inventory,
    sources: &std::collections::BTreeSet<std::path::PathBuf>,
) -> Result<(), String> {
    vocab_boundary::validate_with_modules(name, code, inventory, sources)
        .map_err(|e| format!("{name}: {e}"))?;
    write_if_changed(out_dir.join(name), code).map_err(|e| e.to_string())
}

/// Register one generated-wire source with Cargo, unless it is a directory
/// or a Markdown file. A directory entry fingerprints its whole tree
/// recursively, subsuming the per-file lists `track_inner` already emits
/// (the `.md` skip included); the one discovery directory generation needs,
/// the wire trait roles, is registered there instead, and the codec scan
/// reports its `.rs` files individually. No generation reads Markdown.
fn track_wire_source(path: &Path) {
    if !path.is_dir() && path.extension().is_none_or(|ext| ext != "md") {
        crate::rerun_if_changed(&path.display());
    }
}

/// Preserve output timestamps when generation produces identical bytes.
pub fn write_if_changed(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    let path = path.as_ref();
    let bytes = bytes.as_ref();
    match fs::read(path) {
        Ok(previous) if previous == bytes => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::write(path, bytes)
}

/// Generate only this crate's files, tracking every source read by the generator.
/// `root` is supplied at run time by the consuming crate's build script.
pub fn generate(root: &Path, out_dir: &Path, target: Target) -> Result<(), String> {
    generate_output(root, out_dir, target, false)
}

/// The common API output. A native build without the Wasm guest only needs this file.
pub fn generate_api_registration(root: &Path, out_dir: &Path) -> Result<(), String> {
    let dir = root.join("crates/horizon-mod-api/src/parts");
    // Registration discovers new concrete modules and fixture fragments by walking this tree.
    if dir.is_dir() {
        crate::rerun_if_changed(&dir.display());
    }
    write_if_changed(
        out_dir.join("parts_registration_modules.rs"),
        super::parts::registration_source(root)?,
    )
    .map_err(|e| e.to_string())
}

/// Generate the API guest and its snapshot-only hook record provenance.
pub fn generate_api_snapshot(root: &Path, out_dir: &Path) -> Result<(), String> {
    generate_output(root, out_dir, Target::Api, true)
}

fn generate_output(
    root: &Path,
    out_dir: &Path,
    target: Target,
    snapshot_records: bool,
) -> Result<(), String> {
    // Only the client generation reads the whole game tree (named-hook scan,
    // host forwarders, LAN/native-hook module discovery); Api and Vocab read
    // the native-hook files `sources` parses, widened by `track` itself when
    // a named hook lives outside that directory. The wire trait roles are
    // Api/Vocab inputs; the parts template registers itself in
    // `parts::source`, which Api and Client reach indirectly.
    match target {
        Target::Client => track_inner(root, true, false, false)?,
        Target::Api => track_inner(root, false, true, false)?,
        Target::Vocab => track_inner(root, false, true, true)?,
    }
    let inventory = if matches!(target, Target::Vocab) {
        let path = root.join("tools/layering/mod_vocab_state.json");
        crate::rerun_if_changed(&path.display());
        vocab_boundary::inventory(root)?
    } else {
        vocab_boundary::Inventory::new()
    };
    let vocab_sources = if matches!(target, Target::Vocab) {
        vocab_boundary::modules::sources(root)?
    } else {
        std::collections::BTreeSet::new()
    };
    if matches!(&target, Target::Client) {
        crate::rerun_if_staged(root);
    }
    let generated = sources(root, super::FillMode::Require)?;
    let outputs = match target {
        Target::Client => vec![
            (
                "native_hook_modules.rs",
                horizon_game_discovery::native_hook_modules(root)?,
            ),
            ("lan_action_modules.rs", {
                let directory = root.join("crates/horizon-client/src/game/network/lan_actions");
                horizon_game_discovery::lan_action_modules(
                    &directory,
                    Catalog::modules(&directory).map_err(|e| e.to_string())?,
                )?
            }),
            ("game_host_modules.rs", game_host_modules(root)?),
            ("mod_api_fire_generated.rs", generated.fire),
            // The mob tick's goal read view (arismoko/horizon#1077), included beside the
            // engine's `GoalCx` in `mobs/part_goals.rs`.
            ("mod_api_goal_view_generated.rs", generated.goal_view),
        ],
        Target::Api | Target::Vocab => {
            if matches!(target, Target::Api) {
                generate_api_registration(root, out_dir)?;
            }
            if matches!(target, Target::Vocab) {
                write_vocab_output(
                    out_dir,
                    super::parts::OUTPUT,
                    &super::parts::source(root)?,
                    &inventory,
                    &vocab_sources,
                )?;
                for (name, code) in super::exports::sources(root)? {
                    write_vocab_output(out_dir, &name, &code, &inventory, &vocab_sources)?;
                }
            }
            let hooks = generated.hooks;
            let included = [
                (host::AREAS_OUTPUT, generated.areas.as_str()),
                ("mod_api_generated.rs", hooks.as_str()),
                ("mod_api_generated_host.rs", generated.host.as_str()),
            ];
            // The resolver recurses through the API's types: give it a deep stack.
            // Build one Index inside the scoped thread and reuse it across capability
            // providers and wire generation (Index holds syn ASTs and is !Send).
            let mut native_records = super::wire::NativeHookRecords::new();
            let records = snapshot_records.then_some(&mut native_records);
            let (providers, generated_wire) = std::thread::scope(|scope| {
                std::thread::Builder::new()
                    .stack_size(64 << 20)
                    .spawn_scoped(scope, || {
                        let mut index = super::index::Index::new(root, &included);
                        let providers =
                            super::capability_providers::generate_from_index(&mut index)?;
                        let generated_wire = super::wire::generate_with_index(
                            root,
                            index,
                            providers.as_str(),
                            records,
                        )?;
                        Ok::<_, String>((providers, generated_wire))
                    })
                    .map_err(|e| e.to_string())?
                    .join()
                    .map_err(|_| "generating the wire impls panicked".to_string())?
            })?;
            if snapshot_records {
                write_if_changed(
                    out_dir.join("native-hook-records.json"),
                    serde_json::to_vec(&native_records).map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
            }
            for path in &generated_wire.sources {
                track_wire_source(path);
            }
            let outputs = vec![
                (host::AREAS_OUTPUT, generated.areas),
                ("mod_api_generated.rs", hooks),
                ("mod_api_generated_host.rs", generated.host),
                ("capability_providers_generated.rs", providers),
                ("wire_generated.rs", generated_wire.wire),
                ("wire_guest_generated.rs", generated_wire.guest),
            ];
            outputs
                .into_iter()
                .filter(|(name, _)| match target {
                    Target::Api => *name == "wire_guest_generated.rs",
                    Target::Vocab => *name != "wire_guest_generated.rs",
                    Target::Client => unreachable!(),
                })
                .collect()
        }
    };
    for (name, code) in outputs {
        let code = generated_source(root, &target, name, code)?;
        if matches!(target, Target::Vocab) {
            write_vocab_output(out_dir, name, &code, &inventory, &vocab_sources)?;
        } else {
            write_if_changed(out_dir.join(name), &code).map_err(|e| e.to_string())?;
        }
        syn::parse_file(&code).map_err(|e| format!("generated Rust: {name}: {e}"))?;
    }
    Ok(())
}

fn generated_source(
    root: &Path,
    target: &Target,
    name: &str,
    code: String,
) -> Result<String, String> {
    if matches!(target, Target::Client)
        && matches!(
            name,
            "mod_api_fire_generated.rs" | "mod_api_goal_view_generated.rs"
        )
        && root.join(".horizon-source-staged").is_file()
    {
        super::internals::widen_generated(Path::new(name), code)
    } else {
        Ok(code)
    }
}

#[cfg(test)]
mod native_api_tests {
    #[test]
    fn native_api_only_needs_registration_sources() {
        let tree = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let parts = tree.path().join("crates/horizon-mod-api/src/parts");
        std::fs::create_dir_all(&parts).unwrap();
        std::fs::write(parts.join("sample.rs"), "pub struct Sample;").unwrap();

        crate::CAPTURED_RERUNS.set(Some(Vec::new()));
        super::generate_api_registration(tree.path(), out.path()).unwrap();
        let watched = crate::CAPTURED_RERUNS.take().unwrap();
        assert!(watched.contains(&parts.display().to_string()));
        let modules =
            std::fs::read_to_string(out.path().join("parts_registration_modules.rs")).unwrap();
        assert!(modules.contains("pub use sample::*;"));
        assert!(!out.path().join("wire_guest_generated.rs").exists());
    }
}

#[cfg(test)]
mod generated_visibility_tests {
    use super::*;

    #[test]
    fn staged_game_helpers_are_widened_but_source_helpers_are_unchanged() {
        let root =
            std::env::temp_dir().join(format!("fnr-generated-visibility-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let input = "impl Game<'_> { pub(super) fn fire(&mut self) {} }";
        for name in [
            "mod_api_fire_generated.rs",
            "mod_api_goal_view_generated.rs",
        ] {
            assert_eq!(
                generated_source(&root, &Target::Client, name, input.into()).unwrap(),
                input
            );
        }
        fs::write(root.join(".horizon-source-staged"), "").unwrap();
        for name in [
            "mod_api_fire_generated.rs",
            "mod_api_goal_view_generated.rs",
        ] {
            assert_eq!(
                generated_source(&root, &Target::Client, name, input.into()).unwrap(),
                "impl Game<'_> { pub fn fire(&mut self) {} }"
            );
            assert_eq!(
                generated_source(&root, &Target::Vocab, name, input.into()).unwrap(),
                input
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod track_tests {
    use super::*;

    #[test]
    fn wire_sources_skip_directories_and_markdown() {
        let root =
            std::env::temp_dir().join(format!("fnr-wire-source-track-{}", std::process::id()));
        let nested = root.join("traits");
        fs::create_dir_all(&nested).unwrap();
        let markdown = nested.join("README.md");
        let role = nested.join("NewTrait.import");
        let source = nested.join("codec.rs");
        for path in [&markdown, &role, &source] {
            fs::write(path, "").unwrap();
        }
        crate::CAPTURED_RERUNS.set(Some(Vec::new()));
        for path in [&nested, &markdown, &role, &source] {
            track_wire_source(path);
        }
        let captured = crate::CAPTURED_RERUNS.take().unwrap();
        let watched: Vec<String> = captured
            .iter()
            .map(|path| path.replace('\\', "/"))
            .collect();
        assert!(
            watched.iter().any(|path| path.ends_with("codec.rs")),
            "{watched:?}"
        );
        assert!(
            watched.iter().any(|path| path.ends_with("NewTrait.import")),
            "{watched:?}"
        );
        assert!(
            !watched.iter().any(|path| path.ends_with("README.md")),
            "{watched:?}"
        );
        assert!(
            !watched.iter().any(|path| path.ends_with("/traits")),
            "{watched:?}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// The per-target lists `generate_output` registers before generating:
    /// Api/Vocab watch the trait roles (files and the discovery directory)
    /// and Vocab alone the parts template, while no list watches a `src`
    /// tree root or a Markdown file.
    #[test]
    #[ignore = "daily"]
    fn per_target_track_lists_watch_roles_and_template_without_docs_or_tree_roots() {
        let lists = std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
                let mut lists = Vec::new();
                for (all_game, wire_roles, parts_template) in [
                    (true, false, false),
                    (false, true, false),
                    (false, true, true),
                ] {
                    crate::CAPTURED_RERUNS.set(Some(Vec::new()));
                    let result = track_inner(&root, all_game, wire_roles, parts_template);
                    let captured = crate::CAPTURED_RERUNS.take().unwrap();
                    result.unwrap();
                    lists.push(
                        captured
                            .into_iter()
                            .map(|path| path.replace('\\', "/"))
                            .collect::<Vec<_>>(),
                    );
                }
                lists
            })
            .unwrap()
            .join()
            .unwrap();
        let (client, api, vocab) = (&lists[0], &lists[1], &lists[2]);
        let has = |list: &[String], suffix: &str| list.iter().any(|path| path.ends_with(suffix));
        for list in [client, api, vocab] {
            assert!(
                !list.iter().any(|path| path.ends_with(".md")),
                "a Markdown file is watched: {list:?}"
            );
            assert!(
                !has(list, "/crates/horizon-mod-vocab/src"),
                "the vocabulary tree root is watched: {list:?}"
            );
            assert!(
                !has(list, "/crates/horizon-mod-api/src"),
                "the mod-api tree root is watched: {list:?}"
            );
        }
        for list in [api, vocab] {
            assert!(
                has(list, "/crates/horizon-mod-vocab/src/wire/traits"),
                "the trait-roles discovery directory is not watched: {list:?}"
            );
            for extension in [".import", ".export"] {
                assert!(
                    list.iter()
                        .any(|path| path.contains("wire/traits/") && path.ends_with(extension)),
                    "a {extension} trait role is not watched: {list:?}"
                );
            }
        }
        assert!(
            !client.iter().any(|path| path.contains("wire/traits")),
            "the client watches the wire trait roles: {client:?}"
        );
        assert!(
            has(vocab, "/crates/horizon-mod-vocab/src/parts/unions.rs.in"),
            "Vocab does not watch the parts template: {vocab:?}"
        );
        for list in [client, api] {
            assert!(
                !has(list, "/crates/horizon-mod-vocab/src/parts/unions.rs.in"),
                "an unowned parts template is watched: {list:?}"
            );
        }
        assert!(
            has(client, "/crates/horizon-client/src/game"),
            "the client does not watch the game tree: {client:?}"
        );
    }
}

/// The game's side of the host traits: one module for each area file of `game/host/`.
pub(crate) fn game_host_modules(root: &Path) -> Result<String, String> {
    let mut modules = horizon_game_discovery::host_modules(root)?;
    modules.push_str(&format!(
        "mod generated {{\n{}\n}}\n",
        host::game_forwarders(root)?
    ));
    Ok(modules)
}

/// Generate the native-only raw render records, without trait dispatch or subscriptions.
pub fn generate_render(root: &Path, out_dir: &Path) -> Result<(), String> {
    let declarations = root.join(super::catalog::DECLARATIONS);
    crate::rerun_if_changed(&declarations.display());
    for module in Catalog::modules(&declarations)? {
        crate::rerun_if_changed(&declarations.join(format!("{module}.rs")).display());
    }
    crate::rerun_if_changed(
        &root
            .join("crates/horizon-mod-render/src/render.rs")
            .display(),
    );
    let source = super::dispatch::render(root, &Catalog::load_declarations(root)?)?.render_dispatch;
    use syn::spanned::Spanned;
    let file = syn::parse_file(&source).map_err(|error| error.to_string())?;
    let lines: Vec<_> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(index, _)| index + 1))
        .collect();
    let offset = |point: proc_macro2::LineColumn| lines[point.line - 1] + point.column;
    let mut records = String::from("use super::*;\n");
    for item in file.items {
        let syn::Item::Struct(record) = item else {
            continue;
        };
        let start = record
            .attrs
            .iter()
            .find(|attr| !attr.path().is_ident("doc"))
            .map_or_else(|| record.vis.span().start(), |attr| attr.span().start());
        records.push_str(&source[offset(start)..offset(record.span().end())]);
        records.push('\n');
    }
    syn::parse_file(&records).map_err(|error| error.to_string())?;
    write_if_changed(out_dir.join("native_render_generated.rs"), records)
        .map_err(|error| error.to_string())
}

#[test]
fn render_records_need_no_game_sources() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = workspace.join(format!("target/render-records-only-{}", std::process::id()));
    let declarations = root.join(super::catalog::DECLARATIONS);
    fs::create_dir_all(&declarations).unwrap();
    for entry in fs::read_dir(workspace.join(super::catalog::DECLARATIONS)).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            fs::copy(&path, declarations.join(path.file_name().unwrap())).unwrap();
        }
    }
    let raw = "crates/horizon-mod-render/src/render.rs";
    fs::create_dir_all(root.join(raw).parent().unwrap()).unwrap();
    fs::copy(workspace.join(raw), root.join(raw)).unwrap();
    assert!(!root.join("crates/horizon-client").exists());
    generate_render(&root, &root).unwrap();
    let generated = fs::read_to_string(root.join("native_render_generated.rs")).unwrap();
    let file = syn::parse_file(&generated).unwrap();
    for name in [
        "CelestialSkyEvent",
        "HandDrawnEvent",
        "RenderNeedsEvent",
        "WorldCloudsEvent",
        "WorldDrawnEvent",
        "WorldViewDrawnEvent",
        "WorldViewsEvent",
    ] {
        assert!(
            file.items
                .iter()
                .any(|item| matches!(item, syn::Item::Struct(record) if record.ident == name)),
            "missing standalone render record {name}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

pub(super) fn track(root: &Path, all_game: bool) -> Result<(), String> {
    // The wire-host and test-fixture callers read the union of the per-target
    // lists, so they watch the wire roles and the parts template too.
    track_inner(root, all_game, true, true)
}

fn track_inner(
    root: &Path,
    all_game: bool,
    wire_roles: bool,
    parts_template: bool,
) -> Result<(), String> {
    fn directory(path: &Path, extension: &str, recursive: bool) -> Result<(), String> {
        // Track the directory as well: adding a helper source or fragment changes the inputs.
        crate::rerun_if_changed(&path.display());
        for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.is_dir() && recursive {
                directory(&path, extension, recursive)?;
            } else if path.extension().is_some_and(|ext| ext == extension) {
                crate::rerun_if_changed(&path.display());
            }
        }
        Ok(())
    }
    // The vocabulary sources generation reads, file by file: the index and
    // schema walks parse every `.rs` under `src/`, the parts template is not
    // Rust, and the wire trait roles are `.import`/`.export` files. Watching
    // the directory itself would rerun generation for any file there, docs
    // included, because Cargo fingerprints directories recursively. A new
    // module arrives with an edit to a tracked parent file, and the scanned
    // subdirectories watched below still watch their own listings. The
    // trait-roles directory is the exception: a new role file arrives with
    // no parent edit, so its listing is watched below.
    fn vocabulary(root: &Path, wire_roles: bool, parts_template: bool) -> Result<(), String> {
        fn walk(directory: &Path, wire_roles: bool) -> Result<(), String> {
            for entry in fs::read_dir(directory).map_err(|e| e.to_string())? {
                let path = entry.map_err(|e| e.to_string())?.path();
                if path.is_dir() {
                    walk(&path, wire_roles)?;
                } else if path.extension().is_some_and(|ext| {
                    ext == "rs" || wire_roles && (ext == "import" || ext == "export")
                }) {
                    crate::rerun_if_changed(&path.display());
                }
            }
            Ok(())
        }
        walk(&root.join("crates/horizon-mod-vocab/src"), wire_roles)?;
        if wire_roles {
            // The discovery watch for new trait role files, which arrive
            // with no edit to a tracked parent file. The directory holds
            // only role files — its README lives beside it as
            // `wire/traits.md` — so the recursive fingerprint subsumes no
            // input generation does not read.
            let traits = root.join("crates/horizon-mod-vocab/src/wire/traits");
            if traits.is_dir() {
                crate::rerun_if_changed(&traits.display());
            }
        }
        if parts_template {
            crate::rerun_if_changed(
                &root
                    .join("crates/horizon-mod-vocab/src/parts/unions.rs.in")
                    .display(),
            );
        }
        Ok(())
    }
    vocabulary(root, wire_roles, parts_template)?;
    for retired in super::catalog::RETIRED {
        // Only while present: Cargo reruns a build script on every build for a path that doesn't
        // exist. One that appears fails the next generation, and every fresh build, such as CI's.
        let path = root.join(retired);
        if path.exists() {
            crate::rerun_if_changed(&path.display());
        }
    }
    directory(&root.join(super::catalog::DECLARATIONS), "rs", false)?;
    directory(&root.join(super::exports::DIRECTORY), "rs", false)?;
    // The parts template and the installation-token listing are Vocab
    // inputs; other targets reach the parts sources through the vocabulary
    // walk above. The directory entry also watches the template's contents.
    if parts_template {
        directory(
            &root.join("crates/horizon-mod-vocab/src/parts"),
            "rs",
            false,
        )?;
    }
    let catalog = Catalog::load(root)?;
    // Resolving a named hook outside `native_hooks/` scans every game file,
    // so the watched tree widens exactly then (and always for the client,
    // whose discovery reads the tree), never for the other targets.
    let named_scan = catalog.hooks.iter().any(|hook| {
        !super::dispatch::is_render(hook)
            && hook.target.starts_with("horizon_client::game::")
            && !hook
                .target
                .starts_with("horizon_client::game::native_hooks::")
    });
    if all_game || named_scan {
        directory(&root.join("crates/horizon-client/src/game"), "rs", true)?;
        crate::rerun_if_changed(&root.join("crates/horizon-client/src/game.rs").display());
    } else {
        directory(
            &root.join("crates/horizon-client/src/game/native_hooks"),
            "rs",
            true,
        )?;
    }
    for hook in catalog.hooks {
        // `sources` filters render hooks out of every `generate` target, and
        // the render generation watches `render.rs` itself; watching it here
        // reran api+vocab generation for a file they never read.
        if super::dispatch::is_render(&hook) {
            continue;
        }
        if let Some((krate, path)) = free_function_source(&hook.target) {
            let (module, _) = path.rsplit_once("::").ok_or("target missing module")?;
            let path = root
                .join("crates")
                .join(krate)
                .join("src")
                .join(format!("{}.rs", module.replace("::", "/")));
            crate::rerun_if_changed(&path.display());
        }
    }
    Ok(())
}
