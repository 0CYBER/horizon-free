use super::*;
use crate::mobs::world::with_built_test_world_rules;

#[test]
#[ignore = "daily"]
fn a_lamb_that_grows_up_grazing_moves_clear_of_the_fence() {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world
            .chunks
            .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        let grass = registry.default_state("minecraft:grass_block").unwrap();
        let fence = registry.default_state("minecraft:oak_fence").unwrap();
        let tuft = registry.default_state("minecraft:short_grass").unwrap();
        world.set(8, 63, 8, grass).unwrap();
        world.set(9, 63, 8, grass).unwrap();
        world.set(8, 64, 8, fence).unwrap();
        world.set(9, 64, 8, tuft).unwrap();
    };
    let ran = with_built_test_world_rules(&[], false, true, build, |w, types| {
        let kind = Arc::new(types.types["minecraft:sheep"].clone());
        let mut level = crate::health::TestLevel::new(0);
        // Inside the fence block the lamb grazes the block below. In the
        // adjacent block it eats short grass. Both fit until it grows.
        for x in [8.85, 9.0] {
            let mut m = Mob::new(1, kind.clone(), Vec3::new(x, 64.0, 8.5), 0.0);
            m.age = 20;
            m.extra.age = -600;
            let mut cx = Cx {
                w,
                level: &mut level.level(),
                events: &mut Vec::new(),
            };
            let mut goal = EatBlock::default();
            goal.start(&mut m, &mut cx);
            while goal.can_continue(&mut m, &mut cx) {
                goal.tick(&mut m, &mut cx);
            }
            assert_eq!(m.extra.age, 0);
            // East face at 8.625 plus the adult's half width of 0.45.
            assert!(
                (m.position.x - 9.075).abs() < 1.0e-6,
                "{x} -> {:?}",
                m.position
            );
        }
    });
    assert!(ran, "vanilla data is missing");
}

/// A sheep on a wide grass shelf, ticked long enough for its `EatBlockGoal`
/// (1 in 1000 a tick) to fire several times: every event it pushed, with
/// the `mob_griefing` game rule at `griefing` and `mob_drops` on. `tufts`
/// puts short grass at the sheep's own feet, so the goal takes the
/// `destroyBlock` half; without it the sheep stands on the grass and takes
/// the grass-to-dirt half.
fn sheep_events(griefing: bool, tufts: bool) -> Option<Vec<MobEvent>> {
    sheep_events_hooked(griefing, tufts, None)
}

fn sheep_events_hooked(
    griefing: bool,
    tufts: bool,
    hooks: Option<&dyn crate::mobs::MobHooks>,
) -> Option<Vec<MobEvent>> {
    let mut out = None;
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        let grass = registry.default_state("minecraft:grass_block").unwrap();
        let tuft = registry.default_state("minecraft:short_grass").unwrap();
        for cx in -3..3 {
            for cz in -3..3 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -8..=8 {
            for z in -8..=8 {
                world.set(x, 63, z, grass).unwrap();
                if tufts {
                    world.set(x, 64, z, tuft).unwrap();
                }
            }
        }
    };
    with_built_test_world_rules(&[], griefing, true, build, |w, types| {
        let mut hooked = w.clone();
        hooked.mob_hooks = hooks;
        let w = &hooked;
        let kind = Arc::new(types.types["minecraft:sheep"].clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut events = Vec::new();
        for _ in 0..6000 {
            crate::mobs::ai::tick(&mut m, w, level, &mut events);
        }
        out = Some(events);
    });
    out
}

/// `EatBlockGoal.tick` puts the `levelEvent` + `setBlock` behind
/// `MOB_GRIEFING` and leaves `Mob.ate` outside it, so with the rule off the
/// goal still runs (`EntityEvent` 10) and still shears the coat, and the
/// grass stays.
#[test]
#[ignore = "daily"]
fn the_eat_goal_turns_grass_to_dirt_only_with_mob_griefing() {
    let Some(on) = sheep_events(true, false) else {
        return;
    };
    let Some(off) = sheep_events(false, false) else {
        return;
    };
    let dirt = |events: &[MobEvent]| {
        events
            .iter()
            .filter(
                |e| matches!(e, MobEvent::SetBlockName { name, .. } if *name == "minecraft:dirt"),
            )
            .count()
    };
    let ate = |events: &[MobEvent]| {
        events
            .iter()
            .filter(|e| matches!(e, MobEvent::EntityEvent { event: 10, .. }))
            .count()
    };
    assert!(dirt(&on) > 0, "mob_griefing on: {}", dirt(&on));
    assert_eq!(dirt(&off), 0, "mob_griefing off must leave the grass alone");
    assert!(ate(&off) > 0, "the goal still runs with the rule off");
}

/// Grants griefing to mob 1 only: what a mod's `entity_mob_griefing` does.
struct GriefFor1;
impl crate::mobs::MobHooks for GriefFor1 {
    fn enderman_anger_suppressed(&self, _: u32, _: &crate::mobs::PlayerView) -> bool {
        false
    }
    fn can_grief(&self, mob: u32, rule: bool) -> bool {
        rule || mob == 1
    }
    fn grief_hooked(&self) -> bool {
        true
    }
    fn living_visibility(&self, _: &crate::mobs::PlayerView, _: u32, visibility: f64) -> f64 {
        visibility
    }
}

/// NeoForge's `canEntityGrief`: with the rule off, a mod's yes for this
/// sheep lets it eat the grass (and only through `MobWorld::can_grief`).
#[test]
#[ignore = "daily"]
fn a_mods_grief_answer_overrides_the_rule_for_its_mob() {
    let Some(off) = sheep_events_hooked(false, false, Some(&GriefFor1)) else {
        return;
    };
    let dirt = off
        .iter()
        .filter(|e| matches!(e, MobEvent::SetBlockName { name, .. } if *name == "minecraft:dirt"))
        .count();
    assert!(dirt > 0, "the hook's yes eats the grass with the rule off");
}

/// The edible half of the same gate (`ifeq 89` skips
/// `Level.destroyBlock(pos, false)`): short grass at the sheep's feet
/// disappears with the rule on and stays with it off, while the goal eats
/// either way.
#[test]
#[ignore = "daily"]
fn the_eat_goal_breaks_short_grass_only_with_mob_griefing() {
    let Some(on) = sheep_events(true, true) else {
        return;
    };
    let Some(off) = sheep_events(false, true) else {
        return;
    };
    let bitten = |events: &[MobEvent]| {
        events
            .iter()
            .filter(|e| matches!(e, MobEvent::BreakBlock { drop: false, .. }))
            .count()
    };
    let ate = |events: &[MobEvent]| {
        events
            .iter()
            .filter(|e| matches!(e, MobEvent::EntityEvent { event: 10, .. }))
            .count()
    };
    assert!(bitten(&on) > 0, "mob_griefing on: {}", bitten(&on));
    assert_eq!(
        bitten(&off),
        0,
        "mob_griefing off must leave the tufts alone"
    );
    assert!(ate(&off) > 0, "the goal still runs with the rule off");
}
