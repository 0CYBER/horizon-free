use super::*;
use crate::mobs::armadillo;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// A flat grass shelf for the spider to retreat across.
fn shelf(world: &mut crate::world::World, registry: &horizon_world::registry::BlockRegistry) {
    let grass = registry.default_state("minecraft:grass_block").unwrap();
    for cx in -3..3 {
        for cz in -3..3 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    for x in -40..=40 {
        for z in -40..=40 {
            world.set(x, 63, z, grass).unwrap();
        }
    }
}

/// A spider at (0.5, 64, 0.5) with its registered goals and an armadillo 3
/// blocks away in `state`, 40 ticks of its goals: whether it ever starts to
/// flee. `None` without the vanilla data.
fn flees(state: u8) -> Option<bool> {
    let mut kinds = None;
    crate::mobs::world::with_built_test_world(&[], shelf, |_, types| {
        kinds = Some((
            Arc::new(types.types["minecraft:spider"].clone()),
            Arc::new(types.types["minecraft:armadillo"].clone()),
        ));
    });
    let (spider, armadillo_kind) = kinds?;
    let mut a = Mob::new(2, armadillo_kind, Vec3::new(3.5, 64.0, 0.5), 0.0);
    a.extra.armadillo.state = state;
    a.on_ground = true;
    let seen = [a.seen(None, &crate::items::Items::empty())];
    let mut out = None;
    crate::mobs::world::with_built_test_world(&seen, shelf, |w, _| {
        let mut m = Mob::new(1, spider.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.on_ground = true;
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut level.level(),
            events: &mut events,
        };
        // `AvoidEntityGoal.canUse` also needs a random retreat spot and a
        // path to it, so give it a couple of seconds of goal ticks.
        let mut ran = false;
        for _ in 0..40 {
            m.ai.seen_cache.clear();
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            ran |= goals.is_running("AvoidEntity");
            m.ai.goals = goals;
        }
        out = Some(ran);
    });
    out
}

/// `Spider.registerGoals` avoids an armadillo only when `!isScared()`
/// (`ARMADILLO_STATE` is `IDLE`): a rolling, rolled-up or unrolling one does
/// not drive the spider away.
#[test]
#[ignore = "daily"]
fn a_spider_avoids_only_an_armadillo_that_is_not_scared() {
    let Some(idle) = flees(armadillo::IDLE) else {
        return;
    };
    assert!(
        idle,
        "an idle armadillo three blocks away sends the spider off"
    );
    for state in [armadillo::ROLLING, armadillo::SCARED, armadillo::UNROLLING] {
        assert_eq!(
            flees(state),
            Some(false),
            "a scared armadillo (state {state}) does not"
        );
    }
}
