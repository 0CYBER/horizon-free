//! Ghost blocks: a client standing on a block the server doesn't have (a placement or a break it
//! predicted wrong) claims the ground with every move. The server tells it what is under the spot
//! it claimed, and a little ahead of where it walks. Where the client just used a block there (a
//! placement the server may have refused, `block_used`), `ground` drops its claims at that height,
//! on and around the cells it was told, without a flag for a round trip of a slow connection while
//! it hears ([`GHOST_GRACE`]). All of it is the level's the guest is in: another's is forgotten.
//! A block taken from under a client the server had standing on it is `ground`'s own grace.
use super::*;

/// Server ticks from the send that begins a repair in which its ground claims are dropped without
/// a flag (`Hub::anticheat_ground`): a round trip of a slow connection, for the client to hear what
/// is under it and fall.
pub(in crate::lan) const GHOST_GRACE: u64 = 20;

/// Ticks after a block use in which a refused claim on or beside its cells begins a repair's grace.
const CAUSE: u64 = 40;

/// A repair's grace begins only after this many ticks without a refused claim's send: a client that
/// claims the ground on and on, using blocks under it now and then, is not given one each time.
const REPAIR_GAP: u64 = 100;

/// How far, in blocks across, a claim's cells may be from those a repair told and keep its grace.
const NEAR_TOLD: i32 = 2;

/// The same cells are told again no sooner than this many ticks after.
const RESEND: u64 = 20;

/// How far ahead of a moving claim, in blocks, the blocks under the box are told with it: a
/// sprinting client is on the next cell before the next correction arrives.
const AHEAD: [f64; 2] = [1.0, 2.0];

/// The most cells one send holds: the four corners under the box at the spot and at each place
/// ahead, on two layers.
const MOST: usize = 4 * (1 + AHEAD.len()) * 2;

/// Cells, each once, in the order they came.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::lan) struct Cells {
    len: u8,
    at: [[i32; 3]; MOST],
}

impl Cells {
    fn push(&mut self, cell: [i32; 3]) {
        let len = usize::from(self.len);
        if len < MOST && !self.as_slice().contains(&cell) {
            self.at[len] = cell;
            self.len += 1;
        }
    }

    pub(in crate::lan) fn as_slice(&self) -> &[[i32; 3]] {
        &self.at[..usize::from(self.len)]
    }
}

/// A send of the blocks under a claim: its hub tick, cells, and the height claimed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::lan) struct Sent {
    tick: u64,
    cells: Cells,
    y: f64,
}

/// Level `dimension`, as a number a `Sent` keeps.
fn level_of(dimension: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    dimension.hash(&mut hasher);
    hasher.finish()
}

/// What a guest was told of the blocks under its ground claims the server didn't believe, in one
/// level.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::lan) struct ClaimBlocks {
    /// The level all of this is in (`level_of`).
    level: u64,
    /// The last send for a claim `ground` refused, and the hub tick its repair's grace began.
    refused: Option<Sent>,
    repair: Option<u64>,
    /// The hub tick of the guest's last block use and its two cells, the clicked one and the one
    /// beside it, until a repair's grace takes it.
    cause: Option<(u64, [[i32; 3]; 2])>,
    /// The last send for a claim that stood with nothing around the body (an edge step, or with
    /// `ground` off): it begins no repair.
    floating: Option<Sent>,
    /// The hub tick of the last send of either, and whether it was for a refused claim: one a
    /// tick, so a burst of moves heard in one tick is not told a set of cells each.
    last: Option<(u64, bool)>,
}

impl ClaimBlocks {
    /// None yet, for a guest that just entered level `dimension` (a level change or a respawn):
    /// what it was told in the level it left, its repair and its block use are forgotten.
    pub(in crate::lan) fn entered(dimension: &str) -> Self {
        Self {
            level: level_of(dimension),
            ..Self::default()
        }
    }

    /// These in level `level`: what another level's were is forgotten. A guard behind `entered`,
    /// for a guest whose level was set some other way.
    fn in_level(&mut self, level: u64) -> &mut Self {
        if self.level != level {
            *self = Self {
                level,
                ..Self::default()
            };
        }
        self
    }
}

impl Hub {
    /// Guest `i` used a block at `pos`, on face `face` (`Direction` id), as its packet says, within
    /// its reach. Vanilla's handleUseItemOn tells its client what is at that cell and the one
    /// beside it, whatever the use did: a placement the server refused leaves a block there that
    /// only the client has. The cause a refused claim on or beside them in the next [`CAUSE`] ticks
    /// begins a repair's grace for.
    pub(in crate::lan) fn block_used(&mut self, i: usize, pos: [i32; 3], face: i32) {
        let [x, y, z] = pos;
        let beside = match face {
            0 => [x, y - 1, z],
            1 => [x, y + 1, z],
            2 => [x, y, z - 1],
            3 => [x, y, z + 1],
            4 => [x - 1, y, z],
            _ => [x + 1, y, z],
        };
        let tick = self.ticks;
        let context = &self.loop_context;
        self.guests.update(i, |g| {
            if g.may_reach_block(context, pos) {
                let level = level_of(&g.dimension);
                g.claim_blocks.in_level(level).cause = Some((tick, [pos, beside]));
            }
        });
    }

    /// Whether a claim of the ground at `to` from guest `i` is dropped without a flag: in the
    /// first [`GHOST_GRACE`] ticks of a repair's grace, in its level, at the height of the claim it was
    /// last told about (or of a higher one since on the same cells), and on or beside the cells it
    /// was told. A client on a block the server doesn't have stands at that block's top until it
    /// hears; one claiming the ground through a fall (a no-fall) claims it lower every tick, and
    /// one claiming it elsewhere has no block it was told about under it.
    pub(in crate::lan) fn ghost_grace(&self, i: usize, to: [f64; 3]) -> bool {
        let g = &self.guests[i];
        let claims = &g.claim_blocks;
        let claimed = self.support_cells(i, to);
        let near = |s: &Sent| {
            claimed.as_slice().iter().any(|c| {
                s.cells
                    .as_slice()
                    .iter()
                    .any(|t| (c[0] - t[0]).abs() <= NEAR_TOLD && (c[2] - t[2]).abs() <= NEAR_TOLD)
            })
        };
        claims.level == level_of(&g.dimension)
            && claims
                .refused
                .is_some_and(|s| (s.y - to[1]).abs() < 1.0e-3 && near(&s))
            && claims
                .repair
                .is_some_and(|r| self.ticks.saturating_sub(r) <= GHOST_GRACE)
    }

    /// Guest `i` claimed the ground at `to`, and `ground` refused it (`refused`), or it stood with
    /// nothing around the body: it is told the blocks under that spot and the layer below (which a
    /// fence or a wall reaches up out of), and, moving, those under its box a block and two ahead;
    /// only inside the world's height and in chunks it tracks that the server holds, each as its
    /// terrain view shows it. Cells all told in the last second not again, so a client hovering
    /// for good is not told them with every move. Its own timer:
    /// `force_send_player_support_blocks` keeps the game's.
    ///
    /// A refused claim's send whose cells are on or beside those of a block use in the last
    /// [`CAUSE`] ticks begins a repair's grace, once a use, and only [`REPAIR_GAP`] ticks after the
    /// last refused claim's send: a claim alone begins none, and neither does one with no cells to
    /// tell.
    pub(in crate::lan) fn send_blocks_under_claim(
        &mut self,
        i: usize,
        to: [f64; 3],
        refused: bool,
        ctx: &TickCtx,
    ) {
        let tick = self.ticks;
        let level = level_of(&self.guests[i].dimension);
        self.guests.update(i, |g| {
            g.claim_blocks.in_level(level);
        });
        let g = &self.guests[i];
        // One send a tick, but a refused claim still goes out after a floating one: in a lagged
        // burst it would get neither its cells nor its repair.
        let sent_now = |(t, was_refused): (u64, bool)| t == tick && (was_refused || !refused);
        if g.claim_blocks.last.is_some_and(sent_now) {
            return;
        }
        let mut top = self.support_cells(i, to);
        let (dx, dz) = (to[0] - g.position[0], to[2] - g.position[2]);
        let moved = dx.hypot(dz);
        if moved > 1.0e-3 {
            for k in AHEAD {
                let at = [to[0] + dx / moved * k, to[1], to[2] + dz / moved * k];
                for &cell in self.support_cells(i, at).as_slice() {
                    top.push(cell);
                }
            }
        }
        // A column the client wasn't sent would show it blocks outside its view; one it was sent
        // that the server doesn't hold (a saved far column) reads as air.
        let shape = &ctx.world.shape;
        let shown = |x: i32, y: i32, z: i32| {
            (shape.min_y..shape.min_y + shape.height).contains(&y)
                && g.tracks_chunk(&g.dimension, (x >> 4, z >> 4))
                && ctx.world.loaded(x, z)
        };
        let mut cells = Cells::default();
        for dy in [0, -1] {
            for &[x, y, z] in top.as_slice() {
                if shown(x, y + dy, z) {
                    cells.push([x, y + dy, z]);
                }
            }
        }
        let claims = g.claim_blocks;
        let before = if refused {
            claims.refused
        } else {
            claims.floating
        };
        let told = |s: Sent| {
            let all = cells
                .as_slice()
                .iter()
                .all(|c| s.cells.as_slice().contains(c));
            tick < s.tick + RESEND && all
        };
        if cells.len == 0 {
            return;
        }
        if before.is_some_and(told) {
            // Higher on cells it was told (a ghost slab or stair), the grace moves up with the
            // claim, in the same window; lower would be a fall it claims the ground through.
            if refused && before.is_some_and(|s| to[1] > s.y) {
                self.guests.update(i, |g| {
                    if let Some(s) = &mut g.claim_blocks.refused {
                        s.y = to[1];
                    }
                });
            }
            return;
        }
        let conn = g.conn;
        self.send_support_cells(conn, cells.as_slice(), ctx);
        let sent = Some(Sent {
            tick,
            cells,
            y: to[1],
        });
        self.guests.update(i, |g| {
            let claims = &mut g.claim_blocks;
            claims.last = Some((tick, refused));
            if !refused {
                claims.floating = sent;
                return;
            }
            let quiet = !claims.refused.is_some_and(|s| tick <= s.tick + REPAIR_GAP);
            let caused = claims.cause.is_some_and(|(t, used)| {
                tick <= t + CAUSE
                    && used.iter().any(|u| {
                        cells.as_slice().iter().any(|c| {
                            (c[0] - u[0]).abs() <= NEAR_TOLD
                                && (c[1] - u[1]).abs() <= 1
                                && (c[2] - u[2]).abs() <= NEAR_TOLD
                        })
                    })
            });
            if caused && quiet {
                claims.repair = Some(tick);
                claims.cause = None;
            }
            claims.refused = sent;
        });
    }

    /// The cells just under guest `i`'s box at `at`: at its four corners a hundred-thousandth
    /// below its floor, each once.
    pub(in crate::lan) fn support_cells(&self, i: usize, at: [f64; 3]) -> Cells {
        let half = f64::from(self.guests[i].dimensions().width) / 2.0;
        // `box.minY - 9.999999747378752E-6`, which is (double) 1.0E-5f.
        let y = (at[1] - f64::from(1.0E-5_f32)).floor() as i32;
        let mut cells = Cells::default();
        for (x, z) in [
            (at[0] - half, at[2] - half),
            (at[0] + half, at[2] - half),
            (at[0] - half, at[2] + half),
            (at[0] + half, at[2] + half),
        ] {
            cells.push([x.floor() as i32, y, z.floor() as i32]);
        }
        cells
    }

    /// Each of `cells` as guest `conn`'s terrain view shows it, and its block entity's update tag
    /// where it has one the view shows (`BlockEntity.getUpdatePacket`).
    pub(in crate::lan) fn send_support_cells(&self, conn: u32, cells: &[[i32; 3]], ctx: &TickCtx) {
        for &pos @ [x, y, z] in cells {
            self.send_block_correction(conn, ctx.world, pos);
            if !self.terrain_metadata_visible(conn, ctx.world, pos) {
                continue;
            }
            let state = ctx.world.block(x, y, z);
            let Some(entity) = ctx.world.block_entities.get(&(x, y, z)) else {
                continue;
            };
            let Some(tag) = self.encoder.update_tag((x, y, z), state.0, entity) else {
                continue;
            };
            let Some(kind) = self.encoder.entity_type(state.0) else {
                continue;
            };
            self.send_to(
                conn,
                &C::BlockEntityData(play::BlockEntityData { pos, kind, tag }),
            );
        }
    }
}
