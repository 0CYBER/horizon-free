//! What a code mod uses of the surface (design-fit.md 10.2): the scan of its source against the
//! pinned SDK's `surface.json`, the table `build` packs as `uses.json`, and `check`'s summary.
use crate::sdk_fetch::PinnedSdk;
use horizon_mod_package::scan::{attach_game_code, read_mod_input};
use horizon_mod_package::{
    Manifest, Package,
    index::native,
    manifest::{MANIFEST, MAX_MANIFEST, MAX_SOURCE_BYTES, MAX_USES, revision},
};
use mod_source::mod_uses::{ModInput, ReadError};
use mod_surface::child::ChildEntry;
use mod_surface::uses::{
    self, Built, ManifestFacts, Origin, USES_FILE, Uses, UsesTable, uses_contained,
};
use mod_surface::{Surface, leaf};
use std::collections::BTreeMap;
use std::path::Path;

/// The surface export a fetched SDK holds: parsed from the verified bytes retained on `sdk` on
/// first use and cached there, so later calls in the same run never reopen `sdk.surface`.
pub(crate) fn surface_of(sdk: &PinnedSdk) -> Result<&Surface, String> {
    match sdk.surface_parsed.get_or_init(|| {
        Surface::read(&sdk.surface_bytes).map_err(|e| format!("{}: {e}", sdk.surface.display()))
    }) {
        Ok(surface) => Ok(surface),
        Err(e) => Err(e.clone()),
    }
}

/// What the scan of a mod folder found.
pub(crate) enum Scanned {
    /// What the mod uses of the surface.
    Uses(Uses),
    /// The scan cannot describe a bridge, module or state table.
    Exact(String),
    /// The scan cannot judge the source (a computed `include!`, a file it does not read, more
    /// source than it reads, a file it cannot parse): why. The mod can still build without a table.
    Unread(String),
}

/// The mod folder at `root` read for the scan, or what the scan answers without one. A folder
/// that cannot be read at all, or a manifest that fails the typed reader, is an error.
fn read(root: &Path) -> Result<Result<ModInput, Scanned>, String> {
    match read_mod_input(root) {
        Ok(input) => Ok(Ok(input)),
        Err(ReadError::Exact(why)) => Ok(Err(Scanned::Exact(why))),
        Err(e @ (ReadError::Io { .. } | ReadError::Manifest(_))) => Err(e.to_string()),
        Err(e) => Ok(Err(Scanned::Unread(e.to_string()))),
    }
}

/// `build`'s game-code fingerprints, loaded only when one of `ids` is a `game:*` entry (an
/// API-only table never downloads build data); an empty map when none is.
pub(crate) fn game_fingerprints_for<'a>(
    project: &Path,
    build: &str,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeMap<String, String>, String> {
    if !ids.into_iter().any(mod_surface::uses::is_game_code_id) {
        return Ok(BTreeMap::new());
    }
    let dir = crate::sdk_fetch::build_data(project, build)?;
    mod_surface::build_data::game_fingerprints(&dir)
}

/// What the mod at `root` uses of `surface`, including `game:*` entries resolved from
/// `game_fingerprints` for declared mixins, loops and internals.
pub(crate) fn scan_with_game(
    entry: ChildEntry,
    root: &Path,
    surface: &Surface,
    game_fingerprints: &BTreeMap<String, String>,
) -> Result<Scanned, String> {
    let input = match read(root)? {
        Ok(input) => input,
        Err(scanned) => return Ok(scanned),
    };
    // A hook can change its contract without changing its Rust signature. Record the
    // originating SDK's version for each used hook without asking authors to list them.
    let manifest = ManifestFacts {
        names: input.manifest_names,
        hook_versions: surface
            .hooks
            .iter()
            .filter_map(|h| Some((h.id.strip_prefix("hook:")?.to_owned(), h.contract.version)))
            .collect(),
    };
    let mut uses = match uses_contained(
        entry,
        input.sources.iter().map(|(p, t)| (p.as_str(), t.as_str())),
        &manifest,
        surface,
    ) {
        Ok(uses) => uses,
        Err(e) => return Ok(Scanned::Unread(e.to_string())),
    };
    if let Err(why) = attach_game_code(&mut uses, &input.game_code, game_fingerprints) {
        return Ok(Scanned::Unread(why));
    }
    Ok(Scanned::Uses(uses))
}

/// What the mod at `root` uses of `sdk`'s surface and build-data game-code fingerprints.
pub(crate) fn scan_for_sdk(
    entry: ChildEntry,
    root: &Path,
    sdk: &PinnedSdk,
) -> Result<Scanned, String> {
    let surface = surface_of(sdk)?;
    let input = match read(root)? {
        Ok(input) => input,
        Err(scanned) => return Ok(scanned),
    };
    let game_fingerprints = if input.game_code.is_empty() {
        BTreeMap::new()
    } else {
        let build_data = crate::sdk_fetch::build_data(root, &sdk.build)?;
        mod_surface::build_data::game_fingerprints(&build_data)?
    };
    scan_with_game(entry, root, surface, &game_fingerprints)
}

fn cargo_table(bytes: &[u8]) -> Option<toml::Table> {
    toml::from_str(std::str::from_utf8(bytes).ok()?).ok()
}

/// What the tool cannot judge, even with a table. The launcher can try some patches.
fn scan_limit(manifest: &Manifest, cargo: Option<&toml::Table>) -> Option<String> {
    let n = manifest.native.as_ref()?;
    let reason = if !n.state.is_empty() {
        "[[native.state]]"
    } else if manifest.internals.is_empty() && cargo.is_some_and(native::has_internals_dependency) {
        "horizon-internals without declared internals"
    } else {
        let why = manifest.exact_build_reason()?;
        return Some(format!(
            "Cannot scan this mod because {why}. Plan to rebuild for each Nightly. The launcher may try eligible modules and INVOKE bridges on the same game version."
        ));
    };
    Some(format!(
        "Nightly compatibility: exact-build-only ({reason}). Rebuild for each Nightly."
    ))
}

pub(crate) fn fits_limit(manifest: &Manifest, path: &Path) -> Option<String> {
    manifest.native.as_ref()?;
    let cargo = cargo_bytes(path);
    scan_limit(manifest, cargo.as_deref().and_then(cargo_table).as_ref())
}

fn cargo_bytes(path: &Path) -> Option<Vec<u8>> {
    if path.is_dir() {
        crate::bounded::read(&path.join("Cargo.toml"), MAX_SOURCE_BYTES)
            .ok()
            .map(String::into_bytes)
    } else {
        Package::entry(path, "Cargo.toml", MAX_SOURCE_BYTES)
            .ok()
            .flatten()
    }
}

fn missing_fingerprint(manifest: &Manifest, table: &UsesTable) -> Option<String> {
    let n = manifest.native.as_ref()?;
    // UsesTable::read sorts by id.
    n.mixin
        .iter()
        .map(|m| uses::game_fn_id(&m.target))
        .chain(n.r#loop.iter().map(|l| uses::game_loop_id(&l.name)))
        .chain(
            manifest
                .internals
                .iter()
                .map(|i| uses::game_internal_id(i.kind.as_deref().unwrap_or("any"), &i.path)),
        )
        .find(|id| table.entries.binary_search_by(|e| e.id.cmp(id)).is_err())
}

pub(crate) fn package_hint(path: &Path, skipped: Option<String>) -> Option<String> {
    let bytes = Package::entry(path, MANIFEST, MAX_MANIFEST).ok()??;
    let manifest = Manifest::parse(std::str::from_utf8(&bytes).ok()?).ok()?;
    let cargo = cargo_bytes(path);
    let uses = skipped.map_or_else(|| Package::entry(path, USES_FILE, MAX_USES), Err);
    compatibility_hint(
        &manifest,
        cargo.as_deref(),
        uses.as_ref().map(|b| b.as_deref()).map_err(|e| e.as_str()),
    )
}

pub(crate) fn converter_advice(manifest: &Manifest) -> Option<String> {
    let tool = manifest.wasm.as_ref()?.built_with()?;
    Some(format!(
        "Check the documentation for {tool:?}, the converter that made this package."
    ))
}

pub(crate) fn compatibility_hint(
    manifest: &Manifest,
    cargo: Option<&[u8]>,
    uses: Result<Option<&[u8]>, &str>,
) -> Option<String> {
    let cargo = cargo.and_then(cargo_table);
    if let Some(reason) = scan_limit(manifest, cargo.as_ref()) {
        return Some(reason);
    }
    let native = manifest.native.as_ref();
    let pin = native.map(|n| n.horizon.as_str()).or_else(|| {
        cargo
            .as_ref()?
            .get("package")?
            .get("metadata")?
            .get("horizon")?
            .get("sdk")?
            .as_str()
            .filter(|pin| revision(pin))
    });
    if native.is_none() && manifest.wasm.is_none() {
        return None;
    }
    let command = if native.is_some() {
        "cargo horizon-mod build"
    } else {
        "cargo horizon-mod build --wasm"
    };
    let converter = converter_advice(manifest);
    let rebuild = |problem: &str| {
        if let Some(advice) = &converter {
            return Some(format!(
                "Compatibility evidence: {problem}. Compatibility with other builds is unknown. {advice}"
            ));
        }
        Some(format!(
            "Compatibility evidence: {problem}. Compatibility with other builds is unknown. Rebuild the original project against its pinned SDK with `{command}`, then check the new package."
        ))
    };
    let table = match uses {
        Err(error) => return rebuild(&format!("uses.json unavailable: {error}")),
        Ok(None) => return rebuild("missing uses.json"),
        Ok(Some(bytes)) => match UsesTable::read(bytes) {
            Ok(table) => table,
            Err(error) => return rebuild(&format!("invalid uses.json: {error}")),
        },
    };
    if !revision(&table.made_for) {
        return rebuild("invalid uses.json SDK revision");
    }
    if let Some(p) = pin.filter(|&p| table.made_for != p) {
        return rebuild(&format!(
            "uses.json was made for SDK {}, but the package pins {p}",
            table.made_for
        ));
    }
    if let Some(id) = missing_fingerprint(manifest, &table) {
        return rebuild(&format!("uses.json lacks the fingerprint for {id}"));
    }
    if table.entries.is_empty() {
        if converter.is_some() {
            return rebuild("uses.json lists no API items");
        }
        return Some(format!(
            "Compatibility evidence: uses.json lists no API items. Compatibility with other builds is unknown. If the source uses the API, check the scan with `cargo horizon-mod check --uses` before rebuilding against the pinned SDK with `{command}`."
        ));
    }
    if table.entries.iter().any(|e| {
        e.id.is_empty()
            || !(matches!(e.hash.len(), 32 | 64)
                || e.id.starts_with("game:internal:") && e.hash.len() == 16)
            || !e
                .hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }) {
        return rebuild("invalid uses.json item or hash");
    }
    if native.is_none() {
        if converter.is_some() && pin.is_none() {
            return rebuild("no SDK pin to compare with uses.json");
        }
        return pin.is_none().then(|| "Compatibility evidence: no SDK pin to compare with uses.json. Check made_for against the original project.".into());
    }
    if table.entries.iter().any(|e| uses::is_game_code_id(&e.id)) {
        return Some("Nightly compatibility: unknown. The launcher checks game-code fingerprints against the target build.".into());
    }
    let Some(cargo) = cargo else {
        return Some("Nightly compatibility: unknown (could not read Cargo.toml).".into());
    };
    if !native::has_mod_api_dependency(&cargo) {
        return Some("Nightly compatibility: unavailable (Cargo.toml is missing a [dependencies] entry for horizon-mod-api).".into());
    }
    if native::all_dependencies(&cargo)
        .any(|(key, value)| native::check_sdk_dependency(key, value).is_err())
    {
        return Some("Nightly compatibility: unavailable (Cargo.toml must use pinned SDK paths under .horizon/sdk/api/crates).".into());
    }
    Some("Nightly compatibility: portable. Carries forward automatically across Nightlies while the API items it uses stay unchanged. No daily rebuild needed.".into())
}

/// `Greeter uses 14 items of the API (6 hooks, 5 methods, 3 types). Made for nightly-….`, then
/// what the author should know about how it builds each struct.
pub(crate) fn summary(name: &str, uses: &Uses, sdk_name: &str) -> String {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for used in &uses.items {
        *kinds.entry(kind_word(&used.entry.id)).or_default() += 1;
    }
    let counts: Vec<String> = kinds
        .iter()
        .map(|(word, count)| format!("{count} {}", plural(word, *count)))
        .collect();
    let mut text = format!(
        "{name} uses {} {} of the API ({}). Made for {sdk_name}.\n",
        uses.items.len(),
        plural("item", uses.items.len()),
        counts.join(", ")
    );
    for note in uses.items.iter().filter_map(|used| used.note.as_deref()) {
        text.push_str(note);
        text.push('\n');
    }
    text
}

/// `check --uses`: each item with the place that brought it in.
pub(crate) fn list(uses: &Uses) -> String {
    let mut text = String::new();
    for used in &uses.items {
        let built = match used.entry.built {
            Some(Built::Full) => "  built field by field",
            Some(Built::Base) => "  built with `..`",
            _ => "",
        };
        text.push_str(&format!(
            "{}  {}{built}\n",
            used.entry.id,
            place(&used.origin)
        ));
    }
    text
}

/// Where an item came into the list.
pub(crate) fn place(origin: &Origin) -> String {
    match origin {
        Origin::Source { file, line } => format!("{file}:{line}"),
        Origin::Manifest => horizon_mod_package::manifest::MANIFEST.to_owned(),
        Origin::Via(id) => format!("through {}", leaf(id)),
    }
}

/// The word for an id's kind, as the summary counts it.
fn kind_word(id: &str) -> &'static str {
    match id.split_once(':') {
        Some(("hook", rest)) if rest.contains('.') => "hook argument",
        Some(("hook", _)) => "hook",
        Some(("trait", _)) => "trait",
        Some(("method" | "handle", _)) => "method",
        Some(("assoc", _)) => "associated item",
        Some(("fn", _)) => "function",
        Some(("macro", _)) => "macro",
        Some(("part", _)) => "Part kind",
        Some(("capability", _)) => "capability",
        Some(("type", rest)) if rest.contains('.') => "field or variant",
        Some(("type", _)) => "type",
        _ => "item",
    }
}

fn plural(word: &str, count: usize) -> String {
    match (word, count) {
        (_, 1) => word.to_owned(),
        ("field or variant", _) => "fields or variants".to_owned(),
        ("associated item", _) => "associated items".to_owned(),
        ("hook argument", _) => "hook arguments".to_owned(),
        ("Part kind", _) => "Part kinds".to_owned(),
        _ => format!("{word}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIN: &str = "0123456789abcdef0123456789abcdef01234567";
    const API_CARGO: &[u8] =
        b"[dependencies]\nhorizon-mod-api = { path = '.horizon/sdk/api/crates/horizon-mod-api' }";

    fn native_manifest(top: &str, patches: &str) -> Manifest {
        Manifest::parse(&format!(
            "id = 'greeter'\nname = 'Greeter'\nversion = '0.1.0'\napi = '0.2'\ncapabilities = ['registries']\n{top}\n\
             [native]\ngame = '26.3'\nhorizon = '{PIN}'\nmixins = '{PIN}'\n{patches}"
        ))
        .unwrap()
    }

    #[test]
    fn native_api_only_mod_with_uses_is_portable() {
        let manifest = native_manifest("", "");
        let uses = crate::tests::usage_table(PIN);
        assert_eq!(
            compatibility_hint(&manifest, Some(API_CARGO), Ok(Some(uses.as_bytes()))).as_deref(),
            Some(
                "Nightly compatibility: portable. Carries forward automatically across Nightlies while the API items it uses stay unchanged. No daily rebuild needed."
            )
        );
    }

    #[test]
    fn native_mod_with_uses_requires_an_unconditional_api_dependency() {
        let manifest = native_manifest("", "");
        let uses = crate::tests::usage_table(PIN);
        for cargo in [
            b"[dependencies]\nserde = '1'".as_slice(),
            b"[target.'cfg(unix)'.dependencies]\nhorizon-mod-api = { path = '.horizon/sdk/api/crates/horizon-mod-api' }",
        ] {
            assert_eq!(
                compatibility_hint(&manifest, Some(cargo), Ok(Some(uses.as_bytes()))).as_deref(),
                Some("Nightly compatibility: unavailable (Cargo.toml is missing a [dependencies] entry for horizon-mod-api).")
            );
        }
        let alias = b"[dependencies]\napi = { package = 'horizon-mod-api', path = '.horizon/sdk/api/crates/horizon-mod-api' }";
        assert!(
            compatibility_hint(&manifest, Some(alias), Ok(Some(uses.as_bytes())))
                .unwrap()
                .starts_with("Nightly compatibility: portable.")
        );
    }

    #[test]
    fn native_mod_with_uses_requires_pinned_sdk_sources() {
        let manifest = native_manifest("", "");
        let uses = crate::tests::usage_table(PIN);
        let points = [
            API_CARGO,
            b"\n[target.'cfg(unix)'.build-dependencies]\npoints = { package = 'horizon-mod-points', version = '1' }",
        ]
        .concat();
        for cargo in [
            b"[dependencies]\nhorizon-mod-api = '1'".as_slice(),
            b"[dependencies]\nhorizon-mod-api = { path = '../horizon-mod-api' }",
            points.as_slice(),
        ] {
            assert_eq!(
                compatibility_hint(&manifest, Some(cargo), Ok(Some(uses.as_bytes()))).as_deref(),
                Some(
                    "Nightly compatibility: unavailable (Cargo.toml must use pinned SDK paths under .horizon/sdk/api/crates)."
                )
            );
        }
    }

    #[test]
    fn game_code_needs_fingerprints_but_raw_internals_pin_the_build() {
        let mixin = native_manifest(
            "",
            "[[native.mixin]]\nid = 'on_tick'\ntarget = 'Game::tick'\nkind = 'HEAD'\nhelper = 'src/tick.rs'\n",
        );
        let internals =
            native_manifest("internals = [{ path = 'horizon_client::game::Game' }]", "");
        let loops = native_manifest(
            "",
            "[[native.loop]]\nid='l'\nloop='block_entities.tick'\nhelper='src/l.rs'\nwith='MyLoop'\n",
        );
        let uses = crate::tests::usage_table(PIN);
        for (manifest, missing) in [
            (&mixin, "game:fn:Game::tick"),
            (&loops, "game:loop:block_entities.tick"),
            (&internals, "game:internal:any:horizon_client::game::Game"),
        ] {
            let hint =
                compatibility_hint(manifest, Some(API_CARGO), Ok(Some(uses.as_bytes()))).unwrap();
            assert!(
                hint.contains(missing) && hint.contains("cargo horizon-mod build"),
                "{hint}"
            );
        }
        let facade = format!(
            "{}\n[target.'cfg(unix)'.dependencies]\nengine = {{ package = 'horizon-internals', path = '.horizon/sdk/api/crates/horizon-internals' }}",
            std::str::from_utf8(API_CARGO).unwrap()
        );
        let internal = serde_json::json!({
            "schema": 1, "made_for": PIN,
            "entries": [{"id": "game:internal:any:horizon_client::game::Game", "hash": "c53f233eacb5389b"}]
        }).to_string();
        for (manifest, cargo, table) in [
            (internals, facade.as_bytes(), internal.as_bytes()),
            (native_manifest("", ""), API_CARGO, internal.as_bytes()),
        ] {
            let hint = compatibility_hint(&manifest, Some(cargo), Ok(Some(table))).unwrap();
            assert!(
                hint.contains("fingerprint")
                    && !hint.contains("portable")
                    && !hint.contains("exact-build-only"),
                "{hint}"
            );
        }
        let raw = compatibility_hint(
            &native_manifest("", ""),
            Some(facade.as_bytes()),
            Ok(Some(uses.as_bytes())),
        )
        .unwrap();
        assert!(
            raw.contains("exact-build-only") && raw.contains("internals"),
            "{raw}"
        );
    }

    #[test]
    fn only_state_rules_out_a_trial_among_the_unscanned_tables() {
        for (table, trial) in [
            (
                "[[native.module]]\nid='m'\nfile='game.rs'\nname='helper'\nsource='src/m.rs'",
                true,
            ),
            (
                "[[native.bridge]]\nid='b'\nkind='INVOKE'\ntarget='game::tick'",
                true,
            ),
            (
                "[[native.state]]\nid='s'\ntarget='game::Game'\nty='u32'\ninitial='0'",
                false,
            ),
        ] {
            let hint =
                compatibility_hint(&native_manifest("", table), Some(API_CARGO), Ok(None)).unwrap();
            assert_eq!(hint.contains("exact-build-only"), !trial, "{hint}");
            assert_eq!(hint.contains("may try"), trial, "{hint}");
        }
    }

    #[test]
    fn native_mod_reports_why_uses_evidence_is_unusable() {
        let manifest = native_manifest("", "");
        let missing = compatibility_hint(&manifest, Some(API_CARGO), Ok(None)).unwrap();
        assert!(
            missing.contains("unknown")
                && missing.contains("missing uses.json")
                && missing.contains("cargo horizon-mod build"),
            "{missing}"
        );
        let unread = compatibility_hint(&manifest, Some(API_CARGO), Err("too large")).unwrap();
        assert!(
            unread.contains("unknown") && unread.contains("too large"),
            "{unread}"
        );
        let outdated = crate::tests::usage_table(&"a".repeat(40));
        let wrong =
            compatibility_hint(&manifest, Some(API_CARGO), Ok(Some(outdated.as_bytes()))).unwrap();
        assert!(
            wrong.contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa") && wrong.contains(PIN),
            "{wrong}"
        );
    }

    #[test]
    fn a_mod_including_build_script_output_is_unread_not_an_error() {
        let dir = std::env::temp_dir().join(format!("horizon-mod-unread-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("horizon-mod.toml"),
            "id = \"bindings\"\nname = \"Bindings\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "include!(concat!(env!(\"OUT_DIR\"), \"/b.rs\"));\n",
        )
        .unwrap();
        let read = read(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(read, Ok(Err(Scanned::Unread(_)))));
    }

    #[test]
    fn the_summary_counts_by_kind_in_words() {
        let used = |id: &str| mod_surface::uses::Used {
            entry: mod_surface::uses::Entry {
                id: id.into(),
                hash: "h".into(),
                impls: vec![],
                built: None,
                fields_hash: None,
                fields: vec![],
                built_at: None,
                paths: vec![],
                reached_from: vec![],
                version: None,
            },
            origin: Origin::Source {
                file: "src/lib.rs".into(),
                line: 3,
            },
            note: None,
        };
        let uses = Uses {
            items: vec![
                used("hook:player_logged_in"),
                used("hook:block_broken"),
                used("method:ServerHost::give_item"),
                used("type:ItemStack"),
            ],
        };
        assert_eq!(
            summary("Greeter", &uses, "nightly-2026-11-13 (afe471c)"),
            "Greeter uses 4 items of the API (2 hooks, 1 method, 1 type). Made for nightly-2026-11-13 (afe471c).\n"
        );
        assert_eq!(
            list(&uses).lines().next(),
            Some("hook:player_logged_in  src/lib.rs:3")
        );
    }

    #[test]
    fn scan_with_game_writes_declared_game_code_fingerprints_into_uses_table() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn init() {}\n").unwrap();
        std::fs::write(root.join("src/m.rs"), "").unwrap();
        std::fs::write(root.join("src/l.rs"), "").unwrap();
        std::fs::write(
            root.join("horizon-mod.toml"),
            format!(
                "id = 'm'\nname = 'M'\nversion = '0.1.0'\napi = '0.2'\ncapabilities = ['registries']\n\
                 [native]\ngame = '26.3'\nhorizon = '{PIN}'\nmixins = '{PIN}'\n\
                 [[native.mixin]]\nid = 'mx'\ntarget = 'game::tick'\nkind = 'HEAD'\nhelper = 'src/m.rs'\n\
                 [[native.loop]]\nid = 'lp'\nloop = 'block_entities.tick'\nhelper = 'src/l.rs'\nwith = 'MyLoop'\n\
                 [[internals]]\nkind = 'fn'\npath = 'game::helper'\nhash = 'int_h1'\n"
            ),
        )
        .unwrap();
        let build_data_dir = root.join("build-data");
        std::fs::create_dir_all(&build_data_dir).unwrap();
        std::fs::write(
            build_data_dir.join(mod_surface::build_data::FUNCTIONS),
            format!(
                r#"{{"schema":1,"build":{{"commit":"{PIN}"}},"functions":{{"game::tick":{{"sha256":"fn_h1"}}}}}}"#
            ),
        )
        .unwrap();
        std::fs::write(
            build_data_dir.join(mod_surface::build_data::LOOPS),
            format!(
                r#"{{"schema":1,"build":{{"commit":"{PIN}"}},"loops":[{{"name":"block_entities.tick","entry":"game::tick","generic":"tick_with","slot":"Slot","side":"server"}}]}}"#
            ),
        )
        .unwrap();
        std::fs::write(
            build_data_dir.join(mod_surface::build_data::INTERNALS),
            format!(
                r#"{{"schema":1,"build":{{"commit":"{PIN}"}},"internals":[{{"path":"game::helper","kind":"fn","cfg":"","hash":"int_h1","shape_only":false}}]}}"#
            ),
        )
        .unwrap();
        let game_fps = mod_surface::build_data::game_fingerprints(&build_data_dir).unwrap();
        let input = read_mod_input(root).unwrap();
        let mut uses = Uses { items: vec![] };
        attach_game_code(&mut uses, &input.game_code, &game_fps).unwrap();
        let table = uses.table(PIN);
        let parsed = UsesTable::read(table.to_json().as_bytes()).unwrap();
        let by_id: BTreeMap<&str, &str> = parsed
            .entries
            .iter()
            .map(|e| (e.id.as_str(), e.hash.as_str()))
            .collect();
        assert_eq!(by_id.get("game:fn:game::tick"), Some(&"fn_h1"));
        assert_eq!(
            by_id.get("game:loop:block_entities.tick"),
            game_fps
                .get("game:loop:block_entities.tick")
                .map(String::as_str)
                .as_ref()
        );
        assert_eq!(by_id.get("game:internal:fn:game::helper"), Some(&"int_h1"));
    }
}
