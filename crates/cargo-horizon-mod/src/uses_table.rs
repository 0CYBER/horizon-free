//! What a code mod uses of the surface (design-fit.md 10.2): the scan of its source against the
//! pinned SDK's `surface.json`, the table `build` packs as `uses.json`, and `check`'s summary.
use crate::sdk_fetch::PinnedSdk;
use horizon_mod_package::{Manifest, Package, index::native, manifest::MAX_USES};
use mod_source::mod_uses::{self, ModInput, ReadError};
use mod_surface::child::ChildEntry;
use mod_surface::uses::{
    Built, Entry, ManifestFacts, Origin, USES_FILE, Used, Uses, UsesTable, game_fn_id,
    game_internal_id, game_loop_id, uses_contained,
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
    /// The mod is made for exactly one build (a `[native.*]` table or internals): why.
    Exact(String),
    /// The scan cannot judge the source (a computed `include!`, a file it does not read, more
    /// source than it reads, a file it cannot parse): why. Such a mod has no table and counts as
    /// made for its build only; it may still build.
    Unread(String),
}

/// The mod folder at `root` read for the scan, or what the scan answers without one. A folder
/// that cannot be read at all, or a manifest that is not TOML, is an error.
fn read(root: &Path) -> Result<Result<ModInput, Scanned>, String> {
    match mod_uses::read(root) {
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
    // No manifest form names a hook version today (the schema refuses `hook_version`).
    let manifest = ManifestFacts {
        names: input.manifest_names,
        hook_versions: Default::default(),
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

fn attach_game_code(
    uses: &mut Uses,
    game_code: &mod_source::mod_uses::DeclaredGameCode,
    game_fingerprints: &BTreeMap<String, String>,
) -> Result<(), String> {
    if game_code.is_empty() {
        return Ok(());
    }
    let mut required_ids = Vec::new();
    for target in &game_code.functions {
        required_ids.push(game_fn_id(target));
    }
    for name in &game_code.loops {
        required_ids.push(game_loop_id(name));
    }
    for (kind, path) in &game_code.internals {
        required_ids.push(game_internal_id(kind.as_deref().unwrap_or("any"), path));
    }
    for id in required_ids {
        let Some(hash) = game_fingerprints.get(&id) else {
            return Err(format!("missing game-code fingerprint for {id}"));
        };
        uses.items.push(Used {
            entry: Entry {
                id,
                hash: hash.clone(),
                impls: Vec::new(),
                built: None,
                fields_hash: None,
                fields: Vec::new(),
                built_at: None,
                paths: Vec::new(),
                reached_from: Vec::new(),
                version: None,
            },
            origin: Origin::Manifest,
            note: None,
        });
    }
    uses.items.sort_by(|a, b| a.entry.id.cmp(&b.entry.id));
    uses.items.dedup_by(|a, b| a.entry.id == b.entry.id);
    Ok(())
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

/// The Nightly compatibility hint for a native package.
pub(crate) fn package_hint(path: &Path) -> Option<String> {
    let manifest = native::read_manifest(path).ok()?;
    // Native packages cap all source files together at 64 MiB.
    let cargo = Package::entry(path, "Cargo.toml", 64 << 20).ok().flatten();
    let uses = Package::entry(path, USES_FILE, MAX_USES);
    compatibility_hint(
        &manifest,
        cargo.as_deref(),
        uses.as_ref().map(|bytes| bytes.as_deref()).map_err(|_| ()),
    )
}

pub(crate) fn compatibility_hint(
    manifest: &Manifest,
    cargo: Option<&[u8]>,
    uses: Result<Option<&[u8]>, ()>,
) -> Option<String> {
    let pin = &manifest.native.as_ref()?.horizon;
    let cargo: Option<toml::Table> = cargo
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| toml::from_str(text).ok());
    let reason = native::changes_game(manifest, cargo.as_ref()).or_else(|| match uses {
        Ok(None) => Some("missing uses.json"),
        Ok(Some(bytes)) if UsesTable::read(bytes).is_ok_and(|table| table.made_for == *pin) => None,
        _ => Some("no valid uses.json for the pinned build"),
    });
    if let Some(reason) = reason {
        return Some(format!(
            "Nightly compatibility: exact-build-only ({reason}). Pinned to Nightly build {pin}. Rebuild for each Nightly."
        ));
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
pub(crate) fn summary(name: &str, uses: &Uses, sdk: &PinnedSdk) -> String {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for used in &uses.items {
        *kinds.entry(kind_word(&used.entry.id)).or_default() += 1;
    }
    let counts: Vec<String> = kinds
        .iter()
        .map(|(word, count)| format!("{count} {}", plural(word, *count)))
        .collect();
    let mut text = format!(
        "{name} uses {} {} of the API ({}). Made for {}.\n",
        uses.items.len(),
        plural("item", uses.items.len()),
        counts.join(", "),
        sdk.name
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
        let uses = Uses { items: vec![] }.table(PIN).to_json();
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
        let uses = Uses { items: vec![] }.table(PIN).to_json();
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
        let uses = Uses { items: vec![] }.table(PIN).to_json();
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
    fn native_patches_and_internals_are_exact_even_with_uses() {
        let mixin = native_manifest(
            "",
            "[[native.mixin]]\nid = 'on_tick'\ntarget = 'Game::tick'\nkind = 'HEAD'\nhelper = 'src/tick.rs'\n",
        );
        let internals =
            native_manifest("internals = [{ path = 'horizon_client::game::Game' }]", "");
        let facade = format!(
            "{}\n[target.'cfg(unix)'.dependencies]\nengine = {{ package = 'horizon-internals', path = '.horizon/sdk/api/crates/horizon-internals' }}",
            std::str::from_utf8(API_CARGO).unwrap()
        );
        let uses = Uses { items: vec![] }.table(PIN).to_json();
        for (manifest, cargo, reason) in [
            (mixin, API_CARGO, "[[native.mixin]]"),
            (internals, API_CARGO, "internals"),
            (native_manifest("", ""), facade.as_bytes(), "internals"),
        ] {
            assert_eq!(
                compatibility_hint(&manifest, Some(cargo), Ok(Some(uses.as_bytes()))).unwrap(),
                format!(
                    "Nightly compatibility: exact-build-only ({reason}). Pinned to Nightly build {PIN}. Rebuild for each Nightly."
                )
            );
        }
    }

    #[test]
    fn native_mod_without_usable_uses_is_exact() {
        let manifest = native_manifest("", "");
        assert_eq!(
            compatibility_hint(&manifest, Some(API_CARGO), Ok(None)).unwrap(),
            format!(
                "Nightly compatibility: exact-build-only (missing uses.json). Pinned to Nightly build {PIN}. Rebuild for each Nightly."
            )
        );
        let outdated = Uses { items: vec![] }.table("a".repeat(40)).to_json();
        assert_eq!(
            compatibility_hint(&manifest, Some(API_CARGO), Ok(Some(outdated.as_bytes()))).unwrap(),
            format!(
                "Nightly compatibility: exact-build-only (no valid uses.json for the pinned build). Pinned to Nightly build {PIN}. Rebuild for each Nightly."
            )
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
        let sdk = PinnedSdk {
            build: "a".repeat(40),
            name: "nightly-2026-11-13 (afe471c)".into(),
            dir: "sdk".into(),
            surface: "sdk/surface.json".into(),
            surface_bytes: Vec::new(),
            surface_parsed: std::sync::OnceLock::new(),
        };
        assert_eq!(
            summary("Greeter", &uses, &sdk),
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
                "id = 'm'\nname = 'M'\nversion = '0.1.0'\napi = '0.2'\n\
                 [native]\ngame = '26.3'\nhorizon = '{PIN}'\n\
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
        let input = mod_uses::read(root).unwrap();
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
