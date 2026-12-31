//! A version choice never grants permission to replace, remove or disable a mod.
//! Unlike an update plan this checks one immutable set of actual files. An error
//! is *unknown*, distinct from a known mismatch, including for the current build.
use super::{index, installed, next_build, wasm, Kind, SourceId};
use crate::i18n::{tr, trf};
use crate::native_mods::sdk_cache::History;
use crate::{backend, browser, native_mods, native_status};
use horizon_platform::mod_package::{dependencies, manifest, mod_list, Content, Package};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn unknown() -> String {
    tr("Couldn't verify all enabled mods and their dependencies. Check Mods and try again.").into()
}

fn missing(id: &str) -> String {
    trf(
        "Check {mod} in Mods. Its enabled files or dependencies couldn't be verified.",
        &[("mod", id)],
    )
}

fn comparison_target(tag: &str, history: &History) -> wasm::Target {
    wasm::Target::new(Some(tag.to_owned())).with_native_history(history.clone())
}

#[derive(Debug, PartialEq)]
struct File {
    path: PathBuf,
    version: String,
    sha: String,
    compiled: Option<String>,
    entry: Option<installed::Entry>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Stamp(BTreeMap<String, File>);

pub(crate) struct Wanted {
    pub(crate) files: Stamp,
    packages: BTreeMap<String, Package>,
    registry: Option<Arc<index::Index>>,
}

impl Stamp {
    fn dependency(&self, id: &str) -> Result<&File, String> {
        let mut matches = self.0.iter().filter(|(key, file)| {
            key.as_str() == id || file.entry.as_ref().is_some_and(|e| e.project == id)
        });
        let (_, found) = matches.next().ok_or_else(|| missing(id))?;
        if matches.next().is_some() {
            return Err(missing(id));
        }
        Ok(found)
    }

    fn require(&self, dep: &index::Requirement) -> Result<(), String> {
        let file = self.dependency(&dep.id)?;
        let matches = if !dep.sha256.is_empty() {
            file.sha == dep.sha256 && file.version == dep.version
        } else if dep.version.is_empty() || dep.version == "*" {
            true
        } else {
            semver::VersionReq::parse(&dep.version).is_ok_and(|req| {
                dependencies::parse_version(&file.version)
                    .is_ok_and(|version| req.matches(&version))
            })
        };
        matches.then_some(()).ok_or_else(|| missing(&dep.id))
    }

    fn matches_record(&self, mods: &[(String, String, Option<String>)]) -> bool {
        let mut built = mods.iter().collect::<Vec<_>>();
        built.sort_unstable();
        let wanted = self.0.iter().filter(|(_, file)| file.compiled.is_some());
        wanted.map(|(id, f)| (id, &f.version, &f.compiled)).eq(built
            .into_iter()
            .map(|(id, version, digest)| (id, version, digest)))
    }
}

/// Check the library files and hashes required at startup without loading
/// native code in the launcher. The game also refuses symbolic links.
fn library_matches(dir: &Path, library: &serde_json::Value) -> bool {
    let Some(file) = library["file"].as_str().and_then(browser::safe_name) else {
        return false;
    };
    let path = dir.join(file);
    library["mod"].is_string()
        && library["identity"].is_string()
        && path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        && index::sha256_file(&path).is_ok_and(|sha| library["sha256"] == sha)
}

impl Wanted {
    /// A short, locked snapshot. Never fetch the registry or an SDK holding this lock.
    fn read(home: &Path) -> Result<Self, String> {
        let _lock = browser::lock_home(home).map_err(|e| e.to_string())?;
        let (switches, paths) = next_build::inventory_in(home, true)?;
        let on = mod_list::ModList::parse(&switches);
        if !on.enabled.is_disjoint(&on.disabled) {
            return Err(unknown());
        }
        let mut wanted = Self {
            files: Stamp::default(),
            packages: BTreeMap::new(),
            registry: None,
        };
        if on.enabled.is_empty() {
            return Ok(wanted);
        }
        let installed = installed::Installed::load(home)?;
        for path in paths {
            if native_status::declared_id(&path).is_some_and(|id| !on.enabled.contains(&id)) {
                continue;
            }
            let package = Package::read(&path)?;
            let m = &package.manifest;
            if !on.enabled.contains(&m.id) {
                continue;
            }
            if wanted.packages.contains_key(&m.id)
                || (package.is_native() && !path.starts_with(home.join(native_mods::INSTALLED)))
            {
                return Err(missing(&m.id));
            }
            let sha = if path.is_dir() {
                use horizon_platform::mod_package::mod_surface::uses::USES_FILE;
                use std::io::Read;

                let mut files = package.directory_files(&path)?;
                // The packer selects project files, not its generated uses
                // table. Fit reads that table even from an unpacked mod.
                let uses = path.join(USES_FILE);
                match uses.symlink_metadata() {
                    Ok(meta) if meta.is_file() => {
                        let mut bytes = Vec::new();
                        std::fs::File::open(&uses)
                            .and_then(|f| f.take(manifest::MAX_USES + 1).read_to_end(&mut bytes))
                            .map_err(|e| format!("{}: {e}", uses.display()))?;
                        if bytes.len() as u64 > manifest::MAX_USES {
                            return Err(missing(&m.id));
                        }
                        files.insert(USES_FILE.into(), bytes);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    _ => return Err(missing(&m.id)),
                }
                native_mods::digest(
                    files
                        .iter()
                        .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
                )
            } else {
                Content::read(&path, m)?;
                index::sha256_file(&path)?
            };
            let compiled = if package.is_native() {
                let bundle = index::native::Bundle::read(&path)?;
                Some(native_status::archive_digest(
                    bundle
                        .files
                        .iter()
                        .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
                ))
            } else {
                None
            };
            let mut entries = installed
                .entries
                .iter()
                .filter(|e| home.join(&e.file) == path);
            let entry = entries.next().cloned();
            // Browser-managed files are the exact registered version, not a
            // different release of the same project that happens to be usable.
            if entries.next().is_some()
                || entry.as_ref().is_some_and(|e| {
                    e.source != SourceId::Horizon
                        || e.kind != Kind::Mod
                        || e.version != m.version
                        || e.checksum.strip_prefix("SHA-256:") != Some(sha.as_str())
                })
            {
                return Err(missing(&m.id));
            }
            wanted.files.0.insert(
                m.id.clone(),
                File {
                    path,
                    version: m.version.clone(),
                    sha,
                    compiled,
                    entry,
                },
            );
            wanted.packages.insert(m.id.clone(), package);
        }
        for id in &on.enabled {
            if !wanted.packages.contains_key(id) {
                return Err(missing(id));
            }
        }
        let manifests = wanted
            .packages
            .values()
            .map(|p| &p.manifest)
            .collect::<Vec<_>>();
        // An override can suppress a diagnostic, not make missing code available.
        // Require the real graph as well as a readable instance policy.
        dependencies::Overrides::read(&home.join(mod_list::DIR))?;
        dependencies::resolve_manifests(&manifests, manifest::Side::Client, &Default::default())
            .map_err(|e| e.to_string())?;
        let jars = manifest::jar_requirements_for(
            manifest::Side::Client,
            manifests.iter().map(|m| (m.id.as_str(), m.jar.as_slice())),
        )
        .map_err(|e| e.to_string())?;
        if !jars.is_empty() {
            crate::jars::prepare(home, &jars, crate::jars::Permission::Refuse)
                .map_err(|e| e.to_string())?;
        }
        Ok(wanted)
    }

    pub(crate) fn load(home: &Path) -> Result<Self, String> {
        let mut wanted = Self::read(home)?;
        for file in wanted.files.0.values() {
            let Some(entry) = &file.entry else { continue };
            for id in &entry.required_deps {
                wanted.files.dependency(id)?;
            }
            for (id, pin) in &entry.pinned_deps {
                if &wanted.files.dependency(id)?.version != pin {
                    return Err(missing(id));
                }
            }
            if wanted.registry.is_none() {
                wanted.registry = Some(super::index()?);
            }
            let index = wanted.registry.as_ref().unwrap();
            let (project, version) =
                super::pinned_version(index, &entry.project, &entry.version, &file.sha)?;
            if index.revoked(&entry.project, &file.sha).is_some()
                || (project.kind == index::Kind::NativeMod) != file.compiled.is_some()
                || super::unsupported_capabilities(&version.capabilities).is_some()
            {
                return Err(missing(&entry.project));
            }
            for dep in version.requirements() {
                wanted.files.require(dep)?;
            }
        }
        Ok(wanted)
    }

    pub(crate) fn unchanged(&self, home: &Path) -> Result<bool, String> {
        Ok(Self::read(home)?.files == self.files)
    }

    pub(crate) fn empty(&self) -> bool {
        self.files.0.is_empty()
    }

    pub(crate) fn native(&self) -> bool {
        self.files.0.values().any(|file| file.compiled.is_some())
    }

    /// A successful compile can still leave mods out. Require a client made
    /// from this base and exactly the requested inputs, including their bytes.
    pub(crate) fn built(&self, version: &str, base: &str) -> Result<bool, String> {
        let about = native_mods::checked_about(version)?.ok_or_else(unknown)?;
        let record = native_status::record(version).ok_or_else(unknown)?;
        let libraries = record["libraries"].as_array().ok_or_else(unknown)?;
        let dir = backend::version_dir(version);
        Ok(about.base == base
            && about.target == native_mods::Target::Client
            && about.left_out.is_empty()
            && self.native()
            && self
                .files
                .matches_record(&native_status::parse_built(&record))
            && libraries
                .iter()
                .all(|library| library_matches(&dir, library)))
    }

    pub(crate) fn fits(
        &self,
        tag: &str,
        minecraft: Option<&str>,
        history: &History,
        stop: &dyn Fn() -> Result<(), String>,
    ) -> Result<bool, String> {
        let native_build = native_mods::checked_about(tag)?;
        if let Some(about) = &native_build {
            if !backend::is_installed(&about.base) || !self.built(tag, &about.base)? {
                return Ok(false);
            }
        }
        let target = comparison_target(tag, history);
        self.fits_target(&target, minecraft, native_build.is_some(), stop)
    }

    fn fits_target(
        &self,
        target: &wasm::Target,
        minecraft: Option<&str>,
        native_build: bool,
        stop: &dyn Fn() -> Result<(), String>,
    ) -> Result<bool, String> {
        for (id, file) in &self.files.0 {
            stop()?;
            if let Some(entry) = &file.entry {
                let registry = self.registry.as_ref().ok_or_else(unknown)?;
                let (p, v) =
                    super::pinned_version(registry, &entry.project, &file.version, &file.sha)?;
                let game = minecraft.ok_or_else(unknown)?;
                if !v.targets(&p.kind, game)
                    || (v.game != game && !self.packages[id].manifest.internals.is_empty())
                {
                    return Ok(false);
                }
            }
            let package = &self.packages[id];
            if file.compiled.is_some() && native_build {
                continue;
            }
            let build = target.native().ok_or_else(unknown)?;
            if let Some(native) = &package.manifest.native {
                if build.did_not_build(id, &file.version) {
                    return Ok(false);
                }
                if native.horizon == build.commit && Some(native.game.as_str()) == minecraft {
                    continue;
                }
                if !build.prepare() {
                    return Err(unknown());
                }
                let bundle = index::native::Bundle::read(&file.path)?;
                use native_mods::fit::Verdict;
                match build.compare(bundle, stop)? {
                    Some(Verdict::MadeFor | Verdict::Fits { .. }) => (),
                    Some(Verdict::Untested { .. }) | None => return Err(unknown()),
                    Some(_) => return Ok(false),
                }
            } else if build.content_api.as_deref().ok_or_else(unknown)? != package.manifest.api
                || (package.manifest.wasm.is_some() && !target.fits(package, &file.path)?)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_mods::sdk_cache::LocalFit;

    #[test]
    fn candidate_builds_share_one_missing_historical_sdk_lookup() {
        use super::super::fit::tests::{package_for_game, uses};
        use std::fs;

        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let home = root.join("profile");
        let native = home.join(native_mods::INSTALLED);
        fs::create_dir_all(&native).unwrap();
        let _index = package_for_game(
            "hook_mod",
            root,
            "1.0.0",
            uses("hook:player_logged_in", "test-hook"),
            "",
            "26.1",
        );
        fs::rename(root.join("1.0.0.hmod"), native.join("hook_mod.hmod")).unwrap();
        fs::write(home.join(mod_list::FILE), "mod.hook_mod:true\n").unwrap();

        let wanted = Wanted::load(&home).unwrap();
        let history = History::test_at(root.join("history"));
        for n in 1..=3 {
            let tag = format!("candidate-{n}");
            let commit = format!("{n:040x}");
            let target = comparison_target(&tag, &history);
            target.plays_native(LocalFit::for_registry_test(
                &root.join(&tag),
                &commit,
                "calls",
            ));
            assert_eq!(
                wanted.fits_target(&target, Some(browser::GAME), false, &|| Ok(())),
                Ok(false)
            );
            assert_eq!(history.test_source_requests(), 1);
        }
    }

    #[test]
    fn registry_dependency_requires_the_enabled_version_and_exact_pinned_file() {
        let mut files = Stamp(BTreeMap::new());
        let mut dep = index::Requirement {
            id: "shared".into(),
            version: "1.0.0".into(),
            sha256: "a".repeat(64),
        };
        assert!(files.require(&dep).is_err());
        files.0.insert(
            "shared".into(),
            File {
                path: "shared.hmod".into(),
                version: "1.0.0".into(),
                sha: "b".repeat(64),
                compiled: None,
                entry: None,
            },
        );
        assert!(files.require(&dep).is_err());
        dep.sha256 = "b".repeat(64);
        files.require(&dep).unwrap();
        dep.sha256.clear();
        dep.version = "^2".into();
        assert!(files.require(&dep).is_err());
        dep.version = ">=1, <2".into();
        files.require(&dep).unwrap();
    }
}
