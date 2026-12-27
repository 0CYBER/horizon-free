use super::*;

#[test]
fn a_folder_without_prepared_files_is_named_before_loading() {
    let root = std::env::temp_dir().join(format!("horizon-unprepared-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let unprepared = root.join(".local/horizon-client/26.3");
    let missing = missing_resources(&unprepared, None).expect("no manifest is reported");
    assert!(missing.contains("horizon-resources.json"), "{missing}");
    assert!(missing.contains("horizon-unprepared-"), "{missing}");
    assert!(missing.contains("horizon-prepare --prepare"), "{missing}");
    // No hook: no site, no launcher.
    assert!(!missing.contains("playhorizon"), "{missing}");
    assert!(!missing.contains("launcher"), "{missing}");
    let get = horizon_hooks::GetTheGame {
        address: "https://example.org/get",
        title: "",
        paragraphs: &[],
        button: "",
    };
    let missing = missing_resources(&unprepared, Some(get)).expect("no manifest is reported");
    assert!(
        missing.contains("launcher: download it at https://example.org/get"),
        "{missing}"
    );
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("horizon-resources.json"), "{}").unwrap();
    std::fs::write(root.join("registries.json"), "{}").unwrap();
    // The command report is optional at startup. The launcher repairs it when it can, while
    // LAN's command loader treats an absent report as no built-in command tree.
    assert_eq!(missing_resources(&root, None), None);

    std::fs::write(root.join("commands.json"), "").unwrap();
    let damaged = missing_resources(&root, None).expect("an empty command report is damaged");
    assert!(damaged.contains("commands.json"), "{damaged}");
    assert!(damaged.contains("horizon-prepare --prepare"), "{damaged}");
    std::fs::remove_file(root.join("commands.json")).unwrap();

    // Development checkouts keep the report in the data generator's output beside the prepared
    // folder. The same lookup is valid for a prepared folder copied from that checkout.
    let checkout = root.join("checkout");
    let prepared = checkout.join(".local/horizon-client/26.3");
    std::fs::create_dir_all(&prepared).unwrap();
    std::fs::write(prepared.join("horizon-resources.json"), "{}").unwrap();
    let reports = checkout.join(".local/datagen/out/reports");
    std::fs::create_dir_all(&reports).unwrap();
    std::fs::write(reports.join("registries.json"), "{}").unwrap();
    assert_eq!(missing_resources(&prepared, None), None);

    std::fs::remove_file(root.join("registries.json")).unwrap();
    let missing_report = missing_resources(&root, None).expect("a missing report is reported");
    assert!(
        missing_report.contains("registries.json is missing"),
        "{missing_report}"
    );
    assert!(
        missing_report.contains("horizon-prepare --prepare"),
        "{missing_report}"
    );
    std::fs::write(root.join("registries.json"), "{}").unwrap();

    // A killed export leaves an empty file behind; the error names it
    // instead of serde's "expected value at line 1 column 1".
    std::fs::write(root.join("gameplay-facts.json"), "").unwrap();
    let damaged = missing_resources(&root, None).expect("an empty prepared file is reported");
    assert!(damaged.contains("gameplay-facts.json"), "{damaged}");
    assert!(damaged.contains("damaged"), "{damaged}");
    std::fs::write(root.join("gameplay-facts.json"), "{}").unwrap();
    assert_eq!(missing_resources(&root, None), None);

    std::fs::write(root.join("horizon-resources.json"), " \n").unwrap();
    let damaged = missing_resources(&root, None).expect("an empty manifest is reported");
    assert!(damaged.contains("horizon-resources.json"), "{damaged}");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn worker_prepares_owned_models_and_inventory_before_handoff() {
    let root = std::env::temp_dir().join(format!("horizon-startup-cpu-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("entity-models.json"),
        r#"{
        "minecraft:end_crystal#main": {}, "minecraft:ender_dragon#main": {},
        "minecraft:arrow#main": {}, "minecraft:trident#main": {},
        "minecraft:armor_stand#main": {}, "minecraft:cushion#main": {},
        "minecraft:leash_knot#main": {}, "minecraft:wind_charge#main": {},
        "minecraft:shulker_bullet#main": {}, "minecraft:wither_skull#main": {},
        "minecraft:evoker_fangs#main": {}, "minecraft:standing_banner#main": {},
        "minecraft:standing_banner#flag": {}
    }"#,
    )
    .unwrap();
    std::fs::write(
        root.join("creative-tabs.json"),
        r#"[{
        "id":"minecraft:building_blocks", "items":["minecraft:stone"]
    }]"#,
    )
    .unwrap();
    let worker_root = root.clone();
    let prepared = std::thread::spawn(move || {
        GameCpuResources::load(
            &horizon_assets::resource_source::ResourceRoot::directory(worker_root),
            None,
        )
        .map_err(|error| error.to_string())
    })
    .join()
    .unwrap()
    .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(prepared.crystal_model.is_some());
    assert!(prepared.cushion_model.is_some());
    let models = &prepared.entity_models;
    assert!(models.leash_knot.is_some() && models.wind_charge.is_some());
    assert!(models.shulker_bullet.is_some() && models.wither_skull.is_some());
    assert!(models.evoker_fangs.is_some() && models.banner.is_some());
    assert!(prepared.dragon_model.is_some());
    assert!(prepared.arrow_model.is_some());
    assert!(prepared.trident_model.is_some());
    assert!(prepared.armor_stand_assets.main.is_some());
    assert_eq!(
        prepared.creative_screen.tabs[0].items[0].item.as_ref(),
        "minecraft:stone"
    );
    // No documents from the old generation remain available to reload.
    assert!(
        GameCpuResources::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            None
        )
        .is_err()
    );
}

#[test]
fn a_server_game_can_read_and_reuse_its_creative_catalog_on_demand() {
    let root = std::env::temp_dir().join(format!("horizon-region-catalog-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut prepared = GameCpuResources::load_for_game(
        &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        None,
        resource_loader::CatalogLoad::DeferredServer,
    )
    .unwrap();
    // No screen was opened during setup. A later mod query can still read the catalog.
    std::fs::write(
        root.join("creative-tabs.json"),
        r#"[{"id":"minecraft:building_blocks","items":["minecraft:stone"]}]"#,
    )
    .unwrap();
    assert_eq!(
        prepared.creative_screen.tabs[0].items[0].item.as_ref(),
        "minecraft:stone"
    );
    std::fs::remove_dir_all(&root).unwrap();
    prepared.creative_screen.invalidate_catalog();
    assert!(prepared.creative_screen.available());
}
