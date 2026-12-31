use crate::game::damage_item_tests::{Rule, with_wear_part};
use horizon_client::mobs::{Mob, finalize};
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn mob_armour_obeys_negative_cancel_and_breaking_answers() {
    with_wear_part("minecraft:iron_helmet", Rule::Set(-1), |game, wear| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut mob = Mob::new(901, kind, Vec3::ZERO, 0.0);
        finalize::set_item_stack(&mut mob, 5, ItemStack::new("minecraft:iron_helmet", 1));
        game.mobs.push(mob);
        for rule in [Rule::Set(i32::MIN), Rule::Cancel] {
            wear.set(rule);
            game.wear_mob_piece(901, 5, 1);
            assert_eq!(
                finalize::item_stack(game.mobs.last().unwrap(), 5)
                    .unwrap()
                    .damage,
                0
            );
            assert_eq!(wear.take_asked(), [1]);
        }
        wear.set(Rule::Set(164));
        game.wear_mob_piece(901, 5, 1);
        assert_eq!(
            finalize::item_stack(game.mobs.last().unwrap(), 5)
                .unwrap()
                .damage,
            164
        );
        wear.set(Rule::Set(i32::MAX));
        game.wear_mob_piece(901, 5, 1);
        assert!(finalize::item_stack(game.mobs.last().unwrap(), 5).is_none());
        assert_eq!(wear.take_asked(), [1, 1]);
        game.wear_mob_piece(901, 5, 1);
        assert!(wear.take_asked().is_empty());
    });
}

use super::{
    Enchantments, block_break_speed_factor, equipment_changes, pick_mending_slot, repair_from_xp,
    repaired_and_left, soul_speed_tick,
};

use horizon_client::items::{ItemStack, Items};
use horizon_core::random::{LegacyRandom, RandomSource};
use horizon_world::loot::PackOverlay;

/// An item table whose durable pieces carry `minecraft:max_damage` (and
/// so `minecraft:damage`), as the pick tests' stacks assume.
fn mending_items() -> Items {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "horizon-mending-pick-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{
            "minecraft:diamond_pickaxe": {"minecraft:max_damage": 1561},
            "minecraft:diamond_helmet": {"minecraft:max_damage": 363},
            "minecraft:diamond_chestplate": {"minecraft:max_damage": 528},
            "minecraft:diamond_leggings": {"minecraft:max_damage": 495},
            "minecraft:diamond_boots": {"minecraft:max_damage": 429},
            "minecraft:shield": {"minecraft:max_damage": 336},
            "minecraft:stick": {}
        }"#,
    )
    .unwrap();
    let items = Items::catalog(
        &root,
        &PackOverlay::NONE,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    items
}

/// The snapshot reports a newly worn piece once, then settles.
#[test]
fn equipment_changes_settle_after_one_look() {
    let boots = ItemStack::new("minecraft:iron_boots", 1);
    let worn: [Option<&ItemStack>; 4] = [None, None, None, Some(&boots)];
    let mut snapshot: [Option<ItemStack>; 4] = Default::default();
    assert_eq!(
        equipment_changes(&mut snapshot, &worn),
        [false, false, false, true]
    );
    assert_eq!(equipment_changes(&mut snapshot, &worn), [false; 4]);
}

/// `runLocationChangedEffects` runs over every slot: a datapack
/// enchantment for the hand slot gives its disk from a held stack.
#[test]
fn a_hand_slot_location_changed_enchantment_gives_its_disk() {
    let definition = serde_json::json!({
        "description": "Hand Frost", "supported_items": "minecraft:iron_boots",
        "weight": 1, "max_level": 2,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "slots": ["hand"],
        "effects": {"minecraft:location_changed": [{
            "effect": {"type": "minecraft:replace_disk", "radius": 1, "height": 1}
        }]}
    });
    let enchantments = Enchantments::default()
        .with_entries([("test:hand_frost", &definition)])
        .unwrap()
        .unwrap();
    let mut held = ItemStack::new("minecraft:iron_boots", 1);
    held.set_crafting_enchantments(vec![("test:hand_frost".into(), 2)]);
    let disks = super::location_disks(
        &enchantments,
        [(Some(&held), "mainhand"), (None, "offhand")],
        true,
        false,
    );
    assert_eq!(disks.len(), 1, "the held stack's disk");
    assert_eq!(disks[0].1, 2);
}

#[test]
#[ignore = "daily"]
fn thorns_and_boots_wear_break_the_equipped_piece() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let mut chest = ItemStack::new("minecraft:diamond_chestplate", 1);
        chest.damage = game.items().get(&chest.item).unwrap().max_damage - 1;
        chest.data_mut().enchantments = vec![("minecraft:thorns".into(), 255)];
        game.armor[1] = Some(chest);
        assert!(!game.thorns_damage().is_empty());
        assert!(game.armor[1].is_none());
        let mut boots = ItemStack::new("minecraft:diamond_boots", 1);
        boots.damage = game.items().get(&boots.item).unwrap().max_damage - 1;
        game.armor[3] = Some(boots);
        game.wear_boots(1);
        assert!(game.armor[3].is_none());
    });
}

/// `ServerPlayer.setGameMode` leaving spectator runs the worn armor's
/// location-changed effects at once: a player already on the ground in
/// the same block still gets its Frost Walker disk, with no move or
/// landing to run them on.
#[test]
#[ignore = "daily"]
fn leaving_spectator_runs_the_worn_armor_location_effects_at_once() {
    use horizon_client::chunk::Chunk;
    use horizon_client::command::args::GameMode;
    let mut resources = None;
    let mut game = crate::game::native_machines::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("fill 0 99 0 15 99 15 minecraft:water"));
    let mut player = PlayerMotion::new(game.motion, Vec3::new(8.5, 100.0, 8.5)).unwrap();
    player.ground.on_ground = true;
    game.player = Some(player);
    let mut boots = ItemStack::new("minecraft:iron_boots", 1);
    boots.data_mut().enchantments = vec![("minecraft:frost_walker".into(), 2)];
    game.armor[3] = Some(boots);
    // The equipment snapshot has settled: no worn piece is newly worn.
    game.location_equipment[horizon_items::equipment::FEET] = game.armor[3].clone();
    game.set_mode(GameMode::Spectator);
    game.set_mode(GameMode::Survival);
    // Same cell, already on the ground. The flag is taken once, as the
    // guest tick takes it for both location paths.
    let force = std::mem::take(&mut game.force_location_effects);
    game.location_changed_effects([8.5, 100.0, 8.5], true, force);
    // `replace_disk` around the feet, one block down: radius 4 at level 2.
    for (x, z) in [(8, 8), (5, 8), (8, 11)] {
        assert!(
            game.run_command(&format!(
                "execute if block {x} 99 {z} minecraft:frosted_ice"
            )),
            "frosted ice at {x} 99 {z}"
        );
    }
    assert!(game.run_command("execute if block 2 99 8 minecraft:water"));
}

/// The same spectator-exit run re-applies Soul Speed's `location_changed`
/// attributes at once: a player already on the ground in the same cell,
/// over soul sand, gains the modifier with no move or landing to run the
/// effects on.
#[test]
#[ignore = "daily"]
fn leaving_spectator_applies_soul_speed_at_once() {
    use horizon_client::chunk::Chunk;
    use horizon_client::command::args::GameMode;
    let mut resources = None;
    let mut game = crate::game::native_machines::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("fill 0 99 0 15 99 15 minecraft:soul_sand"));
    let mut player = PlayerMotion::new(game.motion, Vec3::new(8.5, 100.0, 8.5)).unwrap();
    player.ground.on_ground = true;
    game.player = Some(player);
    let mut boots = ItemStack::new("minecraft:iron_boots", 1);
    boots.data_mut().enchantments = vec![("minecraft:soul_speed".into(), 1)];
    game.armor[3] = Some(boots);
    // Settle the bookkeeping off soul sand: block and boots level seen,
    // no modifier on (the motion tick finding soul sand underfoot is
    // what the next ticks would read, and is set directly here).
    let _ = game.tick_soul_speed(false);
    let walking = game
        .player
        .as_ref()
        .unwrap()
        .attribute("minecraft:movement_speed")
        .unwrap();
    game.player
        .as_mut()
        .unwrap()
        .location_effects
        .on_soul_speed_block = true;
    game.set_mode(GameMode::Spectator);
    game.set_mode(GameMode::Survival);
    // Same cell, already on the ground: only the spectator-exit run
    // (taken once, for both location paths as the guest tick does) turns
    // the modifier on.
    let force = std::mem::take(&mut game.force_location_effects);
    game.location_changed_effects([8.5, 100.0, 8.5], true, force);
    let _ = game.tick_soul_speed(force);
    let sped = game
        .player
        .as_ref()
        .unwrap()
        .attribute("minecraft:movement_speed")
        .unwrap();
    // Soul Speed I: `movement_speed` + 0.0405 (`add_value`).
    assert!(
        (sped - (walking + 0.0405)).abs() < 1e-9,
        "movement speed {sped}, {} expected",
        walking + 0.0405
    );
}

/// `LivingEntity.stabAttack` runs `EnchantmentHelper.doPostAttackEffects`
/// when its damage lands: a zombie's Bane of Arthropods I spear slows
/// the spider it stabs for 1.5 s at amplifier 3 (the enchantment's
/// level-1 duration bounds are both 1.5) and its Fire Aspect I sets it
/// alight for 4 s, while a cow (not `#sensitive_to_bane_of_arthropods`)
/// only burns.
#[test]
#[ignore = "daily"]
fn a_mob_spear_stab_runs_its_post_attack_effects_on_the_victim() {
    use horizon_client::mobs::{Damage, DamageKind, MobEvent, Species, Who};
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let kind = |id: &str| game.res.mob_types().get(id).unwrap().clone();
        let mut spear = ItemStack::new("minecraft:iron_spear", 1);
        spear.data_mut().enchantments = vec![
            ("minecraft:bane_of_arthropods".into(), 1),
            ("minecraft:fire_aspect".into(), 1),
        ];
        let mut attacker = Mob::new(901, kind("minecraft:zombie"), Vec3::ZERO, 0.0);
        finalize::set_item_stack(&mut attacker, finalize::MAINHAND, spear);
        game.mobs.push(attacker);
        game.mobs
            .push(Mob::new(902, kind("minecraft:spider"), Vec3::ZERO, 0.0));
        game.mobs
            .push(Mob::new(903, kind("minecraft:cow"), Vec3::ZERO, 0.0));
        let stab = |target: u32| {
            vec![
                MobEvent::AttackMob {
                    target,
                    amount: 1.0,
                    motion: None,
                    source: Damage {
                        kind: DamageKind::Spear,
                        attacker: Some(Who::Mob(901)),
                        from: Some([0.0, 0.0, 0.0]),
                        attacker_species: Some(Species::Zombie),
                        direct: true,
                        direct_on_fire: false,
                    },
                },
                MobEvent::StabPostAttack {
                    attacker: 901,
                    target,
                    damage_type: "minecraft:spear",
                },
            ]
        };
        game.handle_mob_events(stab(902)).unwrap();
        let spider = game.mobs.iter().find(|m| m.id == 902).unwrap();
        let slowness = spider
            .extra
            .effects
            .iter()
            .find(|e| e.id == "minecraft:slowness")
            .expect("bane slowness on the spider");
        assert_eq!((slowness.duration, slowness.amplifier), (30, 3));
        assert_eq!(spider.fire_ticks, 4 * 20, "fire aspect I burns 4 s");
        game.handle_mob_events(stab(903)).unwrap();
        let cow = game.mobs.iter().find(|m| m.id == 903).unwrap();
        assert!(
            !cow.has_effect("minecraft:slowness"),
            "a cow is no arthropod"
        );
        assert_eq!(cow.fire_ticks, 4 * 20, "fire aspect still burns the cow");
    });
}

/// `LivingEntity.stabAttack` gates Fire Aspect on the stab's damage
/// landing: a landed stab of the player ignites them, and the same
/// stab inside the hurt cooldown — refused — does not burn them again.
#[test]
#[ignore = "daily"]
fn a_refused_stab_of_the_player_does_not_ignite() {
    use horizon_client::mobs::{MobEvent, Who};
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let stab = || {
            vec![
                MobEvent::DamagePlayer {
                    amount: 5.0,
                    from: [1.0, 0.0, 0.0],
                    kind: "minecraft:spear",
                    attack: true,
                    wielder: None,
                },
                MobEvent::IgniteIfHit(Who::Player, 4),
            ]
        };
        game.handle_mob_events(stab()).unwrap();
        assert!(
            game.player.as_ref().unwrap().fire_ticks > 0,
            "a landed stab's Fire Aspect ignites the player"
        );
        game.player.as_mut().unwrap().fire_ticks = 0;
        game.handle_mob_events(stab()).unwrap();
        assert_eq!(
            game.player.as_ref().unwrap().fire_ticks,
            0,
            "a stab refused by the hurt cooldown leaves the player unburnt"
        );
    });
}

/// arismoko/horizon#4094: `BLOCK_BREAK_SPEED` is a multiplier on the destroy speed.
#[test]
fn block_break_speed_is_a_destroy_speed_multiplier() {
    assert_eq!(block_break_speed_factor(None), 1.0);
    assert_eq!(block_break_speed_factor(Some(1.0)), 1.0);
    assert_eq!(block_break_speed_factor(Some(0.5)), 0.5);
    assert_eq!(block_break_speed_factor(Some(2.0)), 2.0);
    assert_eq!(8.0 * block_break_speed_factor(Some(0.5)), 4.0);
    assert_eq!(8.0 * block_break_speed_factor(Some(2.0)), 16.0);
}

#[test]
#[ignore = "daily"]
fn vanished_guest_soul_speed_hides_particles_but_keeps_speed() {
    use crate::game::lan_mobs::view_tests::game_of;

    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &[(2, "Staff", 8.5)]);
    game.tick_guests();
    let node = mod_api::PermissionNode::new(
        "staff-tools.vanish.see",
        mod_api::PermissionValueType::Boolean,
    );
    let hub = &mut game.lan.as_mut().unwrap().hub;
    assert!(hub.set_node_hidden(2, Some(node)));
    game.as_guest(2, |game| {
        let mut boots = ItemStack::new("minecraft:diamond_boots", 1);
        boots.data_mut().enchantments = vec![("minecraft:soul_speed".into(), 1)];
        game.armor[3] = Some(boots);
        let player = game.player.as_mut().unwrap();
        player.ground.on_ground = true;
        player.location_effects.on_soul_speed_block = true;
        player.health.tick_count = 5;
        player.old_position.x = player.position.x - 0.1;
        assert!(game.tick_soul_speed(false).is_none());
        assert_eq!(
            game.player.as_ref().unwrap().location_effects.applied_level,
            1
        );
        assert!(game.lan.as_mut().unwrap().hub.set_node_hidden(2, None));
        assert!(game.tick_soul_speed(false).is_some());
    })
    .unwrap();
}

/// #11309: `EnchantmentHelper.getRandomItemWith` picks among damaged
/// Mending items in `EquipmentSlot.VALUES` order using the player's RNG,
/// leaving the world RNG untouched.
#[test]
fn mixed_repair_enchantments_weight_each_entry() {
    let definition = serde_json::json!({
        "description": "Repair", "supported_items": "minecraft:diamond_pickaxe",
        "weight": 1, "max_level": 1, "anvil_cost": 1,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "slots": ["any"],
        "effects": {"minecraft:repair_with_xp": [{"effect": {"type": "minecraft:multiply", "factor": 2}}]}
    });
    let enchantments = Enchantments::default()
        .with_entries([("test:first", &definition), ("test:second", &definition)])
        .unwrap()
        .unwrap();
    let mut main = ItemStack::new("minecraft:diamond_pickaxe", 1);
    main.damage = 20;
    main.set_crafting_enchantments(vec![("test:first".into(), 1), ("test:second".into(), 1)]);
    let mut off = ItemStack::new("minecraft:diamond_pickaxe", 1);
    off.damage = 20;
    off.set_crafting_enchantments(vec![("test:first".into(), 1)]);
    let main = Some(main);
    let off = Some(off);
    let none = None;
    use super::PlayerSlot::{Armor, Main, Off};
    let slots = [
        (Main, &main),
        (Off, &off),
        (Armor(3), &none),
        (Armor(2), &none),
        (Armor(1), &none),
        (Armor(0), &none),
    ];
    let expected_candidates = [Main, Main, Off];
    let items = mending_items();
    let mut actual_rng = LegacyRandom::new(20_002);
    let mut expected_rng = LegacyRandom::new(20_002);
    for _ in 0..32 {
        let index = expected_rng.next_int_bound(3).unwrap() as usize;
        assert_eq!(
            pick_mending_slot(slots, &enchantments, &items, &mut actual_rng),
            Some(expected_candidates[index])
        );
    }
    assert_eq!(actual_rng.next_long(), expected_rng.next_long());
}

#[test]
fn mending_picks_damaged_candidate_in_equipment_slot_order_from_player_rng() {
    let enchantments = Enchantments::default().with_entries([("minecraft:mending", &serde_json::json!({
        "description": "Mending", "supported_items": "minecraft:diamond_pickaxe", "weight": 1,
        "max_level": 1, "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0}, "anvil_cost": 1,
        "slots": ["any"], "effects": {"minecraft:repair_with_xp": [{"effect": {"type": "minecraft:multiply", "factor": 2}}]}
    }))]).unwrap().unwrap();
    let mending_item = |id: &str, damage: u32| {
        let mut stack = ItemStack::new(id, 1);
        stack.damage = damage;
        stack.set_crafting_enchantments(vec![("minecraft:mending".into(), 1)]);
        Some(stack)
    };
    let mut unbreaking = ItemStack::new("minecraft:diamond_leggings", 1);
    unbreaking.damage = 5;
    unbreaking.set_crafting_enchantments(vec![("minecraft:unbreaking".into(), 3)]);

    let main = mending_item("minecraft:diamond_pickaxe", 12);
    let off = mending_item("minecraft:shield", 3);
    let head = mending_item("minecraft:diamond_helmet", 4);
    let chest = mending_item("minecraft:diamond_chestplate", 0);
    let legs = Some(unbreaking);
    let feet = mending_item("minecraft:diamond_boots", 9);

    let slots = [
        (super::PlayerSlot::Main, &main),
        (super::PlayerSlot::Off, &off),
        (super::PlayerSlot::Armor(3), &feet),
        (super::PlayerSlot::Armor(2), &legs),
        (super::PlayerSlot::Armor(1), &chest),
        (super::PlayerSlot::Armor(0), &head),
    ];

    let mut world_rng = LegacyRandom::new(10_001);
    let mut expected_world = LegacyRandom::new(10_001);
    let mut player_rng = LegacyRandom::new(20_002);
    let mut expected_player = LegacyRandom::new(20_002);
    let items = mending_items();

    let expected_candidates = [
        super::PlayerSlot::Main,
        super::PlayerSlot::Off,
        super::PlayerSlot::Armor(3),
        super::PlayerSlot::Armor(0),
    ];
    for _ in 0..16 {
        let picked = pick_mending_slot(slots, &enchantments, &items, &mut player_rng);
        let idx = expected_player.next_int_bound(4).unwrap() as usize;
        assert_eq!(picked, Some(expected_candidates[idx]));
    }
    assert_eq!(player_rng.next_long(), expected_player.next_long());
    assert_eq!(world_rng.next_long(), expected_world.next_long());

    let none: Option<ItemStack> = None;
    let empty = [
        (super::PlayerSlot::Main, &none),
        (super::PlayerSlot::Off, &chest),
        (super::PlayerSlot::Armor(3), &none),
        (super::PlayerSlot::Armor(2), &legs),
        (super::PlayerSlot::Armor(1), &chest),
        (super::PlayerSlot::Armor(0), &none),
    ];
    assert_eq!(
        pick_mending_slot(empty, &enchantments, &items, &mut player_rng),
        None
    );
    assert_eq!(player_rng.next_long(), expected_player.next_long());
}

#[test]
fn mending_pick_counts_each_matching_enchantment() {
    use super::{PLAYER_SLOTS, PlayerSlot};
    let definition = serde_json::json!({
        "description": "Repair", "supported_items": "minecraft:diamond_pickaxe",
        "weight": 1, "max_level": 1, "anvil_cost": 1,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "slots": ["any"], "effects": {"minecraft:repair_with_xp": [
            {"effect": {"type": "minecraft:multiply", "factor": 2}}
        ]}
    });
    let enchantments = Enchantments::default()
        .with_entries([
            ("minecraft:mending", &definition),
            ("test:patch", &definition),
        ])
        .unwrap()
        .unwrap();
    let mut main = ItemStack::new("minecraft:diamond_pickaxe", 1);
    main.damage = 20;
    main.set_crafting_enchantments(vec![
        ("minecraft:mending".into(), 1),
        ("test:patch".into(), 1),
    ]);
    let mut off = ItemStack::new("minecraft:diamond_pickaxe", 1);
    off.damage = 20;
    off.set_crafting_enchantments(vec![("minecraft:mending".into(), 1)]);
    let (main, off, empty) = (Some(main), Some(off), None);
    let slots = PLAYER_SLOTS.map(|slot| {
        (
            slot,
            match slot {
                PlayerSlot::Main => &main,
                PlayerSlot::Off => &off,
                _ => &empty,
            },
        )
    });
    let candidates = [PlayerSlot::Main, PlayerSlot::Main, PlayerSlot::Off];
    let items = mending_items();
    let mut actual = LegacyRandom::new(3215);
    let mut expected = LegacyRandom::new(3215);
    for _ in 0..64 {
        let index = expected.next_int_bound(3).unwrap() as usize;
        assert_eq!(
            pick_mending_slot(slots, &enchantments, &items, &mut actual),
            Some(candidates[index])
        );
    }
    assert_eq!(actual.next_long(), expected.next_long());
}

/// `ItemStack.isDamaged`: a damaged stack is only a Mending candidate when
/// it is damageable on its own components — a plain stick carrying damage,
/// an unbreakable pickaxe, and one whose patch removes
/// `minecraft:max_damage` are passed over, while a stick patched with both
/// `minecraft:max_damage` and `minecraft:damage` is picked.
#[test]
fn mending_pick_requires_a_damageable_stack() {
    use super::PlayerSlot;
    let definition = serde_json::json!({
        "description": "Mending", "supported_items": "minecraft:diamond_pickaxe",
        "weight": 1, "max_level": 1, "anvil_cost": 1,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "slots": ["any"], "effects": {"minecraft:repair_with_xp": [
            {"effect": {"type": "minecraft:multiply", "factor": 2}}
        ]}
    });
    let enchantments = Enchantments::default()
        .with_entries([("minecraft:mending", &definition)])
        .unwrap()
        .unwrap();
    let items = mending_items();
    let mending = |stack: &mut ItemStack| {
        stack.set_crafting_enchantments(vec![("minecraft:mending".into(), 1)]);
    };
    let mut stick = ItemStack::new("minecraft:stick", 1);
    stick.damage = 5;
    mending(&mut stick);
    let mut unbreakable = ItemStack::new("minecraft:diamond_pickaxe", 1);
    unbreakable.damage = 20;
    unbreakable.data_mut().set_other(
        "minecraft:unbreakable",
        Some(horizon_core::nbt::Tag::Compound(Default::default())),
    );
    mending(&mut unbreakable);
    let mut removed_max = ItemStack::new("minecraft:diamond_pickaxe", 1);
    removed_max.damage = 20;
    removed_max.data_mut().set_other(
        "!minecraft:max_damage",
        Some(horizon_core::nbt::Tag::Compound(Default::default())),
    );
    mending(&mut removed_max);
    let mut removed_damage = ItemStack::new("minecraft:diamond_pickaxe", 1);
    removed_damage.damage = 20;
    removed_damage.data_mut().set_other(
        "!minecraft:damage",
        Some(horizon_core::nbt::Tag::Compound(Default::default())),
    );
    mending(&mut removed_damage);
    let mut durable_stick = ItemStack::new("minecraft:stick", 1);
    durable_stick.damage = 5;
    durable_stick.data_mut().set_other(
        "minecraft:max_damage",
        Some(horizon_core::nbt::Tag::Int(20)),
    );
    mending(&mut durable_stick);
    let stacks = [
        Some(stick),
        Some(unbreakable),
        Some(removed_max),
        Some(removed_damage),
        Some(durable_stick),
    ];
    let mut rng = LegacyRandom::new(7);
    let empty: Option<ItemStack> = None;
    for (index, stack) in stacks.iter().enumerate() {
        let slots = super::PLAYER_SLOTS.map(|slot| {
            (
                slot,
                if slot == PlayerSlot::Main {
                    stack
                } else {
                    &empty
                },
            )
        });
        let picked = pick_mending_slot(slots, &enchantments, &items, &mut rng);
        if index == stacks.len() - 1 {
            assert_eq!(
                picked,
                Some(PlayerSlot::Main),
                "the patched durable stick is a candidate"
            );
        } else {
            assert_eq!(picked, None, "stack {index} is not damageable");
        }
    }
}

/// #11309: Soul Speed's tick effects draw the 35% sound requirement from
/// the level RNG and sample particle coordinates and sound pitch from the
/// wearer's RNG.
#[test]
fn soul_speed_samples_particle_and_pitch_from_wearer_rng() {
    let pos = [10.0, 64.0, -4.0];
    let moved = [0.25, 0.0, -0.5];
    let width = 0.6f32;

    for seed in 0..32 {
        let mut l_rng = LegacyRandom::new(seed);
        let mut expected_level = LegacyRandom::new(seed);
        let mut w_rng = LegacyRandom::new(seed + 1_000);
        let mut expected_wearer = LegacyRandom::new(seed + 1_000);

        let out = soul_speed_tick(pos, moved, width, true, false, &mut l_rng, &mut w_rng);
        let want_x = pos[0] + (expected_wearer.next_double() - 0.5) * f64::from(width);
        let want_z = pos[2] + (expected_wearer.next_double() - 0.5) * f64::from(width);
        let want_pos = [want_x, pos[1] + 0.1, want_z];
        let want_vel = [moved[0] * -0.2, 0.1, moved[2] * -0.2];
        assert_eq!(out.0, Some((want_pos, want_vel)));
        let want_pitch = if expected_level.next_float() < 0.35 {
            Some(expected_wearer.next_float() * 0.4 + 0.6)
        } else {
            None
        };
        assert_eq!(out.1, want_pitch);
        assert_eq!(l_rng.next_long(), expected_level.next_long());
        assert_eq!(w_rng.next_long(), expected_wearer.next_long());
    }

    // When tick_effects is false, the leading 35% random_chance still draws
    // one float from level_rng while wearer_rng is untouched.
    let mut l_rng = LegacyRandom::new(77);
    let mut expected_level = LegacyRandom::new(77);
    let mut w_rng = LegacyRandom::new(88);
    let mut expected_wearer = LegacyRandom::new(88);
    let out = soul_speed_tick(pos, moved, width, false, false, &mut l_rng, &mut w_rng);
    let _ = expected_level.next_float();
    assert_eq!(out, (None, None));
    assert_eq!(l_rng.next_long(), expected_level.next_long());
    assert_eq!(w_rng.next_long(), expected_wearer.next_long());
}

/// A pack's `repair_with_xp` gated on swords: `Enchantment.itemContext`
/// hands the repaired stack to the conditions as `LootContextParams.TOOL`,
/// so the sword repairs at twice the xp and the axe at the plain rate.
#[test]
fn mending_repair_judges_match_tool_by_the_repaired_stack() {
    let files = [(
        "enchantment/pack:xp_repair".to_owned(),
        vec![
            br#"{"description":"xp repair","supported_items":"minecraft:diamond_sword","slots":["mainhand"],"effects":{"minecraft:repair_with_xp":[{"effect":{"type":"minecraft:multiply","factor":2.0},"requirements":{"type":"minecraft:match_tool","predicate":{"items":"minecraft:diamond_sword"}}}]}}"#
                .to_vec(),
        ],
    )];
    let root = std::env::temp_dir().join(format!(
        "horizon-mending-tool-context-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let e = Enchantments::load_with(&root, &PackOverlay::new(&files), &defaults).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    let gated = |id: &str| {
        let mut stack = ItemStack::new(id, 1);
        stack.damage = 20;
        stack.set_crafting_enchantments(vec![("pack:xp_repair".into(), 1)]);
        stack
    };
    let mut random = LegacyRandom::new(7);
    let items = Items::empty();
    // The sword matches: 5 xp repairs 10 of the stack's 20 damage and uses
    // it all up; 2 damage would eat 1 xp (2 * 5 / 10, vanilla's integer
    // order) and leave 4.
    let sword = gated("minecraft:diamond_sword");
    let to_repair = repair_from_xp(&e, &items, &sword, 5, &Default::default(), &mut random);
    assert_eq!(to_repair, 10);
    assert_eq!(repaired_and_left(5, sword.damage, to_repair), (10, 0));
    assert_eq!(repaired_and_left(5, 2, to_repair), (2, 4));
    // The axe matches no tool condition: 1 xp per damage point, so 5 xp
    // repairs 5 damage; 2 damage would eat 2 xp and leave 3.
    let axe = gated("minecraft:diamond_axe");
    let to_repair = repair_from_xp(&e, &items, &axe, 5, &Default::default(), &mut random);
    assert_eq!(to_repair, 5);
    assert_eq!(repaired_and_left(5, axe.damage, to_repair), (5, 0));
    assert_eq!(repaired_and_left(5, 2, to_repair), (2, 3));
    // `minecraft:multiply` draws nothing: the level RNG is untouched.
    assert_eq!(random.next_long(), LegacyRandom::new(7).next_long());
}

#[test]
fn weapon_post_attack_judges_each_attacker_and_victim() {
    use super::{EffectContext, weapon_post_attack};

    let plain = Enchantments::default();
    assert!(!plain.has_native_post_attack());

    let blade_def = serde_json::json!({
        "description": "Blade",
        "supported_items": "minecraft:iron_sword",
        "weight": 1,
        "max_level": 2,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "anvil_cost": 1,
        "slots": ["mainhand"],
        "effects": {
            "minecraft:post_attack": [
                {
                    "enchanted": "attacker",
                    "affected": "victim",
                    "effect": {"type": "minecraft:ignite", "duration": 4.0}
                },
                {
                    "enchanted": "attacker",
                    "affected": "victim",
                    "effect": {"type": "example:mark", "power": 3},
                    "requirements": {
                        "condition": "minecraft:all_of",
                        "terms": [
                            {
                                "condition": "minecraft:entity_properties",
                                "entity": "attacker",
                                "predicate": {"type": "minecraft:zombie"}
                            },
                            {
                                "condition": "minecraft:entity_properties",
                                "entity": "this",
                                "predicate": {"type": "minecraft:player"}
                            }
                        ]
                    }
                },
                {
                    "enchanted": "attacker",
                    "affected": "victim",
                    "effect": {"type": "example:player_only"},
                    "requirements": {
                        "condition": "minecraft:damage_source_properties",
                        "predicate": {
                            "tags": [{"id": "minecraft:is_player_attack", "expected": true}]
                        }
                    }
                }
            ]
        }
    });
    let helm_def = serde_json::json!({
        "description": "Helm",
        "supported_items": "minecraft:iron_helmet",
        "weight": 1,
        "max_level": 1,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "anvil_cost": 1,
        "slots": ["head"],
        "effects": {
            "minecraft:post_attack": [
                {
                    "enchanted": "attacker",
                    "affected": "victim",
                    "effect": {"type": "example:helm_only"}
                }
            ]
        }
    });

    let mut enchantments = Enchantments::default()
        .with_entries([("example:blade", &blade_def), ("example:helm", &helm_def)])
        .unwrap()
        .unwrap();
    enchantments.damage_tags.insert(
        "minecraft:is_player_attack".to_owned(),
        [
            "minecraft:player_attack".to_owned(),
            "minecraft:spear".to_owned(),
        ]
        .into_iter()
        .collect(),
    );
    assert!(enchantments.has_native_post_attack());

    let levels: Vec<(Arc<str>, u32)> = vec![
        (Arc::from("example:blade"), 2),
        (Arc::from("example:helm"), 1),
    ];

    // 1) Player -> Mob (include_builtin = true): gets ignite + player_only; helm skipped.
    let ctx_pm = EffectContext {
        this: Some("minecraft:zombie"),
        attacker: Some("minecraft:player"),
        direct_attacker: Some("minecraft:player"),
        is_direct: true,
        damage_type: Some("minecraft:player_attack"),
        ..Default::default()
    };
    let mut rng = LegacyRandom::new(1);
    let out_pm = weapon_post_attack(&enchantments, &levels, &ctx_pm, &mut rng, true);
    assert_eq!(out_pm.ignite, 4.0);
    let kinds_pm: Vec<&str> = out_pm.hook_calls.iter().map(|c| c.1.as_str()).collect();
    assert_eq!(kinds_pm, ["example:player_only"]);

    // 2) Player -> Player (include_builtin = false): no built-in ignite; gets player_only.
    let ctx_pp = EffectContext {
        this: Some("minecraft:player"),
        attacker: Some("minecraft:player"),
        direct_attacker: Some("minecraft:player"),
        is_direct: true,
        damage_type: Some("minecraft:player_attack"),
        ..Default::default()
    };
    let out_pp = weapon_post_attack(&enchantments, &levels, &ctx_pp, &mut rng, false);
    assert_eq!(out_pp.ignite, 0.0);
    let kinds_pp: Vec<&str> = out_pp.hook_calls.iter().map(|c| c.1.as_str()).collect();
    assert_eq!(kinds_pp, ["example:player_only"]);

    // 3) Mob -> Mob (mob_attack): neither zombie->player nor player_only passes; no built-in.
    let ctx_mm = EffectContext {
        this: Some("minecraft:skeleton"),
        attacker: Some("minecraft:zombie"),
        direct_attacker: Some("minecraft:zombie"),
        is_direct: true,
        damage_type: Some("minecraft:mob_attack"),
        ..Default::default()
    };
    let out_mm = weapon_post_attack(&enchantments, &levels, &ctx_mm, &mut rng, false);
    assert_eq!(out_mm.ignite, 0.0);
    assert!(out_mm.hook_calls.is_empty());

    // 4) Mob -> Player (mob_attack): zombie->player mark passes; player_only and helm stay silent.
    let ctx_mp = EffectContext {
        this: Some("minecraft:player"),
        attacker: Some("minecraft:zombie"),
        direct_attacker: Some("minecraft:zombie"),
        is_direct: true,
        damage_type: Some("minecraft:mob_attack"),
        ..Default::default()
    };
    let out_mp = weapon_post_attack(&enchantments, &levels, &ctx_mp, &mut rng, false);
    assert_eq!(out_mp.ignite, 0.0);
    let kinds_mp: Vec<&str> = out_mp.hook_calls.iter().map(|c| c.1.as_str()).collect();
    assert_eq!(kinds_mp, ["example:mark"]);
    assert_eq!(out_mp.hook_calls[0].3, 2);
}
