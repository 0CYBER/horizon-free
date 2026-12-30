//! Installed mod staging, bundle discovery, revision agreement, and build records.
use super::*;

pub(super) const MANIFEST: &str = "horizon-mixin.toml";
/// A registry download's `horizon-mod.toml` at the `.hmod` package root.
pub(super) const NATIVE_MANIFEST: &str = horizon_platform::mod_package::manifest::MANIFEST;
/// Where an instance keeps the native mods installed from the registry, `<id>.hmod`, each on or
/// off in `horizon-mods.txt` like any mod.
pub const INSTALLED: &str = horizon_platform::mod_package::mod_list::NATIVE_DIR;

/// The native mods turned on in the game folder `home`, unpacked into a folder [`build`] takes.
/// Each flat `.hmod` passes the registry's shared package boundary; no code is run. Each one in
/// the format from before the SDK is left out ([`warn_legacy`] says so in the build's log).
pub fn installed_mods(home: &Path) -> Result<PathBuf, String> {
    installed_into(home, installed_incoming())
}

/// Only for the staging callback of `build_then`, while it has the build lease. Unpack
/// straight into the pipeline's snapshot, never the folder the window uses for preflight.
pub fn stage_for_build(home: &Path) -> Result<PathBuf, String> {
    installed_into(home, root().join("mods.incoming"))
}

pub(super) fn installed_into(home: &Path, out: PathBuf) -> Result<PathBuf, String> {
    stage_installed(home, out)?.ok_or_else(|| {
        format!(
            "No native mod is turned on in {}: install one from the Mods page first.",
            home.join(INSTALLED).display()
        )
    })
}

pub(super) fn installed_incoming() -> PathBuf {
    root().join("installed.incoming")
}

/// Warns in the build log of each native mod in `home` in the format from before the SDK, which
/// [`stage_installed`] left out of the build.
pub(super) fn warn_legacy(home: &Path) -> Result<(), String> {
    for path in installed_files(home)? {
        if crate::native_status::legacy_format(&path) {
            log_warning(&crate::i18n::trf(
                "{file} is a native mod in the old format and is left out of this build: it needs a version made for the new SDK.",
                &[("file", &path.display().to_string())],
            ));
        }
    }
    Ok(())
}

/// The `.hmod` files installed in `home`. A missing installed-mods folder is the normal
/// no-mods case and reads as an empty list; any other failure to read it or an entry in it
/// is an error naming the folder, so a build never stages zero mods for a damaged folder.
pub(super) fn installed_files(home: &Path) -> Result<Vec<PathBuf>, String> {
    let folder = home.join(INSTALLED);
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", folder.display())),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", folder.display()))?;
        paths.push(entry.path());
    }
    paths.retain(|p| p.extension().is_some_and(|e| e == "hmod"));
    paths.sort();
    Ok(paths)
}

/// [`installed_mods`] into `out`, which it empties first. A `.hmod` in the format from before the
/// SDK is left out, untouched: no build can take it, and it must not stop the others. So is one
/// that can't be read and is turned off; one turned on, or with no id to tell, stops the build, by name.
pub(crate) fn stage_installed(home: &Path, out: PathBuf) -> Result<Option<PathBuf>, String> {
    clear_incoming(&out)?;
    let mut count = 0;
    for path in installed_files(home)? {
        let bundle = match horizon_platform::mod_package::index::native::Bundle::read(&path) {
            Ok(bundle) => bundle,
            Err(_) if crate::native_status::legacy_format(&path) => continue,
            Err(_)
                if crate::native_status::declared_id(&path)
                    .is_some_and(|id| !crate::browser::java::is_enabled(home, &id)) =>
            {
                continue
            }
            Err(e) => match crate::native_status::retired_inject(&path) {
                Some(id) => {
                    return Err(crate::i18n::trf(
                        "{id} ({file}) uses [[inject]], which was removed: turn it off, or install a version that listens through a typed hook.",
                        &[("id", &id), ("file", &path.display().to_string())],
                    ));
                }
                // Not left out: the build's left-out record and its world guard (`guard_worlds`)
                // are keyed by the manifest id, which this file can't give. The Mods page lists
                // the file, with this error, so it can be removed.
                None => {
                    return Err(crate::i18n::trf(
                        "{file}: {error}\nRemove it on the Mods page, or install a version of it that fixes this, then build again.",
                        &[("file", &path.display().to_string()), ("error", &e)],
                    ));
                }
            },
        };
        if !crate::browser::java::is_enabled(home, &bundle.manifest.id) {
            continue;
        }
        let dir = out.join(&bundle.manifest.id);
        for (name, bytes) in &bundle.files {
            let to = dir.join(name);
            fs::create_dir_all(to.parent().unwrap_or(&dir)).map_err(|e| e.to_string())?;
            fs::write(&to, bytes).map_err(|e| format!("{}: {e}", to.display()))?;
        }
        count += 1;
    }
    if count == 0 {
        return Err(format!(
            "No native mod is turned on in {}: install one from the Mods page first.",
            home.join(INSTALLED).display()
        ));
    }
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    Ok(Some(out))
}

/// Don't build with files from an earlier attempt if its snapshot couldn't be removed.
pub(super) fn clear_incoming(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", dir.display())),
    }
}

/// A validated flat mod project. The package manifest owns identity and build pins.
#[derive(Clone, Debug, PartialEq)]
pub struct Bundle {
    pub manifest: horizon_platform::mod_package::manifest::Manifest,
    pub dir: PathBuf,
}

impl Bundle {
    pub(super) fn native(&self) -> &horizon_platform::mod_package::manifest::Native {
        self.manifest
            .native
            .as_ref()
            .expect("validated code package")
    }

    /// Whether horizon-mixins reads source to transform the game.
    pub(super) fn needs_mixins(&self) -> bool {
        !self.native().mixin.is_empty()
            || !self.native().module.is_empty()
            || !self.native().bridge.is_empty()
            || !self.native().state.is_empty()
    }
}

/// The flat native project in `folder`, or the native projects directly inside it.
pub fn bundles(folder: &Path) -> Result<Vec<Bundle>, String> {
    let found = package::checked_bundles(folder)?;
    if found.is_empty() {
        return Err(format!(
            "{} holds no native mod ({NATIVE_MANIFEST} and Cargo.toml).",
            folder.display()
        ));
    }
    Ok(found)
}

/// Generate only registry pins; never compiles source or modifies manifests.
pub fn registry_lock(folder: &Path, update: bool) -> Result<(), String> {
    let bundles = bundles(folder)?;
    if bundles.len() != 1 {
        return Err("native-lock requires one mod folder".into());
    }
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    registry_generate::generate(&bundles[0], update)
}

pub(super) fn scan_bundles(folder: &Path) -> Result<Vec<Bundle>, String> {
    scan_with(folder, bundle_in)
}

pub(super) fn scan_with(
    folder: &Path,
    mut read: impl FnMut(&Path) -> Result<Option<Bundle>, String>,
) -> Result<Vec<Bundle>, String> {
    if !folder.exists() {
        return Ok(Vec::new());
    }
    if let Some(found) = read(folder)? {
        return Ok(vec![found]);
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(folder)
        .map_err(|e| format!("Could not read {}: {e}", folder.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    let mut found = Vec::new();
    for dir in dirs {
        found.extend(read(&dir)?);
    }
    Ok(found)
}

pub(crate) fn bundle_in(dir: &Path) -> Result<Option<Bundle>, String> {
    package::read(dir)
}

/// Whether a native mod's dependency `id` names a wasm mod (requested beside the native mods or
/// enabled in the instance) and no native one. Such a dependency crosses targets: the game reaches
/// it, so the build neither links nor stages its crate. The joint resolution of every applicable
/// manifest still checks that it is installed in a matching version.
pub(super) fn across_targets(
    id: &str,
    requested: &[Bundle],
    enabled: &[horizon_platform::mod_package::selection::SelectedPackage],
) -> bool {
    let native = requested
        .iter()
        .any(|bundle| bundle.manifest.id == id && bundle.manifest.native.is_some());
    let wasm = requested
        .iter()
        .map(|bundle| &bundle.manifest)
        .chain(enabled.iter().map(|source| &source.package.manifest))
        .any(|manifest| manifest.id == id && manifest.wasm.is_some());
    wasm && !native
}

pub(super) fn is_revision(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The one value the bundles pin for `which` (each mod's `get`), else `fallback`; mods that pin
/// different ones can't be built together, and the error says which.
pub(super) fn agreed(
    bundles: &[Bundle],
    which: &str,
    get: impl Fn(&Bundle) -> Option<&String>,
    fallback: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    let mut pins: Vec<(&String, &str)> = bundles
        .iter()
        .filter_map(|b| get(b).map(|r| (r, b.manifest.id.as_str())))
        .collect();
    pins.sort();
    let revision = match pins.first() {
        None => fallback()?,
        Some((first, _)) if pins.iter().all(|(r, _)| r == first) => (*first).clone(),
        Some(_) => {
            let list: Vec<String> = pins
                .iter()
                .map(|(r, id)| format!("{id} → {}", &r[..r.len().min(7)]))
                .collect();
            return Err(format!(
                "These mods were made for different {which} revisions and can't be built together: {}. Install versions made for the same Nightly.",
                list.join(", ")
            ));
        }
    };
    if !is_revision(&revision) {
        return Err(format!(
            "{revision} is not a {which} commit (40 hex digits)."
        ));
    }
    Ok(revision)
}

/// The revision `bundles` build on for `which` when their pins differ: the newest of the pins and
/// `also` (the launcher's own horizon-mixins), by its commit's time (`date`), so no mod gets an
/// older one than it was made for. With one pin or none, it is [`agreed`]'s.
pub(super) fn newest(
    bundles: &[Bundle],
    which: &str,
    get: impl Fn(&Bundle) -> Option<&String>,
    fallback: impl FnOnce() -> Result<String, String>,
    also: Option<&str>,
    date: impl Fn(&str) -> Result<String, String>,
) -> Result<String, String> {
    let mut pins: Vec<&str> = bundles
        .iter()
        .filter_map(|b| get(b).map(String::as_str))
        .collect();
    pins.sort();
    pins.dedup();
    if pins.len() < 2 {
        return agreed(bundles, which, get, fallback);
    }
    if let Some(bad) = pins.iter().find(|p| !is_revision(p)) {
        return Err(format!("{bad} is not a {which} commit (40 hex digits)."));
    }
    pins.extend(also.filter(|a| !pins.contains(a)));
    let mut dated = Vec::new();
    for pin in pins {
        let when = date(pin).map_err(|e| {
            format!("Can't tell which of the mods' {which} revisions is newest: {e}")
        })?;
        dated.push((when, pin));
    }
    Ok(dated
        .into_iter()
        .max()
        .map(|(_, p)| p.to_owned())
        .unwrap_or_default())
}

/// The first mod of `bundles` that no newest revision of horizon-mixins can be found with: it pins
/// one the releases list doesn't have (`listed`), and another mod a different one. Mods that all pin
/// the same one build with that, as a mod alone does.
pub(super) fn unlisted_mixins(
    bundles: &[Bundle],
    listed: impl Fn(&str) -> bool,
) -> Option<&Bundle> {
    let pin = |bundle: &Bundle| bundle.native().mixins.clone();
    let others: std::collections::BTreeSet<String> = bundles.iter().map(pin).collect();
    if others.len() < 2 {
        return None;
    }
    // Without any listed one, the mods of one revision stay.
    let known = others.iter().any(|pin| listed(pin));
    let stays = others.first().filter(|_| !known);
    bundles
        .iter()
        .find(|bundle| !listed(&pin(bundle)) && Some(&pin(bundle)) != stays)
}

/// How [`build`] starts its error when mods pin another Horizon revision.
pub const MISMATCH: &str = "Made for other Horizon versions: ";

/// Each pinned mod whose Horizon revision isn't `revision`, as `id → pin`, and the build's.
pub(super) fn mismatch(mods: &[Bundle], revision: &str) -> Option<String> {
    let list: Vec<String> = mods
        .iter()
        .map(|b| (b, &b.native().horizon))
        .filter(|(_, r)| *r != revision)
        .map(|(b, r)| format!("{} → {}", b.manifest.id, &r[..r.len().min(7)]))
        .collect();
    (!list.is_empty()).then(|| {
        format!(
            "{}; the build uses {}",
            list.join(", "),
            &revision[..revision.len().min(7)]
        )
    })
}

pub(super) fn build_revision(base: &str, built_on: Option<&About>) -> Result<String, String> {
    built_on.map_or_else(|| revision_of(base), |about| Ok(about.horizon.clone()))
}

/// The build id (the Horizon commit) `version` (an installed release or Nightly) was built from:
/// a developer install's checkout, else what the release's signed copy of its SDK's index names
/// ([`sdk_cache::build_of`]).
pub fn revision_of(version: &str) -> Result<String, String> {
    if crate::developer_install::is_developer(version) {
        return crate::developer_install::revision(version);
    }
    let base = sdk_cache::reader();
    sdk_cache::build_of(version, &base).map_err(|refusal| refusal.to_string())
}

/// What a native build was made from: its `native-mods.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    /// The release or Nightly it started from.
    pub base: String,
    /// The Horizon commit it compiled.
    pub horizon: String,
    /// What it compiles: the game or the headless engine a server runs.
    pub target: Target,
    /// The mods turned on that it was built without, and why.
    pub left_out: Vec<LeftOut>,
    /// The mods in it made for an earlier build whose names this build's SDK gave them.
    pub renamed: Vec<String>,
}

/// What installed native build `version` was made from; None for any other version.
pub fn about(version: &str) -> Option<About> {
    checked_about(version).ok().flatten()
}

pub(crate) fn checked_about(version: &str) -> Result<Option<About>, String> {
    if !is_native(version) {
        return Ok(None);
    }
    about_in(&backend::version_dir(version)).map(Some).ok_or_else(|| trf(
        "Native build {version} has a missing or invalid native-mods.json record. Rebuild it from an installed Horizon version.",
        &[("version", version)],
    ))
}

/// The build record (`native-mods.json`) in version folder `dir`, if it parses.
pub(crate) fn about_in(dir: &Path) -> Option<About> {
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("native-mods.json")).ok()?).ok()?;
    let field = |name: &str| json[name].as_str().map(str::to_owned);
    Some(About {
        base: field("base")?,
        horizon: field("horizon").filter(|r| is_revision(r))?,
        target: match field("target").as_deref() {
            Some("server") => Target::Server,
            Some("client") => Target::Client,
            _ => return None,
        },
        left_out: json["left_out"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(LeftOut::from_json)
            .collect(),
        renamed: json["mods"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["renamed"] == true)
            .filter_map(|m| m["id"].as_str().map(str::to_owned))
            .collect(),
    })
}

/// The newest installed release or Nightly in `installed` (newest first).
/// Installed native clients retain their base's prepared data even when not selected.
pub(crate) fn resource_dependent(tag: &str) -> Option<String> {
    backend::installed()
        .into_iter()
        .find(|version| about(version).is_some_and(|about| about.base == tag))
}

pub(crate) fn resource_dependents(tag: &str) -> bool {
    resource_dependent(tag).is_some()
}

pub(crate) fn newest_installed(installed: &[String]) -> Option<&String> {
    installed
        .iter()
        .find(|t| backend::is_game_tag(t) || t.starts_with("nightly-"))
}

/// The installed version a build for an instance that plays `current` starts from: `current`
/// itself, so a rebuild stays on the Horizon it plays (a native build's own revision, [`about`]).
/// With `update`, or when it plays nothing installed, the newest installed release or Nightly.
/// An imported build is no commit to build on: its game files' version is.
pub fn base_for(current: Option<&str>, installed: &[String], update: bool) -> Option<String> {
    let imported = current.and_then(crate::build_import::about).map(|a| a.base);
    match imported.as_deref().or(current) {
        Some(v) if !update && installed.iter().any(|t| t == v) => Some(v.to_owned()),
        _ => newest_installed(installed).cloned(),
    }
}

/// The newer Horizon a build with `update` would move native build `version` to: the newest
/// installed release or Nightly, when it is newer than the one the build started from.
pub fn update_for(version: &str, installed: &[String]) -> Option<String> {
    newer_than(&about(version)?.base, installed)
}

pub fn newer_than(base: &str, installed: &[String]) -> Option<String> {
    newest_installed(installed)
        .filter(|n| *n != base && backend::compare_versions(n, base).is_gt())
        .cloned()
}

/// Every file under `dir`, by its path relative to `dir` (with `/`), sorted. A symlink is refused:
/// horizon-mixins refuses them too.
pub(super) fn files(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    pub(super) fn walk(
        root: &Path,
        dir: &Path,
        out: &mut Vec<(String, PathBuf)>,
    ) -> Result<(), String> {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let (path, kind) = (entry.path(), entry.file_type().map_err(|e| e.to_string())?);
            if kind.is_symlink() {
                return Err(format!(
                    "{} is a link: copy the file instead.",
                    path.display()
                ));
            }
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                out.push((
                    path.strip_prefix(root)
                        .map_err(|e| e.to_string())?
                        .to_string_lossy()
                        .replace('\\', "/"),
                    path,
                ));
            } else {
                return Err(format!("{}: unsupported file type", path.display()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// The installed version `bundles` built on Horizon `revision` with horizon-mixins `mixins`
/// become: `native-<7 digits of the revision>-<12 hex digits>`. The two targets' keys never mix:
/// a server build salts its hash, so it is another version than the client build of the same
/// mods.
pub fn version_for(
    revision: &str,
    mixins: &str,
    profile: Profile,
    target: Target,
    platform: Option<&str>,
    sdk_sha: Option<&str>,
    bundles: &[Bundle],
) -> Result<String, String> {
    version_by(
        RULES, revision, mixins, profile, target, platform, sdk_sha, false, bundles,
    )
}

/// [`version_for`] of a launcher that builds by `rules`.
#[expect(clippy::too_many_arguments, reason = "each is a part of the key")]
pub(super) fn version_by(
    rules: u32,
    revision: &str,
    mixins: &str,
    profile: Profile,
    target: Target,
    platform: Option<&str>,
    sdk_sha: Option<&str>,
    external_source: bool,
    bundles: &[Bundle],
) -> Result<String, String> {
    let mut hash = Sha256::new();
    let (cargo_profile, configs) = profile.cargo();
    // The SDK index's SHA is in the key: a republished SDK for the same
    // revision (a surface/slice fix) must not reuse a build linked against
    // the old slices as up to date. Developer builds pass `None` and keep
    // their current key.
    let rules = rules.to_string();
    for part in [STAGING, &rules, mixins, cargo_profile]
        .into_iter()
        .chain(configs.iter().copied())
        .chain([rust_toolchain::VERSION, revision])
        .chain(platform)
        .chain(sdk_sha)
    {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    if target == Target::Server {
        hash.update(target.name().as_bytes());
        hash.update([0]);
    }
    if external_source {
        hash.update(b"external-folder\0");
    }
    // bundles() reads folders in path order, which with their manifests decides trait dispatch
    // order: hashed in that order, a different order is another build. The Cargo and mod manifests
    // contain the feature definitions and requests, so changing either also changes the build.
    for b in bundles {
        hash.update(b.manifest.id.as_bytes());
        hash.update([0]);
        for (name, bytes) in package::checked_files(b)? {
            hash.update(name.as_bytes());
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(&bytes);
        }
    }
    let key: String = hash.finalize()[..6]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!("{PREFIX}{}-{key}", &revision[..7]))
}

/// A digest of a mod's files (name, length, bytes, sorted by name), kept in `native-mods.json` so
/// the Mods page sees a mod edited or reinstalled without a version bump.
pub fn digest<'a>(files: impl Iterator<Item = (&'a str, &'a [u8])>) -> String {
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The selected flat files, without compatibility metadata, in the same order as
/// `native_status::enabled` hashes an archive. Compiler caches and the Mods page use this digest;
/// installed-build identity separately includes the uses table that decides inclusion.
pub(super) fn source_digest(bundle: &Bundle) -> Option<String> {
    Some(package::source_digest(
        &package::checked_files(bundle).ok()?,
    ))
}

#[cfg(test)]
mod across_target_tests {
    use super::*;
    use horizon_platform::mod_package::manifest::{Dependency, Manifest, Side};
    use horizon_platform::mod_package::{selection::SelectedPackage, Package};

    pub(super) fn manifest(id: &str, native: bool) -> Manifest {
        let header = format!(
            "id='{id}'\nname='{id}'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n"
        );
        Manifest::parse(&if native {
            format!(
                "{header}[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
                "a".repeat(40),
                "b".repeat(40)
            )
        } else {
            format!(
                "{header}[wasm]\nsha512='{}'\ntoolchain='t'\nbuilt_with='t'\n",
                "a".repeat(128)
            )
        })
        .unwrap()
    }

    pub(super) fn add_dependency(owner: &mut Manifest, id: &str) {
        owner
            .dependencies
            .insert(id.into(), Dependency::Version(semver::VersionReq::STAR));
    }

    pub(super) fn pins_requiring_map() -> Manifest {
        let mut pins = manifest("pins", true);
        add_dependency(&mut pins, "map");
        pins
    }

    pub(super) fn failed_patch() -> LeftOut {
        LeftOut {
            id: "broken".into(),
            version: "1".into(),
            why: Why::DidNotBuild(None),
        }
    }

    #[test]
    pub(super) fn a_failed_patch_leaves_its_wasm_dependents_out_of_the_retry() {
        let broken = manifest("broken", true);
        let mut map = manifest("map", false);
        add_dependency(&mut map, "broken");
        let pins = pins_requiring_map();
        let other = manifest("other", true);
        let mut textures = manifest("textures", false);
        textures.wasm = None;
        add_dependency(&mut textures, "broken");
        let all = [&broken, &map, &pins, &other, &textures];
        let failed = failed_patch();
        let out = isolate::affected(&[failed], &all, Side::Client);
        let kept: Vec<_> = all
            .into_iter()
            .filter(|m| !out.iter().any(|o| o.id == m.id))
            .collect();
        dependencies::resolve_manifests(&kept, Side::Client, &dependencies::Overrides::default())
            .unwrap();
        assert_eq!(kept.iter().map(|m| &m.id).collect::<Vec<_>>(), [&other.id]);
    }

    #[test]
    pub(super) fn a_new_wasm_requirement_stops_the_retry_before_it_can_drop_another_mod() {
        let mut map = manifest("map", false);
        let pins = pins_requiring_map();
        let broken = failed_patch();
        let observed = isolate::Requirements::default();
        let attempt = |map: &Manifest| {
            observed.check([map].into_iter())?;
            Ok::<_, String>(isolate::affected(
                std::slice::from_ref(&broken),
                &[map, &pins],
                Side::Client,
            ))
        };
        assert_eq!(attempt(&map).unwrap(), std::slice::from_ref(&broken));
        add_dependency(&mut map, "broken");
        assert!(attempt(&map).is_err());
    }

    #[test]
    pub(super) fn changing_a_wasm_requirement_cannot_reuse_a_build_with_the_wrong_patches() {
        let mut map = manifest("map", false);
        let pins = pins_requiring_map();
        let failed = failed_patch();
        let before = isolate::cross_target_key(&[&map, &pins], Side::Client);
        add_dependency(&mut map, "broken");
        let after = isolate::cross_target_key(&[&map, &pins], Side::Client);
        let gone = isolate::affected(&[failed], &[&map, &pins], Side::Client);
        assert!(gone.iter().any(|m| m.id == "pins"));
        assert_ne!(before, after);
    }

    #[test]
    pub(super) fn only_a_wasm_dependency_with_no_native_namesake_crosses_targets() {
        let bundle = |id, native| Bundle {
            manifest: manifest(id, native),
            dir: PathBuf::new(),
        };
        let requested = [bundle("mekanism", true), bundle("ae2", false)];
        let enabled = [SelectedPackage {
            path: PathBuf::new(),
            package: std::sync::Arc::new(Package {
                manifest: manifest("enabled_wasm", false),
                icon: None,
                layouts: Default::default(),
            }),
        }];
        assert!(across_targets("ae2", &requested, &enabled));
        assert!(across_targets("enabled_wasm", &requested, &enabled));
        assert!(!across_targets("mekanism", &requested, &enabled));
        // A missing mod is no wasm mod: it stays in the graph and the build names it missing.
        assert!(!across_targets("missing", &requested, &enabled));
    }
}
