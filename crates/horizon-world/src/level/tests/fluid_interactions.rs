//! Fluid reactions mods declare, beside and below, over the vanilla ones.
use super::*;
use crate::fluid_interactions::{FluidContact, FluidInteraction, FluidNeighbour};
use crate::level::fluid_interactions::FluidInteractions;

const AT: BlockPos = BlockPos { x: 0, y: 2, z: 0 };
const BESIDE: BlockPos = BlockPos { x: 1, y: 2, z: 0 };
const BELOW: BlockPos = BlockPos { x: 0, y: 1, z: 0 };

fn rule(
    source: &str,
    contact: FluidContact,
    with: FluidNeighbour,
    result: &str,
) -> FluidInteraction {
    FluidInteraction {
        source: format!("minecraft:{source}"),
        contact,
        with,
        result: format!("minecraft:{result}"),
        flowing_result: None,
    }
}

fn block(name: &str) -> FluidNeighbour {
    FluidNeighbour::Block(format!("minecraft:{name}"))
}

/// Its own tables: the shared fixture has no reactions.
fn declaring(rules: &[FluidInteraction]) -> Fixture {
    let root = crate::test_prepared::mandatory_prepared_root("block-behaviours.json");
    let registry = data::load_registry(&root).unwrap();
    let mut behaviours = Behaviours::load(&registry, &root).unwrap();
    behaviours.fluid_interactions = FluidInteractions::resolve(&behaviours, rules);
    Fixture {
        registry,
        behaviours,
    }
}

fn fizzes(w: &World) -> usize {
    let fizz = |e: &&LevelEvent| matches!(e, LevelEvent::LevelEvent { id: 1501, .. });
    w.level.events.iter().filter(fizz).count()
}

#[test]
#[ignore = "daily"]
fn a_side_reaction_changes_the_fluid_and_leaves_vanillas_first() {
    let mut by_flow = rule("lava", FluidContact::Side, block("packed_ice"), "obsidian");
    by_flow.flowing_result = Some("minecraft:tuff".into());
    let water = FluidNeighbour::Fluid("minecraft:water".into());
    let f = declaring(&[
        by_flow,
        rule("lava", FluidContact::Side, water, "diamond_block"),
        rule("lava", FluidContact::Side, block("dirt"), "not_a_block"),
    ]);
    let mut w = World::new(&f);
    let (lava, ice) = (w.id("lava", &[]), w.id("packed_ice", &[]));

    // At once, as the fluid is placed: no tick is left to run.
    w.set(BESIDE, ice);
    w.set(AT, lava);
    assert_eq!(w.name(AT), "obsidian[]");
    assert_eq!(w.get(BESIDE), ice);
    assert_eq!((w.ticks.fluids.count(), fizzes(&w)), (0, 1));

    // Flowing, it makes the other block; also as the neighbour arrives.
    let mut w = World::new(&f);
    w.set(AT, w.id("lava", &[("level", "2")]));
    w.set(BESIDE, ice);
    assert_eq!(w.name(AT), "tuff[]");

    // Lava and water stay vanilla's, and a rule naming no block is no rule.
    let mut w = World::new(&f);
    w.set(BESIDE, w.id("water", &[]));
    w.set(AT, lava);
    assert_eq!(w.name(AT), "obsidian[]");
    let mut w = World::new(&f);
    w.set(BESIDE, w.id("dirt", &[]));
    w.set(AT, lava);
    assert_eq!(w.get(AT), lava);
    assert_eq!(w.ticks.fluids.count(), 1);

    // A cancelled placement leaves the fluid, which still fizzes, as lava beside water.
    let mut w = World::new(&f);
    w.level.refuse_fluid_blocks = true;
    w.set(BESIDE, ice);
    w.set(AT, lava);
    assert_eq!(w.get(AT), lava);
    assert_eq!((w.ticks.fluids.count(), fizzes(&w)), (0, 1));
}

#[test]
#[ignore = "daily"]
fn a_downward_reaction_changes_the_block_below_before_the_fluid_replaces_it() {
    let lava = FluidNeighbour::Fluid("minecraft:lava".into());
    let f = declaring(&[
        rule("water", FluidContact::Down, lava, "tuff"),
        rule("water", FluidContact::Down, block("sand"), "clay"),
    ]);
    let flow_onto = |below: &str, prepare: fn(&mut World)| {
        let mut w = World::new(&f);
        w.floor(1, 3, "stone");
        w.put(BELOW, w.id(below, &[]));
        prepare(&mut w);
        // Its tick alone: placed with updates, water would first turn the lava below to obsidian.
        w.put(AT, w.id("water", &[]));
        w.b().scheduled_fluid_tick(&mut w.level, &mut w.ticks, AT);
        w
    };
    for (below, result) in [("lava", "tuff[]"), ("sand", "clay[]")] {
        let mut w = flow_onto(below, |_| {});
        assert_eq!(w.name(BELOW), result);
        assert_eq!(fizzes(&w), 1);
        // As lava over water: it spreads aside on its next tick, not with the reaction.
        assert_eq!(w.get(BESIDE), w.b().air());
        for _ in 0..5 {
            w.tick();
        }
        assert_eq!(w.name(BESIDE), "water[level=1]");
    }
    // Refused, the block stays and the water flows on over it.
    let w = flow_onto("sand", |w| {
        w.level.refuse_fluid_blocks = true;
    });
    assert_eq!(w.name(BELOW), "sand[]");
    assert_eq!(w.name(BESIDE), "water[level=1]");
    let w = flow_onto("lava", |w| {
        w.level.guarded.insert(BELOW);
    });
    assert_eq!(w.name(BELOW), "lava[level=0]");
    assert_eq!(fizzes(&w), 0);
}

/// Over a cell it could fall into, flowing water has no other way on when its reaction fails.
#[test]
#[ignore = "daily"]
fn a_failed_downward_reaction_over_air_still_lets_the_fluid_spread_aside() {
    let f = declaring(&[rule("water", FluidContact::Down, block("air"), "clay")]);
    let run = |y: i32, level: &str, refuse: bool| {
        let mut w = World::new(&f);
        w.level.refuse_fluid_blocks = refuse;
        let at = BlockPos::new(0, y, 0);
        w.put(BlockPos::new(-1, y, 0), w.id("water", &[]));
        w.put(at, w.id("water", &[("level", level)]));
        w.b().scheduled_fluid_tick(&mut w.level, &mut w.ticks, at);
        let below = w.name(BlockPos::new(0, y - 1, 0));
        (below, w.name(BlockPos::new(1, y, 0)))
    };
    let clay_only = ("clay[]".to_owned(), "air[]".to_owned());
    assert_eq!(run(2, "1", false), clay_only);
    let aside = |level: &str| ("air[]".to_owned(), format!("water[level={level}]"));
    assert_eq!(run(2, "1", true), aside("2"));
    // Nothing can be placed under the world.
    let bottom = World::new(&f).level.min_y();
    assert_eq!(run(bottom, "0", false).1, aside("1").1);
}
