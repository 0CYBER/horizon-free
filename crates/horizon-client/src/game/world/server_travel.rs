//! A server's players between dimensions.
//!
//! A server holds a level per dimension (game/world/levels.rs). A player who steps
//! into a Nether or End portal moves to the destination's level, which opens
//! if nobody was there: the portal plans and arrival search pick the exit,
//! and the player hears it as `ServerPlayer.teleport` into
//! another level: a Respawn packet keeping all data, then a teleport to the
//! exit once the destination has loaded around them.

use super::end::{GatewayJob, end_arrival_transition};
use super::nether_portal::{Exit, ExitSearch, PLAYER_DELAY, Plan};
use super::persist::OffLevel;
use super::respawn_anchor::RespawnConfig;
use super::respawn_position::Respawn;
use super::{Dim, Game, Mob, boats, lan::LanHost, minecarts};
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
/// A guest leaving for another level leaves its fishing hook behind in the
/// old one, where vanilla's hook stays until its distance check ends it. A
/// guest's hook lives on the guest here, so it ends now: it must not act on
/// the blocks of the level the guest arrives in.
fn drop_hook(host: &mut LanHost, conn: u32) {
    if let Some(play) = host.play.get_mut(&conn) {
        play.hook.discard();
    }
}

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

    /// `ServerPlayerGameMode.useItemOn` for a spectator: a `Portal` block
    /// (Nether portal, End portal, End gateway) takes the player to its
    /// destination (`getPortalDestination`, `Entity.teleportToPortalDestination`)
    /// after the camera goes back to the player, or says `spectator.cannot_teleport`
    /// when it has none. Returns whether the block was a portal (`CONSUME`).
    pub(super) fn spectator_use_portal(&mut self, conn: u32, gi: usize, pos: [i32; 3]) -> bool {
        let name = self.block_name(pos);
        let name = name.trim_start_matches("minecraft:");
        if !matches!(name, "nether_portal" | "end_portal" | "end_gateway") {
            return false;
        }
        if self.on_server_trip(conn) {
            return true;
        }
        let Some(g) = self.lan.as_ref().map(|host| &host.hub.guests[gi]) else {
            return false;
        };
        let at = Vec3::new(g.position[0], g.position[1], g.position[2]);
        // `NetherPortalBlock.getPortalDestination` plans with
        // `Entity.getDimensions(Entity.getPose())`: the spectator's box in
        // its current pose (crouching, swimming, ...), not standing's.
        let dims = g.dimensions();
        let seen_credits = g.seen_credits;
        // EndGatewayBlock.getPortalDestination: none without its block entity,
        // and outside the End only the exit the block entity saved (its
        // getPortalPosition creates one in the End alone).
        let gateway_ok = name != "end_gateway"
            || self
                .world
                .block_entities
                .get(&(pos[0], pos[1], pos[2]))
                .is_some_and(|e| {
                    matches!(e, horizon_client::containers::BlockEntity::EndGateway(g)
                        if self.dim == Dim::End || g.exit_portal.is_some())
                });
        if !gateway_ok {
            self.as_guest(conn, |g| {
                g.send_overlay_message(
                    horizon_client::text::Text::translate("spectator.cannot_teleport", &[])
                        .with_color(horizon_client::text::RED),
                );
            });
            return true;
        }
        if self.cmds.guest_cameras.contains_key(&conn) {
            self.guest_set_camera(gi, None);
        }
        match name {
            "nether_portal" => {
                let plan = self.portal_plan(
                    BlockPos::new(pos[0], pos[1], pos[2]),
                    at,
                    dims.width,
                    dims.height,
                    true,
                );
                // Entity.teleportToPortalDestination: isAllowedToEnterPortal.
                if self.may_enter(plan.dim) {
                    // NetherPortalBlock.getExitPortal: a spectator never
                    // builds an exit portal, it gets no transition without one.
                    if !self.spectator_exit_exists(&plan) {
                        self.as_guest(conn, |g| {
                            g.send_overlay_message(
                                horizon_client::text::Text::translate(
                                    "spectator.cannot_teleport",
                                    &[],
                                )
                                .with_color(horizon_client::text::RED),
                            );
                        });
                        return true;
                    }
                    if self.server_player_travel_allowed(conn, plan.dim, TravelCause::NetherPortal)
                    {
                        self.start_server_trip(conn, plan.dim, Some(plan), false);
                    }
                }
            }
            "end_portal" => {
                let from_end = self.dim == Dim::End;
                // Entity.canTeleport: out of the End only after the credits.
                if !from_end || seen_credits {
                    // EndPortalBlock.getPortalDestination: into the End from
                    // anywhere else, out of it to the player's own point, in
                    // the level the config names
                    // (`findRespawnPositionAndUseSpawnBlock`, not used up).
                    let (target, respawn) = if from_end {
                        self.end_departure(conn)
                    } else {
                        (Dim::End, None)
                    };
                    if self.server_player_travel_allowed(conn, target, TravelCause::EndPortal) {
                        self.start_server_trip(conn, target, None, false);
                        self.trip_respawn(conn, respawn);
                    }
                }
            }
            _ => {
                if self.server_player_travel_allowed(conn, self.dim, TravelCause::EndGateway) {
                    self.start_gateway_trip(conn, pos);
                }
            }
        }
        true
    }

    /// The level a player leaving the End goes to, and the respawn point it
    /// resolves there: the point's own level
    /// (`ServerPlayer.RespawnConfig.getDimensionOrDefault`), else the
    /// Overworld's.
    fn end_departure(&mut self, conn: u32) -> (Dim, Option<RespawnConfig>) {
        let config = self.as_guest(conn, |g| g.respawn_config).flatten();
        (config.map_or(Dim::Overworld, |c| c.dim), config)
    }

    /// Whether the player `conn` goes through an End portal on a vehicle (`vehicle`, or the note a region's
    /// hand-off left of the mount they sat on). `Entity.teleportCrossDimension` takes a vehicle's passengers
    /// along: only the vehicle asks `EndPortalBlock.getPortalDestination`, which gives a vehicle (not a
    /// player) the world spawn, and its riders are put down relative to it and ride it again
    /// (`TeleportTransition.asPassenger` skips `ServerPlayer.teleport`'s `removeVehicle`). Their own respawn
    /// point is never asked, so a rider and their vehicle land together, whichever game holds that point.
    fn rides_out_of_the_end(&self, conn: u32, vehicle: Option<u32>) -> bool {
        vehicle.is_some()
            || self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(conn))
                .is_some_and(|g| g.saved_vehicle.is_some())
    }

    /// The respawn point of the trip a player has just started: its block is
    /// resolved once the level it names has loaded (`arrive_server_trips`).
    pub(super) fn trip_respawn(&mut self, conn: u32, respawn: Option<RespawnConfig>) {
        // A region's trip waits for the end of its tick, to be the server thread's (region_entities.rs).
        if let Some(trip) = self
            .regions
            .crossing
            .trips
            .iter_mut()
            .find(|(c, _)| *c == conn)
        {
            trip.1.respawn = respawn;
            return;
        }
        if let Some(config) = respawn
            && let Some(trip) = self.server_trips.iter_mut().find(|t| t.is(conn))
        {
            trip.respawn = Some(config);
        }
    }

    /// Whether an exit portal already stands in the plan's dimension
    /// (`PortalForcer.findClosestPortalPosition`), searched without building.
    fn spectator_exit_exists(&mut self, plan: &Plan) -> bool {
        // A region's game holds its level alone: the server's game looks for the exit as the trip begins.
        if self.regions.link.is_some() {
            return true;
        }
        let source = self.dim;
        if self.enter_level(plan.dim).is_err() {
            return false;
        }
        let exists = !matches!(self.search_exit_portal(plan), ExitSearch::NoPortal);
        if let Err(e) = self.enter_level(source) {
            log::error!("could not reopen {}: {e}", source.id());
        }
        exists
    }

    /// Whether this guest's dimension change may start
    /// (`entity_may_travel`).
    pub(super) fn server_player_travel_allowed(
        &mut self,
        conn: u32,
        target: Dim,
        cause: TravelCause,
    ) -> bool {
        let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return false;
        };
        let entity = g.entity_id;
        self.entity_may_travel(entity as u32, target, cause)
    }

    /// `EntityTravelToDimensionEvent`: whether the entity `id` (the network
    /// id its handle names) may travel to the level `to`, asked before
    /// anything of it moves. Only a server asks, and only when a mod listens.
    pub(super) fn entity_may_travel(&mut self, id: u32, to: Dim, cause: TravelCause) -> bool {
        self.entity_tree_may_travel(id, to, cause, &mut Vec::new())
    }

    /// Whether a mod hears of an entity about to change level.
    pub(super) fn native_hears_travel(&self) -> bool {
        self.native_authoritative()
            && mod_api::__private::listened(mod_api::HookId::EntityTravelToDimension)
    }

    fn entity_tree_may_travel(
        &mut self,
        id: u32,
        to: Dim,
        cause: TravelCause,
        visited: &mut Vec<u32>,
    ) -> bool {
        if !self.native_hears_travel() {
            return true;
        }
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return true;
        };
        if visited.contains(&id)
            || (!self.held_out.contains(&id)
                && self
                    .native_entity_target(mod_api::EntityRef::new(epoch, id))
                    .is_none())
        {
            return false;
        }
        let entity = mod_api::EntityRef::new(epoch, id);
        // A callback can reparent a participant into a later subtree.
        // Keep the whole transition's visited set, not only its active path.
        visited.push(id);
        let riders = self.entity_passengers(entity).unwrap_or_default();
        let mut cancel = false;
        self.native_entity_travel_to_dimension(
            mod_api::EntityRef::new(epoch, id),
            to.id(),
            cause.id(),
            &mut cancel,
        );
        // A discard hides the handle immediately, even when physical removal
        // waits for the entity sweep. Never serialize that deferred copy.
        // Falling blocks tick held out of the level and cannot be addressed
        // through a handle during this callback.
        if cancel {
            return false;
        }
        if self.held_out.contains(&id) {
            return true;
        }
        if self
            .native_entity_target(mod_api::EntityRef::new(epoch, id))
            .is_none()
        {
            return false;
        }
        // One snapshot in the shared player/mob boarding order. Ejection can
        // itself call mods; refuse changed edges instead of overriding them.
        for &rider in riders.iter().rev() {
            if self.entity_vehicle(rider) != Some(entity) {
                continue;
            }
            if !self.entity_stop_riding(rider) && self.entity_vehicle(rider) == Some(entity) {
                return false;
            }
        }
        let accepted: Vec<_> = riders
            .into_iter()
            .filter(|rider| {
                self.entity_is_passenger(*rider) == Some(false)
                    && self.entity_tree_may_travel(rider.id(), to, cause, visited)
            })
            .collect();
        for rider in accepted {
            if self.entity_is_passenger(rider) == Some(false)
                && !self.mobs.iter().any(|m| m.id == rider.id() && !m.alive())
            {
                // Reject callback topology changes: the shared mount path
                // checks live handles, dimension, cycles and vehicle capacity.
                self.entity_start_riding(rider, entity, true);
            }
        }
        self.native_entity_target(mod_api::EntityRef::new(epoch, id))
            .is_some()
    }

    /// `Entity.handlePortal` for one player, whose portal state is in place.
    pub(super) fn handle_server_portal(&mut self, conn: u32) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(g) = host.hub.guest(conn) else {
            return;
        };
        // `Entity.getDimensions(Entity.getPose())`: the box the portal
        // blocks are checked against and the plan is made with, in the
        // pose the player is in now (1.5 high crouching, 0.6 swimming).
        let dims = g.dimensions();
        let (at, previous, first_good, invulnerable, sleeping, riding) = (
            Vec3::new(g.position[0], g.position[1], g.position[2]),
            g.previous_position,
            g.first_good,
            g.creative(),
            g.sleeping,
            g.vehicle.is_some(),
        );
        // Entity.checkInsideBlocks: the Nether portal blocks the box is in.
        // `LivingEntity.canUsePortal` (arismoko/horizon#943): not a passenger — its vehicle
        // goes through and carries it (`carry_riders_through_portals`) — and
        // not asleep.
        // The block lookup comes first: it is the cheaper of the two (no health read) and both are pure.
        if let Some(pos) =
            self.nether_portal_inside(at, f64::from(dims.width), f64::from(dims.height))
            && g.motion
                .as_deref()
                .is_some_and(|p| self.can_use_portal_of(p, riding, sleeping))
        {
            self.portals.player.set_inside(pos, PLAYER_DELAY);
        }
        // `ServerPlayer.showEndCredits`: the player stays out of the world while the
        // poem rolls, then PERFORM_RESPAWN takes it to its respawn point.
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if host.hub.guest(conn).is_some_and(|g| g.won_game) {
            if host
                .play
                .get(&conn)
                .is_some_and(|play| play.respawn_requested)
            {
                // PlayerList.respawn(keepAllPlayerData = true) and
                // EndPortalBlock.getPortalDestination for a player out of the
                // End: its own point, in the level the config names
                // (`findRespawnPositionAndUseSpawnBlock`), not used up.
                let (target, respawn) = self.end_departure(conn);
                if !self.server_player_travel_allowed(conn, target, TravelCause::EndPortal) {
                    return;
                }
                // The first exit from the End keeps only `PlayerPersisted` of a mod's saved
                // compound, as a death respawn does; later exits keep all of it.
                self.keep_only_player_persisted(conn);
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                let _ = (host.hub.guests).update_connection(conn, |g| g.won_game = false);
                // The new `ServerPlayer` keeps no item cooldown (`restoreFrom` copies none).
                if let Some(play) = host.play.get_mut(&conn) {
                    play.respawn_requested = false;
                    play.forget_item_cooldowns();
                }
                // PlayerList.respawn(keepAllPlayerData = true), CHANGED_DIMENSION:
                // PlayerEvent.Clone with `wasDeath` false.
                if let Some(g) = host.hub.guest(conn) {
                    let (uuid, name) = (g.uuid, g.name.clone());
                    if let Some(original) = self.capture_original_player(conn) {
                        self.with_original_player(original, |game, original| {
                            game.native_player_clone(uuid, &name, false, original);
                        });
                    }
                }
                self.start_server_trip(conn, target, None, true);
                self.trip_respawn(conn, respawn);
                self.portals.player.cooldown = 10;
            }
            return;
        }
        // Entity.checkInsideBlocks sweeps from where this tick's moves began
        // (`Entity.oldPosition`, the connection's firstGood position), not one
        // box at the end; a teleport resets it to where it landed
        // (ServerPlayer.teleport's resetPosition).
        let from = if previous == [at.x, at.y, at.z] {
            at
        } else {
            Vec3::new(first_good[0], first_good[1], first_good[2])
        };
        let (end_portal, gateway) = horizon_client::end_gateway::end_portals_inside(
            from,
            at,
            f64::from(dims.width),
            f64::from(dims.height),
            |p| self.block_name_ref([p.x, p.y, p.z]),
        );
        let gateway = gateway.map(|p| [p.x, p.y, p.z]);
        if end_portal && !riding {
            // EndPortalBlock.entityInside: the first exit from the End shows the credits.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            if self.dim == Dim::End && !host.hub.guest(conn).is_some_and(|g| g.seen_credits) {
                let _ = host
                    .hub
                    .guests
                    .update_connection(conn, |g| (g.seen_credits, g.won_game) = (true, true));
                // ClientboundGameEventPacket.WIN_GAME.
                host.hub.send_to(
                    conn,
                    &C::GameEvent(play::GameEvent {
                        event: 4,
                        param: 0.0,
                    }),
                );
                return;
            }
            if self.portals.player.cooldown == 0 {
                // EndPortalBlock.getPortalDestination: into the End from
                // anywhere else, out of it to the player's own point, in the
                // level the config names (`findRespawnPositionAndUseSpawnBlock`,
                // not used up).
                let (target, respawn) = if self.dim == Dim::End {
                    self.end_departure(conn)
                } else {
                    (Dim::End, None)
                };
                if !self.server_player_travel_allowed(conn, target, TravelCause::EndPortal) {
                    return;
                }
                self.start_server_trip(conn, target, None, false);
                self.trip_respawn(conn, respawn);
            }
            // Entity.setAsInsidePortal while cooling down restarts the cooldown.
            self.portals.player.cooldown = 10;
            return;
        }
        // EndGatewayBlock.entityInside: a gateway that is not cooling down
        // takes the player at once (no transition time) and cools down
        // (triggerCooldown), even for a player still on its own cooldown.
        if !riding
            && let Some(g) = gateway
            && self.gateway_available(g)
        {
            if self.portals.player.cooldown == 0 {
                let Some(player) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
                    return;
                };
                let (id, name) = (player.uuid, player.name.clone());
                let mut cancel = false;
                self.native_player_teleport_end_gateway(id, &name, g, &mut cancel);
                if cancel {
                    return;
                }
                if !self.server_player_travel_allowed(conn, self.dim, TravelCause::EndGateway) {
                    return;
                }
            }
            if self.gateway_enter(g) {
                if self.portals.player.cooldown == 0 {
                    self.start_gateway_trip(conn, g);
                }
                // setPortalCooldown: after the trip, or again while cooling down.
                self.portals.player.cooldown = 10;
                return;
            }
        }
        let rule = if invulnerable {
            horizon_client::gamerules::vanilla::PLAYERS_NETHER_PORTAL_CREATIVE_DELAY
        } else {
            horizon_client::gamerules::vanilla::PLAYERS_NETHER_PORTAL_DEFAULT_DELAY
        };
        let transition = self.ui.rules.int_at(rule).max(0);
        let Some(entry) = self
            .portals
            .player
            .handle(!sleeping, transition, PLAYER_DELAY)
        else {
            return;
        };
        let plan = self.portal_plan(entry, at, dims.width, dims.height, true);
        if !self.may_enter(plan.dim) {
            return;
        }
        if !self.server_player_travel_allowed(conn, plan.dim, TravelCause::NetherPortal) {
            // The processor already reached its threshold. Forget this attempt
            // so a canceled trip must complete a fresh portal wait before retrying.
            self.portals.player.process = None;
            return;
        }
        self.start_server_trip(conn, plan.dim, Some(plan), false);
    }

    /// `Entity.handlePortal` of a vehicle server players ride, once through
    /// a portal (a vehicle's transition time is 0): the riders travel with
    /// it and ride it again on arrival (`Entity.teleportCrossDimension`), so
    /// a rider never waits for its own portal delay.
    pub(in crate::game) fn carry_riders_through_portals(&mut self) {
        for (vehicle, entry) in self.take_carrying(self.dim) {
            let Some(plan) = self.vehicle_plan(vehicle, entry) else {
                continue;
            };
            if !self.may_enter(plan.dim) {
                continue;
            }
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let riders: Vec<u32> = host
                .hub
                .guests
                .iter()
                .filter(|g| {
                    g.vehicle
                        .is_some_and(|mount| self.vehicle_tree_contains_mount(vehicle, mount))
                        && !self.on_server_trip(g.conn)
                })
                .map(|g| g.conn)
                .collect();
            // Entity.canTeleport: out of the End into the Overworld, a
            // direct ServerPlayer passenger who has not seen the credits
            // blocks the whole vehicle (`getPassengers`, not the indirect
            // riders who travel with it anyway).
            if self.dim == Dim::End
                && plan.dim == Dim::Overworld
                && host
                    .hub
                    .guests
                    .iter()
                    .filter(|g| g.vehicle == Some(vehicle))
                    .any(|g| !g.seen_credits)
            {
                continue;
            }
            // Refused passengers are detached and stay in the source level.
            let cause = TravelCause::of_plan(&plan);
            if !self.entity_may_travel(vehicle, plan.dim, cause) {
                continue;
            }
            // An End portal's exit is found as a player's (its own respawn
            // point out of the End).
            let (target, rider_plan) = (plan.dim, (!plan.end).then_some(plan));
            // A region's game holds one level: the vehicle goes as an arrival to the game that owns its exit,
            // and its players by their own hand-off, with no landing. The same for the server's game when the
            // level it goes to has resident regions: the rider is taken over by the region that owns where they
            // land, and a vehicle left to arrive with their trip would be lost (`arrive_server_trips` drops a trip
            // whose player a region has).
            let regions_take = self.regions.link.is_some()
                || self
                    .regions
                    .resident
                    .get(&target)
                    .is_some_and(|set| !set.games.is_empty());
            if regions_take && target != self.dim {
                self.hand_off_ridden_vehicle(vehicle, entry, plan, &riders);
                continue;
            }
            let plan = rider_plan;
            for conn in riders {
                if !self
                    .lan
                    .as_ref()
                    .and_then(|h| h.hub.guest(conn))
                    .is_some_and(|g| {
                        g.vehicle
                            .is_some_and(|mount| self.vehicle_tree_contains_mount(vehicle, mount))
                    })
                {
                    continue;
                }
                self.start_server_trip(conn, target, plan, false);
            }
        }
    }

    /// The vehicle `vehicle` that server players `riders` ride, in a region's game, through the portal at `entry`
    /// along `plan`: it leaves as an arrival (the whole tree, with its saved data, UUIDs and portal state), and
    /// each rider begins their trip as any player's, handed off with the UUID of the mount they sat on in
    /// `Guest::saved_vehicle`. Wherever each lands, a game that holds both the rider and the mount puts them
    /// together again (`restore_guest_vehicles`), whichever arrived first.
    fn hand_off_ridden_vehicle(
        &mut self,
        vehicle: u32,
        entry: BlockPos,
        plan: Plan,
        riders: &[u32],
    ) {
        let mut mounts: Vec<(u32, [i32; 4])> = Vec::new();
        for &conn in riders {
            let mount = self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(conn))
                .and_then(|g| g.vehicle)
                .filter(|&m| self.vehicle_tree_contains_mount(vehicle, m));
            if let Some(mount) = mount {
                mounts.push((conn, self.uuid_for(mount)));
            }
        }
        if mounts.is_empty() || !self.send_ridden_vehicle_through_portal(vehicle, entry, plan) {
            return;
        }
        let (target, rider_plan) = (plan.dim, (!plan.end).then_some(plan));
        for (conn, mount) in mounts {
            if let Some(host) = self.lan.as_mut()
                && let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn)
            {
                host.hub.guests.update(i, |g| {
                    g.vehicle = None;
                    g.vehicle_good = None;
                    g.saved_vehicle = Some(mount);
                    g.saved_vehicle_waited = 0;
                });
            }
            self.start_server_trip(conn, target, rider_plan, false);
        }
    }

    /// Whether a loaded section of this level has a Nether portal, End portal or End gateway state in its palette
    /// (`portal_sections`, read again only for the chunks written since the last ask): without one,
    /// `portal_blocks_near` finds nothing for any guest.
    pub(in crate::game) fn level_may_hold_travel_portal(&mut self) -> bool {
        let mut sections = std::mem::take(&mut self.portals.travel_sections);
        let facts = self.res.facts();
        let may = sections.any(&self.world.chunks, |v| {
            matches!(
                &*facts.get(horizon_world::registry::BlockStateId(v)).name,
                "minecraft:nether_portal" | "minecraft:end_portal" | "minecraft:end_gateway"
            )
        });
        self.portals.travel_sections = sections;
        may
    }

    /// What a debug build checks for each guest passed by without a look: no portal, End portal or End gateway block
    /// in the box it stands in, nor in the box it started the tick in.
    fn travel_skip_is_exact(&self, conn: u32) -> bool {
        let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return true;
        };
        let at = Vec3::new(g.position[0], g.position[1], g.position[2]);
        let from = Vec3::new(g.first_good[0], g.first_good[1], g.first_good[2]);
        let dims = g.dimensions();
        let (width, height) = (f64::from(dims.width), f64::from(dims.height));
        !self.portal_blocks_near(at, width, height) && !self.portal_blocks_near(from, width, height)
    }

    /// The cells `portal_blocks_near` reads for a `width` by `height` box at `at`, as block coordinates.
    fn portal_box(at: Vec3, width: f64, height: f64) -> ([i32; 3], [i32; 3]) {
        let w = width / 2.0;
        (
            [
                (at.x - w).floor() as i32,
                at.y.floor() as i32,
                (at.z - w).floor() as i32,
            ],
            [
                (at.x + w).floor() as i32,
                (at.y + height).floor() as i32,
                (at.z + w).floor() as i32,
            ],
        )
    }

    /// The block table's identity for a [`horizon_client::lan::box_memo::BoxMemo`]: where it is and how many
    /// states it has.
    fn portal_facts(&self) -> (usize, usize) {
        let facts = self.res.facts();
        (std::ptr::from_ref(facts) as usize, facts.states.len())
    }

    /// Whether the answer kept for the guest `conn` (no portal block in its `width` by `height` box at `at`) still
    /// holds: the same place, box and block table, and no block of the box written since.
    fn portal_quiet_holds(&mut self, conn: u32, at: Vec3, width: f64, height: f64) -> bool {
        let facts = self.portal_facts();
        let key = [at.x, at.y, at.z].map(f64::to_bits);
        let dims = [width.to_bits(), height.to_bits()];
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        match host
            .play
            .get_mut(&conn)
            .and_then(|play| play.portal_quiet.as_mut())
        {
            Some((kept_dims, memo)) => *kept_dims == dims && memo.holds(&self.world, key, facts),
            None => false,
        }
    }

    /// Keeps that no portal block was in the `width` by `height` box of the guest `conn` at `at`.
    fn keep_portal_quiet(&mut self, conn: u32, at: Vec3, width: f64, height: f64) {
        let facts = self.portal_facts();
        let key = [at.x, at.y, at.z].map(f64::to_bits);
        let (lo, hi) = Self::portal_box(at, width, height);
        let memo = horizon_client::lan::box_memo::BoxMemo::keep(&self.world, key, facts, lo, hi);
        if let Some(play) = self.lan.as_mut().and_then(|host| host.play.get_mut(&conn)) {
            play.portal_quiet = memo.map(|memo| ([width.to_bits(), height.to_bits()], memo));
        }
    }

    /// A Nether portal block the `width` by `height` box at `at` is in.
    fn nether_portal_inside(&self, at: Vec3, width: f64, height: f64) -> Option<BlockPos> {
        let w = width / 2.0 - 1.0e-5;
        let lo = [at.x - w, at.y + 1.0e-5, at.z - w];
        let hi = [at.x + w, at.y + height - 1.0e-5, at.z + w];
        for x in lo[0].floor() as i32..=hi[0].floor() as i32 {
            for y in lo[1].floor() as i32..=hi[1].floor() as i32 {
                for z in lo[2].floor() as i32..=hi[2].floor() as i32 {
                    if self.block_name_ref([x, y, z]) == "minecraft:nether_portal" {
                        return Some(BlockPos::new(x, y, z));
                    }
                }
            }
        }
        None
    }

    /// Whether a Nether portal, End portal or End gateway block is among the blocks the `width` by `height` box
    /// of a player at `at` reaches. The range is the one `end_portals_inside` scans, and it holds the ones
    /// `nether_portal_inside` scans (a narrower box) and, for a box that did not move, the blocks `swept_gateway`
    /// visits (the deflated box): with none of the three there, those three find nothing.
    fn portal_blocks_near(&self, at: Vec3, width: f64, height: f64) -> bool {
        let w = width / 2.0;
        let lo = [at.x - w, at.y, at.z - w];
        let hi = [at.x + w, at.y + height, at.z + w];
        for x in lo[0].floor() as i32..=hi[0].floor() as i32 {
            for y in lo[1].floor() as i32..=hi[1].floor() as i32 {
                for z in lo[2].floor() as i32..=hi[2].floor() as i32 {
                    let state = self.world.block(x, y, z);
                    // Air is no portal: most of a player's box.
                    if self.world.is_air(state) {
                        continue;
                    }
                    if matches!(
                        &*self.res.facts().get(state).name,
                        "minecraft:nether_portal"
                            | "minecraft:end_portal"
                            | "minecraft:end_gateway"
                    ) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The player moves to `target`'s level (opened if nobody was there)
    /// and is told it is there, at the approximate exit, while it loads. The
    /// level whose tick is running is put back in place afterwards.
    pub(super) fn start_server_trip(
        &mut self,
        conn: u32,
        target: Dim,
        plan: Option<Plan>,
        credits_respawn: bool,
    ) {
        // A region's game holds one level: the trip is the server thread's, which takes the player over for it
        // (region_handoff.rs), with no landing.
        if target != self.dim && self.hand_portal_trip(conn, target, plan, credits_respawn) {
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        if target != self.dim {
            drop_hook(host, conn);
        }
        let g = &host.hub.guests[i];
        let from = Vec3::new(g.position[0], g.position[1], g.position[2]);
        let yaw = g.yaw;
        let entity_id = g.entity_id;
        // The vehicle the player rides travels with it: the player is its
        // passenger, and the vehicle is recreated in the other dimension,
        // where they ride it again (`Entity.teleportCrossDimension`). It
        // keeps its entity id, so the ride is never broken.
        let direct_vehicle = g.vehicle;
        let vehicle = direct_vehicle.filter(|id| {
            self.mob_object(*id).is_some_and(|mob| !mob.removed)
                || self.boats.iter().any(|b| b.id == *id)
                || self.carts.iter().any(|c| c.id == *id)
        });
        let source = self.dim;
        let end = plan.is_none();
        // Coordinates scale by the levels' coordinate scales (8 between the Overworld
        // and the Nether); an End portal has fixed destinations.
        let scale = if end {
            1.0
        } else {
            horizon_world::dimension_type::DimensionFacts::teleportation_scale(
                self.dimension_type_of(source),
                self.dimension_type_of(target),
            )
        };
        self.end_portal_travel = end;
        // Leaving the End: the player's own respawn point, unless they ride a vehicle.
        let own = if end && !self.rides_out_of_the_end(conn, vehicle) {
            self.as_guest(conn, |g| g.end_destination(target)).flatten()
        } else {
            None
        };
        let scaled = own
            .or_else(|| self.end_destination(target))
            .unwrap_or(Vec3::new(from.x * scale, from.y, from.z * scale));
        self.end_portal_travel = false;
        if let Err(e) = self.enter_level(target) {
            log::error!("could not open {}: {e}", target.id());
            return;
        }
        let destination = match plan {
            Some(plan) => self.arrival_centre(&plan),
            None => scaled,
        };
        let at = [destination.x, destination.y, destination.z];
        if credits_respawn {
            if let Some(host) = self.lan.as_mut() {
                host.hub.begin_credits_respawn(i, at);
                host.hub.guests.update(i, |g| {
                    g.body_yaw = 0.0;
                    g.carried_ticks = None;
                    if let Some(m) = g.motion.as_mut() {
                        m.health.tick_count = 0;
                    }
                });
            }
        } else {
            let defer = self.defers_command_tree();
            let ctx = server_ctx!(self);
            // A portal sends the Respawn now and holds only the position.
            if let Some(host) = self.lan.as_mut() {
                host.hub
                    .change_level_with(i, at, yaw, None, true, PLAYER_DELAY, &ctx, !defer);
            }
            if defer {
                self.send_tree_with_fresh_nodes(conn);
            }
            if self.lan.as_ref().and_then(|h| h.hub.guest(conn)).is_none() {
                return;
            }
        }
        self.bind_player_attachments(conn, false);
        self.as_guest(conn, |g| {
            if credits_respawn {
                // ServerGamePacketListenerImpl.handleClientCommand:
                // CHANGED_DIMENSION with END → OVERWORLD, whatever level the
                // point is in (`PlayerList.respawn` is no teleport, so the
                // entered Nether position stays as it was). The End credits
                // make a new player, so nothing stops its item use here.
                g.trigger_changed_dimension(Dim::End, Dim::Overworld);
            } else {
                g.trigger_dimension(source, target, [from.x, from.y, from.z]);
                // ServerPlayer.teleport: stopUsingItem after the dimension change triggers.
                if source != target {
                    g.stop_active_item_use();
                }
            }
        });
        self.server_trips.retain(|t| !t.is(conn));
        self.server_trips.push(Trip {
            conn,
            dim: target,
            source,
            target: destination,
            end,
            plan,
            vehicle,
            gateway: None,
            respawn: None,
            consume: false,
            world_spawn: false,
            missing: None,
            finder: None,
            placed: false,
            hold: false,
            left: Some(source),
            origin: [from.x, from.y, from.z],
            // The credits respawn is no teleport; the rest go through a portal.
            cause: if credits_respawn {
                None
            } else if end {
                Some("end_portal")
            } else {
                Some("nether_portal")
            },
            with: None,
            gateway_warned: false,
        });
        if let Err(e) = self.enter_level(source) {
            log::error!("could not reopen {}: {e}", source.id());
            return;
        }
        // ServerPlayer.teleport: the spectators watching through the player, or through the
        // vehicle it carries along or that vehicle's passengers, go through the same portal
        // and land where it lands. The credits are no teleport (`PlayerList.respawn` makes a
        // new player).
        if !credits_respawn {
            let along = Along {
                to: target,
                at: Some(at),
                rotation: None,
                portal: Some(spectators::Portal {
                    leader: spectators::With::Player(conn),
                    end,
                    plan,
                }),
            };
            self.teleport_spectators(entity_id, &along);
            // The vehicle and every passenger it carries along (`arrive_vehicle` moves the
            // whole tree), each with its own spectators.
            if let Some(vehicle) = vehicle {
                let tree = self.passenger_tree(vehicle);
                self.teleport_spectators_of(&tree, &along);
            }
        }
    }

    /// A respawned player waits at its point outside the Overworld for the
    /// level to load around it.
    pub(super) fn respawn_trip(&mut self, conn: u32, config: RespawnConfig) {
        let [x, y, z] = config.pos;
        self.server_trips.push(Trip {
            conn,
            dim: config.dim,
            source: self.dim,
            target: Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5),
            end: false,
            plan: None,
            vehicle: None,
            gateway: None,
            respawn: Some(config),
            consume: true,
            world_spawn: false,
            missing: None,
            finder: None,
            placed: false,
            hold: false,
            left: None,
            origin: self.guest_position_or(conn, [x as f64 + 0.5, y as f64, z as f64 + 0.5]),
            cause: None,
            with: None,
            gateway_warned: false,
        });
    }

    /// `findRespawnAndUseSpawnBlock` for the player in place, at its point
    /// in the level in place: where it stands up, facing the anchor (with
    /// the deplete sound, `PlayerList.respawn`'s, when the block is used up)
    /// or the bed; else the point is forgotten, and the caller tells the
    /// player (`Hub::missing_respawn_block`).
    pub(super) fn resolve_server_respawn(
        &mut self,
        config: RespawnConfig,
        consume: bool,
    ) -> Option<(Vec3, f32, f32)> {
        let [x, y, z] = config.pos;
        let anchor = self.is_anchor(self.world.block(x, y, z));
        match self.find_respawn_and_use(config, consume) {
            Ok(Some((at, yaw, pitch))) => {
                if consume && anchor {
                    // PlayerList.respawn: the deplete sound has no `forced`
                    // test, so a point `/spawnpoint` kept plays it too; a
                    // return from the End credits keeps all data and skips it.
                    let [x, y, z] = config.pos.map(f64::from);
                    self.audio.play(
                        "minecraft:block.respawn_anchor.deplete",
                        Some([x, y, z]),
                        1.0,
                        1.0,
                    );
                }
                // PlayerList.respawn: the block was found, so the new player
                // copies the respawn point (`copyRespawnPosition`). A cancel
                // leaves it with none.
                if self.spawn_point_change(config.dim, Some(config.pos), config.forced) {
                    self.respawn_config = None;
                }
                Some((at, yaw, pitch))
            }
            Ok(None) | Err(_) => {
                // The block is gone: `PlayerList.respawn` skips
                // `copyRespawnPosition`, so the new player has no point and
                // no `setRespawnPosition` call is made.
                self.respawn_config = None;
                None
            }
        }
    }

    /// TeleportTransition.createDefault and missingRespawnBlock: the player
    /// waits at the world spawn for its chunks, then PlayerSpawnFinder puts
    /// it on a free column within the respawn radius. The spawn's level is
    /// `findRespawnDimension`'s, and its point the border-adjusted one.
    pub(super) fn world_spawn_trip(&mut self, conn: u32, missing: Option<RespawnConfig>) {
        let Some([x, y, z]) = self.border_adjusted_world_spawn() else {
            return;
        };
        self.server_trips.retain(|t| !t.is(conn));
        self.server_trips.push(Trip {
            conn,
            dim: self.world_spawn_dimension(),
            source: self.dim,
            target: Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5),
            end: false,
            plan: None,
            vehicle: None,
            gateway: None,
            respawn: None,
            consume: false,
            world_spawn: true,
            missing,
            finder: None,
            placed: false,
            hold: false,
            left: None,
            origin: self.guest_position_or(conn, [x as f64 + 0.5, y as f64, z as f64 + 0.5]),
            cause: None,
            with: None,
            gateway_warned: false,
        });
    }

    /// TeleportTransition.missingRespawnBlock: the world spawn, in its own
    /// level.
    fn respawn_at_world_spawn(&mut self, conn: u32, missing: RespawnConfig) {
        // The world spawn, moved inside the border when it lies outside; with none set, the
        // shared spawn with the End exit's one fallback (`fallback_spawn`): it lands at the same
        // origin column a vehicle out of the End lands at, never a second default of its own.
        let at = match self.border_adjusted_world_spawn() {
            Some([x, y, z]) => [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
            None => {
                let s = super::end::fallback_spawn(self.spawn, None);
                [s.x, s.y, s.z]
            }
        };
        // A resident region handing the player off to another level (or another region of the
        // Overworld) loses the guest in `run_level_teleports` below; carry the world-spawn
        // search on the guest (`AfterArrival::WorldSpawnTrip`) so the game that ends up holding
        // them runs it instead of stranding a trip here.
        let in_region = self.regions.link.is_some();
        if in_region
            && let Some(host) = self.lan.as_mut()
            && let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn)
        {
            host.hub.guests.update(i, |g| {
                g.after_arrival = Some(horizon_client::lan::guest::AfterArrival::WorldSpawnTrip);
            });
        }
        self.level_teleports.push(LevelTeleport {
            conn,
            dim: self.world_spawn_dimension(),
            from: None,
            at,
            rotation: Some(self.level.world_spawn_angle),
            vehicle: None,
            hurt: None,
        });
        self.run_level_teleports();
        if !in_region
            || self
                .lan
                .as_ref()
                .is_some_and(|h| h.hub.guest(conn).is_some())
        {
            if in_region
                && let Some(host) = self.lan.as_mut()
                && let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn)
            {
                host.hub.guests.update(i, |g| g.after_arrival = None);
            }
            self.world_spawn_trip(conn, Some(missing));
        }
    }

    /// `TheEndGatewayBlockEntity.getPortalPosition` and the teleport within
    /// the End (keeping the player's motion and look): straight to an exact
    /// exit, else once the destination has loaded around the player, who
    /// waits there held (its exit is found among those blocks, or built):
    /// the destination is the tentative spot of a new exit, which may be
    /// empty void, and vanilla never leaves the entity there unheld while
    /// the exit search loads its candidate chunks.
    pub(super) fn start_gateway_trip(&mut self, conn: u32, gateway: [i32; 3]) {
        let Some(i) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
        else {
            return;
        };
        let (job, destination) = self.gateway_job(gateway);
        if job == GatewayJob::NoDestination {
            return;
        }
        let at = [destination.x, destination.y, destination.z];
        let origin = self.guest_position_or(conn, at);
        // A region's game holds its own ground alone: a jump to an exit outside it is the player's hand-off to
        // the place it lands, with no landing; the game that holds them there makes the trip.
        if let Some(link) = self.regions.link.clone() {
            let chunk = (
                (destination.x.floor() as i32) >> 4,
                (destination.z.floor() as i32) >> 4,
            );
            let mine = self.world.chunks.contains_key(&chunk)
                && link
                    .shared
                    .map
                    .owner_of_chunk(chunk)
                    .is_some_and(|o| o.id == link.id);
            if !mine {
                let uuid = self.lan.as_ref().map(|h| h.hub.guests[i].uuid);
                let Some(uuid) = uuid else {
                    return;
                };
                if !matches!(job, GatewayJob::Known { exact: true, .. }) {
                    // The destination (or, while no region owns the tentative
                    // spot yet, the server game holding the player as a stray)
                    // places the player there before the adopted trip can hold
                    // them; carry the hold in their kit so no move of theirs is
                    // heard there (the spot may be empty void) until that trip
                    // lands them. `tp_held` makes it releasable: it ends when the
                    // adopted trip holds them instead, or the note expires.
                    if let Some(host) = self.lan.as_mut() {
                        host.hub.guests.update(i, |g| {
                            g.landing = true;
                            g.tp_held = true;
                        });
                    }
                    self.regions.tasks.note_gateway(
                        super::region_tasks::GatewayHandoff {
                            conn,
                            dim: self.dim,
                            job,
                            destination: at,
                            origin,
                            since: self.regions.tasks.now(),
                        },
                        self.regions.abandoned.as_deref(),
                    );
                }
                self.teleport_player_task(
                    uuid,
                    super::region_tasks::Arrival {
                        dim: self.dim,
                        position: at,
                        rotation: None,
                        keep_motion: true,
                    },
                );
                return;
            }
        }
        // Relative.union(DELTA, ROTATION).
        if let Some(host) = self.lan.as_mut() {
            host.hub.teleport_keeping_motion(i, at);
        }
        if let GatewayJob::Known { exact: true, .. } = job {
            return;
        }
        // Hold the player from this moment, not from the trip's first arrival
        // pass: between the teleport above and that pass their client can
        // already fall from the tentative spot, and a move heard in between
        // would leave their position short of the trip's target.
        if let Some(host) = self.lan.as_mut() {
            host.hub.guests.update(i, |g| {
                g.landing = true;
                g.tp_held = true;
            });
        }
        self.server_trips.push(Trip {
            conn,
            dim: self.dim,
            source: self.dim,
            target: destination,
            end: false,
            plan: None,
            vehicle: None,
            gateway: Some(job),
            respawn: None,
            consume: false,
            world_spawn: false,
            missing: None,
            finder: None,
            placed: false,
            // Held until the exit is found or built, like the trip a region
            // game adopts for the same jump: at the tentative destination
            // there may be no ground yet, and the player's falling moves
            // must not be heard while the search waits for its chunks.
            hold: true,
            left: None,
            origin,
            cause: Some("end_gateway"),
            with: None,
            gateway_warned: false,
        });
    }

    /// The gateway jumps a region handed off with their players ([`Game::start_gateway_trip`]), for the players
    /// this game holds at the exit: a region game, or the server's game in a level with no resident regions (in
    /// one with regions, the player is placed in the region that owns the exit first). Each becomes the trip that
    /// finds or builds the exit once its chunks have loaded, and holds the player until then.
    pub(super) fn adopt_gateway_trips(&mut self) {
        let dim = self.dim;
        if self.regions.link.is_none() && self.regions.resident.contains_key(&dim) {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let held: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g))
            .map(|g| g.conn)
            .collect();
        for note in self.regions.tasks.take_gateways(
            |n| n.dim == dim && held.contains(&n.conn),
            self.regions.abandoned.as_deref(),
        ) {
            if let Some(c) = note.job.source_chunk()
                && self.foreign_chunk_owner(dim, c).is_none()
                && !self.end.areas.contains(&c)
            {
                self.end.areas.push(c);
                self.streaming.extra.push((c, 1));
            }
            // The arrival's own hold for the chunks gives way to this trip.
            self.server_trips.retain(|t| !t.is(note.conn));
            self.server_trips.push(Trip {
                conn: note.conn,
                dim,
                source: dim,
                target: Vec3::new(
                    note.destination[0],
                    note.destination[1],
                    note.destination[2],
                ),
                end: false,
                plan: None,
                vehicle: None,
                gateway: Some(note.job),
                respawn: None,
                consume: false,
                world_spawn: false,
                missing: None,
                finder: None,
                placed: false,
                hold: true,
                left: None,
                origin: note.origin,
                cause: Some("end_gateway"),
                with: None,
                gateway_warned: false,
            });
        }
    }

    /// The trips into the level in place whose destination has loaded
    /// around their target: the exit (the Nether portal found or built, the
    /// End platform, the Overworld's spawn column) and the teleport there.
    fn arrive_server_trips(&mut self) {
        self.adopt_gateway_trips();
        self.follow_command_arrivals();
        let mut k = 0;
        while k < self.server_trips.len() {
            let trip = &self.server_trips[k];
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let Some(i) = host.hub.guests.iter().position(|g| g.conn == trip.conn) else {
                // They left on the way.
                self.server_trips.remove(k);
                continue;
            };
            // The world spawn is the border-adjusted one of the level in place
            // (`Level.getWorldBorderAdjustedRespawnData`).
            let target = if trip.world_spawn {
                let [x, y, z] = self.world_spawn_position();
                Vec3::new(x, y, z)
            } else {
                trip.target
            };
            let (cx, cz) = (
                (target.x.floor() as i32) >> 4,
                (target.z.floor() as i32) >> 4,
            );
            if trip.holds_movement() {
                self.lan.as_mut().unwrap().hub.guests.update(i, |g| {
                    g.landing = true;
                    g.tp_held = true;
                });
            }
            if trip.dim != self.dim
                || !(-2..=2).all(|dz| (-2..=2).all(|dx| self.streaming.is_lit(cx + dx, cz + dz)))
                || trip
                    .gateway
                    .and_then(GatewayJob::source_chunk)
                    .is_some_and(|c| {
                        self.foreign_chunk_owner(self.dim, c).is_none()
                            && !self.world.chunks.contains_key(&c)
                    })
                || self.spectator_waits(trip)
            {
                k += 1;
                continue;
            }
            let mut trip = self.server_trips.remove(k);
            if trip.placed {
                self.tell_mods_changed_dimension(trip.conn, trip.left, trip.dim);
                continue;
            }
            // A portal's trip (`start_server_trip`): its client waits to land.
            let portal = trip.end || trip.plan.is_some();
            self.resolve_arrivals();
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let yaw = host.hub.guests[i].yaw;
            let (position, yaw) = if let Some(with) = trip.with {
                let (at, yaw, pitch) = self.spectator_landing(with, trip.target, yaw);
                if let Some(pitch) = pitch
                    && let Some(host) = self.lan.as_mut()
                {
                    host.hub.guests.update(i, |guest| guest.pitch = pitch);
                }
                (at, yaw)
            } else if let Some(config) = trip.respawn {
                let (conn, consume) = (trip.conn, trip.consume);
                let found = self.as_guest(conn, |g| g.resolve_server_respawn(config, consume));
                match found {
                    Some(Some((at, yaw, pitch))) => {
                        if let Some(host) = self.lan.as_mut() {
                            host.hub.guests.update(i, |guest| guest.pitch = pitch);
                        }
                        (at, yaw)
                    }
                    _ => {
                        // TeleportTransition.missingRespawnBlock: the respawn
                        // data's angles, which ServerPlayer.teleport sets whole;
                        // the world-spawn trip below keeps them.
                        let [spawn_yaw, spawn_pitch] = self.level.world_spawn_angle;
                        if let Some(host) = self.lan.as_mut() {
                            host.hub.missing_respawn_block(trip.conn);
                            host.hub
                                .guests
                                .update(i, |g| (g.yaw, g.pitch) = (spawn_yaw, spawn_pitch));
                        }
                        if self
                            .lan
                            .as_ref()
                            .is_some_and(|h| h.hub.guests[i].credits_pending)
                        {
                            // No provisional level change: a missing point still
                            // gets one credits respawn at the world spawn.
                            self.start_server_trip(trip.conn, Dim::Overworld, None, true);
                        } else {
                            self.respawn_at_world_spawn(trip.conn, config);
                        }
                        // The move to the world spawn ends the player's move
                        // from the level they left.
                        if let Some(left) = trip.left
                            && let Some(t) = self.server_trips.iter_mut().find(|t| t.is(trip.conn))
                        {
                            t.left = Some(left);
                        }
                        continue;
                    }
                }
            } else if trip.world_spawn {
                // PlayerSpawnFinder.findSpawn around the world spawn, whose
                // respawn data's angle is where the player faces.
                let suggestion = [target.x, target.y, target.z].map(|v| v.floor() as i32);
                let spawn_angle = self.level.world_spawn_angle;
                if let Some(host) = self.lan.as_mut() {
                    host.hub.guests.update(i, |g| g.pitch = spawn_angle[1]);
                }
                match self.search_spawn(suggestion, &mut trip.finder) {
                    // The respawn already put the player on this column:
                    // vanilla teleports once, so no second move.
                    Ok(at)
                        if self.lan.as_ref().is_some_and(|host| {
                            host.hub.guests[i].position == [at.x, at.y, at.z]
                        }) =>
                    {
                        self.tell_mods_changed_dimension(trip.conn, trip.left, trip.dim);
                        // PlayerRespawnPositionEvent: the column is the point.
                        let pitch = self.lan.as_ref().map_or(0.0, |h| h.hub.guests[i].pitch);
                        let found = Respawn {
                            dim: trip.dim,
                            at,
                            yaw,
                            pitch,
                        };
                        if let Some(d) = self.respawn_position(trip.conn, found, trip.missing) {
                            self.apply_respawn_copy(trip.conn, &d, trip.missing);
                            if d.moved && d.to.dim != trip.dim {
                                self.respawn_into_other_level(trip.conn, d.to);
                            } else if d.moved
                                && let Some(host) = self.lan.as_mut()
                            {
                                host.hub.guests.update(i, |g| {
                                    (g.yaw, g.pitch) = (d.to.yaw, d.to.pitch);
                                    g.new_body(true);
                                });
                                host.hub
                                    .teleport(i, Some([d.to.at.x, d.to.at.y, d.to.at.z]));
                            }
                        }
                        continue;
                    }
                    Ok(at) => (at, spawn_angle[0]),
                    Err(chunk) => {
                        self.spawn_wait.push((trip.dim, chunk));
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                }
            } else if let Some(job) = trip.gateway {
                match self.resolve_gateway(job, trip.target) {
                    Ok(Some(at)) => (at, yaw),
                    // The exit search waits for a candidate chunk to load.
                    Ok(None) => {
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                    Err(e) => {
                        // Keep waiting held rather than landing the player at
                        // the trip's target: for a jump still searching that is
                        // the tentative spot, which may be empty void.
                        if !trip.gateway_warned {
                            trip.gateway_warned = true;
                            log::warn!("End gateway exit: {e}");
                        }
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                }
            } else if trip.end {
                let own_point = !self.rides_out_of_the_end(trip.conn, trip.vehicle);
                let guest_arrival = self.as_guest(trip.conn, |g| {
                    end_arrival_transition(g, trip.target, &mut trip.finder, own_point)
                });
                let arrival = match guest_arrival {
                    Some(arrival) => arrival,
                    None => end_arrival_transition(self, trip.target, &mut trip.finder, own_point),
                };
                match arrival {
                    Ok(Some(arrival)) => {
                        if arrival.missing_respawn_block
                            && let Some(host) = self.lan.as_mut()
                        {
                            // TeleportTransition.missingRespawnBlock, sent by
                            // ServerPlayer.teleport before the move: the
                            // client says "You have no home bed or charged
                            // anchor".
                            host.hub.missing_respawn_block(trip.conn);
                        }
                        // ServerPlayer.teleport sets the transition's whole
                        // rotation: a bed's or anchor's level pitch.
                        if let Some(pitch) = arrival.pitch
                            && let Some(host) = self.lan.as_mut()
                        {
                            host.hub.guests.update(i, |g| g.pitch = pitch);
                        }
                        // EndPortalBlock.getPortalDestination: PLACE_PORTAL_TICKET.
                        self.place_portal_ticket(Self::chunk_of(arrival.at));
                        (arrival.at, arrival.yaw.unwrap_or(yaw))
                    }
                    Ok(None) => {
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                    Err(e) => {
                        log::error!("End arrival: {e}");
                        (trip.target, yaw)
                    }
                }
            } else {
                let plan = trip.plan;
                match plan.map(|plan| (plan, self.resolve_exit_portal(&plan))) {
                    Some((plan, Exit::Found(exit))) => {
                        let (at, rotation) = self.arrival(&plan, exit);
                        (at, yaw + rotation)
                    }
                    Some((_, Exit::Waiting)) => {
                        // The exit portal's chunk is still loading: its ticket
                        // is placed; land once it is there.
                        self.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                    _ => (trip.target, yaw),
                }
            };
            // PlayerRespawnPositionEvent: a deferred respawn's point is found.
            let mut pitch = None;
            let (position, yaw) = if trip.respawn.is_some() || trip.world_spawn {
                let pitch_now = self.lan.as_ref().map_or(0.0, |h| h.hub.guests[i].pitch);
                let found = Respawn {
                    dim: trip.dim,
                    at: position,
                    yaw,
                    pitch: pitch_now,
                };
                match self.respawn_position(trip.conn, found, trip.missing) {
                    Some(d) => {
                        self.apply_respawn_copy(trip.conn, &d, trip.missing);
                        if d.to.dim != trip.dim {
                            self.tell_mods_changed_dimension(trip.conn, trip.left, trip.dim);
                            self.respawn_into_other_level(trip.conn, d.to);
                            continue;
                        }
                        pitch = Some(d.to.pitch);
                        (d.to.at, d.to.yaw)
                    }
                    None => (position, yaw),
                }
            } else {
                (position, yaw)
            };
            // The vehicle the player rode comes with it, and waits for it
            // where it arrives (`Entity.teleportCrossDimension` carries the
            // passengers).
            if let Some(vehicle) = trip.vehicle {
                self.arrive_vehicle(trip.source, vehicle, position, yaw);
            }
            // Player.getDimensionChangingDelay.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            // A spectator taken along used no portal itself.
            if !trip.hold && trip.with.is_none() {
                host.play.entry(trip.conn).or_default().portal.cooldown = 10;
            }
            let (uuid, name) = {
                let g = &host.hub.guests[i];
                (g.uuid, g.name.clone())
            };
            let origin = trip.origin;
            host.hub.guests.update(i, |g| {
                g.yaw = yaw;
                if let Some(pitch) = pitch {
                    g.pitch = pitch;
                }
                // A new body at the exit: no fall distance or motion carried over,
                // but the player's attributes (ServerPlayer.teleport keeps the entity).
                if !trip.hold {
                    g.new_body(true);
                }
            });
            let at = [position.x, position.y, position.z];
            if host.hub.guests[i].credits_pending {
                // PlayerList.respawn: the first position is absolute, directly
                // after Respawn. No TeleportTransition.PLAY_PORTAL_SOUND.
                let rotation = [yaw, host.hub.guests[i].pitch];
                let defer = self.defers_command_tree();
                let ctx = server_ctx!(self);
                if let Some(host) = self.lan.as_mut() {
                    host.hub.respawn_with(i, at, Some(rotation), &ctx, !defer);
                }
                if defer {
                    self.send_tree_with_fresh_nodes(trip.conn);
                }
            } else if portal {
                host.hub.land(i, at);
            } else {
                host.hub.teleport(i, Some(at));
            }
            // PlayerTeleportEvent's cause for a portal or a gateway; a respawn, a command
            // teleport and the credits are not these.
            if let Some(cause) = trip.cause {
                self.native_player_teleport_cause(mod_api::__private::PlayerTeleportCauseCall {
                    player: uuid,
                    name: &name,
                    from: origin,
                    to: at,
                    dimension: trip.dim.id(),
                    cause,
                });
            }
            self.tell_mods_changed_dimension(trip.conn, trip.left, trip.dim);
        }
        self.release_held_arrivals();
    }

    /// The vehicle the player rode arrives with it, at the point the player
    /// arrives: it keeps its entity id, so the ride is never broken
    /// (`Entity.teleportCrossDimension` recreates the vehicle in the other
    /// dimension, and its passengers ride it again).
    pub(in crate::game) fn arrive_vehicle(&mut self, source: Dim, id: u32, at: Vec3, yaw: f32) {
        let Some(id) = self.parked_vehicle_root(source, id) else {
            return;
        };
        let motion = self
            .portals
            .carried_motion
            .remove(&id)
            .unwrap_or(Vec3::ZERO);
        let carried = self.portals.carried_cooldown.remove(&id);
        let Some(parked) = self.levels.parked_mut(source) else {
            return;
        };
        let before = parked
            .boats
            .iter()
            .find(|body| body.id == id)
            .map(|body| (body.position, [body.yaw, 0.0]))
            .or_else(|| {
                parked
                    .carts
                    .iter()
                    .find(|body| body.id == id)
                    .map(|body| (body.position, [body.yaw, 0.0]))
            })
            .or_else(|| {
                parked
                    .mobs
                    .iter()
                    .find(|body| body.id == id)
                    .map(|body| (body.position, [body.yaw, body.head_pitch]))
            });
        let Some((from, rotation)) = before else {
            return;
        };
        // Keep the root out of both levels until its passengers have been
        // admitted: teleportCrossDimension copies passengers before the root.
        let vehicle = if let Some(body) = take_vehicle(&mut parked.boats, id, at, yaw, motion) {
            OffLevel::Boat(body)
        } else if let Some(body) = take_vehicle(&mut parked.carts, id, at, yaw, motion) {
            OffLevel::Cart(body)
        } else if let Some(body) = take_vehicle(&mut parked.mobs, id, at, yaw, motion) {
            OffLevel::Mob(body)
        } else {
            return;
        };
        let left = parked
            .portal_states
            .remove(&id)
            .map_or(0, |state| state.cooldown);
        // All object-owned metadata moves, including rejected intermediate bodies;
        // ordinary destination queries still expose only admitted objects.
        for mut mob in self.move_entity_memory(source, id) {
            mob.position = super::vehicle_teleport::passenger_destination(from, at, mob.position);
            mob.previous = mob.position;
            let [turned_yaw, pitch] = super::vehicle_teleport::passenger_rotation(
                rotation,
                [yaw, rotation[1]],
                [mob.yaw, mob.head_pitch],
            );
            mob.yaw = turned_yaw;
            mob.previous_yaw = turned_yaw;
            mob.body_yaw = turned_yaw;
            mob.head_yaw = turned_yaw;
            mob.head_pitch = pitch;
            mob.previous_head_pitch = pitch;
            self.admit_transferred_object(OffLevel::Mob(mob));
        }
        self.admit_transferred_object(vehicle);
        // The source may have ticked while the player's destination was loading.
        self.portals.entities.entry(id).or_default().cooldown = carried.unwrap_or(left);
    }

    /// Tells the mods of the teleports a command made inside a level, with
    /// each player's state swapped in: where the move has reached the hub.
    pub(super) fn flush_teleport_notes(&mut self) {
        for note in std::mem::take(&mut self.teleport_notes) {
            let TeleportNote {
                conn,
                uuid,
                name,
                from,
                to,
                dimension,
            } = note;
            // In place when it is their turn already (as_guest finds them swapped in).
            if self.lan_acting == Some(conn) {
                self.teleported_because(uuid, &name, from, to, &dimension, "command");
            } else {
                self.as_guest(conn, |g| {
                    g.teleported_because(uuid, &name, from, to, &dimension, "command");
                });
            }
        }
    }

    /// The players the command just run sends to another level
    /// (`ServerPlayer.teleport` from TeleportCommand): a Respawn packet
    /// keeping all data and the teleport, with no portal sound. The server
    /// leaves the body alone until the level has loaded around it.
    pub(super) fn run_level_teleports(&mut self) {
        if self.lan.is_none() {
            return;
        }
        for t in std::mem::take(&mut self.level_teleports) {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let Some(i) = host.hub.guests.iter().position(|g| g.conn == t.conn) else {
                // A player a region holds (a native mod's teleport of them, run here): their region moves them,
                // as it does for a command's teleport (`teleport_player_task`), with no region brought home.
                let away = host
                    .hub
                    .lan
                    .shared
                    .roster_others(|c| host.hub.guest(c).is_some())
                    .into_iter()
                    .find(|e| e.conn == t.conn);
                if let Some(e) = away {
                    let (uuid, arrival) = (
                        e.uuid,
                        super::region_tasks::Arrival {
                            dim: t.dim,
                            position: t.at,
                            rotation: t.rotation,
                            keep_motion: false,
                        },
                    );
                    self.regions.tasks.entity(
                        uuid,
                        move |owner| owner.teleport_player_task(uuid, arrival),
                        None,
                        self.regions.abandoned.as_deref(),
                    );
                    continue;
                }
                log::warn!(
                    "dropped a teleport to {} for connection {}: no player in the server hub",
                    t.dim.id(),
                    t.conn
                );
                continue;
            };
            // Hidden virtual operators stay pinned to the server hub and never enter server_trips or
            // region handoffs; update their position/dimension locally instead.
            if host.hub.guests[i].is_virtual_operator() {
                let old_dim = Dim::from_name(host.hub.guests[i].dimension);
                let dim_changed = old_dim != t.dim;
                host.hub.guests.update(i, |g| {
                    g.position = t.at;
                    g.last_reported.0 = t.at;
                    if let Some([yaw, pitch]) = t.rotation {
                        g.yaw = yaw;
                        g.pitch = pitch;
                    }
                    if let Some(motion) = g.motion.as_deref_mut() {
                        motion.position = Vec3::new(t.at[0], t.at[1], t.at[2]);
                    }
                    g.dimension = t.dim.id().into();
                });
                if dim_changed {
                    host.hub.close_container(t.conn);
                    let prev = self.dim;
                    if prev != t.dim
                        && let Err(e) = self.enter_level(t.dim)
                    {
                        log::error!("could not open {}: {e}", t.dim.id());
                        continue;
                    }
                    self.tell_mods_changed_dimension(t.conn, Some(old_dim), t.dim);
                    if prev != t.dim {
                        let _ = self.enter_level(prev);
                    }
                }
                continue;
            }
            // A region's game holds one level: its player goes where the teleport puts them by the same hand-off
            // as a command's teleport (`teleport_player_task`), to the region that owns the place or the server
            // thread, with no region brought home.
            if self.regions.link.is_some() {
                let uuid = host.hub.guests[i].uuid;
                self.teleport_player_task(
                    uuid,
                    super::region_tasks::Arrival {
                        dim: t.dim,
                        position: t.at,
                        rotation: t.rotation,
                        keep_motion: false,
                    },
                );
                continue;
            }
            // The level in place comes back once the move is made; `source` is
            // the level the player leaves, their own for a pearl's owner.
            let place = self.dim;
            let source = t.from.unwrap_or(place);
            // ServerPlayer.teleportTo wakes a sleeper before the move, in the
            // level they leave (`stopSleepInBed(true, true)`): their own sleep
            // counter stays 0 and their client fades from the animate packet
            // `Hub::wake` sends, so a command into another level wakes them too.
            if host.hub.guests[i].bed.is_some() {
                self.wake_guest(i, true, true);
            }
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            if t.dim != source {
                drop_hook(host, t.conn);
            }
            if let Err(e) = self.enter_level(t.dim) {
                log::error!("could not open {}: {e}", t.dim.id());
                continue;
            }
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            // The wake and the level opening run mod listeners, and one may
            // have removed a guest (`player.remove_fake`): this connection's
            // index is found again, and a connection that left has nothing
            // left to move.
            let Some(i) = host.hub.guests.iter().position(|g| g.conn == t.conn) else {
                if let Err(e) = self.enter_level(source) {
                    log::error!("could not reopen {}: {e}", source.id());
                }
                continue;
            };
            let (uuid, name) = (host.hub.guests[i].uuid, host.hub.guests[i].name.clone());
            let (yaw, pitch, origin, passenger_body) = host.hub.guests.update(i, |g| {
                let [yaw, pitch] = t.rotation.unwrap_or([g.yaw, g.pitch]);
                let origin = g.position;
                // A new body there: no fall distance or motion carried over, but
                // the player's attributes (ServerPlayer.teleport keeps the entity).
                let passenger_body = if t.vehicle.is_some() {
                    g.motion.take()
                } else {
                    g.new_body(true);
                    None
                };
                (yaw, pitch, origin, passenger_body)
            });
            let cooldown = host.play.get(&t.conn).map_or(0, |p| p.portal.cooldown);
            let defer = self.defers_command_tree();
            let ctx = server_ctx!(self);
            if let Some(host) = self.lan.as_mut() {
                host.hub.change_level_with(
                    i,
                    t.at,
                    yaw,
                    Some(pitch),
                    false,
                    cooldown,
                    &ctx,
                    !defer,
                );
                host.hub.guests.update(i, |g| {
                    g.vehicle = t.vehicle;
                    if let Some(mut body) = passenger_body {
                        body.position = Vec3::new(t.at[0], t.at[1], t.at[2]);
                        g.motion = Some(body);
                    }
                });
            }
            // A deferred tree: the permission nodes are asked with the player in the new level,
            // then its tree is sent.
            if defer {
                self.send_tree_with_fresh_nodes(t.conn);
            }
            self.bind_player_attachments(t.conn, false);
            self.as_guest(t.conn, |g| {
                g.trigger_dimension(source, t.dim, origin);
                // ServerPlayer.teleport: stopUsingItem after the dimension change
                // triggers (the portal path does the same).
                g.stop_active_item_use();
                // The mods hear the teleport into another level, with the
                // player's state swapped in.
                // Only a pearl's owner leaves a level that is not the one in place.
                let cause = if t.from.is_some() {
                    "ender_pearl"
                } else {
                    "command"
                };
                g.teleported_because(uuid, &name, origin, t.at, t.dim.id(), cause);
                // A pearl hurts its owner after the move, in the level arrived
                // in (`ThrownEnderpearl.onHit` hurts the returned player).
                if let Some((damage_type, amount)) = t.hurt {
                    g.hurt_player_by(damage_type, amount);
                }
            });
            self.server_trips.retain(|trip| !trip.is(t.conn));
            self.server_trips.push(Trip {
                conn: t.conn,
                dim: t.dim,
                source,
                target: Vec3::new(t.at[0], t.at[1], t.at[2]),
                end: false,
                plan: None,
                // A command teleports the player alone: it is not a
                // passenger any more (`ServerPlayer.teleport`).
                vehicle: None,
                gateway: None,
                respawn: None,
                consume: false,
                world_spawn: false,
                missing: None,
                finder: None,
                placed: true,
                // The body does not tick until arrival. Letting it leave the destination before
                // its chunks load can strand this trip and freeze its damage cooldown indefinitely.
                hold: true,
                left: Some(source),
                origin,
                cause: None,
                with: None,
                gateway_warned: false,
            });
            if let Err(e) = self.enter_level(place) {
                log::error!("could not reopen {}: {e}", place.id());
                continue;
            }
            // ServerPlayer.teleport: the spectators watching through the player come along, to
            // the same point with the rotation the command sets.
            let own = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().find(|g| g.conn == t.conn))
                .map(|g| g.entity_id);
            if let Some(own) = own {
                let along = Along {
                    to: t.dim,
                    at: Some(t.at),
                    rotation: t.rotation,
                    portal: None,
                };
                self.teleport_spectators(own, &along);
            }
        }
    }

    /// `native_player_changed_dimension` for a guest who has ended a move
    /// from the level `left` to the one in place, `to`, with their state
    /// swapped in so that the helpers reach them. Nothing is heard when they
    /// did not leave a level, or ended where they started.
    pub(super) fn tell_mods_changed_dimension(&mut self, conn: u32, left: Option<Dim>, to: Dim) {
        let Some(from) = left.filter(|from| *from != to) else {
            return;
        };
        let Some((uuid, name)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        self.as_guest(conn, |g| {
            g.native_player_changed_dimension(uuid, &name, from.id(), to.id());
        });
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
                game.portals.entities.entry(base + 1).or_default().cooldown = 3;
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
                assert_eq!(game.portals.entities[&(base + 1)].cooldown, 7);
                assert!(
                    !game
                        .levels
                        .parked_mut(source)
                        .unwrap()
                        .portal_states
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
                    game.portals.entities.entry(leaf).or_default().cooldown = 19;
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
                    assert_eq!(game.portals.entities[&leaf].cooldown, 19);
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
mod transfer_lifetime_tests {
    use super::*;
    use horizon_client::join_seq::Joined;
    use horizon_mod_runtime::attachments::{
        AttachmentLifetime, AttachmentType, Attachments, HasAttachmentLifetime, Holder,
        index::AttachmentIndex,
    };
    use std::sync::{Arc, Mutex};

    static VALUE: AttachmentType<i32> = AttachmentType {
        namespace: "test",
        name: "transfer",
        default: || 0,
        codec: None,
        copy_on_death: false,
        sync: false,
    };

    fn removal<T: Rideable + horizon_client::join_seq::Joined + HasAttachmentLifetime>(
        mut owner: T,
    ) {
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let mut map = Attachments::default();
        VALUE.set(&mut map, Holder::Entity(owner.id()), 17).unwrap();
        owner.attachment_lifetime().bind(&mut map, &index, 42u32);
        let mut list: horizon_client::join_seq::JoinList<T> = [owner].into_iter().collect();
        let id = list[0].id();
        let key = ("test".into(), "transfer".into());
        let retained = index.lock().unwrap().snapshot(&key);
        let moved = take_vehicle(&mut list, id, Vec3::ZERO, 0.0, Vec3::ZERO).unwrap();
        assert!(list.is_empty());
        assert!(index.lock().unwrap().snapshot(&key).is_empty());
        VALUE.set(&mut map, Holder::Entity(id), 18).unwrap();
        assert!(index.lock().unwrap().snapshot(&key).is_empty());
        assert_eq!(retained[0].entry.read(&VALUE), Ok(&17));
        drop(moved);
    }

    #[test]
    fn transfer_removal_retires_before_returning_the_vehicle() {
        removal(minecarts::Minecart::new(
            71,
            minecarts::CartKind::Rideable,
            Vec3::ZERO,
        ));
        removal(boats::Boat::new(72, Arc::from("oak"), Vec3::ZERO, 0.0));
    }

    #[test]
    #[ignore = "daily"]
    fn transfer_arrival_rebinds_only_bound_owners_with_the_same_id() {
        for kind in ["minecraft:minecart", "minecraft:oak_boat", "minecraft:pig"] {
            for bound in [true, false] {
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.tickets.update(None);
                    let target = game
                        .summon_with_nbt(kind, [0.5, 70.0, 0.5], "{}")
                        .unwrap()
                        .unwrap();
                    let id = match target {
                        super::super::commands::Target::Cart(id)
                        | super::super::commands::Target::Boat(id)
                        | super::super::commands::Target::Mob(id) => id,
                        _ => panic!("unexpected vehicle target"),
                    };
                    let old_join = match kind {
                        "minecraft:minecart" => game.carts[0].join_seq(),
                        "minecraft:oak_boat" => game.boats[0].join_seq(),
                        _ => game.mobs[0].join_seq(),
                    };
                    assert!(old_join.is_joined());
                    let uuid = game.uuid_for(id);
                    let source = game.dim;
                    let source_ref = game.entity(id).unwrap();
                    let source_index = game.attachment_indexes.entry(source).or_default().clone();
                    let mut map = Attachments::default();
                    VALUE.set(&mut map, Holder::Entity(id), 17).unwrap();
                    let old = if bound {
                        Some(map.bind_index(
                            &source_index,
                            mod_api::AttachmentHolder::Entity(source_ref),
                        ))
                    } else {
                        None
                    };
                    macro_rules! slot {
                        ($list:ident) => {
                            game.$list.update(0, |entity| {
                                if let Some(old) = &old {
                                    *entity.attachment_lifetime() =
                                        AttachmentLifetime::new(old.clone());
                                }
                            })
                        };
                    }
                    match kind {
                        "minecraft:minecart" => slot!(carts),
                        "minecraft:oak_boat" => slot!(boats),
                        _ => slot!(mobs),
                    }
                    let key = ("test".into(), "transfer".into());
                    let retained = source_index.lock().unwrap().snapshot(&key);
                    let mut stale_map = map.clone();
                    game.entity_attachments.insert(id, map);
                    game.enter_level(Dim::Nether).unwrap();
                    let destination_ref =
                        mod_api::EntityRef::new(game.level(game.dim.id()).unwrap().epoch(), id);
                    assert_eq!(source_ref, destination_ref);
                    game.arrive_vehicle(source, id, Vec3::ZERO, 0.0);
                    macro_rules! transferred {
                        ($list:ident) => {{
                            let parked = game.levels.parked_mut(source).unwrap();
                            assert!(
                                !parked
                                    .$list
                                    .iter()
                                    .any(|e| e.id == id || e.join_seq() == old_join)
                            );
                            let arrived = game.$list.iter().find(|e| e.id == id).unwrap();
                            assert!(arrived.join_seq().is_joined());
                            assert_ne!(arrived.join_seq(), old_join);
                            assert!(!game.$list.iter().any(|e| e.join_seq() == old_join));
                        }};
                    }
                    match kind {
                        "minecraft:minecart" => transferred!(carts),
                        "minecraft:oak_boat" => transferred!(boats),
                        _ => transferred!(mobs),
                    }
                    assert!(source_index.lock().unwrap().snapshot(&key).is_empty());
                    let destination_index =
                        game.attachment_indexes.entry(game.dim).or_default().clone();
                    let rows = destination_index.lock().unwrap().snapshot(&key);
                    assert_eq!(rows.len(), usize::from(bound));
                    if let Some(old) = old {
                        let current = match kind {
                            "minecraft:minecart" => game
                                .carts
                                .update(0, |e| e.attachment_lifetime().registration().unwrap()),
                            "minecraft:oak_boat" => game
                                .boats
                                .update(0, |e| e.attachment_lifetime().registration().unwrap()),
                            _ => game.mobs[0].attachment_lifetime.registration().unwrap(),
                        };
                        assert!(!old.same_registration(&current));
                        assert_eq!(
                            rows[0].holder,
                            mod_api::AttachmentHolder::Entity(destination_ref)
                        );
                        assert_eq!(rows[0].entry.read(&VALUE), Ok(&17));
                        assert!(!old.unregister());
                        drop(AttachmentLifetime::new(old));
                        VALUE.set(&mut stale_map, Holder::Entity(id), 99).unwrap();
                        assert_eq!(
                            destination_index.lock().unwrap().snapshot(&key)[0]
                                .entry
                                .read(&VALUE),
                            Ok(&17)
                        );
                        assert_eq!(retained[0].entry.read(&VALUE), Ok(&17));
                        for index in [&source_index, &destination_index] {
                            assert_eq!(index.lock().unwrap().validate_row(&retained[0]),
                                Err(horizon_mod_runtime::attachments::AttachmentRowError::StaleHolder));
                        }
                        assert_eq!(
                            destination_index.lock().unwrap().validate_row(&rows[0]),
                            Ok(())
                        );
                    }
                    assert_eq!(game.persist.uuids.get(&id), Some(&uuid));
                });
            }
        }
    }
}

#[cfg(test)]
pub(super) mod credits_respawn_tests {
    use crate::game::Game;
    use horizon_client::lan::{
        Joined, NetConfig, PlayerSender,
        guest::{Guest, SPECTATOR},
        hub::HubConfig,
    };
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{Arc, atomic::AtomicI32, mpsc};

    /// `ServerGamePacketListenerImpl.handleClientCommand(PERFORM_RESPAWN)` for a
    /// player who won the game: `restartClientLoadTimerAfterRespawn`, so the
    /// respawned player is not loaded (its actions wait, `isInvulnerableTo`
    /// spares it) until the client says so or 60 ticks pass.
    #[test]
    #[ignore = "daily"]
    fn the_credits_respawn_waits_for_the_client_to_load() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        let scratch = std::env::temp_dir().join(format!(
            "horizon-credits-respawn-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&scratch).unwrap();
        game.world_root = scratch.clone();
        game.level.world_spawn = Some([0, 100, 0]);
        game.lan_host(
            super::super::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "credits-respawn-test".into(), 2)
            },
            HubConfig {
                default_game_mode: 0,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: "minecraft:overworld".into(),
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let (tx, _rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 2,
                uuid: 330,
                name: "CreditsGuest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [0.5, 100.0, 0.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.saved = Some(horizon_core::nbt::Tag::compound([
            (
                "raid_omen_position",
                horizon_core::nbt::Tag::IntArray(vec![1, 64, 2]),
            ),
            (
                "NeoForgeData",
                horizon_core::nbt::Tag::compound([
                    ("outside", horizon_core::nbt::Tag::Int(1)),
                    (
                        "PlayerPersisted",
                        horizon_core::nbt::Tag::compound([(
                            "inside",
                            horizon_core::nbt::Tag::Int(2),
                        )]),
                    ),
                ]),
            ),
        ]));
        guest.placed = true;
        guest.won_game = true;
        guest.loaded = true;
        guest.loading = false;
        guest.load_timeout = 0;
        let mut host = game.lan.take().unwrap();
        host.hub.guests.push(guest);
        let play = host.play.entry(2).or_default();
        play.respawn_requested = true;
        play.cooldowns.add("minecraft:ender_pearl".into(), 20);
        assert!(host.hub.guests[0].client_loaded());

        game.lan = Some(host);
        game.handle_server_portal(2);
        let host = game.lan.take().unwrap();
        assert!(!host.hub.guests[0].won_game, "the credits are over");
        assert!(
            host.play[&2].cooldowns.is_empty(),
            "PlayerList.respawn's new player keeps no item cooldown"
        );
        let guest = &host.hub.guests[0];
        assert!(
            guest
                .saved
                .as_ref()
                .unwrap()
                .get("raid_omen_position")
                .is_none()
        );
        assert_eq!(guest.load_timeout, 60);
        assert!(guest.loading);
        assert!(!guest.client_loaded());
        assert_eq!(
            guest.saved.as_ref().and_then(|tag| tag.get("NeoForgeData")),
            Some(&horizon_core::nbt::Tag::compound([(
                "PlayerPersisted",
                horizon_core::nbt::Tag::compound([("inside", horizon_core::nbt::Tag::Int(2))]),
            )])),
            "the real first-End-exit path drops only data outside PlayerPersisted"
        );
        drop(host);
        drop(game);
        std::fs::remove_dir_all(scratch).unwrap();
    }

    /// The player's own point in the tests here: a respawn anchor in the Nether.
    const ANCHOR: [i32; 3] = [10, 100, 10];

    /// A server on a scratch world with one guest, placed in the Overworld,
    /// whose own point is a respawn anchor in the Nether.
    pub(crate) fn server_with_a_nether_anchor<'a>(
        resources: &'a mut Option<Arc<crate::game::Resources>>,
    ) -> (Game<'a>, std::path::PathBuf) {
        let mut game = crate::game::game_tests::tests::server_game(resources);
        let scratch = std::env::temp_dir().join(format!(
            "horizon-credits-anchor-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&scratch).unwrap();
        game.world_root = scratch.clone();
        // The world spawn a player without a point of its own comes back to.
        game.level.world_spawn = Some([0, 100, 0]);
        game.lan_host(
            super::super::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "credits-anchor-test".into(), 2)
            },
            HubConfig {
                default_game_mode: 0,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: "minecraft:overworld".into(),
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let (tx, _rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 2,
                uuid: 330,
                name: "CreditsGuest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [0.5, 100.0, 0.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        guest.loading = false;
        guest.load_timeout = 0;
        guest.respawn_elsewhere = Some(("minecraft:the_nether".into(), ANCHOR, 0.0, 0.0, false));
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        (game, scratch)
    }

    /// A player whose own point is a charged Nether anchor and who has seen the
    /// credits comes back at that anchor, in the Nether, and the anchor keeps
    /// its charge: `PlayerList.respawn(keepAllPlayerData = true)` resolves the
    /// point in the config's own level and does not use the block up
    /// (`ServerPlayer.findRespawnPositionAndUseSpawnBlock(false, ..)`).
    #[test]
    #[ignore = "daily"]
    fn the_credits_respawn_returns_to_a_nether_anchor_and_keeps_its_charge() {
        use horizon_client::chunk::Chunk;
        let mut resources = None;
        let (mut game, scratch) = server_with_a_nether_anchor(&mut resources);
        let host = game.lan.as_mut().unwrap();
        host.hub.update_guest(2, |g| g.won_game = true).unwrap();
        let play = host.play.entry(2).or_default();
        play.respawn_requested = true;

        game.handle_server_portal(2);
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0].dimension,
            "minecraft:the_nether",
            "the credits respawn goes to the config's level, not the Overworld's"
        );

        // The Nether loads around the anchor, which holds one charge.
        game.enter_level(super::Dim::Nether).unwrap();
        for x in -2..=2 {
            for z in -2..=2 {
                game.streaming
                    .insert_remote(&mut game.world, Chunk::empty(x, z));
            }
        }
        let charged = {
            let registry = game.pack.assets.registry;
            let id = registry.default_state("minecraft:respawn_anchor").unwrap();
            let mut value = registry.state(id).unwrap().clone();
            value.properties.insert("charges".into(), "1".into());
            registry.resolve(&value).unwrap()
        };
        game.world
            .set(ANCHOR[0], ANCHOR[1], ANCHOR[2], charged)
            .unwrap();
        game.tick_server_travel();

        // RespawnAnchorBlock.findStandUpPosition: the block's top is the only
        // spot with a floor under it here (`DismountHelper.findSafeDismountLocation`).
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(
            guest.position,
            [10.5, 101.0, 10.5],
            "the player stands on its anchor"
        );
        // PlayerList.respawn copies the point when its block resolved.
        assert_eq!(
            guest.respawn_elsewhere.as_ref().map(|r| r.1),
            Some(ANCHOR),
            "the point stays the player's own"
        );
        assert_eq!(
            game.world.block(ANCHOR[0], ANCHOR[1], ANCHOR[2]),
            charged,
            "the anchor keeps its charge"
        );
        assert!(!game.on_server_trip(2), "the trip has arrived");
        drop(game);
        std::fs::remove_dir_all(scratch).unwrap();
    }

    /// A spectator that right-clicks the exit portal in the End leaves for the
    /// level of its own point, not the Overworld: a spectator is a
    /// `ServerPlayer`, so `EndPortalBlock.getPortalDestination` resolves its
    /// point too (`findRespawnPositionAndUseSpawnBlock(false, ..)`).
    #[test]
    #[ignore = "daily"]
    fn a_spectator_leaves_the_end_for_its_nether_point() {
        use horizon_client::chunk::Chunk;
        let mut resources = None;
        let (mut game, scratch) = server_with_a_nether_anchor(&mut resources);
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.game_mode = SPECTATOR;
            g.seen_credits = true;
            g.dimension = "minecraft:the_end".into();
        });
        game.enter_level(super::Dim::End).unwrap();
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        let portal = [0, 100, 0];
        assert!(
            game.set_state_named(portal, "minecraft:end_portal", &[])
                .unwrap()
        );
        assert!(game.spectator_use_portal(2, 0, portal));
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0].dimension,
            "minecraft:the_nether",
            "a spectator's exit from the End goes to its point's level"
        );
        assert!(game.on_server_trip(2), "the player is on its way there");
        drop(game);
        std::fs::remove_dir_all(scratch).unwrap();
    }
}

#[path = "server_travel/spectators.rs"]
mod spectators;
pub(super) use spectators::{Along, CameraTravel};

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

#[path = "server_travel/pearl_owner.rs"]
pub(super) mod pearl_owner;

#[cfg(test)]
#[path = "server_travel/pearl_owner_tests.rs"]
mod pearl_owner_tests;

#[cfg(test)]
#[path = "server_travel/respawn_data_tests.rs"]
mod respawn_data_tests;

#[cfg(test)]
#[path = "server_travel/pose_tests.rs"]
mod pose_tests;
