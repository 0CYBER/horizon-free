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
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.options.dedicated = None;
    game.build_registries();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    game.level.player_uuid = Some([0, 0, 0, 1]);
    game.adv.tree = Arc::new(horizon_client::advancements::Tree::load(
        &scratch.join("data"),
    ));
    test(&mut game);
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
