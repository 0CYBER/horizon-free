//! `Entity.teleportSpectators`: the spectators watching through an entity
//! that changes level go through the same transition with it, then get their
//! own view back (`setCamera(null)`).

use super::super::nether_portal::Plan;
use super::{Dim, Game, TickCtx, Trip};
use horizon_core::geometry::Vec3;

/// Whom a spectator taken through a portal waits for: it lands where that
/// traveller lands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::game) enum With {
    /// The player of this connection, on its own trip.
    Player(u32),
    /// The entity of this UUID, waiting in `portals.arrivals` for its exit.
    Entity([i32; 4]),
    /// Where the traveller landed, and its yaw.
    Landed(Vec3, f32),
}

/// The portal a traveller took.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct Portal {
    pub leader: With,
    /// Through an End portal.
    pub end: bool,
    /// A Nether portal's plan (None through an End portal).
    pub plan: Option<Plan>,
}

/// The `TeleportTransition` an entity took into another level, as the
/// spectators watching through it take it.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct Along {
    pub to: Dim,
    /// Where the traveller was sent: a teleport's point, or the approximate
    /// exit while a portal's is still to be found. None: the portal plan's
    /// waiting point (`arrival_centre`), found in the destination.
    pub at: Option<[f64; 3]>,
    /// The rotation the transition sets. None keeps the spectator's own,
    /// which is the camera's (`absSnapTo` every tick).
    pub rotation: Option<[f32; 2]>,
    /// Through a portal: the spectators wait on their loading screen with the
    /// traveller and land where it lands.
    pub portal: Option<Portal>,
}

/// The spectators of entities that went through a portal, taken along in the
/// guests' tick of the level they left (`run_camera_travels`).
pub(in crate::game) struct CameraTravel {
    from: Dim,
    cameras: Vec<i32>,
    along: Along,
}

impl Game<'_> {
    /// `Entity.teleportSpectators` for the entity with network id `camera`,
    /// which left the level in place for `along.to`: every player in this
    /// level whose camera it is goes through the same transition
    /// (`ServerPlayer.teleport`, which takes that player's own spectators
    /// too), then its camera goes back to itself.
    pub(in crate::game) fn teleport_spectators(&mut self, camera: i32, along: &Along) {
        let source = self.dim;
        if along.to == source || self.cmds.guest_cameras.is_empty() {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        // List.copyOf(oldLevel.players()), whose camera is the traveller.
        let watching: Vec<(u32, i32)> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g))
            .filter(|g| {
                self.cmds
                    .guest_cameras
                    .get(&g.conn)
                    .is_some_and(|c| c.id == camera)
            })
            .map(|g| (g.conn, g.entity_id))
            .collect();
        for (conn, own) in watching {
            if self.teleport_spectator(conn, source, along, None) {
                self.teleport_spectators(own, along);
            }
        }
    }

    /// [`Self::teleport_spectators`] for each entity of a tree that left the
    /// level in place (a vehicle and its passengers).
    pub(in crate::game) fn teleport_spectators_of(&mut self, ids: &[u32], along: &Along) {
        for &id in ids {
            if let Ok(id) = i32::try_from(id) {
                self.teleport_spectators(id, along);
            }
        }
    }

    /// `ServerPlayer.setCamera` for an entity of a level that is not in place or not the guest's:
    /// the guest is teleported into `level` if it is elsewhere, then watches from there. False when
    /// both are in the level in place, or in a region's game, which holds one level.
    pub(in crate::game) fn spectate_across(&mut self, conn: u32, camera: i32, level: Dim) -> bool {
        if self.regions.link.is_some() || self.regions.worker {
            return false;
        }
        let Some((gi, source, own)) = self.lan.as_ref().and_then(|host| {
            let gi = host.hub.guests.iter().position(|g| g.conn == conn)?;
            let g = &host.hub.guests[gi];
            Some((gi, Dim::from_name(g.dimension), g.entity_id))
        }) else {
            return false;
        };
        let back = self.dim;
        if source == level && level == back {
            return false;
        }
        if let Err(e) = self.enter_level(level) {
            log::error!("could not open {}: {e}", level.id());
            return true;
        }
        if source == level {
            self.guest_set_camera(gi, Some(camera));
            if let Err(e) = self.enter_level(back) {
                log::error!("could not reopen {}: {e}", back.id());
            }
            return true;
        }
        let at = self.camera_state(camera).map(|(at, _)| at);
        if let Err(e) = self.enter_level(source) {
            log::error!("could not open {}: {e}", source.id());
        } else if at.is_some()
            && self.server_player_travel_allowed(conn, level, super::TravelCause::Teleport)
        {
            let along = Along {
                to: level,
                at,
                rotation: None,
                portal: None,
            };
            if self.teleport_spectator(conn, source, &along, Some(camera)) {
                self.teleport_spectators(own, &along);
            }
        }
        if let Err(e) = self.enter_level(back) {
            log::error!("could not reopen {}: {e}", back.id());
        }
        true
    }

    /// One spectator's `ServerPlayer.teleport(transition)` into `along.to`,
    /// then `setCamera(camera)` there (None: its own view). The level in place is `source` before
    /// and after. False when the spectator could not move.
    fn teleport_spectator(
        &mut self,
        conn: u32,
        source: Dim,
        along: &Along,
        camera: Option<i32>,
    ) -> bool {
        if let Err(e) = self.enter_level(along.to) {
            log::error!("could not open {}: {e}", along.to.id());
            let _ = self.enter_level(source);
            return false;
        }
        let portal = along.portal;
        let at = along.at.unwrap_or_else(|| {
            let centre = match portal.and_then(|p| p.plan) {
                Some(plan) if !plan.end => self.arrival_centre(&plan),
                Some(plan) => Vec3::new(
                    f64::from(plan.approximate.x) + 0.5,
                    f64::from(plan.approximate.y),
                    f64::from(plan.approximate.z) + 0.5,
                ),
                None => Vec3::ZERO,
            };
            [centre.x, centre.y, centre.z]
        });
        let Some(gi) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
        else {
            let _ = self.enter_level(source);
            return false;
        };
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        let (yaw, pitch, origin) = host.hub.guests.update(gi, |g| {
            let [yaw, pitch] = along.rotation.unwrap_or([g.yaw, g.pitch]);
            let yaw = if yaw.is_finite() { yaw } else { g.yaw };
            let pitch = if pitch.is_finite() { pitch } else { g.pitch };
            // A teleport's new body now; a portal's when it lands.
            if portal.is_none() {
                g.new_body(true);
            }
            (yaw, pitch, g.position)
        });
        let cooldown = host.play.get(&conn).map_or(0, |p| p.portal.cooldown);
        let defer = self.defers_command_tree();
        let ctx = server_ctx!(self);
        if let Some(host) = self.lan.as_mut() {
            host.hub.change_level_with(
                gi,
                at,
                yaw,
                Some(pitch),
                portal.is_some(),
                cooldown,
                &ctx,
                !defer,
            );
        }
        // A deferred tree: the permission nodes are asked with the spectator in the new level,
        // then its tree is sent.
        if defer {
            self.send_tree_with_fresh_nodes(conn);
        }
        self.bind_player_attachments(conn, false);
        self.as_guest(conn, |g| g.trigger_dimension(source, along.to, origin));
        self.server_trips.retain(|t| !t.is(conn));
        self.server_trips.push(Trip {
            conn,
            dim: along.to,
            source,
            target: Vec3::new(at[0], at[1], at[2]),
            end: portal.is_some_and(|p| p.end),
            plan: portal.and_then(|p| p.plan).filter(|p| !p.end),
            vehicle: None,
            gateway: None,
            respawn: None,
            consume: false,
            world_spawn: false,
            missing: None,
            finder: None,
            // A teleport puts the spectator where it goes at once; the client's moves are
            // ignored until the chunks there are in, as for the player's own command trip.
            placed: portal.is_none(),
            hold: portal.is_none(),
            left: Some(source),
            with: portal.map(|p| p.leader),
            origin,
            // Taken along by the entity it watched: it used no portal itself.
            cause: None,
            gateway_warned: false,
            past_failure: false,
        });
        self.guest_set_camera(gi, camera);
        if let Err(e) = self.enter_level(source) {
            log::error!("could not reopen {}: {e}", source.id());
        }
        true
    }

    /// The spectators of the entities that just went through a portal from
    /// `self.dim`: queued, as the portal is taken during the entities' tick,
    /// and taken along in the guests' tick that follows.
    pub(in crate::game) fn queue_portal_spectators(
        &mut self,
        travellers: &[u32],
        plan: Plan,
        uuid: Option<[i32; 4]>,
    ) {
        let Some(uuid) = uuid else {
            return;
        };
        let cameras: Vec<i32> = travellers
            .iter()
            .filter_map(|&id| i32::try_from(id).ok())
            .filter(|id| self.cmds.guest_cameras.values().any(|c| c.id == *id))
            .collect();
        if cameras.is_empty() {
            return;
        }
        self.cmds.camera_travels.push(CameraTravel {
            from: self.dim,
            cameras,
            along: Along {
                to: plan.dim,
                at: None,
                rotation: None,
                portal: Some(Portal {
                    leader: With::Entity(uuid),
                    end: plan.end,
                    plan: Some(plan),
                }),
            },
        });
    }

    /// The queued [`CameraTravel`]s out of the level in place. One from
    /// another level waits for that level's guests' tick while a guest still
    /// watches one of its entities.
    pub(in crate::game) fn run_camera_travels(&mut self) {
        if self.cmds.camera_travels.is_empty() {
            return;
        }
        let dim = self.dim;
        let (here, other): (Vec<_>, Vec<_>) = std::mem::take(&mut self.cmds.camera_travels)
            .into_iter()
            .partition(|t| t.from == dim);
        self.cmds.camera_travels = other
            .into_iter()
            .filter(|t| {
                self.cmds
                    .guest_cameras
                    .values()
                    .any(|c| t.cameras.contains(&c.id))
            })
            .collect();
        for travel in here {
            for &camera in &travel.cameras {
                self.teleport_spectators(camera, &travel.along);
            }
        }
    }

    /// The entity of this UUID found its exit: the spectators it took along
    /// land there.
    pub(in crate::game) fn spectators_landed(&mut self, uuid: [i32; 4], at: Vec3, yaw: f32) {
        for t in &mut self.server_trips {
            if t.with == Some(With::Entity(uuid)) {
                t.with = Some(With::Landed(at, yaw));
            }
        }
        // Spectators still queued for a level's guests' tick (the exit was already lit, so
        // the arrival landed first) take the landing with them when they go.
        for travel in &mut self.cmds.camera_travels {
            if let Some(portal) = &mut travel.along.portal
                && portal.leader == With::Entity(uuid)
            {
                portal.leader = With::Landed(at, yaw);
            }
        }
    }

    /// Whether a spectator taken along still waits for the traveller it
    /// watched to land.
    pub(super) fn spectator_waits(&self, trip: &Trip) -> bool {
        match trip.with {
            Some(With::Player(conn)) => self.server_trips.iter().any(|t| t.is(conn)),
            Some(With::Entity(uuid)) => self.arrival_can_land(uuid),
            _ => false,
        }
    }

    /// Where a spectator taken along lands, its yaw, and the pitch it takes: where the
    /// traveller landed, with its rotation (the spectator's was the camera's). One whose
    /// traveller is gone lands at the approximate exit, keeping `yaw` and its pitch.
    pub(super) fn spectator_landing(
        &self,
        with: With,
        target: Vec3,
        yaw: f32,
    ) -> (Vec3, f32, Option<f32>) {
        match with {
            With::Landed(at, turned) => (at, turned, None),
            With::Player(conn) => self
                .lan
                .as_ref()
                .and_then(|host| {
                    host.hub
                        .guests
                        .iter()
                        .find(|g| g.conn == conn && host.hub.here(g))
                })
                .map_or((target, yaw, None), |g| {
                    (
                        Vec3::new(g.position[0], g.position[1], g.position[2]),
                        g.yaw,
                        Some(g.pitch),
                    )
                }),
            With::Entity(_) => (target, yaw, None),
        }
    }
}
