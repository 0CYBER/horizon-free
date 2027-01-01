use super::super::native_entity_refs::tests::with_game;
use super::{Game, Projectile, ProjectileKind};
use horizon_client::command::args::GameMode;
use horizon_client::mobs::Who;
use horizon_client::projectiles::Hit;
use horizon_core::geometry::Vec3;

const POS: [i32; 3] = [1, 64, 1];

fn place(game: &mut Game<'_>, block: &str) {
    let state = game.pack.assets.registry.default_state(block).unwrap();
    game.world.set(POS[0], POS[1], POS[2], state).unwrap();
}
fn block(game: &Game<'_>) -> String {
    (*game
        .res
        .facts()
        .get(game.world.block(POS[0], POS[1], POS[2]))
        .name)
        .to_owned()
}
fn predicate(block: &str) -> horizon_core::nbt::Tag {
    horizon_core::nbt::parse_snbt(&format!("{{blocks:\"minecraft:{block}\"}}"))
        .unwrap()
        .0
}
fn shot(kind: ProjectileKind, owner: Who, id: u32) -> Projectile {
    let mut p = Projectile::new(kind, Vec3::ZERO, Some(owner));
    p.id = id;
    p
}

/// `Projectile.mayBreak`/`ownerCanBreakBlock`: a mob's snowball breaks by
/// mob_griefing alone, an adventure player's only where its `can_break`
/// matches, and a survival player's arrow anywhere.
#[test]
#[ignore = "daily"]
fn stored_can_break_gates_mob_and_adventure_projectiles() {
    with_game(|game| {
        assert!(
            game.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING),
            "mob_griefing defaults on, as vanilla's"
        );
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        // A mob's snowball: mob_griefing decides, whatever its predicate.
        let mut thrown = shot(ProjectileKind::Snowball, Who::Mob(77), 3);
        for allowed in [
            Some(predicate("chorus_flower")),
            Some(predicate("stone")),
            None,
        ] {
            thrown.can_break = allowed;
            for (griefing, left) in [
                ("false", "minecraft:chorus_flower"),
                ("true", "minecraft:air"),
            ] {
                assert!(game.ui.rules.set_string("mob_griefing", griefing));
                place(game, "minecraft:chorus_flower");
                game.projectile_breaks_block(&thrown, POS);
                assert_eq!(block(game), left);
            }
        }
        // An adventure player's: matching predicate breaks, otherwise not.
        game.set_mode(GameMode::Adventure);
        place(game, "minecraft:chorus_flower");
        let mut snowball = shot(ProjectileKind::Snowball, Who::Player, 1);
        snowball.can_break = Some(predicate("chorus_flower"));
        game.projectile_breaks_block(&snowball, POS);
        assert_eq!(block(game), "minecraft:air");
        for wrong in [Some(predicate("stone")), None] {
            place(game, "minecraft:chorus_flower");
            snowball.can_break = wrong;
            game.projectile_breaks_block(&snowball, POS);
            assert_eq!(block(game), "minecraft:chorus_flower");
        }
        // A supported list entry matches independently of an unsupported
        // sibling; an unsupported entry never matches on its own.
        let unsupported_stone =
            horizon_core::nbt::parse_snbt("{blocks:\"minecraft:stone\",nbt:{x:1}}")
                .unwrap()
                .0;
        let unsupported_chorus =
            horizon_core::nbt::parse_snbt("{blocks:\"minecraft:chorus_flower\",nbt:{x:1}}")
                .unwrap()
                .0;
        snowball.can_break = Some(horizon_core::nbt::Tag::List(vec![
            predicate("chorus_flower"),
            unsupported_stone,
        ]));
        place(game, "minecraft:chorus_flower");
        game.projectile_breaks_block(&snowball, POS);
        assert_eq!(block(game), "minecraft:air");
        for denied in [
            horizon_core::nbt::Tag::List(vec![unsupported_chorus.clone()]),
            horizon_core::nbt::Tag::List(vec![predicate("stone"), unsupported_chorus]),
        ] {
            place(game, "minecraft:chorus_flower");
            snowball.can_break = Some(denied);
            game.projectile_breaks_block(&snowball, POS);
            assert_eq!(block(game), "minecraft:chorus_flower");
        }
        // Their arrow: the same gate.
        let mut arrow = shot(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Who::Player,
            2,
        );
        arrow.can_break = Some(predicate("chorus_flower"));
        place(game, "minecraft:chorus_flower");
        game.projectile_breaks_block(&arrow, POS);
        assert_eq!(block(game), "minecraft:air");
        arrow.can_break = None;
        place(game, "minecraft:chorus_flower");
        game.projectile_breaks_block(&arrow, POS);
        assert_eq!(block(game), "minecraft:chorus_flower");
        // A survival player's arrow needs no predicate, as before.
        game.set_mode(GameMode::Survival);
        game.projectile_breaks_block(&arrow, POS);
        assert_eq!(block(game), "minecraft:air");
    });
}

/// `#impact_projectiles` holds `dragon_fireball`: the dragon's fireball breaks
/// the pot or chorus flower it bursts on, by mob_griefing like any mob's shot.
#[test]
#[ignore = "daily"]
fn a_dragon_fireball_breaks_the_pot_or_chorus_flower_it_hits() {
    with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let fireball = shot(ProjectileKind::DragonFireball, Who::Mob(77), 3);
        let hit = Hit::Block {
            pos: POS,
            at: Vec3::new(1.0, 64.5, 1.5),
            face: [-1, 0, 0],
        };
        for name in ["minecraft:decorated_pot", "minecraft:chorus_flower"] {
            for (griefing, left) in [("false", name), ("true", "minecraft:air")] {
                assert!(game.ui.rules.set_string("mob_griefing", griefing));
                place(game, name);
                game.projectile_hit(&fireball, hit).unwrap();
                assert_eq!(block(game), left, "mob_griefing {griefing}");
            }
        }
    });
}

/// Chunk save (`Game::save_projectile`): when the live projectile carries
/// no predicate (a saved one rejected on load), the loaded compound's
/// raw overlay must not resurrect it; vanilla writes `can_break` only
/// when non-null.
#[test]
#[ignore = "daily"]
fn chunk_save_does_not_resurrect_a_dropped_can_break() {
    with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let mut arrow = shot(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Who::Mob(77),
            42,
        );
        arrow.position = Vec3::new(1.0, 200.0, 1.0);
        game.creatures.projectiles.push(arrow);
        let raw = horizon_core::nbt::parse_snbt(
            "{id:\"minecraft:arrow\",Pos:[1d,200d,1d],can_break:{blocks:\"minecraft:chorus_flower\"}}",
        )
        .unwrap()
        .0;
        game.persist.raw.insert(42, raw);
        let keys = std::collections::HashSet::from([(0, 0)]);
        let (_, saved) = game.save_projectile(0, &keys).unwrap();
        assert!(
            saved.get("can_break").is_none(),
            "a dropped can_break must not be resurrected by the raw overlay: {saved:?}"
        );
    });
}
