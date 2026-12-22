//! Registry versions can target the same Minecraft release and different Horizon wire
//! layouts. Use the instance's signed SDK descriptions. Never execute a guest to check it.
use super::{incompatible_wasm, index, installed, tr, trf};
use horizon_platform::mod_package::{manifest, mod_surface::boundary::Boundary, Package};
use horizon_release_sign::dist::{File, Releases};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// One lazy snapshot per browser operation. Browsing can use verified, cached descriptions
/// but only an install may fetch them.
#[derive(Default)]
pub(crate) struct Target {
    tag: Option<String>,
    game: OnceCell<Option<Game>>,
}

impl Target {
    pub(crate) fn new(tag: Option<String>) -> Self {
        Self {
            tag,
            ..Self::default()
        }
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

struct Game {
    build: String,
    pins: HashMap<String, File>,
    bases: Vec<String>,
    cache: PathBuf,
    loaded: RefCell<HashMap<String, Option<Rc<Boundary>>>>,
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
            let error = || tr("Could not verify the mod SDK for this game. Try again.").to_string();
            let body = crate::dist::small_from(
                &self.bases,
                &format!("sdk-{id}"),
                "calls.json",
                pin.size,
                |b| valid(b).then_some(()).ok_or_else(error),
            )?
            .ok_or_else(error)?;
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
        let imports = match package {
            Some((p, path)) => {
                manifest::inspect_wasm_imports(&p.wasm(path)?).map_err(|e| e.to_string())?
            }
            None => manifest::WasmImports::default(),
        };
        Ok(imports.mismatch(&built, &game).map(|_| {
            trf(
                "This mod is incompatible with Horizon {build}.",
                &[("build", &self.build[..7])],
            )
        }))
    }
}

/// No network while listing versions. Missing evidence leaves the runtime checks in force.
pub(super) fn listed(v: &index::Version) -> Option<String> {
    if let Some(why) = v.wasm_incompatible() {
        return Some(incompatible_wasm(&why));
    }
    let sdk = v.wasm.as_ref()?.sdk.as_deref()?;
    crate::game_shader_api::wasm_target()?
        .game()?
        .mismatch(sdk, None)
        .ok()
        .flatten()
}

/// A proven mismatch can skip a version. A read or verification error must abort instead.
pub(super) fn inspect(package: &Package, path: &Path) -> Result<Option<String>, String> {
    let Some(wasm) = index::Wasm::inspect(package, path)? else {
        return Ok(None);
    };
    if let Some(why) = wasm.incompatible() {
        return Ok(Some(incompatible_wasm(&why)));
    }
    if let (Some(sdk), Some(target)) = (wasm.sdk, crate::game_shader_api::wasm_target()) {
        if let Some(game) = target.game() {
            return game.mismatch(&sdk, Some((package, path)));
        }
    }
    Ok(None)
}

/// Whether the game's SDK description is published and the package's is not, so nothing shows
/// they fit. The game decides about such a build; it is no fallback for a refused newer one.
pub(super) fn unverified(package: &Package, path: &Path) -> Result<bool, String> {
    let sdk = index::Wasm::inspect(package, path)?.map(|wasm| wasm.sdk);
    let (Some(sdk), Some(target)) = (sdk, crate::game_shader_api::wasm_target()) else {
        return Ok(false);
    };
    Ok(target
        .game()
        .is_some_and(|game| sdk.is_none_or(|sdk| !game.pins.contains_key(&sdk))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::horizon::{
        install_from, install_planned, install_version, installable, project_of,
        tests::{sample, wasm_importing},
        update_from, Files,
    };
    use horizon_release_sign::dist::Tag;

    const OLD: &str = "1111111111111111111111111111111111111111";
    const NEW: &str = "2222222222222222222222222222222222222222";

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

    fn on_build(dir: &Path, build: &str, run: impl FnOnce()) {
        crate::game_shader_api::tests::with_game(&[], || {
            let target = crate::game_shader_api::wasm_target().unwrap();
            assert!(target.game.set(Some(game(dir, build))).is_ok());
            run()
        });
    }

    fn registry(dir: &Path) -> index::Index {
        registry_with_internals(dir, false)
    }

    fn registry_with_internals(dir: &Path, internals: bool) -> index::Index {
        let mut index = sample();
        let mut p = index.project("coords_hud").unwrap().clone();
        p.key = None;
        let module = wasm_importing("ClientHost::example#00000000000000ff");
        p.versions = [("2.0.0", NEW), ("1.0.0", OLD)]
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
    fn the_browser_installs_the_version_that_fits_unless_the_game_changed_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let index = registry(dir.path());
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        let install = |publish: Result<(), String>| {
            let p = &index.projects[0];
            let check = || publish.clone();
            install_planned(&index, &Files::LOCAL, p, &home, check, &|_, _| {})
        };
        on_build(dir.path(), OLD, || {
            assert_eq!(install(Err("changed".into())).unwrap_err(), "changed");
            assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
            assert_eq!(install(Ok(())).unwrap()[0].version, "1.0.0");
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
