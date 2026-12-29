//! Copying an area includes already-run ticks, and scheduling a second
//! copy can deduplicate it against the destination. Move only settled
//! queues, preserving each entry's deadline and deferred status.

use super::{BlockPos, ChunkPos, Error, FxHashSet, Read, Region, Result, Ticks};
use horizon_core::ticks::{ScheduleResult, ScheduledTick};

struct Entry {
    tick: ScheduledTick,
    fluid: bool,
    deferred: bool,
}

pub(super) struct Pending {
    entries: Vec<Entry>,
    toggles: Vec<(BlockPos, i64)>,
}

impl Pending {
    pub(super) fn prepare(view: &Read<'_>) -> Result<Self> {
        let ticks = view.ticks;
        let area = view.region.area;
        // Bound the *scan*, including entries in the same chunk outside the
        // boxes and work in flight for redstone and pistons.
        let mut budget = 65_536usize;
        for count in [
            ticks.torch_toggles.len(),
            ticks.block_events.len(),
            ticks.moving_pistons.len(),
            ticks.piston_pushes.len(),
        ] {
            budget = budget.checked_sub(count).ok_or(Error::BudgetExceeded)?;
        }
        if ticks.block_events.iter().any(|e| area.contains(e.pos))
            || ticks.moving_pistons.iter().any(|&(p, _)| area.contains(p))
            || ticks
                .piston_pushes
                .iter()
                .any(|&(p, _, _)| area.contains(p))
        {
            return Err(Error::Busy);
        }
        let mut entries = Vec::new();
        let mut keys = FxHashSet::default();
        for (fluid, queue) in [(false, &ticks.blocks), (true, &ticks.fluids)] {
            if queue.is_collecting() {
                return Err(Error::Busy);
            }
            for (x, z) in view.region.columns() {
                let key = ChunkPos::new(x, z);
                let chunk = queue.chunk(key).ok_or(Error::NotLoaded)?;
                if chunk.has_pending() {
                    return Err(Error::NotLoaded);
                }
                budget = budget
                    .checked_sub(chunk.count())
                    .ok_or(Error::BudgetExceeded)?;
                let queued = chunk.queued();
                for (deferred, list) in [(false, queued.as_ref()), (true, chunk.deferred())] {
                    for &tick in list {
                        if tick.pos.chunk() != key {
                            return Err(Error::Unsupported);
                        }
                        if !area.contains(tick.pos) {
                            continue;
                        }
                        // A saved list can contain repeated keys. The regular
                        // scheduler would silently keep only the first.
                        if !keys.insert((fluid, tick.pos, tick.kind)) {
                            return Err(Error::Unsupported);
                        }
                        entries.push(Entry {
                            tick,
                            fluid,
                            deferred,
                        });
                    }
                }
            }
        }
        entries.sort_by_key(|e| e.tick.sub_tick_order);
        let toggles = ticks
            .torch_toggles
            .iter()
            .copied()
            .filter(|(p, _)| area.contains(*p))
            .collect();
        Ok(Self { entries, toggles })
    }

    pub(super) fn take(&self, ticks: &mut Ticks, region: Region) {
        for (fluid, queue) in [(false, &mut ticks.blocks), (true, &mut ticks.fluids)] {
            if self.entries.iter().any(|e| e.fluid == fluid) {
                queue.clear_area(region.area);
            }
        }
        if !self.toggles.is_empty() {
            ticks
                .torch_toggles
                .retain(|(p, _)| !region.area.contains(*p));
        }
    }

    pub(super) fn install(self, ticks: &mut Ticks, offset: BlockPos) {
        let translate = |pos: BlockPos| pos.offset(offset.x, offset.y, offset.z);
        for Entry {
            mut tick,
            fluid,
            deferred,
        } in self.entries
        {
            // Game time is shared, even when the parked world's cached
            // game_time is behind. Only the sub-tick counters are per-level.
            tick.pos = translate(tick.pos);
            tick.sub_tick_order = ticks.next_sub_tick();
            let queue = if fluid {
                &mut ticks.fluids
            } else {
                &mut ticks.blocks
            };
            let result = if deferred {
                queue.defer(tick)
            } else {
                queue.schedule(tick)
            };
            assert_eq!(
                result,
                ScheduleResult::Added,
                "preflighted unique tick in a registered chunk"
            );
        }
        if !self.toggles.is_empty() {
            ticks
                .torch_toggles
                .extend(self.toggles.into_iter().map(|(p, t)| (translate(p), t)));
            ticks.torch_toggles.sort_by_key(|&(_, time)| time);
        }
    }
}
