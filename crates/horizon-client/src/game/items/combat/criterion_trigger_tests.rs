//! `PLAYER_HURT_ENTITY` at every player-caused mob hurt (melee, mace smash,
//! sweep, spear, thorns) and `ENTITY_HURT_PLAYER` for mob and environmental
//! player hurts, each exactly where `LivingEntity.hurtServer` fires them.
use crate::game::{
    Game,
    dragon::{Dragon, SPECIAL},
    native_machines::tests::server_game,
};
use horizon_client::{
    advancements::{Advancement, Criterion, Rewards, Tree},
    items::ItemStack,
    mobs::{Damage, DamageKind, Mob},
    motion::PlayerMotion,
};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_world::lazy_json::LazyJson;
use std::sync::Arc;

fn tree_with(criteria: &[(&str, &str, serde_json::Value)]) -> Tree {
    let mut tree = Tree::default();
    for (i, (id, trigger, conditions)) in criteria.iter().enumerate() {
        tree.list.push(Advancement {
            id: (*id).into(),
            parent: None,
            display: None,
            criteria: vec![Criterion {
                name: "hit".into(),
                trigger: (*trigger).into(),
                conditions: LazyJson::from(conditions.clone()),
            }],
            requirements: vec![vec!["hit".into()]],
            rewards: Rewards::default(),
        });
        tree.by_id.insert((*id).into(), i);
        tree.by_trigger
            .entry((*trigger).into())
            .or_default()
            .push((i, 0));
    }
    tree
}

fn game_with(criteria: &[(&str, &str, serde_json::Value)]) -> Game<'static> {
    // The borrowed-resources slot `server_game` takes, leaked so the
    // returned game is 'static, as the fixture's own wrapper used to do.
    let resources: &'static mut Option<Arc<crate::game::Resources>> = Box::leak(Box::new(None));
    let mut game = server_game(resources);
    game.options.dedicated = None;
    game.build_registries();
    let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap();
    player.entity_id = 7;
    game.player = Some(player);
    game.adv.tree = Arc::new(tree_with(criteria));
    game.adv.loaded = true;
    game
}

fn mob(game: &mut Game<'_>, id: u32, kind: &str, at: Vec3) {
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    game.mobs.push(Mob::new(id, kind, at, 0.0));
}

/// Every player-caused hurt kind shares the one `hurt_by_player` entry, and
/// each fires `player_hurt_entity` with its own damage amount: the melee
/// hit, a mace smash, a spear stab and a thorns reflect.
#[test]
#[ignore = "daily"]
fn player_hurt_entity_fires_for_melee_smash_spear_and_thorns_hurts() {
    let at = [0.5, 64.0, 0.5];
    for (label, source, amount) in [
        ("melee", Damage::player(at), 2.0),
        ("mace smash", Damage::mace(at), 3.0),
        ("spear", Damage::spear(at), 4.0),
        (
            "thorns",
            Damage {
                kind: DamageKind::Thorns,
                ..Damage::player(at)
            },
            5.0,
        ),
    ] {
        let mut game = game_with(&[(
            "test:hurt",
            "minecraft:player_hurt_entity",
            serde_json::json!({"damage": {"dealt": amount}}),
        )]);
        mob(&mut game, 42, "minecraft:pig", Vec3::new(1.5, 64.0, 0.5));
        assert!(
            !game.adv.progress.has("test:hurt", "hit"),
            "{label}: granted before any hurt"
        );
        assert!(
            game.hurt_by_player(0, amount, source),
            "{label}: hurt refused"
        );
        assert!(
            game.adv.progress.has("test:hurt", "hit"),
            "{label}: player_hurt_entity did not grant"
        );
    }
}

#[test]
#[ignore = "daily"]
fn guardian_retaliation_preserves_the_original_hits_tail_and_credit() {
    let mut game = game_with(&[(
        "test:spikes",
        "minecraft:player_hurt_entity",
        serde_json::json!({"damage": {"dealt": 5.0}}),
    )]);
    mob(
        &mut game,
        42,
        "minecraft:guardian",
        Vec3::new(1.5, 64.0, 0.5),
    );
    game.mobs[0].add_effect("minecraft:resistance", 600, 0);
    game.mobs[0].add_effect("minecraft:absorption", 600, 0);
    game.mobs[0].absorption = 4.0;
    let before = game.player.as_ref().unwrap().health.health();
    assert!(game.hurt_by_player(0, 5.0, Damage::player([0.5, 64.0, 0.5])));
    assert!(game.player.as_ref().unwrap().health.health() < before);
    assert!(game.adv.progress.has("test:spikes", "hit"));
    assert_eq!(
        game.stats.get("custom", "minecraft:damage_dealt_resisted"),
        10
    );
    assert_eq!(
        game.stats.get("custom", "minecraft:damage_dealt_absorbed"),
        40
    );
}
/// A sweep's secondary victim is hurt through the same entry: its
/// `player_hurt_entity` criterion grants although the main target was
/// somebody else (here, nobody: the sweep is driven directly).
#[test]
#[ignore = "daily"]
fn a_sweep_secondary_hurt_fires_player_hurt_entity() {
    let mut game = game_with(&[(
        "test:sweep",
        "minecraft:player_hurt_entity",
        serde_json::json!({}),
    )]);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_sword", 1));
    mob(&mut game, 42, "minecraft:pig", Vec3::new(1.5, 64.0, 0.5));
    let area = Aabb::new(Vec3::new(0.0, 63.0, 0.0), Vec3::new(3.0, 65.0, 2.0));
    game.sweep_damage(area, crate::game::mace::Spared::Nothing, 1.0);
    assert!(game.mobs[0].health < 20.0, "the sweep hurt the pig");
    assert!(
        game.adv.progress.has("test:sweep", "hit"),
        "sweep secondary victim fired no player_hurt_entity"
    );
}

/// The reflected thorns hit is the player's own damage to the attacker:
/// `PLAYER_HURT_ENTITY` fires for it as the attacker takes it.
#[test]
#[ignore = "daily"]
fn thorns_reflect_fires_player_hurt_entity() {
    let mut game = game_with(&[(
        "test:thorns",
        "minecraft:player_hurt_entity",
        serde_json::json!({}),
    )]);
    let mut chest = ItemStack::new("minecraft:diamond_chestplate", 1);
    chest.data_mut().enchantments = vec![("minecraft:thorns".into(), 255)];
    game.armor[1] = Some(chest);
    mob(&mut game, 42, "minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
    game.thorns(42);
    assert!(game.mobs[0].health < 20.0, "thorns hurt the zombie");
    assert!(
        game.adv.progress.has("test:thorns", "hit"),
        "thorns reflect fired no player_hurt_entity"
    );
}

/// `ENTITY_HURT_PLAYER` fires for a mob's hit (with the amount dealt) and
/// for an environmental hurt with no entity behind it (`fall` here), once
/// the hurt's events drain into the combat record.
#[test]
#[ignore = "daily"]
fn entity_hurt_player_fires_for_mob_and_environmental_hurts() {
    let mut game = game_with(&[
        (
            "test:mob",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"dealt": 3.0}}),
        ),
        (
            "test:other",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"dealt": 4.0}}),
        ),
    ]);
    mob(&mut game, 42, "minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    assert!(game.hurt_player_from(
        3.0,
        Some([2.5, 64.0, 0.5]),
        "minecraft:mob_attack",
        Some(Some(42)),
        false,
    ));
    let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
    game.record_combat(&events);
    assert!(
        game.adv.progress.has("test:mob", "hit"),
        "mob hit fired no entity_hurt_player"
    );
    assert!(
        !game.adv.progress.has("test:other", "hit"),
        "a dealt-3 hit granted the dealt-4 criterion"
    );

    // A fall: no causing entity, still ENTITY_HURT_PLAYER in vanilla, and
    // direct: a sourceless `DamageSource` has direct == causing (both
    // absent), so it satisfies `is_direct: true`, never `false`.
    let mut game = game_with(&[
        (
            "test:fall",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"dealt": 5.0}}),
        ),
        (
            "test:fall_direct",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"type": {"is_direct": true}, "dealt": 5.0}}),
        ),
        (
            "test:fall_indirect",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"type": {"is_direct": false}, "dealt": 5.0}}),
        ),
    ]);
    game.hurt_player_by("minecraft:fall", 5.0);
    let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
    game.record_combat(&events);
    assert!(
        game.adv.progress.has("test:fall", "hit"),
        "environmental hurt fired no entity_hurt_player"
    );
    assert!(
        game.adv.progress.has("test:fall_direct", "hit"),
        "a sourceless fall is direct (direct == causing, both absent)"
    );
    assert!(
        !game.adv.progress.has("test:fall_indirect", "hit"),
        "a sourceless fall granted an is_direct: false criterion"
    );
}

/// A sulfur cube with a block shrugs a spear hit off before the
/// `LivingEntity.hurtServer` tail: the hurt reports success (the cube is
/// only knocked about) but `PLAYER_HURT_ENTITY` must not fire. Without the
/// block the same spear hit reaches the tail and fires.
#[test]
#[ignore = "daily"]
fn an_immune_sulfur_cube_spear_hit_fires_no_player_hurt_entity() {
    let at = [0.5, 64.0, 0.5];
    let mut game = game_with(&[(
        "test:cube",
        "minecraft:player_hurt_entity",
        serde_json::json!({"damage": {"dealt": 4.0}}),
    )]);
    mob(
        &mut game,
        42,
        "minecraft:sulfur_cube",
        Vec3::new(1.5, 64.0, 0.5),
    );
    game.mobs[0]
        .extra
        .set_body(Some("minecraft:magma_block".into()));
    assert!(
        game.hurt_by_player(0, 4.0, Damage::spear(at)),
        "the cube shrugs the hit off, reporting success"
    );
    assert!(
        !game.adv.progress.has("test:cube", "hit"),
        "immune spear hit fired player_hurt_entity without the hurt tail"
    );

    let mut game = game_with(&[(
        "test:cube",
        "minecraft:player_hurt_entity",
        serde_json::json!({"damage": {"dealt": 4.0}}),
    )]);
    mob(
        &mut game,
        42,
        "minecraft:sulfur_cube",
        Vec3::new(1.5, 64.0, 0.5),
    );
    assert!(
        game.hurt_by_player(0, 4.0, Damage::spear(at)),
        "spear hurt refused"
    );
    assert!(
        game.adv.progress.has("test:cube", "hit"),
        "spear hit on a block-less cube fired no player_hurt_entity"
    );
}

#[test]
#[ignore = "daily"]
fn an_immune_sulfur_cube_stops_an_arrow_without_firing_player_hurt_entity() {
    use horizon_client::mobs::Who;
    use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};

    let mut game = game_with(&[(
        "test:arrow",
        "minecraft:player_hurt_entity",
        serde_json::json!({}),
    )]);
    for (id, body) in [(42, Some("minecraft:dirt")), (43, None)] {
        let at = Vec3::new(id as f64, 64.0, 0.5);
        mob(&mut game, id, "minecraft:sulfur_cube", at);
        game.mobs
            .last_mut()
            .unwrap()
            .extra
            .set_body(body.map(Into::into));
        let mut shot = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            at,
            Some(Who::Player),
        );
        shot.id = id + 100;
        shot.velocity = Vec3::new(1.0, 0.0, 0.0);
        game.projectile_hit(
            &shot,
            Hit::Entity {
                who: Who::Mob(id),
                at,
            },
        )
        .unwrap();
        assert_eq!(game.adv.progress.has("test:arrow", "hit"), body.is_none());
    }
}

/// `ENTITY_HURT_PLAYER` reads the player's effects at the hurt, not when
/// the stashed view drains: levitation applied after the hit (a shulker
/// bullet) cannot satisfy the criterion on that hit, but levitation
/// already present at the hurt can.
#[test]
#[ignore = "daily"]
fn entity_hurt_player_reads_effects_at_the_hurt_not_the_drain() {
    let criteria = [
        (
            "test:levitating",
            "minecraft:entity_hurt_player",
            serde_json::json!({
                "player": {"effects": {"minecraft:levitation": {}}},
                "damage": {"dealt": 3.0},
            }),
        ),
        (
            "test:plain",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"dealt": 3.0}}),
        ),
    ];
    // Levitation lands between the hurt and the drain: no grant for it.
    let mut game = game_with(&criteria);
    mob(&mut game, 42, "minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    assert!(game.hurt_player_from(
        3.0,
        Some([2.5, 64.0, 0.5]),
        "minecraft:mob_attack",
        Some(Some(42)),
        false,
    ));
    game.give_player_effect("minecraft:levitation", 100, 0);
    let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
    game.record_combat(&events);
    assert!(
        game.adv.progress.has("test:plain", "hit"),
        "mob hit fired no entity_hurt_player"
    );
    assert!(
        !game.adv.progress.has("test:levitating", "hit"),
        "levitation applied after the hurt granted on that hurt"
    );

    // Levitation already up at the hurt: grants.
    let mut game = game_with(&criteria);
    mob(&mut game, 42, "minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    game.give_player_effect("minecraft:levitation", 100, 0);
    assert!(game.hurt_player_from(
        3.0,
        Some([2.5, 64.0, 0.5]),
        "minecraft:mob_attack",
        Some(Some(42)),
        false,
    ));
    let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
    game.record_combat(&events);
    assert!(
        game.adv.progress.has("test:levitating", "hit"),
        "levitation present at the hurt fired no entity_hurt_player"
    );
}

/// On Hard a skeleton's 4.0 arrow scales to a 6.0 `original` before the
/// `Criterion` event, while the stashed view holds the pre-scaling 4.0:
/// the hurt must still take its stashed (indirect) view, with `dealt`
/// read from the event's 6.0, not fall back to an attacker-as-direct
/// view evaluated with drain-time state.
#[test]
#[ignore = "daily"]
fn entity_hurt_player_takes_the_stashed_view_after_difficulty_scaling() {
    let mut game = game_with(&[
        (
            "test:scaled_indirect",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"dealt": 6.0, "type": {"is_direct": false}}}),
        ),
        (
            "test:scaled_direct",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"dealt": 6.0, "type": {"is_direct": true}}}),
        ),
    ]);
    game.world.health_rules.difficulty = horizon_world::food::Difficulty::Hard;
    mob(
        &mut game,
        42,
        "minecraft:skeleton",
        Vec3::new(2.5, 64.0, 0.5),
    );
    assert!(game.hurt_player_from(
        4.0,
        Some([2.5, 64.0, 0.5]),
        "minecraft:arrow",
        Some(Some(42)),
        false,
    ));
    let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
    game.record_combat(&events);
    assert!(
        game.adv.progress.has("test:scaled_indirect", "hit"),
        "scaled arrow hurt missed its stashed indirect view"
    );
    assert!(
        !game.adv.progress.has("test:scaled_direct", "hit"),
        "scaled arrow hurt granted an is_direct: true criterion"
    );
}

/// A hurt with no stashed view (`indirectMagic(cloud, dragon)` through
/// `hurt_player_by`, the causing dragon noted as the attacker) reports
/// the cloud, not the causing entity, as direct: `is_direct: false`.
/// The fallback holds no view of the direct entity, so it must not
/// credit the attacker as direct.
#[test]
#[ignore = "daily"]
fn entity_hurt_player_fallback_view_is_indirect_for_indirect_magic() {
    let mut game = game_with(&[
        (
            "test:indirect",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"type": {"is_direct": false}}}),
        ),
        (
            "test:direct",
            "minecraft:entity_hurt_player",
            serde_json::json!({"damage": {"type": {"is_direct": true}}}),
        ),
    ]);
    mob(
        &mut game,
        42,
        "minecraft:skeleton",
        Vec3::new(2.5, 64.0, 0.5),
    );
    game.note_attacker("minecraft:indirect_magic", 42);
    game.hurt_player_by("minecraft:indirect_magic", 3.0);
    let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
    game.record_combat(&events);
    assert!(
        game.adv.progress.has("test:indirect", "hit"),
        "indirect_magic fallback hurt was not reported indirect"
    );
    assert!(
        !game.adv.progress.has("test:direct", "hit"),
        "indirect_magic fallback hurt granted an is_direct: true criterion"
    );
}

/// A hit on the dragon fires with the damage of the part it met
/// (`EnderDragon.hurt`): whole on the head, a quarter plus one on the body. So a
/// smash of 100 on the head earns `adventure/overoverkill`. A hit the damage
/// cooldown absorbs returns before the trigger.
#[test]
#[ignore = "daily"]
fn a_hit_on_the_dragon_fires_player_hurt_entity_with_the_parts_damage() {
    let smash = |dealt: serde_json::Value| {
        serde_json::json!({"damage": {
            "dealt": dealt,
            "type": {"tags": [{"expected": true, "id": "#minecraft:mace_smash"}]},
        }})
    };
    let hurt = "minecraft:player_hurt_entity";
    // The player's 1 and a 100 block smash: 3 * 4 + 5 * 2 + 92 = 114.
    for (part, dealt, overkill) in [(0, 115.0, true), (2, 115.0 / 4.0 + 1.0, false)] {
        let mut game = game_with(&[
            (
                "test:overkill",
                hurt,
                smash(serde_json::json!({"min": 100.0})),
            ),
            ("test:dealt", hurt, smash(serde_json::json!(dealt))),
            (
                "test:absorbed",
                hurt,
                serde_json::json!({"damage": {"dealt": {"max": 2.0}}}),
            ),
        ]);
        let mut dragon = Dragon::new(Vec3::new(0.5, 64.0, 8.5), 0.0, 0);
        dragon.id = 225_300;
        game.dragon.replace(dragon);
        game.creative = false;
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:mace", 1));
        for fall in [100.0, 0.0] {
            game.attack_ticks = 100;
            game.player.as_mut().unwrap().fall_distance = fall;
            assert!(game.strike_dragon(SPECIAL + part));
        }
        let has = |id| game.adv.progress.has(id, "hit");
        assert!(has("test:dealt"), "part {part}");
        assert_eq!(has("test:overkill"), overkill, "part {part}");
        assert!(!has("test:absorbed"), "part {part}");
    }
}
