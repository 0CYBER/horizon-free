//! A mod's calls, checked by name against the game's when it loads (#18253). Linking already
//! matched each import's name and signature hash; here each call the mod imports or answers is
//! compared with the game's in full, the run-time `Wire` layouts of the types it reaches
//! included. A call the mod doesn't know (one added after it was built) is no refusal: the
//! game never subscribes the mod to it, and a direct call answers that the mod has none.
use crate::Refusal;
use horizon_mod_package::manifest::UsedCalls;
use mod_api::wire::{REVISION, layouts_of};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A table of calls, as a mod answers `CALLS`: each call's key, its hash, and whether it is one
/// of the mod's exports.
pub(crate) type Table = mod_api::wire::CallsAnswer;

/// The game's calls as the mods of one core hash them.
pub(crate) struct Calls {
    /// Each call's hash and whether it is an export.
    now: HashMap<&'static str, (u64, bool)>,
    /// The hashes an import had while its access was narrower: a mod built then makes it only
    /// where it still may.
    narrower: BTreeSet<(&'static str, u64)>,
}

impl Calls {
    fn new(table: Vec<(&'static str, u64, bool)>, codecs: bool) -> Self {
        Self {
            now: (table.into_iter())
                .map(|(key, hash, export)| (key, (hash, export)))
                .collect(),
            narrower: mod_api::call_layouts_of_narrower_access()
                .into_iter()
                .map(|(key, hash, reached)| match reached {
                    0 => (key, hash),
                    _ if !codecs => (key, hash),
                    reached => (key, mod_api::wire::layout_mix(hash, reached)),
                })
                .collect(),
        }
    }

    /// Whether a mod that hashes `call` as `theirs` makes or answers it as this game does.
    fn same(&self, call: &str, theirs: (u64, bool)) -> bool {
        match self.now.get_key_value(call) {
            Some((_, now)) if *now == theirs => true,
            Some((key, (_, false))) => !theirs.1 && self.narrower.contains(&(*key, theirs.0)),
            _ => false,
        }
    }

    /// #31427: between the revision 2 hook changes and #21367, mods could only
    /// send Misc (tag zero). The wider decoder still reads that tag and the result
    /// is unchanged. Check both layouts so a later incompatible change fails closed.
    /// Keep revision scoring exact: this import alone still identifies revision 1.
    fn accepts_import(&self, call: &str, theirs: (u64, bool)) -> bool {
        self.same(call, theirs)
            || (call == "Registrar::declare_general_entity"
                && theirs == (0x2b1a_4675_fb32_b762, false)
                && self.now.get(call) == Some(&(0x2d38_2dfa_f7a9_e745, false)))
    }

    fn export(&self, call: &str) -> bool {
        self.now.get(call).is_some_and(|(_, export)| *export)
    }
}

static GAME: std::sync::LazyLock<Calls> =
    std::sync::LazyLock::new(|| Calls::new(mod_api::call_layouts(), true));

/// How a mod hashes its calls, which its core tells.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Hashing {
    /// With the hand-written codecs each reaches.
    WithCodecs,
    /// A mod of one of the compatible cores from before codecs in call hashes: without.
    BeforeCodecs,
}

impl Hashing {
    /// The game's calls as mods built with `revision` of the wire form hash them.
    fn calls(self, revision: u32) -> &'static Calls {
        static OLDER: std::sync::Mutex<BTreeMap<(bool, u32), &'static Calls>> =
            std::sync::Mutex::new(BTreeMap::new());
        let codecs = self == Self::WithCodecs;
        if codecs && revision == REVISION {
            return &GAME;
        }
        let mut older = OLDER.lock().unwrap_or_else(|error| error.into_inner());
        older.entry((codecs, revision)).or_insert_with(|| {
            Box::leak(Box::new(layouts_of(revision, || {
                let table = match self {
                    Self::WithCodecs => mod_api::call_layouts(),
                    Self::BeforeCodecs => mod_api::call_layouts_before_codecs(),
                };
                Calls::new(table, codecs)
            })))
        })
    }

    /// The revision of the wire form the mod that answered `table` was built with, and the game's
    /// calls as its SDK had them: the one that has the most of its calls, the newest among equals.
    /// A call that differs even then is one the game changed. `newest` is the newest revision its
    /// core was built with; a mod of an older core cannot speak a later one.
    pub(crate) fn revision_of(
        self,
        table: &[(String, u64, bool)],
        newest: u32,
    ) -> (u32, &'static Calls) {
        let mut best = (0, newest);
        for revision in (0..=newest).rev() {
            let calls = self.calls(revision);
            let same = (table.iter())
                .filter(|(key, hash, export)| calls.same(key, (*hash, *export)))
                .count();
            if same > best.0 {
                best = (same, revision);
            }
            if same == table.len() {
                break;
            }
        }
        (best.1, self.calls(best.1))
    }
}

/// A hand-written guest's `horizon_hook` body that answers the game's `CALLS` question as a mod
/// built against this game whose imports are `keys` would, and runs `body` (leaving an `i64`)
/// for every other export. The table is written at 128 KiB, below the group's stack.
#[cfg(any(test, feature = "runtime-fixture"))]
pub fn answering<K: AsRef<str>>(keys: &[K], body: &str) -> String {
    const AT: u64 = 128 << 10;
    let table: Table = keys
        .iter()
        .map(|key| {
            let (hash, export) = GAME.now[key.as_ref()];
            (key.as_ref().to_owned(), hash, export)
        })
        .collect();
    let mut bytes = mod_api::wire::Writer::new();
    bytes.put(&table);
    let mut stores = String::new();
    for (offset, byte) in bytes.bytes().iter().enumerate() {
        stores.push_str(&format!(
            "i32.const {} i32.const {byte} i32.store8 ",
            AT + offset as u64
        ));
    }
    format!(
        "local.get 0 i32.const {calls} i32.eq if (result i64) {stores} i64.const {answer} else {body} end",
        calls = mod_api::wire::CALLS as i32,
        answer = (AT << 32) | bytes.bytes().len() as u64,
    )
}

/// The wasm import a hand-written guest calls `owner::method` through (`held-Owner` for a
/// method of a handler another mod gave the game).
#[cfg(any(test, feature = "runtime-fixture"))]
pub fn import_name(owner: &str, method: &str) -> Option<&'static str> {
    crate::boundary::import_name(owner, method)
}

/// For a hand-written guest that calls the game as `call $host` with the game's ids (`import_id`):
/// the imports to declare instead of `horizon.host`, each call's own and `horizon.host` for the
/// reserved ids, and a `$host` function that sends each of `calls` through its own import.
/// Answer `CALLS` with [`answering`] and the keys [`shim_keys`] gives.
#[cfg(any(test, feature = "runtime-fixture"))]
pub fn host_shim(calls: &[(&str, &str)]) -> (String, String) {
    let mut imports = String::from(
        r#"(import "horizon" "host" (func $control (param i32 i32 i32 i32 i32) (result i32)))"#,
    );
    let mut function = String::from("(func $host (param i32 i32 i32 i32 i32) (result i32) ");
    for (index, (owner, method)) in calls.iter().enumerate() {
        let name = shim_name(owner, method);
        let id = crate::boundary::import_id(owner, method)
            .unwrap_or_else(|| panic!("{owner}::{method} is no import"));
        imports.push_str(&format!(
            r#"(import "horizon" "{name}" (func $call{index} (param i32 i32 i32 i32) (result i32)))"#
        ));
        function.push_str(&format!(
            "local.get 0 i32.const {id} i32.eq if local.get 1 local.get 2 local.get 3 local.get 4 call $call{index} return end "
        ));
    }
    function.push_str("local.get 0 local.get 1 local.get 2 local.get 3 local.get 4 call $control)");
    (imports, function)
}

/// A hand-written guest (`wat`) that imports `horizon.host` as `$host` and exports `horizon_hook`,
/// made to link `calls` by name and answer `CALLS` the way a mod built against this game does.
#[cfg(feature = "runtime-fixture")]
pub fn by_name(wat: &str, calls: &[(&str, &str)]) -> String {
    const HOST: &str =
        r#"(import "horizon" "host" (func $host (param i32 i32 i32 i32 i32) (result i32)))"#;
    const HOOK: &str = r#"(func (export "horizon_hook")"#;
    const LAYOUT: &str = r#"(func (export "horizon_layout")"#;
    assert!(wat.matches(HOOK).count() == 1 && wat.matches(LAYOUT).count() == 1);
    let (imports, host) = host_shim(calls);
    let hook = format!(
        "(func (export \"horizon_hook\") (param i32) (result i64) {})",
        answering(&shim_keys(calls), "local.get 0 call $guest_hook")
    );
    wat.replacen(HOST, &imports, 1)
        .replacen(HOOK, "(func $guest_hook", 1)
        .replacen(LAYOUT, &format!("{host} {hook} {LAYOUT}"), 1)
}

/// The keys of `calls` in the game's table, for [`answering`].
#[cfg(any(test, feature = "runtime-fixture"))]
pub fn shim_keys(calls: &[(&str, &str)]) -> Vec<&'static str> {
    calls
        .iter()
        .map(|(owner, method)| key(shim_name(owner, method)))
        .collect()
}

#[cfg(any(test, feature = "runtime-fixture"))]
fn shim_name(owner: &str, method: &str) -> &'static str {
    crate::boundary::import_name(owner, method)
        .or_else(|| crate::boundary::import_name(&format!("held-{owner}"), method))
        .unwrap_or_else(|| panic!("{owner}::{method} is no import"))
}

/// How a mod answering core `layout` hashes its calls and the newest revision of the wire form it
/// can speak, or `None` when it reads and writes other bytes than this build: neither its own core
/// nor a published one's whose transport is the same.
pub(crate) fn of_core(layout: u64) -> Option<(Hashing, u32)> {
    use horizon_mod_package::manifest::WASM_COMPATIBLE_CORES as COMPATIBLE_CORES;
    if layout == *mod_api::wire::LAYOUT {
        return Some((Hashing::WithCodecs, REVISION));
    }
    (COMPATIBLE_CORES.iter())
        .find(|core| core.compiled == layout)
        .map(|core| {
            let hashing = match core.with_codecs {
                true => Hashing::WithCodecs,
                false => Hashing::BeforeCodecs,
            };
            (hashing, core.revision)
        })
}

/// What the game answers differently for a mod built against an earlier version of the API.
#[derive(Default)]
pub(crate) struct Older {
    /// The ids of the game's exports the mod doesn't have, sorted.
    pub missing: Vec<u32>,
    /// The ids of the mod's exports the game has since changed, sorted. The game never calls one.
    pub changed: Vec<u32>,
    /// The mod's exports the game has since changed or dropped, by key.
    pub changed_keys: BTreeSet<String>,
    /// The mod's imports the game has since changed, by key: calling one stops the mod.
    pub stale: BTreeSet<String>,
}

/// Whether `uses`, the calls the mods' sources name, is known and lacks `call`.
pub(crate) fn unused(call: &str, uses: Option<&UsedCalls>) -> bool {
    uses.is_some_and(|uses| !uses.may_use(call))
}

/// Checks a mod's table against `game`, the game's own: each call in `imported` and `unlinked` (by key,
/// `Owner::method`; `unlinked` maps those the game changed or, `false`, doesn't have) and each
/// export of the mod. Every mod imports and exports its whole SDK, so a call the game changed
/// refuses the mod only if `uses`, the calls its source names, has it. Without that list any
/// changed call does, and a changed query for what a handler subscribes to always does.
pub(crate) fn check(
    game: &Calls,
    table: &[(String, u64, bool)],
    imported: &BTreeSet<String>,
    unlinked: &BTreeMap<String, bool>,
    uses: Option<&UsedCalls>,
) -> Result<Older, Refusal> {
    let mine: HashMap<&str, (u64, bool)> = table
        .iter()
        .map(|(key, hash, export)| (key.as_str(), (*hash, *export)))
        .collect();
    let tolerate = |call: &str, changed| {
        if unused(call, uses) {
            Ok(())
        } else {
            Err(Refusal::Call {
                call: call.to_owned(),
                changed,
            })
        }
    };
    let mut older = Older::default();
    for (call, changed) in unlinked {
        tolerate(call, *changed)?;
    }
    for call in imported {
        // Linking found the import under this name, so the game has it.
        if !(mine.get(call.as_str())).is_some_and(|mine| game.accepts_import(call, *mine)) {
            tolerate(call, true)?;
            older.stale.insert(call.clone());
        }
    }
    // Asked what a handler subscribes to, a mod without the answer would run with every callback
    // of it silently off, so an unused query is no reason to load it.
    for &(owner, query) in crate::boundary::SUBSCRIPTION_QUERIES {
        let has = table.iter().any(|(key, _, export)| {
            *export && key.split_once("::").is_some_and(|(of, _)| of == owner)
        });
        let answers = (mine.get(query)).is_some_and(|theirs| game.same(query, *theirs));
        if has && !answers {
            return Err(Refusal::Call {
                call: query.to_owned(),
                changed: true,
            });
        }
    }
    // By the mod's own word for what it exports: one the game dropped, its trait's last
    // included, would never run.
    for (key, hash, _) in table.iter().filter(|(.., export)| *export) {
        if game.same(key, (*hash, true)) {
            continue;
        }
        tolerate(key, game.export(key))?;
        older.changed_keys.insert(key.clone());
    }
    for (id, name) in crate::boundary::EXPORT_NAMES {
        if !game.export(name) {
            continue;
        }
        if older.changed_keys.contains(*name) {
            older.changed.push(*id);
        } else if !mine.contains_key(name) {
            older.missing.push(*id);
        }
    }
    for ids in [&mut older.missing, &mut older.changed] {
        ids.sort_unstable();
        ids.dedup();
    }
    Ok(older)
}

/// The key an import is checked under: its name without the signature hash.
pub(crate) fn key(import: &str) -> &str {
    import.split_once('#').map_or(import, |(key, _)| key)
}
