use super::{OVERWORLD_CLOCK, WorldClock, collect_hub_clocks};
use std::collections::BTreeMap;

#[test]
#[ignore = "daily"]
fn synchronized_definitions_refresh_existing_enchantment_views() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();

    let dir = std::env::temp_dir().join(format!("horizon-h024-model-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks/model");
    let tags = pack.join("data/h024/tags/enchantment");
    std::fs::create_dir_all(&tags).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    std::fs::write(tags.join("empty.json"), r#"{"values":[]}"#).unwrap();
    std::fs::write(
        dir.join("datapacks.json"),
        r#"{"enabled":["file/model"],"disabled":[]}"#,
    )
    .unwrap();
    game.world_root = dir;
    let stack = game.reload_datapacks(false, &[]).unwrap();
    let root = game.options.resources.clone();
    game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;
    assert!(
        game.world_tables.is_some(),
        "the real active table container must be available"
    );
    let base = game.stations().enchantments.clone();
    assert!(base.get("minecraft:sharpness").is_some());
    // Same definition independently admitted by fresh Java. This is controlled
    // synchronized model input, NOT a world-pack or packet-delivery claim.
    let definition = serde_json::json!({"description":"H024 audit","supported_items":"minecraft:diamond_sword",
        "weight":1,"max_level":1,"min_cost":{"base":1,"per_level_above_first":0},
        "max_cost":{"base":1,"per_level_above_first":0},"anvil_cost":1,"slots":["mainhand"],"effects":{}});
    let synced = std::sync::Arc::new(
        base.with_entries([("h024:audit", &definition)])
            .unwrap()
            .unwrap(),
    );
    let tables = game
        .world_tables
        .as_mut()
        .and_then(std::sync::Arc::get_mut)
        .unwrap();
    std::sync::Arc::make_mut(&mut tables.stations).enchantments = synced.clone();
    std::sync::Arc::make_mut(&mut tables.items).enchantments = synced;
    assert!(
        game.active_enchantment_definitions()
            .get("h024:audit")
            .is_some(),
        "actual authority adopts the definition first"
    );
    // The pack's own tag stays beside one the registry already had.
    let tags = vec!["h024:empty".to_owned(), "h024:retained_tag".to_owned()];
    game.ui
        .registries
        .by_registry
        .entry("minecraft:enchantment".into())
        .or_default()
        .tags = tags.clone();
    let item_ids = game.ui.registries.ids("minecraft:item").to_vec();
    let effects = game.ui.registries.effects.clone();
    game.sync_function_registries();
    for phase in [0, 1] {
        if phase == 1 {
            game.build_registries();
        }
        let reg = &game.ui.registries;
        assert!(
            reg.ids("minecraft:enchantment")
                .contains(&"h024:audit".to_owned()),
            "active custom ID reaches actual Game sync/build snapshot"
        );
        assert!(
            reg.ids("minecraft:enchantment")
                .contains(&"minecraft:sharpness".to_owned())
        );
        assert!(
            !reg.ids("minecraft:enchantment")
                .contains(&"h024:missing".to_owned())
        );
        assert_eq!(
            reg.ids("minecraft:enchantment"),
            reg.enchantments.as_slice()
        );
        assert_eq!(reg.by_registry["minecraft:enchantment"].tags, tags);
        assert_eq!(reg.ids("minecraft:item"), item_ids);
        assert_eq!(reg.effects, effects);
    }
    let tables = game
        .world_tables
        .as_mut()
        .and_then(std::sync::Arc::get_mut)
        .unwrap();
    std::sync::Arc::make_mut(&mut tables.stations).enchantments = base.clone();
    std::sync::Arc::make_mut(&mut tables.items).enchantments = base;
    assert!(
        game.active_enchantment_definitions()
            .get("h024:audit")
            .is_none()
    );
    game.sync_function_registries();
    assert!(
        !game
            .ui
            .registries
            .ids("minecraft:enchantment")
            .contains(&"h024:audit".to_owned()),
        "refresh replaces rather than accumulating stale IDs"
    );
    assert_eq!(
        game.ui.registries.ids("minecraft:enchantment"),
        game.ui.registries.enchantments.as_slice()
    );
    assert_eq!(
        game.ui.registries.by_registry["minecraft:enchantment"].tags,
        tags
    );
}

#[test]
fn sync_hub_clocks_collects_every_clock_with_effective_rate() {
    let overworld = WorldClock {
        partial: 0.125,
        rate: 1.5,
        paused: false,
    };
    let end = WorldClock {
        partial: 0.61,
        rate: 0.75,
        paused: true,
    };
    let mut command_clocks = BTreeMap::new();
    command_clocks.insert(OVERWORLD_CLOCK.to_owned(), (1000, WorldClock::default()));
    command_clocks.insert(
        "custom:lunar".to_owned(),
        (
            777,
            WorldClock {
                partial: 0.53,
                rate: 2.5,
                paused: false,
            },
        ),
    );
    command_clocks.insert(
        "custom:active".to_owned(),
        (
            99,
            WorldClock {
                partial: 0.25,
                rate: 1.25,
                paused: false,
            },
        ),
    );
    let registered = vec![
        OVERWORLD_CLOCK.to_owned(),
        "minecraft:the_end".to_owned(),
        "custom:lunar".to_owned(),
        "custom:active".to_owned(),
        "custom:unmet".to_owned(),
    ];

    let synced = collect_hub_clocks(
        "custom:active",
        2400,
        500,
        overworld,
        end,
        &command_clocks,
        &registered,
        true,
    );
    assert_eq!(synced.overworld_day, Some(1000));
    assert_eq!(
        synced.level_clock,
        Some(("custom:active".to_owned(), 1.25, 0.25))
    );
    assert_eq!(synced.overworld_partial, 0.125);
    assert_eq!(synced.end_partial, 0.61);
    assert_eq!(synced.clocks[OVERWORLD_CLOCK], (1000, 0.125, 1.5));
    assert_eq!(synced.clocks["minecraft:the_end"], (500, 0.61, 0.0));
    assert_eq!(synced.clocks["custom:lunar"], (777, 0.53, 2.5));
    assert_eq!(synced.clocks["custom:active"], (2400, 0.25, 1.25));
    assert_eq!(synced.clocks["custom:unmet"], (0, 0.0, 1.0));

    // Turning off `advance_time` zeroes every effective rate while keeping totals and partials.
    let frozen = collect_hub_clocks(
        "minecraft:the_end",
        888,
        500,
        overworld,
        WorldClock {
            paused: false,
            ..end
        },
        &command_clocks,
        &registered,
        false,
    );
    assert_eq!(frozen.clocks[OVERWORLD_CLOCK], (1000, 0.125, 0.0));
    assert_eq!(frozen.clocks["minecraft:the_end"], (888, 0.61, 0.0));
    assert_eq!(frozen.clocks["custom:lunar"], (777, 0.53, 0.0));
    assert_eq!(frozen.clocks["custom:active"], (99, 0.25, 0.0));
}
