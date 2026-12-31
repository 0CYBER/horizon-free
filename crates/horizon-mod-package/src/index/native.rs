//! Source-only native packages. Reading a package never executes its code.
use super::Facts;
use std::{collections::BTreeMap, io::Read, path::Path};

/// Repository for exact-build SDK prereleases tagged `sdk-<commit>` (arismoko/horizon#589).
pub const PREBUILT_REPO: &str = "horizon-rust/horizon";

/// Every prebuilt archive's name starts with this. The `v<N>` is the package layout the launcher
/// reads ([`crate::sdk::PACKAGE_FORMAT`], the one place it is numbered): a release made before it
/// has no archive by this name.
pub fn prebuilt_prefix() -> String {
    format!("horizon-prebuilt-v{}-", crate::sdk::PACKAGE_FORMAT)
}

/// The API package every native mod depends on.
pub const MOD_API_PACKAGE: &str = "horizon-mod-api";

/// The per-mod facade's package, rewritten to its generated crate by the launcher.
pub const INTERNALS_PACKAGE: &str = "horizon-internals";

/// The game package that provides native injection points.
pub const POINTS_PACKAGE: &str = "horizon-mod-points";

/// Each SDK package a native mod may depend on, with its library name.
pub const SDK_PACKAGES: [(&str, &str); 3] = [
    (MOD_API_PACKAGE, "mod_api"),
    (POINTS_PACKAGE, "mod_points"),
    (INTERNALS_PACKAGE, "internals"),
];

/// Where a mod's `Cargo.toml` names the SDK package `package`: the copy of its pinned build that
/// `cargo horizon-mod` fetches into the project (`.horizon/sdk/`).
fn sdk_path(package: &str) -> String {
    format!(".horizon/sdk/api/crates/{package}")
}

/// Whether `value`, a mod's dependency `key` on the SDK package `package`, names the SDK the one
/// way the launcher takes: by the path to the mod tool's copy of the pinned SDK ([`sdk_path`]).
/// The launcher builds against its own copy of the same build. Every other form is refused under
/// one code, each with its own reason: the git form the path form replaced, a version alone (which
/// Cargo would resolve from crates.io), any other source selector, and a path elsewhere.
pub fn sdk_source(key: &str, package: &str, value: &toml::Value) -> Result<(), String> {
    sdk_source_at(Path::new(""), key, package, value)
}

/// [`sdk_source`] for a crate at `relative` inside the mod (empty for its root crate): a local
/// crate names the same SDK copy, so its path climbs back to the mod's root first
/// (`../../.horizon/sdk/api/crates/horizon-mod-api` from `src/helper`).
pub fn sdk_source_at(
    relative: &Path,
    key: &str,
    package: &str,
    value: &toml::Value,
) -> Result<(), String> {
    let path = format!(
        "{}{}",
        "../".repeat(relative.components().count()),
        sdk_path(package)
    );
    let why = if value.get("git").is_some() {
        "the SDK is no longer named by git".to_owned()
    } else if let Some(selector) = [
        "registry",
        "registry-index",
        "branch",
        "tag",
        "rev",
        "workspace",
    ]
    .into_iter()
    .find(|selector| value.get(*selector).is_some())
    {
        format!("{selector} does not name the SDK")
    } else {
        match value.get("path") {
            None => format!(
                "a version names no source, so Cargo would take {package} from crates.io, where anyone can publish that name"
            ),
            Some(written) if written.as_str() != Some(path.as_str()) => {
                format!("the path must be \"{path}\", the pinned SDK the mod tool fetches")
            }
            Some(_) => return Ok(()),
        }
    };
    Err(format!(
        "E_SDK_SOURCE: {key}: {why}; write {key} = {{ path = \"{path}\" }}, then any cargo horizon-mod command fetches the pinned SDK there"
    ))
}

/// All dependency declarations checked by the launcher, including development and build dependencies.
pub fn all_dependencies(cargo: &toml::Table) -> impl Iterator<Item = (&String, &toml::Value)> {
    let targets = cargo
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(toml::Table::values)
        .filter_map(toml::Value::as_table);
    std::iter::once(cargo).chain(targets).flat_map(|table| {
        [
            "dependencies",
            "dev-dependencies",
            "build-dependencies",
            "dev_dependencies",
            "build_dependencies",
        ]
        .into_iter()
        .filter_map(|kind| table.get(kind).and_then(toml::Value::as_table))
        .flatten()
    })
}

/// Check a dependency's source when it names an SDK package. Returns whether it names one.
pub fn check_sdk_dependency(key: &str, value: &toml::Value) -> Result<bool, String> {
    let package = value
        .get("package")
        .and_then(toml::Value::as_str)
        .unwrap_or(key);
    let is_sdk = SDK_PACKAGES.iter().any(|(name, _)| *name == package);
    if is_sdk {
        sdk_source(key, package, value)?;
    }
    Ok(is_sdk)
}

/// The manifest's regular dependency tables, including target-specific ones.
pub fn dependency_tables(
    cargo: &toml::Table,
) -> impl Iterator<Item = (Option<&str>, &toml::Table)> {
    let targets = cargo
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .map(|(target, config)| (Some(target.as_str()), config.get("dependencies")));
    std::iter::once((None, cargo.get("dependencies")))
        .chain(targets)
        .filter_map(|(target, table)| Some((target, table?.as_table()?)))
}

fn has_dependency(deps: &toml::Table, package: &str) -> bool {
    deps.iter().any(|(key, value)| {
        value
            .get("package")
            .and_then(toml::Value::as_str)
            .unwrap_or(key)
            == package
    })
}

/// Whether the native mod declares the API package in its unconditional dependencies.
pub fn has_mod_api_dependency(cargo: &toml::Table) -> bool {
    cargo
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .is_some_and(|deps| has_dependency(deps, MOD_API_PACKAGE))
}

/// Whether the native mod declares the `horizon-internals` crate in any dependency table.
pub fn has_internals_dependency(cargo: &toml::Table) -> bool {
    dependency_tables(cargo).any(|(_, deps)| has_dependency(deps, INTERNALS_PACKAGE))
}

/// First gate for an automatic port. The API dependency must be explicit and changes to
/// engine code are never inferred safe from a matching list of public symbols.
pub fn portable_source(manifest: &crate::Manifest, cargo: &toml::Table) -> bool {
    has_mod_api_dependency(cargo) && changes_game(manifest, Some(cargo)).is_none()
}

/// The game-code dependency that ties a native mod to its pinned build, when declared.
pub fn changes_game(
    manifest: &crate::Manifest,
    cargo: Option<&toml::Table>,
) -> Option<&'static str> {
    // Every row kind by name: a new one does not compile until it is routed here.
    if let Some(native) = &manifest.native {
        let crate::manifest::Native {
            game: _,
            horizon: _,
            mixins: _,
            mixin,
            module,
            bridge,
            state,
            r#loop,
            world_control: _,
            level_reset: _,
            level_unload: _,
            http: _,
            session_join: _,
            websocket: _,
            microphone: _,
            udp_socket: _,
            saved_servers: _,
        } = native;
        for (empty, table) in [
            (mixin.is_empty(), "[[native.mixin]]"),
            (module.is_empty(), "[[native.module]]"),
            (bridge.is_empty(), "[[native.bridge]]"),
            (state.is_empty(), "[[native.state]]"),
            (r#loop.is_empty(), "[[native.loop]]"),
        ] {
            if !empty {
                return Some(table);
            }
        }
    }
    let facade = cargo.is_some_and(has_internals_dependency);
    (!manifest.internals.is_empty() || facade).then_some("internals")
}

/// Whether a valid package is native, irrespective of its install folder.
pub fn holds(path: &Path) -> bool {
    crate::Package::read(path).is_ok_and(|package| package.is_native())
}

/// The manifest of the native package at `path` (a flat `.hmod` or a project folder), read alone: its code and
/// resources stay unread. Meant for a bundle whose full read has passed already, such as the caller of a request;
/// a bundle that is not native is refused.
pub fn read_manifest(path: &Path) -> Result<crate::Manifest, String> {
    let mut text = String::new();
    if path.is_dir() {
        std::fs::File::open(path.join(crate::manifest::MANIFEST))
            .map_err(|e| format!("{}: {e}", crate::manifest::MANIFEST))?
            .take(crate::manifest::MAX_MANIFEST + 1)
            .read_to_string(&mut text)
            .map_err(|e| format!("{}: {e}", crate::manifest::MANIFEST))?;
    } else {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
        zip.by_name(crate::manifest::MANIFEST)
            .map_err(|e| format!("{}: {e}", crate::manifest::MANIFEST))?
            .take(crate::manifest::MAX_MANIFEST + 1)
            .read_to_string(&mut text)
            .map_err(|e| format!("{}: {e}", crate::manifest::MANIFEST))?;
    }
    if text.len() as u64 > crate::manifest::MAX_MANIFEST {
        return Err(format!(
            "{}: over {} MiB",
            crate::manifest::MANIFEST,
            crate::manifest::MAX_MANIFEST >> 20
        ));
    }
    let manifest = crate::Manifest::parse(&text)?;
    if manifest.native.is_none() {
        return Err("not a native package".into());
    }
    Ok(manifest)
}

/// Whether the `.hmod` at `path` is a native mod in the format from before the `.hmod` SDK
/// ([`crate::manifest::LEGACY_PATHS`]): it can't be built until its author makes it again.
pub fn legacy_format(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    zip::ZipArchive::new(file).is_ok_and(|zip| {
        zip.file_names()
            .any(|name| name.is_ok_and(|name| crate::manifest::legacy_path(&name)))
    })
}

/// The mod id `path`'s manifest declares, whether or not the rest of the file can be read: the on/off
/// list is keyed by it. None when the file, its manifest or the id can't be read.
pub fn declared_id(path: &Path) -> Option<String> {
    let id = manifest_table(path)?.get("id")?.as_str()?.to_owned();
    crate::manifest::valid_mod_id(&id).then_some(id)
}

fn manifest_table(path: &Path) -> Option<toml::Table> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let entry = zip.by_name(crate::manifest::MANIFEST).ok()?;
    let text = crate::manifest::read_manifest_text(entry).ok()?;
    toml::from_str(&text).ok()
}

/// The manifest id of the flat `.hmod` at `path` when its manifest declares the removed `[[inject]]`
/// ([`crate::manifest::INJECT_REMOVED`]), which no read of the package accepts any more. It lets
/// the on/off list, keyed by that id, say whether the player still wants it. An id a manifest could
/// not have ([`crate::manifest::valid_mod_id`]) gives none: it would be written into that list.
pub fn retired_inject(path: &Path) -> Option<String> {
    manifest_table(path)?
        .contains_key("inject")
        .then(|| declared_id(path))?
}

/// A flat native mod and its checked, archive-relative files.
pub struct Bundle {
    pub manifest: crate::Manifest,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Bundle {
    pub fn read(path: &Path) -> Result<Self, String> {
        Self::read_with(path, crate::manifest::Rules::Current)
    }

    /// [`Self::read`] under `rules`.
    pub fn read_with(path: &Path, rules: crate::manifest::Rules) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
        let package = crate::Package::read_zip_with(&mut zip, rules)?;
        if !package.is_native() {
            return Err("not a native package".into());
        }
        let mut files = BTreeMap::new();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().map_err(|e| e.to_string())?.into_owned();
            let size = entry.size();
            let mut bytes = Vec::new();
            (&mut entry)
                .take(size.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(|e| format!("{name}: {e}"))?;
            if bytes.len() as u64 != size {
                return Err(format!("{name}: invalid expanded size"));
            }
            files.insert(name, bytes);
        }
        Ok(Self {
            manifest: package.manifest,
            files,
        })
    }

    /// Registry facts from the one package manifest, never Cargo metadata.
    pub fn facts(&self) -> Facts {
        let native = self.manifest.native.as_ref().expect("native bundle");
        let (dependencies, optional_dependencies) = super::manifest_requirements(&self.manifest);
        Facts {
            id: Some(self.manifest.id.clone()),
            version: Some(self.manifest.version.clone()),
            api: format!("native-1/{}/{}", native.horizon, native.mixins),
            game: Some(native.game.clone()),
            dependencies,
            optional_dependencies,
            jars: self.manifest.jar.clone(),
            ..Facts::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn an_oversized_manifest_cannot_supply_a_declared_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.hmod");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zip.start_file(
            crate::manifest::MANIFEST,
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"id = 'example'\n#").unwrap();
        std::io::copy(
            &mut std::io::repeat(b' ').take(crate::manifest::MAX_MANIFEST),
            &mut zip,
        )
        .unwrap();
        zip.finish().unwrap();
        assert_eq!(declared_id(&path), None);
    }

    #[test]
    fn a_retired_inject_gives_only_an_id_a_manifest_could_have() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("listener.hmod");
        for (id, recovered) in [
            ("'tick_listener'", Some("tick_listener")),
            ("\"tick\\nmod.other:true\"", None),
            ("'Tick'", None),
        ] {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            zip.start_file(
                crate::manifest::MANIFEST,
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(format!("id = {id}\n[[inject]]\nid = 'tick'\n").as_bytes())
                .unwrap();
            zip.finish().unwrap();
            assert_eq!(retired_inject(&path).as_deref(), recovered, "{id}");
        }
    }

    fn manifest() -> String {
        format!(
            "id = 'veinminer'\nname = 'Veinminer'\nversion = '0.3.0'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
            "a".repeat(40),
            "b".repeat(40)
        )
    }

    fn read(name: &str, manifest: &str, extras: &[(&str, &[u8])]) -> Result<Bundle, String> {
        let path =
            std::env::temp_dir().join(format!("native-bundle-{name}-{}.hmod", std::process::id()));
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [
            (crate::manifest::MANIFEST, manifest.as_bytes()),
            (
                "Cargo.toml",
                b"[package]\nname='other'\nversion='9'\n".as_slice(),
            ),
            ("src/lib.rs", b"fn hook() {}".as_slice()),
        ]
        .into_iter()
        .chain(extras.iter().copied())
        {
            zip.start_file(name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        let result = Bundle::read(&path);
        std::fs::remove_file(path).unwrap();
        result
    }

    #[test]
    fn facts_use_manifest_identity_and_exact_build_pins() {
        let bundle = read("facts", &manifest(), &[]).unwrap();
        let facts = bundle.facts();
        assert_eq!(facts.id.as_deref(), Some("veinminer"));
        assert_eq!(facts.version.as_deref(), Some("0.3.0"));
        assert_eq!(
            facts.api,
            format!("native-1/{}/{}", "a".repeat(40), "b".repeat(40))
        );
        assert_eq!(facts.game.as_deref(), Some("26.3"));
    }

    #[test]
    fn package_carries_resources_and_code_together() {
        let bytes = [0, 255, 42];
        let bundle = read(
            "resources",
            &manifest(),
            &[
                ("data/veinminer/table.bin", &bytes),
                ("assets/veinminer/lang/en_us.json", b"{}"),
            ],
        )
        .unwrap();
        assert_eq!(bundle.files["data/veinminer/table.bin"], bytes);
        assert_eq!(bundle.files["src/lib.rs"], b"fn hook() {}");
        assert!(bundle.files.contains_key(crate::manifest::MANIFEST));
    }

    #[test]
    fn refuses_old_paths_unsafe_entries_and_unknown_fields() {
        for (i, name) in [
            "horizon-native.json",
            "horizon-mixin.toml",
            "native/rust/src/lib.rs",
            "rust/src/lib.rs",
            "../escape.rs",
            "src/../escape.rs",
            "src/blob.bin",
        ]
        .iter()
        .enumerate()
        {
            assert!(
                read(&format!("invalid-{i}"), &manifest(), &[(name, b"bad")]).is_err(),
                "{name}"
            );
        }
        assert!(read("unknown", &(manifest() + "unexpected = true\n"), &[]).is_err());
        assert!(read("pin", &manifest().replace(&"a".repeat(40), "main"), &[]).is_err());
        assert!(
            read(
                "magic",
                &manifest(),
                &[("assets/veinminer/file.bin", b"MZ bad")]
            )
            .is_err()
        );
    }

    #[test]
    fn manifest_is_read_without_the_payload_that_fails_a_full_read() {
        // A payload file the full read refuses (a blob under src/) leaves the manifest readable alone.
        let path =
            std::env::temp_dir().join(format!("native-manifest-only-{}.hmod", std::process::id()));
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [
            (crate::manifest::MANIFEST, manifest().into_bytes()),
            ("Cargo.toml", b"[package]\nname='x'\nversion='1'\n".to_vec()),
            ("src/lib.rs", b"fn hook() {}".to_vec()),
            ("src/blob.bin", b"not code".to_vec()),
        ] {
            zip.start_file(name, options).unwrap();
            std::io::Write::write_all(&mut zip, &bytes).unwrap();
        }
        zip.finish().unwrap();
        let manifest = read_manifest(&path);
        let full = Bundle::read(&path);
        std::fs::remove_file(&path).unwrap();
        let manifest = manifest.unwrap();
        assert_eq!(manifest.id, "veinminer");
        assert_eq!(manifest.name, "Veinminer");
        assert!(full.is_err());
    }

    #[test]
    fn classification_uses_the_validated_package_not_install_folder() {
        let root = std::env::temp_dir().join(format!("native-kind-{}", std::process::id()));
        for (folder, native) in [("content", true), ("native", false)] {
            let dir = root.join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("test.hmod");
            let text = manifest();
            let (text, files) = if native {
                (
                    text.as_str(),
                    vec![
                        (
                            "Cargo.toml",
                            b"[package]\nname='example'\nversion='1'".as_slice(),
                        ),
                        ("src/lib.rs", b"fn hook() {}".as_slice()),
                    ],
                )
            } else {
                (text.split("[native]").next().unwrap(), vec![])
            };
            std::fs::write(&path, crate::Package::write_files(text, &files).unwrap()).unwrap();
            assert_eq!(holds(&path), native);
            if native {
                let directory = dir.join("source");
                zip::ZipArchive::new(std::fs::File::open(&path).unwrap())
                    .unwrap()
                    .extract(&directory)
                    .unwrap();
                assert!(holds(&directory));
                std::fs::remove_file(directory.join(crate::manifest::MANIFEST)).unwrap();
                assert!(
                    !holds(&directory),
                    "Cargo alone is not a valid native package"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
