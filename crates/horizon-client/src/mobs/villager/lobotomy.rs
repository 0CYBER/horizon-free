//! `server.toml` `[entities] villager_lobotomize` (docs/server.md): a villager that cannot move
//! skips its brain. Vanilla has no such rule (Purpur's `villager.lobotomize` is the model); off by
//! default, it changes nothing.
//!
//! A villager is *stuck* when it rides something, or when no horizontal neighbour is walkable (see
//! [`is_stuck`]). Only an employed, trade-locked (`xp > 0 || villager_level > 1`), job-site-holding,
//! non-breeding adult villager within workstation reach (`1.73` blocks) without a nearby bed,
//! hostile, or (for farmers) farmland is lobotomized; babies, unemployed or untraded (re-rollable)
//! villagers, villagers with a pending, missing, or out-of-reach job site, villagers near a bed or
//! hostile, farmers near farmland, and villagers that can breed or are actively breeding keep their
//! brain even when stuck. The movement check is rechecked every `check_interval` ticks using a
//! stored next-check timestamp staggered by the villager's id so a hall of villagers does not all
//! recheck on one tick and DAB throttling never phase-locks rechecks or restocks. A lobotomized
//! villager skips `Villager.customServerAiStep`'s brain (sensors, behaviours, activity changes,
//! gossip, sleep, farming, panic, POI searches), but keeps gravity, damage, despawn, trading and
//! its XP, and `Villager.restock` on `WorkAtPoi`'s schedule (see [`skips_brain`]).
use super::super::villager_brain;
use super::super::{Mob, MobEvent, MobWorld};
use horizon_core::geometry::Vec3;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);
static INTERVAL: AtomicU32 = AtomicU32::new(DEFAULT_INTERVAL);

/// `villager_lobotomize_check_interval`'s default, in ticks.
pub const DEFAULT_INTERVAL: u32 = 100;
/// `WorkAtPoi`: a villager that works tries at most every 300 ticks.
const RESTOCK_EVERY: i64 = 300;
/// `WorkAtPoi`: maximum distance from the job site center for restocking.
const RESTOCK_REACH: f64 = 1.73;

/// Cached runtime timers for `[entities] villager_lobotomize` (not saved).
#[derive(Clone, Copy, Debug)]
pub struct State {
    next_check: i64,
    next_restock: i64,
}

/// Sets the server's `[entities]` settings (the dedicated server reads them at start).
pub fn configure(enabled: bool, check_interval: u32) {
    ENABLED.store(enabled, Ordering::Relaxed);
    INTERVAL.store(check_interval.max(1), Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// The most cells a stuck villager can reach. A trading hall's cell often holds a bed or a
/// workstation's neighbour, so "no free neighbour" is too strict: a villager that can only shuffle
/// around a small pocket is as good as stuck.
pub const MAX_ROOM: usize = 6;

/// Whether the villager cannot go anywhere: it rides something (`isPassenger`), or the cells it can
/// walk to from where it stands (see [`room_exceeds`]) number at most [`MAX_ROOM`]. A sleeping
/// villager is never stuck: the brain has to wake it. A trapdoor or slab over its head does not
/// matter; only the room around it does.
pub fn is_stuck(m: &Mob, w: &MobWorld) -> bool {
    if m.extra.mount.is_some() {
        return true;
    }
    !super::sleeping(m) && !room_exceeds(m, w, MAX_ROOM)
}

/// Whether the villager can reach more than `cap` cells, or leave the pocket at all. A search from
/// its box over the four horizontal moves, as its navigation takes them: to a cell its box fits in,
/// then down while it falls (a drop of more than 3 blocks, or a way out through a door villagers
/// open (`mob_interactable_doors`), counts as leaving), or one block up when there is room above
/// both cells (a jump). Beds (0.56 high) and slabs are cells it can step onto; walls, fences and
/// closed trapdoors are not.
fn room_exceeds(m: &Mob, w: &MobWorld, cap: usize) -> bool {
    let own = m.bounds();
    let at =
        |c: (i32, i32, i32)| own.move_by(Vec3::new(f64::from(c.0), f64::from(c.1), f64::from(c.2)));
    let feet = [
        m.position.x.floor() as i32,
        m.position.y.floor() as i32,
        m.position.z.floor() as i32,
    ];
    let mut seen = vec![(0, 0, 0)];
    // Cells it stands on a half block (a bed, a slab) in: one block up from there is not a jump.
    let mut low = std::collections::HashSet::new();
    let mut next = 0;
    while next < seen.len() {
        let cell = seen[next];
        next += 1;
        let head_room = !low.contains(&cell) && w.no_collision(at((cell.0, cell.1 + 1, cell.2)));
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let side = (cell.0 + dx, cell.1, cell.2 + dz);
            let door = [0, 1].iter().any(|dy| {
                let name = w.block_name(feet[0] + side.0, feet[1] + side.1 + dy, feet[2] + side.2);
                name.ends_with("_door") && w.has_tag("minecraft:mob_interactable_doors", name)
            });
            if door {
                return true;
            }
            let mut to = if w.no_collision(at(side)) {
                Some(side)
            } else if head_room && w.no_collision(at((side.0, side.1 + 1, side.2))) {
                Some((side.0, side.1 + 1, side.2))
            } else {
                None
            };
            if let Some(c) = &mut to {
                // Falls to the floor: a drop of more than 3 blocks leaves the pocket.
                let mut drop = 0;
                while w.no_collision(at((c.0, c.1 - 1, c.2))) {
                    c.1 -= 1;
                    drop += 1;
                    if drop > 3 {
                        return true;
                    }
                }
                // Standing higher than where it started, on a surface at least a quarter block below the cell's
                // top: a bed or a slab, not a full step.
                let quarter = Vec3::new(0.0, -0.25, 0.0);
                if c.1 > 0 && w.no_collision(at(*c).move_by(quarter)) {
                    low.insert(*c);
                }
                if !seen.contains(c) {
                    seen.push(*c);
                    if seen.len() > cap {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// `Brain.tick` for a villager, unless it is stuck (see [`skips_brain`]).
pub fn brain_tick(
    m: &mut Mob,
    w: &MobWorld,
    lr: &mut crate::health::DamageLevel<'_>,
    events: &mut Vec<super::super::MobEvent>,
) {
    if !skips_brain(m, w, events) {
        super::tick_brain(m, w, lr, events);
    }
}

fn remembered_job_site(m: &Mob) -> Option<[i32; 3]> {
    match villager_brain::mem_ref(m) {
        Some(mem) => mem.job_site.value(),
        None => match super::ext(m).and_then(|e| e.saved_memories.as_deref()) {
            Some(saved) => saved.job_site.value(),
            None => m.extra.home,
        },
    }
}

fn employed_profession(m: &Mob, w: &MobWorld) -> Option<usize> {
    w.professions
        .state_index(&m.extra.profession)
        .filter(|&p| p != usize::from(super::NONE) && p != usize::from(super::NITWIT))
}

fn is_own_job_site_state(
    w: &MobWorld,
    profession: usize,
    state: horizon_world::registry::BlockStateId,
) -> bool {
    villager_brain::poi_of_state(w, state)
        .is_some_and(|poi| poi.is_job() && w.professions.accepts(profession, poi, true))
}

fn remembered_home(m: &Mob) -> Option<[i32; 3]> {
    match villager_brain::mem_ref(m) {
        Some(mem) => mem.home.value(),
        None => match super::ext(m).and_then(|e| e.saved_memories.as_deref()) {
            Some(saved) => saved.home.value(),
            None => m.extra.bed,
        },
    }
}

fn is_bed_state(w: &MobWorld, state: horizon_world::registry::BlockStateId) -> bool {
    state != w.facts.air && w.facts.get(state).name.ends_with("_bed")
}

fn is_farmland_state(w: &MobWorld, state: horizon_world::registry::BlockStateId) -> bool {
    if state == w.facts.air {
        return false;
    }
    let facts = w.facts.get(state);
    facts.name.as_ref() == "minecraft:farmland" || facts.has_class("FarmlandBlock")
}

/// Whether a hostile mob (or hurt state) is present within `VillagerHostilesSensor` range, so
/// trading-hall iron farms and panic responses keep working.
fn hostile_nearby(m: &Mob, w: &MobWorld) -> bool {
    if m.hurt_time > 0
        || villager_brain::mem_ref(m)
            .is_some_and(|mm| mm.hurt_by.present() || mm.nearest_hostile.present())
    {
        return true;
    }
    if let Some(player) = w.selected_player()
        && !player.spectator
        && w.mob_maps
            .villager_distance("minecraft:player")
            .is_some_and(|d| m.distance_sqr(player.position) <= f64::from(d * d))
    {
        return true;
    }
    let area = m.bounds().inflate(Vec3::new(16.0, 16.0, 16.0));
    w.others_near(area).any(|s| {
        s.alive
            && s.id != m.id
            && w.mob_maps
                .villager_distance(s.kind.id.as_str())
                .is_some_and(|d| m.distance_sqr(s.position) <= f64::from(d * d))
    })
}

/// Whether a bed is nearby (so sleeping and trading-hall iron farms keep working) or a farmer is
/// adjacent to farmland (so micro crop cells keep farming).
fn nearby_bed_or_farmland(m: &Mob, w: &MobWorld) -> bool {
    if let Some(home) = remembered_home(m)
        && villager_brain::closer_to_center(home, m.position, 6.0)
        && let Some(chunk) = w.world.chunks.get_chunk(home[0] >> 4, home[2] >> 4)
        && is_bed_state(w, chunk.block(home[0] & 15, home[1], home[2] & 15))
    {
        return true;
    }
    let farmer = super::is_farmer(m);
    let fx = m.position.x.floor() as i32;
    let fy = m.position.y.floor() as i32;
    let fz = m.position.z.floor() as i32;
    let x0 = fx - 2;
    let x1 = fx + 2;
    let z0 = fz - 2;
    let z1 = fz + 2;
    let y_lo = (fy - if farmer { 2 } else { 1 }).max(w.world.bottom_y());
    let y_hi = (fy + 1).min(w.world.top_y() - 1);
    let bed_y_lo = fy - 1;
    let air = w.facts.air;
    for cz in (z0 >> 4)..=(z1 >> 4) {
        let bz0 = z0.max(cz << 4);
        let bz1 = z1.min((cz << 4) + 15);
        for cx in (x0 >> 4)..=(x1 >> 4) {
            let Some(chunk) = w.world.chunks.get_chunk(cx, cz) else {
                continue;
            };
            let bx0 = x0.max(cx << 4);
            let bx1 = x1.min((cx << 4) + 15);
            for y in y_lo..=y_hi {
                let check_bed = y >= bed_y_lo;
                for z in bz0..=bz1 {
                    let lz = z & 15;
                    for x in bx0..=bx1 {
                        let state = chunk.block(x & 15, y, lz);
                        if state == air {
                            continue;
                        }
                        if (check_bed && is_bed_state(w, state))
                            || (farmer && is_farmland_state(w, state))
                        {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Whether this villager still needs its brain even when stuck in a small cell or vehicle.
/// Only an employed, trade-locked (`xp > 0 || level > 1`), job-site-holding, non-breeding adult
/// villager within workstation reach (`1.73` blocks) without a nearby bed, hostile, or (for
/// farmers) farmland stays lobotomized.
fn needs_brain(m: &Mob, w: &MobWorld) -> bool {
    if m.is_baby() {
        return true;
    }
    let Some(profession) = employed_profession(m, w) else {
        return true;
    };
    let trade_locked = super::xp(m) > 0 || m.extra.villager_level > 1;
    if !trade_locked {
        return true;
    }
    if villager_brain::has_potential_job_site(m) {
        return true;
    }
    let Some(site) = remembered_job_site(m) else {
        return true;
    };
    // Keep the brain active until the villager stands within `WorkAtPoi`'s 1.73-block reach so
    // villagers in 2x2..2x3 booths can walk to their workstation instead of deadlocking restock.
    if !villager_brain::closer_to_center(site, m.position, RESTOCK_REACH) {
        return true;
    }
    // If the remembered job site's chunk is loaded and the block is no longer a matching
    // workstation, wake the brain immediately so ValidateNearbyPoi can clear the stale memory and
    // let the villager claim a replacement workstation. Leave unloaded chunks alone so they do not
    // read as air and wake the villager unnecessarily.
    if let Some(chunk) = w.world.chunks.get_chunk(site[0] >> 4, site[2] >> 4)
        && !is_own_job_site_state(
            w,
            profession,
            chunk.block(site[0] & 15, site[1], site[2] & 15),
        )
    {
        return true;
    }
    super::can_breed_in(m, w)
        || villager_brain::has_breed_target(m)
        || villager_brain::is_making_love(m)
        || hostile_nearby(m, w)
        || nearby_bed_or_farmland(m, w)
}

/// `WorkAtPoi.start`'s restock for a villager whose brain is off: the job site it remembers (the
/// brain's memory, else what it was saved or loaded with), if it is still a workstation of its own
/// profession (`PoiFilter::Held`) and within `WorkAtPoi`'s 1.73 blocks of the villager.
fn restock_at_job_site(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if let (Some(profession), Some(site)) = (employed_profession(m, w), remembered_job_site(m))
        && villager_brain::closer_to_center(site, m.position, RESTOCK_REACH)
        && let Some(chunk) = w.world.chunks.get_chunk(site[0] >> 4, site[2] >> 4)
        && is_own_job_site_state(
            w,
            profession,
            chunk.block(site[0] & 15, site[1], site[2] & 15),
        )
    {
        villager_brain::restock_if_due(m, w, events);
    }
}

/// Next `game_time` strictly after `now` where `(t + id) % period == 0`.
fn next_staggered(now: i64, id: u32, period: i64) -> i64 {
    let phase = (now + i64::from(id)).rem_euclid(period);
    now + (period - phase)
}

/// Earliest `game_time >= now` where `(t + id) % period == 0`.
fn next_staggered_inclusive(now: i64, id: u32, period: i64) -> i64 {
    let phase = (now + i64::from(id)).rem_euclid(period);
    if phase == 0 {
        now
    } else {
        now + (period - phase)
    }
}

/// Whether this tick's brain is skipped. Rechecks the villager when its turn comes (its id staggers
/// the turns), and restocks a stuck villager that has a job site on `WorkAtPoi`'s schedule.
pub fn skips_brain(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) -> bool {
    if !enabled() {
        // Off, or turned off: forget the state, so a later start rechecks at once.
        if let Some(e) = m.extra.villager.as_deref_mut() {
            e.lobotomized = None;
            e.lobotomy = None;
        }
        return false;
    }
    step(m, w, i64::from(INTERVAL.load(Ordering::Relaxed)), events)
}

/// `skips_brain` with the setting on, rechecking every `interval` ticks.
fn step(m: &mut Mob, w: &MobWorld, interval: i64, events: &mut Vec<MobEvent>) -> bool {
    if needs_brain(m, w) {
        if let Some(e) = m.extra.villager.as_deref_mut() {
            e.lobotomized = None;
            e.lobotomy = None;
        }
        return false;
    }
    let now = w.game_time;
    let prev = super::ext(m).and_then(|e| e.lobotomized.zip(e.lobotomy));
    let (stuck, mut state) = match prev {
        Some((stuck, state)) if now < state.next_check => (stuck, state),
        existing => {
            let stuck = is_stuck(m, w);
            let next_restock = match existing {
                Some((true, prev_state)) => prev_state.next_restock,
                _ => next_staggered_inclusive(now, m.id, RESTOCK_EVERY),
            };
            (
                stuck,
                State {
                    next_check: next_staggered(now, m.id, interval),
                    next_restock,
                },
            )
        }
    };
    if stuck && now >= state.next_restock {
        state.next_restock = next_staggered(now, m.id, RESTOCK_EVERY);
        // The brain is off, so `WorkAtPoi` never runs: do its restock here, in the same window
        // (an adult's work hours) and with a job site that is still there, without the walk to it.
        let works = super::activity_at(m.is_baby(), w.day_time) == super::Activity::Work;
        if works {
            restock_at_job_site(m, w, events);
        }
    }
    let ext = super::ext_mut(m);
    ext.lobotomized = Some(stuck);
    ext.lobotomy = Some(state);
    stuck
}

#[cfg(test)]
#[path = "lobotomy_tests.rs"]
mod tests;
