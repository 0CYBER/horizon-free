//! Read-only fit checks for the registry. Resolving the game still uses its signed release
//! metadata. Browsing never fetches an SDK, a toolchain or an archive of game build data.
use super::*;
use crate::native_mods::{self, api, fit};
use horizon_platform::mod_package::{build_data, index::native, mod_surface::uses};
use std::{cell::OnceCell, rc::Rc};

pub(crate) struct LocalFit {
    pub(crate) commit: String,
    pub(crate) content_api: Option<String>,
    sdk: Option<Sdk>,
    base: Base,
    surface: OnceCell<Option<Rc<mod_surface::Surface>>>,
    game: OnceCell<Option<Rc<BTreeMap<String, String>>>>,
}

impl LocalFit {
    pub(crate) fn for_instance(instance: &crate::instances::Instance) -> Option<Self> {
        Self::resolve(instance, reader())
    }

    /// The initial check already read the game's proof. Never wait for a server with the
    /// instance store locked, or accept an answer whose proof is no longer trusted.
    pub(crate) fn cached_instance(instance: &crate::instances::Instance) -> Option<Self> {
        let mut base = reader();
        base.from = Source::Listed(Vec::new());
        Self::resolve(instance, base)
    }

    fn resolve(instance: &crate::instances::Instance, mut base: Base) -> Option<Self> {
        let version = instance.resolve_version(None).ok()?;
        let about = native_mods::about(&version);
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
        let content_api = sdk
            .as_ref()
            .map(|s| s.index.content_api.clone())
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
                Some(Index::read(&bytes, &commit).ok()?.content_api)
            });
        Some(Self::new(commit, content_api, sdk, base))
    }

    pub(super) fn new(
        commit: String,
        content_api: Option<String>,
        sdk: Option<Sdk>,
        mut base: Base,
    ) -> Self {
        base.from = Source::Listed(Vec::new());
        Self {
            commit,
            content_api,
            sdk,
            base,
            surface: OnceCell::new(),
            game: OnceCell::new(),
        }
    }

    /// Other builds the player has checked locally. Do not fetch anything to populate a modal.
    pub(crate) fn other_builds(&self) -> BTreeMap<String, (String, String)> {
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
                builds.insert(id, (sdk.sha256, sdk.index.content_api));
            }
        }
        builds
    }

    /// A signed SDK replacement on the same commit invalidates previous answers too.
    pub(crate) fn sdk_id(&self) -> Option<&str> {
        let sdk = self.sdk.as_ref()?;
        compatible_assets(sdk, &self.base).then_some(&sdk.sha256)
    }

    pub(crate) fn ready(&self) -> bool {
        self.surface
            .get_or_init(|| surface(self.sdk.as_ref()?, &self.base).ok().map(Rc::new))
            .is_some()
    }

    /// No source files, build scripts or executables are staged. Only the two inputs the
    /// normal project reader and uses-table judge need go into a private, disposable folder.
    pub(crate) fn judge(&self, package: native::Bundle) -> Option<bool> {
        let sdk = self.sdk.as_ref()?;
        let dir = tempfile::tempdir().ok()?;
        for name in ["Cargo.toml", uses::USES_FILE] {
            if let Some(bytes) = package.files.get(name) {
                fs::write(dir.path().join(name), bytes).ok()?;
            }
        }
        let bundle = native_mods::Bundle {
            manifest: package.manifest,
            dir: dir.path().to_owned(),
        };
        let project = api::Project::read(&bundle).ok()?;
        let missing = || Refusal::NoSdk { build: sdk.shown() };
        fit::judge_with_game_loader(
            &project,
            &self.commit,
            &sdk.index.build.game,
            &mut || {
                self.surface
                    .get()
                    .and_then(Clone::clone)
                    .ok_or_else(missing)
            },
            &mut || {
                self.game
                    .get_or_init(|| {
                        // A slice stamp only proves names and lengths. Check the original
                        // archive against the signed SDK and read our own private extraction.
                        let name = build_data::ARCHIVE;
                        trusted(sdk, &self.base, name).ok()?;
                        let into = dir.path().join("build-data");
                        sdk::unpack(&sdk.index, name, &sdk.dir.join(name), &into, UNPACKED_LIMIT)
                            .ok()?;
                        build_data::game_fingerprints(&into).ok().map(Rc::new)
                    })
                    .clone()
                    .ok_or_else(missing)
            },
        )
        .ok()
        .filter(|v| !matches!(v, fit::Verdict::NoList { .. }))
        .map(|v| v.usable())
    }
}

fn compatible_assets(sdk: &Sdk, base: &Base) -> bool {
    agrees(sdk, base, "surface.json").is_ok()
        && (sdk.index.asset(build_data::ARCHIVE).is_err()
            || agrees(sdk, base, build_data::ARCHIVE).is_ok())
}
