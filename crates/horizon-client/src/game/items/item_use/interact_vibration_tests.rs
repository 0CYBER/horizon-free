use super::*;

type RecordedEvent = (&'static str, [f64; 3], Option<horizon_client::mobs::Who>);
thread_local! {
    pub(in crate::game) static EVENTS: std::cell::RefCell<Vec<RecordedEvent>> = const { std::cell::RefCell::new(Vec::new()) };
    static RECORDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(in crate::game) fn record_event(
    event: &'static str,
    pos: [f64; 3],
    source: Option<horizon_client::mobs::Who>,
) {
    if RECORDING.get() {
        EVENTS.with(|events| events.borrow_mut().push((event, pos, source)));
    }
}

/// Runs `f` on a windowless game built from the prepared resources with
/// `held` in the main hand and returns the game events it posted;
/// `None` without the resources.
pub(in crate::game) fn with_game(held: &str, f: impl FnOnce(&mut Game<'_>)) -> Option<Vec<String>> {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES")?);
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(10.5, 64.0, -3.25),
        )
        .unwrap(),
    );
    *game.held_mut() = Some(ItemStack::new(held, 1));
    crate::game::dispense_fixture::start_recording();
    RECORDING.set(true);
    f(&mut game);
    RECORDING.set(false);
    Some(crate::game::dispense_fixture::stop_recording())
}

/// `LivingEntity.startUsingItem` ends with
/// `this.useItem.causeUseVibration(this, GameEvent.ITEM_INTERACT_START)`,
/// and `ItemStack.causeUseVibration` posts only when the stack's use effects
/// ask for interaction vibrations (the default). `stopUsingItem` posts the
/// finish the same way, which Horizon already did, so a use is a pair of
/// vibrations and an item that turns them off is neither.
#[test]
#[ignore = "daily"]
fn a_use_start_is_an_item_interact_start_vibration() {
    let bow = || ItemStack::new("minecraft:bow", 1);
    let Some(lines) = with_game("minecraft:bow", |game| {
        assert!(game.start_using_item(), "the bow's use starts");
        game.stop_using_item(&bow());
    }) else {
        return;
    };
    assert_eq!(
        lines,
        vec![
            "G 10,64,-4 minecraft:item_interact_start".to_owned(),
            "G 10,64,-4 minecraft:item_interact_finish".to_owned(),
        ]
    );
    // A spear's use effects set `interact_vibrations` false: no vibration.
    let spear = || ItemStack::new("minecraft:iron_spear", 1);
    let Some(lines) = with_game("minecraft:iron_spear", |game| {
        assert!(game.start_using_item(), "the spear's use starts");
        game.stop_using_item(&spear());
    }) else {
        return;
    };
    assert!(lines.is_empty(), "{lines:?}");
}

#[test]
#[ignore = "daily"]
fn cake_context_uses_can_eat_instead_of_raw_hunger() {
    use mod_api::{CanEatEvent, CanEatV2Event, CanEatWithPlayerEvent, Hooks, PlayerRef};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    struct Reverse {
        calls: Arc<AtomicUsize>,
        legacy_calls: Arc<AtomicUsize>,
        v2_calls: Arc<AtomicUsize>,
        seen: Arc<Mutex<Vec<(PlayerRef, Option<i32>)>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Reverse {
        fn can_eat_v2(
            &self,
            _host: &dyn mod_api::Host,
            event: &mut CanEatV2Event<'_>,
        ) -> Option<bool> {
            self.v2_calls.fetch_add(1, Ordering::Relaxed);
            assert!(
                event.stack.is_none(),
                "cake bites ask can_eat_v2 with no stack"
            );
            None
        }
        fn can_eat(&self, _host: &dyn mod_api::Host, _event: &mut CanEatEvent<'_>) -> Option<bool> {
            self.legacy_calls.fetch_add(1, Ordering::Relaxed);
            None
        }
        fn can_eat_with_player(
            &self,
            host: &dyn mod_api::Host,
            event: &mut CanEatWithPlayerEvent<'_>,
        ) -> Option<bool> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.seen
                .lock()
                .unwrap()
                .push((event.player, event.player.food(host).map(|f| f.level)));
            if let Some(stack) = event.stack {
                assert_eq!(stack.item().id(host), "minecraft:stick");
            }
            Some(!event.vanilla_can_eat)
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let legacy_calls = Arc::new(AtomicUsize::new(0));
    let v2_calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "cake-refusal",
        Box::new(Reverse {
            calls: calls.clone(),
            legacy_calls: legacy_calls.clone(),
            v2_calls: v2_calls.clone(),
            seen: seen.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game("minecraft:stick", |game| {
            // Without an open lifecycle epoch or resident player identity,
            // `can_eat` still fires (and defers here) but
            // `can_eat_with_player` is skipped, keeping vanilla's answer.
            game.creative = false;
            game.player.as_mut().unwrap().health.food.food = 10;
            assert!(game.can_eat(None, false));
            game.player.as_mut().unwrap().health.food.food = 20;
            assert!(!game.can_eat(None, false));
            assert_eq!(v2_calls.load(Ordering::Relaxed), 2);
            assert_eq!(legacy_calls.load(Ordering::Relaxed), 2);
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            assert!(seen.lock().unwrap().is_empty());

            game.native_lifecycle
                .begin_open(super::super::native_lifecycle::Authority::IntegratedServer);
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let host_eater = game.player(123).unwrap();

            let use_block = |game: &mut Game<'_>, name: &str| {
                let player = game.use_context();
                game.with_block_use_level(|b, level, ticks| {
                    let state = b.table.default_state(b.table.block_by_name(name).unwrap());
                    b.use_without_item(
                        level,
                        ticks,
                        state,
                        horizon_core::geometry::BlockHit {
                            block: horizon_core::position::BlockPos::new(0, 64, 0),
                            direction: horizon_core::geometry::Direction::Up,
                            location: horizon_core::geometry::Vec3::new(0.5, 65.0, 0.5),
                            inside: false,
                        },
                        player,
                    )
                })
            };
            game.creative = true;
            game.player.as_mut().unwrap().health.food.food = 12;
            use_block(game, "minecraft:stone");
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            assert_eq!(
                use_block(game, "minecraft:cake"),
                horizon_world::level::InteractionResult::Pass
            );
            assert_eq!(calls.load(Ordering::Relaxed), 1);
            *game.held_mut() = None;
            assert_eq!(
                use_block(game, "minecraft:candle_cake"),
                horizon_world::level::InteractionResult::Pass
            );
            assert_eq!(calls.load(Ordering::Relaxed), 2);
            game.creative = false;
            game.player.as_mut().unwrap().health.food.food = 20;
            assert_eq!(
                use_block(game, "minecraft:cake"),
                horizon_world::level::InteractionResult::Success
            );
            assert_eq!(calls.load(Ordering::Relaxed), 3);
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.with_level(|b, level, _| {
                let cake = b
                    .table
                    .default_state(b.table.block_by_name("minecraft:cake").unwrap());
                assert!(
                    horizon_world::level::LevelAccess::set_raw(
                        level,
                        horizon_core::position::BlockPos::new(0, 64, 0),
                        cake,
                    )
                    .is_some()
                );
            });
            let hit = super::super::Hit {
                pos: [0, 64, 0],
                face: [0, 1, 0],
                point: [0.5, 65.0, 0.5],
                inside: false,
            };
            let (result, _) = game.remote_block_template_hand(Hand::Main, &hit, None, true);
            assert_eq!(result, horizon_world::level::InteractionResult::Success);
            assert_eq!(
                calls.load(Ordering::Relaxed),
                4,
                "client dry-level path asks the hook"
            );
            assert_eq!(
                seen.lock().unwrap().as_slice(),
                &[
                    (host_eater, Some(12)),
                    (host_eater, Some(12)),
                    (host_eater, Some(20)),
                    (host_eater, Some(20)),
                ]
            );

            // Guest turn on the server names the acting guest, not the host.
            seen.lock().unwrap().clear();
            game.lan_acting_uuid = Some(456);
            game.lan_acting_entity = Some(31);
            game.player.as_mut().unwrap().health.food.food = 7;
            let guest_eater = game.player(456).unwrap();
            assert_ne!(guest_eater, host_eater);
            assert!(!game.can_eat(None, false));
            assert_eq!(seen.lock().unwrap().as_slice(), &[(guest_eater, Some(7))]);

            // A fake is not online by UUID, but its handle still reads the
            // food level of the body swapped in for its turn.
            seen.lock().unwrap().clear();
            game.lan_acting_fake = true;
            game.lan_acting_uuid = Some(789);
            game.lan_acting_entity = Some(42);
            game.player.as_mut().unwrap().health.food.food = 5;
            let fake_eater = mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), 42),
                789,
            );
            assert!(game.player(789).is_none());
            assert!(!game.can_eat(None, false));
            assert_eq!(seen.lock().unwrap().as_slice(), &[(fake_eater, Some(5))]);

            // Missing lifecycle epoch skips `can_eat_with_player` and keeps vanilla's answer.
            seen.lock().unwrap().clear();
            game.native_lifecycle = super::super::native_lifecycle::NativeLifecycle::default();
            assert!(game.can_eat(None, false));
            assert!(seen.lock().unwrap().is_empty());
        })
        .expect("HORIZON_TEST_RESOURCES must name prepared resources");

        // Client prediction path: `can_eat_with_player` skips before login /
        // without epoch, carries the logged-in local player and reads their
        // food level once logged in.
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            seen.lock().unwrap().clear();
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            game.creative = false;
            game.player.as_mut().unwrap().health.food.food = 14;
            assert!(game.can_eat(None, false));
            assert!(
                seen.lock().unwrap().is_empty(),
                "pre-login client skips can_eat_with_player"
            );

            let _server = crate::game::native_client_session::tests::logged_client(game);
            // Login removed the previous body. Even with an open epoch and
            // a known identity there is no eater until the new body arrives.
            assert!(game.can_eat(None, true));
            assert!(seen.lock().unwrap().is_empty());
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            game.player.as_mut().unwrap().health.food.food = 14;
            game.player.as_mut().unwrap().entity_id = 7;
            let local = game.local_player().unwrap();
            assert!(!game.can_eat(None, false));
            assert_eq!(seen.lock().unwrap().as_slice(), &[(local, Some(14))]);

            seen.lock().unwrap().clear();
            game.native_lifecycle = super::super::native_lifecycle::NativeLifecycle::default();
            assert!(game.can_eat(None, false));
            assert!(
                seen.lock().unwrap().is_empty(),
                "closed client lifecycle skips can_eat"
            );
        });
    });
}

#[test]
fn stack_use_effects_patch_controls_vibrations() {
    let mut rod = ItemStack::new("minecraft:fishing_rod", 1);
    assert!(interact_vibrations(&rod, Some(true)));
    rod.data_mut().set_loot_component(
        "minecraft:use_effects",
        &Some(
            horizon_core::json_nbt::json_to_tag(&serde_json::json!({"interact_vibrations": false}))
                .unwrap(),
        ),
    );
    assert!(!interact_vibrations(&rod, Some(true)));
    rod.data_mut().set_loot_component(
        "minecraft:use_effects",
        &Some(horizon_core::nbt::Tag::Compound(Default::default())),
    );
    assert!(interact_vibrations(&rod, Some(false)));
    rod.data_mut().set_other("minecraft:use_effects", None);
    rod.data_mut().set_other(
        "!minecraft:use_effects",
        Some(horizon_core::nbt::Tag::Compound(Default::default())),
    );
    assert!(!interact_vibrations(&rod, Some(true)));
}

/// `FishingRodItem.use` and the cast model's `FishingRodCast` take a
/// content mod's item copied from the rod (`ItemInfo::is`) as a rod: it
/// casts, is drawn cast while its hook is out, and reels in. Another item
/// is not a rod.
#[test]
#[ignore = "daily"]
fn a_content_mods_rod_casts_and_reels_in() {
    let Some(_) = with_game("minecraft:stick", |game| {
        // A world with a data pack has tables of its own, which take the mod's item.
        let dir = std::env::temp_dir().join(format!("horizon-content-rod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tags = dir.join("datapacks/rods/data/ruby/tags/item");
        std::fs::create_dir_all(&tags).unwrap();
        std::fs::write(
            dir.join("datapacks/rods/pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(
            tags.join("rods.json"),
            r#"{"values":["minecraft:fishing_rod"]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("datapacks.json"),
            r#"{"enabled":["file/rods"],"disabled":[]}"#,
        )
        .unwrap();
        game.world_root = dir.clone();
        let stack = game.reload_datapacks(false, &[]).unwrap();
        let root = game.options.resources.clone();
        game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;
        let items = std::sync::Arc::make_mut(
            &mut game
                .world_tables
                .as_mut()
                .and_then(std::sync::Arc::get_mut)
                .unwrap()
                .items,
        );
        let items = std::sync::Arc::make_mut(&mut items.items);
        let mut info = items["minecraft:fishing_rod"].clone();
        info.id = std::sync::Arc::from("ruby:rod");
        info.template = Some(std::sync::Arc::from("minecraft:fishing_rod"));
        assert!(
            super::super::remote::item_has_use(&info),
            "remote use accepts content rods"
        );
        items.insert(info.id.clone(), info);

        let items = std::sync::Arc::make_mut(
            &mut game
                .world_tables
                .as_mut()
                .and_then(std::sync::Arc::get_mut)
                .unwrap()
                .items,
        );
        let items = std::sync::Arc::make_mut(&mut items.items);
        let mut stick_info = items["minecraft:stick"].clone();
        stick_info.id = std::sync::Arc::from("ruby:stick");
        stick_info.template = Some(std::sync::Arc::from("minecraft:stick"));
        items.insert(stick_info.id.clone(), stick_info);
        let stick = ItemStack::new("ruby:stick", 1);
        assert!(!game.use_fishing_rod(&stick), "a content stick is no rod");
        assert!(game.hook.is_none());
        let rod = ItemStack::new("ruby:rod", 1);
        *game.held_mut() = Some(rod.clone());
        assert!(game.main_hand_rod());
        let used_before = game.stats.get("used", "ruby:rod");
        let vanilla_before = game.stats.get("used", "minecraft:fishing_rod");
        assert!(game.use_fishing_rod(&rod), "the mod's rod casts");
        assert_eq!(game.stats.get("used", "ruby:rod"), used_before + 1);
        assert_eq!(
            game.stats.get("used", "minecraft:fishing_rod"),
            vanilla_before
        );
        assert!(game.hook.is_some());
        assert_eq!(game.cast_rod(), Some(&rod), "drawn cast");
        game.tick_fishing();
        assert!(
            game.hook.is_some(),
            "the content rod keeps its hook when ticked"
        );
        assert!(game.use_fishing_rod(&rod), "and reels in");
        assert_eq!(game.stats.get("used", "ruby:rod"), used_before + 1);
        assert_eq!(
            game.stats.get("used", "minecraft:fishing_rod"),
            vanilla_before
        );
        assert!(game.hook.is_none());
        assert_eq!(game.cast_rod(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }) else {
        panic!("prepared resources failed to load")
    };
}

/// `BowItem.use` and `releaseUsing` take a content mod's item copied
/// from the bow (`ItemInfo::is`) as a bow: it draws (Bow animation,
/// 72000-tick use), shoots, and earns its own `used` statistic. Another
/// item is not a bow.
#[test]
#[ignore = "daily"]
fn a_content_mods_bow_draws_and_shoots() {
    let Some(_) = with_game("minecraft:bow", |game| {
        let dir = std::env::temp_dir().join(format!("horizon-content-bow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("datapacks/bows/data/ruby/tags/item")).unwrap();
        std::fs::write(
            dir.join("datapacks/bows/pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("datapacks/bows/data/ruby/tags/item/bows.json"),
            r#"{"values":["minecraft:bow"]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("datapacks.json"),
            r#"{"enabled":["file/bows"],"disabled":[]}"#,
        )
        .unwrap();
        game.world_root = dir.clone();
        let stack = game.reload_datapacks(false, &[]).unwrap();
        let root = game.options.resources.clone();
        game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;
        let items = std::sync::Arc::make_mut(
            &mut game
                .world_tables
                .as_mut()
                .and_then(std::sync::Arc::get_mut)
                .unwrap()
                .items,
        );
        let items = std::sync::Arc::make_mut(&mut items.items);
        let mut info = items["minecraft:bow"].clone();
        info.id = std::sync::Arc::from("ruby:electric_bow");
        info.template = Some(std::sync::Arc::from("minecraft:bow"));
        items.insert(info.id.clone(), info);
        let bow = ItemStack::new("ruby:electric_bow", 1);
        assert_eq!(game.item_use_animation(&bow), UseAnimation::Bow);
        assert_eq!(game.use_duration(&bow), 72_000);
        assert!(
            super::super::remote::item_has_use(game.items().get("ruby:electric_bow").unwrap()),
            "remote use accepts content bows"
        );
        *game.held_mut() = Some(bow.clone());
        game.creative = false;
        game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 4));
        let before = game.creatures.projectiles.len();
        let used_before = game.stats.get("used", "ruby:electric_bow");
        let vanilla_before = game.stats.get("used", "minecraft:bow");
        game.release_bow(&bow, 20);
        assert_eq!(
            game.creatures.projectiles.len(),
            before + 1,
            "the mod's bow shoots"
        );
        assert_eq!(game.stats.get("used", "ruby:electric_bow"), used_before + 1);
        assert_eq!(game.stats.get("used", "minecraft:bow"), vanilla_before);
        std::fs::remove_dir_all(&dir).unwrap();
    }) else {
        panic!("prepared resources failed to load")
    };
}

#[test]
#[ignore = "daily"]
fn fishing_cast_and_reel_post_player_vibrations() {
    use horizon_client::mobs::Who;
    let Some(_) = with_game("minecraft:fishing_rod", |game| {
        let rod = ItemStack::new("minecraft:fishing_rod", 1);
        EVENTS.with(|events| events.borrow_mut().clear());
        assert!(game.use_fishing_rod(&rod));
        assert!(game.use_fishing_rod(&rod));
        EVENTS.with(|events| {
            assert_eq!(
                *events.borrow(),
                vec![
                    (
                        "minecraft:item_interact_start",
                        [10.5, 64.0, -3.25],
                        Some(Who::Player)
                    ),
                    (
                        "minecraft:item_interact_finish",
                        [10.5, 64.0, -3.25],
                        Some(Who::Player)
                    ),
                ]
            );
        });
        let mut silent = rod.clone();
        silent.data_mut().set_loot_component(
            "minecraft:use_effects",
            &Some(
                horizon_core::json_nbt::json_to_tag(
                    &serde_json::json!({"interact_vibrations": false}),
                )
                .unwrap(),
            ),
        );
        *game.held_mut() = Some(silent.clone());
        EVENTS.with(|events| events.borrow_mut().clear());
        assert!(game.use_fishing_rod(&silent));
        assert!(game.use_fishing_rod(&silent));
        EVENTS.with(|events| assert!(events.borrow().is_empty()));
        *game.held_mut() = Some(rod.clone());
        assert!(game.use_fishing_rod(&rod));
        game.hook
            .as_mut()
            .unwrap()
            .move_to([10.5, 64.0, -3.25], true);
        let max = game
            .items()
            .get("minecraft:fishing_rod")
            .unwrap()
            .max_damage;
        game.held_mut().as_mut().unwrap().damage = max - 1;
        EVENTS.with(|events| events.borrow_mut().clear());
        assert!(game.use_fishing_rod(&rod));
        EVENTS.with(|events| assert!(events.borrow().is_empty(), "{:?}", *events.borrow()));
    }) else {
        panic!("prepared resources failed to load")
    };
}

#[test]
#[ignore = "daily"]
fn thrown_eye_posts_projectile_shoot_at_eye_from_player() {
    use horizon_client::mobs::Who;
    let Some(_) = with_game("minecraft:ender_eye", |game| {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let terrain = horizon_client::vanillagen::VanillaTerrain::new(
            horizon_client::vanillagen::TerrainResources {
                dir: &root.join("worldgen"),
                data: Some(&game.pack.data_changes),
                registry: &game.pack.assets.registry,
                biomes: &game.res.core.biomes,
                item_data: &game.res.core.item_data,
            },
            1234,
        )
        .unwrap();
        game.end.set_locator(Some(std::sync::Arc::new(terrain)));
        EVENTS.with(|events| events.borrow_mut().clear());
        assert!(
            game.use_ender_eye(&ItemStack::new("minecraft:ender_eye", 1), false)
                .unwrap()
        );
        EVENTS.with(|events| {
            let events = events.borrow();
            assert!(
                events.contains(&(
                    "minecraft:projectile_shoot",
                    [10.5, 64.0 + f64::from(1.8_f32) * 0.5, -3.25],
                    Some(Who::Player),
                )),
                "{events:?}"
            );
        });
    }) else {
        panic!("prepared resources failed to load")
    };
}
