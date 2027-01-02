//! A projectile's hit running the firing weapon's enchantment effects:
//! the mob victim's stuck-arrow count (`AbstractArrow.onHitEntity`), the
//! weapon's attacker-side `minecraft:post_attack` effects
//! (`doPostAttackEffectsWithItemSource`) and its datapack
//! `minecraft:hit_block` effects (`hitBlockEnchantmentEffects`).
use super::*;
use crate::game::{Audio, Options, Progress, Settings, load_resources};
use horizon_client::{arrows::ArrowEvent, chunk::Chunk, items::ItemStack, motion::PlayerMotion};
use horizon_core::position::{BlockPos, ChunkPos};
use std::sync::Arc;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.game_dir = Some(
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("hit-effects-{:?}", std::thread::current().id())),
    );
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.native_lifecycle
        .begin_open(mod_api::Authority::IntegratedServer);
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
    game.creative = true;
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("tick freeze"));
    assert!(game.run_command("fill 0 198 0 15 199 15 stone"));
    test(&mut game);
}

/// A data pack with bow damage, post-attack and hit-block effects, installed
/// the way a world's data packs load. Returns the pack root to remove after.
fn install_hit_effects(game: &mut Game<'_>) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "horizon-hit-effects-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let pack = root.join("datapacks/effects");
    let definitions = pack.join("data/testhit/enchantment");
    std::fs::create_dir_all(&definitions).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"hit effects fixture"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("datapacks.json"),
        r#"{"enabled":["file/effects"],"disabled":[]}"#,
    )
    .unwrap();
    let base = |effects: serde_json::Value| {
        serde_json::json!({
            "description": "Hit fixture", "supported_items": "minecraft:bow", "weight": 1,
            "max_level": 1,
            "min_cost": {"base": 1, "per_level_above_first": 0},
            "max_cost": {"base": 1, "per_level_above_first": 0},
            "anvil_cost": 1, "slots": ["mainhand"], "effects": effects,
        })
    };
    std::fs::write(
        definitions.join("damage_by_biome.json"),
        serde_json::to_vec(&base(serde_json::json!({
            "minecraft:damage": [{
                "effect": {"type": "minecraft:add", "value": 3.0},
                "requirements": {"type": "minecraft:random_chance", "chance": {
                    "type": "minecraft:environment_attribute", "attribute": "minecraft:audio/music_volume"
                }},
            }],
        })))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        definitions.join("flame_on_hit.json"),
        serde_json::to_vec(&base(serde_json::json!({
            "minecraft:post_attack": [{
                "effect": {"type": "minecraft:ignite",
                           "duration": {"type": "minecraft:linear", "base": 4.0, "per_level_above_first": 4.0}},
                "enchanted": "attacker", "affected": "victim",
            }],
        })))
        .unwrap(),
    )
    .unwrap();
    // The same ignite, gated on the victim's position (x in [4, 5]): it
    // fires only where ORIGIN (the victim) satisfies the `location_check`.
    std::fs::write(
        definitions.join("flame_on_hit_located.json"),
        serde_json::to_vec(&base(serde_json::json!({
            "minecraft:post_attack": [{
                "effect": {"type": "minecraft:ignite",
                           "duration": {"type": "minecraft:linear", "base": 4.0, "per_level_above_first": 4.0}},
                "enchanted": "attacker", "affected": "victim",
                "requirements": {"type": "minecraft:location_check",
                                 "predicate": {"position": {"x": {"min": 4.0, "max": 5.0}}}},
            }],
        })))
        .unwrap(),
    )
    .unwrap();
    // The same bolt, gated on the hit location (x in [4, 5]).
    std::fs::write(
        definitions.join("storm_on_block_located.json"),
        serde_json::to_vec(&base(serde_json::json!({
            "minecraft:hit_block": [{
                "effect": {"type": "minecraft:summon_entity", "entity": "minecraft:lightning_bolt"},
                "requirements": {"type": "minecraft:location_check",
                                 "predicate": {"position": {"x": {"min": 4.0, "max": 5.0}}}},
            }],
        })))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        definitions.join("storm_on_block.json"),
        serde_json::to_vec(&base(serde_json::json!({
            "minecraft:hit_block": [{
                "effect": {"type": "minecraft:summon_entity", "entity": "minecraft:lightning_bolt"},
            }],
        })))
        .unwrap(),
    )
    .unwrap();
    game.world_root = root.clone();
    let stack = game.reload_datapacks(false, &[]).unwrap();
    let resources = game.options.resources.clone();
    game.world_tables = game
        .stage_world_tables(&stack, false, &resources)
        .unwrap()
        .0;
    assert!(
        game.stations()
            .enchantments
            .get("testhit:flame_on_hit")
            .is_some()
    );
    assert!(
        game.stations()
            .enchantments
            .get("testhit:storm_on_block")
            .is_some()
    );
    assert!(
        game.stations()
            .enchantments
            .get("testhit:flame_on_hit_located")
            .is_some()
    );
    assert!(
        game.stations()
            .enchantments
            .get("testhit:storm_on_block_located")
            .is_some()
    );
    root
}

fn bow_with(enchantment: Option<(&str, u32)>) -> ItemStack {
    let mut bow = ItemStack::new("minecraft:bow", 1);
    if let Some((id, level)) = enchantment {
        bow.data_mut().enchantments = vec![(id.into(), level)];
    }
    bow
}

fn pig(game: &mut Game<'_>, n: i32, x: f64, z: f64) -> u32 {
    assert!(game.run_command(&format!(
        "summon pig {x} 200 {z} {{UUID:[I;131,0,0,{n}],NoAI:1b,NoGravity:1b,Health:10f}}",
    )));
    game.mobs
        .iter()
        .find(|m| game.persist.uuid_of(m.id) == Some([131, 0, 0, n]))
        .map(|m| m.id)
        .unwrap()
}

/// `Enchantment.damageContext` uses the victim's position. Music volume
/// is 1 in plains and 0 in a pale garden, so neither roll depends on luck.
#[test]
#[ignore = "daily"]
fn weapon_damage_samples_the_victims_environment() {
    with_game(|game| {
        let root = install_hit_effects(game);
        assert!(game.run_command("fillbiome 0 200 0 15 207 15 pale_garden"));
        assert!(game.run_command("fillbiome 0 200 0 7 207 7 plains"));
        let plains = pig(game, 1, 4.5, 4.5);
        let garden = pig(game, 2, 10.5, 10.5);
        game.inventory[game.selected] = Some(bow_with(Some(("testhit:damage_by_biome", 1))));
        assert_eq!(
            game.enchanted_damage("minecraft:pig", 2.0, Some(plains)),
            5.0
        );
        assert_eq!(
            game.enchanted_damage("minecraft:pig", 2.0, Some(garden)),
            2.0
        );
        std::fs::remove_dir_all(root).unwrap();
    });
}

/// `AbstractArrow.onHitEntity`: an arrow that hurt a mob leaves one stuck
/// in it, as it does a player.
#[test]
#[ignore = "daily"]
fn an_arrow_that_hurts_a_mob_leaves_an_arrow_stuck_in_it() {
    with_game(|game| {
        let victim = pig(game, 1, 4.5, 4.5);
        assert!(
            game.run_command("summon arrow 4.5 200.5 2.5 {UUID:[I;131,0,0,9],Motion:[0d,0d,2d]}",)
        );
        game.tick_projectiles().unwrap();
        let mob = game.mobs.iter().find(|m| m.id == victim).unwrap();
        assert!(mob.health < 10.0, "the arrow hurt the pig: {}", mob.health);
        assert_eq!(mob.extra.stuck.arrows, 1, "one arrow stuck in the pig");
    });
}

/// `doPostAttackEffectsWithItemSource`: the firing weapon's attacker-side
/// post-attack effects land on the victim (a data pack's ignite on a bow).
#[test]
#[ignore = "daily"]
fn a_projectile_runs_its_weapons_post_attack_effects_on_the_victim() {
    with_game(|game| {
        let root = install_hit_effects(game);
        let lit = pig(game, 2, 4.5, 4.5);
        let plain = pig(game, 3, 8.5, 4.5);
        let outside = pig(game, 4, 8.5, 8.5);
        for (victim, weapon) in [
            (lit, bow_with(Some(("testhit:flame_on_hit_located", 1)))),
            (plain, bow_with(None)),
            (outside, bow_with(Some(("testhit:flame_on_hit_located", 1)))),
        ] {
            let mut arrow = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::new(4.5, 201.0, 4.5),
                Some(Who::Player),
            );
            arrow.arrow.as_mut().unwrap().fired_from_weapon = Some(weapon);
            game.shot_post_attack(
                &arrow,
                Who::Mob(victim),
                "minecraft:arrow",
                "minecraft:arrow",
            );
        }
        let fire = |id| game.mobs.iter().find(|m| m.id == id).unwrap().fire_ticks;
        assert_eq!(fire(lit), 80, "4 seconds of fire from the bow's effect");
        assert_eq!(fire(plain), 0, "a plain bow lights nothing");
        assert_eq!(
            fire(outside),
            0,
            "the location-gated effect does not fire outside its bound"
        );
        game.creative = false;
        let mut trident = ItemStack::new("minecraft:trident", 1);
        trident.data_mut().enchantments = vec![("testhit:flame_on_hit".into(), 1)];
        for (owner, direct, burns) in [
            (None, "minecraft:arrow", false),
            (None, "minecraft:trident", true),
            (Some(Who::Mob(u32::MAX)), "minecraft:trident", true),
        ] {
            game.player.as_mut().unwrap().fire_ticks = 0;
            game.projectile_weapon_post_attack(owner, &trident, Who::Player, direct, direct);
            assert_eq!(game.player.as_ref().unwrap().fire_ticks > 0, burns);
        }
        std::fs::remove_dir_all(root).unwrap();
    });
}

/// `hitBlockEnchantmentEffects`: a datapack hit-block effect on the firing
/// weapon runs at the clamped hit location; a plain weapon's does not.
#[test]
#[ignore = "daily"]
fn a_stuck_arrow_runs_its_weapons_hit_block_effects() {
    with_game(|game| {
        let root = install_hit_effects(game);
        assert!(game.bolts.is_empty());
        for weapon in [
            bow_with(Some(("testhit:storm_on_block_located", 1))),
            bow_with(None),
        ] {
            game.arrow_event(
                Vec3::new(4.5, 200.5, 4.5),
                ArrowEvent::HitBlock {
                    pos: BlockPos::new(4, 200, 4),
                    location: Vec3::new(4.25, 200.25, 4.75),
                    weapon,
                    projectile: "minecraft:arrow",
                    owner: Some(Who::Player),
                    guest: None,
                },
            );
        }
        assert_eq!(game.bolts.len(), 1, "only the enchanted bow strikes");
        // The same located effect struck at x=9.25: outside its bound, no bolt.
        game.arrow_event(
            Vec3::new(9.5, 200.5, 4.5),
            ArrowEvent::HitBlock {
                pos: BlockPos::new(9, 200, 4),
                location: Vec3::new(9.25, 200.25, 4.75),
                weapon: bow_with(Some(("testhit:storm_on_block_located", 1))),
                projectile: "minecraft:arrow",
                owner: Some(Who::Player),
                guest: None,
            },
        );
        assert_eq!(
            game.bolts.len(),
            1,
            "the location-gated effect does not fire outside its bound"
        );
        assert_eq!(
            game.bolts[0].at,
            [4.25, 200.25, 4.75],
            "at the hit location clamped into the block, not its centre"
        );
        std::fs::remove_dir_all(root).unwrap();
    });
}

/// `LargeFireball.onHit` and `WitherSkull.onHit` hurt what they struck before
/// they explode, so the explosion destroys what that hurt made drop. What the
/// explosion itself kills drops after it listed the entities, and stays.
#[test]
#[ignore = "daily"]
fn an_exploding_shot_destroys_the_loot_of_its_own_hit() {
    with_game(|game| {
        game.load_server_loot();
        let held =
            "equipment:{mainhand:{id:\"minecraft:stone\",count:1}},drop_chances:{mainhand:2f}";
        let chest = "oak_chest_boat 4.5 200 8.5 {Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}";
        for shot in ["fireball", "wither_skull"] {
            for (victim, kept) in [
                (
                    format!("villager 4.5 200 8.5 {{NoAI:1b,Health:1f,{held}}}"),
                    0,
                ),
                (
                    format!("villager 4.5 200 8.5 {{NoAI:1b,Health:10f,{held}}}"),
                    1,
                ),
                (chest.to_owned(), 0),
            ] {
                assert!(game.run_command(&format!("summon {victim}")));
                assert!(game.run_command(&format!(
                    "summon {shot} 2.5 200.3 8.5 {{Motion:[1.5d,0d,0d]}}"
                )));
                for _ in 0..4 {
                    game.tick_projectiles_now().unwrap();
                }
                game.tick_creatures().unwrap();
                assert!(game.boats.is_empty(), "{shot}: {victim}");
                assert!(!game.mobs.iter().any(|m| m.alive()), "{shot}: {victim}");
                let stones = game
                    .dropped
                    .iter()
                    .filter(|i| i.stack.item.as_ref() == "minecraft:stone")
                    .count();
                assert_eq!(stones, kept, "{shot}: {victim}");
                game.mobs.clear();
                game.dropped.clear();
            }
        }
    });
}
