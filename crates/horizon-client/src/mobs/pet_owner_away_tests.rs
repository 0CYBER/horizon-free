//! `SitWhenOrderedToGoal.canUse`: a tame pet sits while its owner is null or
//! in another level, without an order.
use super::*;
use crate::mobs::{
    WhoLookup, sensor_scan_tests::kind, villager_brain::test_world::Fixture, world::test_player,
};
use std::sync::Arc;

const OWNER: [i32; 4] = [0, 0, 0, 7];

/// The level's other players: here, but in no view of the tick.
struct Unseen(&'static [[i32; 4]]);
impl WhoLookup for Unseen {
    fn who_by_uuid(&self, _: [i32; 4]) -> Option<Who> {
        None
    }
    fn player_in_level(&self, uuid: [i32; 4]) -> bool {
        self.0.contains(&uuid)
    }
}

fn pet(species: Species) -> Mob {
    let mut kind = kind();
    let (id, register): (&str, fn(&mut Mob)) = match species {
        Species::Wolf => ("minecraft:wolf", register),
        Species::Cat => ("minecraft:cat", register_cat),
        _ => ("minecraft:parrot", register_parrot),
    };
    let k = Arc::make_mut(&mut kind);
    k.id = id.into();
    k.species = species;
    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    register(&mut m);
    m.extra.tame = true;
    m.extra.owner = Some(OWNER);
    m.on_ground = true;
    m
}

/// One full update of the pet's goals, with `player` the only one the tick
/// sees and `unseen` the others of its level.
fn think(fixture: &mut Fixture, m: &mut Mob, player: Option<PlayerView>, unseen: &Unseen) {
    let mut lent = crate::health::LentLevel::take(&mut fixture.world);
    let mut w = fixture.mob_world(&[], 1000, 1000);
    w.player = player;
    w.who_lookup = Some(unseen);
    let mut level = fixture.damage_level(&mut lent);
    let mut events = Vec::new();
    let mut goals = std::mem::take(&mut m.ai.goals);
    goals.tick(
        m,
        &mut Cx {
            w: &w,
            level: &mut level,
            events: &mut events,
        },
    );
    m.ai.goals = goals;
    drop(level);
    lent.give_back(&mut fixture.world);
}

fn view(uuid: [i32; 4]) -> PlayerView {
    let mut p = test_player(Vec3::new(3.5, 64.0, 0.5));
    p.uuid = uuid;
    p
}

#[test]
fn a_pet_sits_while_its_owner_is_away() {
    for species in [Species::Wolf, Species::Cat, Species::Parrot] {
        let mut fixture = Fixture::new();
        let mut m = pet(species);
        let away = Unseen(&[]);
        think(&mut fixture, &mut m, Some(view(OWNER)), &away);
        assert!(!m.extra.sitting_pose, "{species:?}: sits beside its owner");

        // Offline or in another level: down it goes and stays, with a
        // bystander near or not, and the saved order is left alone.
        for player in [None, Some(view([0, 0, 0, 8]))] {
            for _ in 0..3 {
                think(&mut fixture, &mut m, player.clone(), &away);
                assert!(m.extra.sitting_pose, "{species:?}: up without its owner");
                assert!(!m.extra.sitting, "{species:?}: `Sitting` was changed");
            }
        }

        // The owner is back, or is here without a view: it gets up.
        think(&mut fixture, &mut m, Some(view(OWNER)), &away);
        assert!(!m.extra.sitting_pose, "{species:?}: its owner is back");
        think(&mut fixture, &mut m, None, &Unseen(&[OWNER]));
        assert!(
            !m.extra.sitting_pose,
            "{species:?}: its owner is in the level"
        );

        // A dead owner's body leaves the level.
        let mut dead = view(OWNER);
        dead.alive = false;
        think(&mut fixture, &mut m, Some(dead), &away);
        assert!(m.extra.sitting_pose, "{species:?}: its owner died");
    }
}

/// Neither a wild animal nor a pet in water or in the air sits for it.
#[test]
fn only_a_tame_pet_on_the_ground_sits_for_an_owner_who_is_away() {
    let cases: [(&str, fn(&mut Mob)); 3] = [
        ("wild", |m| {
            m.extra.tame = false;
            m.extra.owner = None;
        }),
        ("in water", |m| m.fluids.in_water = true),
        ("in the air", |m| m.on_ground = false),
    ];
    for (case, change) in cases {
        let mut fixture = Fixture::new();
        let mut m = pet(Species::Wolf);
        change(&mut m);
        think(&mut fixture, &mut m, None, &Unseen(&[]));
        assert!(!m.extra.sitting_pose, "{case}");
    }
}
