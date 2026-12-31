//! Boats and the entities around them: what a boat runs into
//! (`AbstractBoat.canVehicleCollide`), the pushes between a boat and what
//! touches it (`AbstractBoat.push`, `LivingEntity.pushEntities`), the mobs
//! it picks up (the end of `AbstractBoat.tick`), where they sit
//! (`positionRider`, `clampRotation`) and how they get out.
//! Saving them under the boat's `Passengers` lives in `persist.rs`.
use super::{
    Game,
    boats::{self, Boat},
    lan_mobs::guest_bounds,
    minecarts::{self, Minecart},
};
use horizon_client::mobs::riders::RidingQuery;
use horizon_client::{
    camera::wrap_degrees,
    fast_hash::FxHashMap,
    join_seq::{JoinList, JoinSeq, Joined, ListStamp},
    mobs::{BoxReach, Mob, Species, Who, drops::is_animal, riders, seen_grid::SeenGrid},
    scoreboard::pushable_by,
};
use horizon_core::geometry::{Aabb, Vec3};
use std::cell::{Cell, RefCell};

/// What a boat's push pass meets, by id: a mob (touched by the boat's sweep, its own
/// `pushEntities` reaches the boat), another boat, or a minecart.
enum Met {
    Mob(u32, bool, bool),
    Boat(u32),
    Cart(u32),
}

/// `Entity.boardingCooldown` once a mob leaves its boat.
pub(super) const BOARDING_COOLDOWN: i32 = 60;
/// `Player.DEFAULT_VEHICLE_ATTACHMENT`: how far below the seat a player's
/// feet are.
const PLAYER_RIDING_OFFSET: f64 = 0.6;

/// How many box queries the walk over every mob answers, once a write to the mob list has
/// made the grid stale, before a new grid is built: about what building one costs (with
/// 25,000 mobs, six to eight walks). It doubles with each grid of a stretch, so vehicles
/// that each write a mob (a boat pushing the pig beside it) never pay more for grids than
/// for their walks.
const WALKS_BEFORE_GRID: u32 = 8;

/// A list of boats or minecarts this short is walked: asking its grid costs about as much.
const WALKED_VEHICLES: usize = 32;

/// The slots, ascending, of vehicles whose box may meet `area`. The list's grid tracks
/// writes even from mod callbacks. Only `entity_size` can extend a box beyond the vanilla
/// reach, and its answer can outlive the listener being switched off.
fn vehicle_slots<T: Joined>(
    list: &JoinList<T, false>,
    area: Aabb,
    [width, height]: [f64; 2],
) -> Vec<usize> {
    let (lo, hi) = (area.min_position(), area.max_position());
    // The room for rounding is what the queries for items and TNT leave.
    let reach = (width / 2.0).max(height) + 0.02;
    Some(list)
        .filter(|list| {
            list.len() > WALKED_VEHICLES
                && !mod_api::__private::listened(mod_api::HookId::EntitySize)
        })
        .and_then(|list| list.grid_indices([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z], reach))
        .unwrap_or_else(|| (0..list.len()).collect())
}

/// What a stretch of vehicle ticks knows about the mobs, so a boat or a minecart reads the
/// mobs near it and not every mob of the level ([`Game::mobs_meeting`]).
#[derive(Default)]
pub(in crate::game) struct VehicleMobs {
    /// A stretch of vehicle ticks runs ([`Game::vehicles_ticking`]).
    stretch: Cell<bool>,
    /// The mobs' [`BoxReach`] with the mob count it was worked out for; None outside a stretch.
    reach: Cell<Option<(usize, BoxReach)>>,
    grid: RefCell<MobGrid>,
    /// The last query's candidates, kept for their allocation.
    near: Cell<Vec<u32>>,
    /// Each ridden vehicle's mobs by slot, for the mob list as it stood ([`Game::vehicle_riders`]).
    riders: RefCell<Option<(ListStamp, FxHashMap<u32, Vec<usize>>)>>,
}
#[derive(Default)]
struct MobGrid {
    /// The mobs' boxes by column and the list they were read from: they hold until that
    /// list's next write ([`ListStamp`]), which every push, pick-up, death and join is.
    built: Option<(ListStamp, SeenGrid)>,
    /// The queries walked since the grid went stale, and how many are before the next grid.
    walked: u32,
    patience: u32,
}

/// `Entity.canRide` for a mob species: `Warden` and `WitherBoss` override it
/// to return false, so no vehicle ever takes them aboard.
pub(super) fn species_can_ride(species: Species) -> bool {
    !matches!(species, Species::Warden | Species::Wither)
}

/// `Entity.isVehicle`: a player or a mob rides it.
fn carries(m: &Mob) -> bool {
    m.rider.is_some() || m.extra.rider.is_some()
}
/// `isPushable`, as `pushableBy` and `canVehicleCollide` ask it:
/// `Mob::pushable` plus the shulkers it leaves out (they take no push, but
/// count).
fn pushable(m: &Mob) -> bool {
    !m.removed && (m.pushable() || m.species() == Species::Shulker && m.alive())
}
/// Whether `Entity.push` moves the mob: it is pushable and carries no one.
fn moved_by_push(m: &Mob) -> bool {
    !m.removed && m.pushable() && !carries(m)
}
/// `Entity.push(Entity)`: the push `other` gets from `this` (which takes the
/// opposite one), or None when they stand on nearly the same spot.
pub(super) fn push_impulse(this: Vec3, other: Vec3) -> Option<Vec3> {
    let (mut xa, mut za) = (other.x - this.x, other.z - this.z);
    let mut dd = xa.abs().max(za.abs());
    if dd < f64::from(0.01_f32) {
        return None;
    }
    dd = dd.sqrt();
    xa /= dd;
    za /= dd;
    let pow = (1.0 / dd).min(1.0);
    let k = f64::from(0.05_f32);
    Some(Vec3::new(xa * pow * k, 0.0, za * pow * k))
}
/// `AbstractBoat.push`: another boat is pushed while it is lower than this
/// boat's top, anything else while its feet are no higher than the boat's.
pub(super) fn boat_pushes(boat: Aabb, other: Aabb, other_is_boat: bool) -> bool {
    if other_is_boat {
        other.min_position().y < boat.max_position().y
    } else {
        other.min_position().y <= boat.min_position().y
    }
}

impl Game<'_> {
    /// Starts or ends a stretch of vehicle ticks (`tick_boats`, `tick_carts`): while one runs,
    /// a vehicle's box query ([`Self::mobs_meeting`]) reads the mobs near it from a grid of
    /// their boxes, or tests the mobs' positions against their [`BoxReach`] first. A mob
    /// joining or leaving works the reach out again, and so does [`Self::vehicle_picked_up`].
    /// The first query that needs one works it out (the reach's count is one no list has), so
    /// a level without boats or carts never walks its mobs for them.
    pub(super) fn vehicles_ticking(&self, on: bool) {
        self.vehicle_mobs.stretch.set(on);
        let reach = (on && mod_api::__private::mods().is_empty())
            .then(|| (usize::MAX, BoxReach::default()));
        self.vehicle_mobs.reach.set(reach);
        // The boats' grid serves the carts ticking right after them; an older one goes.
        let mut grid = self.vehicle_mobs.grid.borrow_mut();
        let stamp = self.mobs.stamp();
        let built = grid.built.take().filter(|(s, _)| *s == stamp);
        *grid = MobGrid {
            built,
            ..Default::default()
        };
    }
    /// A vehicle picked a mob up: a shulker turns its lid up (`Shulker.startRiding`), which
    /// changes its box, so the next query works the [`BoxReach`] out again.
    pub(super) fn vehicle_picked_up(&self) {
        if let Some((_, reach)) = self.vehicle_mobs.reach.get() {
            self.vehicle_mobs.reach.set(Some((usize::MAX, reach)));
        }
    }
    /// The mobs' [`BoxReach`] while vehicles tick, none otherwise.
    pub(super) fn vehicle_mob_reach(&self) -> Option<BoxReach> {
        let (count, reach) = self.vehicle_mobs.reach.get()?;
        if count == self.mobs.len() {
            return Some(reach);
        }
        let reach = BoxReach::of(&self.mobs);
        self.vehicle_mobs.reach.set(Some((self.mobs.len(), reach)));
        Some(reach)
    }
    /// The slots, ascending, of the mobs whose vehicle is `id`, whatever their state. While
    /// vehicles tick, one walk over the mobs answers for every vehicle until the mob list is
    /// next written: each boat asks for its passengers and each cart on rails whether it is
    /// ridden, and each one walked every mob of the level. Native mods keep the index: a mount
    /// is a field of a mob, and nothing sets one without writing the list.
    fn vehicle_riders(&self, id: u32, mut visit: impl FnMut(usize)) {
        if !self.vehicle_mobs.stretch.get() {
            for j in self.mobs.passenger_slots(id) {
                visit(j);
            }
            return;
        }
        let stamp = self.mobs.stamp();
        let mut riders = self.vehicle_mobs.riders.borrow_mut();
        if riders.as_ref().is_none_or(|(s, _)| *s != stamp) {
            let mut by_vehicle = FxHashMap::<u32, Vec<usize>>::default();
            for (j, m) in self.mobs.iter().enumerate() {
                if let Some(v) = m.extra.mount {
                    by_vehicle.entry(v).or_default().push(j);
                }
            }
            *riders = Some((stamp, by_vehicle));
        }
        if let Some(slots) = riders
            .as_ref()
            .and_then(|(_, by_vehicle)| by_vehicle.get(&id))
        {
            for &j in slots {
                visit(j);
            }
        }
    }

    /// The slots, ascending, of the resident mobs aboard vehicle `id` that are not removed.
    pub(super) fn resident_riders(&self, id: u32) -> Vec<usize> {
        let mut slots = Vec::new();
        self.vehicle_riders(id, |j| {
            if !self.mobs[j].removed {
                slots.push(j);
            }
        });
        slots
    }

    /// `Entity.isVehicle` for mob links, including retained objects. A
    /// dying passenger still owns its seat until it has been removed.
    pub(in crate::game) fn mob_rides(&self, id: u32) -> bool {
        let mut aboard = false;
        self.visit_vehicle_mobs(id, |mob| aboard |= !mob.removed);
        aboard
    }

    pub(in crate::game) fn visit_vehicle_mobs(&self, id: u32, mut visit: impl FnMut(&Mob)) {
        self.vehicle_riders(id, |j| visit(&self.mobs[j]));
        for object in self.persist.off_level.values() {
            if let super::persist::OffLevel::Mob(mob) = object
                && mob.extra.mount == Some(id)
            {
                visit(mob);
            }
        }
    }
    /// Whether what a stretch of vehicle ticks reads from the mob list may stand in for a walk
    /// over it: a stretch runs, and no native mod is loaded (a hook can move a mob unseen, as
    /// for the carts' `CartIndex`).
    fn vehicle_mobs_indexed(&self) -> bool {
        self.vehicle_mobs.reach.get().is_some() && mod_api::__private::mods().is_empty()
    }
    /// The slots, ascending, of the mobs whose box may meet `area` into `out` (a superset: the
    /// caller still tests each box), from a grid of the mobs' boxes that the first query of a
    /// stretch of vehicle ticks builds. False: walk them all. That is outside a stretch or with
    /// native mods loaded ([`Self::vehicle_mobs_indexed`]), when the grid cannot say, and for
    /// a while after a write to the mob list ([`MobGrid`]).
    fn vehicle_mobs_near(&self, area: Aabb, out: &mut Vec<u32>) -> bool {
        if !self.vehicle_mobs_indexed() {
            return false;
        }
        let stamp = self.mobs.stamp();
        let mut grid = self.vehicle_mobs.grid.borrow_mut();
        if grid.built.as_ref().is_none_or(|(s, _)| *s != stamp) {
            if grid.walked < grid.patience {
                grid.walked += 1;
                return false;
            }
            grid.built = Some((stamp, SeenGrid::new(self.mobs.iter().map(Mob::bounds))));
            grid.walked = 0;
            grid.patience = (grid.patience * 2).max(WALKS_BEFORE_GRID);
        }
        let built = grid.built.as_ref();
        built.is_some_and(|(_, cells)| cells.candidates(area, out))
    }
    /// A vehicle's box query: `each` gets every mob whose box meets `area`, in slot order,
    /// with its slot and its box. While vehicles tick it reads the mobs near the area
    /// ([`Self::vehicle_mobs_near`]) or, walking them all, tests each position against the
    /// [`BoxReach`] before working the box out. The mobs and their order are those of a walk
    /// that tests every box.
    pub(in crate::game) fn mobs_meeting(
        &self,
        area: Aabb,
        mut each: impl FnMut(usize, &Mob, Aabb),
    ) {
        let mut near = self.vehicle_mobs.near.take();
        if self.vehicle_mobs_near(area, &mut near) {
            for &j in &near {
                let m = &self.mobs[j as usize];
                let b = m.bounds();
                if b.intersects(area) {
                    each(j as usize, m, b);
                }
            }
        } else {
            let reach = self.vehicle_mob_reach();
            for (j, m) in self.mobs.iter().enumerate() {
                if reach.is_some_and(|r| !r.may_meet(m, area)) {
                    continue;
                }
                let b = m.bounds();
                if b.intersects(area) {
                    each(j, m, b);
                }
            }
        }
        self.vehicle_mobs.near.set(near);
    }
    /// Whether mob `m`, whose box `reach` bounds, may touch a cart: the carts' grid (`cells`)
    /// names the carts near it, or every cart when the grid cannot (a superset either way).
    pub(in crate::game) fn mob_may_meet_cart(
        &self,
        reach: BoxReach,
        m: &Mob,
        cells: &SeenGrid,
        near: &mut Vec<u32>,
    ) -> bool {
        if !cells.candidates(reach.around(m.position), near) {
            near.clear();
            near.extend(0..self.carts.len() as u32);
        }
        near.iter()
            .any(|&k| reach.may_meet(m, self.carts[k as usize].bounds()))
    }
    /// The players in boat `id`: the window's player (or the server player
    /// acting as it) and the server's other players.
    pub(super) fn boat_players(&self, id: u32) -> usize {
        let guests = self.lan.as_ref().map_or(0, |h| {
            h.hub
                .guests
                .iter()
                .filter(|g| Some(g.conn) != self.lan_acting && g.vehicle == Some(id))
                .count()
        });
        usize::from(self.riding == Some(id)) + guests
    }
    /// The live resident mobs in boat `id`, in slot order. Unlike seat
    /// capacity, picking needs only bodies that can stand in the ray.
    pub(super) fn boat_mobs(&self, id: u32, mut visit: impl FnMut(usize)) {
        self.vehicle_riders(id, |j| {
            if !self.mobs[j].removed && self.mobs[j].alive() {
                visit(j);
            }
        });
    }
    /// `getPassengers().size()` of boat `id`.
    pub(super) fn boat_passengers(&self, id: u32) -> usize {
        self.seat_counts(id).0
    }
    /// `AbstractBoat.canAddPassenger`: a seat is free and the boat is not
    /// under water.
    pub(super) fn boat_has_room(&self, i: usize) -> bool {
        let b = &self.boats[i];
        self.boat_passengers(b.id) < b.max_passengers() && !b.under_water()
    }
    /// `getPassengers()` of boat `i` on a server's client: what the server's
    /// last `SetPassengers` seated (the entities this client had then), less
    /// those that have since left the level or ride another vehicle. Empty
    /// where this game seats its riders itself.
    fn listed_boat_passengers(&self, i: usize) -> Vec<u32> {
        let b = &self.boats[i];
        let Some(remote) = self.remote.as_ref() else {
            return Vec::new();
        };
        let riding = |p: u32| {
            if p == remote.entity_id as u32 {
                self.riding == Some(b.id)
            } else if remote.general_entities.shown(p as i32).is_some()
                || self.general_row(p).is_some()
            {
                remote
                    .passenger_vehicles
                    .get(&p)
                    .is_some_and(|s| s.vehicle == b.id)
            } else {
                self.mobs
                    .iter()
                    .any(|m| m.id == p && !m.removed && m.extra.mount == Some(b.id))
            }
        };
        (b.listed_passengers.iter())
            .copied()
            .filter(|&p| riding(p))
            .collect()
    }
    /// Where the player in boat `i` sits: in the middle alone, in front of a
    /// mob.
    pub(super) fn player_boat_seat(&self, i: usize) -> Vec3 {
        let b = &self.boats[i];
        // A server's client sits where the server's passenger list puts it:
        // the second player sits behind the one steering.
        let listed = self.listed_boat_passengers(i);
        if let Some(index) = self
            .remote
            .as_ref()
            .and_then(|r| listed.iter().position(|&p| p == r.entity_id as u32))
        {
            return b.seat(index, listed.len(), false, PLAYER_RIDING_OFFSET, false);
        }
        self.boat_seat(i, 0)
    }
    /// `Entity.positionRider` for a player whose seat the server has assigned.
    pub(super) fn boat_seat(&self, i: usize, index: usize) -> Vec3 {
        let b = &self.boats[i];
        let (aboard, players) = self.seat_counts(b.id);
        let count = aboard + usize::from(players == 0);
        b.seat(index, count, false, PLAYER_RIDING_OFFSET, false)
    }
    /// `getRootVehicle` of mob `j`: the mob or boat at the bottom of what it
    /// rides, None when it rides nothing.
    pub(super) fn mob_root_vehicle(&self, mut j: usize) -> Option<u32> {
        let mut root = None;
        for _ in 0..8 {
            let Some(v) = self.mobs[j].extra.mount else {
                break;
            };
            root = Some(v);
            match self.mobs.iter().position(|m| m.id == v) {
                Some(k) => j = k,
                None => break,
            }
        }
        root
    }
    /// What vehicle `id` rides, nearest first, down to `getRootVehicle`: none of them may
    /// board it (`Entity.startRiding` refuses a ring), and it pushes none of them
    /// (`Entity.isPassengerOfSameVehicle`).
    pub(super) fn vehicle_carriers(&self, id: u32) -> Vec<u32> {
        let mut carriers = Vec::new();
        // Only a slot links a boat or a cart to what it rides.
        if self.persist.passenger_slots.is_empty() {
            return carriers;
        }
        let mut at = id;
        while let Some(vehicle) = self.passenger_object_vehicle(at)
            && vehicle != id
            && !carriers.contains(&vehicle)
        {
            carriers.push(vehicle);
            at = vehicle;
        }
        carriers
    }
    /// The players outside boat `id` that push and block it (living, not
    /// spectators), with the window player's team.
    fn players_outside(&self, id: u32) -> Vec<(Aabb, bool)> {
        let mut out = Vec::new();
        if let Some(p) = self.player.as_ref()
            && self.riding != Some(id)
            && !self.spectator()
            && !p.health.dead_or_dying()
        {
            out.push((p.bounds(), true));
        }
        if let Some(host) = self.lan.as_ref() {
            for g in host.hub.guests.iter().filter(|g| {
                Some(g.conn) != self.lan_acting
                    && host.hub.here(g)
                    && g.loaded
                    && !g.dead
                    && !g.spectator()
                    && g.vehicle != Some(id)
            }) {
                out.push((guest_bounds(g), false));
            }
        }
        out
    }
    /// The boats whose box meets `area`, with their slot and box, in list order.
    pub(in crate::game) fn boats_meeting(
        &self,
        area: Aabb,
    ) -> impl Iterator<Item = (usize, &Boat, Aabb)> {
        vehicle_slots(&self.boats, area, [boats::WIDTH, boats::HEIGHT])
            .into_iter()
            .map(|k| (k, &self.boats[k], self.boats[k].bounds()))
            .filter(move |(_, _, bb)| bb.intersects(area))
    }
    /// The minecarts whose box meets `area`, with their slot and box, in list order.
    pub(in crate::game) fn carts_meeting(
        &self,
        area: Aabb,
    ) -> impl Iterator<Item = (usize, &Minecart, Aabb)> {
        vehicle_slots(&self.carts, area, [minecarts::WIDTH, minecarts::HEIGHT])
            .into_iter()
            .map(|k| (k, &self.carts[k], self.carts[k].bounds()))
            .filter(move |(_, _, bb)| bb.intersects(area))
    }
    /// `getEntityCollisions` of boat or cart `id` within `area`, with
    /// `AbstractBoat.canVehicleCollide`: the other boats, minecarts,
    /// shulkers and pushable mobs and players, but not its own passengers.
    pub(super) fn boat_obstacles(&self, id: u32, area: Aabb) -> Vec<Aabb> {
        let mut out = Vec::new();
        self.mobs_meeting(area, |j, m, b| {
            if pushable(m) && (m.extra.mount.is_none() || self.mob_root_vehicle(j) != Some(id)) {
                out.push(b);
            }
        });
        out.extend(
            self.boats_meeting(area)
                .filter(|(_, b, _)| b.id != id)
                .map(|(_, _, bb)| bb),
        );
        out.extend(
            self.carts_meeting(area)
                .filter(|(_, c, _)| c.id != id)
                .map(|(_, _, bb)| bb),
        );
        out.extend(
            self.players_outside(id)
                .into_iter()
                .map(|(bb, _)| bb)
                .filter(|bb| bb.intersects(area)),
        );
        out
    }
    /// What boat `b` may run into this tick.
    pub(super) fn boat_move_obstacles(&self, b: &Boat) -> Vec<Aabb> {
        let reach = b.velocity.length() + 1.0;
        self.boat_obstacles(b.id, b.bounds().inflate(Vec3::new(reach, reach, reach)))
    }
    /// `noEntityCollision(boat, box)` for a new boat (`BoatItem.use`).
    pub(super) fn boat_entity_collision(&self, bb: Aabb) -> bool {
        // EntityGetter.getEntityCollisions: the box grown by 1e-7.
        let area = bb.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        !self.boat_obstacles(u32::MAX, area).is_empty()
    }

    /// The end of `AbstractBoat.tick` on the server for boat `i`: each
    /// entity it touches gets in (a mob, while no player steers) or is
    /// pushed apart from it, and `LivingEntity.pushEntities` of each mob and
    /// player touching it pushes the two apart once more. Only the window's
    /// own player is moved here: a server's players are pushed by their
    /// clients, which tick the boats near them (`remote_pushes`).
    pub(super) fn boat_contacts(&mut self, mut i: usize) {
        let (id, bb, max) = {
            let b = &self.boats[i];
            (b.id, b.bounds(), b.max_passengers())
        };
        let area = bb.inflate(Vec3::new(
            f64::from(0.2_f32),
            f64::from(-0.01_f32),
            f64::from(0.2_f32),
        ));
        let (mut count, players) = self.seat_counts(id);
        // getControllingPassenger is a player: one rides it (players sit first).
        let pick_up = players == 0;
        // canAddPassenger, which startRiding asks after the checks below.
        let room = !self.boats[i].under_water();
        // The mobs near the two boxes: the teams are only worked out when something
        // touches the boat.
        let mut near = Vec::new();
        self.mobs_meeting(area.union_bounds(bb), |j, _, mb| {
            if mb.intersects(area) || mb.intersects(bb) {
                near.push(j);
            }
        });
        let outside = self.players_outside(id);
        // AbstractBoat.tick leaves out what carries it (`entity.hasPassenger(this)`).
        // Looked up once, and only when something is near enough to need it.
        let carriers = std::cell::OnceCell::new();
        let carried_by = |other: u32| {
            carriers
                .get_or_init(|| self.vehicle_carriers(id))
                .contains(&other)
        };
        let touching = !near.is_empty()
            || outside
                .iter()
                .any(|(pb, _)| pb.intersects(area) || pb.intersects(bb));
        let teams = if touching {
            self.mob_teams()
        } else {
            Default::default()
        };
        // The mobs, other boats and minecarts it touches, met in the order they joined the
        // level (`getEntities`): a mob it picks up counts as a passenger only for what
        // joined after it, so a cart that joined first still pushes the empty boat back.
        let mut met: Vec<(JoinSeq, Met)> = near
            .into_iter()
            .filter_map(|j| {
                let m = &self.mobs[j];
                // A type refusing pushes can still push the boat on its own turn.
                // The boat cannot pick it up, even if its template is a shulker.
                let refuses = m.kind.flags.is_pushable == Some(false);
                if !(pushable(m) || refuses && !m.removed && m.alive())
                    || m.extra.mount.is_some() && self.mob_root_vehicle(j) == Some(id)
                    || carried_by(m.id)
                {
                    return None;
                }
                let mb = m.bounds();
                let team = teams.of(Who::Mob(m.id));
                let touched = !refuses && mb.intersects(area) && pushable_by(None, team, true);
                // Bats push nothing (Bat.pushEntities).
                let pushes = m.species() != Species::Bat
                    && mb.intersects(bb)
                    && !m.kind.flags.skip_do_push
                    && pushable_by(team, None, true);
                (touched || pushes).then_some((m.join, Met::Mob(m.id, touched, pushes)))
            })
            .collect();
        met.extend(self.boats_meeting(area).filter_map(|(k, ob, obb)| {
            (k != i && boat_pushes(bb, obb, true) && !carried_by(ob.id))
                .then_some((ob.join, Met::Boat(ob.id)))
        }));
        met.extend(self.carts_meeting(area).filter_map(|(_, c, cb)| {
            (boat_pushes(bb, cb, false) && !carried_by(c.id)).then_some((c.join, Met::Cart(c.id)))
        }));
        met.sort_by_key(|&(join, _)| join);
        let player_team = teams.of(Who::Player);
        let players: Vec<(Aabb, bool, bool, bool)> = outside
            .into_iter()
            .map(|(pb, own)| {
                let team = if own { player_team } else { None };
                (
                    pb,
                    own,
                    pb.intersects(area) && pushable_by(None, team, true),
                    pb.intersects(bb) && pushable_by(team, None, true),
                )
            })
            .collect();
        drop(teams);
        for (_, met) in met {
            // A mod's hooks (mount, unleash) have `&mut self` and may have moved the boat
            // in its list: find it again before each contact.
            let Some(bi) = self.boats.iter().position(|b| b.id == id) else {
                return;
            };
            i = bi;
            let (mob, touched, pushes) = match met {
                Met::Mob(mob, touched, pushes) => (mob, touched, pushes),
                Met::Boat(other) => {
                    self.boat_push_boat(i, other, count, area, bb);
                    continue;
                }
                Met::Cart(cart) => {
                    self.boat_push_cart(i, cart, count, area, bb);
                    continue;
                }
            };
            // By id: a mod's mount hook may have removed mobs since the list
            // was made, which moves the others' indices.
            let Some(j) = self.mobs.iter().position(|m| m.id == mob) else {
                continue;
            };
            if touched {
                let m = &self.mobs[j];
                let boards = pick_up
                    && count < max
                    && m.extra.mount.is_none()
                    && m.width() < self.boats[i].width()
                    && !self.entity_type_is("minecraft:cannot_be_pushed_onto_boats", &m.kind.id);
                if boards {
                    // startRiding fails quietly (no push) while the mob's
                    // boarding cooldown runs (Entity.canRide) or the boat
                    // is under water, or when a mod cancels it
                    // (EntityMountEvent).
                    let ready = m.extra.boarding_cooldown <= 0 && species_can_ride(m.species());
                    if room && ready {
                        let allowed = self.native_mob_may_ride(mob, id, true);
                        // The hook had `&mut self`, allowed or not: check the boat is
                        // still there, count its passengers again, and check the boarding
                        // still holds.
                        if !self.boats.iter().any(|b| b.id == id) {
                            return;
                        }
                        count = self.boat_passengers(id);
                        if !allowed || count >= max {
                            continue;
                        }
                        let Some(j) = self
                            .mobs
                            .iter()
                            .position(|m| m.id == mob && !m.removed && m.extra.mount.is_none())
                        else {
                            continue;
                        };
                        let m = &mut self.mobs[j];
                        horizon_client::mobs::shulker::on_start_riding(m);
                        m.extra.mount = Some(id);
                        m.extra.passenger = true;
                        m.ai.nav.stop();
                        self.seat_mob(mob);
                        // Mob.startRiding drops its lead.
                        self.break_leash(mob, true, false);
                        self.note_started_riding(id);
                        self.vehicle_picked_up();
                        self.note_vehicle_picked_up_mob(mob, id);
                        // The unleash and advancement hooks have `&mut self` too.
                        count = self.boat_passengers(id);
                    }
                    continue;
                }
                self.boat_push_mob(i, j, count);
            }
            if pushes {
                self.boat_push_mob(i, j, count);
            }
        }
        let Some(bi) = self.boats.iter().position(|b| b.id == id) else {
            return;
        };
        i = bi;
        for (pb, own, touched, pushes) in players {
            let Some(v) = push_impulse(self.boats[i].position, pb.center())
                .filter(|_| boat_pushes(bb, pb, false))
            else {
                continue;
            };
            for _ in 0..usize::from(touched) + usize::from(pushes) {
                if count == 0 {
                    self.boats
                        .update(i, |b| b.velocity = b.velocity.subtract(v));
                }
                if own && let Some(p) = self.player.as_mut() {
                    p.velocity = p.velocity.add_vector(v);
                }
            }
        }
    }
    /// `AbstractBoat.push(boat)` from boat `i`, which has `count` passengers, against the
    /// boat with id `other`, if it is still there and still touches `area` (a mod's hook
    /// may have removed or moved it since the pass began).
    fn boat_push_boat(&mut self, i: usize, other: u32, count: usize, area: Aabb, bb: Aabb) {
        let Some(k) = self.boats.iter().position(|b| b.id == other) else {
            return;
        };
        let ob = self.boats[k].bounds();
        if !ob.intersects(area) || !boat_pushes(bb, ob, true) {
            return;
        }
        let Some(v) = push_impulse(self.boats[i].position, self.boats[k].position) else {
            return;
        };
        if count == 0 {
            self.boats
                .update(i, |b| b.velocity = b.velocity.subtract(v));
        }
        if self.boat_passengers(other) == 0 {
            self.boats
                .update(k, |b| b.velocity = b.velocity.add_vector(v));
        }
    }
    /// `Entity.push` from boat `i`, which has `count` passengers, against the minecart
    /// with id `cart`, if it is still there and still touches `area`; a ridden cart is not
    /// moved.
    fn boat_push_cart(&mut self, i: usize, cart: u32, count: usize, area: Aabb, bb: Aabb) {
        let Some(c) = self.carts.iter().position(|c| c.id == cart) else {
            return;
        };
        let cb = self.carts[c].bounds();
        if !cb.intersects(area) || !boat_pushes(bb, cb, false) {
            return;
        }
        let Some(v) = push_impulse(self.boats[i].position, self.carts[c].position) else {
            return;
        };
        if count == 0 {
            self.boats
                .update(i, |b| b.velocity = b.velocity.subtract(v));
        }
        let ridden = self.seat_counts(cart).0 != 0;
        if !ridden {
            self.carts
                .update(c, |c| c.velocity = c.velocity.add_vector(v));
        }
    }
    /// `AbstractBoat.push(mob)` from boat `i`, which has `count` passengers.
    fn boat_push_mob(&mut self, i: usize, j: usize, count: usize) {
        let (b, m) = (&self.boats[i], &self.mobs[j]);
        if !boat_pushes(b.bounds(), m.bounds(), false) {
            return;
        }
        let Some(v) = push_impulse(b.position, m.position) else {
            return;
        };
        if count == 0 {
            self.boats
                .update(i, |b| b.velocity = b.velocity.subtract(v));
        }
        let m = &mut self.mobs[j];
        if moved_by_push(m) {
            m.velocity = m.velocity.add_vector(v);
            m.needs_sync = true;
        }
    }

    /// `positionRider` and `clampRotation` for the mobs in boats: each sits
    /// in its seat facing the way the boat does, an animal in a full boat
    /// sideways, its head kept within its reach of its body.
    pub(super) fn seat_boat_mobs(&mut self, riding: &super::passengers::Riders) {
        for i in 0..self.boats.len() {
            let id = self.boats[i].id;
            // `boat_mobs`, from the riders found in one pass.
            let mobs: Vec<usize> = riding
                .get(&id)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&j| !self.mobs[j].removed && self.mobs[j].alive())
                .collect();
            if mobs.is_empty() {
                continue;
            }
            let players = self.boat_players(id);
            // A server's client counts and seats the server's passenger list.
            let listed = self.listed_boat_passengers(i);
            let retained_seats = (!self.persist.off_level.is_empty()
                || self.general_riders(id).next().is_some())
            .then(|| self.seated_passengers(id));
            let count = match (listed.len(), retained_seats.as_ref()) {
                (0, Some(seats)) => seats.len(),
                (0, None) => players + mobs.len(),
                (n, _) => n,
            };
            let b = &self.boats[i];
            let full = count == b.max_passengers();
            let delta = b.delta_rotation;
            let boat_box = b.bounds();
            // The boat's getBbWidth; a client's copy keeps its answer apart from the boat.
            let width = self
                .client_copy_answer(id, b.vanilla_dims())
                .map_or(b.width(), |size| size[0]);
            let ridden = horizon_client::motion::RiddenBoat {
                under_water: b.under_water(),
                max_y: boat_box.max_position().y,
            };
            let seats: Vec<_> = mobs
                .iter()
                .enumerate()
                .map(|(n, &j)| {
                    let m = &self.mobs[j];
                    let animal = is_animal(m.species());
                    // Another player's too, on a server's client.
                    let offset = riders::vehicle_attachment(m, width);
                    let index = listed
                        .iter()
                        .position(|&p| p == m.id)
                        .or_else(|| {
                            retained_seats
                                .as_ref()
                                .and_then(|seats| seats.iter().position(|&(_, id, _)| id == m.id))
                        })
                        .unwrap_or(players + n);
                    // calculatePassengerBodyYRot.
                    let turn = match (animal && full, m.id.is_multiple_of(2)) {
                        (false, _) => 0.0,
                        (true, true) => 90.0,
                        (true, false) => 270.0,
                    };
                    let turns = !self.entity_type_is("minecraft:can_turn_in_boats", &m.kind.id);
                    (
                        j,
                        offset,
                        b.seat(index, count, animal, offset, false),
                        b.seat(index, count, animal, offset, true),
                        turns.then_some((b.yaw + turn, b.previous_yaw + turn)),
                    )
                })
                .collect();
            for (j, offset, at, previous, facing) in seats {
                let m = &mut self.mobs[j];
                m.seated(id, offset, boat_box);
                m.fluids.boat = Some((id, ridden));
                m.position = at;
                m.previous = previous;
                m.velocity = Vec3::ZERO;
                m.fall_distance = 0.0;
                m.on_ground = false;
                m.extra.passenger = true;
                m.ai.nav.stop();
                let Some((body, previous_body)) = facing else {
                    continue;
                };
                m.head_yaw += delta;
                m.body_yaw = body;
                m.previous_body_yaw = previous_body;
                m.yaw = body;
                m.previous_yaw = previous_body;
                // Mob.clampHeadRotationToBody.
                let limit = m.kind.max_head_y_rot;
                let d = wrap_degrees(body - m.head_yaw);
                m.head_yaw += d - d.clamp(-limit, limit);
            }
        }
    }
    /// `Entity.setRemoved` for a killed boat or cart; false on a reentrant
    /// removal of the same object while its dismount callbacks are running.
    pub(super) fn kill_vehicle_object(&mut self, target: super::commands::Target) -> bool {
        use super::{commands::Target, persist::RemovedVehicle};
        let id = match target {
            Target::Boat(id) | Target::Cart(id) => id,
            _ => unreachable!("only boat and cart removals use this helper"),
        };
        if !self.persist.notified_vehicle_removals.remove(&id)
            && self
                .with_destroying_vehicle(target, |game| match target {
                    Target::Boat(_) => game.dismount_killed_boat(id),
                    Target::Cart(_) => game.dismount_killed_cart(id),
                    _ => unreachable!(),
                })
                .is_none()
        {
            return false;
        }
        match target {
            Target::Boat(_) => {
                if let Some(i) = self.boats.iter().position(|b| b.id == id) {
                    self.release_vehicle_container(id);
                    self.unpack_boat_loot(i, false);
                    let boat = self.boats.remove(i);
                    self.drop_vehicle_contents(boat.position.components(), &boat.items);
                    self.boat_removed(&boat);
                    self.retain_removed_vehicle(id, RemovedVehicle::Boat(boat));
                }
            }
            Target::Cart(_) => {
                self.release_vehicle_container(id);
                if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                    self.unpack_loot(
                        super::container_loot::LootTarget::Cart(self.carts[i].id),
                        None,
                    );
                    let cart = self.carts.remove(i);
                    self.drop_vehicle_contents(cart.position.components(), &cart.items);
                    self.retain_removed_vehicle(id, RemovedVehicle::Cart(cart));
                }
            }
            _ => unreachable!(),
        }
        true
    }

    /// `Entity.setRemoved`: process the player at this place in the
    /// snapshot, in their own context, if still aboard.
    pub(super) fn dismount_destroyed_vehicle_players(&mut self, vehicle: u32, rider: u32) {
        if self.riding == Some(vehicle) && self.lan_acting_entity.unwrap_or(0) == rider {
            self.stop_riding();
        } else if let Some(entity) = self.entity(rider)
            && let Some(target) = self.native_entity_target(entity)
            && self.native_vehicle_id(target) == Some(vehicle)
        {
            self.entity_stop_riding(entity);
        }
    }

    /// `Entity.setRemoved`: recheck the mob edge even for an object
    /// refused level residency. Boats and carts use the removed height.
    pub(super) fn dismount_destroyed_vehicle_mobs(
        &mut self,
        vehicle: u32,
        rider: u32,
        y: Option<f64>,
    ) {
        if self.native_vehicle_id(super::commands::Target::Mob(rider)) != Some(vehicle) {
            return;
        }
        if let Some(y) = y {
            self.dismount_mob_from_removed_vehicle(rider, y);
        } else {
            self.dismount_mob(rider);
        }
    }

    /// `ejectPassengers` for boat `i`. A destroyed boat uses `setRemoved`
    /// instead, including its players and retained objects in passenger order.
    pub(super) fn eject_boat_mobs(&mut self, i: usize, broken: bool) {
        let b = &self.boats[i];
        let (id, y) = (b.id, b.position.y);
        if broken {
            self.dismount_removed_passengers(id, Some(y));
            return;
        }
        for stand in self.stands_riding(id).into_iter().rev() {
            self.dismount_stand(stand, None, None);
        }
        for (_, rider, player) in self.seated_passengers(id).into_iter().rev() {
            if player {
                continue;
            }
            if self.mob_object(rider).is_none() {
                self.stop_general_riding(rider, id);
                continue;
            }
            if self
                .mob_object(rider)
                .is_none_or(|m| m.removed || m.extra.mount != Some(id))
            {
                continue;
            }
            if !self.native_mob_may_ride(rider, id, false) {
                continue;
            }
            let Some(m) = self
                .mob_object(rider)
                .filter(|m| !m.removed && m.extra.mount == Some(id))
            else {
                continue;
            };
            let removed = || {
                (
                    self.removed_vehicle_dismount_point(
                        m.position,
                        f64::from(m.width()),
                        f64::from(m.height()),
                        y,
                    ),
                    None,
                )
            };
            let (at, pose) = if let Some(boat) = self.boats.iter().find(|b| b.id == id) {
                self.boat_mob_dismount_full(boat, m)
            } else {
                removed()
            };
            let m = self.mob_object_mut(rider).unwrap();
            m.extra.mount = None;
            m.extra.passenger = false;
            m.extra.boarding_cooldown = BOARDING_COOLDOWN;
            // `setPos` after `removePassenger`: a shulker lands centred on its block.
            let at = horizon_client::mobs::shulker::server_dismount_pos(m, at);
            m.position = at;
            m.previous = at;
            // `setPose`: the dismount pose the boat's search fit.
            if let Some(pose) = pose {
                horizon_client::mobs::riders::apply_dismount_pose(m, pose.into());
            }
            self.snap_mob_passengers(rider);
        }
    }
}

#[cfg(test)]
#[path = "boat_passengers/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "boat_passengers/off_level_tests.rs"]
mod off_level_tests;

#[cfg(test)]
#[path = "boat_passengers/boat_callback_review_tests.rs"]
mod boat_callback_review_tests;

#[cfg(test)]
#[path = "boat_passengers/server_passenger_order_tests.rs"]
mod server_passenger_order_tests;
