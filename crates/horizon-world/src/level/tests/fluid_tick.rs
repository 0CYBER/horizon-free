//! Water left alone by a mod that took over its tick, and water that spreads as vanilla.
use super::*;

#[test]
#[ignore = "daily"]
fn water_spreads_on_a_floor() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let water = w.id("water", &[]);
    w.set(BlockPos::new(0, 1, 0), water);
    for _ in 0..60 {
        w.tick();
    }
    for d in 1..=7 {
        let pos = BlockPos::new(d, 1, 0);
        assert_eq!(
            w.prop(pos, "level"),
            d.to_string(),
            "flow at distance {d}: {}",
            w.name(pos)
        );
    }
    assert_eq!(w.get(BlockPos::new(8, 1, 0)), w.b().air());
    // Diagonals follow Manhattan distance.
    assert_eq!(w.prop(BlockPos::new(2, 1, 2), "level"), "4");
}

#[test]
#[ignore = "daily"]
fn refused_fluid_tick_leaves_the_water_alone() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let source = BlockPos::new(0, 1, 0);
    w.level.guarded.insert(source);
    let water = w.id("water", &[]);
    w.set(source, water);
    for _ in 0..60 {
        w.tick();
    }
    assert_eq!(w.get(source), water);
    assert_eq!(w.get(BlockPos::new(1, 1, 0)), w.b().air());
    // Allowed again, its tick is gone: nothing was left scheduled to run it.
    w.level.guarded.clear();
    for _ in 0..60 {
        w.tick();
    }
    assert_eq!(w.get(BlockPos::new(1, 1, 0)), w.b().air());
}

#[test]
#[ignore = "daily"]
fn refused_non_source_tick_keeps_exact_state_and_schedules_nothing() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let flowing = w.id("water", &[("level", "3")]);
    w.put(pos, flowing);
    w.level.guarded.insert(pos);
    assert_eq!(w.ticks.fluids.count(), 0);
    w.b().scheduled_fluid_tick(&mut w.level, &mut w.ticks, pos);
    assert_eq!(w.get(pos), flowing);
    assert_eq!(w.ticks.fluids.count(), 0);
    assert_eq!(w.ticks.blocks.count(), 0);
}

/// An off mod's water (#18519): its fluid tick hook is still asked, and the water keeps still.
#[test]
#[ignore = "daily"]
fn a_suppressed_fluid_tick_still_asks_its_hook() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let flowing = w.id("water", &[("level", "3")]);
    w.put(pos, flowing);
    w.level.suppressed.insert(flowing);
    w.b().scheduled_fluid_tick(&mut w.level, &mut w.ticks, pos);
    assert_eq!(w.level.fluid_asks.get(), 1, "the hook is asked");
    assert_eq!(w.get(pos), flowing, "a lone flowing water would dry");
    assert_eq!(w.ticks.fluids.count(), 0);
}

#[test]
#[ignore = "daily"]
fn suppressed_due_tick_is_deferred_until_woken_and_suppressed_neighbor_resends() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let flowing = w.id("water", &[("level", "3")]);
    w.put(pos, flowing);
    w.level.suppressed.insert(flowing);
    w.ticks
        .schedule_fluid(0, pos, crate::fluid::FluidKind::FlowingWater, 1);
    w.level.time = 1;
    w.b().tick_scheduled(&mut w.level, &mut w.ticks);
    assert_eq!(w.get(pos), flowing, "suppressed tick is deferred, not run");
    assert_eq!(w.ticks.fluids.count(), 1);
    w.level.suppressed.remove(&flowing);
    w.ticks.wake_deferred();
    w.b().tick_scheduled(&mut w.level, &mut w.ticks);
    assert_ne!(w.get(pos), flowing, "woken tick runs once unsuppressed");

    let gate_pos = BlockPos::new(2, 1, 0);
    let gate = w.id("oak_fence_gate", &[("open", "false")]);
    w.put(gate_pos, gate);
    w.level.suppressed.insert(gate);
    let redstone = w.b().named.redstone_block;
    w.b()
        .handle_neighbor_changed(&mut w.level, &mut w.ticks, gate_pos, redstone);
    assert!(w.level.sent_block_updates.contains(&gate_pos));
}
