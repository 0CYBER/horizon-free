//! What a wasm mod and the game check each other by when the mod loads, as the generator
//! computes it, and the changes to it that refuse mods built before.
//!
//! The game compares each call a mod imports or exports by its key and its hash: the call's
//! signature hash, which writes out every borrowing record it reaches field by field in
//! declaration order, mixed with the run-time `Wire` layout of every owned type it reaches and with
//! the hand-written codecs it reaches. Every mod is also checked by the core hash: the transport's
//! values and control payloads, the codecs all calls share, the NBT tag ids and limits, the file
//! roots and the prepared ABI. A change to an existing call refuses the wasm mods built before it
//! that use it, a change to the core every one.
//!
//! [`Boundary`] holds what the source says of those: each call's signature hash, the owned types
//! it reaches with their [shapes](crate::shape) (hidden ones too), and a fingerprint of the core's
//! source inputs with the owned types its control payloads and prepared hooks reach. A shape
//! leaves out type names, which the `Wire` derive hashes, so the source can miss a change:
//! [`Compiled`] holds the hashes the game itself compares, as a build compiled them
//! (`crates/horizon-mod-api/examples/wire_layouts.rs`). [`apply`] adds every change to an
//! existing call or to the core to a surface diff, as breaking: what the source shows under the
//! type, call or core it names, and every compiled change under its call or `core:wire`. A
//! compiled hash covers all of a call's causes at once, so it is never taken as explained by
//! one of them. A call that is new is never a change here.
use crate::Surface;
use crate::diff::{Change, ChangeKind, Class, Diff, Verdict};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The schema of a boundary document; another number is refused.
pub const SCHEMA: u32 = 1;

/// Published SDKs whose core hash differs from this build's although their transport is the same.
///
/// The older entries' core hash covered every hand-written codec, so a codec added for a new type
/// changed it, and their mods' call hashes leave the codecs out
/// (`mod_api::call_layouts_before_codecs`). The next entry's core changed only because a shared
/// codec changed, while the bytes and per-call hashes stayed the same, so its mods hash each call
/// with the codecs it reaches (`with_codecs`). The newest entry's core changed only because
/// `Side` gained a case in revision 9: its layouts at revision 8 and earlier and its call hashes
/// are unchanged, and none of its calls reaches `Side`, so its mods are spoken to in revision 8 or
/// earlier. Since then each call's hash covers the codecs it reaches and the core only what all
/// share, so a later SDK needs no entry.
/// `compatible-codecs.txt` holds these mods' codecs as they are compiled; a test refuses a change
/// to one. Drop every entry when the transport itself changes: `PROTOCOL`, a shared helper of
/// `wire`, the NBT limits or a prepared hook's ABI.
pub struct CompatibleCore {
    /// The builds (`sdk-<commit>`) that compiled it, oldest first.
    pub sdks: &'static [&'static str],
    /// The core their mods answer (`mod_api::wire::LAYOUT`).
    pub compiled: u64,
    /// Whether their mods hash each call with the hand-written codecs it reaches, as this
    /// build's do, rather than without them as the SDKs before codecs in call hashes did.
    pub with_codecs: bool,
    /// The newest revision of the wire form its mods were built with: their call hashes are
    /// matched only against revisions up to it, so a core payload they cannot know is never
    /// encoded as the current revision.
    pub revision: u32,
}

/// The published SDKs whose mods this build reads and writes as its own.
pub const COMPATIBLE_CORES: &[CompatibleCore] = &[
    CompatibleCore {
        sdks: &[
            "f00125f61f794aaa3d4e950d301f353b35b6ee3d",
            "5ef7734fdd854add5efd6817178be3c988d8d050",
            "0a875da91dbb0fdcb7ba8c42c11341aa229af51a",
            "8f83e5c85ae3b9a117f742e8d91170c5c9080a06",
            "f037744a79f9982c47876f49c5a3067279f88706",
            "2b77287de099c9316278ba7ac4d83590fdb7ef30",
            "f1bb66f353cf67f2aa4665293fc75c8d91186fc7",
            "11cd4438f756aa5ed1fb90802dfde0cf7a9e38be",
            "7ec3f5b46c2cd06bff377e8080bffef3e7edff19",
        ],
        compiled: 0xffd4_4b2f_4c3e_f9db,
        with_codecs: false,
        revision: 2,
    },
    CompatibleCore {
        sdks: &["c666da0ce8ba97d5542e9d321d40f9df10455e29"],
        compiled: 0x9703_7840_f6fc_704f,
        with_codecs: false,
        revision: 3,
    },
    CompatibleCore {
        sdks: &[
            "fe2aeab55844548807f4d4569ef6d4eae54906b1",
            "4d72ee15124290ff73153c4e6ae696e730b69484",
            "ee172b7b26ebc080a62d0914363e5e3c4de68c84",
            "0342a42bd8279d6d5ba4b06ef6f3271b797f5667",
        ],
        compiled: 0xcf60_854d_a4c8_4b29,
        with_codecs: true,
        revision: 5,
    },
    CompatibleCore {
        sdks: &[
            "050b30414bdb49c022cc73e0bcdee6af25f6ea6a",
            "32847fd831fbc510add5a2596e3350a8df2d0790",
            "0ee5716f88bfaa425dfff7755b64244b5e99f17d",
            "a397caeaceaf33013856fcc42e439022effa5edb",
            "fbf1ec3bd1fa6b7749fb4e9c66f58f94a2e6c5b6",
        ],
        compiled: 0x1ec9_ef69_2f04_e811,
        with_codecs: true,
        revision: 8,
    },
];

/// The exported traits that list the hooks they subscribe to, and the method listing them. The game
/// loads no mod that answers one of these differently, whether or not its source names it.
pub const SUBSCRIBED: &[(&str, &str)] = &[
    ("Hooks", "subscribed"),
    ("BlockPart", "block_subscribed"),
    ("BlockEntityPart", "block_entity_subscribed"),
    ("ItemPart", "item_subscribed"),
    ("MenuPart", "menu_subscribed"),
    ("FluidPart", "fluid_subscribed"),
];

/// The calls of one build and its core fingerprint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Boundary {
    pub schema: u32,
    /// A fingerprint of everything the core hash is made of that the source holds, except the
    /// layouts of `core_owned`.
    pub core: String,
    /// The owned types the core's control payloads reach (`PackageInfo`, which a mod's start
    /// receives).
    pub core_owned: Vec<Owned>,
    pub calls: Vec<Call>,
    /// The API's own functions that make a host call inside, by the name a uses table has for
    /// them, each with the calls' keys: a mod that uses one makes them
    /// ([`UsedCalls::with_wrapped`](crate::uses::UsedCalls::with_wrapped)).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wrappers: BTreeMap<String, Vec<String>>,
    /// Which wasm mods built before it the game loads; `None` in the documents of the builds that
    /// load only mods with the same core and the same calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loads: Option<Loads>,
    /// The wire form's revision (`mod_api::wire::REVISION`); `None` before it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
}

/// The wasm mods a build loads though its own SDK's calls are others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loads {
    /// The builds whose core the game takes as its own ([`COMPATIBLE_CORES`]).
    pub sdks: Vec<String>,
    /// Whether a changed or removed call refuses only the mods whose `uses.json` names it.
    pub unused_calls: bool,
}

impl Loads {
    /// What this build loads.
    pub fn here() -> Self {
        Self {
            sdks: (COMPATIBLE_CORES.iter())
                .flat_map(|core| core.sdks)
                .map(|sdk| (*sdk).to_owned())
                .collect(),
            unused_calls: true,
        }
    }
}

/// One call both sides know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    /// `Owner::method`, `held-Owner::method` for a method of a handler another mod gave.
    pub key: String,
    /// The generator's signature hash, an export's mixed with its id, as 16 hex digits.
    pub signature: String,
    /// The signatures it had while fewer load phases could make it. The game loads their mods too:
    /// they make it only where they still may.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub narrower: Vec<String>,
    /// The hash of the hand-written codecs it reaches, as 16 hex digits; `None` for none, and in
    /// the documents of the SDKs whose core fingerprint covered every codec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codecs: Option<String>,
    pub export: bool,
    /// The owned types it reaches through its arguments, answer and borrowing records, sorted by
    /// path.
    pub owned: Vec<Owned>,
}

/// An owned type a call or the core reaches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owned {
    /// As the generated glue names it (`mod_api::PlayerWorldRefusal`).
    pub path: String,
    /// Its wire layout hash; `None` for a type that crosses by a hand-written codec, which
    /// [`Call::codecs`] or the core fingerprint covers.
    pub shape: Option<String>,
    /// Its hashes before fields or cases marked `#[wire(since)]` were added: the game reads and
    /// writes the type as the mods built then do.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub older: Vec<String>,
}

impl Owned {
    /// Whether the game speaks to mods built when the type was `then`.
    fn takes(&self, then: &Self) -> bool {
        self.shape == then.shape
            || (then.shape.as_ref()).is_some_and(|shape| self.older.contains(shape))
    }

    /// The earlier hashes the game spoke to when the type was `then`, and no longer does.
    fn forgets<'a>(&self, then: &'a Self) -> Vec<&'a String> {
        (then.older.iter())
            .filter(|was| self.shape.as_ref() != Some(was) && !self.older.contains(was))
            .collect()
    }
}

impl Call {
    /// Whether the game loads mods built when this call was signed `signature`.
    pub fn takes(&self, signature: &str) -> bool {
        self.signature == signature || self.narrower.iter().any(|was| was == signature)
    }

    /// Whether the game speaks to mods built when this call reached the types `then`.
    pub fn takes_types(&self, then: &[Owned]) -> bool {
        self.owned.len() == then.len()
            && (self.owned.iter().zip(then))
                .all(|(now, was)| now.path == was.path && now.takes(was))
    }
}

impl Boundary {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("a boundary serializes") + "\n"
    }

    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let boundary: Boundary = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if boundary.schema != SCHEMA {
            return Err(format!("boundary schema {}, not {SCHEMA}", boundary.schema));
        }
        Ok(boundary)
    }
}

/// The types that grew since the SDK `published` without a new wire revision: mods built with it
/// and with the next one would both count as that revision's, so the game would refuse one of them.
pub fn grown_in_a_published_revision(published: &Boundary, new: &Boundary) -> BTreeSet<String> {
    if published.revision.is_none() || published.revision != new.revision {
        return BTreeSet::new();
    }
    let calls: BTreeMap<_, _> = new.calls.iter().map(|call| (&call.key, call)).collect();
    (published.calls.iter())
        .filter_map(|was| Some((was, *calls.get(&was.key)?)))
        // By path: a type the call gained may sort before one it had.
        .flat_map(|(was, now)| {
            (was.owned.iter())
                .filter_map(|was| Some((was, now.owned.iter().find(|now| now.path == was.path)?)))
        })
        .filter(|(was, now)| was.shape != now.shape && now.takes(was))
        .map(|(was, _)| was.path.clone())
        .collect()
}

/// The schema of a compiled layouts document; another number is refused.
pub const COMPILED_SCHEMA: u32 = 1;

/// What one build compiled: the core layout (`mod_api::wire::LAYOUT`) and every call's
/// (`mod_api::call_layouts`), as 16 hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compiled {
    pub schema: u32,
    pub core: String,
    /// How many revisions of the wire form the build speaks; 0 in the documents before
    /// [`CompiledCall::revisions`].
    #[serde(default)]
    pub revisions: usize,
    pub calls: Vec<CompiledCall>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledCall {
    pub key: String,
    pub layout: String,
    /// Its hashes in earlier builds whose mods the game loads as this one's ([`Call::narrower`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub older: Vec<String>,
    /// The hashes the game takes from mods of each revision of the wire form, by revision; empty
    /// when it is `layout` alone for all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revisions: Vec<Vec<String>>,
    pub export: bool,
}

impl CompiledCall {
    /// The hashes the game takes from mods of `revision`.
    fn at(&self, revision: usize) -> &[String] {
        match self.revisions.is_empty() {
            true => std::slice::from_ref(&self.layout),
            false => self.revisions.get(revision).map_or(&[], Vec::as_slice),
        }
    }
}

/// The calls that keep the mods of a revision `was` spoke from having one in `now`, by key, with
/// that revision. The game speaks to a mod in one revision, so every call has to be there in the
/// same. A call `now` no longer has in some form is left out: it is told by itself.
fn split_revisions<'a>(was: &'a Compiled, now: &Compiled) -> BTreeMap<&'a str, Vec<usize>> {
    let mut split = BTreeMap::<_, Vec<_>>::new();
    // The newest revision may still grow until an SDK has it (`grown_in_a_published_revision`).
    let settled = match was.revisions == now.revisions {
        true => was.revisions.saturating_sub(1),
        false => was.revisions,
    };
    if now.revisions == 0 {
        return split;
    }
    let after: BTreeMap<&str, &CompiledCall> =
        now.calls.iter().map(|c| (c.key.as_str(), c)).collect();
    for revision in 0..settled {
        let served: Vec<_> = (was.calls.iter())
            .filter_map(|call| Some((call, *after.get(call.key.as_str())?)))
            .filter(|(call, now_call)| {
                (call.at(revision).iter())
                    .all(|hash| (0..now.revisions).any(|to| now_call.at(to).contains(hash)))
            })
            .collect();
        let missing = |to: usize| -> Vec<&str> {
            (served.iter())
                .filter(|(call, now)| !call.at(revision).iter().all(|h| now.at(to).contains(h)))
                .map(|(call, _)| call.key.as_str())
                .collect()
        };
        let nearest = (0..now.revisions)
            .map(|to| (missing(to), to.abs_diff(revision)))
            .min_by_key(|(missing, distance)| (missing.len(), *distance));
        for key in nearest.into_iter().flat_map(|(missing, _)| missing) {
            split.entry(key).or_default().push(revision);
        }
    }
    split
}

impl Compiled {
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let compiled: Compiled = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if compiled.schema != COMPILED_SCHEMA {
            return Err(format!(
                "compiled layouts schema {}, not {COMPILED_SCHEMA}",
                compiled.schema
            ));
        }
        Ok(compiled)
    }
}

const REFUSED: &str = "every wasm mod built before it is refused at load";
/// The same of one call.
const USE_REFUSED: &str = "every wasm mod built before it that uses it is refused at load";

/// The id a call's change is reported under: the surface record of the trait method it is
/// (`method:Hooks::player_move`, `method:prelude::PlayersServerHost::profile_by_name`), so a
/// note names it as it names any other change; `call:<key>` where the surface has none.
fn call_id(key: &str, surfaces: [&Surface; 2]) -> String {
    let key = key.strip_prefix("held-").unwrap_or(key);
    let exact = format!("method:{key}");
    let suffix = format!("::{key}");
    let mut found = None;
    for surface in surfaces {
        for method in surface.traits.iter().flat_map(|t| &t.methods) {
            if method.id == exact {
                return exact;
            }
            if method.id.ends_with(&suffix) && found.is_none() {
                found = Some(method.id.clone());
            }
        }
    }
    found.unwrap_or_else(|| format!("call:{key}"))
}

/// The id an owned type's change is reported under: its surface record
/// (`mod_api::item::Stack<T>` is `type:item::Stack` or a type exported as `item::Stack`), or
/// `type:<path>` for a hidden one.
fn type_id(path: &str, surfaces: [&Surface; 2]) -> String {
    let path = path.split('<').next().unwrap_or(path).trim();
    let path = path
        .strip_prefix("mod_api::")
        .or_else(|| path.strip_prefix("crate::"))
        .unwrap_or(path);
    let id = format!("type:{path}");
    surfaces
        .iter()
        .flat_map(|s| &s.types)
        .find(|t| t.id == id || t.paths.iter().any(|p| p == path))
        .map_or(id, |t| t.id.clone())
}

fn shape(shape: &Option<String>) -> String {
    shape
        .as_ref()
        .map_or_else(|| "none".into(), |s| format!("`{s}`"))
}

/// What reaches a type whose layout changed, for its line.
fn reachers(by: &BTreeSet<String>) -> String {
    let named: Vec<String> = by.iter().take(3).cloned().collect();
    let more = by.len().saturating_sub(named.len());
    let mut text = named.join(", ");
    if more > 0 {
        text += &format!(" and {more} more");
    }
    text
}

/// Adds to `diff` the changes of the boundary from `old` to `new`, all breaking: a changed core,
/// an existing call gone or changed, and a layout change of an owned type an existing call or the
/// core reaches. With `compiled`, the two builds' compiled hashes: every change to one is added
/// too, under the call's id or `core:wire`, whatever the source shows. `old_surface` and
/// `new_surface` are the surfaces `diff` compared.
pub fn apply(
    diff: &mut Diff,
    old_surface: &Surface,
    new_surface: &Surface,
    old: &Boundary,
    new: &Boundary,
    compiled: Option<(&Compiled, &Compiled)>,
) {
    let surfaces = [new_surface, old_surface];
    let mut lines: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if old.core != new.core {
        lines.entry("core:wire".into()).or_default().push(format!(
            "the wire core changed (`{}` → `{}`): a transport value or control payload, a codec every call shares, the NBT tag ids or limits, or a prepared hook's ABI; {REFUSED}",
            old.core, new.core
        ));
    }
    // Owned types whose layout changed: their layouts, and what reaches them (a call's key, or
    // the core as `None`).
    type Layouts = BTreeMap<String, (Option<String>, Option<String>, BTreeSet<Option<String>>)>;
    let mut layouts = Layouts::new();
    // The earlier layouts a type is no longer read and written as, by its path.
    let mut forgotten: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut compare = |before: &[Owned], after: &[Owned], by: Option<&str>| {
        for was in before {
            let Some(now) = after.iter().find(|o| o.path == was.path) else {
                continue;
            };
            let gone = now.forgets(was);
            if !gone.is_empty() {
                (forgotten.entry(was.path.clone()).or_default()).extend(gone.into_iter().cloned());
            }
            if !now.takes(was) {
                layouts
                    .entry(was.path.clone())
                    .or_insert((was.shape.clone(), now.shape.clone(), BTreeSet::new()))
                    .2
                    .insert(by.map(str::to_owned));
            }
        }
    };
    let owned_paths =
        |owned: &[Owned]| -> BTreeSet<String> { owned.iter().map(|o| o.path.clone()).collect() };
    let changed_set = |key: &str, before: &[Owned], after: &[Owned]| {
        let (before, after) = (owned_paths(before), owned_paths(after));
        let list = |set: Vec<&String>| {
            set.iter()
                .map(|p| format!("`{p}`"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        (before != after).then(|| {
            format!(
                "{key}: the owned types it reaches changed (gained: {}; lost: {}): {REFUSED}",
                list(after.difference(&before).collect()),
                list(before.difference(&after).collect()),
            )
        })
    };
    compare(&old.core_owned, &new.core_owned, None);
    if let Some(line) = changed_set("the wire core", &old.core_owned, &new.core_owned) {
        lines.entry("core:wire".into()).or_default().push(line);
    }
    // An SDK before the codecs were told apart says nothing of them.
    let codecs_told = old.calls.iter().any(|call| call.codecs.is_some());
    let after: BTreeMap<&str, &Call> = new.calls.iter().map(|c| (c.key.as_str(), c)).collect();
    for call in &old.calls {
        let mut said = Vec::new();
        match after.get(call.key.as_str()) {
            None => said.push(format!("call `{}` is gone: {USE_REFUSED}", call.key)),
            Some(now) => {
                if now.export != call.export {
                    said.push(format!(
                        "call `{}` is now {}: {USE_REFUSED}",
                        call.key,
                        if now.export { "an export" } else { "an import" }
                    ));
                }
                // Types may be declared another way and still cross as they did (`#[wire(via)]`).
                let served = compiled.is_some_and(|(was, now)| serves_all(was, now, &call.key));
                if !served && !now.takes(&call.signature) {
                    said.push(format!(
                        "call `{}`: its signature hash changed (`{}` → `{}`), its arguments, answer or a borrowing record they reach: {USE_REFUSED}",
                        call.key, call.signature, now.signature
                    ));
                }
                for was in call.narrower.iter().filter(|was| !now.takes(was)) {
                    said.push(format!(
                        "call `{}`: mods built while fewer phases could make it (`{was}`) are no longer served: {USE_REFUSED}",
                        call.key
                    ));
                }
                if codecs_told && now.codecs != call.codecs {
                    said.push(format!(
                        "call `{}`: a hand-written codec it reaches changed: {USE_REFUSED}",
                        call.key
                    ));
                }
                if !served {
                    let key = format!("call `{}`", call.key);
                    said.extend(changed_set(&key, &call.owned, &now.owned));
                    compare(&call.owned, &now.owned, Some(&call.key));
                }
            }
        }
        if !said.is_empty() {
            lines
                .entry(call_id(&call.key, surfaces))
                .or_default()
                .extend(said);
        }
    }
    for (path, was) in forgotten {
        let was = Vec::from_iter(was.iter().map(|was| format!("`{was}`"))).join(", ");
        lines
            .entry(type_id(&path, surfaces))
            .or_default()
            .push(format!(
                "wire layout: no longer read and written as earlier SDKs had it ({was}): a \
             `#[wire(since)]` mark is gone or changed, so {REFUSED}"
            ));
    }
    // The owned types whose layout the source shows changed, by what reaches them (the core as `None`).
    let mut changed_types: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
    for (path, (was, now, by)) in layouts {
        let id = type_id(&path, surfaces);
        for reacher in &by {
            changed_types
                .entry(reacher.clone())
                .or_default()
                .push(path.clone());
        }
        let named: BTreeSet<String> = by
            .iter()
            .map(|by| {
                by.as_ref()
                    .map_or_else(|| "the wire core".to_owned(), |key| format!("`{key}`"))
            })
            .collect();
        let reached = format!("reached by {}, so {REFUSED}", reachers(&named));
        // The surface's own line for the same change says it affects wasm mods only.
        let mut raised = false;
        if let Some(change) = diff.changes.iter_mut().find(|c| c.id == id) {
            for line in change.what.iter_mut() {
                let wire = line.starts_with("wire layout:")
                    || line.starts_with("wire form:")
                    || line.starts_with("no longer crosses");
                if wire && line.ends_with("affects wasm mods only") {
                    let kept = line.trim_end_matches("affects wasm mods only");
                    *line = format!("{kept}{reached}");
                    raised = true;
                }
            }
            if raised {
                change.class = Class::Breaking;
                change.refuses_wasm = true;
            }
        }
        if !raised {
            lines.entry(id).or_default().push(format!(
                "wire layout: {} → {}: {reached}",
                shape(&was),
                shape(&now)
            ));
        }
    }
    // A compiled change is always reported under the call's id or `core:wire`, even where the
    // source shows a cause: the dump holds one hash per call and one for the core, so it cannot
    // tell whether that cause is all of it (a reordered `EquipReadRow` beside a type renamed
    // inside `PackageInfo`). A source change under the same id needs no second note id.
    if let Some((was, now)) = compiled {
        let shown = |by: Option<String>| {
            changed_types.get(&by).map_or_else(String::new, |paths| {
                let named: BTreeSet<String> = paths.iter().map(|p| format!("`{p}`")).collect();
                format!(
                    "; the source shows {} changed, which it reaches, and cannot tell whether that is all",
                    reachers(&named)
                )
            })
        };
        if was.core != now.core {
            lines.entry("core:wire".into()).or_default().push(format!(
                "the compiled core layout changed (`{}` → `{}`){}: {REFUSED}",
                was.core,
                now.core,
                shown(None)
            ));
        }
        let after: BTreeMap<&str, &CompiledCall> =
            now.calls.iter().map(|c| (c.key.as_str(), c)).collect();
        for call in &was.calls {
            let line = match after.get(call.key.as_str()) {
                None => format!(
                    "call `{}` is gone from the compiled table: {REFUSED}",
                    call.key
                ),
                Some(n)
                    if n.export != call.export
                        || n.layout != call.layout && !n.older.contains(&call.layout) =>
                {
                    format!(
                        "call `{}`: its compiled layout changed (`{}` → `{}`){}: {USE_REFUSED}",
                        call.key,
                        call.layout,
                        n.layout,
                        shown(Some(call.key.clone()))
                    )
                }
                // The base served these too: mods of an SDK before the base's.
                Some(n) => {
                    let gone: Vec<_> = (call.older.iter())
                        .filter(|was| n.layout != **was && !n.older.contains(was))
                        .map(|was| format!("`{was}`"))
                        .collect();
                    if gone.is_empty() {
                        continue;
                    }
                    format!(
                        "call `{}`: the compiled layouts earlier SDKs had ({}) are no longer served: {USE_REFUSED}",
                        call.key,
                        gone.join(", ")
                    )
                }
            };
            lines
                .entry(call_id(&call.key, surfaces))
                .or_default()
                .push(line);
        }
        for (key, revisions) in split_revisions(was, now) {
            lines
                .entry(call_id(key, surfaces))
                .or_default()
                .push(format!(
                    "call `{key}`: no wire revision has it and every other call as mods of revision {} \
                     do (a `#[wire(since)]` mark moved): {USE_REFUSED}",
                    reachers(&revisions.iter().map(usize::to_string).collect())
                ));
        }
        // A call only the new build compiled (a new hook, or another call the generator now
        // emits for a method that was there) refuses no mod built before: additive.
        let before: BTreeSet<&str> = was.calls.iter().map(|c| c.key.as_str()).collect();
        for call in now
            .calls
            .iter()
            .filter(|c| !before.contains(c.key.as_str()))
        {
            let id = call_id(&call.key, surfaces);
            let line = format!("call `{}` is new in the compiled table", call.key);
            match diff.changes.iter_mut().find(|c| c.id == id) {
                Some(change) => change.what.push(line),
                None => diff.changes.push(Change {
                    id,
                    kind: ChangeKind::Added,
                    class: Class::Additive,
                    what: vec![line],
                    members: Vec::new(),
                    refuses_wasm: false,
                    notes: Vec::new(),
                }),
            }
        }
    }
    for (id, said) in lines {
        match diff.changes.iter_mut().find(|c| c.id == id) {
            Some(change) => {
                change.what.extend(said);
                change.class = Class::Breaking;
                change.refuses_wasm = true;
            }
            None => diff.changes.push(Change {
                id,
                kind: ChangeKind::Changed,
                class: Class::Breaking,
                what: said,
                refuses_wasm: true,
                members: Vec::new(),
                notes: Vec::new(),
            }),
        }
    }
    diff.changes
        .sort_by(|a, b| b.class.cmp(&a.class).then_with(|| a.id.cmp(&b.id)));
    diff.verdict = match diff.changes.iter().map(|c| c.class).max() {
        None => Verdict::Identical,
        Some(Class::Additive) => Verdict::Additive,
        Some(Class::Conditional) => Verdict::Conditional,
        Some(Class::Breaking) => Verdict::Breaking,
    };
}

/// Whether the game of `now` still takes call `key` in every form the one of `was` took.
fn serves_all(was: &Compiled, now: &Compiled, key: &str) -> bool {
    let call = |table: &Compiled| table.calls.iter().find(|call| call.key == key).cloned();
    call(was).zip(call(now)).is_some_and(|(was, now)| {
        was.export == now.export
            && (was.older.iter().chain([&was.layout]))
                .all(|form| *form == now.layout || now.older.contains(form))
    })
}

#[cfg(test)]
#[path = "boundary_tests.rs"]
mod tests;
