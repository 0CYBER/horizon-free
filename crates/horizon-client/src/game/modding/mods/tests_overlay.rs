// Included in modding/mods/tests.rs to preserve game::mods::tests::* paths.

/// The smallest valid icon: one pixel.
const ICON: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0:~\x9bU\0\0\0\nIDATx\xdac`\0\0\0\x02\0\x01\xe5'\xde\xfc\0\0\0\0IEND\xaeB`\x82";

fn hmod(dir: &std::path::Path, id: &str) {
    let manifest = format!(
        "id = '{id}'\nname = 'The {id} mod'\ndescription = 'What {id} does.'\nversion = '0.3.0'\napi = '0.2'\nside = 'both'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    let files: &[(&str, &[u8])] = &[
        (
            "Cargo.toml",
            b"[package]\nname='different_crate'\nversion='9.9.9'\n",
        ),
        ("src/lib.rs", b"pub fn hooks() {}"),
        ("icon.png", ICON),
    ];
    let bytes = horizon_mod_package::Package::write_files(&manifest, files).unwrap();
    std::fs::write(dir.join(format!("{id}.hmod")), bytes).unwrap();
}

#[test]
#[ignore = "daily"]
fn content_overlay_validates_dependencies_and_orders_layers() {
    const MODE: &str = "HORIZON_CONTENT_DEPENDENCY_TEST";
    if std::env::var_os(MODE).is_none() {
        run_in_child(
            "game::mods::tests::content_overlay_validates_dependencies_and_orders_layers",
            MODE,
        );
        return;
    }
    let f = Fixture::new("content-dependencies");
    let write = |id: &str, version: &str, dependencies: &str| {
        let dir = f.0.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("horizon-mod.toml"), format!(
            "id='{id}'\nname='{id}'\nversion='{version}'\napi='0.2'\nside='both'\ncapabilities=['registries']\n{dependencies}"
        )).unwrap();
        dir
    };
    let addon = write("alpha", "1", "[dependencies]\nzbase='^1'");
    let base_mod = write("zbase", "1", "");
    let base = f.0.join("resources");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("horizon-resources.json"), "{}").unwrap();
    let mut sources = ModsState {
        dev: vec![addon.clone(), base_mod.clone()],
        ..Default::default()
    };
    let enabled = Default::default();
    sources.select(&f.0, &enabled);
    let overlay = content_overlay(&base, &sources, &f.0.join("jars")).unwrap();
    assert_eq!(
        overlay
            .mods
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["zbase", "alpha"]
    );
    sources.dev = vec![addon.clone()];
    sources.select(&f.0, &enabled);
    let error = content_overlay(&base, &sources, &f.0.join("jars"))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("alpha") && error.contains("zbase"));
    write(
        "alpha",
        "1",
        "[dependencies]\nzbase={version='^1', optional=true}",
    );
    sources.select(&f.0, &enabled);
    assert!(content_overlay(&base, &sources, &f.0.join("jars")).is_ok());
    write("zbase", "2", "");
    sources.dev.push(base_mod.clone());
    sources.select(&f.0, &enabled);
    let error = content_overlay(&base, &sources, &f.0.join("jars"))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("installed version is 2"));
    write("zbase", "1", "[dependencies]\nalpha='^1'");
    sources.select(&f.0, &enabled);
    assert!(
        content_overlay(&base, &sources, &f.0.join("jars"))
            .err()
            .unwrap()
            .to_string()
            .contains("cycle")
    );
}

/// A `side = "server"` or `side = "both_optional"` content package goes through the real
/// loader: a registry declaration fails the load by name even when it would not parse, and
/// assets load.
#[test]
#[ignore = "daily"]
fn a_server_package_is_refused_at_load_for_registry_files_and_loads_with_assets() {
    const MODE: &str = "HORIZON_SERVER_PACKAGE_TEST";
    if std::env::var_os(MODE).is_none() {
        run_in_child(
            "game::mods::tests::a_server_package_is_refused_at_load_for_registry_files_and_loads_with_assets",
            MODE,
        );
        return;
    }
    let f = Fixture::new("server-package");
    // Applying a content package reads the prepared items and facts.
    let base = PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let enabled = Default::default();
    for (id, side) in [("srv", "server"), ("opt", "both_optional")] {
        let package = f.0.join(id);
        let write = |file: &str, text: &str| {
            let path = package.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "horizon-mod.toml",
            &format!(
                "id='{id}'\nname='{id}'\nversion='1'\napi='0.2'\nside='{side}'\ncapabilities=['registries']\n"
            ),
        );
        write(&format!("data/{id}/horizon/item/gem.json"), "{ not json");
        let mut sources = ModsState {
            dev: vec![package.clone()],
            ..Default::default()
        };
        sources.select(&f.0, &enabled);
        let error = content_overlay(&base, &sources, &f.0.join("jars"))
            .err()
            .unwrap()
            .to_string();
        assert_eq!(
            error,
            format!(
                "{id}: a side = \"{side}\" mod carries data/{id}/horizon/item/gem.json, \
                 which every client must have; declare side = \"both\""
            )
        );
        std::fs::remove_dir_all(package.join("data")).unwrap();
        write(&format!("assets/{id}/lang/en_us.json"), "{}");
        sources.select(&f.0, &enabled);
        let overlay = content_overlay(&base, &sources, &f.0.join("jars")).unwrap();
        assert_eq!(
            overlay
                .mods
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            [id]
        );
    }
}

/// A content mod whose block names an unknown sound block or template is refused with
/// its error on the Mods page, and the overlay loads with the other mods (#21395).
#[test]
#[ignore = "daily"]
fn a_content_mod_with_a_bad_block_is_refused_and_the_rest_load() {
    const MODE: &str = "HORIZON_BAD_CONTENT_MOD_TEST";
    if std::env::var_os(MODE).is_none() {
        run_in_child(
            "game::mods::tests::a_content_mod_with_a_bad_block_is_refused_and_the_rest_load",
            MODE,
        );
        return;
    }
    let base = PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let f = Fixture::new("bad-content-mod");
    let package = |id: &str, block: &str| {
        let dir = f.0.join(id);
        let declaration = dir.join(format!("data/{id}/horizon/block/test_block.json"));
        std::fs::create_dir_all(declaration.parent().unwrap()).unwrap();
        std::fs::write(
            dir.join("horizon-mod.toml"),
            format!(
                "id='{id}'\nname='{id}'\nversion='1'\napi='0.2'\nside='both'\ncapabilities=['registries']\n"
            ),
        )
        .unwrap();
        std::fs::write(declaration, block).unwrap();
        dir
    };
    let mut sources = ModsState {
        dev: vec![
            package("good_mod", r#"{ "template": "minecraft:stone" }"#),
            package("other_mod", r#"{ "template": "minecraft:not_a_block" }"#),
            package(
                "test_mod",
                r#"{ "template": "minecraft:stone", "properties": { "sounds": "minecraft:copper" } }"#,
            ),
        ],
        ..Default::default()
    };
    sources.select(&f.0, &Default::default());
    let overlay = admitted_overlay(&base, &sources, &f.0.join("jars")).unwrap();
    assert_eq!(
        overlay
            .mods
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["good_mod"]
    );
    let mut rows: Vec<_> = ["good_mod", "other_mod", "test_mod"]
        .into_iter()
        .map(|id| Installed {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            problem: None,
            dev: true,
            native: None,
        })
        .collect();
    // The rows read in the player's language: English here.
    lang::set(lang::Language::load(
        &[&horizon_assets::resource_source::ResourceSource::directory(
            base,
        )],
        "en_us",
    ));
    sources.report_refusals(&mut rows);
    let problems: Vec<_> = rows.iter().map(|row| row.problem.as_deref()).collect();
    assert_eq!(
        problems,
        [
            None,
            Some("Not loaded: other_mod:test_block: template minecraft:not_a_block is not a block"),
            Some("Not loaded: test_mod:test_block: sounds minecraft:copper is not a block"),
        ]
    );
}

#[test]
#[ignore = "daily"]
fn native_content_follows_the_build_and_misplaced_content_follows_its_selection() {
    const MODE: &str = "HORIZON_MODS_SELECTION_TEST";
    let mode = std::env::var(MODE).ok();
    if mode.is_none() {
        // Inventory and content registries are process-wide, as in a real startup.
        for mode in ["compiled", "vanilla"] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(std::env::temp_dir())
                .args(["--include-ignored", "--exact", "game::mods::tests::native_content_follows_the_build_and_misplaced_content_follows_its_selection", "--nocapture"])
                .env(MODE, mode).status().unwrap();
            assert!(status.success());
        }
        return;
    }
    let f = Fixture::new(mode.as_deref().unwrap());
    hmod(&f.0, "machine_sample");
    let native = if mode.as_deref() == Some("compiled") {
        f.runtime()
    } else {
        Runtime::default()
    };
    let here = f.0.join("unrelated-game");
    let misplaced = here.join(mod_list::NATIVE_DIR);
    std::fs::create_dir_all(&misplaced).unwrap();
    hmod(&misplaced, "machine_sample");
    let manifest = "id='plain'\nname='Plain'\nversion='1.0.0'\napi='0.2'\nside='both'\ncapabilities=['registries']\n";
    let plain = horizon_mod_package::Package::write_files(manifest, &[]).unwrap();
    std::fs::write(misplaced.join("plain.hmod"), plain).unwrap();
    let base = f.0.join("resources");
    std::fs::create_dir_all(&base).unwrap();
    // A prepared root's registry report: block entity registration reads it (B1).
    std::fs::write(
        base.join("registries.json"),
        "{\"minecraft:block_entity_type\":{\"entries\":{}}}",
    )
    .unwrap();
    std::fs::write(base.join("horizon-resources.json"), "{}").unwrap();
    std::fs::write(base.join("block-behaviours.json"), r#"{"fluids":[]}"#).unwrap();
    std::env::set_current_dir(&here).unwrap();
    let mut sources = ModsState {
        native: std::sync::Arc::new(native),
        ..Default::default()
    };
    let enabled = std::collections::BTreeSet::from(["plain".to_owned()]);
    sources.select(&here, &enabled);
    let generated = content_root(&base, &sources).unwrap();
    assert_ne!(generated.prepared(), base);
    assert_eq!(
        horizon_mod_package::enabled::EnabledMods::read(generated.prepared())
            .unwrap()
            .server_ids()
            .collect::<Vec<_>>(),
        ["plain"],
    );
    let local = horizon_protocol::mod_list::local();
    let ids: Vec<_> = local.iter().map(|m| m.id.as_str()).collect();
    if mode.as_deref() == Some("compiled") {
        assert_eq!(ids, ["machine_sample", "plain"]);
        assert_eq!(local[0].version, "0.3.0");
    } else {
        assert_eq!(ids, ["plain"]);
    }
    // Out of the fixture: Windows won't remove a process's working directory.
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}

#[test]
#[ignore = "daily"]
fn a_shared_missing_jar_stops_native_load_and_refuses_each_content_mod_row() {
    const MODE: &str = "HORIZON_JAR_REFUSAL_TEST";
    if std::env::var_os(MODE).is_none() {
        // Native declarations, like the real startup, belong to one process.
        run_in_child(
            "game::mods::tests::a_shared_missing_jar_stops_native_load_and_refuses_each_content_mod_row",
            MODE,
        );
        return;
    }
    let f = Fixture::new("shared-jar-refusal");
    let jar =
        horizon_mod_package::manifest::JarRef::new("original".into(), "1".into(), "9".repeat(128))
            .unwrap();
    for id in ["machine_sample", "alpha", "beta", "gamma"] {
        let native = id == "machine_sample";
        let mut text = format!(
            "id='{id}'\nname='{id}'\nversion='0.3.0'\napi='0.2'\nside='both'\ncapabilities=['registries']\n"
        );
        if native {
            text.push_str(&format!(
                "[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
                "a".repeat(40),
                "b".repeat(40)
            ));
        }
        if id != "gamma" {
            text.push_str(&format!(
                "[[jar]]\nid='original'\nversion='1'\nsha512='{}'\n",
                jar.sha512()
            ));
        }
        let code: &[(&str, &[u8])] = if native {
            &[
                ("Cargo.toml", b"[package]\nname='example'\nversion='1'\n"),
                ("src/lib.rs", b"pub fn hooks() {}"),
            ]
        } else {
            &[]
        };
        std::fs::write(
            f.0.join(format!("{id}.hmod")),
            horizon_mod_package::Package::write_files(&text, code).unwrap(),
        )
        .unwrap();
    }
    let selected: Arc<[horizon_mod_package::selection::SelectedPackage]> =
        ["alpha", "beta", "gamma"]
            .into_iter()
            .map(|id| {
                let path = f.0.join(format!("{id}.hmod"));
                horizon_mod_package::selection::SelectedPackage {
                    package: horizon_mod_package::Package::read(&path).unwrap().into(),
                    path,
                }
            })
            .collect();
    let native = ModsState {
        native: Arc::new(f.runtime()),
        selected: selected.clone(),
        ..Default::default()
    };
    let base = f.0.join("vanilla");
    let store = f.0.join("jars");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("horizon-resources.json"), "{}").unwrap();
    let error = content_overlay(&base, &native, &store).err().unwrap();
    let missing = error.downcast_ref::<MissingJar>().unwrap();
    assert_eq!(missing.owners, ["machine_sample", "alpha", "beta"]);
    assert_eq!(missing.jar, jar);
    assert_eq!(missing.path, jar.cache_path(&store));
    assert!(!store.exists());

    let content = ModsState {
        selected,
        ..Default::default()
    };
    let overlay = content_overlay(&base, &content, &store).unwrap();
    assert_ne!(overlay.root.prepared(), base);
    assert_eq!(
        horizon_mod_package::enabled::EnabledMods::read(overlay.root.prepared())
            .unwrap()
            .server_ids()
            .collect::<Vec<_>>(),
        ["gamma"],
    );
    assert_eq!(
        overlay
            .mods
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["gamma"]
    );
    let mut rows: Vec<_> = ["alpha", "beta", "gamma"]
        .into_iter()
        .map(|id| Installed {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            problem: None,
            dev: false,
            native: None,
        })
        .collect();
    content.report_refusals(&mut rows);
    for row in &rows[..2] {
        let problem = row.problem.as_deref().unwrap();
        assert!(problem.contains("alpha, beta: original 1:"));
        assert!(problem.contains(&jar.cache_path(&store).display().to_string()));
    }
    assert!(rows[2].problem.is_none());
}

#[test]
fn the_crash_report_lists_the_embedded_native_mods() {
    let built = [
        BUILT[0],
        BuiltMod {
            id: "pipes",
            version: "2.0",
            side: mod_api::Side::Client,
        },
    ];
    assert_eq!(
        native_mods_detail(&built).as_deref(),
        Some("machine_sample 0.3.0, pipes 2.0")
    );
    assert_eq!(native_mods_detail(&[]), None);
}

#[test]
fn native_mods_installed_but_not_built_get_a_row_saying_so() {
    let f = Fixture::new("not-built");
    for id in ["veinminer", "zoom", "minimap", "machine_sample"] {
        hmod(&f.0, id);
    }
    std::fs::write(f.0.join("notes.txt"), "not a mod").unwrap();
    std::fs::write(f.0.join("broken.hmod"), "not a zip").unwrap();
    let list = |dir: &std::path::Path, built: &[BuiltMod], installed| {
        let mut mods = mod_list::ModList {
            installed,
            ..Default::default()
        };
        not_built(dir, built, &mut mods);
        mods
    };
    let mods = list(&f.0, &[], Vec::new());
    let rows = &mods.installed;
    let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["machine_sample", "minimap", "veinminer", "zoom"]);
    assert_eq!(rows[2].title, "The veinminer mod 0.3.0");
    assert_eq!(rows[2].description, "What veinminer does.");
    assert_eq!(rows[2].problem.as_deref(), Some(mod_list::NOT_BUILT));
    assert!(rows.iter().all(|r| r.native.is_none() && !r.dev));
    let info = &mods.info["veinminer"];
    assert_eq!(info.name, "The veinminer mod");
    assert_eq!(info.icon.as_deref(), Some(ICON));
    let listed = Installed {
        id: "minimap".into(),
        ..rows[0].clone()
    };
    let rows = list(&f.0, BUILT, vec![listed]).installed;
    let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["minimap", "veinminer", "zoom"]);
    assert!(
        list(&f.0.join("missing"), &[], Vec::new())
            .installed
            .is_empty()
    );
}

#[test]
fn the_start_menu_lists_the_native_mods_built_in_and_the_others() {
    let f = Fixture::new("menu-mods");
    hmod(&f.0, "machine_sample");
    let runtime = f.runtime();
    let dir = f.0.join(mod_list::NATIVE_DIR);
    std::fs::create_dir(&dir).unwrap();
    hmod(&dir, "machine_sample");
    hmod(&dir, "zoom");
    let mut mods = mod_list::ModList::default();
    crate::game::startup_menu::list_menu_mods(&mut mods, &f.0, &runtime);
    let rows: Vec<_> = (mods.installed.iter())
        .map(|row| (row.id.as_str(), row.problem.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            ("machine_sample", None),
            ("zoom", Some(mod_list::NOT_BUILT))
        ]
    );
    assert!(mods.is_on(0));
    assert!(mods.info.values().all(|i| i.icon.as_deref() == Some(ICON)));
}

#[test]
fn a_rejected_setting_is_visible_on_its_native_mods_page() {
    use mod_api::{Hooks, Registrar, SettingSpec};

    struct Settings;
    #[mod_api::__subscriptions]
    impl Hooks for Settings {
        fn register(&self, r: &mut dyn Registrar, cx: &RegistrationContext) {
            let _ = r.register_setting(SettingSpec::range(
                "speed",
                "sample.speed",
                0.0,
                1.0,
                0.0,
                0.5,
            ));
            r.register_setting(SettingSpec::toggle("on", "sample.on", true))
                .unwrap();
            cx.warn("sample.optional", &["other"]);
        }
    }
    let entries = [ModEntry::new("machine_sample", Box::new(Settings))];
    mod_platform::__private::part_tests::install_parts_fixture(&entries).unwrap();
    let f = Fixture::new("setting-warning");
    hmod(&f.0, "machine_sample");
    let runtime = f.runtime();
    let mut mods = mod_list::ModList::default();
    crate::game::startup_menu::list_menu_mods(&mut mods, &f.0, &runtime);

    assert!(mods.is_on(0));
    assert!(mod_api::__private::setting("machine_sample", "speed").is_none());
    assert!(mod_api::__private::setting("machine_sample", "on").is_some());
    assert_eq!(
        mods.info["machine_sample"].warnings,
        [
            (
                "horizon.mods.warning.setting.step".into(),
                vec!["speed".into()]
            ),
            ("sample.optional".into(), vec!["other".into()]),
        ]
    );
}

#[test]
fn a_potion_with_an_unknown_effect_is_refused() {
    use horizon_client::mod_content::ContentMod;
    let f = Fixture::new("unknown-potion-effect");
    std::fs::write(
        f.0.join("horizon-mod.toml"),
        "id = 'plain'\nname = 'plain'\nversion = '1.0'\napi = '0.2'\ncapabilities = ['registries']\n",
    )
    .unwrap();
    std::fs::create_dir_all(f.0.join("data/plain/horizon/potion")).unwrap();
    std::fs::write(
        f.0.join("data/plain/horizon/potion/odd.json"),
        r#"{"effects":[{"id":"minecraft:hasty","duration":1}]}"#,
    )
    .unwrap();
    let package = horizon_mod_package::Package::read(&f.0).unwrap();
    let plain = ContentMod {
        id: "plain".into(),
        content: horizon_mod_package::content::Content::read(&f.0, &package.manifest).unwrap(),
        jars: Vec::new(),
    };
    let e = register_potions(&[plain]).unwrap_err().to_string();
    assert!(
        e.contains("plain:odd") && e.contains("minecraft:hasty"),
        "{e}"
    );
}

/// A root with mods that declare no mob effects leaves the registry open for the first one
/// that does.
#[test]
fn a_root_without_mob_effects_does_not_freeze_the_registry() {
    use horizon_client::{brewing, mod_content::ContentMod};
    // Another test may have set the process-wide list already.
    if !brewing::mod_effects().is_empty() {
        return;
    }
    let f = Fixture::new("no-effects");
    std::fs::write(
        f.0.join("horizon-mod.toml"),
        "id = 'plain'\nname = 'plain'\nversion = '1.0'\napi = '0.2'\ncapabilities = ['registries']\n",
    )
    .unwrap();
    let package = horizon_mod_package::Package::read(&f.0).unwrap();
    let plain = ContentMod {
        id: "plain".into(),
        content: horizon_mod_package::content::Content::read(&f.0, &package.manifest).unwrap(),
        jars: Vec::new(),
    };
    register_mob_effects(f.0.as_path(), &[plain]).unwrap();
    // The list `potions::tests` registers, so it holds whichever test runs first.
    assert!(brewing::register_mod_effects([(
        "test:effect".to_owned(),
        0,
        brewing::Category::Neutral,
        None
    )]));
}

#[test]
fn mob_effect_attribute_modifier_validation_refuses_unknown_attribute_and_duplicates() {
    use horizon_mod_package::content::{EffectAttributeModifier, EffectCategory, MobEffect};
    let known: std::collections::HashSet<String> = [
        "minecraft:movement_speed".to_owned(),
        "minecraft:attack_damage".to_owned(),
    ]
    .into_iter()
    .collect();
    let make = |modifiers: Vec<EffectAttributeModifier>| MobEffect {
        id: "ruby:bind".to_owned(),
        category: EffectCategory::Harmful,
        color: 0x333333,
        sort_order: None,
        attribute_modifiers: modifiers,
    };

    let ok = make(vec![EffectAttributeModifier {
        attribute: "minecraft:movement_speed".to_owned(),
        id: "ruby:effect.bind".to_owned(),
        amount: -0.2,
        operation: "add_multiplied_total".to_owned(),
    }]);
    assert!(validate_mob_effect_modifiers(&[("ruby", &ok)], &known).is_ok());

    let unknown_attr = make(vec![EffectAttributeModifier {
        attribute: "minecraft:not_a_real_attribute".to_owned(),
        id: "ruby:effect.bind".to_owned(),
        amount: -0.2,
        operation: "add_multiplied_total".to_owned(),
    }]);
    let err = validate_mob_effect_modifiers(&[("ruby", &unknown_attr)], &known)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown attribute"), "{err}");

    let bad_op = make(vec![EffectAttributeModifier {
        attribute: "minecraft:movement_speed".to_owned(),
        id: "ruby:effect.bind".to_owned(),
        amount: -0.2,
        operation: "multiply_all".to_owned(),
    }]);
    let err = validate_mob_effect_modifiers(&[("ruby", &bad_op)], &known)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("unknown attribute modifier operation"),
        "{err}"
    );

    let dup_id = make(vec![
        EffectAttributeModifier {
            attribute: "minecraft:movement_speed".to_owned(),
            id: "ruby:effect.dup".to_owned(),
            amount: -0.2,
            operation: "add_multiplied_total".to_owned(),
        },
        EffectAttributeModifier {
            attribute: "minecraft:attack_damage".to_owned(),
            id: "ruby:effect.dup".to_owned(),
            amount: -1.0,
            operation: "add_value".to_owned(),
        },
    ]);
    let err = validate_mob_effect_modifiers(&[("ruby", &dup_id)], &known)
        .unwrap_err()
        .to_string();
    assert!(err.contains("duplicate attribute modifier id"), "{err}");
}
