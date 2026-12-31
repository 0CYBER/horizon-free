//! Registry versions can target the same Minecraft release and different Horizon wire
//! layouts. Use the instance's signed SDK descriptions. Never execute a guest to check it.
use super::{incompatible_wasm, index, installed, tr, trf};
use crate::native_mods::sdk_cache::{History, LocalFit};
use horizon_platform::mod_package::{manifest, mod_surface::boundary::Boundary, Package};
use horizon_release_sign::dist::{File, Releases};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// One lazy snapshot per browser operation. Browsing can use verified, cached descriptions
/// but only an install may fetch them.
#[derive(Default)]
pub(crate) struct Target {
    tag: Option<String>,
    game: OnceCell<Option<Game>>,
    /// The same game, for the fit of native mods.
    native: OnceCell<Option<LocalFit>>,
    native_history: History,
}

impl Target {
    pub(crate) fn new(tag: Option<String>) -> Self {
        Self {
            tag,
            ..Self::default()
        }
    }

    pub(crate) fn with_native_history(mut self, history: History) -> Self {
        self.native_history = history;
        self
    }

    /// The build native mods are compared with. Workers only: naming it can read its release.
    pub(super) fn native(&self) -> Option<&LocalFit> {
        self.native
            .get_or_init(|| {
                Some(
                    LocalFit::for_version(self.tag.clone()?)?
                        .with_history(self.native_history.clone()),
                )
            })
            .as_ref()
    }

    #[cfg(test)]
    pub(super) fn plays_native(&self, build: LocalFit) {
        assert!(self
            .native
            .set(Some(build.with_history(self.native_history.clone())))
            .is_ok());
    }

    /// The picker needs positive evidence; "not known to be refused" isn't a fit.
    pub(super) fn fits(&self, package: &Package, path: &Path) -> Result<bool, String> {
        // Nightly aliases can rotate away from an installed build. Its verified
        // SDK proof still identifies the commit whose calls must be compared.
        let game = self.game.get_or_init(|| {
            let build = self.native()?;
            let records = crate::dist::snapshot().ok()?;
            Game::new(
                records.releases().ok()?,
                self.tag.as_deref()?,
                Some(build.commit.clone()),
                crate::backend::data_dir().join("wasm-calls"),
            )
        });
        if game.is_none() {
            return Err(not_comparable().into());
        }
        if inspect_on(Some(self), package, path, false)?.is_some() {
            return Ok(false);
        }
        if unverified_on(Some(self), package, path)? {
            return Err(not_comparable().into());
        }
        Ok(true)
    }

    fn game(&self) -> Option<&Game> {
        self.game
            .get_or_init(|| {
                let tag = self.tag.as_deref()?;
                let records = crate::dist::snapshot().ok()?;
                let releases = records.releases().ok()?;
                let build = crate::native_mods::about(tag)
                    .map(|a| a.horizon)
                    .or_else(|| {
                        crate::developer_install::is_developer(tag)
                            .then(|| crate::developer_install::revision(tag).ok())
                            .flatten()
                    });
                Game::new(
                    releases,
                    tag,
                    build,
                    crate::backend::data_dir().join("wasm-calls"),
                )
            })
            .as_ref()
    }
}

/// The installed version the running operation picks for, when mods can be compared with it.
pub(super) fn game_tag() -> Option<String> {
    let target = crate::game_shader_api::wasm_target()?;
    target.game()?;
    target.tag.clone()
}

/// Whether mods can be compared with the build the running operation is for.
pub(super) fn comparable() -> bool {
    crate::game_shader_api::wasm_target().is_some_and(|target| target.game().is_some())
}

struct Game {
    build: String,
    pins: HashMap<String, File>,
    bases: Vec<String>,
    cache: PathBuf,
    loaded: RefCell<HashMap<String, Option<Rc<Boundary>>>>,
    /// Descriptions that couldn't be fetched, with why: not asked for again in this operation.
    failed: RefCell<HashMap<String, String>>,
}

impl Game {
    fn new(releases: &Releases, tag: &str, build: Option<String>, cache: PathBuf) -> Option<Self> {
        // The game and SDK tags pin the same sdk.json. Never guess from a short
        // Nightly suffix, date or Minecraft version.
        let build = build.or_else(|| {
            let sdk = releases.tag(tag)?.file("sdk.json")?;
            releases.tags.iter().find_map(|t| {
                let id = t.tag.strip_prefix("sdk-")?;
                (t.file("sdk.json")? == sdk).then(|| id.to_owned())
            })
        })?;
        if build.len() != 40 || !build.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let pins = releases
            .tags
            .iter()
            .filter_map(|t| {
                Some((
                    t.tag.strip_prefix("sdk-")?.to_owned(),
                    t.file("calls.json")?.clone(),
                ))
            })
            .collect::<HashMap<_, _>>();
        pins.get(&build)?;
        Some(Self {
            build,
            pins,
            bases: releases.bases.clone(),
            cache,
            loaded: RefCell::default(),
            failed: RefCell::default(),
        })
    }

    fn calls(&self, id: &str, fetch: bool) -> Result<Option<Rc<Boundary>>, String> {
        let Some(pin) = self.pins.get(id) else {
            return Ok(None);
        };
        if let Some(found) = self.loaded.borrow().get(id) {
            if found.is_some() || !fetch {
                return Ok(found.clone());
            }
        }
        let path = self.cache.join(&pin.sha256);
        let valid = |b: &[u8]| b.len() as u64 == pin.size && index::sha256(b) == pin.sha256;
        let mut bytes = fs::metadata(&path)
            .ok()
            .filter(|m| m.len() == pin.size)
            .and_then(|_| fs::read(&path).ok())
            .filter(|b| valid(b));
        if bytes.is_none() && fetch {
            if let Some(why) = self.failed.borrow().get(id) {
                return Err(why.clone());
            }
            let error = || tr("Could not verify the mod SDK for this game. Try again.").to_string();
            let body = crate::dist::small_from(
                &self.bases,
                &format!("sdk-{id}"),
                "calls.json",
                pin.size,
                |b| valid(b).then_some(()).ok_or_else(error),
            )
            .and_then(|body| body.ok_or_else(error))
            .inspect_err(|why| {
                self.failed.borrow_mut().insert(id.to_owned(), why.clone());
            })?;
            if fs::create_dir_all(&self.cache).is_ok() {
                let _ = installed::write_atomic(&self.cache, "calls-", ".tmp", &path, &body);
            }
            bytes = Some(body);
        }
        let calls = bytes
            .as_deref()
            .map(Boundary::read)
            .transpose()?
            .map(Rc::new);
        self.loaded
            .borrow_mut()
            .insert(id.to_owned(), calls.clone());
        Ok(calls)
    }

    /// Whether its description is on this machine.
    fn described(&self) -> bool {
        matches!(self.calls(&self.build, false), Ok(Some(_)))
    }

    /// Whether the game loads mods by the calls they use, not by all they import. `None` while its
    /// description isn't at hand.
    fn loads_by_use(&self, fetch: bool) -> Result<Option<bool>, String> {
        let calls = self.calls(&self.build, fetch)?;
        Ok(calls.map(|calls| calls.loads.as_ref().is_some_and(|loads| loads.unused_calls)))
    }

    fn mismatch(
        &self,
        sdk: &str,
        package: Option<(&Package, &Path)>,
    ) -> Result<Option<String>, String> {
        if sdk == self.build || self.pins.get(sdk) == self.pins.get(&self.build) {
            return Ok(None);
        }
        let fetch = package.is_some();
        let Some(built) = self.calls(sdk, fetch)? else {
            return Ok(None);
        };
        let Some(game) = self.calls(&self.build, fetch)? else {
            return Ok(None);
        };
        // Without the binary we can only rule out changes to the common transport and
        // callbacks. A removed host call matters only if this binary imports it.
        // Likewise a changed callback matters only if the mod uses it, to a game that says so.
        let (imports, uses) = match package {
            Some((p, path)) => (
                manifest::inspect_wasm_imports(&p.wasm(path)?).map_err(|e| e.to_string())?,
                Package::used_calls(path),
            ),
            None => Default::default(),
        };
        let uses = uses.or_else(|| package.is_none().then(Default::default));
        let mismatch = imports.mismatch(sdk, &built, &game, uses.as_ref());
        Ok(mismatch.map(|_| {
            trf(
                "This mod is incompatible with Horizon {build}.",
                &[("build", &self.build[..7])],
            )
        }))
    }
}

/// The installed version the running operation picks for, while its description isn't on this
/// machine: until [`describe`] fetched it, [`listed`] shows a mod that may fit as one that doesn't.
pub fn undescribed() -> Option<String> {
    let target = crate::game_shader_api::wasm_target()?;
    let described = target.game()?.described();
    target.tag.clone().filter(|_| !described)
}

/// Fetches the description of installed version `version`, one small file. Workers only. True when
/// the next operation will read it: asking again after a false would only fail the same way.
pub fn describe(version: &str) -> bool {
    describe_with(|| Target::new(Some(version.to_owned())))
}

fn describe_with(target: impl Fn() -> Target) -> bool {
    let fetched = (target().game()).is_some_and(|game| game.calls(&game.build, true).is_ok());
    fetched && target().game().is_some_and(Game::described)
}

/// No network while listing versions. Missing evidence leaves the runtime checks in force.
pub(super) fn listed(v: &index::Version) -> Option<String> {
    if let Some(why) = v.wasm_incompatible() {
        return Some(incompatible_wasm(&why));
    }
    let wasm = v.wasm.as_ref()?;
    let target = crate::game_shader_api::wasm_target();
    let game = target.as_ref().and_then(|target| target.game());
    // As the install judges it: a game that says nothing of it takes no unused denied call.
    let by_use = game.and_then(|game| game.loads_by_use(false).ok().flatten());
    if let Some(why) = wasm.incompatible_with(by_use == Some(true)) {
        return Some(incompatible_wasm(&why));
    }
    game?.mismatch(wasm.sdk.as_deref()?, None).ok().flatten()
}

/// A proven mismatch can skip a version. A read or verification error must abort instead.
pub(super) fn inspect(
    package: &Package,
    path: &Path,
    require_match: bool,
) -> Result<Option<String>, String> {
    inspect_on(
        crate::game_shader_api::wasm_target().as_deref(),
        package,
        path,
        require_match,
    )
}

/// As [`inspect`], for the game `target` instead of the one the running operation picks for.
fn inspect_on(
    target: Option<&Target>,
    package: &Package,
    path: &Path,
    require_match: bool,
) -> Result<Option<String>, String> {
    let Some(wasm) = index::Wasm::inspect(package, path)? else {
        return Ok(None);
    };
    if let Some(why) = wasm.incompatible() {
        return Ok(Some(incompatible_wasm(&why)));
    }
    let game = target.and_then(|target| target.game());
    // A missing description ordinarily leaves the decision to the game. Do not expand
    // cross-release support on that basis, even for an old index with no Wasm metadata.
    if require_match
        && !matches!((&wasm.sdk, game), (Some(sdk), Some(g)) if
        manifest::revision(sdk) && g.pins.contains_key(sdk))
    {
        return Ok(Some(not_comparable().to_owned()));
    }
    // A game that says nothing of it judges the mod by all it imports.
    let by_use = match game {
        Some(game) if !wasm.unused_denied_calls.is_empty() => game.loads_by_use(true)?,
        _ => None,
    };
    if let Some(why) = wasm.incompatible_with(by_use == Some(true)) {
        return Ok(Some(incompatible_wasm(&why)));
    }
    match (wasm.sdk, game) {
        (Some(sdk), Some(game)) => game.mismatch(&sdk, Some((package, path))),
        _ => Ok(None),
    }
}

/// What the installed files of WebAssembly mods say about a game ([`refused`]).
#[derive(Debug, Default)]
pub struct Refused {
    /// The files the game refuses to load, with why: what an install of them would say.
    pub files: HashMap<String, String>,
    /// The files that can't be compared with it: only the game can tell whether it loads them.
    pub unchecked: HashSet<String>,
    /// Something couldn't be compared now (offline, say): asking again later may tell more.
    pub open: bool,
}

/// Which of the WebAssembly mods `files` in the game folder `home` installed version `version`
/// refuses to load. Workers only: it can fetch one small file per SDK, once.
pub fn refused(version: &str, home: &Path, files: &[String]) -> Refused {
    refused_on(&Target::new(Some(version.to_owned())), home, files)
}

fn refused_on(target: &Target, home: &Path, files: &[String]) -> Refused {
    let mut found = Refused {
        open: target.game().is_none(),
        ..Refused::default()
    };
    for file in files {
        let path = home.join(file);
        // A file that isn't a mod is the list's to tell.
        let Ok(package) = Package::read(&path) else {
            continue;
        };
        match inspect_on(Some(target), &package, &path, false) {
            Ok(Some(why)) => {
                found.files.insert(file.clone(), why);
            }
            Ok(None) => {
                if unverified_on(Some(target), &package, &path) == Ok(true) {
                    found.unchecked.insert(file.clone());
                }
            }
            Err(_) => found.open = true,
        }
    }
    found
}

/// Whether the game's SDK description is published and the package's is not, so nothing shows
/// they fit. The game decides about such a build; it is no fallback for a refused newer one.
pub(super) fn unverified(package: &Package, path: &Path) -> Result<bool, String> {
    unverified_on(
        crate::game_shader_api::wasm_target().as_deref(),
        package,
        path,
    )
}

/// As [`unverified`], for the game `target` instead of the one the running operation picks for.
fn unverified_on(target: Option<&Target>, package: &Package, path: &Path) -> Result<bool, String> {
    let sdk = index::Wasm::inspect(package, path)?.map(|wasm| wasm.sdk);
    let (Some(sdk), Some(target)) = (sdk, target) else {
        return Ok(false);
    };
    Ok(target
        .game()
        .is_some_and(|game| sdk.is_none_or(|sdk| !game.pins.contains_key(&sdk))))
}

/// Why a mod is left out that can never be compared with the game's build.
pub fn not_comparable() -> &'static str {
    tr("it can't be compared with this build")
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::browser::horizon::{
        install_from, install_planned, install_version, installable, project_of,
        tests::{sample, wasm_importing},
        update_from, Files, Pick,
    };
    use horizon_platform::mod_package::mod_surface::boundary::Loads;
    use horizon_release_sign::dist::Tag;

    /// Refuses a mod by all it imports.
    pub(in super::super) const OLD: &str = "1111111111111111111111111111111111111111";
    /// Loads a mod by the calls it uses.
    pub(in super::super) const NEW: &str = "2222222222222222222222222222222222222222";

    fn game(cache: &Path, build: &str) -> Game {
        let file = |name: &str, data: &[u8]| File {
            name: name.into(),
            size: data.len() as u64,
            sha256: index::sha256(data),
        };
        let tag = |name: String, files| Tag {
            tag: name,
            files,
            title: String::new(),
            sums: String::new(),
            minecraft: None,
        };
        let mut tags = vec![tag(
            "selected".into(),
            vec![file("sdk.json", build.as_bytes())],
        )];
        for id in [NEW, OLD] {
            let bytes = Boundary {
                schema: 1,
                core: id.into(),
                core_owned: vec![],
                calls: vec![],
                wrappers: Default::default(),
                loads: (id == NEW).then(|| Loads {
                    sdks: vec![],
                    unused_calls: true,
                }),
                revision: None,
            }
            .to_json();
            let pin = file("calls.json", bytes.as_bytes());
            fs::write(cache.join(&pin.sha256), bytes).unwrap();
            tags.push(tag(
                format!("sdk-{id}"),
                vec![file("sdk.json", id.as_bytes()), pin],
            ));
        }
        let releases = Releases {
            tags,
            objects: Default::default(),
            links: Default::default(),
            bases: vec![],
        };
        Game::new(&releases, "selected", None, cache.to_owned()).unwrap()
    }

    pub(in super::super) fn on_build(dir: &Path, build: &str, run: impl FnOnce()) {
        on_build_for_game(dir, build, super::super::GAME, run);
    }

    pub(in super::super) fn on_build_for_game(
        dir: &Path,
        build: &str,
        minecraft: &str,
        run: impl FnOnce(),
    ) {
        crate::game_shader_api::tests::with_game(&[], || {
            let target = crate::game_shader_api::wasm_target().unwrap();
            assert!(target.game.set(Some(game(dir, build))).is_ok());
            target.plays_native(LocalFit::published_for_game(
                &dir.join("target-sdk").join(minecraft).join(build),
                build,
                "same",
                None,
                true,
                minecraft,
            ));
            run()
        });
    }

    pub(in super::super) fn registry(dir: &Path) -> index::Index {
        registry_with_internals(dir, false)
    }

    fn registry_with_internals(dir: &Path, internals: bool) -> index::Index {
        registry_of(dir, internals, [("2.0.0", NEW), ("1.0.0", OLD)])
    }

    pub(in super::super) fn registry_of<const N: usize>(
        dir: &Path,
        internals: bool,
        versions: [(&str, &str); N],
    ) -> index::Index {
        let mut index = sample();
        let mut p = index.project("coords_hud").unwrap().clone();
        p.key = None;
        let module = wasm_importing("ClientHost::example#00000000000000ff");
        p.versions = versions
            .map(|(version, sdk)| {
                let mut v = p.versions[0].clone();
                let mut manifest = format!(
                    r#"
id = "coords_hud"
name = "HUD"
version = "{version}"
api = "0.2"
capabilities = ["registries"]
[wasm]
sha512 = "{}"
toolchain = "1.99.1"
built_with = "test"
"#,
                    manifest::sha512_of(&module)
                );
                if internals && sdk == NEW {
                    manifest.push_str("[[internals]]\npath = 'Round::listening'\nkind = 'field'\n");
                }
                let uses = serde_json::json!({"schema":1,"made_for":sdk,"entries":[]}).to_string();
                let bytes = Package::write_files(
                    &manifest,
                    &[("mod.wasm", &module), ("uses.json", uses.as_bytes())],
                )
                .unwrap();
                let name = format!("coords_hud-{version}.hmod");
                let path = dir.join(&name);
                fs::write(&path, &bytes).unwrap();
                v.file = index::File {
                    name,
                    url: format!("file://{}", path.display()),
                    size: bytes.len() as u64,
                    sha256: index::sha256(&bytes),
                    signature: None,
                };
                v.version = version.into();
                v.side = Some(mod_vocab::Side::Client);
                v.api = "0.2".into();
                v.capabilities = vec![horizon_platform::mod_package::Capability::Registries].into();
                v.game = super::super::GAME.into();
                v.wasm = None;
                v
            })
            .into();
        index.projects = vec![p];
        index
    }

    #[test]
    fn an_old_wasm_release_needs_a_verified_wire_match_even_without_index_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let mut index = registry(dir.path());
        for v in &mut index.projects[0].versions {
            v.game = "26.1".into();
        }
        let p = &index.projects[0];
        let newest = &p.versions[0];
        assert!(newest.wasm.is_none());
        assert_eq!(
            super::super::fit::known(
                p,
                newest,
                OLD,
                None,
                Some(&newest.api),
                Some(super::super::GAME),
            ),
            super::super::fit::Verdict::Untested
        );
        let item = project_of(&index, p).unwrap();
        assert!(item.support().installable());
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        let install = |version| {
            install_planned(
                &index,
                &Files::LOCAL,
                p,
                &home,
                Pick {
                    exact: Some(version),
                    back: None,
                },
                || Ok(()),
                &|_, _| {},
            )
        };
        crate::game_shader_api::tests::with_game(&[], || {
            assert!(install(&p.versions[1]).is_err());
            assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
        });
        on_build(dir.path(), OLD, || {
            assert!(install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {}).is_err());
            assert!(install(newest).is_err());
            assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
            assert_eq!(install(&p.versions[1]).unwrap()[0].version, "1.0.0");
            assert_eq!(
                index::sha256_file(&home.join("horizon-mods/coords_hud.hmod")).unwrap(),
                p.versions[1].file.sha256
            );
        });
    }

    #[test]
    fn previous_game_internals_fall_back_before_installing_or_reenabling() {
        let dir = tempfile::tempdir().unwrap();
        let mut index = registry_with_internals(dir.path(), true);
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        let install = |index: &index::Index| {
            let item = project_of(index, &index.projects[0]).unwrap();
            install_from(index, &Files::LOCAL, &item, &home, &|_, _| {}).unwrap()[0]
                .version
                .clone()
        };
        index.projects[0].versions[0].game = "26.3".into();
        assert_eq!(install(&index), "1.0.0");
        index.projects[0].versions[0].game = super::super::GAME.into();
        assert_eq!(install(&index), "2.0.0");
        index.projects[0].versions[0].game = "26.3".into();
        let p = &index.projects[0];
        let error = install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {})
            .unwrap_err();
        assert!(error.contains("internals"), "{error}");
    }

    #[test]
    fn legacy_index_chooses_by_game_and_an_exact_pin_never_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let index = registry(dir.path());
        let p = &index.projects[0];
        let item = project_of(&index, p).unwrap();
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        let install = || {
            install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {}).unwrap()[0]
                .version
                .clone()
        };
        on_build(dir.path(), NEW, || assert_eq!(install(), "2.0.0"));
        on_build(dir.path(), OLD, || {
            assert_eq!(install(), "1.0.0");
            assert!(
                install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {})
                    .is_err()
            );
            assert_eq!(
                index::sha256_file(&home.join("horizon-mods/coords_hud.hmod")).unwrap(),
                p.versions[1].file.sha256
            );
        });
    }

    #[test]
    fn installed_files_are_checked_for_the_version_asked_about() {
        let dir = tempfile::tempdir().unwrap();
        registry(dir.path());
        fs::write(dir.path().join("broken.hmod"), "broken").unwrap();
        let names = ["2.0.0", "1.0.0"].map(|v| format!("coords_hud-{v}.hmod"));
        let files = [
            names[0].clone(),
            names[1].clone(),
            "broken.hmod".into(),
            "gone.hmod".into(),
        ];
        for (build, unfit) in [(OLD, &names[0]), (NEW, &names[1])] {
            let target = Target::default();
            assert!(target.game.set(Some(game(dir.path(), build))).is_ok());
            let found = refused_on(&target, dir.path(), &files);
            assert!(!found.open);
            let refused = found.files;
            assert_eq!(refused.keys().collect::<Vec<_>>(), [unfit]);
            assert!(refused[unfit].contains(&build[..7]), "{refused:?}");
        }
        // A description that can't be fetched leaves the answer open.
        let target = Target::default();
        assert!(target.game.set(Some(game(dir.path(), OLD))).is_ok());
        for pin in target.game().unwrap().pins.values() {
            fs::remove_file(dir.path().join(&pin.sha256)).unwrap();
        }
        let unfetched = refused_on(&target, dir.path(), &files);
        assert!(unfetched.open && unfetched.files.is_empty());
        // Without a release to compare with, nothing is known yet.
        let unknown = refused_on(&Target::default(), dir.path(), &files);
        assert!(unknown.open && unknown.files.is_empty());
    }

    /// Built with an SDK nobody published: only the game can tell.
    const UNPUBLISHED: &str = "3333333333333333333333333333333333333333";

    fn judged(dir: &Path, build: &str, files: &[String]) -> (Vec<String>, Vec<String>) {
        let target = Target::default();
        assert!(target.game.set(Some(game(dir, build))).is_ok());
        let found = refused_on(&target, dir, files);
        let sorted = |mut names: Vec<String>| {
            names.sort();
            names
        };
        (
            sorted(found.files.into_keys().collect()),
            sorted(found.unchecked.into_iter().collect()),
        )
    }

    /// An instance that falls back to another build is judged by that one.
    #[test]
    fn what_cannot_be_compared_is_unchecked_and_another_build_is_judged_anew() {
        let dir = tempfile::tempdir().unwrap();
        registry_of(
            dir.path(),
            false,
            [("3.0.0", UNPUBLISHED), ("2.0.0", NEW), ("1.0.0", OLD)],
        );
        let [unknown, new, old] =
            ["3.0.0", "2.0.0", "1.0.0"].map(|v| format!("coords_hud-{v}.hmod"));
        let files = [unknown.clone(), new.clone(), old.clone()];
        let judged = |build| judged(dir.path(), build, &files);
        assert_eq!(judged(OLD), (vec![new], vec![unknown.clone()]));
        assert_eq!(judged(NEW), (vec![old], vec![unknown]));
    }

    /// A library's file says nothing about the mods that need it, and its fitting version clears it.
    #[test]
    fn a_library_that_fits_again_leaves_no_mod_marked() {
        let dir = tempfile::tempdir().unwrap();
        registry_of(
            dir.path(),
            false,
            [("3.0.0", UNPUBLISHED), ("2.0.0", OLD), ("1.0.0", NEW)],
        );
        let file = |v: &str| dir.path().join(format!("coords_hud-{v}.hmod"));
        let files = ["library.hmod".to_owned(), "dependent.hmod".to_owned()];
        fs::copy(file("2.0.0"), dir.path().join(&files[1])).unwrap();
        fs::copy(file("3.0.0"), dir.path().join(&files[0])).unwrap();
        let judged = || judged(dir.path(), OLD, &files);
        assert_eq!(judged(), (vec![], vec![files[0].clone()]));
        fs::copy(file("1.0.0"), dir.path().join(&files[0])).unwrap();
        assert_eq!(judged(), (vec![files[0].clone()], vec![]));
        fs::copy(file("2.0.0"), dir.path().join(&files[0])).unwrap();
        assert_eq!(judged(), (vec![], vec![]));
    }

    #[test]
    fn the_browser_installs_the_version_that_fits_unless_the_game_changed_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let index = registry(dir.path());
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        let install = |publish: Result<(), String>| {
            let p = &index.projects[0];
            let check = || publish.clone();
            install_planned(
                &index,
                &Files::LOCAL,
                p,
                &home,
                crate::browser::horizon::Pick::default(),
                check,
                &|_, _| {},
            )
        };
        on_build(dir.path(), OLD, || {
            assert_eq!(install(Err("changed".into())).unwrap_err(), "changed");
            assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
            assert_eq!(install(Ok(())).unwrap()[0].version, "1.0.0");
        });
    }

    #[test]
    fn a_mod_is_not_offered_when_its_dependency_does_not_fit_the_installed_game() {
        let dir = tempfile::tempdir().unwrap();
        let mut index = registry(dir.path());
        for (v, sdk) in index.projects[0].versions.iter_mut().zip([NEW, OLD]) {
            v.wasm = Some(index::Wasm {
                sdk: Some(sdk.into()),
                ..Default::default()
            });
        }
        let mut app = index.projects[0].clone();
        app.id = "app".into();
        app.name = "App".into();
        app.versions.truncate(1);
        app.versions[0].wasm = None;
        app.versions[0].dependencies = vec![index::Requirement {
            id: "coords_hud".into(),
            version: "^2".into(),
            sha256: String::new(),
        }];
        index.projects.push(app);
        let app = |index: &index::Index| index.project("app").unwrap().clone();
        on_build(dir.path(), OLD, || {
            assert!(installable(&index, &app(&index)).is_none());
            let why = project_of(&index, &app(&index)).unwrap();
            let crate::browser::Support::No(why) = why.support() else {
                panic!("offered, though the installer refuses its dependency");
            };
            assert!(why.contains("HUD") && why.contains("^2"), "{why}");
        });
        on_build(dir.path(), NEW, || {
            assert!(installable(&index, &app(&index)).is_some());
        });
        // Any version will do: the older build fits the older game.
        index.projects[1].versions[0].dependencies[0].version = String::new();
        on_build(dir.path(), OLD, || {
            assert!(installable(&index, &app(&index)).is_some());
        });
    }

    /// The offer is remembered for a run of the launcher, but not past what is published since
    /// for its dependencies.
    #[test]
    fn an_update_shows_as_soon_as_its_dependency_is_published() {
        let dir = tempfile::tempdir().unwrap();
        let mut index = registry_of(dir.path(), false, [("2.0.0", NEW), ("1.0.0", NEW)]);
        let mut core = index.projects[0].clone();
        core.id = "core".into();
        core.name = "Core".into();
        core.versions.truncate(1);
        core.versions[0].version = "1.0.0".into();
        index.projects[0].versions[0].dependencies = vec![index::Requirement {
            id: "core".into(),
            version: "^1".into(),
            sha256: String::new(),
        }];
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        let target = Target::new(Some("an-update-shows".into()));
        assert!(target.game.set(Some(game(dir.path(), NEW))).is_ok());
        crate::game_shader_api::tests::with_target(&[], Rc::new(target), || {
            assert!(game_tag().is_some(), "the offer is remembered");
            let p = &index.projects[0];
            install_version(&index, &Files::LOCAL, p, &p.versions[1], &home, &|_, _| {}).unwrap();
            let entry = installed::Installed::load(&home).unwrap().entries[0].clone();
            assert_eq!(entry.version, "1.0.0");
            let offer = |index: &index::Index| {
                let offer = update_from(index, &Files::LOCAL, &home, &entry).unwrap();
                offer.map(|v| v.number)
            };
            assert_eq!(offer(&index), None);
            index.projects.push(core);
            assert_eq!(offer(&index).as_deref(), Some("2.0.0"));
        });
    }

    #[test]
    fn update_offers_an_older_version_only_for_an_untouched_build_the_game_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let index = registry(dir.path());
        let p = &index.projects[0];
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        let entry = || installed::Installed::load(&home).unwrap().entries[0].clone();
        let offer =
            || update_from(&index, &Files::LOCAL, &home, &entry()).map(|v| v.map(|v| v.number));
        on_build(dir.path(), NEW, || {
            install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap();
            assert_eq!(offer().unwrap(), None);
        });
        let file = home.join(entry().file);
        on_build(dir.path(), OLD, || {
            assert_eq!(offer().unwrap().as_deref(), Some("1.0.0"));
            let ours = fs::read(&file).unwrap();
            fs::write(&file, b"changed by hand").unwrap();
            assert_eq!(offer().unwrap(), None);
            fs::write(&file, ours).unwrap();
            let item = project_of(&index, p).unwrap();
            install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {}).unwrap();
            assert_eq!(entry().version, "1.0.0");
            // The newer one still doesn't fit: nothing to offer.
            assert_eq!(offer().unwrap(), None);
        });
        on_build(dir.path(), NEW, || {
            assert_eq!(offer().unwrap().as_deref(), Some("2.0.0"));
        });
    }

    #[test]
    fn automatic_updates_only_report_what_the_player_can_act_on() {
        use crate::browser::horizon::auto::{run_with, Context, Report};
        let dir = tempfile::tempdir().unwrap();
        let index = registry(dir.path());
        let p = &index.projects[0];
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        let run = || {
            let ctx = Context { in_pack: false };
            run_with(&index, &Files::LOCAL, &home, &ctx, &|_, _| {})
        };
        on_build(dir.path(), OLD, || {
            install_version(&index, &Files::LOCAL, p, &p.versions[1], &home, &|_, _| {}).unwrap();
            // 2.0.0 is for a newer game and 1.0.0 runs: nothing is wrong.
            assert_eq!(run(), Report::default());
        });
        on_build(dir.path(), NEW, || {
            let report = run();
            assert!(report.failed.is_empty(), "{report:?}");
            assert!(report.held[0].contains("2.0.0 waits for you"), "{report:?}");
            // A download that breaks is a real failure.
            fs::write(dir.path().join(&p.versions[0].file.name), b"corrupt").unwrap();
            assert_eq!(run().failed.len(), 1);
        });
        let entries = installed::Installed::load(&home).unwrap().entries;
        assert_eq!(entries[0].version, "1.0.0");
    }

    #[test]
    fn automatic_updates_keep_their_rules_for_the_version_that_loads() {
        use crate::browser::horizon::auto::{run_with, Context, Report};
        let dir = tempfile::tempdir().unwrap();
        let mut index = registry_of(
            dir.path(),
            false,
            [("2.0.0", NEW), ("1.5.0", OLD), ("1.0.0", OLD)],
        );
        // This build loads it, but it was made for the Minecraft before.
        index.projects[0].versions[1].game = "26.4".into();
        let p = &index.projects[0];
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        on_build(dir.path(), OLD, || {
            let old = &p.versions[2];
            install_version(&index, &Files::LOCAL, p, old, &home, &|_, _| {}).unwrap();
            let entry = installed::Installed::load(&home).unwrap().entries.remove(0);
            let offered = update_from(&index, &Files::LOCAL, &home, &entry).unwrap();
            assert_eq!(offered.unwrap().id, "1.5.0");
            let ctx = Context { in_pack: false };
            let report = run_with(&index, &Files::LOCAL, &home, &ctx, &|_, _| {});
            assert_eq!(report, Report::default());
        });
        // Nor does a file that can't be kept pass for a version that doesn't load.
        index.projects[0].versions[1].game = crate::browser::horizon::GAME.into();
        fs::create_dir_all(home.join("mod-browser")).unwrap();
        fs::write(home.join("mod-browser/replaced"), "in the way").unwrap();
        on_build(dir.path(), OLD, || {
            let ctx = Context { in_pack: false };
            let report = run_with(&index, &Files::LOCAL, &home, &ctx, &|_, _| {});
            assert_eq!(report.failed.len(), 1, "{report:?}");
        });
    }

    #[test]
    fn a_refused_version_never_falls_back_to_one_the_game_cannot_be_compared_with() {
        let dir = tempfile::tempdir().unwrap();
        let mut index = registry(dir.path());
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        const THIRD: &str = "3333333333333333333333333333333333333333";
        let on = |index: &index::Index| {
            let item = project_of(index, &index.projects[0]).unwrap();
            crate::game_shader_api::tests::with_game(&[], || {
                let mut selected = game(dir.path(), OLD);
                // A third build with the old transport. The older version's own SDK published
                // no description.
                selected.build = THIRD.into();
                let pin = selected.pins.remove(OLD).unwrap();
                selected.pins.insert(THIRD.into(), pin);
                let target = crate::game_shader_api::wasm_target().unwrap();
                assert!(target.game.set(Some(selected)).is_ok());
                install_from(index, &Files::LOCAL, &item, &home, &|_, _| {})
                    .map(|done| done[0].version.clone())
            })
        };
        let error = on(&index).unwrap_err();
        assert!(error.contains("incompatible"), "{error}");
        assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
        // The same answer when the index already says the newer version doesn't fit.
        index.projects[0].versions[0].wasm = Some(index::Wasm {
            sdk: Some(NEW.into()),
            ..Default::default()
        });
        assert!(on(&index).is_err());
        // A build with nothing newer to stand in for is still the game's to judge.
        index.projects[0].versions.remove(0);
        assert_eq!(on(&index).unwrap(), "1.0.0");
    }

    #[test]
    fn listed_sdk_uses_the_instances_game_and_only_verified_cached_calls() {
        let dir = tempfile::tempdir().unwrap();
        let mut index = registry(dir.path());
        for (v, id) in index.projects[0].versions.iter_mut().zip([NEW, OLD]) {
            v.wasm = Some(index::Wasm {
                sdk: Some(id.into()),
                ..Default::default()
            });
        }
        let pick = || {
            installable(&index, &index.projects[0])
                .unwrap()
                .version
                .clone()
        };
        on_build(dir.path(), OLD, || {
            assert_eq!(pick(), "1.0.0");
            on_build(dir.path(), NEW, || assert_eq!(pick(), "2.0.0"));
            assert_eq!(pick(), "1.0.0");
        });
        let g = game(dir.path(), OLD);
        let pin = &g.pins[NEW];
        fs::write(dir.path().join(&pin.sha256), vec![0; pin.size as usize]).unwrap();
        assert!(g.calls(NEW, false).unwrap().is_none());
        assert!(g.calls(NEW, true).is_err());
    }

    /// The browser asks again only after a fetch that worked, or it would ask forever.
    #[test]
    fn a_game_counts_as_described_only_once_its_file_is_there() {
        use std::io::{BufRead, BufReader, Write};
        let dir = tempfile::tempdir().unwrap();
        let cached = dir.path().join(&game(dir.path(), NEW).pins[NEW].sha256);
        let body = fs::read(&cached).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/{{tag}}/{{file}}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let lines = BufReader::new(stream.try_clone().unwrap()).lines();
                lines
                    .take_while(|line| line.as_ref().is_ok_and(|line| !line.is_empty()))
                    .count();
                let head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length:";
                write!(stream, "{head} {}\r\n\r\n", body.len()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        let _ = fs::remove_file(&cached);
        let described = |bases: Vec<String>, cache: &Path| {
            describe_with(|| {
                // `game` writes what a fetch would leave: only what was there before counts.
                let before = fs::read(&cached).ok();
                let mut game = game(dir.path(), NEW);
                match before {
                    Some(bytes) => fs::write(&cached, bytes).unwrap(),
                    None => fs::remove_file(&cached).unwrap(),
                }
                game.bases = bases.clone();
                game.cache = cache.to_owned();
                let target = Target::default();
                assert!(target.game.set(Some(game)).is_ok());
                target
            })
        };
        assert!(!described(vec![], dir.path()), "offline");
        let file = dir.path().join("a file, no folder");
        fs::write(&file, b"").unwrap();
        assert!(!described(vec![base.clone()], &file), "nowhere to keep it");
        assert!(described(vec![base], dir.path()));
        assert!(cached.exists());
    }

    /// Every mod of an older SDK imports the clipboard calls; only a game that loads mods by what
    /// they use takes one whose source never makes them.
    #[test]
    fn an_unused_denied_import_is_offered_only_to_a_game_that_loads_by_use() {
        let dir = tempfile::tempdir().unwrap();
        let module = wasm_importing("ClientHost::clipboard_text#00000000000000ff");
        let mut version = sample().project("coords_hud").unwrap().versions[0].clone();
        for (build, fits) in [(OLD, false), (NEW, true)] {
            let manifest = format!(
                r#"
id = "coords_hud"
name = "HUD"
version = "1.0.0"
api = "0.2"
capabilities = ["registries"]
[wasm]
sha512 = "{}"
toolchain = "1.99.1"
built_with = "test"
"#,
                manifest::sha512_of(&module)
            );
            let uses = serde_json::json!({"schema":1,"made_for":build,"entries":[]}).to_string();
            let bytes = Package::write_files(
                &manifest,
                &[("mod.wasm", &module), ("uses.json", uses.as_bytes())],
            )
            .unwrap();
            let path = dir.path().join("coords_hud.hmod");
            fs::write(&path, bytes).unwrap();
            let package = Package::read(&path).unwrap();
            version.wasm = index::Wasm::inspect(&package, &path).unwrap();
            on_build(dir.path(), build, || {
                assert_eq!(
                    inspect(&package, &path, false).unwrap().is_none(),
                    fits,
                    "{build}"
                );
                assert_eq!(listed(&version).is_none(), fits, "{build}");
            });
            // Neither offers it before the game's rule is known.
            assert!(listed(&version).is_some(), "{build}");
            assert!(
                inspect(&package, &path, false).unwrap().is_some(),
                "{build}"
            );
        }
        // The game's description is published but not on this machine yet.
        let uncached = game(dir.path(), NEW);
        fs::remove_file(dir.path().join(&uncached.pins[NEW].sha256)).unwrap();
        crate::game_shader_api::tests::with_game(&[], || {
            let target = crate::game_shader_api::wasm_target().unwrap();
            assert!(target.game.set(Some(uncached)).is_ok());
            assert!(listed(&version).is_some());
        });
    }

    #[test]
    fn invalid_download_does_not_fall_back_even_when_an_older_version_fits() {
        let dir = tempfile::tempdir().unwrap();
        let index = registry(dir.path());
        let p = &index.projects[0];
        let item = project_of(&index, p).unwrap();
        fs::write(dir.path().join(&p.versions[0].file.name), b"corrupt").unwrap();
        on_build(dir.path(), OLD, || {
            assert!(install_from(&index, &Files::LOCAL, &item, dir.path(), &|_, _| {}).is_err());
            assert!(!dir.path().join("horizon-mods/coords_hud.hmod").exists());
        });
    }
    #[test]
    fn dependency_fallback_respects_the_range_and_revocations() {
        use super::super::{Downloads, InstallPlanner};
        let dir = tempfile::tempdir().unwrap();
        let mut index = registry(dir.path());
        let installed = installed::Installed::default();
        let choose = |index: &index::Index, requirement: &str| {
            let folder = tempfile::tempdir().unwrap();
            let mut planner = InstallPlanner::new(index, dir.path(), &installed);
            planner.downloads = Some(Downloads {
                files: &Files::LOCAL,
                folder: folder.path(),
                progress: &|_, _| {},
                paths: HashMap::new(),
                unanswered: Default::default(),
            });
            planner
                .choose(
                    &index.projects[0],
                    Some(&requirement.parse().unwrap()),
                    true,
                )
                .map(|v| v.map(|v| v.version.clone()))
        };
        on_build(dir.path(), OLD, || {
            assert_eq!(choose(&index, ">=1").unwrap().as_deref(), Some("1.0.0"));
            assert!(choose(&index, "^2").is_err());
            let project = &index.projects[0];
            index.revoked.push(index::Revoked {
                id: project.id.clone(),
                sha256: Some(project.versions[1].file.sha256.clone()),
                date: String::new(),
                reason: "withdrawn".into(),
            });
            assert!(choose(&index, ">=1").is_err());
        });
    }
}
