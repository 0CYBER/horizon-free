//! Read-only fit checks for the registry. Resolving the game still uses its signed release
//! metadata. A check reads two or three small files of the build's SDK ([`LocalFit::prepare`]),
//! fetched once per build and kept; never its libraries, a toolchain or any code to run.
use super::*;
use crate::native_mods::{self, api, fit};
use horizon_platform::mod_package::{build_data, index::native, mod_surface::uses};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

pub(crate) struct LocalFit {
    pub(crate) commit: String,
    pub(crate) content_api: Option<String>,
    release_game: Option<String>,
    patches: RefCell<Patches>,
    sdk: RefCell<Option<Rc<Sdk>>>,
    base: Base,
    /// Where [`prepare`](Self::prepare) may still fetch the SDK's small files from.
    pub(super) online: RefCell<Option<Base>>,
    surface: RefCell<Option<Rc<mod_surface::Surface>>>,
    history: History,
    pub(super) game: OnceCell<Option<Rc<BTreeMap<String, String>>>>,
    /// The mods, by id and version, that didn't compile in the native build played.
    pub(crate) not_built: Vec<(String, String)>,
}

impl LocalFit {
    pub(crate) fn for_instance(instance: &crate::instances::Instance) -> Option<Self> {
        Self::for_version(instance.resolve_version(None).ok()?)
    }

    /// The build of installed version `version`.
    pub(crate) fn for_version(version: String) -> Option<Self> {
        Self::resolve(version, reader())
    }

    /// The initial check already read the game's proof. Never wait for a server with the
    /// instance store locked, or accept an answer whose proof is no longer trusted.
    pub(crate) fn cached_instance(instance: &crate::instances::Instance) -> Option<Self> {
        let mut base = reader();
        base.from = Source::Listed(Vec::new());
        let fit = Self::resolve(instance.resolve_version(None).ok()?, base)?;
        fit.online.replace(None);
        Some(fit)
    }

    fn resolve(version: String, mut base: Base) -> Option<Self> {
        let online = base.clone();
        let about = native_mods::about(&version);
        let not_built = about.iter().flat_map(|about| &about.left_out);
        let not_built = not_built
            .filter(|left| matches!(left.why, native_mods::Why::DidNotBuild(_)))
            .map(|left| (left.id.clone(), left.version.clone()))
            .collect();
        let version = about
            .as_ref()
            .map(|a| a.base.clone())
            .or_else(|| crate::build_import::about(&version).map(|a| a.base))
            .unwrap_or(version);
        let developer = crate::developer_install::is_developer(&version);
        let commit = match about {
            Some(about) => about.horizon,
            None if developer => crate::developer_install::revision(&version).ok()?,
            None => build_of(&version, &base).ok()?,
        };
        if !native_mods::is_revision(&commit) {
            return None;
        }
        base.from = Source::Listed(Vec::new());
        // Developer builds use exact pins, just as at build time.
        let sdk = (!developer)
            .then(|| index(&base, &commit).ok())
            .flatten()
            .filter(|s| s.vouched);
        let description = sdk
            .as_ref()
            .map(|s| (s.index.content_api.clone(), s.index.build.game.clone()))
            .or_else(|| {
                // A game release carries sdk.json even before the first native build.
                if developer
                    || !version
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
                {
                    return None;
                }
                let channel = horizon_release_sign::Channel::of(&version)
                    .filter(|c| horizon_release_sign::is_build(*c, &version));
                let proof = root().join("versions").join(format!("{version}.proof"));
                let bytes = kept_proof(&base, &version, channel, &proof, &commit)?;
                let proof = Index::read(&bytes, &commit).ok()?;
                Some((proof.content_api, proof.build.game))
            });
        let (content_api, release_game) = description.unzip();
        let mut fit = Self::new(commit, content_api, sdk, base);
        fit.release_game = release_game;
        fit.not_built = not_built;
        // A developer build has no published SDK to fetch.
        fit.online.replace((!developer).then_some(online));
        Some(fit)
    }

    pub(super) fn new(
        commit: String,
        content_api: Option<String>,
        sdk: Option<Sdk>,
        mut base: Base,
    ) -> Self {
        base.from = Source::Listed(Vec::new());
        let release_game = sdk.as_ref().map(|sdk| sdk.index.build.game.clone());
        Self {
            commit,
            content_api,
            release_game,
            patches: RefCell::default(),
            sdk: RefCell::new(sdk.map(Rc::new)),
            base,
            online: RefCell::default(),
            surface: RefCell::default(),
            history: History::default(),
            game: OnceCell::new(),
            not_built: Vec::new(),
        }
    }

    /// Reuse the earlier comparisons when this target is a second pass of the same operation.
    pub(crate) fn with_history(mut self, history: History) -> Self {
        self.history = history;
        self
    }

    /// Whether the build played was tried with this mod and had to leave it out.
    pub(crate) fn did_not_build(&self, id: &str, version: &str) -> bool {
        self.not_built
            .iter()
            .any(|(left, at)| left == id && at == version)
    }

    /// Whether [`prepare`](Self::prepare) could make a build that isn't comparable yet so.
    pub(crate) fn fetchable(&self) -> bool {
        self.online.borrow().is_some()
    }

    /// Whether mods can be compared with this build, fetching its SDK's index and surface (under
    /// 10 MB, kept for good) when they aren't here yet. Workers only. A failed fetch isn't tried
    /// again by this check.
    pub(crate) fn prepare(&self) -> bool {
        if self.sdk_id().is_some() && self.ready() {
            return true;
        }
        let fetched = self.online.borrow().as_ref().and_then(|online| {
            let sdk = index(online, &self.commit).ok().filter(|s| s.vouched)?;
            let surface = surface(&sdk, online).ok()?;
            Some((sdk, surface))
        });
        let Some((sdk, surface)) = fetched else {
            self.online.replace(None);
            return false;
        };
        self.sdk.replace(Some(Rc::new(sdk)));
        self.surface.replace(Some(Rc::new(surface)));
        self.sdk_id().is_some()
    }

    /// Other builds the player has checked locally. Do not fetch anything to populate a modal.
    pub(crate) fn other_builds(&self) -> BTreeMap<String, (String, String, String)> {
        let mut builds = BTreeMap::new();
        let Ok(entries) = fs::read_dir(root()) else {
            return builds;
        };
        for entry in entries.flatten() {
            let Ok(id) = entry.file_name().into_string() else {
                continue;
            };
            if !native_mods::is_revision(&id) || id == self.commit {
                continue;
            }
            let Ok(sdk) = index(&self.base, &id) else {
                continue;
            };
            if sdk.vouched && compatible_assets(&sdk, &self.base) {
                builds.insert(
                    id,
                    (sdk.sha256, sdk.index.content_api, sdk.index.build.game),
                );
            }
        }
        builds
    }

    /// A signed SDK replacement on the same commit invalidates previous answers too.
    pub(crate) fn sdk_id(&self) -> Option<String> {
        let sdk = self.sdk.borrow();
        let sdk = sdk.as_ref()?;
        compatible_assets(sdk, &self.base).then(|| sdk.sha256.clone())
    }

    /// The Minecraft release named by the prepared target SDK.
    pub(crate) fn sdk_game(&self) -> Option<String> {
        let sdk = self.sdk.borrow();
        let sdk = sdk.as_ref()?;
        compatible_assets(sdk, &self.base).then(|| sdk.index.build.game.clone())
    }

    /// The signed Minecraft release of the target, available from its release proof even
    /// before the native SDK is prepared.
    pub(crate) fn game_release(&self) -> Option<String> {
        self.sdk_game().or_else(|| self.release_game.clone())
    }

    fn ready(&self) -> bool {
        if self.surface.borrow().is_none() {
            let sdk = self.sdk.borrow().clone();
            let read = sdk.and_then(|sdk| surface(&sdk, &self.base).ok());
            self.surface.replace(read.map(Rc::new));
        }
        self.surface.borrow().is_some()
    }

    /// The build as people read it.
    pub(crate) fn shown(&self) -> String {
        shown(&self.commit, None)
    }

    /// No source files, build scripts or executables are staged. Only the two inputs the
    /// normal project reader and uses-table judge need go into a private, disposable folder.
    /// None when it can't be checked now, which says nothing about the mod.
    pub(crate) fn judge(&self, package: native::Bundle) -> Option<fit::Verdict> {
        self.compare(package, &|| Ok(())).ok().flatten()
    }

    /// [`judge`](Self::judge), telling a mod that can never be compared with this build (`None`)
    /// from one that can't be now, because a file of the build isn't here (`Err`).
    pub(crate) fn compare(
        &self,
        package: native::Bundle,
        stop: &dyn Fn() -> Result<(), String>,
    ) -> Result<Option<fit::Verdict>, String> {
        let unread = |e: std::io::Error| e.to_string();
        let sdk = self.sdk.borrow().clone().filter(|_| self.ready());
        let sdk = sdk.ok_or_else(|| {
            tr("The build's mod tools couldn't be read. Check your internet connection.").to_owned()
        })?;
        let dir = tempfile::tempdir().map_err(unread)?;
        for name in ["Cargo.toml", uses::USES_FILE] {
            if let Some(bytes) = package.files.get(name) {
                fs::write(dir.path().join(name), bytes).map_err(unread)?;
            }
        }
        let bundle = native_mods::Bundle {
            manifest: package.manifest,
            dir: dir.path().to_owned(),
        };
        let Ok(project) = api::Project::read(&bundle) else {
            return Ok(None);
        };
        let missing = || Refusal::NoSdk { build: sdk.shown() };
        let verdict = fit::judge_with_game_loader(
            &project,
            &self.commit,
            &sdk.index.build.game,
            &sdk.index.content_api,
            &mut || self.surface.borrow().clone().ok_or_else(missing),
            &mut |pin| {
                let online = self.online.borrow();
                self.history
                    .read(online.as_ref().unwrap_or(&self.base), pin, stop)
            },
            &mut || {
                self.game
                    .get_or_init(|| {
                        // A slice stamp only proves names and lengths. Check the original
                        // archive against the signed SDK and read our own private extraction.
                        let name = build_data::ARCHIVE;
                        if let Some(online) = self.online.borrow().as_ref() {
                            // Kept beside the index, for mods that change the game's own code.
                            if !sdk.dir.join(name).is_file() {
                                fetch_into(
                                    &sdk,
                                    online,
                                    name,
                                    &sdk.dir.join("build-data"),
                                    true,
                                    &mut Fetched::default(),
                                    &|_| {},
                                    stop,
                                )
                                .ok()?;
                            }
                        }
                        stop().ok()?;
                        trusted(&sdk, &self.base, name).ok()?;
                        let into = dir.path().join("build-data");
                        sdk::unpack(&sdk.index, name, &sdk.dir.join(name), &into, UNPACKED_LIMIT)
                            .ok()?;
                        build_data::game_fingerprints(&into).ok().map(Rc::new)
                    })
                    .clone()
                    .ok_or_else(missing)
            },
        );
        let result = match verdict {
            Ok(verdict) => Ok(Some(fit::trial(
                &project,
                &self.commit,
                &sdk.index.build.game,
                verdict,
                |n| {
                    let online = self.online.borrow();
                    self.patches.borrow_mut().check(
                        n,
                        &sdk,
                        online.as_ref().unwrap_or(&self.base),
                        online.is_some(),
                        stop,
                    )
                },
            ))),
            // The build was published without what the mod has to be compared with.
            Err(_) if sdk.index.asset(build_data::ARCHIVE).is_err() => Ok(None),
            Err(why) => Err(why.to_string()),
        };
        stop()?;
        result
    }
}

fn compatible_assets(sdk: &Sdk, base: &Base) -> bool {
    agrees(sdk, base, "surface.json").is_ok()
        && (matches!(
            sdk.index.asset(build_data::ARCHIVE),
            Err(sdk::Refusal::Unlisted(_))
        ) || agrees(sdk, base, build_data::ARCHIVE).is_ok())
}
