use super::*;
/// Village villagers are placed without PersistenceRequired (unlike the
/// village's iron golem), so they must never despawn for distance.
#[test]
fn villagers_traders_and_golems_never_despawn_for_distance() {
    for s in [
        Species::Villager,
        Species::WanderingTrader,
        Species::IronGolem,
        Species::SnowGolem,
        Species::CopperGolem,
        Species::Shulker,
    ] {
        assert!(never_removed_when_far(s), "{s:?}");
    }
    for s in [Species::Zombie, Species::ZombieVillager, Species::Pillager] {
        assert!(!never_removed_when_far(s), "{s:?}");
    }
}

/// `Cat.removeWhenFarAway` (`!isTame() && tickCount > 2400`) and
/// `Ocelot.removeWhenFarAway` (`!isTrusting() && tickCount > 2400`): the two
/// animals vanilla lets go, on `Entity.tickCount` and never on
/// `AgeableMob.age`, which an adult keeps at 0.
#[test]
fn an_untamed_feline_goes_once_it_is_old() {
    for s in [Species::Cat, Species::Ocelot] {
        assert!(!feline_removed_when_far(s, false, 2400), "{s:?}");
        assert!(feline_removed_when_far(s, false, 2401), "{s:?}");
        assert!(!feline_removed_when_far(s, true, 12000), "{s:?}");
    }
    // Animal.removeWhenFarAway: every other animal stays at any age.
    for s in [Species::Cow, Species::Sheep, Species::Wolf] {
        assert!(!feline_removed_when_far(s, false, 12000), "{s:?}");
    }
}
/// `AbstractFish.removeWhenFarAway` and `Axolotl.removeWhenFarAway`: a fish or
/// an axolotl with a custom name is kept however far it swims, while the name
/// saves no other mob — a monster still goes.
#[test]
#[ignore = "daily"]
fn a_named_fish_or_axolotl_never_despawns() {
    crate::mobs::world::with_test_world(&[], |w, types| {
        let far = MobWorld {
            // 200 blocks from the player: past the 128 a monster loses.
            nearest_player: Some(Vec3::new(200.0, 64.0, 0.0)),
            ..w.clone()
        };
        let checked = |id: &str, name: Option<&str>| {
            let kind = std::sync::Arc::new(types.types[id].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.0, 64.0, 0.0), 0.0);
            m.custom_name = name.map(str::to_owned);
            despawn_check(
                &mut m,
                &far,
                far.nearest_player,
                far.difficulty.effective == 0.0,
            )
        };
        for fish in ["minecraft:cod", "minecraft:salmon", "minecraft:axolotl"] {
            assert!(checked(fish, Some("Bubbles")), "{fish} keeps its name");
            assert!(!checked(fish, None), "{fish} without one goes");
        }
        // A name is not persistence for anything else.
        assert!(!checked("minecraft:zombie", Some("Bubbles")));
    });
}

#[test]
fn custom_despawn_ranges_shrink_hard_and_soft_checks_while_keeping_exempt_mobs() {
    use crate::mobs::spawn_tuning::with_despawn_ranges;
    use std::sync::Arc;

    let mob_of = |id: &str, species: Species, category: &str, animal: bool| {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = id.into();
        def.species = species;
        def.category = category.into();
        def.flags.animal = animal;
        Mob::new(1, kind, Vec3::new(0.0, 64.0, 0.0), 0.0)
    };
    let player_at = |dist: f64| Some(Vec3::new(dist, 64.0, 0.0));

    // Unpersisted zombie at 85 blocks stays under vanilla (128), despawns immediately under hard = 80.
    let mut zombie = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
    assert!(check_despawn_at(&mut zombie, false, player_at(85.0)));
    with_despawn_ranges(Some(28), Some(80), || {
        let mut z_far = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
        assert!(
            !check_despawn_at(&mut z_far, false, player_at(85.0)),
            "85 blocks > hard 80 despawns immediately"
        );
        let mut z_edge = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
        assert!(
            check_despawn_at(&mut z_edge, false, player_at(80.0)),
            "exact hard boundary stays (strict >)"
        );

        // Persistent, leashed, riding, boss, and named aquatic mobs still never despawn.
        let mut persistent = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
        persistent.persistent = true;
        assert!(check_despawn_at(&mut persistent, false, player_at(85.0)));

        let mut leashed = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
        leashed.extra.leash = Some(crate::mobs::leash::Holder::Knot([0, 64, 0]));
        assert!(check_despawn_at(&mut leashed, false, player_at(85.0)));

        let mut riding = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
        riding.extra.mount = Some(99);
        assert!(check_despawn_at(&mut riding, false, player_at(85.0)));

        let mut wither = mob_of("minecraft:wither", Species::Wither, "monster", false);
        assert!(check_despawn_at(&mut wither, false, player_at(85.0)));

        let mut named_cod = mob_of("minecraft:cod", Species::Cod, "water_ambient", false);
        named_cod.custom_name = Some("Bubbles".into());
        assert!(check_despawn_at(&mut named_cod, false, player_at(85.0)));

        // Unnamed water_ambient keeps vanilla's 64-block hard cap when hard = 80 (never expanded).
        let mut cod = mob_of("minecraft:cod", Species::Cod, "water_ambient", false);
        assert!(!check_despawn_at(&mut cod, false, player_at(70.0)));
    });

    // Setting hard < 64 shrinks water_ambient too.
    with_despawn_ranges(Some(20), Some(48), || {
        let mut cod = mob_of("minecraft:cod", Species::Cod, "water_ambient", false);
        assert!(!check_despawn_at(&mut cod, false, player_at(50.0)));
    });

    // Soft range: at 30 blocks with no_action_time > 600, vanilla (32) resets no_action_time to 0,
    // while soft = 28 leaves no_action_time > 600 and rolls the random despawn check.
    let mut vanilla_soft = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
    vanilla_soft.ai.no_action_time = 601;
    assert!(check_despawn_at(&mut vanilla_soft, false, player_at(30.0)));
    assert_eq!(vanilla_soft.ai.no_action_time, 0);

    with_despawn_ranges(Some(28), Some(80), || {
        let mut inside_soft = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
        inside_soft.ai.no_action_time = 601;
        assert!(check_despawn_at(&mut inside_soft, false, player_at(25.0)));
        assert_eq!(inside_soft.ai.no_action_time, 0);

        let mut between = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
        between.ai.no_action_time = 601;
        let mut despawned = false;
        for _ in 0..8000 {
            if !check_despawn_at(&mut between, false, player_at(30.0)) {
                despawned = true;
                break;
            }
            assert_eq!(between.ai.no_action_time, 601);
        }
        assert!(despawned, "idle mob beyond soft=28 eventually despawns");
    });

    // Soft range may also be widened above vanilla's 32 while staying below hard: at 36 blocks,
    // soft = 40 resets no_action_time instead of rolling random despawn.
    with_despawn_ranges(Some(40), None, || {
        let mut widened = mob_of("minecraft:zombie", Species::Zombie, "monster", false);
        widened.ai.no_action_time = 601;
        assert!(check_despawn_at(&mut widened, false, player_at(36.0)));
        assert_eq!(widened.ai.no_action_time, 0);
    });
}
