//! Function replacement (fn-replace): `[[native.mixin]]` rows built against the prebuilt game, with no
//! game rebuild. Each function the rows target is copied out of the pinned source into one patch
//! crate (`horizon_mod_api_gen::patch`), horizon-mixins applies every mod's rows to those copies
//! in one pass (one combined copy per function, in the tool's order), rustc compiles the crate
//! against the prebuilt game and the mods, and the generated `main` installs each copy through
//! its point's replacement slot. What can't take this route is refused by name; nothing here
//! falls back to compiling the game.
use super::{api, prebuilt::Identity, Bundle, Step};
use crate::i18n::trf;
use crate::rust_toolchain::Toolchain;
use horizon_platform::mod_build::api_gen;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The patch crates' name (a lower game crate's is `<name>_<crate>`): the copies' ids and the library entry's
/// `--extern` use it. It is not `horizon_patch`, the name of the library built from them: a library and a crate
/// it links with one crate name are indistinguishable to rustc (E0519), and a registry workspace refuses two
/// packages of one name.
pub(super) const CRATE: &str = "horizon_patched";

/// The compiled patch crates, `(crate name, rlib)`, and the installation result expressions the
/// generated `main` installs.
pub(super) struct Patch {
    pub rlibs: Vec<(String, PathBuf)>,
    pub installs: Vec<String>,
}

fn install_expression(target: &str, mods: &[&str], install: &str) -> String {
    format!("({target:?}, &{mods:?}, {install})")
}

/// Preserve every requester at the launcher boundary; the generator only knows targets.
fn target_refusal(
    refused: &api_gen::patch::Refusal,
    requests: &[(String, String, String)],
) -> String {
    let owners = requests
        .iter()
        .filter(|(_, _, target)| target == &refused.target)
        .map(|(id, row, _)| format!("{id}:{row}"))
        .collect::<Vec<_>>()
        .join(", ");
    if owners.is_empty() {
        // Module and bridge ids already include their owning mod.
        return refused.to_string();
    }
    trf(
        "{code}: {owners}: {target}: {why}",
        &[
            ("code", refused.code),
            ("owners", &owners),
            ("target", &refused.target),
            ("why", &refused.why),
        ],
    )
}

/// Removes what a previous run staged at `path`: `horizon-mixins apply` refuses an `--out` that
/// already exists, and a stale directory must not pass for this run's output. A symlink is removed
/// as the link itself, never followed into the directory it names.
fn clear_output_dir(path: &Path) -> Result<(), String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if meta.is_dir() {
        fs::remove_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))
    } else {
        fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// The support modules and bridges `bundles` add to the patch crate.
fn extras(bundles: &[&Bundle]) -> Result<api_gen::patch::Extras, String> {
    let mut extras = api_gen::patch::Extras::default();
    // The names the helpers and bindings use, which a lower crate's mirror keeps imports for.
    for bundle in bundles {
        for row in &bundle.native().mixin {
            let mut texts =
                vec![fs::read_to_string(bundle.dir.join(&row.helper)).unwrap_or_default()];
            // `bindings` and every other forwarded key: their strings name types and values.
            fn strings(value: &toml::Value, out: &mut Vec<String>) {
                match value {
                    toml::Value::String(text) => out.push(text.replace('$', " ")),
                    toml::Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
                    toml::Value::Table(table) => table.values().for_each(|v| strings(v, out)),
                    _ => {}
                }
            }
            for value in row.options.values() {
                strings(value, &mut texts);
            }
            for text in texts {
                if let Ok(tokens) = text.parse::<proc_macro2::TokenStream>() {
                    api_gen::patch::idents_in(&tokens, &mut extras.idents);
                }
            }
        }
    }
    let normalize = |s: &str| s.replace('-', "_").to_ascii_lowercase();
    for bundle in bundles {
        let id = &bundle.manifest.id;
        let Some(native) = bundle.manifest.native.as_ref() else {
            continue;
        };
        for module in &native.module {
            let path = bundle.dir.join(&module.source);
            extras.modules.push(api_gen::patch::SupportModule {
                id: format!("{id}:{}", module.id),
                file: module.file.clone(),
                name: module.name.clone(),
                text: fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?,
                public: module.visibility.as_deref() == Some("pub"),
            });
        }
        for bridge in &native.bridge {
            let field = |key: &str| bridge.fields.get(key).and_then(toml::Value::as_str);
            extras.bridges.push(api_gen::patch::Bridge {
                id: format!("{id}:{}", bridge.id),
                method: format!(
                    "__horizon_mixins_{}_{}",
                    normalize(id),
                    normalize(&bridge.id)
                ),
                kind: field("kind").unwrap_or_default().to_owned(),
                target: field("target").unwrap_or_default().to_owned(),
                member: field("member").map(str::to_owned),
            });
        }
    }
    Ok(extras)
}

/// The patched sources of `projects`' `[[native.mixin]]` rows, supports modules and bridges,
/// ready to compile: one crate folder per name under `dir`.
pub(super) struct Prepared<'a> {
    pub dir: PathBuf,
    pub names: Vec<String>,
    pub installs: Vec<String>,
    /// The mods whose helpers the crates may call.
    pub bundles: Vec<&'a Bundle>,
    count: usize,
    rows: usize,
    started: std::time::Instant,
    copied: std::time::Duration,
    applied: std::time::Duration,
}

/// Builds the patch crates for `projects`' `[[native.mixin]]` rows against `game`, into `out`;
/// `None` when no mod has one. `rlibs` and `crates` are the compiled mods and their crate names,
/// which helpers may call.
#[allow(clippy::too_many_arguments)]
pub(super) fn build(
    rust: &Toolchain,
    game: &Path,
    out: &Path,
    projects: &[api::Project<'_>],
    rlibs: &HashMap<&str, super::prebuilt::Compiled>,
    crates: &HashMap<&str, String>,
    sdk: &Identity,
    rustc: impl Fn(&str) -> std::process::Command,
    verbose: bool,
    progress: &dyn Fn(Step),
) -> Result<Option<Patch>, super::Stopped> {
    let Some(prepared) = prepare(rust, game, out, projects, sdk, verbose, progress)
        .map_err(super::Stopped::preparing_patch)?
    else {
        return Ok(None);
    };
    // The patched crates, against the prebuilt game and the mods.
    let mut sources = Vec::new();
    for project in projects {
        let files = super::package::checked_files(project.bundle)?;
        let names: Vec<Names> = files
            .iter()
            .map(|(name, bytes)| Names::read_file(name, bytes))
            .collect();
        sources.push((crates[project.bundle.manifest.id.as_str()].as_str(), names));
    }
    let mut compiled = Vec::new();
    for name in &prepared.names {
        let rlib = out.join(format!("lib{name}.rlib"));
        let source = prepared.dir.join(name).join("src/lib.rs");
        let text = fs::read_to_string(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        // Link only the crates this patch can name. An embed can read any staged mod's files,
        // including those of a mod with no patch rows, so those count as inputs too.
        let (named, embeds) = named_mods(&text, &sources);
        let ids: Vec<&str> = prepared
            .bundles
            .iter()
            .map(|bundle| bundle.manifest.id.as_str())
            .filter(|id| named.contains(crates[id].as_str()))
            .collect();
        let inputs = projects
            .iter()
            .map(|project| project.bundle.manifest.id.as_str())
            .filter(|id| embeds || ids.contains(id));
        let fingerprint = fingerprint(
            sdk.commit(),
            sdk.game_features(),
            &text,
            inputs.map(|id| (crates[id].as_str(), &rlibs[id])),
        );
        let saved = rlib.with_extension("fingerprint");
        if rlib.is_file() && fs::read_to_string(&saved).ok().as_deref() == Some(&fingerprint) {
            compiled.push((name.clone(), rlib));
            continue;
        }
        let mut cmd = rustc("2024");
        cmd.args([
            "--crate-type",
            "rlib",
            "--crate-name",
            name,
            "--cap-lints",
            "allow",
        ])
        .arg("-o")
        .arg(&rlib)
        .arg(&source);
        for feature in sdk.game_features() {
            cmd.arg("--cfg").arg(format!("feature=\"{feature}\""));
        }
        // An `@` file, one argument per line: an extern per SDK crate passes Windows'
        // 32,767-character command-line limit.
        let mut externs = Vec::new();
        for (krate, library) in sdk_externs(game, sdk)? {
            externs.push(format!("--extern\n{krate}={}", library.display()));
        }
        for id in ids {
            externs.push(format!(
                "--extern\n{}={}",
                crates[id],
                rlibs[id].path.display()
            ));
        }
        let argfile = out.join(format!("{name}.externs"));
        fs::write(&argfile, externs.join("\n"))
            .map_err(|e| format!("Could not write {}: {e}", argfile.display()))?;
        let mut arg = std::ffi::OsString::from("@");
        arg.push(&argfile);
        cmd.arg(arg);
        super::run_verbose(cmd, "Compiling the patched functions", verbose, |_| {})?;
        fs::write(saved, fingerprint).map_err(|e| e.to_string())?;
        compiled.push((name.clone(), rlib));
    }
    prepared.log()?;
    Ok(Some(Patch {
        rlibs: compiled,
        installs: prepared.installs,
    }))
}

/// The crates a Rust source can refer to: its identifiers, and its literals' text, which a macro
/// could read as code. `None` when it may name any crate: it doesn't tokenize, or it says that it
/// takes code from a file that isn't a `.rs` one, which may be outside the package.
struct Names(Option<Read>);

#[derive(Default)]
struct Read {
    idents: HashSet<String>,
    literals: Vec<String>,
    /// Whether a macro this source exports may embed a file: it names one of [`EMBEDS`] other than
    /// to embed a file in its own crate, whose library covers that.
    exports_embed: bool,
}

/// The macros that embed a file as it is. Their path is relative to the file they expand in.
const EMBEDS: [&str; 2] = ["include_str", "include_bytes"];

impl Names {
    /// The names in a packaged file. One that isn't a `.rs` file can be Rust too, and a macro can
    /// hide the `path` attribute that says so. Most aren't (a readme, a texture), so what looks
    /// like an `include` in one doesn't count.
    fn read_file(name: &str, bytes: &[u8]) -> Self {
        let names = Self::read(&String::from_utf8_lossy(bytes));
        if name.ends_with(".rs") {
            return names;
        }
        let mut read = names.0.unwrap_or_default();
        read.literals
            .extend(std::str::from_utf8(bytes).map(Self::normal));
        Self(Some(read))
    }

    /// The Kelvin sign is the one character rustc's normalization (NFC) turns into an ASCII
    /// letter, and crate names are ASCII.
    fn normal(text: &str) -> String {
        text.replace('\u{212a}', "K")
    }

    fn read(source: &str) -> Self {
        let mut read = Read::default();
        let whole = source
            .parse()
            .is_ok_and(|tokens| read.collect(tokens, false));
        Self(whole.then_some(read))
    }

    fn has(&self, krate: &str) -> bool {
        self.0.as_ref().is_none_or(|read| {
            read.idents.contains(krate) || read.literals.iter().any(|text| text.contains(krate))
        })
    }

    /// Whether a crate that uses this mod source's macros may embed a file through them.
    fn exports_embed(&self) -> bool {
        self.0.as_ref().is_none_or(|read| {
            read.exports_embed
                || read
                    .literals
                    .iter()
                    .any(|text| EMBEDS.iter().any(|embed| text.contains(embed)))
        })
    }
}

impl Read {
    /// Whether all the code `tokens` stand for is in them or in `.rs` files. `in_macro` tells that
    /// they are a macro's tokens, which can end up in the macros it defines.
    fn collect(&mut self, tokens: proc_macro2::TokenStream, in_macro: bool) -> bool {
        use proc_macro2::TokenTree;
        let is = |token: Option<&TokenTree>, char| matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == char);
        // Whether the tokens before this one are `path =`, as in `#[path = "file"]`.
        let (mut path, mut path_is) = (false, false);
        // Whether the next group is a macro's tokens: `name!(..)` or `macro_rules! name { .. }`.
        let (mut called, mut defines) = (false, false);
        let mut tokens = tokens.into_iter().peekable();
        while let Some(token) = tokens.next() {
            let (after_path, after_path_is) = (path, path_is);
            (path, path_is) = (false, false);
            match token {
                TokenTree::Group(group) => {
                    if !self.collect(group.stream(), in_macro || called) {
                        return false;
                    }
                    called = false;
                }
                TokenTree::Ident(ident) => {
                    let ident = Names::normal(&ident.to_string());
                    let ident = ident.trim_start_matches("r#");
                    if ident == "include" {
                        return false;
                    }
                    if EMBEDS.contains(&ident) && (in_macro || !is(tokens.peek(), '!')) {
                        self.exports_embed = true;
                    }
                    called &= defines;
                    defines = ident == "macro_rules";
                    path = ident == "path";
                    self.idents.insert(ident.to_owned());
                }
                TokenTree::Literal(literal) => {
                    called = false;
                    let text = literal.to_string();
                    let value = syn::parse_str::<syn::LitStr>(&text).map(|literal| literal.value());
                    if after_path_is && !value.as_ref().is_ok_and(|file| file.ends_with(".rs")) {
                        return false;
                    }
                    self.literals
                        .extend(value.map(|value| Names::normal(&value)));
                    self.literals.push(Names::normal(&text));
                }
                TokenTree::Punct(punct) => {
                    // `#[path = $file]`, in a macro.
                    if after_path_is && punct.as_char() == '$' {
                        return false;
                    }
                    path_is = after_path && punct.as_char() == '=';
                    called = punct.as_char() == '!';
                }
            }
        }
        true
    }
}

/// The crates of `mods` (each with its Rust sources' names) that a patch crate's source can refer
/// to: those it names, and those their own sources name, as a macro one mod exports may expand to
/// another mod's path. And whether the crate can embed a file, itself or through such a macro.
fn named_mods<'a>(source: &str, mods: &[(&'a str, Vec<Names>)]) -> (HashSet<&'a str>, bool) {
    let source = Names::read(source);
    let mut embeds = EMBEDS.iter().any(|embed| source.has(embed));
    let mut named = HashSet::new();
    let mut unread = vec![&source];
    while let Some(names) = unread.pop() {
        for (krate, sources) in mods {
            if !named.contains(krate) && names.has(krate) {
                named.insert(*krate);
                embeds |= sources.iter().any(Names::exports_embed);
                unread.extend(sources);
            }
        }
    }
    (named, embeds)
}

/// What a compiled patch crate is made from: the game build and its features, the patched source
/// (every mod's rows are applied in it), and the mods it links or embeds files from. The toolchain and the
/// compiler settings are in the output folder's own key (`prebuilt::kept_build`).
fn fingerprint<'a>(
    commit: &str,
    features: &[String],
    source: &str,
    mods: impl Iterator<Item = (&'a str, &'a super::prebuilt::Compiled)>,
) -> String {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    for text in [commit, &features.join(","), source] {
        hash.update((text.len() as u64).to_le_bytes());
        hash.update(text);
    }
    for (krate, library) in mods {
        hash.update((krate.len() as u64).to_le_bytes());
        hash.update(krate);
        library.hash_link(&mut hash);
    }
    format!("{:x}", hash.finalize())
}

/// The SDK libraries a patch crate compiles against: the game crate and the facade crates.
pub(super) fn sdk_externs(game: &Path, sdk: &Identity) -> Result<Vec<(String, PathBuf)>, String> {
    let deps = game.join("deps");
    let mut externs = vec![(
        "horizon_client".to_owned(),
        super::prebuilt::library(&deps, "horizon_client")?,
    )];
    for krate in sdk.facade_crates() {
        if krate != "horizon_client" {
            externs.push((
                krate.to_owned(),
                super::prebuilt::facade_library(&deps, krate, sdk)?,
            ));
        }
    }
    Ok(externs)
}

impl Prepared<'_> {
    /// The build log's line for this mixin build.
    pub(super) fn log(&self) -> Result<(), String> {
        super::append_log(&trf(
            "Function replacement: {count} functions patched by {rows} mixins, without rebuilding the game (copy {copy} ms, horizon-mixins {tool} ms, compile {compile} ms, total {total} ms)",
            &[
                ("count", &self.count.to_string()),
                ("rows", &self.rows.to_string()),
                ("copy", &self.copied.as_millis().to_string()),
                (
                    "tool",
                    &(self.applied - self.copied).as_millis().to_string(),
                ),
                (
                    "compile",
                    &(self.started.elapsed() - self.applied)
                        .as_millis()
                        .to_string(),
                ),
                ("total", &self.started.elapsed().as_millis().to_string()),
            ],
        ))
    }
}

/// The published loops `bundles`' `[[native.loop]]` rows fill, with their slots in the order they
/// are asked, from the game's `loops.json`. A row naming no published loop, and a mixin that
/// replaces or redirects a filled loop's entry (anything but `HEAD` and `RETURN`, which compose
/// around the loop), are refused by name.
fn loop_slots(game: &Path, bundles: &[&Bundle]) -> Result<Vec<api_gen::patch::LoopSlots>, String> {
    use horizon_platform::mod_package::manifest::mixin::Kind;
    let rows: Vec<(
        &Bundle,
        &horizon_platform::mod_package::manifest::loops::Loop,
    )> = bundles
        .iter()
        .flat_map(|bundle| bundle.native().r#loop.iter().map(move |row| (*bundle, row)))
        .collect();
    let path = game.join(api_gen::loops::FILE);
    // A game built before published loops has no list, and so no loop a row can name.
    #[derive(serde::Deserialize)]
    struct Loops {
        loops: Vec<api_gen::loops::PublishedLoop>,
    }
    let published = match fs::read_to_string(&path) {
        Ok(text) => {
            horizon_platform::mod_package::build_data::read::<Loops>(api_gen::loops::FILE, &text)
                .map_err(|e| format!("{}: {e}", path.display()))?
                .1
                .loops
        }
        Err(_) => Vec::new(),
    };
    let mut refusals = Vec::new();
    // A loop with a mixin on its function is copied with it, slots or none.
    let mut filled: Vec<api_gen::patch::LoopSlots> = published
        .iter()
        .filter(|l| {
            let generic = l.generic_target();
            bundles
                .iter()
                .any(|b| b.native().mixin.iter().any(|m| m.target == generic))
        })
        .map(|l| api_gen::patch::LoopSlots {
            published: l.clone(),
            slots: Vec::new(),
        })
        .collect();
    let mut ordered = rows;
    ordered.sort_by(|(a, ra), (b, rb)| {
        (ra.priority, &a.manifest.id, &ra.id).cmp(&(rb.priority, &b.manifest.id, &rb.id))
    });
    for (bundle, row) in ordered {
        let id = &bundle.manifest.id;
        let Some(found) = published.iter().find(|l| l.name == row.name) else {
            let known: Vec<&str> = published.iter().map(|l| l.name.as_str()).collect();
            refusals.push(format!(
                "E_LOOP_UNKNOWN: {id}:{}: the game publishes no loop `{}`; its loops: {}",
                row.id,
                row.name,
                if known.is_empty() {
                    "none".to_owned()
                } else {
                    known.join(", ")
                }
            ));
            continue;
        };
        let path = bundle.dir.join(&row.helper);
        let helper = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let slot = api_gen::patch::LoopSlot {
            mod_id: id.clone(),
            id: row.id.clone(),
            helper,
            with: row.with.clone(),
        };
        match filled.iter_mut().find(|l| l.published.name == found.name) {
            Some(slots) => slots.slots.push(slot),
            None => filled.push(api_gen::patch::LoopSlots {
                published: found.clone(),
                slots: vec![slot],
            }),
        }
    }
    for bundle in bundles {
        for mixin in &bundle.native().mixin {
            let Some(slots) = filled.iter().find(|l| {
                !l.slots.is_empty()
                    && (l.published.entry == mixin.target
                        || (l.published.generic_target() == mixin.target
                            && mixin.kind == Kind::Overwrite))
            }) else {
                continue;
            };
            if mixin.kind == Kind::Overwrite
                || !matches!(mixin.kind, Kind::Head | Kind::Return)
                    && slots.published.entry == mixin.target
            {
                let fillers: Vec<&str> = slots.slots.iter().map(|s| s.mod_id.as_str()).collect();
                refusals.push(format!(
                    "E_LOOP_ENTRY_REPLACED: {}:{}: the {} mixin on {} would replace or bypass the published loop `{}`, filled by {}; only HEAD and RETURN mixins compose with it",
                    bundle.manifest.id,
                    mixin.id,
                    mixin.kind.name(),
                    mixin.target,
                    slots.published.name,
                    fillers.join(", ")
                ));
            }
        }
    }
    if refusals.is_empty() {
        Ok(filled)
    } else {
        Err(refusals.join("\n"))
    }
}

/// The game build's function index (`functions.json`), from its SDK at `game`: where each function
/// a row may target is in the source, and whether it can be copied. With no index for this build
/// nothing is copied: the source is never walked instead.
pub(super) fn function_index(
    game: &Path,
    commit: &str,
) -> Result<api_gen::functions::FunctionIndex, String> {
    use api_gen::functions::FILE;
    let path = game.join(FILE);
    let text = fs::read_to_string(&path).map_err(|e| {
        format!(
            "E_MIXIN_INDEX: {}: {e}: the game build's SDK has no function index, so no function can be copied; fetch the SDK again",
            path.display()
        )
    })?;
    let (build, index): (_, api_gen::functions::FunctionIndex) =
        horizon_platform::mod_package::build_data::read(FILE, &text)
            .map_err(|e| format!("E_MIXIN_INDEX: {e}"))?;
    if build.commit != commit {
        return Err(format!(
            "E_MIXIN_INDEX: {FILE} describes game build {}, not {commit}; fetch the SDK again",
            build.commit
        ));
    }
    index.checked().map_err(|e| format!("E_MIXIN_INDEX: {e}"))
}

/// Refuses any `OVERWRITE` mixin row whose target function fingerprint is missing or does not
/// match the current function span's SHA-256 in `index`, printing the current fingerprint so the
/// mod author can re-verify the overwritten body after a game update.
fn check_overwrite_fingerprints(
    bundles: &[&Bundle],
    index: &api_gen::functions::FunctionIndex,
) -> Result<(), String> {
    use horizon_platform::mod_package::manifest::mixin::Kind;
    let mut refusals = Vec::new();
    for bundle in bundles {
        for mixin in &bundle.native().mixin {
            if mixin.kind != Kind::Overwrite {
                continue;
            }
            let key = api_gen::functions::key(&mixin.target);
            let Some(function) = index.functions.get(&key) else {
                continue;
            };
            let owner = format!("{}:{}", bundle.manifest.id, mixin.id);
            match mixin.fingerprint.as_deref() {
                Some(pinned) if pinned == function.sha256 => {}
                Some(pinned) => refusals.push(trf(
                    "E_MIXIN_OVERWRITE_FINGERPRINT: {owner}: {target}: pinned fingerprint `{pinned}` does not match current `{current}`",
                    &[
                        ("owner", &owner),
                        ("target", &mixin.target),
                        ("pinned", pinned),
                        ("current", &function.sha256),
                    ],
                )),
                None => refusals.push(trf(
                    "E_MIXIN_OVERWRITE_FINGERPRINT: {owner}: {target}: OVERWRITE mixin must pin fingerprint = \"{current}\"",
                    &[
                        ("owner", &owner),
                        ("target", &mixin.target),
                        ("current", &function.sha256),
                    ],
                )),
            }
        }
    }
    if refusals.is_empty() {
        Ok(())
    } else {
        Err(refusals.join("\n"))
    }
}

/// Copies, generates and transforms the patch crates for `projects` into `out`, without
/// compiling them; `None` when no mod has a mixin, module, bridge or loop.
pub(super) fn prepare<'a>(
    rust: &Toolchain,
    game: &Path,
    out: &Path,
    projects: &[api::Project<'a>],
    sdk: &Identity,
    verbose: bool,
    progress: &dyn Fn(Step),
) -> Result<Option<Prepared<'a>>, super::Stopped> {
    let bundles: Vec<&Bundle> = projects
        .iter()
        .map(|project| project.bundle)
        .filter(|bundle| {
            bundle.needs_mixins()
                || bundle.manifest.native.as_ref().is_some_and(|n| {
                    !n.state.is_empty()
                        || !n.bridge.is_empty()
                        || !n.module.is_empty()
                        || !n.r#loop.is_empty()
                })
        })
        .collect();
    if bundles.is_empty() {
        return Ok(None);
    }
    let loops = loop_slots(game, &bundles)?;
    let requests: Vec<(String, String, String)> = bundles
        .iter()
        .flat_map(|bundle| {
            bundle.native().mixin.iter().map(|row| {
                (
                    bundle.manifest.id.clone(),
                    row.id.clone(),
                    row.target.clone(),
                )
            })
        })
        .collect();
    let rows: Vec<String> = bundles
        .iter()
        .flat_map(|bundle| bundle.native().mixin.iter().map(|row| row.target.clone()))
        .collect();
    // Built once per pin and patch, before the clock: the timing is the mixin build's own.
    let tool = if rows.is_empty() {
        None
    } else {
        let tool = super::mixins_patch::tool(rust, &progress, verbose);
        Some(tool.map_err(super::Stopped::fetching)?)
    };
    let source = super::source_until(sdk.commit(), &super::check_cancelled, progress)
        .map_err(super::Stopped::fetching)?;
    progress(Step::Mixins);
    let started = std::time::Instant::now();
    let index = function_index(game, sdk.commit())?;
    check_overwrite_fingerprints(&bundles, &index)?;
    // A filled loop's entry, or one whose loop function has rows, is copied like a mixin's target,
    // with the loop's body.
    let targets: Vec<String> = rows
        .iter()
        .cloned()
        .chain(loops.iter().map(|l| l.published.entry.clone()))
        .collect();
    let loop_count = loops.iter().filter(|l| !l.slots.is_empty()).count();
    let slot_count = loops.iter().map(|l| l.slots.len()).sum::<usize>();
    // The generator refuses targets the staged game cannot replace.
    let mut extras = extras(&bundles)?;
    extras.loops = loops;
    let generated = api_gen::patch::generate(&source, CRATE, &targets, &extras, &index);
    let refusals: Vec<String> = match &generated {
        Ok(_) => Vec::new(),
        Err(refused) => refused
            .iter()
            .map(|r| target_refusal(r, &requests))
            .collect(),
    };
    if !refusals.is_empty() {
        return Err(refusals.join("\n").into());
    }
    let generated = generated.expect("no refusals");
    let ids: HashMap<&str, &str> = generated
        .patched
        .iter()
        .map(|p| (p.target.as_str(), p.id.as_str()))
        .collect();
    // The workspace horizon-mixins plans against: one patch crate per game crate with copies.
    let workspace = out.join("patch-workspace");
    clear_output_dir(&workspace)?;
    let write = |path: PathBuf, text: &str| {
        fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
    };
    let names: Vec<&str> = generated
        .libs
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    fs::create_dir_all(&workspace).map_err(|e| e.to_string())?;
    write(
        workspace.join("Cargo.toml"),
        &format!(
            "[workspace]\nmembers = [{}]\nresolver = \"2\"\n",
            names
                .iter()
                .map(|n| format!("\"{n}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    )?;
    write(
        workspace.join("Cargo.lock"),
        &format!(
            "# Generated by the launcher.\nversion = 4\n{}",
            names
                .iter()
                .map(|n| format!("\n[[package]]\nname = \"{n}\"\nversion = \"0.0.0\"\n"))
                .collect::<String>()
        ),
    )?;
    write(workspace.join(".horizon-revision"), sdk.commit())?;
    for (name, lib) in &generated.libs {
        let package = workspace.join(name);
        fs::create_dir_all(package.join("src")).map_err(|e| e.to_string())?;
        write(
            package.join("Cargo.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\npath = \"src/lib.rs\"\n"
            ),
        )?;
        write(package.join("src/lib.rs"), lib)?;
    }
    // Each mod's rows, retargeted at the copies, as the tool's bundles.
    let mods = out.join("patch-mods");
    clear_output_dir(&mods)?;
    for bundle in bundles
        .iter()
        .filter(|bundle| !bundle.native().mixin.is_empty())
    {
        let dir = mods.join(&bundle.manifest.id);
        super::package::copy_tool_input(bundle, &dir)?;
        let mut rows = bundle.native().mixin.clone();
        for row in &mut rows {
            row.target = ids[row.target.as_str()].to_owned();
            // Launcher-checked pin; horizon-mixins does not accept a `fingerprint` key.
            row.fingerprint = None;
        }
        let mut manifest = toml::Table::new();
        manifest.insert(
            "mod".into(),
            toml::Value::Table(toml::Table::from_iter([
                ("id".into(), bundle.manifest.id.clone().into()),
                ("version".into(), bundle.manifest.version.clone().into()),
            ])),
        );
        manifest.insert(
            "compatibility".into(),
            toml::Value::Table(toml::Table::from_iter([(
                "horizon_revision".into(),
                sdk.commit().to_owned().into(),
            )])),
        );
        manifest.insert(
            "injection".into(),
            toml::Value::try_from(&rows).map_err(|e| e.to_string())?,
        );
        write(
            dir.join("horizon-mixin.toml"),
            &toml::to_string(&manifest).map_err(|e| e.to_string())?,
        )?;
    }
    let copied = started.elapsed();
    // A repeated build in one folder finds the last run's output: clear it unconditionally, so apply
    // never stages into an existing `--out` and no stale copy survives a run with no tool.
    let patched = out.join("patch-applied");
    clear_output_dir(&patched)?;
    // With no rows (only modules or bridges), the crate compiles as generated.
    let patched = if let Some(tool) = &tool {
        super::run_verbose(
            super::apply(rust, tool, &workspace, &mods, &patched),
            "Applying the mixins to their functions",
            verbose,
            |_| {},
        )?;
        patched
    } else {
        workspace.clone()
    };
    let applied = started.elapsed();
    // What is left is compiling again.
    progress(Step::PrebuiltMods(None));
    if loop_count > 0 {
        super::append_log(&trf(
            "Published loops: {loops} filled by {slots} mod slots",
            &[
                ("loops", &loop_count.to_string()),
                ("slots", &slot_count.to_string()),
            ],
        ))?;
    }
    Ok(Some(Prepared {
        dir: patched,
        names: names.iter().map(|name| name.to_string()).collect(),
        installs: generated
            .patched
            .iter()
            .filter_map(|p| {
                let mut mods = requests
                    .iter()
                    .filter(|(_, _, target)| target == &p.target)
                    .map(|(id, _, _)| id.as_str())
                    .collect::<Vec<_>>();
                // Published loop copies carry their slot owners too.
                for l in &extras.loops {
                    if l.published.entry == p.target {
                        mods.extend(l.slots.iter().map(|slot| slot.mod_id.as_str()));
                    }
                }
                mods.sort_unstable();
                mods.dedup();
                Some(install_expression(&p.target, &mods, p.install.as_ref()?))
            })
            .collect(),
        bundles,
        count: generated.patched.len(),
        rows: rows.len(),
        started,
        copied,
        applied,
    }))
}

#[cfg(test)]
mod refusal_tests {
    #[test]
    fn a_stale_patch_applied_directory_is_cleared_before_apply() {
        let out = tempfile::tempdir().unwrap();
        let patched = out.path().join("patch-applied");
        std::fs::create_dir_all(patched.join("nested")).unwrap();
        std::fs::write(patched.join("stale.rs"), "fn stale() {}").unwrap();
        std::fs::write(patched.join("nested").join("also-stale.rs"), "").unwrap();
        super::clear_output_dir(&patched).unwrap();
        assert!(
            !patched.exists(),
            "a stale patch-applied directory must not survive: apply refuses an existing --out"
        );
        // A fresh or already-cleared path is not an error, so every run can clear unconditionally.
        super::clear_output_dir(&patched).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_stale_patch_applied_symlink_is_removed_not_followed() {
        let out = tempfile::tempdir().unwrap();
        let target = out.path().join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.rs"), "keep").unwrap();
        let patched = out.path().join("patch-applied");
        std::os::unix::fs::symlink(&target, &patched).unwrap();
        super::clear_output_dir(&patched).unwrap();
        assert!(patched.symlink_metadata().is_err());
        assert!(target.join("keep.rs").is_file(), "the link's target stays");
    }

    #[test]
    fn a_missing_or_foreign_function_index_is_refused_by_name() {
        let game = tempfile::tempdir().unwrap();
        let commit = "c".repeat(40);
        let error = super::function_index(game.path(), &commit).unwrap_err();
        assert!(
            error.starts_with("E_MIXIN_INDEX: ") && error.contains("no function index"),
            "{error}"
        );
        let write = |commit: &str| {
            std::fs::write(
                game.path().join("functions.json"),
                format!(
                    r#"{{"schema":1,"build":{{"commit":"{commit}"}},"crates":{{}},"functions":{{}},"refused":{{}}}}"#
                ),
            )
            .unwrap();
        };
        write(&"d".repeat(40));
        let error = super::function_index(game.path(), &commit).unwrap_err();
        assert!(
            error.starts_with("E_MIXIN_INDEX: functions.json describes game build dddd"),
            "{error}"
        );
        write(&commit);
        assert_eq!(
            super::function_index(game.path(), &commit).unwrap(),
            Default::default()
        );
        // A tampered index whose module the copy would write as Rust is refused, not a panic.
        std::fs::write(
            game.path().join("functions.json"),
            format!(
                r#"{{"schema":1,"build":{{"commit":"{commit}"}},"crates":{{"horizon_client":{{"library":"horizon_client","modules":{{"horizon_client::game":[]}}}}}},"functions":{{"horizon_client::game::f":{{"module":"horizon_client::not a path!","file":"crates/horizon-client/src/game.rs","span":[0,1],"signature_hash":"","sha256":""}}}},"refused":{{}}}}"#
            ),
        )
        .unwrap();
        let error = super::function_index(game.path(), &commit).unwrap_err();
        assert!(
            error.starts_with("E_MIXIN_INDEX: functions.json: function `horizon_client::game::f` is in `horizon_client::not a path!`"),
            "{error}"
        );
    }

    #[test]
    fn generated_install_passes_owners_and_result_to_startup_gate() {
        assert_eq!(
            super::install_expression("game::tick", &["first", "second"], "patch::install()"),
            r#"("game::tick", &["first", "second"], patch::install())"#
        );
        // The patch library's entry module hands its installs to the loader, which passes them
        // to the startup gate before any mod's entries are registered.
        let template =
            include_str!("../../../crates/horizon-client/src/native_mod_entry.rs.template");
        let installs = template.find("fn installs()").unwrap();
        assert!(template[installs..].find("/* MOD_REDIRECTS */").is_some());
    }

    #[test]
    fn target_refusal_names_every_requesting_row() {
        let refused = super::api_gen::patch::Refusal {
            code: "E_MIXIN_NOT_REPLACEABLE",
            target: "game::tick".into(),
            why: "no slot".into(),
        };
        let requests = vec![
            ("first".into(), "before".into(), "game::tick".into()),
            ("second".into(), "after".into(), "game::tick".into()),
            ("other".into(), "row".into(), "game::other".into()),
        ];
        assert_eq!(
            super::target_refusal(&refused, &requests),
            "E_MIXIN_NOT_REPLACEABLE: first:before, second:after: game::tick: no slot"
        );
    }

    #[test]
    fn overwrite_fingerprint_pin_matches_or_prints_current_fingerprint() {
        use horizon_platform::mod_package::manifest::{mixin, Manifest};
        let current = "b".repeat(64);
        let stale = "a".repeat(64);
        let mut index = super::api_gen::functions::FunctionIndex::default();
        index.functions.insert(
            "horizon_client::game::Game::tick".into(),
            super::api_gen::functions::Function {
                module: "horizon_client::game".into(),
                file: "crates/horizon-client/src/game.rs".into(),
                span: [0, 10],
                signature_hash: "sig".into(),
                sha256: current.clone(),
            },
        );
        let bundle_with = |fingerprint: Option<String>| {
            let text = format!(
                "id='sample'\nname='Sample'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{0}'\nmixins='{0}'\n",
                "c".repeat(40)
            );
            let mut manifest = Manifest::parse(&text).unwrap();
            manifest.native.as_mut().unwrap().mixin.push(mixin::Mixin {
                id: "replace_tick".into(),
                target: "horizon_client::game::Game::tick".into(),
                kind: mixin::Kind::Overwrite,
                helper: "src/tick.rs".into(),
                fingerprint,
                options: toml::Table::new(),
            });
            super::Bundle {
                dir: std::path::PathBuf::new(),
                manifest,
            }
        };

        let matched = bundle_with(Some(current.clone()));
        super::check_overwrite_fingerprints(&[&matched], &index).unwrap();

        let unpinned = bundle_with(None);
        let err = super::check_overwrite_fingerprints(&[&unpinned], &index).unwrap_err();
        assert!(
            err.contains("E_MIXIN_OVERWRITE_FINGERPRINT")
                && err.contains("sample:replace_tick")
                && err.contains(&current),
            "{err}"
        );

        let mismatched = bundle_with(Some(stale.clone()));
        let err = super::check_overwrite_fingerprints(&[&mismatched], &index).unwrap_err();
        assert!(
            err.contains("E_MIXIN_OVERWRITE_FINGERPRINT")
                && err.contains(&stale)
                && err.contains(&current),
            "{err}"
        );
    }
}

#[cfg(test)]
mod reuse_tests {
    use super::super::prebuilt::Compiled;

    /// The fingerprint of a patch crate with `source`, beside mods `alpha` and `beta` whose
    /// libraries were built from the given inputs.
    fn kept(source: &str, alpha: &str, beta: &str) -> String {
        let mods = [
            ("fnr_alpha", Compiled::built_from(alpha)),
            ("fnr_beta", Compiled::built_from(beta)),
        ];
        super::fingerprint(
            "commit",
            &[],
            source,
            mods.iter()
                .filter(|(krate, _)| super::Names::read(source).has(krate))
                .map(|(krate, library)| (*krate, library)),
        )
    }

    #[test]
    fn a_patch_crate_is_kept_until_its_source_or_a_mod_it_names_changes() {
        let source = "fn tick() { fnr_alpha::note(1); }";
        let first = kept(source, "a1", "b1");
        assert_eq!(first, kept(source, "a1", "b2"), "beta isn't named");
        assert_ne!(first, kept(source, "a2", "b1"), "alpha is linked");
        let edited = "fn tick() { fnr_alpha::note(2); }";
        assert_ne!(first, kept(edited, "a1", "b1"));
    }

    #[test]
    fn a_mod_that_only_a_linked_mods_macro_names_is_linked() {
        let beta = "macro_rules! call { () => { fnr_beta::value() } }";
        let mods = [
            ("fnr_alpha", vec![super::Names::read(beta)]),
            ("fnr_beta", vec![super::Names::read("pub fn value() {}")]),
            (
                "fnr_gamma",
                vec![super::Names::read("use fnr_alpha::call;")],
            ),
        ];
        let through = super::named_mods("fn f() { fnr_alpha::call!() }", &mods);
        assert_eq!(through, (["fnr_alpha", "fnr_beta"].into(), false));
        let direct = super::named_mods("fn f() { fnr_beta::value() }", &mods);
        assert_eq!(direct, (["fnr_beta"].into(), false));
    }

    #[test]
    fn a_patch_crate_that_can_embed_a_file_depends_on_every_mod() {
        let embeds = |source: &str, alpha: &str| {
            let mods = [
                ("fnr_alpha", vec![super::Names::read(alpha)]),
                ("fnr_beta", vec![super::Names::read("pub fn value() {}")]),
            ];
            super::named_mods(source, &mods).1
        };
        for embed in ["include_str", "include_bytes"] {
            let direct = format!("const FILE: &[u8] = {embed}!(\"../a.txt\");");
            assert!(embeds(&direct, ""), "{embed}");
            let call = "fn f() { fnr_alpha::read!() }";
            for alpha in [
                // The path is relative to the patch crate, and needn't name the mod it is in.
                format!(
                    "macro_rules! read {{ () => {{ {embed}!(concat!(\"../be\", \"ta/a\")) }} }}"
                ),
                format!("define! {{ read {embed}!(\"../beta/a\") }}"),
                format!("pub use std::{embed} as read;"),
            ] {
                assert!(embeds(call, &alpha), "{alpha}");
                assert!(!embeds("fn f() {}", &alpha), "alpha isn't named: {alpha}");
            }
            // The mod's own library covers the files it embeds itself.
            let own =
                format!("const FILE: &[u8] = {embed}!(\"../a.txt\"); fn f() {{ if !g!() {{}} }}");
            assert!(!embeds(call, &own), "{own}");
        }
    }

    #[test]
    fn a_mod_named_in_any_form_is_linked() {
        for source in [
            "use fnr_alpha as a;",
            "fn f() { g!({ [r#fnr_alpha::X] }) }",
            r#"fn f() { g!("fnr_alpha::X") }"#,
            r#"fn f() { g!("\x66nr_alpha::X") }"#,
            "fn f( {",
            "mod kept; include!(\"glue.toml\");",
            "#[path = \"glue.toml\"] mod glue;",
            "macro_rules! m { ($f:literal) => { #[path = $f] mod glue; } }",
        ] {
            assert!(super::Names::read(source).has("fnr_alpha"), "{source}");
        }
        // Rust reads the Kelvin sign as `K`.
        assert!(super::Names::read("use fnr_\u{212a}::X;").has("fnr_K"));
        let other = "#[path = \"b.rs\"] mod b; fn f() { fnr_alpha_two::x() } // fnr_alpha";
        assert!(!super::Names::read(other).has("fnr_alpha"));
    }

    #[test]
    fn a_mod_named_in_a_packaged_file_of_any_kind_is_linked() {
        // As `#[$name = "glue.toml"] mod glue;` in a macro reads it.
        let glue = "macro_rules! invoke { () => { fnr_alpha::value() } }";
        let has = |name: &str, bytes: &[u8]| super::Names::read_file(name, bytes).has("fnr_alpha");
        assert!(has("src/glue.toml", glue.as_bytes()));
        assert!(has("src/glue", format!("#!/it's\n{glue}").as_bytes()));
        // Files that aren't Rust don't link every mod.
        assert!(!has("README.md", b"It doesn't include any other mod."));
        assert!(!has("assets/icon.png", b"\x89PNG\r\n\x1a\n\xff\""));
    }
}
