//! Whether a native mod made for one game build fits another (SDK design §10): an API-only mod
//! (no `[native.*]` table, no internals) is built against any build where every item it uses is
//! unchanged, and only the built binary is exact to the build. The mod's uses table
//! ([`uses::USES_FILE`], written by `cargo horizon-mod build`) says what it uses, each item with
//! its fingerprint at the build it was made for; the build's `surface.json` says what is there
//! now; `mod_surface::uses::fits` compares the two. The compile against the build stays the final
//! check: a changed item, or no table, only says that an API-only mod may not compile, so the
//! build tries it ([`Verdict::Untested`]). The loader's build-id check is unchanged.
//!
//! People read "made for" (a mod's pin) and "fits"; builds by their Nightly names; and items as
//! what they are ("the hook `player_logged_in`"), never surface ids or hashes.
use super::{api, prebuilt, sdk_cache, LeftOut, Route, Why};
use crate::i18n::{tr, trf};
use horizon_platform::mod_package::mod_surface;
use mod_surface::uses::{self, Change, Fit, ItemKind, Misfit, UsesTable};
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

/// At most this many changed items are named in a message; the build log has them all.
pub const SHOWN_ITEMS: usize = 5;

/// How the mod's build compares to the instance's build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Age {
    Newer,
    Older,
    Unknown,
}

/// How a mod stands against the build an instance plays.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// Made for this build.
    MadeFor,
    /// Made for another build (`made_for`), and every item it uses is unchanged in this one.
    Fits { made_for: String },
    /// Made for another build on the mod API alone, and its list can't vouch for it here: items it
    /// uses changed (`misfits`), or its package doesn't say what it uses (none). The build
    /// compiles it, and leaves it out when that fails.
    Untested {
        made_for: String,
        misfits: Vec<Misfit>,
    },
    /// The verified patch comparison refused a trial build.
    Patch {
        made_for: String,
        why: String,
        unchecked: bool,
        retry: bool,
        age: Age,
    },
    /// It changes game code or names the game's internals (`why`: the table that does, or
    /// `internals`): it works on the build it was made for only.
    Exact {
        made_for: String,
        why: &'static str,
        age: Age,
    },
    /// It touches game code and its package doesn't say which (`why == Some("game-code")`), or its
    /// list is for another build than its pin: it works on the build it was made for only.
    NoList {
        made_for: String,
        why: Option<&'static str>,
        age: Age,
    },
    /// It touches game code, and items it uses changed in this build.
    DoesNotFit {
        made_for: String,
        misfits: Vec<Misfit>,
        age: Age,
    },
}

impl Verdict {
    /// Whether a build against this game takes the mod.
    pub fn usable(&self) -> bool {
        matches!(
            self,
            Self::MadeFor | Self::Fits { .. } | Self::Untested { .. }
        )
    }

    pub(crate) fn retry(&self) -> bool {
        matches!(self, Self::Patch { retry: true, .. })
    }

    /// The pinned build when it is known to be newer and the mod cannot run here.
    pub(super) fn newer_build(&self) -> Option<&str> {
        match self {
            Self::Patch {
                made_for,
                age: Age::Newer,
                ..
            }
            | Self::Exact {
                made_for,
                age: Age::Newer,
                ..
            }
            | Self::NoList {
                made_for,
                age: Age::Newer,
                ..
            }
            | Self::DoesNotFit {
                made_for,
                age: Age::Newer,
                ..
            } => Some(made_for),
            _ => None,
        }
    }
}

/// Only relax an existing refusal. Keep exact pins, API-only builds, complete
/// matching uses tables and checks for other game-code declarations intact.
pub(super) fn trial(
    project: &api::Project<'_>,
    build: &str,
    game: &str,
    verdict: Verdict,
    check: impl FnOnce(
        &horizon_platform::mod_package::manifest::Native,
    ) -> Result<(), sdk_cache::PatchError>,
) -> Verdict {
    use horizon_platform::patch_fit::Refusal::*;
    let n = project.bundle.native();
    if verdict.usable()
        || n.game != game
        || n.horizon == build
        || n.mixin.is_empty() && n.module.is_empty() && n.bridge.is_empty()
        || !n.state.is_empty()
        || !n.r#loop.is_empty()
        || !project.bundle.manifest.internals.is_empty()
        || prebuilt::uses_raw_internals(project)
    {
        return verdict;
    }
    if let Some(t) = table(&project.bundle.dir) {
        let declared = declared_game_ids(&project.bundle.manifest);
        if t.made_for != n.horizon
            || t.entries
                .iter()
                .any(|e| uses::is_game_code_id(&e.id) && !declared.contains(&e.id))
        {
            return verdict;
        }
    }
    let made_for = n.horizon.clone();
    let result =
        match check(n) {
            Ok(()) => Ok(()),
            Err(sdk_cache::PatchError::Refused(reason)) => Err(reason),
            Err(sdk_cache::PatchError::Transport) => return Verdict::Patch {
                unchecked: true,
                retry: true,
                age: sdk_cache::age(&made_for, build),
                made_for,
                why: tr(
                    "Could not download the older game code. Try again or update without this mod.",
                )
                .to_owned(),
            },
        };
    let unchecked =
        matches!(result, Err(Unverified(_))) && matches!(verdict, Verdict::NoList { .. });
    let why = match result {
        Ok(()) => {
            return Verdict::Untested {
                made_for,
                misfits: match verdict {
                    Verdict::DoesNotFit { misfits, .. } => misfits,
                    _ => Vec::new(),
                },
            }
        }
        Err(Unsupported) => return verdict,
        // A verified uses-table mismatch already names the changed item. An unavailable
        // fallback must not erase that evidence or turn a missing table into a mismatch.
        Err(Unverified(_)) if matches!(verdict, Verdict::DoesNotFit { .. }) => return verdict,
        Err(Unverified(item)) => trf(
            "Could not verify the game code for {item}. This mod needs the build it was made for.",
            &[("item", &item)],
        ),
        Err(Missing(f)) => trf(
            "The game function {name} is no longer available for this mod.",
            &[("name", &f)],
        ),
        Err(Signature(f)) => trf(
            "The signature of the game function {name} changed.",
            &[("name", &f)],
        ),
        Err(Body(f)) => trf(
            "The game function {name} changed where this mod can replace it.",
            &[("name", &f)],
        ),
        Err(Site(f)) => trf(
            "The patch location in the game function {name} changed.",
            &[("name", &f)],
        ),
        Err(Module(f)) => trf(
            "This mod can no longer add its module to {name}.",
            &[("name", &f)],
        ),
    };
    Verdict::Patch {
        unchecked,
        retry: false,
        age: sdk_cache::age(&made_for, build),
        made_for,
        why,
    }
}

/// The uses table `dir` carries, when it carries one this launcher reads. A table that is too
/// large, of another schema or malformed is no table: the mod then works on its own build only.
pub(super) fn table(dir: &Path) -> Option<UsesTable> {
    let file = std::fs::File::open(dir.join(uses::USES_FILE)).ok()?;
    let mut bytes = Vec::new();
    file.take(uses::MAX_USES_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    UsesTable::read(&bytes).ok()
}

/// How `project` stands against build `build`, whose surface `surface` gives (asked for only when
/// the mod was made for another build).
#[cfg(test)]
pub(super) fn judge(
    project: &api::Project<'_>,
    build: &str,
    surface: &mut dyn FnMut() -> Result<std::rc::Rc<mod_surface::Surface>, sdk_cache::Refusal>,
) -> Result<Verdict, sdk_cache::Refusal> {
    judge_with_game(project, build, surface, &std::collections::BTreeMap::new())
}

/// Like [`judge`], evaluating declared game-code fingerprints (`game:fn:<path>`,
/// `game:internal:<kind>:<path>`, `game:loop:<name>`) against `game_fingerprints` alongside the
/// API surface.
#[cfg(test)]
pub(super) fn judge_with_game(
    project: &api::Project<'_>,
    build: &str,
    surface: &mut dyn FnMut() -> Result<std::rc::Rc<mod_surface::Surface>, sdk_cache::Refusal>,
    game_fingerprints: &std::collections::BTreeMap<String, String>,
) -> Result<Verdict, sdk_cache::Refusal> {
    judge_with_game_loader(
        project,
        build,
        &project.bundle.native().game,
        &project.bundle.manifest.api,
        surface,
        &mut |_| unreachable!("same-game comparison"),
        &mut || Ok(std::rc::Rc::new(game_fingerprints.clone())),
    )
}

/// Like [`judge_with_game`], loading the target build's game-code fingerprints lazily only when
/// the mod declares game code or lists `game:*` entries in its `uses.json`.
/// An absent historical surface leaves only that mod unverified.
pub(super) fn judge_with_game_loader(
    project: &api::Project<'_>,
    build: &str,
    target_game: &str,
    target_api: &str,
    surface: &mut dyn FnMut() -> Result<std::rc::Rc<mod_surface::Surface>, sdk_cache::Refusal>,
    original: &mut dyn FnMut(&str) -> Result<Option<mod_surface::Surface>, sdk_cache::Refusal>,
    game_fingerprints: &mut dyn FnMut() -> Result<
        std::rc::Rc<std::collections::BTreeMap<String, String>>,
        sdk_cache::Refusal,
    >,
) -> Result<Verdict, sdk_cache::Refusal> {
    let made_for = project.bundle.native().horizon.clone();
    let source_game = &project.bundle.native().game;
    let cross_game = source_game != target_game;
    if made_for == build && !cross_game {
        return Ok(Verdict::MadeFor);
    }
    let manifest = &project.bundle.manifest;
    // The original two migrations also allow a trial compile. Anywhere else, moving across
    // games requires positive evidence for the entire API-only package before a build.
    use horizon_platform::mod_package::index::{earlier_release, previous_game};
    let strict = cross_game && !previous_game(source_game, target_game);
    let exact = if cross_game
        && (made_for == build
            || manifest.api != target_api
            || strict && !earlier_release(source_game, target_game))
    {
        Some("game version")
    } else if cross_game {
        prebuilt::changes_game(project)
    } else {
        let horizon_platform::mod_package::manifest::Native {
            game: _,
            horizon: _,
            mixins: _,
            mixin: _,
            module,
            bridge,
            state,
            r#loop: _,
            world_control: _,
            level_reset: _,
            level_unload: _,
            http: _,
            session_join: _,
            websocket: _,
            microphone: _,
            udp_socket: _,
            saved_servers: _,
        } = project.bundle.native();
        [
            (!module.is_empty(), "[[native.module]]"),
            (!bridge.is_empty(), "[[native.bridge]]"),
            (!state.is_empty(), "[[native.state]]"),
            (prebuilt::uses_raw_internals(project), "internals"),
        ]
        .into_iter()
        .find_map(|(used, why)| used.then_some(why))
    };
    if let Some(why) = exact {
        let age = sdk_cache::age(&made_for, build);
        return Ok(Verdict::Exact { made_for, why, age });
    }
    let declared_game = declared_game_ids(manifest);
    let Some(mut table) = table(&project.bundle.dir)
        .filter(|table| table.made_for == made_for && (!strict || !table.entries.is_empty()))
    else {
        if !strict && prebuilt::changes_game(project).is_none() {
            let misfits = Vec::new();
            return Ok(Verdict::Untested { made_for, misfits });
        }
        let age = sdk_cache::age(&made_for, build);
        let why = (!declared_game.is_empty()).then_some("game-code");
        return Ok(Verdict::NoList { made_for, why, age });
    };
    if cross_game && table.entries.iter().any(|e| uses::is_game_code_id(&e.id)) {
        return Ok(Verdict::Exact {
            age: sdk_cache::age(&made_for, build),
            made_for,
            why: "internals",
        });
    }
    if !declared_game.is_empty() {
        let listed: HashSet<&str> = table.entries.iter().map(|e| e.id.as_str()).collect();
        if declared_game.iter().any(|id| !listed.contains(id.as_str())) {
            let age = sdk_cache::age(&made_for, build);
            return Ok(Verdict::NoList {
                made_for,
                why: Some("game-code"),
                age,
            });
        }
    }
    let target = surface()?;
    if strict && table.needs_hook_history(&target) {
        if let Some(original) = original(&made_for)? {
            table.restore_hook_versions(&original);
        }
        if table.needs_hook_history(&target) {
            let age = sdk_cache::age(&made_for, build);
            return Ok(Verdict::NoList {
                made_for,
                why: None,
                age,
            });
        }
    }
    let needs_game =
        !declared_game.is_empty() || table.entries.iter().any(|e| uses::is_game_code_id(&e.id));
    let empty_game;
    let loaded_game;
    let game_map: &std::collections::BTreeMap<String, String> = if needs_game {
        loaded_game = game_fingerprints()?;
        loaded_game.as_ref()
    } else {
        empty_game = std::collections::BTreeMap::new();
        &empty_game
    };
    if let Fit::DoesNotFit(misfits) =
        uses::fits_with_game(&table.entries, target.as_ref(), game_map)
    {
        if !strict && !needs_game && prebuilt::changes_game(project).is_none() {
            return Ok(Verdict::Untested { made_for, misfits });
        }
        let age = sdk_cache::age(&made_for, build);
        return Ok(Verdict::DoesNotFit {
            made_for,
            misfits,
            age,
        });
    }
    Ok(Verdict::Fits { made_for })
}

/// The `uses.json` `game:*` entry ids required by `manifest`'s declared mixins, loops and
/// internals.
fn declared_game_ids(manifest: &horizon_platform::mod_package::Manifest) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(native) = &manifest.native {
        for mixin in &native.mixin {
            ids.push(uses::game_fn_id(&mixin.target));
        }
        for r#loop in &native.r#loop {
            ids.push(uses::game_loop_id(&r#loop.name));
        }
    }
    for internal in &manifest.internals {
        let kind = internal.kind.as_deref().unwrap_or("any");
        ids.push(uses::game_internal_id(kind, &internal.path));
    }
    ids
}

/// An item as people read it: "the hook `player_logged_in`".
pub fn item(id: &str) -> String {
    let Some((kind, name)) = uses::item(id) else {
        return id.to_owned();
    };
    let en = match kind {
        ItemKind::Hook => "the hook {name}",
        ItemKind::Argument => "the argument {name}",
        ItemKind::Trait => "the trait {name}",
        ItemKind::Method => "the method {name}",
        ItemKind::AssociatedItem => "the associated item {name}",
        ItemKind::Function => "the function {name}",
        ItemKind::Macro => "the macro {name}",
        ItemKind::PartKind => "the Part kind {name}",
        ItemKind::Capability => "the capability {name}",
        ItemKind::Type => "the type {name}",
        ItemKind::Variant => "the variant {name}",
        ItemKind::Field => "the field {name}",
        ItemKind::GameFunction => "the game function {name}",
        ItemKind::GameInternal => "the game internal {name}",
        ItemKind::GameLoop => "the game loop {name}",
    };
    trf(en, &[("name", &name)])
}

/// What changed about one item, as people read it: "the hook `player_logged_in` (changed)".
pub fn change(misfit: &Misfit) -> String {
    let what = item(&misfit.id);
    let leaf = |id: &str| mod_surface::leaf(id).to_owned();
    match &misfit.change {
        Change::Removed => trf("{item} (removed)", &[("item", &what)]),
        Change::Changed => trf("{item} (changed)", &[("item", &what)]),
        Change::LostImpl(name) => trf(
            "{item} no longer implements {trait}",
            &[("item", &what), ("trait", name)],
        ),
        Change::Fields { gained, at } if gained.is_empty() => trf(
            "the fields of {item} changed, and {at} builds it field by field",
            &[("item", &what), ("at", at)],
        ),
        Change::Fields { gained, at } => trf(
            "{item} gained {fields}, and {at} builds it field by field",
            &[
                ("item", &what),
                ("fields", &list(gained.iter().cloned())),
                ("at", at),
            ],
        ),
        Change::Version { named, now } => trf(
            "{item} is now version {now}; this mod names version {named}",
            &[
                ("item", &what),
                ("now", &now.to_string()),
                ("named", &named.to_string()),
            ],
        ),
        Change::NotBuildable { at } => trf(
            "{item} can no longer be built with a literal, and {at} builds it",
            &[("item", &what), ("at", at)],
        ),
        Change::Path(path) => trf(
            "mod_api::{path} is no longer exported under that path",
            &[("path", path)],
        ),
        Change::Route { from, owner } => trf(
            "{from} no longer includes {owner}, which this mod calls {member} on",
            &[
                ("from", &leaf(from)),
                ("owner", &leaf(owner)),
                ("member", &leaf(&misfit.id)),
            ],
        ),
    }
}

/// Words joined as a list: "a", "a and b", "a, b and c".
fn list(words: impl Iterator<Item = String>) -> String {
    let words: Vec<String> = words.collect();
    match words.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => trf(
            "{first} and {last}",
            &[("first", &rest.join(", ")), ("last", last)],
        ),
    }
}

/// [`change`] as the card says it: what changed, without where the mod builds
/// it. The locations stay in the build log, where the full [`change`] text
/// already goes (#24312).
pub fn change_summary(misfit: &Misfit) -> String {
    let what = item(&misfit.id);
    let leaf = |id: &str| mod_surface::leaf(id).to_owned();
    match &misfit.change {
        Change::Removed => trf("{item} (removed)", &[("item", &what)]),
        Change::Changed => trf("{item} (changed)", &[("item", &what)]),
        Change::LostImpl(name) => trf(
            "{item} no longer implements {trait}",
            &[("item", &what), ("trait", name)],
        ),
        Change::Fields { gained, .. } if gained.is_empty() => {
            trf("the fields of {item} changed", &[("item", &what)])
        }
        Change::Fields { gained, .. } => trf(
            "{item} gained {fields}",
            &[("item", &what), ("fields", &list(gained.iter().cloned()))],
        ),
        Change::Version { named, now } => trf(
            "{item} is now version {now}; this mod names version {named}",
            &[
                ("item", &what),
                ("now", &now.to_string()),
                ("named", &named.to_string()),
            ],
        ),
        Change::NotBuildable { .. } => trf(
            "{item} can no longer be built with a literal",
            &[("item", &what)],
        ),
        Change::Path(path) => trf(
            "mod_api::{path} is no longer exported under that path",
            &[("path", path)],
        ),
        Change::Route { from, owner } => trf(
            "{from} no longer includes {owner}, which this mod calls {member} on",
            &[
                ("from", &leaf(from)),
                ("owner", &leaf(owner)),
                ("member", &leaf(&misfit.id)),
            ],
        ),
    }
}

/// The changed items of `misfits` as the card says them, at most
/// [`SHOWN_ITEMS`], then how many more.
pub fn changes(misfits: &[Misfit]) -> String {
    let shown: Vec<String> = misfits
        .iter()
        .take(SHOWN_ITEMS)
        .map(change_summary)
        .collect();
    let more = misfits.len().saturating_sub(SHOWN_ITEMS);
    let shown = shown.join("; ");
    match more {
        0 => shown,
        more => trf(
            "{items}; and {count} more (all of them are in the build log)",
            &[("items", &shown), ("count", &more.to_string())],
        ),
    }
}

/// The line a mod's row shows about `verdict` for mod `name` in an instance on `build`
/// (as people read it).
pub fn line(name: &str, verdict: &Verdict, build: &str) -> String {
    let made = |commit: &str| sdk_cache::known_name(commit);
    match verdict {
        Verdict::Patch { why, .. } => why.clone(),
        Verdict::MadeFor => tr("Made for this game.").to_string(),
        Verdict::Fits { made_for } => trf(
            "Made for {made_for}. Fits this game too.",
            &[("made_for", &made(made_for))],
        ),
        Verdict::Untested { made_for, .. } => trf(
            "Made for {made_for}. It may need an update for this game: the build tries it, and leaves it out if that fails.",
            &[("made_for", &made(made_for))],
        ),
        Verdict::Exact {
            made_for,
            why: "game version",
            ..
        } => trf(
            "Made for {made_for} only. This mod targets a different Minecraft version.",
            &[("made_for", &made(made_for))],
        ),
        Verdict::Exact { made_for, why, .. } if *why == "internals" => trf(
            "Made for {made_for} only: it uses the game's internals, so it works on exactly that build.",
            &[("made_for", &made(made_for))],
        ),
        Verdict::Exact { made_for, .. } => trf(
            "Made for {made_for} only: it changes the game's own code, so it works on exactly that build.",
            &[("made_for", &made(made_for))],
        ),
        Verdict::NoList {
            made_for,
            why: Some("game-code"),
            age: Age::Newer,
        } => trf(
            "{mod}'s package doesn't list the game code it touches, so it works on {made_for} only.",
            &[("mod", name), ("made_for", &made(made_for))],
        ),
        Verdict::NoList {
            made_for,
            why: Some("game-code"),
            ..
        } => trf(
            "{mod}'s package doesn't list the game code it touches, so it works on {made_for} only. Its author can rebuild it with the current mod tools.",
            &[("mod", name), ("made_for", &made(made_for))],
        ),
        Verdict::NoList {
            made_for,
            age: Age::Newer,
            ..
        } => trf(
            "{mod}'s package doesn't say what it uses, so it works on {made_for} only.",
            &[("mod", name), ("made_for", &made(made_for))],
        ),
        Verdict::NoList { made_for, .. } => trf(
            "{mod}'s package was made by an older tool and doesn't say what it uses, so it works on {made_for} only. Its author can rebuild it with the current mod tools.",
            &[("mod", name), ("made_for", &made(made_for))],
        ),
        Verdict::DoesNotFit {
            made_for,
            misfits,
            age,
        } => {
            let made_for = made(made_for);
            let items = changes(misfits);
            let count = misfits.len().to_string();
            let args = [
                ("made_for", made_for.as_str()),
                ("build", build),
                ("count", count.as_str()),
                ("mod", name),
                ("items", items.as_str()),
            ];
            // What changed is said in the build log (one `change` line per
            // misfit); the card keeps the count and the way on (#24312).
            match (age, misfits.len()) {
                (Age::Newer, 1) => trf(
                    "Made for {made_for}, which is newer than {build}. One thing {mod} uses changed there; details are in the build log.",
                    &args,
                ),
                (Age::Newer, _) => trf(
                    "Made for {made_for}, which is newer than {build}. {count} things {mod} uses changed there; details are in the build log.",
                    &args,
                ),
                (_, 1) => trf(
                    "Made for {made_for}; this instance runs {build}. Since then the game changed one thing {mod} uses; details are in the build log.",
                    &args,
                ),
                (_, _) => trf(
                    "Made for {made_for}; this instance runs {build}. Since then the game changed {count} things {mod} uses; details are in the build log.",
                    &args,
                ),
            }
        }
    }
}

/// What a mod whose compile decides ([`Verdict::Untested`]) is called.
pub fn untested() -> &'static str {
    tr("Not tested with this game")
}

/// The headline over a verdict the build can't use.
pub fn headline(name: &str, verdict: &Verdict, build: &str) -> String {
    match verdict {
        Verdict::MadeFor | Verdict::Fits { .. } => trf("{mod} fits this game.", &[("mod", name)]),
        Verdict::Untested { .. } => untested().to_owned(),
        Verdict::Patch { .. } | Verdict::Exact { .. } | Verdict::NoList { .. } => {
            trf("{mod} works on another version only.", &[("mod", name)])
        }
        Verdict::DoesNotFit { .. } => trf(
            "{mod} isn't compatible with {build}.",
            &[("mod", name), ("build", build)],
        ),
    }
}

/// Local build names behind a failed registry check. Capturing them also keeps
/// rendering an incompatibility message from reading the SDK cache again.
pub(crate) struct NoFit {
    name: String,
    made_for: Option<String>,
    selected: Option<String>,
}

impl NoFit {
    pub(crate) fn read(name: &str, made_for: &str, commit: &str) -> Self {
        Self {
            name: name.to_owned(),
            made_for: sdk_cache::nightly_of(made_for),
            selected: sdk_cache::nightly_of(commit),
        }
    }

    pub(crate) fn text(&self) -> String {
        let selected = self.selected.as_deref();
        let build = selected
            .map(sdk_cache::nightly_name)
            .unwrap_or_else(|| tr("your Horizon version").to_owned());
        let headline = trf(
            "No version of {mod} fits {build}.",
            &[("mod", &self.name), ("build", &build)],
        );
        let made_for = self.made_for.as_deref();
        let way_on = match (sdk_cache::nightly_age(made_for, selected), made_for) {
            (Age::Newer, Some(tag)) => update_to(&sdk_cache::nightly_name(tag)),
            (Age::Older, _) => tr("Ask its author for an update made for this game.").to_owned(),
            _ => tr("Update this instance, or ask its author for an update made for this game.")
                .to_owned(),
        };
        format!("{headline} {way_on}")
    }
}

/// The status and guidance for a mod that cannot be built against this game.
pub fn unfit_route(name: &str, verdict: &Verdict, build: &str) -> Route {
    let direction = verdict.newer_build().map(update_direction);
    Route::Unfit {
        headline: headline(name, verdict, build),
        line: line(name, verdict, build),
        actions: actions(name, direction.as_deref()),
        pending_actions: actions_pending(name, direction.as_deref()),
    }
}

fn update_direction(made_for: &str) -> String {
    update_to(&sdk_cache::known_name(made_for))
}

fn update_to(made_for: &str) -> String {
    trf(
        "Update this instance to {made_for} to use it: instance settings, Installation, Game version.",
        &[("made_for", made_for)],
    )
}

/// What the player can do about a mod the build can't use.
fn actions(name: &str, direction: Option<&str>) -> String {
    if let Some(direction) = direction {
        let omitted = trf(
            "The game will be built without {mod}, which stays installed.",
            &[("mod", name)],
        );
        return format!("{omitted} {direction}");
    }
    trf(
        "The game will be built without {mod}, which stays installed. Ask its author for an update made for this game.",
        &[("mod", name)],
    )
}

/// Why a mod the build can't use won't be built, in a few words: what changed, or why it is
/// tied to its own build.
fn short(verdict: &Verdict) -> String {
    match verdict {
        Verdict::Patch { why, .. } => why.clone(),
        Verdict::MadeFor | Verdict::Fits { .. } | Verdict::Untested { .. } => String::new(),
        Verdict::Exact {
            why: "game version",
            ..
        } => tr("it targets a different Minecraft version").to_owned(),
        Verdict::Exact { why, .. } if *why == "internals" => {
            tr("it uses the game's internals").to_owned()
        }
        Verdict::Exact { .. } => tr("it changes the game's own code").to_owned(),
        Verdict::NoList {
            why: Some("game-code"),
            ..
        } => tr("its package doesn't list the game code it touches").to_owned(),
        Verdict::NoList { .. } => tr("its package doesn't say what it uses").to_owned(),
        Verdict::DoesNotFit { misfits, .. } => changes(misfits),
    }
}

/// Why a build leaves out a mod with this verdict, in a few words; None when it doesn't.
pub(crate) fn left_out_why(verdict: &Verdict) -> Option<String> {
    (!verdict.usable()).then(|| short(verdict))
}

/// Why an offered update would switch a mod off.
pub(super) fn update_why(verdict: &Verdict) -> Why {
    let why = short(verdict);
    if verdict.newer_build().is_some() {
        Why::Newer(why)
    } else {
        Why::Unfit(why)
    }
}

/// Keep trials separate from known refusals, even when no mod is a confirmed fit yet.
fn update_headline(build: &str, total: usize, off: usize, trials: usize) -> String {
    let count = total.to_string();
    let mut head = match (total, off, trials) {
        (0, _, _) => return trf("Move to {build}?", &[("build", build)]),
        (1, 0, 0) => {
            return trf(
                "Move to {build}? Your native mod fits it.",
                &[("build", build)],
            )
        }
        (_, 0, 0) => {
            return trf(
                "Move to {build}? All {count} of your native mods fit it.",
                &[("build", build), ("count", &count)],
            )
        }
        (1, 0, _) => {
            return trf(
                "Move to {build}? Your native mod will be tried.",
                &[("build", build)],
            )
        }
        (_, 0, n) if n == total => {
            return trf(
                "Move to {build}? All {count} of your native mods will be tried.",
                &[("build", build), ("count", &count)],
            )
        }
        (1, _, _) => {
            return trf(
                "Move to {build}? Your native mod doesn't fit.",
                &[("build", build)],
            )
        }
        (_, 0, _) => trf("Move to {build}?", &[("build", build)]),
        (_, 1, _) => trf(
            "Move to {build}? 1 of your {count} native mods doesn't fit.",
            &[("build", build), ("count", &count)],
        ),
        _ => trf(
            "Move to {build}? {off} of your {count} native mods don't fit.",
            &[
                ("build", build),
                ("off", &off.to_string()),
                ("count", &count),
            ],
        ),
    };
    let fits = total.saturating_sub(off + trials);
    if fits > 0 && trials > 0 {
        head.push(' ');
        head.push_str(&if fits == 1 {
            tr("1 native mod fits.").to_owned()
        } else {
            trf("{fits} native mods fit.", &[("fits", &fits.to_string())])
        });
    }
    if trials > 0 {
        head.push(' ');
        head.push_str(&match (fits, trials) {
            (0, 1) => tr("The other mod will be tried.").to_owned(),
            (0, _) => trf(
                "The other {count} will be tried.",
                &[("count", &trials.to_string())],
            ),
            (_, 1) => tr("1 native mod will be tried.").to_owned(),
            _ => trf(
                "{count} native mods will be tried.",
                &[("count", &trials.to_string())],
            ),
        });
    }
    head
}

/// What updating to `build` does to the instance's `total` native mods, said before anything is
/// downloaded (design-fit §10.1). Name the mods that will be switched off and those only the
/// build can tell about (`untested`).
pub fn update_summary(build: &str, total: usize, off: &[LeftOut], untested: &[String]) -> String {
    update_preview(build, total, off, untested, false)
}

pub(super) fn update_preview(
    build: &str,
    total: usize,
    off: &[LeftOut],
    untested: &[String],
    retry: bool,
) -> String {
    // A transport failure says nothing about whether the mod needs an update.
    let head = if retry {
        trf("Move to {build}?", &[("build", build)])
    } else {
        update_headline(build, total, off.len(), untested.len())
    };
    if off.is_empty() && untested.is_empty() {
        return head;
    }
    let mut lines: Vec<String> = off
        .iter()
        .map(|left| {
            let name = &left.id;
            match &left.why {
                Why::Unfit(why) | Why::Newer(why) if retry => trf(
                    "{mod}: left out. {why}",
                    &[("mod",name),("why",why)],
                ),
                Why::Needs(_) if retry=>left.label(),
                Why::Newer(why) => trf(
                    "{mod} does not: {why}. It will be switched off. To use it, update this instance to the version it was made for.",
                    &[("mod", name), ("why", why.trim_end_matches('.'))],
                ),
                Why::Unfit(why) => update_off(name, why),
                Why::Needs(library) => {
                    let why = trf("it needs {library}, which doesn't fit", &[("library", library)]);
                    match newer_requirement(library, off) {
                        Some(root) => trf(
                            "{mod} does not: {why}. It will be switched off. {library} was made for a newer game build than this update offers.",
                            &[("mod", name), ("why", &why), ("library", root)],
                        ),
                        None => update_off(name, &why),
                    }
                }
                _ => left.label(),
            }
        })
        .collect();
    lines.extend(untested.iter().map(|name| {
        trf(
            "{mod} may need an update: the build tries it, and switches it off if that fails.",
            &[("mod", name)],
        )
    }));
    format!("{head}\n{}", lines.join("\n"))
}

/// Find the newer-build exclusion at the end of a dependency chain, if there is one.
fn newer_requirement<'a>(mut library: &'a str, off: &'a [LeftOut]) -> Option<&'a str> {
    let mut visited = HashSet::new();
    while visited.insert(library) {
        let left = off.iter().find(|left| left.id == library)?;
        match &left.why {
            Why::Needs(next) => library = next,
            Why::Newer(_) => return Some(&left.id),
            _ => return None,
        }
    }
    None
}

fn update_off(name: &str, why: &str) -> String {
    trf(
        "{mod} does not: {why}. It will be switched off until its author makes a version that fits.",
        &[("mod", name), ("why", why.trim_end_matches('.'))],
    )
}

/// Said under an update's summary when worlds were saved with a mod it switches off.
pub fn update_worlds(worlds: &[String]) -> String {
    let named = list(worlds.iter().map(|world| format!("“{world}”")));
    if worlds.len() == 1 {
        trf(
            "One of your worlds uses a mod this update switches off: {worlds}. Opening it without that mod removes its blocks and what they hold, for good.",
            &[("worlds", &named)],
        )
    } else {
        trf(
            "{count} of your worlds use a mod this update switches off: {worlds}. Opening them without it removes its blocks and what they hold, for good.",
            &[("count", &worlds.len().to_string()), ("worlds", &named)],
        )
    }
}

/// The button that takes the update.
pub fn update() -> &'static str {
    tr("Update")
}

/// The whole message for mod `name` that the build can't use: headline, why, and what to do.
pub fn refusal(name: &str, verdict: &Verdict, build: &str) -> String {
    format!(
        "{}\n{}\n{}",
        headline(name, verdict, build),
        line(name, verdict, build),
        actions(name, verdict.newer_build().map(update_direction).as_deref())
    )
}

/// [`refusal`] for several mods that don't fit: one headline and one way on
/// for the group instead of a paragraph per mod (#24312). Every verdict
/// must be [`Verdict::DoesNotFit`]; the caller checks.
pub fn refusal_grouped(mods: &[(String, Verdict)], build: &str) -> String {
    let named = list(mods.iter().map(|(name, verdict)| match verdict {
        Verdict::DoesNotFit { made_for, .. } => {
            format!("{name} ({})", sdk_cache::known_name(made_for))
        }
        _ => name.clone(),
    }));
    // Every mod made for the same newer build: the way on is updating the
    // instance, not asking authors (#24312).
    let newer: Option<&str> = match mods.first() {
        Some((_, Verdict::DoesNotFit { made_for, age: Age::Newer, .. }))
            if mods.iter().all(|(_, verdict)| {
                matches!(verdict, Verdict::DoesNotFit { made_for: other, age: Age::Newer, .. } if other == made_for)
            }) =>
        {
            Some(made_for.as_str())
        }
        _ => None,
    };
    let (body, tail) = match newer {
        Some(made_for) => (
            trf(
                "{mods} were made for {made_for}, which is newer than {build}. Details are in the build log.",
                &[
                    ("mods", &named),
                    ("made_for", &sdk_cache::known_name(made_for)),
                    ("build", build),
                ],
            ),
            format!(
                "{} {}",
                tr("The game will be built without them; they stay installed."),
                update_direction(made_for),
            ),
        ),
        None => (
            trf(
                "{mods} haven't been updated for this version. Details are in the build log.",
                &[("mods", &named)],
            ),
            tr("The game will be built without them; they stay installed. Ask their authors for an update made for this game.").to_string(),
        ),
    };
    format!(
        "{}\n{}\n{}",
        trf(
            "{count} mods aren't compatible with {build}.",
            &[("count", &mods.len().to_string()), ("build", build)],
        ),
        body,
        tail,
    )
}

/// The message after a mod the build tried didn't compile.
pub fn did_not_build(name: &str) -> String {
    trf(
        "{mod} didn't build on this game, so it is switched off here. Ask its author for an update. Details were saved to the build log.",
        &[("mod", name)],
    )
}

/// The message after a mod's own code didn't compile.
pub(super) fn code_did_not_compile(name: &str) -> String {
    trf(
        "{mod} is switched off here: its code doesn't fit this version of Horizon. Ask its author for an update.",
        &[("mod", name)],
    )
}

/// The message after a mod stopped the build for a reason only the build log explains.
pub(super) fn stopped_the_build(name: &str) -> String {
    trf(
        "{mod} is switched off here: the game can't be built with it. The build log says why.",
        &[("mod", name)],
    )
}

/// The message after the launcher couldn't prepare a mod, for a reason that isn't the mod's.
pub(super) fn not_prepared(name: &str) -> String {
    trf(
        "{mod} is switched off here: Horizon couldn't prepare it for this game. That is a problem in Horizon, not in the mod. Please report it with the build log.",
        &[("mod", name)],
    )
}

/// What the card says when a mod's own compile failed: no compiler text, the way on.
pub fn compile_failed(name: &str) -> String {
    trf(
        "{mod} couldn't be built. The problem is in the mod, not in your game. Switch it off to play, or send the log to its author.",
        &[("mod", name)],
    )
}

/// The mod's menu while the stop for worlds saved with it is on screen: nothing is switched off
/// until the player chooses.
pub fn did_not_build_pending(name: &str) -> String {
    trf(
        "{mod} didn't build on this game. It stays on until you choose under Native mod build. Ask its author for an update.",
        &[("mod", name)],
    )
}

/// What is said when a mod the build can't use was saved into worlds: the worlds named, and
/// that opening them without the mod removes its content for good. `build` is the build the
/// mod doesn't fit.
pub fn worlds_at_stake(name: &str, build: &str, worlds: &[String]) -> String {
    let headline = trf(
        "{mod} doesn't fit {build}.",
        &[("mod", name), ("build", build)],
    );
    format!("{headline}\n{}", worlds_body(name, worlds))
}

/// [`worlds_at_stake`] for a mod made for a newer build.
pub(super) fn worlds_at_stake_newer(
    name: &str,
    build: &str,
    worlds: &[String],
    made_for: &str,
) -> String {
    format!(
        "{}\n{}",
        worlds_at_stake(name, build, worlds),
        update_direction(made_for)
    )
}

/// [`worlds_at_stake`] for a mod whose compile against `build` failed.
pub fn worlds_at_stake_unbuilt(name: &str, build: &str, worlds: &[String]) -> String {
    let headline = trf(
        "{mod} didn't build on {build}.",
        &[("mod", name), ("build", build)],
    );
    format!("{headline}\n{}", worlds_body(name, worlds))
}

/// [`worlds_at_stake`] for several plainly-unfit mods saved into one world:
/// said once for the world instead of repeating the warning per mod (#24312).
pub fn worlds_at_stake_grouped(mods: &[String], build: &str, world: &str) -> String {
    let named = list(mods.iter().cloned());
    let headline = trf(
        "{mods} don't fit {build}.",
        &[("mods", &named), ("build", build)],
    );
    format!("{headline}\n{}", worlds_body_grouped(&named, world))
}

/// The worlds saved with mods that the build after a failed start goes on without. Not all of
/// those misfit: some are only left out to find what stopped the game.
pub(super) fn worlds_after_failed_start(saved: &[(&crate::worlds::World, Vec<String>)]) -> String {
    let built = match saved {
        [(_, first), rest @ ..] if first.len() == 1 && rest.iter().all(|(_, m)| m == first) => trf(
            "The game will be built without {mod}, which stays installed.",
            &[("mod", &first[0])],
        ),
        _ => tr("The game will be built without them; they stay installed.").to_owned(),
    };
    let mut lines = vec![tr("The game failed to start.").to_owned()];
    lines.extend(worlds_without(saved));
    lines.push(built);
    lines.join("\n")
}

/// What opening each world without the mods beside it does.
pub fn worlds_without(saved: &[(&crate::worlds::World, Vec<String>)]) -> Vec<String> {
    if let [(_, first), rest @ ..] = saved {
        if first.len() == 1 && rest.iter().all(|(_, mods)| mods == first) {
            let worlds: Vec<String> = saved.iter().map(|(world, _)| world.name.clone()).collect();
            return vec![worlds_body(&first[0], &worlds)];
        }
    }
    (saved.iter())
        .map(|(world, mods)| match &mods[..] {
            [name] => worlds_body(name, std::slice::from_ref(&world.name)),
            _ => worlds_body_grouped(&list(mods.iter().cloned()), &world.name),
        })
        .collect()
}

/// The one world saved with `mods`, and what opening it without them does.
fn worlds_body_grouped(mods: &str, world: &str) -> String {
    trf(
        "One of your worlds uses {mods}: \u{201c}{world}\u{201d}. Opening it without them removes their blocks and what they hold, for good.",
        &[("mods", mods), ("world", world)],
    )
}

/// The worlds saved with mod `name`, and what opening them without it does.
fn worlds_body(name: &str, worlds: &[String]) -> String {
    let named = list(worlds.iter().map(|world| format!("“{world}”")));
    if worlds.len() == 1 {
        trf(
            "One of your worlds uses {mod}: {worlds}. Opening it without {mod} removes its blocks and what they hold, for good.",
            &[("mod", name), ("worlds", &named)],
        )
    } else {
        trf(
            "{count} of your worlds use {mod}: {worlds}. Opening them without {mod} removes its blocks and what they hold, for good.",
            &[
                ("count", &worlds.len().to_string()),
                ("mod", name),
                ("worlds", &named),
            ],
        )
    }
}

/// The choice that keeps everything as it is, said on its button: the version `current` (a
/// game build's tag) named as the Versions page names it.
pub fn stay(current: &str) -> String {
    let name = crate::nightly::update_name(current).unwrap_or_else(|| current.to_owned());
    trf("Stay on {build}", &[("build", &name)])
}

/// The other choice, said on its button.
pub fn back_up_and_update(worlds: usize) -> &'static str {
    match worlds {
        1 => tr("Back up this world and update"),
        _ => tr("Back up these worlds and update"),
    }
}

/// [`back_up_and_update`] on the Build panel, where nothing is being updated:
/// the backup, then the build - or the launch, when Build and play stopped
/// here and its intent is still pending (#24312).
pub fn back_up_and_build(worlds: usize, play: bool) -> &'static str {
    match (worlds, play) {
        (1, false) => tr("Back up this world & build without them"),
        (_, false) => tr("Back up these worlds & build without them"),
        (1, true) => tr("Back up this world & play without them"),
        (_, true) => tr("Back up these worlds & play without them"),
    }
}

/// The choice on the Build panel that builds nothing.
pub fn dont_build() -> &'static str {
    tr("Don't build")
}

/// The chip's headline for a mod whose compile failed.
pub fn didnt_build_headline(name: &str) -> String {
    trf("{mod} didn't build", &[("mod", name)])
}

/// The chip's menu after the player chose and the failed mod is still there.
pub fn did_not_build_last(name: &str) -> String {
    trf(
        "{mod} didn't build on this game the last time. Ask its author for an update.",
        &[("mod", name)],
    )
}

/// What the mod's status says while a world prevents its omission.
fn actions_pending(name: &str, direction: Option<&str>) -> String {
    let pending = trf(
        "The build is stopped until you choose under Native mod build; {mod} stays on until then.",
        &[("mod", name)],
    );
    match direction {
        Some(direction) => format!("{pending} {direction}"),
        None => pending,
    }
}

#[cfg(test)]
#[path = "fit_tests.rs"]
mod tests;
