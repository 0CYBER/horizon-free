//! Published loop `fluids.tick` for scheduled fluid ticks (`ServerLevel.tick` fluid phase).
//!
//! With no `[[native.loop]]` slot installed, `tick_scheduled_fluids` runs the default `()` slot,
//! which takes the exact `Behaviours::scheduled_step(..., true)` path.
use super::{Game, GameLevel};
use crate::game::published_loops::{Attributed, LoopFlow, LoopMod};
use horizon_client::Result;
use horizon_core::position::BlockPos;
use horizon_world::{
    fluid::FluidState,
    level::{Behaviours, LevelAccess, Ticks},
};

/// The scheduled fluid tick `fluids.tick` is visiting, as a slot gets it: the behaviours, level
/// and scheduled-tick queues lent for one call, plus the position and fluid state read when the
/// due tick was dequeued. Pinned to this build like a mixin's target.
pub(crate) struct FluidTick<'b, 'l, 'w, 't> {
    /// The world behaviours table, e.g. to call `behaviours.run_fluid_tick(level, ticks, pos)`.
    pub(crate) behaviours: &'b Behaviours,
    /// The level being ticked: implements `LevelAccess`, `LevelHost`, and `AttachmentHost`, and
    /// holds `world` (blocks, chunks, block entities, and mod attachments).
    pub(crate) level: &'l mut GameLevel<'w>,
    /// The level's scheduled block and fluid tick queues.
    pub(crate) ticks: &'t mut Ticks,
    /// The fluid's position.
    pub(crate) pos: BlockPos,
    /// The fluid state at `pos` when the due tick was dequeued.
    pub(crate) fluid: FluidState,
}

impl FluidTick<'_, '_, '_, '_> {
    /// Whether the block at `pos` still holds the kind of fluid the tick was dequeued for.
    fn holds_its_fluid(&self) -> bool {
        let now = self.behaviours.fluid(self.level.block_state(self.pos));
        now.kind().tick_type_id() == self.fluid.kind().tick_type_id()
    }
    /// Vanilla's fluid tick; `true` when an off mod suppressed it, so that it is deferred.
    fn run(&mut self) -> bool {
        (self.behaviours).run_fluid_tick(self.level, self.ticks, self.pos)
    }
}

/// A `[[native.loop]]` slot of `fluids.tick` (book: Published loops). The loop visits each due
/// scheduled fluid tick whose block still holds the scheduled fluid and asks each slot about it.
/// Pinned to this build like a mixin's target: its signatures and the cursor may change in any
/// build.
pub(crate) trait FluidTickSlot {
    /// Whether the loop runs slot callbacks instead of the game's fast path. False only for `()`,
    /// the game's own loop; a mod's slot always has it.
    const CUSTOM: bool = true;
    /// Whether [`Self::before`] may replace the fluid at `pos`, so the loop checks its fluid kind
    /// again after a [`LoopFlow::Continue`]. False only for `()`, whose `before` does nothing; a
    /// mod's slot always has it.
    const RECHECK: bool = true;
    /// Just before the visited fluid tick runs. [`LoopFlow::Skip`] leaves vanilla's fluid tick out
    /// this tick (for example, when the slot already moved volume itself) and does not defer the
    /// tick; [`LoopFlow::Stop`] ends the fluid tick pass, and the due ticks left run next tick.
    /// After [`LoopFlow::Continue`] from every slot the loop checks `pos` again: if the fluid kind
    /// changed (for example, water replaced by air or lava), vanilla's fluid tick does not run and
    /// no slot's [`Self::after`] is called for it.
    #[inline(always)]
    fn before(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) -> LoopFlow {
        let _ = tick;
        LoopFlow::Continue
    }
    /// Just after the visited fluid tick ran; not called when a slot skipped it, replaced its
    /// fluid kind, or when an off mod deferred the tick.
    #[inline(always)]
    fn after(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) {
        let _ = tick;
    }
}

/// No mod: the game's own loop.
impl FluidTickSlot for () {
    const CUSTOM: bool = false;
    const RECHECK: bool = false;
}

/// Two slots in order: `A` first, and `B` only while `A` answers [`LoopFlow::Continue`].
impl<A: FluidTickSlot, B: FluidTickSlot> FluidTickSlot for (A, B) {
    const CUSTOM: bool = A::CUSTOM || B::CUSTOM;
    const RECHECK: bool = A::RECHECK || B::RECHECK;
    #[inline(always)]
    fn before(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) -> LoopFlow {
        match self.0.before(tick) {
            LoopFlow::Continue => self.1.before(tick),
            answer => answer,
        }
    }
    #[inline(always)]
    fn after(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) {
        self.0.after(tick);
        self.1.after(tick);
    }
}

impl<N: LoopMod, T: FluidTickSlot> FluidTickSlot for Attributed<N, T> {
    #[inline(always)]
    fn before(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) -> LoopFlow {
        self.call(|slot| slot.before(tick))
    }
    #[inline(always)]
    fn after(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) {
        self.call(|slot| slot.after(tick));
    }
}

/// Closes the fluid tick pass however it ends: after a slot's panic or an error too, the due
/// ticks it did not reach stay due and the next pass can begin.
struct OpenPass<'g, 'a>(&'g mut Game<'a>);
impl Drop for OpenPass<'_, '_> {
    fn drop(&mut self) {
        let game = &mut *self.0;
        (game.res.behaviours()).scheduled_finish(&mut game.block_ticks, true);
    }
}

impl Game<'_> {
    /// The published loop `fluids.tick` (`published_loops.rs`): with no `[[native.loop]]` mod its
    /// slot is `()`, and a mod build installs its own copy of this function, with the mods' slots,
    /// through its replacement cell.
    #[horizon_mod_api_macros::horizon_loop(name = "fluids.tick", side = "server")]
    pub(super) fn tick_scheduled_fluids(&mut self) -> Result<()> {
        self.tick_scheduled_fluids_with(&mut ())
    }
    /// `tick_scheduled_fluids` with `slot` asked before and after each due fluid tick. Generic
    /// over the slot only, so it has no replacement cell of its own: a mod build compiles it.
    pub(crate) fn tick_scheduled_fluids_with<S: FluidTickSlot>(
        &mut self,
        slot: &mut S,
    ) -> Result<()> {
        // An empty collection would build three level views (begin, step,
        // finish), each listing the players. Keep the normal path if
        // flushing pending work could run callbacks. Recheck fluids
        // after block ticks, which may have scheduled them for this tick.
        if self.block_ticks.fluids.can_skip_tick(self.world.game_time)
            && self.level_events.is_empty()
            && self.spill.is_empty()
            && self.creatures.lan_particles.is_empty()
            && self.creatures.lan_sounds.is_empty()
        {
            self.skip_level_call();
            return Ok(());
        }
        if !self.with_level(|b, level, ticks| b.scheduled_begin(level, ticks, true)) {
            return Ok(());
        }
        let pass = OpenPass(self);
        let this = &mut *pass.0;
        loop {
            // Due ticks run against one level while each leaves nothing for the game to apply
            // (level events, spilled items or orbs): the next one would see the same level built
            // again.
            let more = this.with_level(|b, level, ticks| {
                loop {
                    let (more, stopped) = if S::CUSTOM {
                        let slot = &mut *slot;
                        let mut stopped = false;
                        let more = b.scheduled_fluid_step_with(
                            level,
                            ticks,
                            |behaviours, level, ticks, pos, fluid| {
                                let mut tick = FluidTick {
                                    behaviours,
                                    level,
                                    ticks,
                                    pos,
                                    fluid,
                                };
                                match slot.before(&mut tick) {
                                    LoopFlow::Continue => {
                                        if S::RECHECK && !tick.holds_its_fluid() {
                                            return false;
                                        }
                                        let deferred = tick.run();
                                        if !deferred {
                                            slot.after(&mut tick);
                                        }
                                        deferred
                                    }
                                    LoopFlow::Skip => false,
                                    LoopFlow::Stop => {
                                        stopped = true;
                                        false
                                    }
                                }
                            },
                        );
                        (more, stopped)
                    } else {
                        (b.scheduled_step(level, ticks, true), false)
                    };
                    if stopped {
                        break false;
                    }
                    if !more || !level.events.is_empty() || !level.spill.is_empty() {
                        break more;
                    }
                }
            });
            if !this.level_events.is_empty() {
                this.process_level_events()?;
            }
            if !more {
                break;
            }
        }
        this.with_level(|b, _, ticks| b.scheduled_finish(ticks, true));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{FluidTick, FluidTickSlot};
    use crate::game::Game;
    use crate::game::game_tests::tests::server_game;
    use crate::game::published_loops::LoopFlow;
    use horizon_client::chunk::Chunk;
    use horizon_core::position::{BlockPos, ChunkPos};
    use horizon_world::fluid::{FluidKind, FluidState};
    use horizon_world::level::LevelAccess;
    use horizon_world::registry::BlockStateId;
    use std::sync::Arc;

    fn block_state(game: &Game<'_>, name: &str) -> BlockStateId {
        game.pack.assets.registry.default_state(name).unwrap()
    }

    fn block_name<'a>(game: &'a Game<'_>, pos: BlockPos) -> &'a str {
        let state = game.world.block(pos.x, pos.y, pos.z);
        game.pack
            .assets
            .registry
            .state(state)
            .map_or("?", |s| &*s.name)
    }

    fn with_floor(test: impl FnOnce(&mut Game<'_>)) {
        let mut game_resources = None;
        let mut game = server_game(&mut game_resources);
        // Fluids tick in a lit chunk whose neighbours are loaded.
        Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap()).lit = true;
        for x in -1..=1 {
            for z in -1..=1 {
                if x != 0 || z != 0 {
                    game.world
                        .chunks
                        .insert((x, z), Arc::new(Chunk::empty(x, z)));
                }
            }
        }
        game.tickets
            .update(Some(horizon_client::ticket_levels::Sources {
                forced: vec![(0, 0)],
                ..Default::default()
            }));
        assert!(game.with_level(|_, level, _| level.is_ticking_chunk(ChunkPos::new(0, 0))));
        game.sync_tick_chunks();
        let stone = block_state(&game, "minecraft:stone");
        // Past the chunk's edges too: water flows only towards a drop within its reach.
        for x in -8..24 {
            for z in -8..24 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        game.world.game_time = 10;
        test(&mut game);
    }

    fn place_water_and_schedule(game: &mut Game<'_>, pos: BlockPos, trigger_time: i64) {
        let water = block_state(game, "minecraft:water");
        game.world.set(pos.x, pos.y, pos.z, water).unwrap();
        let scheduled = game
            .block_ticks
            .schedule_fluid(trigger_time, pos, FluidKind::Water, 0);
        assert_eq!(scheduled, horizon_core::ticks::ScheduleResult::Added);
    }

    #[test]
    #[ignore = "daily"]
    fn default_slot_runs_vanilla_fluid_tick() {
        with_floor(|game| {
            let source = BlockPos::new(4, 64, 4);
            place_water_and_schedule(game, source, 10);
            game.tick_scheduled_fluids().unwrap();
            assert_eq!(block_name(game, BlockPos::new(5, 64, 4)), "minecraft:water");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_slot_s_panic_leaves_the_unreached_ticks_due() {
        struct Panics;
        impl FluidTickSlot for Panics {
            fn before(&mut self, _: &mut FluidTick<'_, '_, '_, '_>) -> LoopFlow {
                panic!("fixture")
            }
        }

        with_floor(|game| {
            place_water_and_schedule(game, BlockPos::new(2, 64, 2), 6);
            place_water_and_schedule(game, BlockPos::new(10, 64, 10), 10);
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                game.tick_scheduled_fluids_with(&mut Panics)
            }));
            assert!(caught.is_err());
            let beside = BlockPos::new(11, 64, 10);
            assert_eq!(block_name(game, beside), "minecraft:air");
            game.tick_scheduled_fluids().unwrap();
            assert_eq!(block_name(game, beside), "minecraft:water");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn custom_slot_receives_state_and_overrides_flow() {
        const SKIP: BlockPos = BlockPos::new(2, 64, 2);
        const REPLACE: BlockPos = BlockPos::new(6, 64, 2);
        const CONTINUE: BlockPos = BlockPos::new(10, 64, 2);
        const STOP: BlockPos = BlockPos::new(2, 64, 10);
        const UNREACHED: BlockPos = BlockPos::new(10, 64, 10);

        struct Custom {
            stone: BlockStateId,
            air: BlockStateId,
            before: Vec<(BlockPos, FluidState)>,
            after: Vec<BlockPos>,
        }
        impl FluidTickSlot for Custom {
            fn before(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) -> LoopFlow {
                self.before.push((tick.pos, tick.fluid));
                if tick.pos == SKIP {
                    let _ = tick.level.set_raw(tick.pos, self.stone);
                    LoopFlow::Skip
                } else if tick.pos == REPLACE {
                    let _ = tick.level.set_raw(tick.pos, self.air);
                    LoopFlow::Continue
                } else if tick.pos == STOP {
                    LoopFlow::Stop
                } else {
                    LoopFlow::Continue
                }
            }
            fn after(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) {
                self.after.push(tick.pos);
            }
        }

        with_floor(|game| {
            let stone = block_state(game, "minecraft:stone");
            let air = block_state(game, "minecraft:air");
            // Strictly increasing trigger times guarantee visit order.
            place_water_and_schedule(game, SKIP, 6);
            place_water_and_schedule(game, REPLACE, 7);
            place_water_and_schedule(game, CONTINUE, 8);
            place_water_and_schedule(game, STOP, 9);
            place_water_and_schedule(game, UNREACHED, 10);

            let mut slot = Custom {
                stone,
                air,
                before: Vec::new(),
                after: Vec::new(),
            };
            game.tick_scheduled_fluids_with(&mut slot).unwrap();

            assert_eq!(
                slot.before,
                [
                    (SKIP, FluidState::WATER),
                    (REPLACE, FluidState::WATER),
                    (CONTINUE, FluidState::WATER),
                    (STOP, FluidState::WATER),
                ]
            );
            assert_eq!(slot.after, [CONTINUE]);
            assert_eq!(block_name(game, SKIP), "minecraft:stone");
            assert_eq!(
                block_name(game, BlockPos::new(SKIP.x + 1, SKIP.y, SKIP.z)),
                "minecraft:air"
            );
            assert_eq!(block_name(game, REPLACE), "minecraft:air");
            assert_eq!(
                block_name(game, BlockPos::new(CONTINUE.x + 1, CONTINUE.y, CONTINUE.z)),
                "minecraft:water"
            );
            assert_eq!(
                block_name(game, BlockPos::new(STOP.x + 1, STOP.y, STOP.z)),
                "minecraft:air"
            );
            assert_eq!(
                block_name(
                    game,
                    BlockPos::new(UNREACHED.x + 1, UNREACHED.y, UNREACHED.z)
                ),
                "minecraft:air"
            );

            // The stopped pass is closed, and the tick it left is still due.
            game.tick_scheduled_fluids().unwrap();
            assert_eq!(
                block_name(
                    game,
                    BlockPos::new(UNREACHED.x + 1, UNREACHED.y, UNREACHED.z)
                ),
                "minecraft:water"
            );
        });
    }
}
