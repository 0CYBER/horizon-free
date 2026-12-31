use super::*;
use crate::mobs::{Damage, sensor_scan_tests::kind};
use crate::{
    health::TestLevel,
    mobs::{
        goals::Cx,
        world::{test_player, with_test_world},
    },
};
use std::sync::Arc;

/// The cat bed check answers the same through the grid as by a full scan.
#[test]
#[ignore = "daily"]
fn cat_bed_check_matches_the_full_scan() {
    use crate::mobs::{Seen, seen_grid::SeenGrid};
    let mut cat = kind();
    let k = Arc::make_mut(&mut cat);
    k.id = "minecraft:cat".into();
    k.species = Species::Cat;
    // Cats on a 1.5-block lattice; every fourth one lies down.
    let mobs: Vec<Mob> = (0..200u32)
        .map(|i| {
            let at = Vec3::new(f64::from(i % 20) * 1.5, 64.0, f64::from(i / 20) * 1.5);
            let mut m = Mob::new(i + 1, cat.clone(), at, 0.0);
            m.extra.flag = i % 4 == 0;
            m
        })
        .collect();
    let seen: Vec<Seen> = mobs
        .iter()
        .map(|m| m.seen(None, &crate::items::Items::empty()))
        .collect();
    let grid = SeenGrid::new(seen.iter().map(|s| s.bounds));
    assert!(
        with_test_world(&seen, |w, _| {
            let indexed = MobWorld {
                others_grid: Some(&grid),
                ..w.clone()
            };
            let (mut hits, mut misses) = (0, 0);
            for bed in [[0, 64, 0], [5, 64, 5], [12, 64, 9], [28, 64, 20]] {
                let relax = CatRelaxOnOwner {
                    goal: Some(bed),
                    on_bed_ticks: 0,
                };
                for me in &mobs {
                    let scan = relax.occupied(me, w);
                    assert_eq!(relax.occupied(me, &indexed), scan);
                    if scan {
                        hits += 1;
                    } else {
                        misses += 1;
                    }
                }
            }
            assert!(hits > 0 && misses > 0);
        }),
        "vanilla data is missing"
    );
}
/// Wolf.tick: a shake starting posts ENTITY_ACTION with its sound, on the server only.
#[test]
fn a_shake_posts_entity_action_on_the_server() {
    let shaking_wolf = || {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:wolf".into();
        k.species = Species::Wolf;
        let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
        m.extra.counter2 = 1;
        m
    };
    let action = |events: &[MobEvent]| {
        events.iter().any(|e| {
            matches!(e, MobEvent::GameEvent { event, source: 1, .. }
                if *event == "minecraft:entity_action")
        })
    };
    let mut events = Vec::new();
    shake_tick(&mut shaking_wolf(), false, true, &mut events);
    assert!(action(&events), "the server's wolf posts entity_action");
    let mut events = Vec::new();
    shake_tick(&mut shaking_wolf(), false, false, &mut events);
    assert!(!action(&events), "a client's copy posts nothing");
}

/// Cat.defineSynchedData: DATA_VARIANT_ID defaults to CatVariants.BLACK.
#[test]
fn a_newly_registered_cat_defaults_to_black_variant() {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:cat".into();
    k.species = Species::Cat;
    let m = Mob::new(1, kind, Vec3::ZERO, 0.0);
    assert_eq!(m.extra.variant, 1);
    assert_eq!(
        super::super::finalize::variant_name(Species::Cat, m.extra.variant),
        "black"
    );
}

/// `TamableAnimal.unableToMoveToOwner` (#12939): a pet on a lead, with lead
/// data still to be found, or riding something neither follows nor
/// teleports to its owner.
#[test]
#[ignore = "daily"]
fn a_leashed_or_riding_pet_stays_put() {
    let ran = with_test_world(&[], |w, _| {
        let mut m = wolf();
        set_tame(&mut m, true);
        assert!(!unable_to_move_to_owner(&m, w), "a free pet follows");
        m.extra.leash = Some(super::super::leash::Holder::Knot([0, 64, 3]));
        assert!(unable_to_move_to_owner(&m, w), "tied to a fence");
        m.extra.leash = None;
        m.extra.passenger = true;
        assert!(unable_to_move_to_owner(&m, w), "in a boat");
        m.extra.passenger = false;
        m.extra.sitting = true;
        assert!(unable_to_move_to_owner(&m, w), "ordered to sit");
    });
    if !ran {
        eprintln!("skipped: no extracted vanilla data");
    }
}
#[test]
#[ignore = "daily"]
fn a_pet_only_follows_its_owner_after_vanish_ends() {
    let ran = with_test_world(&[], |world, _| {
        let mut world = world.clone();
        let mut player = test_player(Vec3::new(20.5, 64.0, 0.5));
        let mut pet = wolf();
        set_tame(&mut pet, true);
        pet.extra.owner = Some(player.uuid);
        let mut goal = FollowOwner::new(1.0, 10.0, 2.0);
        let mut fixture = TestLevel::new(0);
        for hidden in [true, false] {
            player.hidden = hidden;
            world.player = Some(player.clone());
            let mut cx = Cx {
                w: &world,
                level: &mut fixture.level(),
                events: &mut Vec::new(),
            };
            assert_eq!(goal.can_use(&mut pet, &mut cx), !hidden);
        }
    });
    assert!(ran, "requires extracted vanilla data");
}

/// A stone slab thick enough that the morning-gift hop's target height
/// (the centre's block y plus -2..=2) always has teleportable ground
/// below it within the loaded chunks.
fn morning_gift_slab(
    world: &mut crate::world::World,
    registry: &horizon_world::registry::BlockRegistry,
) {
    let stone = registry.default_state("minecraft:stone").unwrap();
    for cx in -2..2 {
        for cz in -2..2 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    for x in -32..32 {
        for z in -32..32 {
            for y in 60..=63 {
                world.set(x, y, z, stone).unwrap();
            }
        }
    }
}
fn morning_gift_events(w: &MobWorld, cat: &mut Mob) -> Vec<MobEvent> {
    let mut fixture = TestLevel::new(0);
    let mut events = Vec::new();
    let mut cx = Cx {
        w,
        level: &mut fixture.level(),
        events: &mut events,
    };
    give_morning_gift(cat, &mut cx);
    events
}
/// `CatRelaxOnOwnerGoal.giveMorningGift`: the hop centres on the leash
/// holder's block position while leashed (`getLeashHolder().blockPosition()`),
/// and on the cat's own block position while free. The gift drops at the
/// landed spot and no portal event plays (`showParticles` is false).
#[test]
#[ignore = "daily"]
fn a_leashed_cats_morning_gift_hop_centres_on_the_leash_holder() {
    let ran = crate::mobs::world::with_built_test_world(&[], morning_gift_slab, |w, types| {
        let mut held = w.clone();
        held.player = Some(test_player(Vec3::new(20.5, 64.0, 0.5)));
        let holder_uuid = held.player.as_ref().unwrap().uuid;
        let new_cat = || {
            Mob::new(
                1,
                Arc::new(types.types["minecraft:cat"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            )
        };
        let mut leashed = new_cat();
        leashed.extra.leash = Some(super::super::leash::Holder::Player);
        leashed.extra.leash_player = Some(holder_uuid);
        let events = morning_gift_events(&held, &mut leashed);
        assert!(
            (15.0..=25.0).contains(&leashed.position.x)
                && (-5.0..=5.0).contains(&leashed.position.z),
            "leashed hop lands within five of the holder at x=20: {:?}",
            leashed.position
        );
        let gift = events.iter().find_map(|e| match e {
            MobEvent::DropGift { mob, table, at } if *mob == 1 => Some((*table, *at)),
            _ => None,
        });
        assert_eq!(
            gift,
            Some((
                "minecraft:gameplay/cat_morning_gift",
                [
                    leashed.position.x.floor(),
                    leashed.position.y.floor(),
                    leashed.position.z.floor() + 1.0,
                ],
            )),
            "the gift drops a block ahead of the landed cat (yaw 0)"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, MobEvent::EntityEvent { event: 46, .. })),
            "the hop shows no portal particles"
        );

        let mut free = new_cat();
        let events = morning_gift_events(&held, &mut free);
        assert!(
            (-5.0..=5.0).contains(&free.position.x) && (-5.0..=5.0).contains(&free.position.z),
            "a free cat hops within five of itself: {:?}",
            free.position
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, MobEvent::DropGift { mob: 1, .. })),
            "a free cat still drops its gift"
        );
    });
    assert!(ran, "vanilla data is missing");
}
/// `LivingEntity.randomTeleport` clamps the target into the world border
/// and `Entity.teleportTo`/`snapTo` keeps the motion, so a bordered
/// morning-gift hop lands at the border's edge with the cat's velocity
/// untouched.
#[test]
#[ignore = "daily"]
fn a_morning_gift_hop_keeps_the_cats_motion_inside_the_border() {
    let border =
        horizon_core::geometry::border::BorderGeometry::new([0.0, 0.0], 10.0, 29_999_984).unwrap();
    let ran = crate::mobs::world::with_built_test_world(&[], morning_gift_slab, |w, types| {
        let mut bounded = MobWorld {
            border: Some(&border),
            ..w.clone()
        };
        bounded.player = Some(test_player(Vec3::new(20.5, 64.0, 0.5)));
        let holder_uuid = bounded.player.as_ref().unwrap().uuid;
        let mut cat = Mob::new(
            1,
            Arc::new(types.types["minecraft:cat"].clone()),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        cat.extra.leash = Some(super::super::leash::Holder::Player);
        cat.extra.leash_player = Some(holder_uuid);
        let motion = Vec3::new(0.3, -0.2, 0.1);
        cat.velocity = motion;
        let events = morning_gift_events(&bounded, &mut cat);
        assert_eq!(cat.velocity, motion, "snapTo keeps the motion");
        // Mth.clamp to [min, max - 1.0E-5F] on x and z.
        let edge = 5.0 - f64::from(1.0e-5_f32);
        assert_eq!(cat.position.x, edge, "the target clamped to the border");
        assert!(
            (-5.0..=5.0).contains(&cat.position.z),
            "z stays inside the border: {:?}",
            cat.position
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, MobEvent::EntityEvent { event: 46, .. })),
            "the hop shows no portal particles"
        );
    });
    assert!(ran, "vanilla data is missing");
}
/// `SitWhenOrderedToGoal.start` only stops and sits: a wolf begging for the
/// bone its owner holds keeps its head tilt (`BegGoal` owns it).
#[test]
#[ignore = "daily"]
fn sitting_down_keeps_a_wolfs_begging_tilt() {
    let ran = with_test_world(&[], |w, _| {
        let mut fixture = TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut fixture.level(),
            events: &mut events,
        };
        let mut m = wolf();
        set_tame(&mut m, true);
        m.extra.flag = true;
        m.extra.sitting = true;
        SitWhenOrdered.start(&mut m, &mut cx);
        assert!(m.extra.flag, "the begging tilt is BegGoal's to end");
    });
    if !ran {
        eprintln!("skipped: no extracted vanilla data");
    }
}

const WHITE: u32 = 0xFFFF_FFFF;

fn cat() -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:cat".into();
    k.species = Species::Cat;
    Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
}
#[test]
fn a_cat_lying_near_a_sleeper_lies_on_top_of_them() {
    let sleeper = Aabb::new(Vec3::new(2.4, 64.0, 0.4), Vec3::new(2.6, 64.2, 0.6));
    let far = Aabb::new(Vec3::new(5.4, 64.0, 0.4), Vec3::new(5.6, 64.2, 0.6));
    let mut m = cat();
    m.anim.v[LIE] = 1.0;
    m.extra.flag = true;
    cat_lying_on_sleeper(&mut m, &[far]);
    assert!(!m.extra.on_sleeper);
    cat_lying_on_sleeper(&mut m, &[far, sleeper]);
    assert!(m.extra.on_sleeper);
    let on_top = cat_rotations(&m, 1.0);
    // The extra `translate(0.15 * lie, 0, 0)` after the roll.
    m.extra.on_sleeper = false;
    let plain = cat_rotations(&m, 1.0);
    assert_ne!(on_top, plain);
    assert!((on_top.w_axis.y - plain.w_axis.y - 0.15).abs() < 1.0e-4);
    // Not lying: nothing to lie on.
    m.extra.flag = false;
    cat_lying_on_sleeper(&mut m, &[sleeper]);
    assert!(!m.extra.on_sleeper);
}
fn wolf() -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:wolf".into();
    k.species = Species::Wolf;
    k.width = 0.6;
    k.height = 0.85;
    let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
    m.on_ground = true;
    m
}
/// `Wolf.die`: the wet flag, the shake counter and both shake animations
/// are cleared before any loot is rolled. The death runs
/// `drops::death_state` first, so the reset has to be asked there, not
/// only exist.
#[test]
fn a_wolf_that_dies_mid_shake_is_dry_and_still() {
    let mut m = wolf();
    // Soaked, and shaking it off: the tick sets the wet flag and entity
    // event 8 starts the shake, which counts up 0.05 a tick.
    m.extra.flag2 = true;
    entity_event(&mut m, 8);
    m.anim.v[SHAKE] = 0.9;
    m.anim.vo[SHAKE] = 0.85;
    crate::mobs::drops::death_state(&mut m);
    assert!(!m.extra.flag2, "a dead wolf is not wet");
    assert_eq!(m.extra.counter2, 0, "a dead wolf is not shaking");
    assert_eq!(m.anim.v[SHAKE], 0.0, "shakeAnim");
    assert_eq!(m.anim.vo[SHAKE], 0.0, "shakeAnimO");
}
fn entity_events(events: &[MobEvent]) -> Vec<i8> {
    events
        .iter()
        .filter_map(|e| match e {
            MobEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect()
}

/// A wolf of a server (the default single player's server thread, a LAN
/// guest): `Wolf.tick` makes it wet in water on the client too, which
/// `getWetShade` darkens; entity event 8 starts the shake, which the
/// client runs to the end, splashing, and then the wolf is dry (#2885).
#[test]
fn a_wolf_of_a_server_darkens_in_water_and_shakes_dry_on_its_event() {
    let mut m = wolf();
    let mut events = Vec::new();
    m.fluids.in_water = true;
    client_tick(&mut m, false, &mut events);
    // 0.75 of the colour: 191.
    assert_eq!(tint(&m, 1.0), 0xFFBF_BFBF, "wet in water");
    m.fluids.in_water = false;
    client_tick(&mut m, false, &mut events);
    assert_eq!(tint(&m, 1.0), 0xFFBF_BFBF, "still wet before it shakes");
    assert_eq!(m.anim.v[SHAKE], 0.0);
    // Rain wets it as well.
    let mut dry = wolf();
    client_tick(&mut dry, true, &mut events);
    assert_ne!(tint(&dry, 1.0), WHITE, "wet in the rain");

    crate::mobs::sync::entity_event(&mut m, 8);
    let mut ticks = 0;
    while m.extra.flag2 && ticks < 100 {
        client_tick(&mut m, false, &mut events);
        ticks += 1;
        if ticks == 1 {
            assert!((m.anim.v[SHAKE] - 0.05).abs() < 1e-6);
            assert_eq!(m.anim.vo[SHAKE], 0.0);
        }
    }
    // shakeAnimO reaches 2 on the 41st tick.
    assert!((41..=42).contains(&ticks), "shook for {ticks} ticks");
    assert_eq!(tint(&m, 1.0), WHITE, "dry after the shake");
    assert_eq!((m.extra.counter2, m.anim.v[SHAKE]), (0, 0.0));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, MobEvent::ParticleAt { kind: "splash", .. })),
        "the client draws the splashes"
    );
    assert!(
        !events.iter().any(|e| matches!(e, MobEvent::Sound(..))),
        "the shake sound is the server's"
    );
}

/// `Wolf.handleEntityEvent(56)`: back in the water, the server cancels
/// the shake; the wolf stays wet. A client does not cancel on its own.
#[test]
fn a_wolf_of_a_server_stops_shaking_on_its_cancel_event() {
    let mut m = wolf();
    let mut events = Vec::new();
    m.fluids.in_water = true;
    client_tick(&mut m, false, &mut events);
    m.fluids.in_water = false;
    crate::mobs::sync::entity_event(&mut m, 8);
    for _ in 0..10 {
        client_tick(&mut m, false, &mut events);
    }
    assert!(m.anim.v[SHAKE] > 0.4);
    m.fluids.in_water = true;
    client_tick(&mut m, false, &mut events);
    assert!(m.extra.counter2 > 0, "only the server cancels");
    crate::mobs::sync::entity_event(&mut m, 56);
    assert_eq!((m.extra.counter2, m.anim.v[SHAKE]), (0, 0.0));
    assert_ne!(tint(&m, 1.0), WHITE, "still wet");
}

/// `Wolf.aiStep` broadcasts entity event 8 when a wet wolf standing on
/// the ground starts shaking, and `Wolf.tick` event 56 when water or rain
/// cancels it: the clients' only way to know.
#[test]
fn a_server_tells_the_clients_when_a_wolf_shakes() {
    let mut m = wolf();
    let mut events = Vec::new();
    server_shake(&mut m, true, &mut events);
    assert!(m.extra.flag2);
    // Out of the water: it starts and makes its sound in the same tick.
    server_shake(&mut m, false, &mut events);
    assert_eq!(entity_events(&events), [8]);
    assert!(m.extra.counter2 > 0);
    assert!((m.anim.v[SHAKE] - 0.05).abs() < 1e-6);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, MobEvent::Sound("entity.wolf.shake", ..)))
    );
    server_shake(&mut m, true, &mut events);
    assert_eq!(entity_events(&events), [8, 56]);
    assert_eq!((m.extra.counter2, m.anim.v[SHAKE]), (0, 0.0));
    assert!(m.extra.flag2, "still wet");
}

/// A tame mob of a species, told to sit.
fn sitting(species: Species, name: &str) -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = name.into();
    k.species = species;
    k.max_health = 20.0;
    let mut m = Mob::new(1, kind, Vec3::new(0.0, 64.0, 0.0), 0.0);
    m.extra.tame = true;
    m.extra.sitting = true;
    m
}

#[test]
fn a_hit_stands_a_sitting_wolf_or_parrot_up() {
    let mut test_level = TestLevel::new(0);
    let level = &mut test_level.level();
    // Wolf.hurtServer and Parrot.hurtServer call setOrderedToSit(false)
    // before LivingEntity.hurtServer.
    for (species, name) in [
        (Species::Wolf, "minecraft:wolf"),
        (Species::Parrot, "minecraft:parrot"),
    ] {
        let mut m = sitting(species, name);
        assert!(m.damage(level, 1.0, Damage::player([0.0, 64.0, 1.0])));
        assert!(!m.extra.sitting, "{name} still sits after a hit");
        // A weaker hit inside the hurt frames deals nothing, but it
        // reached hurtServer, so it still stands the mob up.
        m.extra.sitting = true;
        assert!(!m.damage(level, 0.5, Damage::player([0.0, 64.0, 1.0])));
        assert!(!m.extra.sitting, "{name} still sits after a blocked hit");
    }
}

#[test]
fn a_hit_leaves_a_sitting_cat_sitting() {
    let mut test_level = TestLevel::new(0);
    let level = &mut test_level.level();
    // Cat has no hurtServer override: a hit does not stand it up.
    let mut m = sitting(Species::Cat, "minecraft:cat");
    assert!(m.damage(level, 1.0, Damage::player([0.0, 64.0, 1.0])));
    assert!(m.extra.sitting);
}

/// `Cat.canMate` and `Wolf.canMate`: the seeker only has to be tamed, so a
/// mob ordered to sit still goes looking for a mate. Only a wolf's
/// *partner* is refused while it sits (`wolf.isInSittingPose()`), which is
/// the one sitting check vanilla makes.
#[test]
#[ignore = "daily"]
fn a_sitting_tame_mob_still_looks_for_a_mate() {
    use crate::mobs::goals::{Breed, Goal};
    let named = |species, name: &str, id: u32, sat: bool| {
        let mut m = sitting(species, name);
        m.id = id;
        m.extra.in_love = 600;
        // Ordered to sit on the ground, so also in the pose the partner
        // check reads.
        m.extra.sitting = sat;
        m.extra.sitting_pose = sat;
        m
    };
    for (species, name, seeker_sat, partner_sat, breeds) in [
        // A tamed cat pairs with a tamed cat, sitting or not.
        (Species::Cat, "minecraft:cat", true, true, true),
        (Species::Cat, "minecraft:cat", true, false, true),
        // A wolf pairs unless the wolf it would take is sitting.
        (Species::Wolf, "minecraft:wolf", true, false, true),
        (Species::Wolf, "minecraft:wolf", true, true, false),
        (Species::Wolf, "minecraft:wolf", false, true, false),
    ] {
        let mut seeker = named(species, name, 1, seeker_sat);
        let partner = named(species, name, 2, partner_sat);
        let seen = [partner.seen(None, &crate::items::Items::empty())];
        assert!(
            with_test_world(&seen, |w, _| {
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                let mut cx = Cx {
                    w,
                    level,
                    events: &mut events,
                };
                let mut goal = Breed::new(1.0);
                assert_eq!(
                    goal.can_use(&mut seeker, &mut cx),
                    breeds,
                    "{name}: seeker sits {seeker_sat}, partner sits {partner_sat}"
                );
            }),
            "vanilla data is missing"
        );
    }
}

/// `BegGoal.canUse`: `getNearestPlayer` over every player of the level, so
/// a player holding a bone makes the wolf beg though the tick started
/// with another one, out of range.
#[test]
#[ignore = "daily"]
fn a_wolf_begs_at_any_player_holding_a_bone() {
    use crate::mobs::player_selection::{PlayerSelection, TickPlayer};
    let far = test_player(Vec3::new(20.5, 64.0, 0.5));
    let mut near = test_player(Vec3::new(2.5, 64.0, 0.5));
    near.main_hand = Some("minecraft:bone".into());
    let selection = PlayerSelection::new(
        vec![
            TickPlayer {
                entity_id: 100,
                connection: None,
                view: far.clone(),
            },
            TickPlayer {
                entity_id: 200,
                connection: Some(7),
                view: near,
            },
        ],
        Some(100),
    )
    .unwrap();
    assert!(with_test_world(&[], |w, _| {
        let mut world = w.clone();
        world.player = Some(far);
        world.player_selection = Some(&selection);
        let mut kind = (*kind()).clone();
        kind.species = Species::Wolf;
        let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
        let mut goal = super::Beg {
            food: Arc::from(vec!["minecraft:bone".to_string()]),
            ticks: 0,
            player: None,
        };
        let mut lr = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w: &world,
            level: &mut lr.level(),
            events: &mut events,
        };
        assert!(goal.can_use(&mut m, &mut cx));
    }));
}

/// `BegGoal` finds its player with `TargetingConditions.forNonCombat()`,
/// which never picks a spectator or a dead player.
#[test]
#[ignore = "daily"]
fn a_spectator_holding_a_bone_does_not_make_a_wolf_beg() {
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, _| {
        for spectator in [false, true] {
            let mut world = w.clone();
            let mut p = test_player(Vec3::new(2.5, 64.0, 0.5));
            p.main_hand = Some("minecraft:bone".into());
            p.spectator = spectator;
            world.player = Some(p);
            let mut kind = (*kind()).clone();
            kind.species = Species::Wolf;
            let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.ai.goals.add(
                1,
                super::Beg {
                    food: Arc::from(vec!["minecraft:bone".to_string()]),
                    ticks: 0,
                    player: None,
                },
            );
            let mut lr = TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut lr.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            outcomes.push(goals.is_running("Beg"));
            m.ai.goals = goals;
        }
    }) {
        return;
    }
    assert_eq!(
        outcomes,
        vec![true, false],
        "a survival player's bone makes it beg; a spectator's does not"
    );
}
/// `OwnerHurtByTargetGoal.canUse` runs the owner's attacker through
/// `TargetingConditions.forCombat()`, whose `test` starts with
/// `canBeSeenByAnyone`: a dead attacker is not avenged.
#[test]
#[ignore = "daily"]
fn a_pet_does_not_avenge_its_owner_on_a_dead_attacker() {
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, _| {
        for alive in [true, false] {
            let mut world = w.clone();
            let p = test_player(Vec3::new(1.5, 64.0, 0.5));
            world.player = Some(p.clone());
            let mut wolf_kind = (*kind()).clone();
            wolf_kind.species = Species::Wolf;
            let mut wolf = Mob::new(1, Arc::new(wolf_kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
            wolf.extra.tame = true;
            wolf.extra.owner = Some(p.uuid);
            let mut attacker_kind = (*kind()).clone();
            attacker_kind.species = Species::Zombie;
            let mut attacker = Mob::new(2, Arc::new(attacker_kind), Vec3::new(2.5, 64.0, 0.5), 0.0);
            if !alive {
                attacker.health = 0.0;
            }
            let seen = [attacker.seen(None, &crate::items::Items::empty())];
            let world = crate::mobs::MobWorld {
                others: &seen,
                ..world
            };
            let mut p = p;
            p.hurt_by = Some((HurtWho::Mob(2), 5));
            let world = crate::mobs::MobWorld {
                player: Some(p),
                ..world
            };
            wolf.ai.targets.add(1, OwnerHurtBy::default());
            let mut lr = TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut lr.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut wolf.ai.targets);
            goals.tick(&mut wolf, &mut cx);
            outcomes.push(goals.is_running("OwnerHurtBy"));
            wolf.ai.targets = goals;
        }
    }) {
        return;
    }
    assert_eq!(
        outcomes,
        vec![true, false],
        "an alive attacker is avenged; a dead one is not"
    );
}
/// `LivingEntity.canBeSeenAsEnemy` and `Axolotl`'s own.
#[test]
fn a_dead_invulnerable_or_playing_dead_mob_is_not_seen_as_an_enemy() {
    let cow = Mob::new(2, kind(), Vec3::ZERO, 0.0).seen(None, &crate::items::Items::empty());
    let enemy = |alive, invulnerable, playing_dead| {
        can_be_seen_as_enemy(&crate::mobs::Seen {
            alive,
            invulnerable,
            playing_dead,
            ..cow.clone()
        })
    };
    assert!(enemy(true, false, false));
    assert!(!enemy(false, false, false), "dead");
    assert!(!enemy(true, true, false), "invulnerable");
    assert!(!enemy(true, false, true), "playing dead");
}
/// `OwnerHurtByTargetGoal` and `OwnerHurtTargetGoal` never take an
/// invulnerable mob or an axolotl playing dead, and
/// `TargetGoal.canContinueToUse` drops a target that becomes either: all
/// three end in `LivingEntity.canAttack`.
#[test]
#[ignore = "daily"]
fn a_pet_leaves_an_invulnerable_or_playing_dead_mob_alone() {
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, _| {
        for case in 0..4 {
            let (hurt_by, axolotl) = (case < 2, case % 2 == 1);
            // Whether the cow is invulnerable, or the axolotl playing dead, at each of the
            // wolf's two goal ticks.
            for spared in [[false, false], [false, true], [true, true]] {
                let mut owner = test_player(Vec3::new(1.5, 64.0, 0.5));
                let record = Some((HurtWho::Mob(2), 5));
                let mut wolf_kind = (*kind()).clone();
                wolf_kind.species = Species::Wolf;
                let mut wolf = Mob::new(1, Arc::new(wolf_kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
                wolf.extra.tame = true;
                wolf.extra.owner = Some(owner.uuid);
                if hurt_by {
                    owner.hurt_by = record;
                    wolf.ai.targets.add(1, OwnerHurtBy::default());
                } else {
                    owner.last_hurt = record;
                    wolf.ai.targets.add(1, OwnerHurt::default());
                }
                let mut prey_kind = (*kind()).clone();
                if axolotl {
                    prey_kind.species = Species::Axolotl;
                }
                let mut prey = Mob::new(2, Arc::new(prey_kind), Vec3::new(2.5, 64.0, 0.5), 0.0);
                let mut goals = std::mem::take(&mut wolf.ai.targets);
                outcomes.push(spared.map(|flag| {
                    if axolotl {
                        prey.extra.axolotl.playing_dead = flag;
                    } else {
                        prey.invulnerable_flag = flag;
                    }
                    let seen = [prey.seen(None, &crate::items::Items::empty())];
                    let world = crate::mobs::MobWorld {
                        others: &seen,
                        player: Some(owner.clone()),
                        ..w.clone()
                    };
                    let mut lr = TestLevel::new(0);
                    let mut events = Vec::new();
                    let mut cx = Cx {
                        w: &world,
                        level: &mut lr.level(),
                        events: &mut events,
                    };
                    goals.tick(&mut wolf, &mut cx);
                    wolf.ai.target
                }));
            }
        }
    }) {
        return;
    }
    let prey = Some(Who::Mob(2));
    let expected = [[prey, prey], [prey, None], [None, None]];
    assert_eq!(outcomes, [expected; 4].concat());
}
/// `Wolf.wantsToAttack` refuses a tamed `AbstractHorse` of every kind
/// (undead horses, camels and trader llamas included) and any other
/// tamed `TamableAnimal` (nautili here), but not an untamed one.
#[test]
#[ignore = "daily"]
fn a_pet_leaves_tamed_horses_and_tamable_animals_alone() {
    let cases = [
        (Species::SkeletonHorse, true, false),
        (Species::ZombieHorse, true, false),
        (Species::SkeletonHorse, false, true),
        (Species::Horse, true, false),
        (Species::Camel, true, false),
        (Species::CamelHusk, true, false),
        (Species::TraderLlama, true, false),
        (Species::Nautilus, true, false),
        (Species::Nautilus, false, true),
        (Species::ZombieNautilus, true, false),
    ];
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, _| {
        for (species, tame, _) in cases {
            let mut world = w.clone();
            let p = test_player(Vec3::new(1.5, 64.0, 0.5));
            world.player = Some(p.clone());
            let mut wolf_kind = (*kind()).clone();
            wolf_kind.species = Species::Wolf;
            let mut wolf = Mob::new(1, Arc::new(wolf_kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
            wolf.extra.tame = true;
            wolf.extra.owner = Some(p.uuid);
            let mut horse_kind = (*kind()).clone();
            horse_kind.species = species;
            let mut horse = Mob::new(2, Arc::new(horse_kind), Vec3::new(2.5, 64.0, 0.5), 0.0);
            horse.extra.tame = tame;
            let seen = [horse.seen(None, &crate::items::Items::empty())];
            let world = crate::mobs::MobWorld {
                others: &seen,
                ..world
            };
            let mut p = p;
            p.hurt_by = Some((HurtWho::Mob(2), 5));
            let world = crate::mobs::MobWorld {
                player: Some(p),
                ..world
            };
            wolf.ai.targets.add(1, OwnerHurtBy::default());
            let mut lr = TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut lr.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut wolf.ai.targets);
            goals.tick(&mut wolf, &mut cx);
            outcomes.push(goals.is_running("OwnerHurtBy"));
            wolf.ai.targets = goals;
        }
    }) {
        return;
    }
    assert_eq!(
        outcomes,
        cases
            .iter()
            .map(|&(_, _, avenged)| avenged)
            .collect::<Vec<_>>(),
        "a tamed AbstractHorse or TamableAnimal is not avenged on; an untamed one is"
    );
}
/// `Cat.CatAvoidEntityGoal.canContinueToUse` is `!cat.isTame()
/// && super.canContinueToUse()`: taming a fleeing cat stops the flight.
#[test]
#[ignore = "daily"]
fn a_cat_stops_fleeing_when_it_is_tamed() {
    use crate::mobs::path::{Path, PathNode, PathType};
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, _| {
        for tame in [false, true] {
            let mut kind = (*kind()).clone();
            kind.species = Species::Cat;
            let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 65.0, 0.5), 0.0);
            m.extra.tame = tame;
            m.ai.nav.path = Some(Path {
                nodes: vec![
                    PathNode {
                        x: 0,
                        y: 65,
                        z: 0,
                        kind: PathType::Walkable,
                    },
                    PathNode {
                        x: 2,
                        y: 65,
                        z: 0,
                        kind: PathType::Walkable,
                    },
                ],
                next: 0,
                target: [2, 65, 0],
                dist_to_target: 0.0,
                reached: true,
            });
            let mut goal = CatAvoid(super::super::goals::AvoidEntity::new(
                super::super::goals::Avoid::Player,
                16.0,
                0.8,
                1.33,
            ));
            let mut lr = TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut lr.level(),
                events: &mut events,
            };
            outcomes.push(goal.can_continue(&mut m, &mut cx));
        }
    }) {
        return;
    }
    assert_eq!(
        outcomes,
        vec![true, false],
        "an untamed cat flees; a tamed one stops"
    );
}
