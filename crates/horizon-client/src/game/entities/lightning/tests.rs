use super::*;
use horizon_client::entities::ArmorStand;
use horizon_client::mobs::{Anim, Brain, Mob, MobType, Part};
use horizon_core::random::LegacyRandom;
use mod_api::{self, ServerHost};
use std::sync::Arc;

/// `LightningBolt.spawnFire` places nothing, and draws no extra sources,
/// unless `canSpreadFireAround` passes at the bolt (#11376).
#[test]
#[ignore = "daily"]
fn a_bolt_away_from_players_starts_no_fire() {
    use horizon_client::gamerules::Value;
    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let air = game.res.facts().air;
        game.world.set(8, 64, 8, stone).unwrap();
        let bolt = [8.5, 65.0, 8.5];
        // (radius, player's x): fires expected at the strike.
        for (radius, player_x, fires) in [
            (128, 12.5, true),
            (1, 12.5, false),
            (0, 8.5, false),
            (-1, 1000.0, true),
        ] {
            game.world.set(8, 65, 8, air).unwrap();
            game.ui
                .rules
                .set("fire_spread_radius_around_player", Value::Int(radius));
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    Vec3::new(player_x, 65.0, 8.5),
                )
                .unwrap(),
            );
            let random = game.world.random.clone();
            let mut bolt_random = EntityRandom::own(LegacyRandom::new(0));
            let set = game.bolt_fire(bolt, 4, &mut bolt_random);
            let burning = game.world.block(8, 65, 8) != air;
            assert_eq!((set > 0, burning), (fires, fires), "radius {radius}");
            if !fires {
                // Neither the bolt nor level RNG draws when fire is disallowed.
                assert_eq!(bolt_random.next_long(), LegacyRandom::new(0).next_long());
                let mut before = random;
                assert_eq!(game.world.random.next_long(), before.next_long());
            }
        }
    });
}

/// `LightningRodBlock.onLightningStrike` updates the neighbours of the block
/// in front of the rod whether or not redstone experiments are on (#14371):
/// a wire beside that block is strongly powered by the struck rod.
#[test]
#[ignore = "daily"]
fn a_struck_rod_updates_the_wire_beside_the_block_behind_it() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let registry = &game.pack.assets.registry.clone();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let wire = registry.default_state("minecraft:redstone_wire").unwrap();
    let mut rod = registry
        .state(registry.default_state("minecraft:lightning_rod").unwrap())
        .cloned()
        .unwrap();
    rod.properties.insert("facing".into(), "up".into());
    let rod = registry.id(&rod).unwrap();
    // The rod on stone at (8, 64, 8); wire on stone beside that block.
    game.world.set(8, 64, 8, stone).unwrap();
    game.world.set(9, 63, 8, stone).unwrap();
    game.world.set(9, 64, 8, wire).unwrap();
    game.world.set(8, 65, 8, rod).unwrap();
    assert!(
        !game
            .level
            .enabled_features
            .iter()
            .any(|feature| feature == "minecraft:redstone_experiments")
    );
    game.strike_rod([8.5, 66.0, 8.5]);
    let power = registry
        .state(game.world.block(9, 64, 8))
        .unwrap()
        .properties
        .get("power")
        .cloned();
    assert_eq!(power.as_deref(), Some("15"));
}

#[test]
fn viewer_box_reaches_15_around_and_down_and_21_up() {
    let bolt = [0.0, 64.0, 0.0];
    assert!(in_viewer_box(bolt, [15.0, 49.0, -15.0]));
    assert!(in_viewer_box(bolt, [0.0, 85.0, 0.0]));
    assert!(!in_viewer_box(bolt, [0.0, 85.5, 0.0]));
    assert!(!in_viewer_box(bolt, [0.0, 48.5, 0.0]));
    assert!(!in_viewer_box(bolt, [15.5, 64.0, 0.0]));
}

/// `findLightningTargetAround` picks among the living entities whose box
/// meets its search box, players included. A server has no player of its
/// own, so a player it serves, standing in the open beside the column,
/// must be a target, or natural lightning never strikes a player there.
/// A dead one, one under a roof, one whose box stays 4 blocks off and one
/// whose box stays more than 3 below the column's top are not; one whose
/// centre is outside but whose box reaches into the search box is.
#[test]
fn lightning_can_strike_the_players_a_server_serves() {
    use super::super::natural_spawning::LevelPlayer;
    let served = |x: f64, y: f64, alive: bool| {
        let position = Vec3::new(x, y, 0.5);
        LevelPlayer {
            uuid: 1,
            position,
            // A player's 0.6 x 1.8 box, so the test can tell a box from
            // its centre.
            bounds: Aabb::new(Vec3::new(x - 0.3, y, 0.2), Vec3::new(x + 0.3, y + 1.8, 0.8)),
            alive,
            creative: false,
            spectator: false,
        }
    };
    // The column at (0, 0) tops out at 64; a roof covers (1, 64, 0).
    let open = |p: [i32; 3]| p != [1, 64, 0];
    let search = lightning_search_box([0, 64, 0], 319);
    assert_eq!(
        players_to_strike([served(2.5, 64.0, true)], search, open),
        vec![[2, 64, 0]]
    );
    // 4.2 is more than 3 blocks from the column, but the player's box
    // starts at 3.9, inside `[x - 3, x + 4)`.
    assert_eq!(
        players_to_strike([served(4.2, 64.0, true)], search, open),
        vec![[4, 64, 0]]
    );
    let players = [
        served(2.5, 64.0, false),
        served(1.5, 64.0, true),
        served(4.5, 64.0, true),
        served(0.5, 58.0, true),
        served(-2.5, 61.0, true),
        // Feet below `top - 3`, but the box reaches up to 61.8, into
        // the search box.
        served(0.5, 60.0, true),
    ];
    assert_eq!(
        players_to_strike(players, search, open),
        vec![[-3, 61, 0], [0, 60, 0]]
    );
}

/// A stand is a `LivingEntity`: `findLightningTargetAround` includes it,
/// and its box decides, not its centre. Place one whose centre is 3.7
/// blocks from the column but whose box still reaches into the search
/// box; the bolt must land on the stand's block, not the column top.
#[test]
#[ignore = "daily"]
fn lightning_targets_an_armor_stand_by_its_box() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    // A one-block column at (8, 8) tops out at 64.
    game.world.set(8, 63, 8, stone).unwrap();
    game.armor_stands
        .push(ArmorStand::new(1, Vec3::new(11.7, 64.0, 8.5), 0.0));
    assert_eq!(game.lightning_target(8, 8), Some([11, 64, 8]));
}

#[test]
#[ignore = "daily"]
fn conversion_post_reads_original_and_lightning_outcome() {
    use mod_api::{
        EntityJoinLevelEvent, EquipmentSlot, Flow, Hooks, LivingConversionPostEvent,
        LivingConversionPreEvent,
    };
    use mod_platform::__private::install;
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    #[derive(Debug)]
    struct SeenConversion {
        old: Option<String>,
        outcome: Option<String>,
        weapon: Option<String>,
        mushrooms: usize,
    }
    struct Observer {
        seen: Arc<Mutex<Vec<SeenConversion>>>,
        pre: Arc<AtomicUsize>,
        cancel_cow: Arc<AtomicBool>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Observer {
        fn living_conversion_pre(
            &self,
            _: &mut dyn ServerHost,
            _: &mut LivingConversionPreEvent<'_>,
        ) -> Flow {
            self.pre.fetch_add(1, Ordering::SeqCst);
            Flow::Continue
        }
        fn entity_join_level(
            &self,
            _: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            if event.kind == "minecraft:cow" && self.cancel_cow.load(Ordering::SeqCst) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
        fn living_conversion_post(
            &self,
            host: &mut dyn ServerHost,
            event: &mut LivingConversionPostEvent<'_>,
        ) {
            let old = host
                .entity(event.entity)
                .and_then(|entity| entity.kind(host).map(|kind| kind.id(host)));
            let outcome = host.entity(event.converted);
            let weapon = outcome
                .and_then(|entity| host.living(entity))
                .and_then(|living| living.equipment(host, EquipmentSlot::MainHand))
                .map(|stack| {
                    mod_api::__private::item_key_id(stack.item())
                        .unwrap()
                        .to_string()
                });
            let mushrooms = host
                .level("minecraft:overworld")
                .and_then(|level| level.entities_in(host, [-10.0, 60.0, -10.0], [20.0, 70.0, 20.0]))
                .unwrap()
                .into_iter()
                .filter_map(|entity| host.item_entity(entity))
                .filter_map(|item| item.stack(host))
                .filter(|stack| {
                    mod_api::__private::item_key_id(stack.item())
                        .unwrap()
                        .ends_with("mushroom")
                })
                .count();
            self.seen.lock().unwrap().push(SeenConversion {
                old,
                outcome: outcome.and_then(|entity| entity.kind(host).map(|kind| kind.id(host))),
                weapon,
                mushrooms,
            });
        }
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let pre = Arc::new(AtomicUsize::new(0));
    let cancel_cow = Arc::new(AtomicBool::new(false));
    let mods: mod_api::Mods = Arc::from([mod_api::ModEntry::new(
        "lightning-observer",
        Box::new(Observer {
            seen: seen.clone(),
            pre: pre.clone(),
            cancel_cow: cancel_cow.clone(),
        }),
    )]);
    install(mods);
    super::super::native_entity_refs::tests::with_game(|game| {
        let piglin_type = game
            .res
            .mob_types()
            .get("minecraft:piglin")
            .unwrap()
            .clone();
        game.next_entity += 1;
        let mut old = Mob::new(
            game.next_entity,
            piglin_type,
            Vec3::new(100.0, 64.0, 100.0),
            0.0,
        );
        old.removed = true; // The tick loop has already taken this mob out.
        let converted = game
            .convert_to(
                &old,
                "minecraft:zombified_piglin",
                horizon_client::mobs::conversion::Params::KEEP_ALL,
                false,
                |_, _| {},
            )
            .unwrap();
        assert!(game.entity(old.id).is_none());
        assert!(
            game.mobs
                .iter()
                .find(|mob| mob.id == converted)
                .unwrap()
                .has_effect("minecraft:nausea")
        );

        let pig_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.next_entity += 1;
        let pig_id = game.next_entity;
        game.mobs.push(Mob::new(
            pig_id,
            pig_type.clone(),
            Vec3::new(0.0, 64.0, 0.0),
            0.0,
        ));
        game.ui.difficulty = 2;
        let mut bolt = Bolt {
            id: 0,
            uuid: None,
            at: [0.0, 64.0, 0.0],
            life: 0,
            flashes: 0,
            seed: 0,
            random: EntityRandom::own(LegacyRandom::new(0)),
            visual_only: false,
            converted: Vec::new(),
            hit: Vec::new(),
            hit_items: Vec::new(),
            spared: Vec::new(),
            fires: 0,
            cause: None,
        };
        game.thunder_hit(&mut bolt);
        assert!(game.entity(pig_id).is_none());
        let mushroom_type = game
            .res
            .mob_types()
            .get("minecraft:mooshroom")
            .unwrap()
            .clone();
        for (x, player) in [(5, true), (10, false)] {
            game.next_entity += 1;
            let id = game.next_entity;
            game.mobs.push(Mob::new(
                id,
                mushroom_type.clone(),
                Vec3::new(f64::from(x) + 0.5, 64.0, 0.5),
                0.0,
            ));
            if player {
                game.inventory[game.selected] =
                    Some(horizon_client::items::ItemStack::new("minecraft:shears", 1));
                assert!(
                    game.interact_mob(Some(super::super::InteractTarget {
                        id: id as i32,
                        location: [0.0; 3]
                    }))
                    .unwrap()
                );
            } else {
                assert!(game.shear_entity((x, 64, 0)).unwrap());
            }
        }
        assert_eq!(pre.load(Ordering::SeqCst), 4);
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 4);
            assert_eq!(seen[2].mushrooms, 5);
            assert_eq!(seen[3].mushrooms, 10);
        }
        cancel_cow.store(true, Ordering::SeqCst);
        game.next_entity += 1;
        let old_id = game.next_entity;
        let old = Mob::new(old_id, mushroom_type, Vec3::new(15.0, 64.0, 0.0), 0.0);
        game.mobs.push(old.clone());
        game.next_entity += 1;
        let rider_id = game.next_entity;
        let mut rider = Mob::new(rider_id, pig_type, Vec3::new(15.0, 64.0, 0.0), 0.0);
        rider.extra.mount = Some(old_id);
        game.mobs.push(rider);
        assert!(
            game.convert_to(
                &old,
                "minecraft:cow",
                horizon_client::mobs::conversion::Params::KEEP_ALL,
                false,
                |_, _| {}
            )
            .is_none()
        );
        assert_eq!(
            game.mobs
                .iter()
                .find(|m| m.id == rider_id)
                .unwrap()
                .extra
                .mount,
            Some(old_id)
        );
        assert!(!game.mobs.iter().find(|m| m.id == old_id).unwrap().removed);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[0].old.as_deref(), Some("minecraft:piglin"));
        assert_eq!(
            seen[0].outcome.as_deref(),
            Some("minecraft:zombified_piglin")
        );
        assert_eq!(seen[1].old.as_deref(), Some("minecraft:pig"));
        assert_eq!(
            seen[1].outcome.as_deref(),
            Some("minecraft:zombified_piglin")
        );
        assert!(matches!(
            seen[1].weapon.as_deref(),
            Some("minecraft:golden_sword" | "minecraft:golden_spear")
        ));
    });
}

/// `ServerLevel.tickThunder` picks its strike column from `Level.randValue`
/// (`Ticks::block_random_pos`), using bits `2..=5` for X and `10..=13` for Z
/// rather than drawing from `Level.random`.
#[test]
fn thunder_strike_column_uses_block_random_pos_lcg_bits() {
    let mut ticks = Ticks::new(12345);
    let mut expected_lcg = 12345i32;
    for (cx, cz) in [(0, 0), (-3, 5), (12, -8)] {
        expected_lcg = expected_lcg.wrapping_mul(3).wrapping_add(1_013_904_223);
        let r = expected_lcg >> 2;
        let expected = (cx * 16 + (r & 15), cz * 16 + ((r >> 8) & 15));
        assert_eq!(thunder_strike_column(&mut ticks, cx, cz), expected);
    }
}

/// #11375: the thunder rolls draw from the spawning pass's level random
/// in chunk order (one roll per chunk, a strike column from the
/// `randValue` LCG only on a hit), never from the world's own stream.
#[test]
#[ignore = "daily"]
fn thunder_rolls_draw_from_the_pass_random_in_chunk_order() {
    use horizon_core::random::LevelRandom;
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    // A seed whose first roll hits (0 of 100000) and second misses.
    let mut seed = 0;
    loop {
        let mut probe = LevelRandom::for_level(LegacyRandom::new(seed));
        if probe.next_int_bound(100_000) == Ok(0) && probe.next_int_bound(100_000) != Ok(0) {
            break;
        }
        seed += 1;
    }
    let mut reference = LevelRandom::for_level(LegacyRandom::new(seed));
    assert_eq!(reference.next_int_bound(100_000), Ok(0));
    assert_ne!(reference.next_int_bound(100_000), Ok(0));
    game.world.random = LevelRandom::for_level(LegacyRandom::new(seed));
    let before = game.block_ticks.random_tick_value;
    game.thunder_pass(&[(0, 0), (1, 0)]);
    assert_eq!(
        game.block_ticks.random_tick_value,
        before.wrapping_mul(3).wrapping_add(1_013_904_223),
        "one strike column drawn, for the hit chunk only"
    );
    assert_eq!(
        game.world.random.next_int_bound(1 << 30),
        reference.next_int_bound(1 << 30),
        "the level random advanced by exactly the two rolls"
    );
}

/// #11375 follow-up: a weather bolt spawned by the pass ticks in the
/// same server tick (life 2 -> 1: sound and fire), not the next one,
/// as it did when `tickThunder` ran just before the bolt ticks.
#[test]
#[ignore = "daily"]
fn a_weather_bolt_ticks_in_the_tick_it_spawned() {
    use horizon_core::random::LevelRandom;
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let mut seed = 0;
    loop {
        let mut probe = LevelRandom::for_level(LegacyRandom::new(seed));
        if probe.next_int_bound(100_000) == Ok(0) {
            break;
        }
        seed += 1;
    }
    game.world.random = LevelRandom::for_level(LegacyRandom::new(seed));
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    for x in 0..16 {
        for z in 0..16 {
            game.world.set(x, 63, z, stone).unwrap();
        }
    }
    game.world.weather = horizon_client::world::Weather {
        clear_time: 0,
        rain_time: 6000,
        thunder_time: 6000,
        raining: true,
        thundering: true,
        rain_level: (1.0, 1.0),
        thunder_level: (1.0, 1.0),
    };
    // `is_raining_at` needs the worldgen features installed and a rain
    // biome under the strike column, as in the rain tests' fixture.
    game.install_live_features();
    let plains = u32::from(game.res.biomes().id("minecraft:plains"));
    let chunk = Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap());
    for section in &mut chunk.sections {
        let section = Arc::make_mut(section);
        for i in 0..64 {
            section.biomes.set(i, plains);
        }
    }
    game.thunder_pass(&[(0, 0)]);
    assert_eq!(game.bolts.len(), 1, "the hit roll spawned a weather bolt");
    assert_eq!(
        game.bolts[0].life, 1,
        "the bolt already took its first tick in the spawning tick"
    );
}
/// `Pig.thunderHit`: striking a pig with lightning converts it to a zombified
/// piglin while preserving age (#7510).
#[test]
fn a_baby_pig_hit_by_lightning_becomes_a_baby_zombified_piglin() {
    let make_pig = |baby: bool| {
        let kind = Arc::new(MobType {
            shadow: None,
            id: "minecraft:pig".into(),
            species: Species::Pig,
            width: 0.9,
            height: 0.9,
            eye_height: 0.85,
            category: "creature".into(),
            max_health: 10.0,
            speed: 0.25,
            flying_speed: 0.02,
            attack_damage: 0.0,
            attack_knockback: 0.0,
            follow_range: 16.0,
            step_height: 0.6,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            spawn_reinforcements: 0.0,
            attributes: Default::default(),
            item_stack_limits: Default::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            always_baby: false,
            experience_multiplier: 1.0,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 80,
            flags: Default::default(),
            model: Arc::new(Part {
                name: "root".into(),
                pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                polygons: Vec::new(),
                children: Vec::new(),
            }),
            layers: Default::default(),
            texture: String::new(),
            brain: Brain::Passive,
            anim: Anim::Quadruped,
            sounds: ["", "", ""],
            sound_overrides: Default::default(),
            food: Default::default(),
            tempt: Default::default(),
            passenger_attachments: Vec::new(),
        });
        let mut pig = Mob::new(1, kind, Vec3::ZERO, 45.0);
        if baby {
            pig.extra.age = -24000;
        }
        pig
    };

    let adult_pig = make_pig(false);
    assert!(!adult_pig.is_baby());
    let baby_pig = make_pig(true);
    assert!(baby_pig.is_baby());
    let mut kind = (*adult_pig.kind).clone();
    kind.species = Species::ZombifiedPiglin;
    kind.id = "minecraft:zombified_piglin".into();
    let params = horizon_client::mobs::conversion::Params {
        keep_equipment: false,
        preserve_can_pick_up_loot: true,
    };
    for (pig, baby) in [(&adult_pig, false), (&baby_pig, true)] {
        let mut zombified = Mob::new(2, Arc::new(kind.clone()), Vec3::ZERO, 0.0);
        let mut pig = pig.clone();
        horizon_client::mobs::conversion::single(&pig, &mut zombified, params);
        horizon_client::mobs::conversion::pig_thunder_hit(&mut pig, &mut zombified);
        assert_eq!(zombified.is_baby(), baby);
        assert_eq!(zombified.yaw, 45.0);
        assert!(zombified.persistent);
    }
}

/// Spares the entity whose id it holds, and logs each (entity, bolt) asked.
struct Spare(u32, Arc<std::sync::Mutex<Vec<(u32, u32)>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Spare {
    fn entity_struck_by_lightning(
        &self,
        _: &mut dyn ServerHost,
        e: &mut mod_api::EntityStruckByLightningEvent,
    ) -> mod_api::Flow {
        self.1.lock().unwrap().push((e.entity.id(), e.bolt.id()));
        if e.entity.id() == self.0 {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
}

/// `EntityStruckByLightningEvent`: each struck pig is asked with the bolt;
/// the spared one stays a pig, the other becomes a zombified piglin, and
/// both still count as hit.
#[test]
#[ignore = "daily"]
fn a_mod_spares_one_pig_from_the_bolt() {
    let heard = Arc::default();
    let (spared, struck) = (900, 901);
    let mods = vec![mod_api::ModEntry::new(
        "spare",
        Box::new(Spare(spared, Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.ui.difficulty = 2;
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            for (id, x) in [(spared, 0.0), (struck, 1.0)] {
                game.mobs
                    .push(Mob::new(id, pig.clone(), Vec3::new(x, 64.0, 0.0), 0.0));
            }
            let mut bolt = Bolt {
                id: 77,
                uuid: None,
                at: [0.5, 64.0, 0.5],
                life: 0,
                flashes: 0,
                seed: 0,
                random: EntityRandom::own(LegacyRandom::new(0)),
                visual_only: false,
                converted: Vec::new(),
                hit: Vec::new(),
                hit_items: Vec::new(),
                spared: Vec::new(),
                fires: 0,
                cause: None,
            };
            game.thunder_hit(&mut bolt);
            let kind = |game: &Game<'_>, id| {
                game.mobs
                    .iter()
                    .find(|m| m.id == id && !m.removed)
                    .map(|m| m.species())
            };
            assert_eq!(kind(game, spared), Some(Species::Pig));
            assert_eq!(kind(game, struck), None, "converted");
            let spared_pig = game
                .mobs
                .iter()
                .find(|m| m.id == spared && !m.removed)
                .unwrap();
            assert!(spared_pig.fire_ticks <= 0, "no fire");
            let mut heard = heard.lock().unwrap().clone();
            heard.sort();
            assert_eq!(heard, [(spared, 77), (struck, 77)]);
            bolt.hit.sort();
            assert_eq!(bolt.hit, [spared, struck]);
        });
    });
}
