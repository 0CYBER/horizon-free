//! A server's players between dimensions.
//!
//! A server holds a level per dimension (game/world/levels.rs). A player who steps
//! into a Nether or End portal moves to the destination's level, which opens
//! if nobody was there: the portal plans and arrival search pick the exit,
//! and the player hears it as `ServerPlayer.teleport` into
//! another level: a Respawn packet keeping all data, then a teleport to the
//! exit once the destination has loaded around them.

use super::end::{GatewayJob, end_arrival_transition};
use super::initial_spawn::{SpawnChunkFailed, SpawnWait};
use super::nether_portal::{Exit, ExitSearch, PLAYER_DELAY, Plan};
use super::persist::OffLevel;
use super::respawn_anchor::RespawnConfig;
use super::respawn_position::Respawn;
use super::{Dim, Game, Mob, boats, minecarts};
use horizon_client::{lan::hub::TickCtx, world_spawn::PlayerSpawnFinder};
use horizon_core::{geometry::Vec3, position::BlockPos};
use horizon_protocol::packets::play::{self, Clientbound as C};

#[cfg(test)]
thread_local! {
    /// The guests `tick_server_travel` of this thread passed by without a look (a level with no portal state).
    static TRAVEL_SKIPPED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Why an entity changes level (`entity_travel_to_dimension`'s `cause`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TravelCause {
    NetherPortal,
    EndPortal,
    EndGateway,
    /// A teleport into another level (`/tp`, a spectator's teleport).
    Teleport,
}

impl TravelCause {
    /// The name a mod is told.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::NetherPortal => "nether_portal",
            Self::EndPortal => "end_portal",
            Self::EndGateway => "end_gateway",
            Self::Teleport => "teleport",
        }
    }

    /// The portal a plan goes through.
    pub(super) fn of_plan(plan: &Plan) -> Self {
        if plan.end {
            Self::EndPortal
        } else {
            Self::NetherPortal
        }
    }
}

/// A trip under way: the player is in the destination's level, whose
/// chunks are loading around `target`.
pub(super) struct Trip {
    conn: u32,
    dim: Dim,
    /// The level the player came from: the vehicle it rides waits there
    /// until the exit is found.
    source: Dim,
    target: Vec3,
    /// Through an End portal.
    end: bool,
    /// The Nether portal plan, whose exit is found or built on arrival.
    plan: Option<Plan>,
    /// The vehicle the player rides, which travels with it
    /// (`Entity.teleportCrossDimension` carries the passengers).
    vehicle: Option<u32>,
    /// Through an End gateway, within the level: its exit, found or built
    /// on arrival.
    gateway: Option<GatewayJob>,
    /// A respawn at this point outside the Overworld, resolved through its
    /// block on arrival.
    respawn: Option<RespawnConfig>,
    /// Whether that point's block is used up (`findRespawnAndUseSpawnBlock`'s
    /// `consumeSpawnBlock`): a death does, the credits and an End portal
    /// leave it as it is.
    consume: bool,
    /// A respawn at the world spawn, moved onto a free column within the
    /// respawn radius once the chunks around it have loaded.
    world_spawn: bool,
    /// The respawn point whose bed or anchor was gone, for a world-spawn
    /// respawn that replaces it (`TeleportTransition.missingRespawnBlock`).
    missing: Option<RespawnConfig>,
    /// The search for that column while a candidate's chunk loads.
    finder: Option<PlayerSpawnFinder>,
    /// Sent by a command: the player is already where it goes.
    placed: bool,
    /// A command teleport to chunks not loaded yet: the client's moves are ignored until the
    /// destination is ready, whether placed by a level change or waiting for another position packet.
    hold: bool,
    /// The level the player left for another one: the mods are told they
    /// changed dimension when the trip ends (`tell_mods_changed_dimension`).
    pub(super) left: Option<Dim>,
    /// Where the player stood when the trip began: the teleport event's `from`, which the body's
    /// position at arrival no longer is.
    origin: [f64; 3],
    /// The teleport cause the producer names (`end_portal`, `nether_portal`, `end_gateway`), or
    /// none for a respawn, a command teleport and the credits, which are not these.
    cause: Option<&'static str>,
    /// A spectator taken along by the entity it watched (`Entity.teleportSpectators`):
    /// it lands where that traveller lands.
    with: Option<spectators::With>,
    /// A gateway trip's exit resolve failed once already: logged, so a trip
    /// waiting on a failing resolve does not warn every tick.
    gateway_warned: bool,
    /// It goes on past a chunk that failed to generate: to another exit or the world spawn.
    past_failure: bool,
}

/// A vehicle a player rides: an animal, a boat or a minecart. It travels
/// with the player through a portal (`Entity.teleportCrossDimension` carries
/// the passengers, and they ride the vehicle that is recreated in the other
/// dimension).
trait Rideable {
    fn id(&self) -> u32;
    /// The vehicle stands where its rider arrives, with the motion it crossed
    /// with (none for the kinds that keep none).
    fn arrive(&mut self, at: Vec3, yaw: f32, motion: Vec3);
}

impl Rideable for Mob {
    fn id(&self) -> u32 {
        self.id
    }
    fn arrive(&mut self, at: Vec3, yaw: f32, _motion: Vec3) {
        self.position = at;
        self.previous = at;
        self.velocity = Vec3::ZERO;
        self.yaw = yaw;
        self.previous_yaw = yaw;
        self.fall_distance = 0.0;
    }
}

impl Rideable for boats::Boat {
    fn id(&self) -> u32 {
        self.id
    }
    fn arrive(&mut self, at: Vec3, yaw: f32, _motion: Vec3) {
        self.position = at;
        self.previous = at;
        self.velocity = Vec3::ZERO;
        self.yaw = yaw;
        self.previous_yaw = yaw;
        self.delta_rotation = 0.0;
    }
}

impl Rideable for minecarts::Minecart {
    fn id(&self) -> u32 {
        self.id
    }
    fn arrive(&mut self, at: Vec3, yaw: f32, motion: Vec3) {
        self.position = at;
        self.previous = at;
        // `PositionMoveRotation.of(this)` takes the cart's `getKnownMovement`
        // (`OldMinecartBehavior` clamps it to 0.4 either way along x and z):
        // it rolls on at that speed instead of arriving at rest.
        self.velocity = Vec3::new(
            motion.x.clamp(-0.4, 0.4),
            motion.y,
            motion.z.clamp(-0.4, 0.4),
        );
        self.yaw = yaw;
        self.previous_yaw = yaw;
    }
}

/// The hub's view of the server for packets sent outside its own tick.
macro_rules! server_ctx {
    ($s:ident) => {{
        let spawn = $s.world_spawn_position();
        let clock_rate = $s.network_clock_rate();
        TickCtx {
            world: &mut $s.world,
            entities: &[],
            next_entity: &mut $s.next_entity,
            spawn,
            spawn_angle: $s.level.world_spawn_angle,
            spawn_dimension: $s.level.spawn_dimension(),
            sea_level: $s.end.locator().map_or(63, |terrain| terrain.sea_level()),
            difficulty: i32::from($s.ui.difficulty),
            difficulty_locked: $s.level.difficulty_locked,
            clock_rate,
            tick_rate: $s.clock.rate(),
            tick_frozen: $s.clock.frozen(),
            tick_steps: $s.clock.step_state(),
            collision: Some($s.collision),
            border: &$s.border,
            streaming: Some(&$s.streaming),
        }
    }};
}

/// The vehicle `id` leaves the level it is in, at the point its rider
/// arrives. It keeps its entity id, so the ride is never broken.
fn take_vehicle<
    T: Rideable
        + horizon_client::join_seq::Joined
        + horizon_mod_runtime::attachments::HasAttachmentLifetime,
    const DIRECT: bool,
>(
    list: &mut horizon_client::join_seq::JoinList<T, DIRECT>,
    id: u32,
    at: Vec3,
    yaw: f32,
    motion: Vec3,
) -> Option<T> {
    let i = list.iter().position(|v| v.id() == id)?;
    let mut v = list.remove_for_transfer(i);
    v.arrive(at, yaw, motion);
    v.set_join_seq(horizon_client::join_seq::JoinSeq::UNJOINED);
    Some(v)
}

/// `TeleportCommand` into another level for a server's player: where, and
/// the rotation it sets (none keeps the player's).
pub(super) struct LevelTeleport {
    pub conn: u32,
    pub dim: Dim,
    /// The level the player leaves, when it is not the one in place: a pearl's
    /// owner, whose pearl landed in another level (`ThrownEnderpearl.onHit`).
    pub from: Option<Dim>,
    pub at: [f64; 3],
    pub rotation: Option<[f32; 2]>,
    /// `TeleportTransition.asPassenger`: the vehicle already moved with its tree.
    pub vehicle: Option<u32>,
    /// `ThrownEnderpearl.onHit` hurts its owner once the teleport has moved
    /// them: the damage type and amount, applied in the level arrived in.
    pub hurt: Option<(&'static str, f32)>,
}

/// A teleport a command made inside a level: told to the mods once it has
/// reached the hub (`native_player_teleported`).
pub(super) struct TeleportNote {
    pub conn: u32,
    pub uuid: u128,
    pub name: String,
    pub from: [f64; 3],
    pub to: [f64; 3],
    pub dimension: String,
}

#[path = "server_travel/pearl_owner.rs"]
pub(super) mod pearl_owner;
#[path = "server_travel/spectators.rs"]
mod spectators;
pub(super) use spectators::{Along, CameraTravel};

impl Game<'_> {
    /// Where the guest `conn` stands now, else `fallback`.
    fn guest_position_or(&self, conn: u32, fallback: [f64; 3]) -> [f64; 3] {
        self.lan
            .as_ref()
            .and_then(|h| h.hub.guests.iter().find(|g| g.conn == conn))
            .map_or(fallback, |g| g.position)
    }
}

impl Trip {
    pub(super) fn is(&self, conn: u32) -> bool {
        self.conn == conn
    }

    /// Respawn searches, like command arrivals, must finish before the client can leave
    /// their loading area. `hold` alone names an already-placed body that must not move
    /// yet: a command arrival's, or a gateway jump waiting at its tentative destination
    /// for the exit to be found or built.
    fn holds_movement(&self) -> bool {
        self.hold || self.respawn.is_some() || self.world_spawn
    }

    /// A trip carrying a parked vehicle from another level needs the server thread's level table
    /// (`arrive_vehicle`) and stays on the server until it lands.
    fn needs_server(&self) -> bool {
        self.vehicle.is_some()
    }
}

impl Game<'_> {
    pub(super) fn gateway_source_chunks(&self) -> Vec<(i32, i32)> {
        self.server_trips
            .iter()
            .filter(|t| t.dim == self.dim)
            .filter_map(|t| t.gateway.and_then(GatewayJob::source_chunk))
            .collect()
    }

    /// The gateway jobs of the trips still waiting to arrive.
    pub(super) fn gateway_trip_jobs(&self) -> impl Iterator<Item = GatewayJob> + '_ {
        self.server_trips.iter().filter_map(|t| t.gateway)
    }

    /// A server player's `tp` inside their level, where the chunks round `target` have not loaded: vanilla loads
    /// them before the player arrives, so the player is held as a trip holds them (their body is left alone, their
    /// client's moves ignored) until the chunks are lit, then placed there again (#15727).
    pub(super) fn hold_for_chunks(&mut self, conn: u32, target: Vec3) {
        if self
            .lan
            .as_ref()
            .and_then(|h| h.hub.guest(conn))
            .is_some_and(|g| g.is_virtual_operator())
        {
            return;
        }
        // The arrival the player was waiting for elsewhere is abandoned.
        self.server_trips.retain(|t| !t.is(conn));
        let (cx, cz) = (
            (target.x.floor() as i32) >> 4,
            (target.z.floor() as i32) >> 4,
        );
        // A command can replace the landing point, but not the credits
        // Respawn owed to the client. Even a lit point needs that arrival.
        if (-2..=2).all(|dz| (-2..=2).all(|dx| self.streaming.is_lit(cx + dx, cz + dz)))
            && !self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .is_some_and(|g| g.credits_pending)
        {
            return;
        }
        self.server_trips.push(Trip {
            conn,
            dim: self.dim,
            source: self.dim,
            target,
            end: false,
            plan: None,
            vehicle: None,
            gateway: None,
            respawn: None,
            consume: false,
            world_spawn: false,
            finder: None,
            placed: false,
            hold: true,
            missing: None,
            left: None,
            origin: self.guest_position_or(conn, [target.x, target.y, target.z]),
            cause: None,
            with: None,
            gateway_warned: false,
            past_failure: false,
        });
    }
    /// A command hold follows the player where a mod sent them (`native_player_teleport` may
    /// cancel or redirect it). A respawn keeps its own destination and stand-up search.
    fn follow_command_arrivals(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let level = self.dim.id();
        let moved: Vec<(u32, Vec3)> = self
            .server_trips
            .iter()
            // A gateway jump keeps its own destination: following where the player
            // was put would turn it into a plain chunk hold and release them at
            // the tentative spot, which may be empty void.
            .filter(|t| t.hold && t.gateway.is_none() && t.dim == self.dim)
            .filter_map(|t| {
                let g = host.hub.guests.iter().find(|g| g.conn == t.conn)?;
                let at = Vec3::new(g.position[0], g.position[1], g.position[2]);
                (g.dimension == level && at != t.target).then_some((t.conn, at))
            })
            .collect();
        for (conn, at) in moved {
            self.hold_for_chunks(conn, at);
        }
    }

    /// Release movement after completed or replaced arrivals. A spawn search can requeue
    /// itself while a candidate chunk loads: that still owns the hold until it finishes.
    /// Any guest with `g.landing` set and no matching trip left in `server_trips` is also
    /// released so a dropped or transferred trip can never freeze movement permanently.
    fn release_held_arrivals(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        for i in 0..host.hub.guests.len() {
            let g = &host.hub.guests[i];
            if !g.tp_held && !g.landing {
                continue;
            }
            let conn = g.conn;
            if self
                .server_trips
                .iter()
                .any(|t| t.is(conn) && t.holds_movement())
            {
                continue;
            }
            // A handed-off gateway player carries the hold in their kit until the
            // game holding them adopts the jump's note as a trip (which then holds
            // them itself); an expired note releases them below.
            if self.regions.tasks.has_gateway(conn, self.dim) {
                continue;
            }
            let landing = self
                .server_trips
                .iter()
                .any(|t| t.is(conn) && (t.end || t.plan.is_some()));
            host.hub.guests.update(i, |g| {
                g.tp_held = false;
                if !landing {
                    g.landing = false;
                }
            });
        }
    }
    /// Whether `conn` is between two levels: the server leaves its body
    /// alone until it arrives.
    pub(super) fn on_server_trip(&self, conn: u32) -> bool {
        self.server_trips.iter().any(|t| t.conn == conn)
    }

    /// The root vehicles of the players still on a trip. Vanilla's teleports end at once, so its vehicles always
    /// take every passenger through a portal: here they wait for the trip to end.
    pub(super) fn vehicles_of_guests_on_trips(&self) -> Vec<u32> {
        if self.server_trips.is_empty() {
            return Vec::new();
        }
        let guests = self.lan.iter().flat_map(|host| host.hub.guests.iter());
        guests
            .filter(|g| self.on_server_trip(g.conn))
            .filter_map(|g| g.vehicle)
            .filter(|&mount| {
                self.mob_object(mount).is_some_and(|mob| !mob.removed)
                    || self.entity(mount).is_some()
            })
            .filter_map(|mount| {
                self.native_root_vehicle_id(mount, super::commands::Target::Mob(mount))
            })
            .collect()
    }

    /// Whether `conn` has an active trip that requires the server thread's level table.
    pub(super) fn server_trip_needs_server(&self, conn: u32) -> bool {
        self.server_trips
            .iter()
            .any(|t| t.is(conn) && t.needs_server())
    }

    /// Moves any in-flight `server_trips` belonging to `conns` from this game into `dest`:
    /// called when players move from the server thread into a region (`place_in_set`,
    /// `new_region_for`, initial region split) or between regions (`carve_into`), so a
    /// portal, respawn, gateway or command-hold trip finishes where the player now lives
    /// instead of being dropped by the sender's `arrive_server_trips`.
    pub(super) fn lend_server_trips(&mut self, dest: &mut Game<'_>, conns: &[u32]) {
        if self.server_trips.is_empty() || conns.is_empty() {
            return;
        }
        let mut kept = Vec::with_capacity(self.server_trips.len());
        for trip in self.server_trips.drain(..) {
            if conns.contains(&trip.conn) {
                dest.server_trips.push(trip);
            } else {
                kept.push(trip);
            }
        }
        self.server_trips = kept;
    }

    /// The 5x5 arrival areas of in-flight trips into the level in place, for region topology
    /// to keep claimed until those trips land.
    pub(super) fn server_trip_anchors(&self) -> Vec<((i32, i32), i32)> {
        self.server_trips
            .iter()
            .filter(|t| t.dim == self.dim)
            .map(|t| {
                (
                    (
                        (t.target.x.floor() as i32) >> 4,
                        (t.target.z.floor() as i32) >> 4,
                    ),
                    2,
                )
            })
            .collect()
    }

    /// Whether a trip into `dim` still expects a vehicle parked in its source level on the
    /// server thread (`arrive_vehicle`): an initial split waits for it to land first.
    pub(super) fn has_parked_vehicle_trip(&self, dim: Dim) -> bool {
        self.server_trips
            .iter()
            .any(|t| t.dim == dim && t.vehicle.is_some())
    }
    /// Whether a vehicle waits in `dim` for its rider to arrive elsewhere:
    /// that level stays open until it has moved.
    pub(super) fn vehicle_waits_in(&self, dim: Dim) -> bool {
        self.server_trips
            .iter()
            .any(|t| t.vehicle.is_some() && t.source == dim)
    }

    /// Per server tick in each level, after the guests' own: the arrivals of
    /// the trips into this level, then `Entity.handlePortal` for each player
    /// in it (Nether portals count up their transition time, End portals
    /// take them at once).
    pub(super) fn tick_server_travel(&mut self) {
        if self.lan.is_none() {
            return;
        }
        // Pending arrivals first (command, respawn and portal trips whose
        // destination has loaded), then portal progression: both are this
        // host's server pass, on the integrated server thread, a dedicated
        // server and a lan host alike. The host's presence above is already
        // the server check; dedicated launch arguments no longer gate it.
        self.arrive_server_trips();
        self.carry_riders_through_portals();
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && g.loaded && !g.dead && !g.spectator())
            .map(|g| g.conn)
            .collect();
        for conn in conns {
            if self.on_server_trip(conn) {
                continue;
            }
            // `Entity.portalProcess` and `portalCooldown` are the player's own.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            // A player standing where the last tick left it, in no portal process or cooldown and not on the
            // credits, with no portal or gateway block in its box, has nothing for `handle_server_portal`:
            // its block lookups find nothing, `PortalState::handle` of the idle state changes nothing, and the
            // sweep of a box that did not move is the box itself.
            let won_game = host.hub.guest(conn).is_some_and(|g| g.won_game);
            let play = host.play.entry(conn).or_default();
            let idle = play.portal.cooldown == 0 && play.portal.process.is_none() && !won_game;
            // A level with no portal, End portal or End gateway state in any palette has no block of them for any
            // guest to be in or to sweep: an idle guest has nothing to find in it. Asked again for each idle guest:
            // a write to the level in between (a mod's callback in an earlier guest's trip) moves the chunk map's
            // cursor, and the ask is that compare while nothing was written.
            if idle && !self.level_may_hold_travel_portal() {
                debug_assert!(
                    self.travel_skip_is_exact(conn),
                    "a portal block stands where a guest was passed by"
                );
                #[cfg(test)]
                TRAVEL_SKIPPED.set(TRAVEL_SKIPPED.get() + 1);
                continue;
            }
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let standing = idle
                .then(|| host.hub.guest(conn))
                .flatten()
                .filter(|g| g.previous_position == g.position)
                .map(|g| {
                    let dims = g.dimensions();
                    (
                        Vec3::new(g.position[0], g.position[1], g.position[2]),
                        f64::from(dims.width),
                        f64::from(dims.height),
                    )
                });
            if let Some((at, width, height)) = standing {
                // The box of a guest that stood here with no portal block in it has had no block written since:
                // the answer is the same, whatever the blocks are made of.
                let kept = self.portal_quiet_holds(conn, at, width, height);
                if kept || !self.portal_blocks_near(at, width, height) {
                    if !kept {
                        self.keep_portal_quiet(conn, at, width, height);
                    }
                    continue;
                }
            }
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let mut portal = host.play.entry(conn).or_default().portal;
            std::mem::swap(&mut self.portals.player, &mut portal);
            self.handle_server_portal(conn);
            std::mem::swap(&mut self.portals.player, &mut portal);
            if let Some(host) = self.lan.as_mut() {
                host.play.entry(conn).or_default().portal = portal;
            }
        }
    }

    /// The hub's view of the server for packets sent outside its own tick.
    #[cfg(test)]
    pub(super) fn server_ctx(&mut self) -> TickCtx<'_> {
        let spawn = self.world_spawn_position();
        let clock_rate = self.network_clock_rate();
        TickCtx {
            sea_level: self.end.locator().map_or(63, |terrain| terrain.sea_level()),
            world: &mut self.world,
            entities: &[],
            next_entity: &mut self.next_entity,
            spawn,
            spawn_angle: self.level.world_spawn_angle,
            spawn_dimension: self.level.spawn_dimension(),
            difficulty: i32::from(self.ui.difficulty),
            difficulty_locked: self.level.difficulty_locked,
            clock_rate,
            tick_rate: self.clock.rate(),
            tick_frozen: self.clock.frozen(),
            tick_steps: self.clock.step_state(),
            collision: Some(self.collision),
            border: &self.border,
            streaming: Some(&self.streaming),
        }
    }
}

include!("server_travel/portals.rs");
include!("server_travel/trips.rs");
include!("server_travel/arrival.rs");

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::ServerHost;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn guest_portal_entry_uses_body_sleep_and_vehicle() {
        super::super::native_guest_turn_tests::with_guests(|game| {
            let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
            chunk.lit = true;
            game.world.chunks.insert((0, 0), Arc::new(chunk));
            let portal = game
                .pack
                .assets
                .registry
                .default_state("minecraft:nether_portal")
                .unwrap();
            game.world.set(3, 64, 5, portal).unwrap();
            for (body, dead, sleeping, riding, expected) in [
                (true, false, false, false, 9),
                (true, false, true, false, 4),
                (true, false, false, true, 4),
                (true, true, false, false, 4),
                (false, false, false, false, 4),
            ] {
                game.lan.as_mut().unwrap().hub.update_guest(12, |g| {
                    g.position = [3.5, 64.0, 5.5];
                    g.sleeping = sleeping;
                    g.vehicle = riding.then_some(99);
                    g.motion = body.then(|| {
                        Box::new(
                            horizon_client::motion::PlayerMotion::new(
                                game.motion,
                                Vec3::new(3.5, 64.0, 5.5),
                            )
                            .unwrap(),
                        )
                    });
                    if dead {
                        g.motion.as_mut().unwrap().set_health(0.0, false).unwrap();
                    }
                });
                game.portals.player.process = Some(horizon_client::nether_portal::Process {
                    entry: BlockPos::new(3, 64, 5),
                    time: 8,
                    inside: false,
                });
                game.handle_server_portal(12);
                assert_eq!(
                    game.portals.player.process.unwrap().time,
                    expected,
                    "body={body} dead={dead} sleeping={sleeping} riding={riding}"
                );
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn arriving_vehicle_is_announced_once_after_destination_entities() {
        use mod_api::{self, EntityJoinLevelEvent, Flow, Hooks};
        use std::sync::Mutex;
        struct Observer(Arc<Mutex<Vec<u32>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn entity_join_level(
                &self,
                _: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                self.0.lock().unwrap().push(event.entity);
                Flow::Continue
            }
        }
        let joins = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "arrival-observer",
            Box::new(Observer(joins.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.native_joins_skip();
                let base = game.next_entity;
                game.next_entity += 2;
                game.carts.push(minecarts::Minecart::new(
                    base + 1,
                    minecarts::CartKind::Rideable,
                    Vec3::ZERO,
                ));
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let mut child = Mob::new(base + 10, kind, Vec3::ZERO, 0.0);
                child.extra.mount = Some(base + 1);
                game.persist
                    .off_level
                    .insert(base + 10, super::super::persist::OffLevel::Mob(child));
                // It left with 7; the source level has run it down to 3 since.
                game.portals
                    .level
                    .entities
                    .entry(base + 1)
                    .or_default()
                    .cooldown = 3;
                game.portals.carried_cooldown.insert(base + 1, 7);
                let source = game.dim;
                game.enter_level(Dim::Nether).unwrap();
                game.carts.push(minecarts::Minecart::new(
                    base + 2,
                    minecarts::CartKind::Rideable,
                    Vec3::ZERO,
                ));
                game.native_joins_flush(false, 0);
                game.arrive_vehicle(source, base + 1, Vec3::ZERO, 0.0);
                assert!(
                    game.mob_object(base + 10).is_some(),
                    "natural carrier arrival must transfer retained passenger"
                );
                assert_eq!(game.portals.level.entities[&(base + 1)].cooldown, 7);
                assert!(
                    !game
                        .levels
                        .parked_mut(source)
                        .unwrap()
                        .portals
                        .entities
                        .contains_key(&(base + 1))
                );
                game.native_joins_flush(false, 0);
                game.native_joins_flush(false, 0);
                assert_eq!(*joins.lock().unwrap(), vec![base + 2, base + 10, base + 1]);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn natural_carrier_moves_full_objects_and_readmits_the_tree_in_order() {
        use mod_api::{AttachmentType, EntityConstructingEvent, Holder, Hooks, HostSide};
        use std::sync::Mutex;
        const STATE: AttachmentType<i32> = AttachmentType {
            namespace: "natural_tree",
            name: "state",
            default: || 0,
            codec: None,
            copy_on_death: false,
            sync: false,
        };
        struct Constructed(Arc<Mutex<Vec<Holder>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Constructed {
            fn entity_constructing(&self, host: HostSide<'_>, event: &mut EntityConstructingEvent) {
                self.0.lock().unwrap().push(event.holder);
                if let HostSide::Server(host) = host {
                    STATE.set(host, event.holder, 41).unwrap();
                }
            }
        }
        for conflict in [false, true] {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "natural_tree",
                Box::new(Constructed(calls.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.options.dedicated = Some(Vec::new());
                    let tag = horizon_core::nbt::parse_snbt(r#"{
                    id:"minecraft:pig",UUID:[I;703,0,0,1],Pos:[1.0d,80.0d,2.0d],NoAI:1b,
                    Passengers:[
                        {id:"minecraft:cow",UUID:[I;703,0,0,1],Pos:[1.0d,81.0d,2.0d],NoAI:1b,
                         Passengers:[{id:"minecraft:chicken",UUID:[I;703,0,0,2],Pos:[1.0d,82.0d,2.0d],NoAI:1b}]},
                        {id:"minecraft:sheep",UUID:[I;703,0,0,2],Pos:[1.0d,81.0d,2.0d],NoAI:1b}
                    ]
                }"#).unwrap().0;
                    let root = game.load_mob(tag, None).unwrap();
                    let children = game.mob_passenger_ids(root);
                    let (held, sibling) = (children[0], children[1]);
                    let leaf = game.mob_passenger_ids(held)[0];
                    let ids = [root, held, leaf, sibling];
                    assert!(game.persist.off_level.contains_key(&held));
                    assert!(game.persist.off_level.contains_key(&sibling));
                    STATE.set(game, Holder::Entity(leaf), 77).unwrap();
                    game.persist.forced_meta.insert(leaf, [5, 6, 7, 8]);
                    game.portals
                        .level
                        .entities
                        .entry(leaf)
                        .or_default()
                        .cooldown = 19;
                    let source = game.dim;
                    game.enter_level(Dim::Nether).unwrap();
                    let owner = conflict.then(|| {
                    let tag = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:zombie",UUID:[I;703,0,0,1],Pos:[0.0d,70.0d,0.0d],NoAI:1b}"#).unwrap().0;
                    game.load_mob(tag, None).unwrap()
                });
                    let before = calls.lock().unwrap().clone();
                    // A player's direct mount may be nested below a retained object;
                    // arrival must still carry the actual source root and every sibling.
                    let destination = Vec3::new(32.0, 90.0, 48.0);
                    game.arrive_vehicle(source, leaf, destination, 90.0);
                    assert!(ids.iter().all(|id| game.mob_object(*id).is_some()));
                    assert!(game.persist.off_level.contains_key(&root));
                    assert!(game.persist.off_level.contains_key(&sibling));
                    assert_eq!(game.persist.off_level.contains_key(&held), conflict);
                    assert!(game.entity(root).is_none());
                    assert!(game.entity(sibling).is_none());
                    assert!(game.entity(leaf).is_some());
                    assert_eq!(game.entity(held).is_some(), !conflict);
                    if let Some(owner) = owner {
                        assert!(game.entity(owner).is_some());
                    }
                    assert_eq!(game.mob_object(held).unwrap().extra.mount, Some(root));
                    assert_eq!(game.mob_object(leaf).unwrap().extra.mount, Some(held));
                    assert_eq!(game.mob_object(sibling).unwrap().extra.mount, Some(root));
                    assert_eq!(game.mob_object(root).unwrap().position, destination);
                    assert_eq!(
                        game.mob_object(held).unwrap().position,
                        Vec3::new(32.0, 91.0, 48.0)
                    );
                    assert_eq!(
                        game.mob_object(leaf).unwrap().position,
                        Vec3::new(32.0, 92.0, 48.0)
                    );
                    assert_eq!(
                        game.mob_object(sibling).unwrap().position,
                        Vec3::new(32.0, 91.0, 48.0)
                    );
                    assert_eq!(game.persist.forced_meta.get(&leaf), Some(&[5, 6, 7, 8]));
                    assert_eq!(game.portals.level.entities[&leaf].cooldown, 19);
                    assert_eq!(STATE.get(game, Holder::Entity(leaf)), Ok(77));
                    if !conflict {
                        assert_eq!(STATE.get(game, Holder::Entity(held)), Ok(41));
                    }
                    assert!(game.mobs_below_off_level().contains(&leaf));
                    game.native_joins_flush(false, 0);
                    assert_eq!(
                        *calls.lock().unwrap(),
                        before,
                        "arrival must not construct again"
                    );
                    // Another player from the same stack arrives without duplicating it.
                    game.arrive_vehicle(source, leaf, destination, 90.0);
                    assert_eq!(
                        game.mob_objects().filter(|m| ids.contains(&m.id)).count(),
                        4
                    );
                    game.enter_level(source).unwrap();
                    for id in ids {
                        assert!(game.mob_object(id).is_none());
                        assert!(!game.persist.uuids.contains_key(&id));
                        assert!(!game.persist.raw.contains_key(&id));
                        assert!(!game.persist.forced_meta.contains_key(&id));
                    }
                    game.enter_level(Dim::Nether).unwrap();
                    assert_eq!(STATE.get(game, Holder::Entity(leaf)), Ok(77));
                    game.native_joins_flush(false, 0);
                    assert_eq!(*calls.lock().unwrap(), before);
                })
            });
        }
    }

    /// `Entity.teleportCrossDimension` admits the passengers before the copied
    /// vehicle, so a pig that shares its boat's or minecart's UUID takes it in
    /// the destination and the vehicle is retained off-level below it.
    #[test]
    #[ignore = "daily"]
    fn natural_carrier_retains_a_vehicle_root_refused_by_its_passenger() {
        for (kind, uuid) in [("minecraft:oak_boat", 705), ("minecraft:minecart", 706)] {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.options.dedicated = Some(Vec::new());
                let tag = horizon_core::nbt::parse_snbt(&format!(
                    r#"{{id:"{kind}",UUID:[I;{uuid},0,0,1],Pos:[1.0d,80.0d,2.0d],
                    Passengers:[{{id:"minecraft:pig",UUID:[I;{uuid},0,0,1],Pos:[1.0d,80.0d,2.0d],NoAI:1b,
                     Passengers:[{{id:"minecraft:chicken",UUID:[I;{uuid},0,0,2],Pos:[1.0d,80.0d,2.0d],NoAI:1b}}]}}]}}"#
                ))
                .unwrap()
                .0;
                let root = if kind.ends_with("boat") {
                    game.load_boat_transferred(tag, Some([uuid, 0, 0, 1]), kind, None)
                } else {
                    game.load_cart_transferred(tag, Some([uuid, 0, 0, 1]), kind, None)
                }
                .unwrap();
                let pig = game.mob_passenger_ids(root)[0];
                let chicken = game.mob_passenger_ids(pig)[0];
                assert!(game.persist.off_level.contains_key(&pig));
                let source = game.dim;
                game.enter_level(Dim::Nether).unwrap();
                game.arrive_vehicle(source, chicken, Vec3::new(32.0, 90.0, 48.0), 0.0);
                assert!(game.entity(pig).is_some());
                assert!(game.entity(chicken).is_some());
                assert!(game.entity(root).is_none());
                assert!(game.boats.iter().all(|b| b.id != root));
                assert!(game.carts.iter().all(|c| c.id != root));
                assert!(game.boat_object(root).is_some() || game.cart_object(root).is_some());
                assert_eq!(game.mob_object(pig).unwrap().extra.mount, Some(root));
                assert_eq!(game.mob_object(chicken).unwrap().extra.mount, Some(pig));
                assert!(game.mobs_below_off_level().contains(&pig));
                assert!(game.mobs_below_off_level().contains(&chicken));
                game.enter_level(source).unwrap();
                for id in [root, pig, chicken] {
                    assert!(!game.persist.off_level.contains_key(&id));
                    assert!(game.mob_object(id).is_none());
                }
                assert!(game.boats.iter().all(|b| b.id != root));
                assert!(game.carts.iter().all(|c| c.id != root));
            });
        }
    }

    /// `Entity.teleportCrossDimension` copies a mob with its anger, so it goes
    /// on with the player it fought before the trip.
    #[test]
    #[ignore = "daily"]
    fn a_mob_that_travels_keeps_the_player_it_fights() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            super::super::native_player_death::tests::add_guest(game);
            let tag = horizon_core::nbt::parse_snbt(
                r#"{id:"minecraft:iron_golem",UUID:[I;707,0,0,1],Pos:[1.0d,80.0d,2.0d],NoAI:1b}"#,
            )
            .unwrap()
            .0;
            let golem = game.load_mob(tag, None).unwrap();
            let fought = 7;
            let players = |game: &Game| game.lan.as_ref().unwrap().mob_players.get(&golem).copied();
            game.lan.as_mut().unwrap().mob_players.insert(golem, fought);
            let source = game.dim;
            game.enter_level(Dim::Nether).unwrap();
            assert_eq!(players(game), None);
            game.arrive_vehicle(source, golem, Vec3::new(32.0, 90.0, 48.0), 0.0);
            assert!(game.entity(golem).is_some());
            assert_eq!(players(game), Some(fought));
            game.enter_level(source).unwrap();
            assert_eq!(players(game), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn natural_portal_schedules_a_player_on_a_retained_indirect_vehicle() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            super::super::native_player_death::tests::add_guest(game);
            let source = game.dim;
            let tag = horizon_core::nbt::parse_snbt(
                r#"{
                id:"minecraft:pig",UUID:[I;704,0,0,1],Pos:[1.0d,80.0d,2.0d],NoAI:1b,
                Passengers:[{id:"minecraft:cow",UUID:[I;704,0,0,1],Pos:[1.0d,81.0d,2.0d],NoAI:1b}]
            }"#,
            )
            .unwrap()
            .0;
            let root = game.load_mob(tag, None).unwrap();
            let held = game.mob_passenger_ids(root)[0];
            assert!(game.persist.off_level.contains_key(&held));
            game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                guest.vehicle = Some(held);
            });
            super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                horizon_core::position::ChunkPos::new(0, 0),
            );
            game.tickets.add_portal((0, 0));
            game.update_chunk_tickets();
            assert!(game.entity_ticking_area()(1, 2));
            // Supply the block's real inside notification, then exercise the actual
            // entity portal processor, carrier routing and server trip scheduler.
            let delay = horizon_client::nether_portal::ENTITY_DELAY;
            game.portals
                .level
                .entities
                .entry(root)
                .or_default()
                .set_inside(BlockPos::new(1, 80, 2), delay);
            game.handle_entity_portals();
            assert!(
                game.mob_object(root).is_some(),
                "route through the player carrier path"
            );
            game.carry_riders_through_portals();
            assert_eq!(game.server_trips.len(), 1);
            let trip = &game.server_trips[0];
            assert_eq!(trip.source, source);
            assert_eq!(trip.dim, Dim::Nether);
            assert_eq!(
                trip.vehicle,
                Some(held),
                "keep the direct mount in the ticket"
            );
            assert_eq!(game.dim, source);
            game.enter_level(Dim::Nether).unwrap();
            game.arrive_vehicle(source, held, Vec3::new(32.0, 90.0, 48.0), 0.0);
            assert!(game.mob_object(root).is_some());
            assert!(game.mob_object(held).is_some());
            assert_eq!(game.mob_object(held).unwrap().extra.mount, Some(root));
            assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].vehicle, Some(held));
        });
    }

    /// `Entity.teleportCrossDimension` takes every passenger along. A rider whose own teleport still waits for its
    /// chunks cannot go yet: the vehicle stands in the portal until they can, then goes at once with all its riders.
    #[test]
    #[ignore = "daily"]
    fn a_vehicle_in_a_portal_leaves_with_every_rider_once_their_teleport_ends() {
        use super::super::{
            native_entity_refs::tests as fixture, native_player_death::tests as players,
        };
        for (kind, portal, dim, riders) in [
            ("minecraft:minecart", "minecraft:end_portal", Dim::End, 1),
            (
                "minecraft:oak_boat",
                "minecraft:nether_portal",
                Dim::Nether,
                2,
            ),
            ("minecraft:pig", "minecraft:nether_portal", Dim::Nether, 1),
        ] {
            fixture::with_game(|game| {
                game.options.dedicated = Some(Vec::new());
                players::add_guest(game);
                if riders == 2 {
                    let mut second = players::new_guest(2, 124);
                    second.entity_id = 21;
                    game.lan.as_mut().unwrap().hub.guests.push(second);
                }
                fixture::prepare_entity_ticking_neighborhood(
                    game,
                    horizon_core::position::ChunkPos::new(0, 0),
                );
                let light = |game: &mut Game<'_>, x, z| {
                    let chunk = horizon_client::chunk::Chunk::empty(x, z);
                    game.streaming.insert_remote(&mut game.world, chunk);
                };
                for (x, z) in (-2..=2).flat_map(|x| (-2..=2).map(move |z| (x, z))) {
                    if (x, z) != (2, 2) {
                        light(game, x, z);
                    }
                }
                let state = game.pack.assets.registry.default_state(portal).unwrap();
                game.world.set(1, 80, 2, state).unwrap();
                game.tickets.add_portal((0, 0));
                game.update_chunk_tickets();
                let uuid = [741, 0, 0, 1];
                let tag = horizon_core::nbt::parse_snbt(&format!(
                    r#"{{id:"{kind}",UUID:[I;741,0,0,1],Pos:[1.5d,80.0d,2.5d],NoAI:1b}}"#
                ))
                .unwrap()
                .0;
                let vehicle = match kind {
                    "minecraft:minecart" => game.load_cart_transferred(tag, Some(uuid), kind, None),
                    "minecraft:oak_boat" => game.load_boat_transferred(tag, Some(uuid), kind, None),
                    _ => game.load_mob(tag, None),
                }
                .unwrap();
                for i in 0..riders {
                    game.lan.as_mut().unwrap().hub.guests.update(i, |guest| {
                        guest.position = [1.5, 80.0, 2.5];
                        guest.vehicle = Some(vehicle);
                    });
                }
                game.hold_for_chunks(1, Vec3::new(1.5, 80.0, 2.5));
                let tick = |game: &mut Game<'_>| {
                    game.handle_vehicle_portals();
                    game.handle_entity_portals();
                    game.find_entity_portals();
                    game.find_ridden_vehicle_portals(&[vehicle]);
                    game.tick_server_travel();
                };
                let trips = |game: &Game<'_>| -> Vec<_> {
                    (game.server_trips.iter())
                        .map(|t| (t.conn, t.dim, t.vehicle))
                        .collect()
                };
                for _ in 0..20 {
                    tick(game);
                }
                assert_eq!(trips(game), [(1, Dim::Overworld, None)], "{kind} waits");
                light(game, 2, 2);
                for _ in 0..3 {
                    tick(game);
                }
                let all: Vec<_> = (1..=riders as u32)
                    .map(|conn| (conn, dim, Some(vehicle)))
                    .collect();
                assert_eq!(trips(game), all, "{kind} leaves with its riders");
                // They log out on the way: vanilla's teleport has ended by then, so the last one takes it along
                // (`PlayerList.remove`), and none is left behind in the portal.
                let source = game.dim;
                for left in (0..riders).rev() {
                    let mut guest = game.lan.as_mut().unwrap().hub.guests.remove(left);
                    game.take_parent_vehicle(&mut guest);
                    assert_eq!(game.dim, source);
                    let here = game.entity(vehicle).is_some();
                    let saved = guest
                        .saved
                        .as_ref()
                        .and_then(|saved| saved.get("RootVehicle"));
                    assert_eq!((here, saved.is_some()), (left > 0, left == 0), "{kind}");
                    if let Some(saved) = saved {
                        let at = horizon_client::entity_nbt::position(saved.get("Entity").unwrap());
                        let [x, y, z] = guest.position;
                        assert_eq!(at, Some(Vec3::new(x, y, z)), "{kind}");
                    }
                }
                game.enter_level(dim).unwrap();
                assert!(game.entity(vehicle).is_none(), "{kind}");
            });
        }
    }

    /// One `Entity.canTeleport` vehicle case through a real End portal: a
    /// pig carrying a cow, the guest rider on the pig (`direct`) or on the
    /// cow, out of the End to the shared spawn's level (`spawn_dimension`,
    /// the Overworld when unset). Returns whether a trip started, and its
    /// dimension.
    fn end_portal_vehicle_case(
        direct: bool,
        seen: bool,
        spawn_dimension: Option<&str>,
    ) -> (bool, Option<Dim>) {
        let mut outcome = None;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            super::super::native_player_death::tests::add_guest(game);
            game.enter_level(Dim::End).unwrap();
            if let Some(spawn_dimension) = spawn_dimension {
                game.level.world_spawn_dimension = Some(spawn_dimension.to_owned());
            }
            let tag = horizon_core::nbt::parse_snbt(
                r#"{
                    id:"minecraft:pig",UUID:[I;731,0,0,1],Pos:[1.0d,80.0d,2.0d],NoAI:1b,
                    Passengers:[{id:"minecraft:cow",UUID:[I;731,0,0,1],Pos:[1.0d,81.0d,2.0d],NoAI:1b}]
                }"#,
            )
            .unwrap()
            .0;
            let root = game.load_mob(tag, None).unwrap();
            let held = game.mob_passenger_ids(root)[0];
            let mount = if direct { root } else { held };
            game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                guest.vehicle = Some(mount);
                guest.seen_credits = seen;
            });
            super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                horizon_core::position::ChunkPos::new(0, 0),
            );
            assert!(
                game.set_state_named([1, 80, 2], "minecraft:end_portal", &[])
                    .unwrap()
            );
            game.tickets.add_portal((0, 0));
            game.update_chunk_tickets();
            assert!(game.entity_ticking_area()(1, 2));
            // Supply the block's real inside notification, then exercise
            // the entity portal processor and the carrier path.
            let delay = horizon_client::nether_portal::ENTITY_DELAY;
            game.portals
                .level
                .entities
                .entry(root)
                .or_default()
                .set_inside(BlockPos::new(1, 80, 2), delay);
            game.handle_entity_portals();
            assert!(game.mob_object(root).is_some());
            game.carry_riders_through_portals();
            outcome = Some((
                !game.server_trips.is_empty(),
                game.server_trips.first().map(|trip| trip.dim),
            ));
        });
        outcome.unwrap()
    }

    /// `Entity.canTeleport` for a vehicle through an End portal: out of the
    /// End into the Overworld, only a direct player passenger who has not
    /// seen the credits holds the vehicle; a rider on a passenger mob
    /// travels with it, a direct rider who has seen them does too, and so
    /// does a direct unseen rider when the exit is not the Overworld.
    #[test]
    #[ignore = "daily"]
    fn an_end_portal_vehicle_credits_gate_only_blocks_direct_unseen_riders() {
        // (rides the vehicle directly, has seen the credits, the shared
        // spawn's dimension, travels, and the trip's dimension)
        for (direct, seen, spawn_dimension, travels, dim) in [
            (true, false, None, false, None),
            (true, true, None, true, Some(Dim::Overworld)),
            (false, false, None, true, Some(Dim::Overworld)),
            (
                true,
                false,
                Some("minecraft:the_nether"),
                true,
                Some(Dim::Nether),
            ),
        ] {
            assert_eq!(
                end_portal_vehicle_case(direct, seen, spawn_dimension),
                (travels, dim),
                "direct={direct} seen={seen} spawn={spawn_dimension:?}"
            );
        }
    }

    /// The same cases against the pinned vanilla `Entity.canTeleport`
    /// (`tools/test_can_teleport_parity.py`): Horizon travels exactly where
    /// vanilla's `canTeleport` returns true.
    #[test]
    #[ignore = "needs explicit HORIZON_TEST_RESOURCES and HORIZON_CAN_TELEPORT_REFERENCE"]
    fn end_portal_vehicle_credits_gate_matches_vanilla_can_teleport() {
        let reference: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(std::env::var_os("HORIZON_CAN_TELEPORT_REFERENCE").unwrap())
                .unwrap(),
        )
        .unwrap();
        let mut report = serde_json::Map::new();
        for (name, direct, seen, spawn_dimension) in [
            ("direct_unseen_overworld", true, false, None),
            ("direct_seen_overworld", true, true, None),
            ("indirect_unseen_overworld", false, false, None),
            (
                "direct_unseen_nether",
                true,
                false,
                Some("minecraft:the_nether"),
            ),
        ] {
            let (travels, _) = end_portal_vehicle_case(direct, seen, spawn_dimension);
            assert_eq!(travels, reference[name].as_bool().unwrap(), "{name}");
            report.insert(name.to_owned(), travels.into());
        }
        if let Some(path) = std::env::var_os("HORIZON_CAN_TELEPORT_REPORT") {
            std::fs::write(
                path,
                serde_json::to_vec_pretty(&serde_json::Value::Object(report)).unwrap(),
            )
            .unwrap();
        }
    }

    /// A minecart a player rides through a portal rolls on at the motion it
    /// crossed with, clamped to 0.4 along x and z (`PositionMoveRotation.of`
    /// takes `OldMinecartBehavior.getKnownMovement`), not at rest. Vanilla
    /// 26.3 sent the client a cart arriving with motion (0.4, 0, 0).
    #[test]
    fn a_minecart_a_player_rides_keeps_its_clamped_motion_through_a_portal() {
        let mut carts: horizon_client::join_seq::JoinList<_> = [minecarts::Minecart::new(
            3,
            minecarts::CartKind::Rideable,
            Vec3::new(9.9, 100.0, 4.5),
        )]
        .into_iter()
        .collect();
        let at = Vec3::new(1.5, 100.0, 0.5);
        let cart = take_vehicle(&mut carts, 3, at, 0.0, Vec3::new(1.6, -0.1, -0.7))
            .expect("the cart travels");
        assert_eq!(cart.position, at);
        assert_eq!(cart.velocity, Vec3::new(0.4, -0.1, -0.4));
    }

    /// The vehicle a player rides travels with it through a portal: it
    /// leaves the level the player came from, keeps its entity id (so the
    /// ride is never broken) and stands where its rider arrives
    /// (`Entity.teleportCrossDimension` carries the passengers, and they
    /// ride the vehicle that is recreated in the other dimension).
    #[test]
    fn the_vehicle_a_player_rides_travels_with_it() {
        let mut boats: horizon_client::join_seq::JoinList<_> = [boats::Boat::new(
            7,
            Arc::from("oak"),
            Vec3::new(0.0, 64.0, 0.0),
            0.0,
        )]
        .into_iter()
        .collect();
        let mut carts = horizon_client::join_seq::JoinList::<minecarts::Minecart>::default();
        let mut mobs = horizon_client::join_seq::JoinList::<Mob>::default();
        let at = Vec3::new(1.5, 65.0, -2.5);
        let boat = take_vehicle(&mut boats, 7, at, 90.0, Vec3::ZERO)
            .expect("the vehicle the player rides travels with it");
        assert!(
            boats.is_empty(),
            "the vehicle left the level the player came from"
        );
        assert_eq!(boat.id, 7, "the vehicle keeps its entity id");
        assert_eq!(boat.position, at, "it stands where its rider arrives");
        assert_eq!(boat.yaw, 90.0, "it looks where its rider looks");
        assert_eq!(boat.velocity, Vec3::ZERO, "it comes with no motion");
        // A vehicle that is not in the level does not travel.
        assert!(take_vehicle(&mut carts, 9, at, 0.0, Vec3::ZERO).is_none());
        assert!(carts.is_empty());
        assert!(take_vehicle(&mut mobs, 9, at, 0.0, Vec3::ZERO).is_none());
        assert!(mobs.is_empty());
    }
}

#[cfg(test)]
#[path = "server_travel/transfer_lifetime_tests.rs"]
mod transfer_lifetime_tests;

#[cfg(test)]
#[path = "server_travel/credits_respawn_tests.rs"]
pub(super) mod credits_respawn_tests;

#[cfg(test)]
#[path = "server_travel/spectator_tests.rs"]
mod spectator_tests;

#[cfg(test)]
#[path = "server_travel/end_exit_tests.rs"]
mod end_exit_tests;

#[cfg(test)]
#[path = "server_travel/hold_tests.rs"]
mod hold_tests;

#[cfg(test)]
#[path = "server_travel/idle_tests.rs"]
mod idle_tests;

#[cfg(test)]
#[path = "server_travel/changed_dimension_tests.rs"]
mod changed_dimension_tests;

#[cfg(test)]
#[path = "server_travel/pearl_owner_tests.rs"]
mod pearl_owner_tests;

#[cfg(test)]
#[path = "server_travel/respawn_data_tests.rs"]
mod respawn_data_tests;

#[cfg(test)]
#[path = "server_travel/pose_tests.rs"]
mod pose_tests;
