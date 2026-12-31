use super::*;

#[test]
#[ignore = "daily"]
fn helmet_wear_reports_the_old_stack_and_the_unclamped_damage() {
    const ID: &str = "testmod:wear";
    let scratch = std::env::temp_dir().join(format!("helmet-wear-{}", std::process::id()));
    let dir = scratch.join("data/testmod/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    // An iron helmet has 165 points. At 164, a hit of 8 takes 2: damage 166, one past the
    // maximum, so durability -1, and a delta of -2 from the damage the stack had.
    std::fs::write(
        dir.join("wear.json"),
        r#"{
        "criteria": {
            "worn": {
                "trigger": "minecraft:item_durability_changed",
                "conditions": {
                    "durability": {"min": -1, "max": -1},
                    "delta": {"min": -2, "max": -2}
                }
            }
        },
        "requirements": [["worn"]]
    }"#,
    )
    .unwrap();
    super::super::native_entity_refs::tests::with_game(|game| {
        game.adv.tree = Arc::new(Tree::load(&scratch.join("data")));
        let origin = horizon_core::geometry::Vec3::ZERO;
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, origin).unwrap());
        let mut helmet = ItemStack::new("minecraft:iron_helmet", 1);
        helmet.damage = 164;
        game.armor[0] = Some(helmet);
        let source = horizon_client::health::NO_ATTACK.player_source("minecraft:falling_anvil", 0);
        game.hurt_helmet(&source, 8.0);
        assert_eq!(game.armor[0], None);
        assert!(game.adv.progress.has(ID, "worn"));
    });
    std::fs::remove_dir_all(scratch).unwrap();
}

/// `AdvancementRewards.grant` with a full inventory: the remainder
/// leaves by `player.drop(rest, false)` (main-hand swing, from the
/// eyes along the view over `eyeY - 0.3`, the player's own random),
/// then `setNoPickUpDelay` and `setTarget(player.getUUID())`.
#[test]
#[ignore = "daily"]
fn reward_loot_remainder_drops_targeted_at_the_eyes_with_view_motion() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let at = Vec3::new(8.5, 64.0, 8.5);
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
        game.yaw = 90.0;
        game.pitch = 0.0;
        for slot in &mut game.inventory {
            *slot = Some(ItemStack::new("minecraft:stone", 64));
        }
        game.offhand = Some(ItemStack::new("minecraft:stone", 64));
        let uuid = game.acting_player_uuid();
        let eye = game.eye_position().unwrap();
        let mut random = game.player.as_ref().unwrap().random.clone();
        let velocity =
            horizon_client::entities::drop_motion(&mut random, game.yaw, game.pitch, false);
        let before = game.dropped.len();
        let advancement = adv::Advancement {
            id: "test:reward_loot".to_owned(),
            parent: None,
            display: None,
            criteria: vec![],
            requirements: vec![],
            rewards: adv::Rewards {
                loot: vec!["minecraft:gameplay/cat_morning_gift".to_owned()],
                ..adv::Rewards::default()
            },
        };
        game.grant_rewards(&advancement);
        assert_eq!(game.dropped.len(), before + 1, "the remainder drops");
        let item = game.dropped.iter().last().unwrap();
        assert_eq!(item.target, Some(uuid), "only the rewarded player");
        assert_eq!(item.pickup_delay, 0, "setNoPickUpDelay");
        assert_eq!(
            [item.position.x, item.position.y, item.position.z],
            [eye[0], eye[1] - f64::from(0.3f32), eye[2]],
            "eyeY - 0.3"
        );
        assert_eq!(
            [item.velocity.x, item.velocity.y, item.velocity.z],
            velocity,
            "the view motion from the player's random"
        );
    });
}

#[test]
#[ignore = "daily"]
fn toast_admission_cancels_edits_and_preserves_queue_behavior() {
    use mod_api::{ClientHost, Flow, Hooks, ModEntry, ToastAddEvent, ToastKind};
    struct Listener;
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn toast_add(&self, _: &dyn ClientHost, event: &mut ToastAddEvent<'_>) -> Flow {
            match event.description.as_ref().map(|text| &text.content) {
                Some(mod_api::text::TextContent::Literal(value)) if value == "cancel" => {
                    Flow::Cancel
                }
                Some(mod_api::text::TextContent::Literal(value)) if value == "edit" => {
                    *event.title = mod_api::Text::literal("replacement");
                    event.title.style.color = Some("#123456".into());
                    *event.description = Some(mod_api::Text::literal("changed"));
                    Flow::Continue
                }
                _ => Flow::Continue,
            }
        }
    }
    let mods: mod_api::Mods = vec![ModEntry::new("toasts", Box::new(Listener))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.execution_role = super::super::execution_role::ExecutionRole::Client;
            game.adv.toasts.clear();
            let advancement = |name: &str| Toast {
                icon: ItemStack::new("minecraft:stone", 1),
                frame: Frame::Challenge,
                title: Text::translate("advancements.toast.challenge", &[]),
                description: Some(Text::literal(name)),
                slide: Slide::default(),
                slot: None,
                recipes: vec![],
                changed: false,
                last_changed: 0,
            };
            game.add_advancement_toast(advancement("cancel"));
            assert!(game.adv.toasts.is_empty());
            game.add_advancement_toast(advancement("untouched"));
            let original = &game.adv.toasts[0];
            assert_eq!(
                original.title.component(),
                serde_json::json!({"translate": "advancements.toast.challenge"})
            );
            assert_eq!(original.description.as_ref().unwrap().plain(), "untouched");
            assert_eq!(original.icon, ItemStack::new("minecraft:stone", 1));
            assert!(original.slot.is_none());
            assert!(
                original.slide.origin.is_none(),
                "not animated before admission"
            );
            game.add_advancement_toast(advancement("edit"));
            let edited = &game.adv.toasts[1];
            assert_eq!(edited.title.plain(), "replacement");
            assert_eq!(edited.title.component()["color"], "#123456");
            assert_eq!(edited.description.as_ref().unwrap().plain(), "changed");
            assert_eq!(edited.frame, Frame::Challenge);
            for kind in [
                ToastKind::Recipe,
                ToastKind::Tutorial,
                ToastKind::System,
                ToastKind::Other,
            ] {
                let mut title = Text::literal("title");
                let mut description = Some(Text::literal("cancel"));
                assert!(!game.add_toast(kind, &mut title, &mut description));
            }
            let mut system = horizon_client::toasts::SystemToast::new("system".into(), None);
            system.message = Some(Text::literal("edit"));
            let system = game.add_system_toast(system).unwrap();
            assert_eq!(system.title.plain(), "replacement");
            assert_eq!(system.message.unwrap().plain(), "changed");
            for role in [
                super::super::execution_role::ExecutionRole::IntegratedServer,
                super::super::execution_role::ExecutionRole::DedicatedServer,
            ] {
                game.options.execution_role = role;
                let mut title = Text::literal("server");
                let mut description = Some(Text::literal("edit"));
                assert!(!game.add_toast(ToastKind::Advancement, &mut title, &mut description));
                assert_eq!(title.plain(), "server", "server must not invoke listener");
                assert_eq!(description.unwrap().plain(), "edit");
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn mob_name_components_read_live_text_without_saved_nbt() {
    use crate::game::commands::Target;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    let kind = game.res.mob_types()["minecraft:pig"].clone();
    game.mobs.push(horizon_client::mobs::Mob::new(
        12500,
        kind,
        Vec3::new(4.5, 200.0, 4.5),
        0.0,
    ));
    let matches = |game: &Game<'_>, key: &str, want: Value| {
        let view = game.entity_view_of(Target::Mob(12500));
        assert_eq!(view.kind, "minecraft:pig");
        assert!(view.nbt.is_none());
        let mut predicate = serde_json::Map::new();
        predicate.insert(
            key.into(),
            serde_json::json!({"minecraft:custom_name": want}),
        );
        adv::entity(
            &Value::Object(predicate),
            &view,
            &View(game),
            [4.5, 200.0, 4.5],
        )
    };
    for key in ["components", "minecraft:components"] {
        assert!(!matches(&game, key, serde_json::json!("Bob")));
    }
    for (name, unequal) in [
        (serde_json::json!("Bob"), serde_json::json!("minecraft:Bob")),
        (serde_json::json!("minecraft:Bob"), serde_json::json!("Bob")),
        (
            serde_json::json!({"text": "Bob", "color": "red", "bold": true}),
            serde_json::json!("Bob"),
        ),
        (
            serde_json::json!({"text": "B", "extra": [{"text": "ob"}]}),
            serde_json::json!("Bob"),
        ),
    ] {
        let text = horizon_client::scoreboard::comp_text(&name);
        game.mobs[0].custom_name = Some(text.plain());
        game.mobs[0].custom_name_text = Some(text);
        for key in ["components", "minecraft:components"] {
            assert!(matches(&game, key, name.clone()), "{key}: {name}");
            assert!(!matches(&game, key, unequal.clone()), "{key}: {unequal}");
        }
    }
    // A mod can set the plain name without storing a styled component.
    game.mobs[0].custom_name = Some("Bob".to_owned());
    game.mobs[0].custom_name_text = None;
    for key in ["components", "minecraft:components"] {
        assert!(matches(&game, key, serde_json::json!("Bob")));
        assert!(!matches(&game, key, serde_json::json!("minecraft:Bob")));
    }
    game.mobs[0].custom_name = None;
    game.mobs[0].custom_name_text = None;
    for key in ["components", "minecraft:components"] {
        assert!(!matches(&game, key, serde_json::json!("Bob")));
    }
}

/// `Sheep.get`, `Wolf.get`, `Villager.get`: `components` reads a mob's colour, sound variant
/// and villager type.
#[test]
#[ignore = "daily"]
fn mob_components_read_colours_sounds_and_types() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    for (kind, data, id, value, other) in [
        ("sheep", "Color:14b", "sheep/color", "red", "white"),
        ("wolf", "CollarColor:11b", "wolf/collar", "blue", "red"),
        (
            "pig",
            r#"sound_variant:"minecraft:big""#,
            "pig/sound_variant",
            "minecraft:big",
            "minecraft:mini",
        ),
        (
            "villager",
            r#"VillagerData:{type:"minecraft:desert",profession:"minecraft:farmer",level:2}"#,
            "villager/variant",
            "desert",
            "snow",
        ),
    ] {
        let summon = format!("summon {kind} 4.5 200 4.5 {{NoAI:1b,NoGravity:1b,{data}}}");
        assert!(game.run_command(&summon), "{summon}");
        let mob = game.mobs.last().unwrap().id;
        let view = game.entity_view_of(crate::game::commands::Target::Mob(mob));
        for (value, holds) in [(value, true), (other, false)] {
            let mut wanted = serde_json::Map::new();
            wanted.insert(format!("minecraft:{id}"), value.into());
            let predicate = serde_json::json!({"components": wanted});
            let found = adv::entity(&predicate, &view, &View(&game), view.position);
            assert_eq!(found, holds, "{predicate}");
        }
    }
}

#[test]
#[ignore = "daily"]
fn mob_predicate_view_reads_active_effect_instances() {
    use crate::game::commands::Target;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    let kind = game.res.mob_types()["minecraft:zombie"].clone();
    let actor = |id| {
        let mut mob =
            horizon_client::mobs::Mob::new(id, kind.clone(), Vec3::new(4.5, 200.0, 4.5), 0.0);
        mob.no_ai = true;
        mob.no_gravity = true;
        mob
    };
    game.mobs.push(actor(32300));
    let matches = |game: &Game<'_>, id, effects: Value| {
        let view = game.entity_view_of(Target::Mob(id));
        assert_eq!(view.kind, "minecraft:zombie");
        adv::entity(
            &serde_json::json!({"minecraft:effects": effects}),
            &view,
            &View(game),
            [4.5, 200.0, 4.5],
        )
    };
    let speed_two = serde_json::json!({"minecraft:speed": {"amplifier": 2}});
    assert!(!matches(&game, 32300, speed_two.clone()));
    game.mobs[0].add_effect_with("minecraft:speed", -1, 2, false, false);
    let mut expected = horizon_client::mobs::StoredEffect::new("minecraft:speed", -1, 2);
    expected.show_icon = false;
    assert_eq!(game.mobs[0].extra.effects, vec![expected]);
    assert_eq!(
        game.entity_view_of(Target::Mob(32300)).effects,
        vec![adv::EffectView {
            id: "minecraft:speed".into(),
            amplifier: 2,
            duration: -1,
            ambient: false,
            visible: false,
        }]
    );
    assert!(matches(&game, 32300, speed_two));
    assert!(!matches(
        &game,
        32300,
        serde_json::json!({"minecraft:speed": {"amplifier": 5}})
    ));
    game.mobs[0].add_effect("minecraft:fire_resistance", 400, 0);
    assert!(matches(
        &game,
        32300,
        serde_json::json!({
            "minecraft:speed": {"amplifier": 2},
            "minecraft:fire_resistance": {"amplifier": 0, "duration": 400}
        })
    ));
    let mut finite = actor(32301);
    finite.add_effect("minecraft:speed", 400, 0);
    game.mobs.push(finite);
    assert!(matches(
        &game,
        32301,
        serde_json::json!({
            "minecraft:speed": {"amplifier": 0, "duration": 400}
        })
    ));
    assert!(!matches(
        &game,
        32301,
        serde_json::json!({
            "minecraft:speed": {"amplifier": 0, "duration": {"max": 399}}
        })
    ));
}

/// `Entity.getKnownMovement`: a mount a player controls (saddled, with
/// the player on it) is read with its controller's movement, not its
/// own velocity.
#[test]
#[ignore = "daily"]
fn a_controlled_mounts_movement_is_its_players() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game.res.mob_types()["minecraft:horse"].clone();
        let mut horse = horizon_client::mobs::Mob::new(32400, kind, Vec3::new(0.5, 64.0, 5.5), 0.0);
        horse.extra.set_saddled(true);
        horse.rider = Some(horizon_client::mobs::equine::Rider::default());
        horse.velocity = Vec3::new(0.0, 0.0, 9.0);
        horse.fall_distance = 2.5;
        game.mobs.push(horse);
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 5.5))
                .unwrap(),
        );
        game.previous_position = Vec3::new(0.0, 64.0, 5.5);
        game.riding = Some(32400);
        let view = game.mob_entity(&game.mobs[0]);
        assert_eq!(
            view.movement.map(|m| (m.per_tick, m.fall_distance)),
            Some(([0.5, 0.0, 0.0], 2.5)),
            "the controller's move (0.5 a tick), the mount's fall distance"
        );
        assert!(adv::entity(
            &serde_json::json!({"minecraft:movement": {"speed": 10.0}}),
            &view,
            &View(game),
            view.position,
        ));
    });
}

/// A boat the window player rides alone is read with that player's
/// move, not the boat's own velocity.
#[test]
#[ignore = "daily"]
fn a_driven_boats_movement_is_the_window_players() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let at = Vec3::new(0.5, 64.0, 5.5);
        let mut boat = super::super::boats::Boat::new(32430, "oak".into(), at, 0.0);
        boat.velocity = Vec3::new(0.0, 0.0, 9.0);
        game.boats.push(boat);
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
        game.previous_position = Vec3::new(0.0, 64.0, 5.5);
        game.riding = Some(32430);
        let view = game.boat_entity(&game.boats[0]);
        assert_eq!(view.movement.map(|m| m.per_tick), Some([0.5, 0.0, 0.0]));
    });
}

/// `EntityPredicate`'s vehicle is `Entity.getVehicle`, a minecart too. It
/// was looked for among mobs and boats only.
#[test]
#[ignore = "daily"]
fn a_minecart_is_the_vehicle_of_the_player_in_it() {
    use super::super::minecarts::{CartKind, Minecart};
    super::super::native_entity_refs::tests::with_game(|game| {
        let at = Vec3::new(0.5, 64.0, 5.5);
        game.carts
            .push(Minecart::new(32440, CartKind::Rideable, at));
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
        let rides = |game: &Game<'_>, kind: &str| {
            let player = game.player_entity_looking(true, true);
            let wanted = serde_json::json!({"minecraft:vehicle": {
                "minecraft:entity_type": kind,
                "minecraft:passenger": {"minecraft:entity_type": "minecraft:player"}}});
            adv::entity(&wanted, &player, &View(game), player.position)
        };
        assert!(!rides(game, "minecraft:minecart"), "not aboard yet");
        game.riding = Some(32440);
        assert!(rides(game, "minecraft:minecart"));
        assert!(!rides(game, "minecraft:oak_boat"));
        let cart_is = |game: &Game<'_>, wanted: serde_json::Value| {
            let player = game.player_entity_looking(true, true);
            let wanted = serde_json::json!({"minecraft:vehicle": wanted});
            adv::entity(&wanted, &player, &View(game), player.position)
        };
        let wet = |wet: bool| serde_json::json!({"minecraft:flags": {"is_in_water": wet}});
        let every_five = serde_json::json!({"minecraft:periodic_tick": 5});
        let burning = serde_json::json!({"minecraft:flags": {"is_on_fire": true}});
        assert!(!cart_is(game, burning.clone()));
        let fire = horizon_core::nbt::Tag::Short(40);
        let saved = horizon_core::nbt::Tag::compound([("Fire", fire)]);
        game.persist.raw.insert(32440, saved);
        assert!(cart_is(game, burning));
        for (in_water, ticks) in [(false, 10), (true, 11)] {
            game.carts.update(0, |c| {
                c.in_water = in_water;
                c.tick_count = ticks;
            });
            assert!(cart_is(game, wet(in_water)), "in water: {in_water}");
            assert!(!cart_is(game, wet(!in_water)), "in water: {in_water}");
            assert_eq!(cart_is(game, every_five.clone()), ticks == 10);
        }
    });
}

/// `Entity.getKnownMovement` fallback: a mount ridden without being
/// controlled (unsaddled here, its rider holding no stick on a pig)
/// is read with its own velocity, not left without movement.
#[test]
#[ignore = "daily"]
fn an_uncontrolled_mount_reads_its_own_velocity() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game.res.mob_types()["minecraft:horse"].clone();
        let mut horse = horizon_client::mobs::Mob::new(32420, kind, Vec3::new(0.5, 64.0, 5.5), 0.0);
        horse.rider = Some(horizon_client::mobs::equine::Rider::default());
        horse.velocity = Vec3::new(0.25, 0.0, 0.0);
        horse.fall_distance = 1.5;
        game.mobs.push(horse);
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 5.5))
                .unwrap(),
        );
        game.previous_position = Vec3::new(0.0, 64.0, 5.5);
        game.riding = Some(32420);
        let view = game.mob_entity(&game.mobs[0]);
        assert_eq!(
            view.movement.map(|m| (m.per_tick, m.fall_distance)),
            Some(([0.25, 0.0, 0.0], 1.5)),
            "the uncontrolled mount's own velocity"
        );
    });
}

/// `EntityFlagsPredicate` asks the entity itself: a charged blaze is on
/// fire though it is fire-immune, a fox crouches by its own flag and any
/// other mob by its pose. A loot table's condition sees the same fire.
#[test]
#[ignore = "daily"]
fn fire_and_sneaking_conditions_follow_the_mobs_own_answer() {
    use horizon_client::mobs::{Mob, drops, fox, sync};
    super::super::native_entity_refs::tests::with_game(|game| {
        let mob = |kind: &str| Mob::new(32430, game.res.mob_types()[kind].clone(), Vec3::ZERO, 0.0);
        let flags = |m: &Mob| {
            let view = game.mob_entity(m);
            let flag = |name: &str| {
                let predicate = serde_json::json!({"minecraft:flags": {name: true}});
                adv::entity(&predicate, &view, &View(game), view.position)
            };
            let loot = drops::loot_entity(m, None);
            (flag("is_on_fire"), loot.on_fire, flag("is_sneaking"))
        };
        let mut blaze = mob("minecraft:blaze");
        blaze.fire_ticks = 100;
        assert_eq!(flags(&blaze), (false, false, false));
        blaze.fire_ticks = 0;
        blaze.extra.flag = true;
        assert_eq!(flags(&blaze), (true, true, false));
        let mut fox = mob("minecraft:fox");
        fox.fire_ticks = 100;
        assert_eq!(flags(&fox), (true, true, false));
        fox.fire_ticks = 0;
        fox.extra.ints[0] |= fox::CROUCHING;
        assert_eq!(flags(&fox), (false, false, true));
        let mut cat = mob("minecraft:cat");
        assert_eq!(flags(&cat), (false, false, false));
        cat.extra.pose = sync::CROUCHING;
        assert_eq!(flags(&cat), (false, false, true));
    });
}

/// `PlayerPredicate.lookingAt`: the ray's entity test is
/// `e -> !e.isSpectator()`, so a spectator in the crosshair is passed
/// through to what stands behind it.
#[test]
#[ignore = "daily"]
fn looking_at_passes_through_a_spectator_to_whats_behind() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5))
                .unwrap(),
        );
        game.yaw = 0.0;
        game.pitch = 0.0;
        // A spectator player mob (its flag set from the tab list,
        // `tick_entities`); a zombie stands in here so the kind tells
        // the two apart.
        let ghost_kind = game.res.mob_types()["minecraft:zombie"].clone();
        let mut ghost =
            horizon_client::mobs::Mob::new(32410, ghost_kind, Vec3::new(0.5, 64.0, 5.5), 0.0);
        ghost.extra.spectator = true;
        game.mobs.push(ghost);
        let pig_kind = game.res.mob_types()["minecraft:pig"].clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            32411,
            pig_kind,
            Vec3::new(0.5, 65.0, 9.5),
            0.0,
        ));
        let seen = game
            .looking_at_entity()
            .expect("the pig behind the spectator");
        assert_eq!(seen.kind, "minecraft:pig");
    });
}

#[test]
fn looking_at_triggers_are_the_ones_that_ask() {
    let criterion = |trigger: &str, conditions: serde_json::Value| adv::Criterion {
        name: "c".into(),
        trigger: trigger.into(),
        conditions: horizon_world::lazy_json::LazyJson::new(&conditions),
    };
    let looking = serde_json::json!({"player": {"type": "minecraft:entity_properties",
        "entity": "this", "predicate": {"minecraft:type_specific/player":
        {"looking_at": {"minecraft:entity_type": "minecraft:oak_boat"}}}}});
    let reference = serde_json::json!({"player": [{"condition": "minecraft:reference",
        "name": "pack:looks"}]});
    let plain = serde_json::json!({"player": {"type": "minecraft:entity_properties",
        "entity": "this", "predicate": {"minecraft:flags": {"is_sneaking": true}}}});
    let mut tree = Tree::default();
    tree.list.push(adv::Advancement {
        id: "pack:a".into(),
        parent: None,
        display: None,
        criteria: vec![
            criterion("minecraft:using_item", looking),
            criterion("minecraft:location", reference),
            criterion("minecraft:tick", plain),
        ],
        requirements: Vec::new(),
        rewards: Default::default(),
    });
    tree.index_looking_at();
    assert!(tree.may_look("minecraft:using_item"));
    assert!(tree.may_look("minecraft:location"));
    assert!(!tree.may_look("minecraft:tick"));
}

#[test]
fn nbt_triggers_are_the_ones_that_ask() {
    let criterion = |trigger: &str, conditions: serde_json::Value| adv::Criterion {
        name: "c".into(),
        trigger: trigger.into(),
        conditions: horizon_world::lazy_json::LazyJson::new(&conditions),
    };
    let nbt = serde_json::json!({"entity": [{"condition": "minecraft:entity_properties",
        "entity": "this", "predicate": {"minecraft:nbt": "{Variant:1}"}}]});
    let reference = serde_json::json!({"player": [{"condition": "minecraft:reference",
        "name": "pack:saved"}]});
    let plain = serde_json::json!({"entity": [{"condition": "minecraft:entity_properties",
        "entity": "this", "predicate": {"minecraft:flags": {"is_baby": true}}}]});
    let mut tree = Tree::default();
    tree.index_nbt();
    assert!(!tree.tests_nbt());
    tree.list.push(adv::Advancement {
        id: "pack:a".into(),
        parent: None,
        display: None,
        criteria: vec![
            criterion("minecraft:player_interacted_with_entity", nbt),
            criterion("minecraft:location", reference),
            criterion("minecraft:tame_animal", plain),
        ],
        requirements: Vec::new(),
        rewards: Default::default(),
    });
    tree.index_nbt();
    assert!(tree.tests_nbt());
    assert!(tree.may_test_nbt("minecraft:player_interacted_with_entity"));
    assert!(tree.may_test_nbt("minecraft:location"));
    assert!(!tree.may_test_nbt("minecraft:tame_animal"));
}

#[test]
fn toast_labels_are_yellow_or_pink() {
    // The batch takes colours as `rgba`: 0xFFFF_FF00 there is cyan (#5850).
    for frame in [Frame::Task, Frame::Goal] {
        assert_eq!(toast_label(frame).1.to_le_bytes(), [255, 255, 0, 255]);
    }
    assert_eq!(
        toast_label(Frame::Challenge).1.to_le_bytes(),
        [255, 136, 255, 255]
    );
}

fn recipes(n: usize) -> Toast {
    Toast::recipe(
        (0..n)
            .map(|i| {
                let item = ItemStack::new(&format!("minecraft:item_{i}"), 1);
                ("minecraft:crafting_table".to_owned(), item)
            })
            .collect(),
    )
}
/// Drives a toast frame by frame (every `step` ms) and returns the slide
/// portions at the given times and when it finished.
fn run(toast: &mut Toast, step: i64, until: i64, at: &[i64]) -> (Vec<f32>, Option<i64>) {
    let mut slide = Slide::default();
    let mut seen = Vec::new();
    for now in (0..=until).step_by(step as usize) {
        let (_, finished) = slide.update(now, |f| toast.wants_show(f, 1.0));
        if finished {
            return (seen, Some(now));
        }
        if at.contains(&now) {
            seen.push(slide.portion);
        }
    }
    (seen, None)
}

#[test]
fn titles_keep_their_siblings_and_styles() {
    let title = text_of(&serde_json::json!({
        "text": "",
        "extra": [{"text": "Quest ", "color": "gold"}, "Board"],
    }));
    assert_eq!(title.plain(), "Quest Board");
    assert_eq!(title.spans[0].style.color, Some(text::GOLD));
    assert_eq!(title.spans[1].style.color, None);
    let vanilla = text_of(&serde_json::json!({"translate": "advancements.story.root.title"}));
    assert_eq!(
        vanilla,
        Text::translate("advancements.story.root.title", &[])
    );
    assert_eq!(
        vanilla.translation_key(),
        Some("advancements.story.root.title")
    );
}

fn announced(title: Value, description: Value) -> adv::Advancement {
    adv::Advancement {
        id: "quests:board".into(),
        parent: None,
        display: Some(adv::Display {
            icon: horizon_client::items::ItemStack::new("minecraft:book", 1),
            title,
            description,
            frame: Frame::Task,
            background: None,
            show_toast: true,
            announce: true,
            hidden: false,
        }),
        criteria: Vec::new(),
        requirements: Vec::new(),
        rewards: adv::Rewards::default(),
    }
}
/// The chat hover: the JSON a client receives, and the spans drawn here.
fn hover(a: &adv::Advancement) -> (Value, Text) {
    let local = decorate_name(a.display.as_ref().unwrap());
    let sent = adv_name(a).component()["with"][0]["hover_event"]["value"].clone();
    (sent, local)
}

#[test]
fn chat_hover_keeps_the_titles_siblings_before_the_description() {
    let a = announced(
        serde_json::json!({"text": "", "extra": [{"text": "Quest ", "color": "gold"}, "Board"]}),
        serde_json::json!("Open the board"),
    );
    let (sent, local) = hover(&a);
    let sent = horizon_client::scoreboard::comp_text(&sent);
    assert_eq!(sent.plain(), "Quest Board\nOpen the board");
    let colors = |t: &Text| t.spans.iter().map(|s| s.style.color).collect::<Vec<_>>();
    let (gold, green) = (Some(text::GOLD), Some(text::GREEN));
    assert_eq!(colors(&sent), [gold, green, green, green]);
    // The spans drawn here come from the same JSON a client receives.
    assert_eq!(colors(&local), colors(&sent));
}

#[test]
fn chat_hover_description_takes_a_styled_titles_own_style() {
    // mergeStyles keeps the title's gold; the description inherits it.
    let object = announced(
        serde_json::json!({"text": "Quest", "color": "gold", "bold": true, "extra": [" Board"]}),
        serde_json::json!("Open the board"),
    );
    let list = announced(
        serde_json::json!([{"text": "Quest", "color": "gold", "bold": true}, " Board"]),
        serde_json::json!("Open the board"),
    );
    for a in [object, list] {
        let (sent, local) = hover(&a);
        let sent = horizon_client::scoreboard::comp_text(&sent);
        assert_eq!(sent.plain(), "Quest Board\nOpen the board");
        let last = &sent.spans.last().unwrap().style;
        assert_eq!((last.color, last.bold), (Some(text::GOLD), Some(true)));
        assert_eq!(local.spans.last().unwrap().style, *last);
    }
}

#[test]
fn chat_hover_of_a_vanilla_advancement() {
    let a = announced(
        serde_json::json!({"translate": "advancements.story.root.title"}),
        serde_json::json!({"translate": "advancements.story.root.description"}),
    );
    assert_eq!(
        hover(&a).0,
        serde_json::json!({
            "translate": "advancements.story.root.title",
            "color": "green",
            "extra": ["\n", {"translate": "advancements.story.root.description"}],
        })
    );
}

#[test]
fn held_toasts_wait_in_the_queue_until_last_holder_releases_or_unloads() {
    use crate::game::native_hooks::ToastHolds;
    use mod_api::content::crash::{ModCall, enter_native_mod};
    use mod_api::{Hooks, ModEntry};

    struct DummyMod;
    #[mod_api::__subscriptions]
    impl Hooks for DummyMod {}

    let call = |id: &'static str| ModCall {
        id,
        hook: "toast_hold_test",
        part: None,
    };
    let challenge = |name: &str| Toast {
        icon: ItemStack::new("minecraft:stone", 1),
        frame: Frame::Challenge,
        title: Text::translate("advancements.toast.challenge", &[]),
        description: Some(Text::literal(name)),
        slide: Slide::default(),
        slot: None,
        recipes: vec![],
        changed: false,
        last_changed: 0,
    };
    let occupied = |toasts: &VecDeque<Toast>| {
        toasts
            .iter()
            .filter_map(|t| t.slot)
            .fold(0u32, |used, slot| used | (1 << slot))
    };

    let holds = ToastHolds::default();
    let admit = |toasts: &mut VecDeque<Toast>| {
        let used = holds.blocked_slots(occupied(toasts), Game::TOAST_SLOTS);
        admit_queued_toasts(toasts, used)
    };
    let mut toasts = VecDeque::new();
    toasts.push_back(challenge("already_shown"));

    let mods: mod_api::Mods = vec![
        ModEntry::new("alpha", Box::new(DummyMod)),
        ModEntry::new("beta", Box::new(DummyMod)),
    ]
    .into();
    mod_platform::testing::with_mods(mods, || {
        // Outside a mod call: refused and holds nothing.
        assert!(!holds.set_for_current_mod(true));
        assert!(!holds.is_held());

        // Unknown mod: refused and holds nothing.
        {
            let _unknown = enter_native_mod(call("unknown"));
            assert!(!holds.set_for_current_mod(true));
        }
        assert!(!holds.is_held());

        // Admit one toast before holding: it takes slot 0.
        assert!(admit(&mut toasts));
        assert_eq!(toasts[0].slot, Some(0));

        // Both mods hold independently.
        {
            let _alpha = enter_native_mod(call("alpha"));
            assert!(holds.set_for_current_mod(true));
        }
        {
            let _beta = enter_native_mod(call("beta"));
            assert!(holds.set_for_current_mod(true));
        }
        assert!(holds.is_held());

        // Newly queued toasts wait without taking slots while slot 0 stays shown.
        toasts.push_back(challenge("first"));
        toasts.push_back(challenge("second"));
        assert!(!admit(&mut toasts));
        assert_eq!(toasts[0].slot, Some(0));
        assert_eq!(toasts[1].slot, None);
        assert_eq!(toasts[2].slot, None);

        // Releasing alpha keeps the hold because beta is still holding.
        {
            let _alpha = enter_native_mod(call("alpha"));
            assert!(holds.set_for_current_mod(false));
        }
        assert!(holds.is_held());
        assert!(!admit(&mut toasts));
        assert_eq!(toasts[1].slot, None);
        assert_eq!(toasts[2].slot, None);

        // Releasing beta lets queued toasts enter free slots in FIFO order.
        {
            let _beta = enter_native_mod(call("beta"));
            assert!(holds.set_for_current_mod(false));
        }
        assert!(!holds.is_held());
        assert!(admit(&mut toasts));
        assert_eq!(toasts[0].slot, Some(0));
        assert_eq!(toasts[1].slot, Some(1));
        assert_eq!(toasts[2].slot, Some(2));
        assert_eq!(toasts[1].description.as_ref().unwrap().plain(), "first");
        assert_eq!(toasts[2].description.as_ref().unwrap().plain(), "second");

        // Disabling a holding mod releases its hold and does not resurrect it on re-enable.
        {
            let _alpha = enter_native_mod(call("alpha"));
            assert!(holds.set_for_current_mod(true));
        }
        toasts.push_back(challenge("after_disable"));
        assert!(!admit(&mut toasts));
        assert_eq!(toasts[3].slot, None);

        assert!(mod_api::__private::set_mod_enabled("alpha", false));
        assert!(!holds.is_held());
        assert!(admit(&mut toasts));
        assert_eq!(toasts[3].slot, Some(3));
        assert!(mod_api::__private::set_mod_enabled("alpha", true));
        assert!(!holds.is_held());

        // Hold with beta so we can verify unloading beta drops its hold.
        {
            let _beta = enter_native_mod(call("beta"));
            assert!(holds.set_for_current_mod(true));
        }
        assert!(holds.is_held());
    });

    // After beta is unloaded (no longer in installed mods), its hold is released.
    let without_beta: mod_api::Mods = vec![ModEntry::new("alpha", Box::new(DummyMod))].into();
    mod_platform::testing::with_mods(without_beta, || {
        toasts.push_back(challenge("after_unload"));
        assert!(!holds.is_held());
        assert!(admit(&mut toasts));
        assert_eq!(toasts[4].slot, Some(4));
    });
}

#[test]
fn toasts_slide_in_squared_and_out_after_five_seconds() {
    let mut toast = recipes(1);
    let (portions, finished) = run(&mut toast, 10, 10_000, &[0, 300, 600, 3000]);
    // (300 / 600)² = 0.25: ToastInstance.calculateVisiblePortion.
    assert_eq!(portions, [0.0, 0.25, 1.0, 1.0]);
    // Fully in at 600, shown 5000 ms, out over 600 more.
    assert!(
        finished.is_some_and(|t| (6200..=6220).contains(&t)),
        "{finished:?}"
    );
}

#[test]
fn the_first_update_plays_the_show_sound_and_the_hide_sound_follows() {
    let mut toast = recipes(1);
    let mut slide = Slide::default();
    assert_eq!(slide.update(0, |f| toast.wants_show(f, 1.0)).0, Some(true));
    assert_eq!(slide.update(100, |f| toast.wants_show(f, 1.0)).0, None);
    assert_eq!(
        slide.update(5600, |f| toast.wants_show(f, 1.0)).0,
        Some(false)
    );
}

#[test]
fn recipe_toasts_cycle_through_their_displays_over_the_display_time() {
    let toast = recipes(4);
    let shown: Vec<usize> = [0, 1249, 1250, 2500, 3750, 4999, 5000]
        .iter()
        .map(|&t| toast.displayed_recipe(t, 1.0))
        .collect();
    assert_eq!(shown, [0, 0, 1, 2, 3, 3, 0]);
    // notificationDisplayTime doubles each turn.
    assert_eq!(toast.displayed_recipe(2500, 2.0), 1);
}

#[test]
fn unlocking_more_recipes_keeps_the_toast_up_five_more_seconds() {
    let mut toast = recipes(1);
    let mut slide = Slide::default();
    let mut finished = None;
    for now in (0..=20_000).step_by(10) {
        if now == 4000 {
            toast.add_recipes(recipes(1).recipes);
        }
        if slide.update(now, |f| toast.wants_show(f, 1.0)).1 {
            finished = Some(now);
            break;
        }
    }
    assert_eq!(toast.recipes.len(), 2);
    // lastChanged moved to 3400 ms fully shown: hidden at 8400 + 600.
    assert!(
        finished.is_some_and(|t| (9600..=9620).contains(&t)),
        "{finished:?}"
    );
}
