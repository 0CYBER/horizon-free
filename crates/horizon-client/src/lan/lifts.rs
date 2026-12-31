//! A delayed rider can land on a lift after it has moved again. Keep the piston moves
//! beneath each rider with the guest, so a region handoff takes just that rider's history.
use super::{
    hub::{Hub, TickCtx},
    solids,
};
use crate::collisions::SceneCollisions;
use horizon_anticheat::Check;
use horizon_core::{LevelName, fast_hash::FxHashMap};
use horizon_world::piston_shape::MovingPistonState;
use smallvec::SmallVec;
use std::collections::VecDeque;

type Move = ([i32; 3], MovingPistonState);

struct Sample {
    // The local tick, or the last ping sent before a handoff if that clock was ahead.
    tick: u64,
    turn: u64,
    // One bit per destination in a 5 by 5 square at this height. Only blocks
    // with identical motion in the same snapshot share a sample.
    origin: [i32; 3],
    cells: u32,
    state: MovingPistonState,
}

pub(super) struct Lift {
    level: LevelName,
    turn: u64,
    samples: VecDeque<Sample>,
}

// Bound even continuously moving stacks.
const MAX_SAMPLES: usize = 64;

impl Lift {
    fn note(&mut self, tick: u64, origin: [i32; 3], [x, _, z]: [i32; 3], state: MovingPistonState) {
        let bit = 1u32 << ((x - origin[0]) + 5 * (z - origin[2]));
        // A mixed platform can interleave several materials and layers in one snapshot.
        let mut snapshot = self
            .samples
            .iter_mut()
            .rev()
            .take_while(|s| s.turn == self.turn && s.tick == tick);
        if let Some(s) = snapshot.find(|s| {
            s.origin == origin
                && s.state.moved_state == state.moved_state
                && s.state.direction == state.direction
                && s.state.extending == state.extending
                && s.state.source == state.source
                && s.state.progress == state.progress
                && s.state.previous_progress == state.previous_progress
        }) {
            s.cells |= bit;
            return;
        }
        if self.samples.len() == MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample {
            tick,
            turn: self.turn,
            origin,
            cells: bit,
            state,
        });
    }

    /// Age samples by turns with the guest, independent of the two regions' clocks.
    pub(super) fn advance(&mut self) -> bool {
        self.turn += 1;
        while self
            .samples
            .front()
            .is_some_and(|s| self.turn - s.turn > solids::KEPT)
        {
            self.samples.pop_front();
        }
        !self.samples.is_empty()
    }
}

impl Hub {
    pub(super) fn clear_lifts(&mut self) {
        self.guests
            .update_where(|g| g.lift.is_some(), |g| g.lift = None);
    }

    pub(super) fn note_lifts(&mut self, moving: &[Move]) {
        if moving.is_empty()
            || self.guests.is_empty()
            || !self
                .anticheat
                .as_ref()
                .is_some_and(|ac| ac.config.runs(Check::Ground))
        {
            return;
        }
        // A rider can take a step onto a neighbouring column before the move arrives.
        // Index small sections around riders, including room for a sideways slide.
        // A distant farm costs one lookup per move and no storage.
        struct Rider<'a> {
            index: usize,
            x: i32,
            y: f64,
            z: i32,
            moves: SmallVec<[&'a Move; 12]>,
        }
        let mut sections: FxHashMap<[i32; 3], SmallVec<[usize; 2]>> = FxHashMap::default();
        let mut riders = Vec::new();
        for (index, g) in self.guests.iter().enumerate() {
            if !self.here(g) || g.creative() || g.spectator() || g.fall_flying {
                continue;
            }
            let [x, y, z] = g.position.map(|v| v.floor() as i32);
            for sx in (x - 2) >> 2..=(x + 2) >> 2 {
                for sz in (z - 2) >> 2..=(z + 2) >> 2 {
                    for sy in (y - 8) >> 4..=(y + 8) >> 4 {
                        sections.entry([sx, sy, sz]).or_default().push(riders.len());
                    }
                }
            }
            riders.push(Rider {
                index,
                x,
                y: g.position[1],
                z,
                moves: SmallVec::new(),
            });
        }
        if riders.is_empty() {
            return;
        }
        for item @ &([x, y, z], state) in moving {
            let Some(indices) = sections.get(&[x >> 2, y >> 4, z >> 2]) else {
                continue;
            };
            let [dx, _, dz] = state.movement_direction().normal();
            for &i in indices {
                let r = &mut riders[i];
                let near = |x: i32, z: i32| x.abs_diff(r.x) <= 1 && z.abs_diff(r.z) <= 1;
                if (r.y - f64::from(y)).abs() <= 8.0 && (near(x, z) || near(x - dx, z - dz)) {
                    r.moves.push(item);
                }
            }
        }
        let tick = self.ticks;
        for r in riders {
            if r.moves.is_empty() {
                continue;
            }
            self.guests.update_nameless(r.index, |g| {
                let lift = g.lift.get_or_insert_with(|| {
                    Box::new(Lift {
                        level: g.dimension,
                        turn: 0,
                        samples: VecDeque::new(),
                    })
                });
                if lift.level != g.dimension {
                    lift.level = g.dimension;
                    lift.samples.clear();
                }
                // anticheat_ping waits for the new region to pass the last ping
                // before sending another. Its old reply cannot cover this move.
                let last = g.record.as_deref().and_then(|r| r.last_pinged());
                let tick = tick.max(last.unwrap_or_default());
                for &([x, y, z], state) in r.moves {
                    let origin = [r.x - 2, y, r.z - 2];
                    lift.note(tick, origin, [x, y, z], state);
                }
            });
        }
    }

    pub(super) fn on_lift(&self, i: usize, at: [f64; 3], ctx: &TickCtx) -> bool {
        let g = &self.guests[i];
        let (Some(lift), Some(binding)) = (&g.lift, ctx.collision) else {
            return false;
        };
        if lift.level != g.dimension {
            return false;
        }
        let Some(pistons) = binding.pistons() else {
            return false;
        };
        let heard = g.record.as_deref().and_then(|r| r.seen());
        let lag = solids::round_trip(g.latency.load(std::sync::atomic::Ordering::Relaxed));
        let half = f64::from(g.dimensions().width) / 2.0;
        let mut scene = SceneCollisions {
            world: ctx.world,
            binding,
            subject: None,
        };
        for s in lift.samples.iter().rev() {
            if heard.map_or(lift.turn - s.turn > lag, |seen| s.tick < seen) {
                continue;
            }
            let [x0, y, z0] = s.origin;
            let dy = at[1] - f64::from(y);
            if !(-1.0..=2.5).contains(&dy) {
                continue;
            }
            let [mx, _, mz] = s.state.movement_direction().normal();
            let over = |x: f64, z: f64| {
                x + half > 0.0 && x - half < 1.0 && z + half > 0.0 && z - half < 1.0
            };
            let mut cells = s.cells;
            while cells != 0 {
                let bit = cells.trailing_zeros() as i32;
                cells &= cells - 1;
                let x = x0 + bit % 5;
                let z = z0 + bit / 5;
                let dx = at[0] - f64::from(x);
                let dz = at[2] - f64::from(z);
                if !(over(dx, dz) || over(dx + f64::from(mx), dz + f64::from(mz))) {
                    continue;
                }
                // Only positions the block actually reached, including its starting point
                // when the first snapshot is already partway through the move.
                for progress in [s.state.previous_progress, s.state.progress] {
                    let state = MovingPistonState {
                        progress,
                        ..s.state
                    };
                    if pistons
                        .collision_shape(&mut scene, [x, y, z], state, None)
                        .is_ok_and(|shape| {
                            shape.boxes().iter().any(|b| {
                                let (lo, hi) = (b.min_position(), b.max_position());
                                (dy - hi.y).abs() <= 1.0e-7
                                    && dx + half > lo.x
                                    && dx - half < hi.x
                                    && dz + half > lo.z
                                    && dz - half < hi.z
                            })
                        })
                    {
                        return true;
                    }
                }
            }
        }
        false
    }
}
