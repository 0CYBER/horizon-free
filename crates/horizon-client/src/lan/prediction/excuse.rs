//! The game's excuse for a turn whose ticks landed off: what it reads around the player and the
//! rules it judges by. The live server (`Game::guest_replay`), the stream harness and the
//! flag-window runner ([`super::window::play`]) call this one copy; a window holds what the rules
//! read ([`Excuse`]), so a later build's rules run again on it.

use super::window::Excuse;
use super::{Over, Played, near, slack};
use crate::fast_hash::FxHashSet;
use crate::lan::entity::EntityState;
use crate::lan::guest::Guest;
use crate::world::World;

/// An entity as the rules see it.
pub struct Near<'a> {
    pub id: i32,
    pub kind: &'a str,
    pub at: [f64; 3],
}

/// The kind the rules see for an entity a mod has disguised, then or since: what a client has of
/// it isn't known here, so it can move a player, from as far off as any type.
const DISGUISED: &str = "horizon:disguised";

/// Another placed player in the player's level.
pub struct Other {
    pub at: [f64; 3],
    pub spectator: bool,
}

/// What the rules read around a player: the server's state as it is, or a window's copy of it.
pub trait Surroundings {
    /// Where the player is, where it was a tick before, and its own entity's id.
    fn at(&self) -> [f64; 3];
    fn previous(&self) -> [f64; 3];
    fn own(&self) -> i32;
    /// Its riptide spin's ticks; at least 1 while a launch its client told of may still spin.
    fn riptide(&self) -> i32;
    /// Whether its client has the chunk.
    fn has_chunk(&self, chunk: (i32, i32)) -> bool;
    /// Whether any block change not sent yet, moving piston, entity, or other player passes `f`.
    fn any_unsent(&self, f: impl FnMut([i32; 3]) -> bool) -> bool;
    fn any_piston(&self, f: impl FnMut([i32; 3]) -> bool) -> bool;
    fn any_entity(&self, f: impl FnMut(&Near) -> bool) -> bool;
    fn any_player(&self, f: impl FnMut(&Other) -> bool) -> bool;
}

/// Whether the player's last moves may be off for a reason the replay can't play yet: an entity
/// near it (a push, a boat or shulker to stand on, a firework it flies with); a block change near it
/// the server hasn't sent yet (one sent but unseen, or an entity gone that the client may still
/// have, the replay excuses itself); a moving piston; a chunk around it the client doesn't have; a
/// Riptide launch is not among them: the replay judges it tick by tick ([`super::launch`]), where
/// the spin of the server's copy excused whatever the client did while it lasted.
pub fn surroundings(s: &impl Surroundings) -> bool {
    let at = s.at();
    let previous = s.previous();
    let slack = slack(std::array::from_fn(|i| at[i] - previous[i]));
    // A client doesn't move in a chunk it doesn't have.
    let (cx, cz) = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
    let unloaded = (-1..=1).any(|dx| (-1..=1).any(|dz| !s.has_chunk((cx + dx, cz + dz))));
    let own = s.own();
    unloaded
        || s.any_unsent(|b| near(at, b, slack))
        || s.any_piston(|p| near(at, p, slack))
        || s.any_entity(|e| entity_moves(e, own, at, slack, s.riptide() > 0))
        || s.any_player(|o| player_moves(o, at, slack))
}

/// Whether the game excuses a turn that made `over`: the client on its loading screen (where it
/// doesn't move: the server stopped waiting for it after 60 ticks, and the replay falls or drifts
/// where it stands; its first move counts as any other), a firework attached to it, a riptide in a
/// glide (the replay doesn't play that launch), or its `surroundings`, asked only when the rest
/// don't. A glide alone excuses nothing here: it is [`Judged::Glide`].
pub fn excuses(
    over: &Over,
    loading: bool,
    firework: bool,
    riptide_glide: bool,
    surroundings: impl FnOnce() -> bool,
) -> bool {
    (loading && !over.moved) || firework || riptide_glide || surroundings()
}

/// Whether a turn that made `over` is a glide's: the server has the player gliding (`server`), or
/// the replay glided on the farthest of its ticks and none was gross.
pub fn glide(over: &Over, server: bool) -> bool {
    let glided = over.gross == 0
        && over
            .at_worst
            .is_some_and(|p| p.state & Played::GLIDING != 0);
    server || glided
}

/// Whether guest `g` glides as the excuse counts it: the server's flag, or the window after a
/// glide's landing the server saw (`glide_landing`), while a vanilla client glides on until the
/// server's flag reaches it.
fn gliding(g: &Guest) -> bool {
    g.fall_flying || g.glide_landing > 0
}

/// What the game does with a turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Judged {
    /// Counts nothing.
    Excused,
    /// A glide's and nothing more: excused as to the checks, and logged.
    Glide,
    #[default]
    Counted,
}

/// The fireworks a turn's excuse knows of.
#[derive(Clone, Copy, Debug, Default)]
pub struct Firework {
    /// One is attached to the player on the server.
    pub attached: bool,
    /// One was lately, and the client may not have heard it ended: it excuses a glide's turn.
    pub lately: bool,
}

/// The game's judgement of guest `g`'s turn (`over`: None when no tick landed off), with
/// `firework` as the game knows it, and, when `record`, what the rules read for the anticheat's
/// recorder.
pub fn judge<'a>(
    over: Option<&Over>,
    live: &Live<'a>,
    firework: Firework,
    record: bool,
) -> (Judged, Option<Excuse<&'a str>>) {
    let g = live.g;
    let glide = over.is_some_and(|o| glide(o, gliding(g)));
    let firework = firework.attached || firework.lately && glide;
    let riptide_glide = glide && live.riptide() > 0;
    let judged = |excused: bool| match (excused, glide) {
        (true, _) => Judged::Excused,
        (false, true) => Judged::Glide,
        (false, false) => Judged::Counted,
    };
    if !record {
        let excused = over
            .is_some_and(|o| excuses(o, g.loading, firework, riptide_glide, || surroundings(live)));
        return (judged(excused), None);
    }
    let mut seen = live.capture(firework);
    // What was captured holds everything the rules look at unless a list had to be cut: one scan
    // of the surroundings a turn instead of two.
    let around = if seen.cut {
        surroundings(live)
    } else {
        surroundings(&seen)
    };
    let excused = over.is_some_and(|o| excuses(o, g.loading, firework, riptide_glide, || around));
    (seen.surroundings, seen.excused) = (around, excused);
    (judged(excused), Some(seen))
}

/// Whether the box around `at` that a player's moves are excused for holds `p`.
pub fn close(at: [f64; 3], slack: f64, p: [f64; 3]) -> bool {
    let r = 3.0 + slack;
    (p[0] - at[0]).abs() <= r
        && (p[2] - at[2]).abs() <= r
        && (-3.0 - slack..=4.0 + slack).contains(&(p[1] - at[1]))
}

/// Whether a vanilla client's player can be moved by an entity of type `kind`: pushed (a living
/// entity's `pushEntities`, a boat's tick), held up (`canBeCollidedWith`: boats, shulkers, happy
/// ghasts), pulled (a fishing hook) or changed in motion by its own hit on it (minecarts, End
/// crystals, shulker bullets); a firework boosts the glider it is attached to. A type not listed
/// here (a mod's, or a new one) can.
///
/// The types listed can't, but for a riptide spin ([`bounces`]). They keep `Entity`'s
/// `isPushable` and `canBeCollidedWith` (both false) and no client code of theirs moves the
/// player: what a hit or a blast does to it, the server sends and the replay plays (velocity,
/// knockback, teleport, effects). Armor stands and bats override `doPush` to do nothing. Parrots
/// skip players in `doPush` too, but Horizon's client lets them push.
pub fn can_move(kind: &str) -> bool {
    let Some(name) = kind.strip_prefix("minecraft:") else {
        return true;
    };
    !matches!(
        name,
        "item"
            | "experience_orb"
            | "painting"
            | "item_frame"
            | "glow_item_frame"
            | "marker"
            | "block_display"
            | "item_display"
            | "text_display"
            | "interaction"
            | "leash_knot"
            | "cushion"
            | "armor_stand"
            | "bat"
            | "arrow"
            | "spectral_arrow"
            | "trident"
            | "snowball"
            | "egg"
            | "ice_ball"
            | "ender_pearl"
            | "eye_of_ender"
            | "experience_bottle"
            | "splash_potion"
            | "lingering_potion"
            | "fireball"
            | "small_fireball"
            | "dragon_fireball"
            | "wither_skull"
            | "wind_charge"
            | "breeze_wind_charge"
            | "llama_spit"
            | "area_effect_cloud"
            | "lightning_bolt"
            | "evoker_fangs"
            | "falling_block"
            | "tnt"
            | "ominous_item_spawner"
    )
}

/// Whether a riptide spin that touches `kind` bounces off it (`LivingEntity.checkAutoSpinAttack`:
/// any living entity, which the replay doesn't know of). Only the living ones [`can_move`] leaves
/// out: the rest of them excuse anyway.
fn bounces(kind: &str) -> bool {
    matches!(kind, "minecraft:armor_stand" | "minecraft:bat")
}

/// Whether entity `e`, other than the player's own (`own`), can move a player at `at`, `spinning`
/// in a riptide or not. The distance
/// test runs first: most entities are far, and the kind ([`can_move`]) is a string compare. A happy
/// ghast is stood on from higher up.
pub fn entity_moves(e: &Near, own: i32, at: [f64; 3], slack: f64, spinning: bool) -> bool {
    let near_box = if e.kind == "minecraft:happy_ghast" || e.kind == DISGUISED {
        let r = 3.0 + slack;
        (e.at[0] - at[0]).abs() <= r
            && (e.at[2] - at[2]).abs() <= r
            && (-4.5 - slack..=4.0 + slack).contains(&(e.at[1] - at[1]))
    } else {
        close(at, slack, e.at)
    };
    near_box && e.id != own && (can_move(e.kind) || spinning && bounces(e.kind))
}

/// Whether another player can move one at `at`. A spectator moves no one: it pushes no one
/// (Player.tick sets its noPhysics, and Entity.push stops at a pusher that has it), no one stands on
/// a player, and the server doesn't even show it to a client that isn't a spectator
/// (ServerPlayer.broadcastToPlayer). A client that still had the player when it turned spectator
/// lost an entity near it, which the replay excuses on its own (`Record::entity_gone`).
pub fn player_moves(o: &Other, at: [f64; 3], slack: f64) -> bool {
    !o.spectator && close(at, slack, o.at)
}

/// Whether an entity in `entities` other than `own` can move a player at `at`.
pub fn entity_near(entities: &[EntityState], own: i32, at: [f64; 3], slack: f64) -> bool {
    entities
        .iter()
        .any(|e| entity_moves(&Near::of(e), own, at, slack, false))
}

/// Whether another player in guest `g`'s level can move it at `at`.
pub fn player_near(g: &Guest, guests: &[Guest], at: [f64; 3], slack: f64) -> bool {
    others(g, guests).any(|o| player_moves(&o, at, slack))
}

impl<'a> Near<'a> {
    fn of(e: &'a EntityState) -> Self {
        Self {
            id: e.id,
            kind: &e.kind,
            at: e.position,
        }
    }
}

/// The other placed players in guest `g`'s level.
fn others<'a>(g: &'a Guest, guests: &'a [Guest]) -> impl Iterator<Item = Other> + 'a {
    guests
        .iter()
        .filter(|o| o.conn != g.conn && o.placed && o.dimension == g.dimension)
        .map(|o| Other {
            at: o.position,
            spectator: o.spectator(),
        })
}

/// The server's state around guest `g`: its level's blocks, the entities, the other players.
pub struct Live<'a> {
    pub g: &'a Guest,
    pub world: &'a World,
    pub entities: &'a [EntityState],
    pub guests: &'a [Guest],
    /// The entities a mod has ever disguised (`Hub::was_disguised`).
    pub disguised: &'a FxHashSet<u128>,
}

/// How many of each a window keeps, the nearest first.
const UNSENT_KEPT: usize = 256;
const KEPT: usize = 64;
/// How much farther than the rules look a window's lists reach, so rules that look a little
/// farther can run on them again.
const WIDER: f64 = 4.0;

impl<'a> Live<'a> {
    fn near(&self, e: &'a EntityState) -> Near<'a> {
        let mut near = Near::of(e);
        if self.disguised.contains(&e.uuid) {
            near.kind = DISGUISED;
        }
        near
    }

    /// What the rules read, for a window: lists [`WIDER`] than the rules look, the sent chunks
    /// two around, and what the game made of it (`around`, `excused`).
    fn capture(&self, firework: bool) -> Excuse<&'a str> {
        let g = self.g;
        let at = g.position;
        let wide = slack(std::array::from_fn(|i| at[i] - g.previous_position[i])) + WIDER;
        let mut cut = false;
        let center = |b: [i32; 3]| b.map(|v| f64::from(v) + 0.5);
        let mut unsent = Vec::new();
        self.any_unsent(|b| {
            if near(at, b, wide) {
                unsent.push(b);
            }
            false
        });
        let unsent = nearest(unsent, at, |&b| center(b), UNSENT_KEPT, &mut cut);
        let mut pistons = Vec::new();
        self.any_piston(|p| {
            if near(at, p, wide) {
                pistons.push(p);
            }
            false
        });
        let pistons = nearest(pistons, at, |&p| center(p), KEPT, &mut cut);
        let entities = self
            .entities
            .iter()
            .filter(|e| e.id != g.entity_id && close(at, wide, e.position))
            .map(|e| self.near(e))
            .map(|e| (e.id, e.kind, e.at))
            .collect();
        let entities = nearest(entities, at, |e| e.2, KEPT, &mut cut);
        let players = others(g, self.guests)
            .filter(|o| close(at, wide, o.at))
            .map(|o| (o.at, o.spectator))
            .collect();
        let players = nearest(players, at, |p| p.0, KEPT, &mut cut);
        let (cx, cz) = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
        let mut chunks = 0;
        for (i, (dx, dz)) in (-2..=2)
            .flat_map(|dx| (-2..=2).map(move |dz| (dx, dz)))
            .enumerate()
        {
            if g.sent_chunks.contains(&(cx + dx, cz + dz)) {
                chunks |= 1 << i;
            }
        }
        Excuse {
            at,
            previous: g.previous_position,
            own: g.entity_id,
            loading: g.loading,
            firework,
            fall_flying: gliding(g),
            riptide: self.riptide(),
            chunks,
            unsent,
            pistons,
            entities,
            players,
            cut,
            surroundings: false,
            excused: false,
        }
    }
}

/// The `most` of `items` nearest `at`, the nearest first; `cut` set when some had to go.
fn nearest<T>(
    mut items: Vec<T>,
    at: [f64; 3],
    position: impl Fn(&T) -> [f64; 3],
    most: usize,
    cut: &mut bool,
) -> Vec<T> {
    if items.len() > most {
        let d = |t: &T| {
            let p = position(t);
            (0..3).map(|i| (p[i] - at[i]).powi(2)).sum::<f64>()
        };
        let order = |a: &T, b: &T| d(a).total_cmp(&d(b));
        items.select_nth_unstable_by(most, order);
        items.truncate(most);
        items.sort_by(order);
        *cut = true;
    }
    items
}

impl Surroundings for Live<'_> {
    fn at(&self) -> [f64; 3] {
        self.g.position
    }
    fn previous(&self) -> [f64; 3] {
        self.g.previous_position
    }
    fn own(&self) -> i32 {
        self.g.entity_id
    }
    fn riptide(&self) -> i32 {
        let server = self
            .g
            .motion
            .as_deref()
            .map_or(0, |m| m.auto_spin_attack_ticks);
        server.max(i32::from(self.g.riptide_launch.is_some()))
    }
    fn has_chunk(&self, chunk: (i32, i32)) -> bool {
        self.g.sent_chunks.contains(&chunk)
    }
    fn any_unsent(&self, mut f: impl FnMut([i32; 3]) -> bool) -> bool {
        self.world
            .block_log
            .iter()
            .flatten()
            .chain(&self.world.block_log_held)
            .any(|&(x, y, z)| f([x, y, z]))
    }
    fn any_piston(&self, mut f: impl FnMut([i32; 3]) -> bool) -> bool {
        self.world.moving_pistons.iter().any(|&(p, _)| f(p))
    }
    fn any_entity(&self, mut f: impl FnMut(&Near) -> bool) -> bool {
        self.entities.iter().any(|e| f(&self.near(e)))
    }
    fn any_player(&self, mut f: impl FnMut(&Other) -> bool) -> bool {
        others(self.g, self.guests).any(|o| f(&o))
    }
}

/// A window's copy: what it holds is what was near; the sent chunks two around the player's.
impl<K: AsRef<str>> Surroundings for Excuse<K> {
    fn at(&self) -> [f64; 3] {
        self.at
    }
    fn previous(&self) -> [f64; 3] {
        self.previous
    }
    fn own(&self) -> i32 {
        self.own
    }
    fn riptide(&self) -> i32 {
        self.riptide
    }
    fn has_chunk(&self, (x, z): (i32, i32)) -> bool {
        let (cx, cz) = (
            (self.at[0].floor() as i32) >> 4,
            (self.at[2].floor() as i32) >> 4,
        );
        let (dx, dz) = (x - cx, z - cz);
        // Farther than the window kept: as if sent.
        if dx.abs() > 2 || dz.abs() > 2 {
            return true;
        }
        self.chunks & (1 << ((dx + 2) * 5 + dz + 2)) != 0
    }
    fn any_unsent(&self, mut f: impl FnMut([i32; 3]) -> bool) -> bool {
        self.unsent.iter().any(|&b| f(b))
    }
    fn any_piston(&self, mut f: impl FnMut([i32; 3]) -> bool) -> bool {
        self.pistons.iter().any(|&p| f(p))
    }
    fn any_entity(&self, mut f: impl FnMut(&Near) -> bool) -> bool {
        self.entities.iter().any(|(id, kind, at)| {
            f(&Near {
                id: *id,
                kind: kind.as_ref(),
                at: *at,
            })
        })
    }
    fn any_player(&self, mut f: impl FnMut(&Other) -> bool) -> bool {
        self.players
            .iter()
            .any(|&(at, spectator)| f(&Other { at, spectator }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::fuzz_rng::Rng;

    fn guest(conn: u32, position: [f64; 3]) -> Guest {
        use crate::lan::{Joined, PlayerSender};
        use std::sync::{Arc, atomic::AtomicI32, mpsc};
        let (tx, _rx) = mpsc::channel();
        let mut g = Guest::new(
            Joined {
                conn,
                uuid: u128::from(conn),
                name: format!("p{conn}"),
                properties: Vec::new(),
                info: horizon_protocol::packets::configuration::ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32,
            position,
            2,
        );
        g.placed = true;
        g
    }

    /// Around the player, mostly near the edges of what the rules look at.
    fn around(rng: &mut Rng, at: [f64; 3]) -> [f64; 3] {
        let mut d = || (rng.below(161) as f64 - 80.0) * 0.125;
        [at[0] + d(), at[1] + d(), at[2] + d()]
    }

    /// The rules give a window's copy of the surroundings the verdict they gave the server's state,
    /// whatever is around: blocks not sent, pistons, entities of every kind, players and
    /// spectators, chunks missing, a riptide, a fast player.
    #[test]
    fn a_window_judges_its_surroundings_as_the_server_did() {
        const KINDS: [&str; 5] = [
            "minecraft:zombie",
            "minecraft:item",
            "minecraft:happy_ghast",
            "minecraft:painting",
            "minecraft:oak_boat",
        ];
        let mut rng = Rng::new(7);
        let (mut yes, mut no) = (0, 0);
        for case in 0..3_000 {
            let at = [
                rng.below(64) as f64 - 32.0 + 0.3,
                64.0,
                rng.below(64) as f64 - 32.0 + 0.7,
            ];
            let mut g = guest(1, at);
            g.position = at;
            let step = rng.below(4) as f64 * 0.4;
            g.previous_position = [at[0] - step, at[1], at[2]];
            let (cx, cz) = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
            for dx in -2..=2 {
                for dz in -2..=2 {
                    if rng.below(40) != 0 {
                        g.sent_chunks.insert((cx + dx, cz + dz));
                    }
                }
            }
            if rng.below(20) == 0
                && let Some(m) = g.motion.as_deref_mut()
            {
                m.auto_spin_attack_ticks = 5;
            }
            let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
            let block = |rng: &mut Rng| around(rng, at).map(|v| v.floor() as i32);
            if rng.below(3) == 0 {
                world.block_log = Some(
                    (0..rng.below(3))
                        .map(|_| {
                            let b = block(&mut rng);
                            (b[0], b[1], b[2])
                        })
                        .collect(),
                );
            }
            for _ in 0..rng.below(2) {
                let b = block(&mut rng);
                world.block_log_held.push((b[0], b[1], b[2]));
            }
            for _ in 0..rng.below(2) {
                let state = horizon_world::piston_shape::MovingPistonState {
                    moved_state: horizon_world::registry::BlockStateId(1),
                    direction: horizon_core::geometry::Direction::Up,
                    extending: true,
                    source: false,
                    progress: 0.5,
                    previous_progress: 0.0,
                };
                world.moving_pistons.push((block(&mut rng), state));
            }
            let entities: Vec<EntityState> = (0..rng.below(4))
                .map(|k| EntityState {
                    id: if k == 0 { 1 } else { 10 + k as i32 },
                    kind: KINDS[rng.below(5) as usize].to_string(),
                    position: around(&mut rng, at),
                    ..Default::default()
                })
                .collect();
            let mut guests = vec![g];
            for conn in 2..2 + rng.below(3) as u32 {
                let mut o = guest(conn, around(&mut rng, at));
                if rng.below(3) == 0 {
                    o.change_game_mode(crate::lan::guest::SPECTATOR);
                }
                guests.push(o);
            }
            let live = Live {
                g: &guests[0],
                world: &world,
                entities: &entities,
                guests: &guests,
                disguised: &Default::default(),
            };
            let said = surroundings(&live);
            let (_, kept) = judge(None, &live, Default::default(), true);
            let kept = kept.unwrap();
            assert!(!kept.cut);
            assert_eq!(kept.surroundings, said, "case {case}");
            assert_eq!(surroundings(&kept), said, "case {case}: {kept:?}");
            if said {
                yes += 1;
            } else {
                no += 1;
            }
        }
        assert!(yes > 300 && no > 300, "{yes} excused, {no} not");
    }

    /// A disguised entity excuses whatever its own type, as far off as a happy ghast would.
    #[test]
    fn a_disguised_entity_still_excuses() {
        let at = [0.5, 68.4, 0.5];
        let mut g = guest(1, at);
        g.sent_chunks
            .extend((-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))));
        let world = World::new(horizon_world::registry::BlockStateId(0), 0);
        let entities = [EntityState {
            id: 9,
            uuid: 7,
            kind: "minecraft:armor_stand".into(),
            position: [0.5, 64.0, 0.5],
            ..Default::default()
        }];
        let around = |disguised: &FxHashSet<u128>| {
            let live = Live {
                g: &g,
                world: &world,
                entities: &entities,
                guests: &[],
                disguised,
            };
            let kept = judge(None, &live, Default::default(), true).1.unwrap();
            assert_eq!(surroundings(&kept), surroundings(&live), "a window agrees");
            surroundings(&live)
        };
        assert!(!around(&Default::default()));
        assert!(around(&[7].into_iter().collect()));
    }

    /// More near the player than a window keeps: the nearest stay, and the window says so.
    #[test]
    fn a_crowd_keeps_its_nearest() {
        let at = [0.5, 64.0, 0.5];
        let g = guest(1, at);
        let world = World::new(horizon_world::registry::BlockStateId(0), 0);
        let entities: Vec<EntityState> = (0..200)
            .map(|k| EntityState {
                id: 10 + k,
                kind: "minecraft:cow".into(),
                position: [at[0] + 6.0 - f64::from(k) * 0.03, at[1], at[2]],
                ..Default::default()
            })
            .collect();
        let guests = vec![g];
        let live = Live {
            g: &guests[0],
            world: &world,
            entities: &entities,
            guests: &guests,
            disguised: &Default::default(),
        };
        let kept = judge(None, &live, Default::default(), true).1.unwrap();
        assert!(kept.cut);
        assert_eq!(kept.entities.len(), KEPT);
        assert_eq!(kept.entities[0].0, 209, "the nearest first");
        assert_eq!(surroundings(&kept), surroundings(&live));
    }

    /// What excused a turn live just past what a window keeps: the rules run again on the window's
    /// lists can't see it, so a window played again takes the verdict given live.
    #[test]
    fn a_cut_crowd_keeps_the_verdict_given_live() {
        use crate::lan::prediction::window::Verdict;
        let at = [0.5, 64.0, 0.5];
        let mut g = guest(1, at);
        g.sent_chunks
            .extend((-2..=2).flat_map(|x| (-2..=2).map(move |z| (x, z))));
        let world = World::new(horizon_world::registry::BlockStateId(0), 0);
        // Items move no one; the boat, the 65th nearest, holds the player up.
        let mut entities: Vec<EntityState> = (0..KEPT as i32)
            .map(|k| EntityState {
                id: 10 + k,
                kind: "minecraft:item".into(),
                position: [at[0] + 1.0, at[1], at[2]],
                ..Default::default()
            })
            .collect();
        entities.push(EntityState {
            id: 5,
            kind: "minecraft:oak_boat".into(),
            position: [at[0] + 1.1, at[1], at[2]],
            ..Default::default()
        });
        let guests = vec![g];
        let live = Live {
            g: &guests[0],
            world: &world,
            entities: &entities,
            guests: &guests,
            disguised: &Default::default(),
        };
        let kept = judge(None, &live, Default::default(), true).1.unwrap();
        assert!(kept.cut && kept.surroundings);
        assert!(!kept.entities.iter().any(|e| e.0 == 5));
        assert!(!surroundings(&kept), "the rules can't see what decided");
        assert!(Verdict::Rerun.surroundings(&kept));
        assert!(Verdict::Recorded.surroundings(&kept));
    }
}
