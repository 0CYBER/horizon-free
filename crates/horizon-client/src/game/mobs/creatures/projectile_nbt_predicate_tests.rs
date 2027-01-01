//! An entity predicate's `nbt` on a projectile: `NbtPredicate.getEntityTagToCompare`
//! is the projectile's `saveWithoutId`, so `player_hurt_entity`'s
//! `damage.type.direct_entity` and `target_hit`'s `projectile` can test it.
use super::*;
use crate::game::native_machines::tests::server_game;
use horizon_client::mobs::Mob;
use horizon_client::motion::PlayerMotion;
use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};

const ID: &str = "testmod:projectile_nbt";

/// A game with the player at the origin and one advancement whose criteria
/// are `criteria` (JSON object members), loaded from a scratch data pack.
fn with_criteria(name: &str, criteria: &str, test: impl FnOnce(&mut Game<'_>)) {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.options.dedicated = None;
    game.build_registries();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    game.level.player_uuid = Some([0, 0, 0, 1]);
    load_criteria(&mut game, name, criteria);
    test(&mut game);
}

/// Loads the one advancement of [`with_criteria`] into `game`.
fn load_criteria(game: &mut Game<'_>, name: &str, criteria: &str) {
    let scratch =
        std::env::temp_dir().join(format!("projectile-nbt-{name}-{}", std::process::id()));
    let dir = scratch.join("data/testmod/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    let names: Vec<String> = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(
        &format!("{{{criteria}}}"),
    )
    .unwrap()
    .keys()
    .map(|k| format!("[\"{k}\"]"))
    .collect();
    std::fs::write(
        dir.join("projectile_nbt.json"),
        format!(
            "{{\"criteria\": {{{criteria}}}, \"requirements\": [{}]}}",
            names.join(",")
        ),
    )
    .unwrap();
    game.adv.tree = Arc::new(horizon_client::advancements::Tree::load(
        &scratch.join("data"),
    ));
    std::fs::remove_dir_all(scratch).unwrap();
}

/// The player's snowball hits a zombie: `player_hurt_entity`'s direct entity
/// carries the snowball's saved `Item`, so a pattern naming a snowball
/// matches and one naming an egg does not.
#[test]
#[ignore = "daily"]
fn a_thrown_snowball_is_tested_by_its_saved_item() {
    let criteria = r#"
        "snowball": {"trigger": "minecraft:player_hurt_entity", "conditions": {"damage":
            {"type": {"direct_entity": {"minecraft:nbt": "{Item:{id:\"minecraft:snowball\"}}"}}}}},
        "egg": {"trigger": "minecraft:player_hurt_entity", "conditions": {"damage":
            {"type": {"direct_entity": {"minecraft:nbt": "{Item:{id:\"minecraft:egg\"}}"}}}}}"#;
    with_criteria("snowball", criteria, |game| {
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(90, zombie, Vec3::new(2.5, 64.0, 0.5), 0.0));
        let snowball = Projectile::new(
            ProjectileKind::Snowball,
            Vec3::new(2.0, 65.0, 0.5),
            Some(Who::Player),
        );
        game.projectile_hit(
            &snowball,
            Hit::Entity {
                who: Who::Mob(90),
                at: snowball.position,
            },
        )
        .unwrap();
        assert!(game.adv.progress.has(ID, "snowball"));
        assert!(!game.adv.progress.has(ID, "egg"));
    });
}

/// The player's snowball on a target block: `target_hit`'s projectile is
/// tested by its saved compound too.
#[test]
#[ignore = "daily"]
fn a_target_hit_tests_the_projectile_compound() {
    let criteria = r#"
        "snowball": {"trigger": "minecraft:target_hit", "conditions": {"projectile":
            {"type": "minecraft:entity_properties", "entity": "this",
             "predicate": {"minecraft:nbt": "{Item:{id:\"minecraft:snowball\"}}"}}}},
        "egg": {"trigger": "minecraft:target_hit", "conditions": {"projectile":
            {"type": "minecraft:entity_properties", "entity": "this",
             "predicate": {"minecraft:nbt": "{Item:{id:\"minecraft:egg\"}}"}}}}"#;
    with_criteria("target", criteria, |game| {
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:target")
            .unwrap();
        game.world.set(2, 64, 0, state).unwrap();
        let snowball = Projectile::new(
            ProjectileKind::Snowball,
            Vec3::new(2.0, 64.5, 0.5),
            Some(Who::Player),
        );
        game.projectile_hit(
            &snowball,
            Hit::Block {
                pos: [2, 64, 0],
                at: Vec3::new(2.0, 64.5, 0.5),
                face: [-1, 0, 0],
            },
        )
        .unwrap();
        assert_eq!(game.stats.get("custom", "minecraft:target_hit"), 1);
        assert!(game.adv.progress.has(ID, "snowball"));
        assert!(!game.adv.progress.has(ID, "egg"));
    });
}

/// With no criterion that may test `nbt`, a projectile's view is built
/// without its compound: the save is not run.
#[test]
#[ignore = "daily"]
fn no_nbt_criterion_builds_no_compound() {
    let criteria = r#"
        "any": {"trigger": "minecraft:target_hit", "conditions": {}}"#;
    with_criteria("none", criteria, |game| {
        let view = game.projectile_view("minecraft:snowball", Vec3::ZERO, |_| {
            panic!("no criterion asks for the compound")
        });
        assert_eq!(view.nbt, None);
    });
}

/// A crit arrow flies into a target block: `TargetBlock.onProjectileHit` runs
/// inside `super.onHitBlock`, before `AbstractArrow.onHitBlock` sticks the
/// arrow and clears its crit, so `target_hit` sees it still flying.
#[test]
#[ignore = "daily"]
fn an_arrow_on_a_target_is_tested_as_it_struck() {
    let criteria = r#"
        "flying": {"trigger": "minecraft:target_hit", "conditions": {"projectile":
            {"type": "minecraft:entity_properties", "entity": "this",
             "predicate": {"minecraft:nbt": "{crit:1b,inGround:0b}"}}}},
        "stuck": {"trigger": "minecraft:target_hit", "conditions": {"projectile":
            {"type": "minecraft:entity_properties", "entity": "this",
             "predicate": {"minecraft:nbt": "{inGround:1b}"}}}}"#;
    with_criteria("arrow-target", criteria, |game| {
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:target")
            .unwrap();
        game.world.set(3, 64, 0, state).unwrap();
        let mut arrow = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: true,
                effect: None,
            },
            Vec3::new(0.5, 64.5, 0.5),
            Some(Who::Player),
        );
        arrow.id = 300;
        arrow.velocity = Vec3::new(1.5, 0.0, 0.0);
        game.creatures.projectiles.push(arrow);
        for _ in 0..4 {
            game.tick_projectiles_now().unwrap();
        }
        assert_eq!(game.stats.get("custom", "minecraft:target_hit"), 1);
        assert!(game.adv.progress.has(ID, "flying"));
        assert!(!game.adv.progress.has(ID, "stuck"));
        // The arrow itself has stuck all the same.
        let stuck = game
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id == 300)
            .unwrap();
        assert!(stuck.arrow.as_ref().unwrap().in_ground);
        assert!(!stuck.critical());
    });
}

/// An arrow that strikes a target on its first tick: the rest of that tick
/// (`Projectile.tick`'s `hasBeenShot`, `Entity.baseTick`'s fire countdown)
/// runs after `stepMoveAndHit` in vanilla, so the target sees neither.
#[test]
#[ignore = "daily"]
fn a_target_sees_the_arrow_before_its_tick_ends() {
    let criteria = r#"
        "fresh": {"trigger": "minecraft:target_hit", "conditions": {"projectile":
            {"type": "minecraft:entity_properties", "entity": "this",
             "predicate": {"minecraft:nbt": "{HasBeenShot:0b,Fire:100s}"}}}},
        "ticked": {"trigger": "minecraft:target_hit", "conditions": {"projectile":
            {"type": "minecraft:entity_properties", "entity": "this",
             "predicate": {"minecraft:nbt": "{HasBeenShot:1b}"}}}}"#;
    with_criteria("arrow-first-tick", criteria, |game| {
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:target")
            .unwrap();
        game.world.set(3, 64, 0, state).unwrap();
        let mut arrow = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Vec3::new(1.5, 64.5, 0.5),
            Some(Who::Player),
        );
        arrow.id = 303;
        arrow.velocity = Vec3::new(1.6, 0.0, 0.0);
        arrow.arrow.as_mut().unwrap().fire_ticks = 100;
        game.creatures.projectiles.push(arrow);
        game.tick_projectiles_now().unwrap();
        assert_eq!(game.stats.get("custom", "minecraft:target_hit"), 1);
        assert!(game.adv.progress.has(ID, "fresh"));
        assert!(!game.adv.progress.has(ID, "ticked"));
        // The arrow itself has finished its tick all the same.
        let a = game
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id == 303)
            .unwrap()
            .arrow
            .as_ref()
            .unwrap();
        assert!(a.has_been_shot);
        assert_eq!(a.fire_ticks, 99);
    });
}

/// A zombie at one health and the player's arrow that kills it, `crit` as given.
fn arrow_kill(game: &mut Game<'_>, critical: bool) {
    let zombie = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    let mut m = Mob::new(91, zombie, Vec3::new(2.5, 64.0, 0.5), 0.0);
    m.health = 1.0;
    game.mobs.push(m);
    shoot_zombie(game, 301, critical);
}

/// The player's arrow `id` (`crit` as given) lands on zombie 91.
fn shoot_zombie(game: &mut Game<'_>, id: u32, critical: bool) {
    let mut arrow = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical,
            effect: None,
        },
        Vec3::new(2.0, 64.9, 0.5),
        Some(Who::Player),
    );
    arrow.id = id;
    arrow.velocity = Vec3::new(1.5, 0.0, 0.0);
    game.projectile_hit(
        &arrow,
        Hit::Entity {
            who: Who::Mob(91),
            at: arrow.position,
        },
    )
    .unwrap();
}

/// `player_killed_entity` is credited after the hit, from the mob's recorded
/// damage: its `killing_blow.direct_entity` is still the arrow's compound as it hit.
#[test]
#[ignore = "daily"]
fn a_kill_by_arrow_tests_the_arrow_compound() {
    let criteria = r#"
        "crit": {"trigger": "minecraft:player_killed_entity", "conditions": {"killing_blow":
            {"direct_entity": {"minecraft:nbt": "{crit:1b}"}}}},
        "plain": {"trigger": "minecraft:player_killed_entity", "conditions": {"killing_blow":
            {"direct_entity": {"minecraft:nbt": "{crit:0b}"}}}}"#;
    with_criteria("arrow-kill", criteria, |game| {
        arrow_kill(game, true);
        let m = game.mobs.iter().find(|m| m.id == 91).unwrap().clone();
        assert!(!m.alive());
        game.mob_died(&m);
        assert_eq!(game.stats.get("custom", "minecraft:mob_kills"), 1);
        assert!(game.adv.progress.has(ID, "crit"));
        assert!(!game.adv.progress.has(ID, "plain"));
    });
}

#[test]
#[ignore = "daily"]
fn wind_and_water_kills_keep_the_direct_projectiles_compound() {
    let water = horizon_client::items::ItemStack::new("minecraft:splash_potion", 1)
        .with_potion("minecraft:water");
    for (shot, victim) in [
        (ProjectileKind::WindCharge, "minecraft:pig"),
        (ProjectileKind::potion(water), "minecraft:blaze"),
    ] {
        let criteria = r#"
            "owned": {"trigger": "minecraft:player_killed_entity", "conditions": {"killing_blow":
                {"direct_entity": {"minecraft:nbt": "{Owner:[I;0,0,0,1]}"}}}}"#;
        with_criteria("splash-kill", criteria, |game| {
            let at = Vec3::new(2.5, 64.0, 0.5);
            let mut mob = Mob::new(
                91,
                game.res.mob_types().get(victim).unwrap().clone(),
                at,
                0.0,
            );
            mob.health = 1.0;
            game.mobs.push(mob);
            let mut p = Projectile::new(shot, at, Some(Who::Player));
            p.id = 301;
            p.owner_uuid = game.level.player_uuid;
            game.projectile_hit(
                &p,
                Hit::Entity {
                    who: Who::Mob(91),
                    at,
                },
            )
            .unwrap();
            let dead = game.mobs.iter().find(|m| m.id == 91).unwrap().clone();
            assert!(!dead.alive(), "{victim}");
            game.mob_died(&dead);
            assert!(game.adv.progress.has(ID, "owned"), "{victim}");
        });
    }
}

/// The compound belongs to the hit that is recorded: a crit arrow that only
/// wounds, then a plain one that kills, and the killing blow is the plain one.
#[test]
#[ignore = "daily"]
fn the_killing_arrow_is_tested_not_an_earlier_one() {
    let criteria = r#"
        "crit": {"trigger": "minecraft:player_killed_entity", "conditions": {"killing_blow":
            {"direct_entity": {"minecraft:nbt": "{crit:1b}"}}}},
        "plain": {"trigger": "minecraft:player_killed_entity", "conditions": {"killing_blow":
            {"direct_entity": {"minecraft:nbt": "{crit:0b}"}}}}"#;
    with_criteria("arrow-later", criteria, |game| {
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(91, zombie, Vec3::new(2.5, 64.0, 0.5), 0.0));
        shoot_zombie(game, 301, true);
        let i = game.mobs.iter().position(|m| m.id == 91).unwrap();
        assert!(game.mobs[i].alive());
        // Past the hurt cooldown, and one health left for the second arrow.
        game.mobs[i].health = 1.0;
        game.mobs[i].invulnerable = 0;
        game.mobs[i].invulnerable_time = 0;
        shoot_zombie(game, 302, false);
        let m = game.mobs.iter().find(|m| m.id == 91).unwrap().clone();
        assert!(!m.alive());
        game.mob_died(&m);
        assert_eq!(game.stats.get("custom", "minecraft:mob_kills"), 1);
        assert!(game.adv.progress.has(ID, "plain"));
        assert!(!game.adv.progress.has(ID, "crit"));
    });
}

/// A projectile's compound carries its riders under `Passengers`, as
/// `Entity.saveWithoutId` writes them, and `/data get` reads them once.
#[test]
#[ignore = "daily"]
fn a_projectile_compound_carries_its_passengers() {
    with_criteria("passengers", "", |game| {
        game.set_allow_commands(true);
        assert!(game.run_command(
            "summon minecraft:snowball 0.5 70 0.5 {NoGravity:1b,Passengers:[{id:\"minecraft:armor_stand\",NoGravity:1b}]}"
        ));
        let p = game
            .creatures
            .projectiles
            .iter()
            .find(|p| p.kind == ProjectileKind::Snowball)
            .unwrap()
            .clone();
        let riders = |tag: &horizon_core::nbt::Tag| match tag.get("Passengers") {
            Some(horizon_core::nbt::Tag::List(list)) => list.len(),
            _ => 0,
        };
        assert_eq!(riders(&game.projectile_nbt(&p).unwrap()), 1);
        let data = game
            .command_target_nbt(crate::game::commands::Target::Projectile(p.id))
            .unwrap();
        assert_eq!(riders(&data), 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_landed_snowball_keeps_its_rider_for_the_target() {
    let criteria = r#"
        "stand": {"trigger": "minecraft:target_hit", "conditions": {"projectile":
            {"type": "minecraft:entity_properties", "entity": "this",
             "predicate": {"minecraft:nbt": "{Passengers:[{id:\"minecraft:armor_stand\"}]}"}}}},
        "pig": {"trigger": "minecraft:target_hit", "conditions": {"projectile":
            {"type": "minecraft:entity_properties", "entity": "this",
             "predicate": {"minecraft:nbt": "{Passengers:[{id:\"minecraft:pig\"}]}"}}}}"#;
    with_criteria("rider-target", criteria, |game| {
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:target")
            .unwrap();
        game.world.set(3, 64, 0, state).unwrap();
        game.set_allow_commands(true);
        assert!(game.run_command(
            "summon minecraft:snowball 0.5 64.5 0.5 {NoGravity:1b,Motion:[1.0d,0d,0d],Passengers:[{id:\"minecraft:armor_stand\",Marker:1b,NoGravity:1b}]}"
        ));
        // The player's throw: `TargetBlock` credits only a player's projectile.
        let index = game
            .creatures
            .projectiles
            .iter()
            .position(|p| p.kind == ProjectileKind::Snowball)
            .unwrap();
        game.creatures.projectiles.update(index, |p| {
            p.owner = Some(Who::Player);
        });
        for _ in 0..4 {
            game.tick_projectiles_now().unwrap();
        }
        assert_eq!(game.stats.get("custom", "minecraft:target_hit"), 1);
        assert!(game.adv.progress.has(ID, "stand"));
        assert!(!game.adv.progress.has(ID, "pig"));
    });
}

fn passenger_kinds(tag: &horizon_core::nbt::Tag) -> Vec<String> {
    match tag.get("Passengers") {
        Some(horizon_core::nbt::Tag::List(list)) => {
            list.iter().filter_map(crate::entity_nbt::kind).collect()
        }
        _ => Vec::new(),
    }
}

/// A trident out of the list for its own tick still saves a non-mob rider.
#[test]
#[ignore = "daily"]
fn a_landed_trident_keeps_its_armor_stand_rider() {
    with_criteria("trident-rider", "", |game| {
        game.set_allow_commands(true);
        assert!(game.run_command(
            "summon minecraft:trident 0.5 70 0.5 {NoGravity:1b,Passengers:[{id:\"minecraft:armor_stand\",NoGravity:1b}]}"
        ));
        let t = game.tridents.remove(0);
        let tag = game.trident_nbt(&t, [0, 0, 0, 7]);
        assert_eq!(passenger_kinds(&tag), ["minecraft:armor_stand"]);
    });
}

/// `/damage <dragon> … minecraft:arrow by <snowball>`: the killing blow's direct
/// entity is the snowball the command named (`DamageSource.getDirectEntity`),
/// not an arrow derived from the damage type, and carries the snowball's compound.
#[test]
#[ignore = "daily"]
fn a_dragon_killed_by_damage_by_a_snowball_has_a_snowball_direct_entity() {
    let criteria = r#"
        "snowball": {"trigger": "minecraft:player_killed_entity", "conditions": {"killing_blow":
            {"direct_entity": {"minecraft:entity_type": "minecraft:snowball",
                               "minecraft:nbt": "{Item:{id:\"minecraft:snowball\"}}"}}}},
        "arrow": {"trigger": "minecraft:player_killed_entity", "conditions": {"killing_blow":
            {"direct_entity": {"minecraft:entity_type": "minecraft:arrow"}}}}"#;
    with_criteria("dragon-direct", criteria, |game| {
        game.set_allow_commands(true);
        game.spawn_remote_dragon(601, [1.0, 80.0, 1.0], 0.0);
        game.dragon.as_mut().unwrap().health = 1.0;
        assert!(game.run_command("summon minecraft:snowball 0.5 70 0.5 {NoGravity:1b}"));
        assert!(game.run_command(
            "damage @e[type=minecraft:ender_dragon,limit=1] 1000 minecraft:arrow by @e[type=minecraft:snowball,limit=1] from @s"
        ));
        assert_eq!(game.stats.get("custom", "minecraft:mob_kills"), 1);
        assert!(game.adv.progress.has(ID, "snowball"));
        assert!(!game.adv.progress.has(ID, "arrow"));
    });
}

/// A landed projectile lists its riders in boarding order, mob and non-mob
/// alike, as `Entity.saveWithoutId` walks `getPassengers`.
#[test]
#[ignore = "daily"]
fn a_landed_projectile_lists_mixed_riders_in_boarding_order() {
    with_criteria("rider-order", "", |game| {
        game.set_allow_commands(true);
        assert!(game.run_command(
            "summon minecraft:snowball 0.5 70 0.5 {NoGravity:1b,Passengers:[{id:\"minecraft:armor_stand\",NoGravity:1b},{id:\"minecraft:pig\",NoAI:1b}]}"
        ));
        let index = game
            .creatures
            .projectiles
            .iter()
            .position(|p| p.kind == ProjectileKind::Snowball)
            .unwrap();
        let landed = game.creatures.projectiles.remove(index);
        assert_eq!(
            passenger_kinds(&game.projectile_nbt(&landed).unwrap()),
            ["minecraft:armor_stand", "minecraft:pig"]
        );
    });
}

/// `/damage <dragon> … minecraft:explosion` without `by` has no direct entity
/// (`new DamageSource(type)`): no end crystal is derived from the damage type.
/// (A body hit by a non-explosion type without a player never lands, so an
/// arrow cannot kill this way.)
#[test]
#[ignore = "daily"]
fn a_dragon_killed_by_damage_without_by_has_no_direct_entity() {
    let criteria = r#"
        "crystal": {"trigger": "minecraft:player_killed_entity", "conditions": {"killing_blow":
            {"direct_entity": {"minecraft:entity_type": "minecraft:end_crystal"}}}},
        "none": {"trigger": "minecraft:player_killed_entity", "conditions": {"killing_blow":
            {"is_direct": true}}}"#;
    with_criteria("dragon-no-by", criteria, |game| {
        game.set_allow_commands(true);
        game.spawn_remote_dragon(601, [1.0, 80.0, 1.0], 0.0);
        game.dragon.as_mut().unwrap().health = 50.0;
        // The player wounds it first, so the kill is theirs.
        assert!(game.run_command(
            "damage @e[type=minecraft:ender_dragon,limit=1] 1 minecraft:generic by @s"
        ));
        assert!(game.run_command(
            "damage @e[type=minecraft:ender_dragon,limit=1] 1000 minecraft:explosion"
        ));
        assert_eq!(game.stats.get("custom", "minecraft:mob_kills"), 1);
        assert!(!game.adv.progress.has(ID, "crystal"));
    });
}

/// A projectile hits the player: `entity_hurt_player`'s direct entity is that
/// projectile (`DamageSource.getDirectEntity`), by its type and its compound, and
/// the source entity is still the shooter. `minecraft:spit` is not in
/// `#is_projectile`, but its source names the spit all the same.
#[test]
#[ignore = "daily"]
fn a_projectile_that_hurts_the_player_is_the_direct_entity() {
    let arrow = || ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: true,
        effect: None,
    };
    for (kind, id, compound) in [
        (arrow(), "minecraft:arrow", "{crit:1b}"),
        (
            ProjectileKind::SmallFireball,
            "minecraft:small_fireball",
            "{}",
        ),
        (ProjectileKind::LlamaSpit, "minecraft:llama_spit", "{}"),
    ] {
        let criteria = format!(
            r#"
        "struck": {{"trigger": "minecraft:entity_hurt_player", "conditions": {{"damage": {{"type":
            {{"is_direct": false,
              "direct_entity": {{"minecraft:entity_type": "{id}", "minecraft:nbt": "{compound}"}},
              "source_entity": {{"minecraft:entity_type": "minecraft:skeleton"}}}}}}}}}},
        "snowball": {{"trigger": "minecraft:entity_hurt_player", "conditions": {{"damage": {{"type":
            {{"direct_entity": {{"minecraft:entity_type": "minecraft:snowball"}}}}}}}}}},
        "shooter": {{"trigger": "minecraft:entity_hurt_player", "conditions": {{"damage": {{"type":
            {{"direct_entity": {{"minecraft:entity_type": "minecraft:skeleton"}}}}}}}}}}"#
        );
        with_criteria("player-struck", &criteria, |game| {
            let skeleton = game
                .res
                .mob_types()
                .get("minecraft:skeleton")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(92, skeleton, Vec3::new(4.5, 64.0, 0.5), 0.0));
            let mut shot =
                Projectile::new(kind.clone(), Vec3::new(1.0, 65.0, 0.5), Some(Who::Mob(92)));
            shot.id = 304;
            shot.velocity = Vec3::new(-1.5, 0.0, 0.0);
            game.projectile_hit(
                &shot,
                Hit::Entity {
                    who: Who::Player,
                    at: shot.position,
                },
            )
            .unwrap();
            let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
            game.record_combat(&events);
            assert!(game.adv.progress.has(ID, "struck"), "{id}");
            assert!(!game.adv.progress.has(ID, "snowball"), "{id}");
            assert!(!game.adv.progress.has(ID, "shooter"), "{id}");
        });
    }
}

/// `FireworkRocketEntity.dealExplosionDamage`: the bursting rocket is the
/// direct entity, with the compound it had in the air.
#[test]
#[ignore = "daily"]
fn a_bursting_rocket_is_tested_by_its_compound() {
    let criteria = r#"
        "burst": {"trigger": "minecraft:entity_hurt_player", "conditions": {"damage": {"type":
            {"is_direct": false, "direct_entity": {"minecraft:entity_type": "minecraft:firework_rocket",
             "minecraft:nbt": "{LifeTime:3}"}}}}},
        "other": {"trigger": "minecraft:entity_hurt_player", "conditions": {"damage": {"type":
            {"direct_entity": {"minecraft:nbt": "{LifeTime:4}"}}}}}"#;
    with_criteria("rocket-burst", criteria, |game| {
        let mut rocket =
            horizon_gameplay::fireworks::Rocket::remote(305, Vec3::new(1.5, 65.0, 0.5), Vec3::ZERO);
        rocket.lifetime = 3;
        rocket.life = 3;
        rocket.explosions.push(Default::default());
        game.rockets.push(rocket);
        game.tick_rockets();
        assert!(game.rockets.is_empty());
        let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
        game.record_combat(&events);
        assert!(game.adv.progress.has(ID, "burst"));
        assert!(!game.adv.progress.has(ID, "other"));
    });
}

/// Llama spit is not in `#is_projectile`: the source entity is still the llama that spat,
/// not whichever mob stands nearest the spit.
#[test]
#[ignore = "daily"]
fn llama_spit_names_its_llama_over_a_nearer_mob() {
    let criteria = r#"
        "llama": {"trigger": "minecraft:entity_hurt_player", "conditions": {"damage": {"type":
            {"source_entity": {"minecraft:entity_type": "minecraft:llama"}}}}},
        "zombie": {"trigger": "minecraft:entity_hurt_player", "conditions": {"damage": {"type":
            {"source_entity": {"minecraft:entity_type": "minecraft:zombie"}}}}}"#;
    with_criteria("spit-owner", criteria, |game| {
        for (id, kind, x) in [(92, "minecraft:llama", 6.5), (93, "minecraft:zombie", 1.0)] {
            let kind = game.res.mob_types().get(kind).unwrap().clone();
            game.mobs
                .push(Mob::new(id, kind, Vec3::new(x, 64.0, 0.5), 0.0));
        }
        let mut shot = Projectile::new(
            ProjectileKind::LlamaSpit,
            Vec3::new(1.0, 65.0, 0.5),
            Some(Who::Mob(92)),
        );
        shot.id = 304;
        game.projectile_hit(
            &shot,
            Hit::Entity {
                who: Who::Player,
                at: shot.position,
            },
        )
        .unwrap();
        let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
        game.record_combat(&events);
        assert!(game.adv.progress.has(ID, "llama"));
        assert!(!game.adv.progress.has(ID, "zombie"));
    });
}

/// A player's arrow on another player names the shooter as the source entity: a guest's on
/// the host, and the host's on a guest, where the host is set aside for the guest's turn.
#[test]
#[ignore = "daily"]
fn a_players_arrow_on_a_player_names_the_shooter_as_the_source() {
    use horizon_client::command::args::GameMode;
    let criteria = r#"
        "shot": {"trigger": "minecraft:entity_hurt_player", "conditions": {"damage": {"type":
            {"is_direct": false,
             "direct_entity": {"minecraft:entity_type": "minecraft:arrow"},
             "source_entity": {"minecraft:entity_type": "minecraft:player"}}}}}"#;
    crate::game::native_guest_turn_tests::with_guests(|game| {
        load_criteria(game, "player-shot", criteria);
        let at = Vec3::new(3.0, 64.0, 5.0);
        let mut host = PlayerMotion::new(game.motion, at).unwrap();
        host.entity_id = 11;
        game.player = Some(host);
        let mut guest = PlayerMotion::new(game.motion, at).unwrap();
        guest.entity_id = 13;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| {
                g.motion = Some(Box::new(guest));
                g.load_timeout = 0;
            })
            .unwrap();
        let shoot = |game: &mut Game<'_>, shooter: Option<u32>| {
            game.set_game_mode(GameMode::Creative);
            game.set_game_mode(GameMode::Survival);
            let mut shot = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::new(1.0, 65.0, 5.0),
                Some(Who::Player),
            );
            shot.id = 304;
            shot.guest = shooter;
            shot.velocity = Vec3::new(1.5, 0.0, 0.0);
            game.projectile_hit(
                &shot,
                Hit::Entity {
                    who: Who::Player,
                    at: shot.position,
                },
            )
            .unwrap();
            let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
            game.record_combat(&events);
            assert!(game.adv.progress.has(ID, "shot"), "shooter {shooter:?}");
        };
        shoot(game, Some(12));
        game.as_guest(13, |g| shoot(g, None)).unwrap();
    });
}
