//! The locator bar on this client (horizon_client::locator_bar): the
//! waypoints a server tracks for the player (`handleWaypoint`; on a served
//! world the host's own connection in lan/waypoints.rs), the experience
//! bar's priority after a change, and the dots drawn from the last frame's
//! camera.
use super::Game;
use horizon_client::{
    hud_layout::GuiDraw,
    locator_bar::{ClientWaypoints, View},
};
use horizon_protocol::packets::play::TrackedWaypoint;

/// `Player.getEyeHeight` while standing.
const PLAYER_EYES: f64 = 1.62;

fn uuid(ints: [i32; 4]) -> u128 {
    ints.iter()
        .fold(0u128, |acc, &i| acc << 32 | u128::from(i as u32))
}

/// An entity's position `alpha` of the way from `previous` to `position`
/// (its partial-tick interpolation, feet never eyes).
fn interpolated(position: [f64; 3], previous: [f64; 3], alpha: f64) -> [f64; 3] {
    std::array::from_fn(|i| previous[i] + (position[i] - previous[i]) * alpha)
}

/// The camera entity's locator identity: the spectated entity's UUID (when
/// the level knows it) and position, else the local player's own.
fn locator_camera_pick(
    own: (u128, [f64; 3]),
    spectated: Option<(Option<u128>, [f64; 3])>,
) -> (u128, [f64; 3]) {
    match spectated {
        Some((spectated_uuid, pos)) => (spectated_uuid.unwrap_or(own.0), pos),
        None => own,
    }
}

impl Game<'_> {
    /// `ClientPacketListener.handleWaypoint`.
    pub(super) fn handle_waypoint(&mut self, packet: &TrackedWaypoint) {
        self.waypoints.apply(packet);
    }
    /// A new connection or world starts with no waypoints.
    pub(super) fn clear_waypoints(&mut self) {
        self.waypoints = ClientWaypoints::default();
    }
    /// `ClientWaypointManager.hasWaypoints`: whether the locator bar tracks any waypoints.
    pub(in crate::game) fn has_waypoints(&self) -> bool {
        self.remote.as_ref().is_some_and(|r| r.has_level()) && self.waypoints.has_waypoints()
    }
    /// `LocalPlayer.setExperienceValues`: a change of progress shows the
    /// experience bar for 100 ticks, except the first one
    /// (`experienceDisplayStartTick` starts at `Integer.MIN_VALUE`).
    pub(super) fn track_experience_display(&mut self) {
        let progress = self.experience.progress;
        let (last, seen, _) = &mut self.experience_display;
        if progress != *last {
            *last = progress;
            if *seen {
                self.experience_display.2 = self.visual_ticks().max(1);
            } else {
                *seen = true;
            }
        }
        // EnchantmentScreen and AnvilScreen.containerTick keep it up.
        if self.station.as_ref().is_some_and(|s| {
            matches!(
                s.kind,
                super::stations::Kind::Enchanting | super::stations::Kind::Anvil
            )
        }) {
            self.experience_display.2 = self.visual_ticks().max(1);
        }
    }
    /// `Hud.willPrioritizeExperienceInfo`. A start of 0 is none: the stamps above are at least 1
    /// (a new world under `HORIZON_STILL` is still at tick 0).
    pub(super) fn experience_recent(&self) -> bool {
        let (_, _, start) = self.experience_display;
        start != 0 && start + 100 > self.visual_ticks()
    }
    /// The local player's UUID, as servers know it.
    pub(super) fn own_uuid(&self) -> u128 {
        match &self.remote {
            Some(r) => r.profile(),
            None => self.level.player_uuid.map_or(0, uuid),
        }
    }
    /// An entity's block position and (interpolated) eyes, by UUID:
    /// `TrackedWaypoint`'s `Level.getEntity(uuid)` — the local player, a
    /// remote player or any other tracked entity (a mob first, then the
    /// kinds a camera may hang on), a LAN guest, or a saved mob.
    fn waypoint_entity(&self, id: u128, alpha: f64) -> Option<([i32; 3], [f64; 3])> {
        let at = |p: [f64; 3], q: [f64; 3], eyes: f64| {
            let pos = interpolated(p, q, alpha);
            (p.map(|c| c.floor() as i32), [pos[0], pos[1] + eyes, pos[2]])
        };
        let v = |v: horizon_core::geometry::Vec3| [v.x, v.y, v.z];
        if id == self.own_uuid() {
            let p = self.player.as_ref()?;
            return Some(at(
                v(p.position),
                v(self.previous_position),
                f64::from(p.dimensions.eye_height),
            ));
        }
        if let Some(r) = &self.remote {
            let entity = r.player_entity(id).or_else(|| r.entity_id_by_uuid(id))?;
            if let Some(m) = self.mobs.iter().find(|m| m.id == entity) {
                return Some(at(v(m.position), v(m.previous), m.eye_height()));
            }
            let view = self.camera_entities().view(entity)?;
            return Some(at(
                view.position,
                view.previous,
                f64::from(view.eye_height),
            ));
        }
        if let Some(host) = &self.lan
            && let Some(g) = host.hub.guests.iter().find(|g| g.uuid == id && g.placed)
        {
            return Some(at(g.position, g.previous_position, PLAYER_EYES));
        }
        let (&entity, _) = self
            .persist
            .uuids
            .iter()
            .find(|(_, u)| uuid(**u) == id)?;
        if let Some(m) = self.mobs.iter().find(|m| m.id == entity) {
            return Some(at(v(m.position), v(m.previous), m.eye_height()));
        }
        let view = self.camera_entities().view(entity)?;
        Some(at(view.position, view.previous, f64::from(view.eye_height)))
    }
    /// A live entity's UUID by runtime id, as the level knows it: the spawn
    /// UUID or profile of a tracked entity on a remote client, the saved
    /// UUID on a hosted world.
    fn live_entity_uuid(&self, entity: u32) -> Option<u128> {
        if let Some(r) = &self.remote {
            return r.tracked_uuid(entity);
        }
        self.persist.uuids.get(&entity).map(|u| uuid(*u))
    }
    /// `Minecraft.getCameraEntity()` for the locator bar: the spectated
    /// entity's UUID and interpolated position while the camera hangs on
    /// another entity (`ClientboundSetCameraPacket`, or a hosted world's
    /// `/spectate` target, whose body the local player already rides), else
    /// the local player's own.
    fn locator_camera_identity(&self, alpha: f64, own_pos: [f64; 3]) -> (u128, [f64; 3]) {
        let own = (self.own_uuid(), own_pos);
        if let Some(id) = self.remote_camera_id() {
            let spectated = self.camera_entities().view(id).map(|view| {
                (
                    self.live_entity_uuid(id),
                    interpolated(view.position, view.previous, alpha),
                )
            });
            return locator_camera_pick(own, spectated);
        }
        use super::commands::Target;
        let Some(target) = self.cmds.camera else {
            return own;
        };
        let spectated_uuid = match target {
            Target::Guest(conn) => self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().find(|g| g.conn == conn))
                .map(|g| g.uuid),
            _ => self
                .network_entity_id(target)
                .and_then(|id| self.live_entity_uuid(id as u32)),
        };
        locator_camera_pick(own, Some((spectated_uuid, own_pos)))
    }
    /// `LocatorBar.extractRenderState` from the last frame's camera.
    pub(super) fn locator_bar_draws(&self, gui_width: i32, gui_height: i32) -> Vec<GuiDraw> {
        let (Some((camera_pos, yaw, pitch, fov)), Some(p)) = (self.locator_camera, &self.player)
        else {
            return Vec::new();
        };
        let alpha = self.clock.camera_fraction();
        // Camera.getViewRotationProjectionMatrix, through view space: the
        // depth along the look direction and the height on screen.
        let (sy, cy) = (
            f64::from(yaw.to_radians()).sin(),
            f64::from(yaw.to_radians()).cos(),
        );
        let (sp, cp) = (
            f64::from(pitch.to_radians()).sin(),
            f64::from(pitch.to_radians()).cos(),
        );
        let forward = [-sy * cp, -sp, cy * cp];
        let up = [-sy * sp, cp, cy * sp];
        let focal = 1.0 / f64::from((fov / 2.0).to_radians()).tan();
        let project = |o: [f64; 3]| {
            let dot = |a: [f64; 3]| a[0] * o[0] + a[1] * o[1] + a[2] * o[2];
            let depth = dot(forward);
            let y = dot(up) * focal / depth;
            // Points behind the camera land past the far plane (z > 1).
            [0.0, y, if depth < 0.0 { 2.0 } else { 0.5 }]
        };
        let entity = |id: u128| self.waypoint_entity(id, alpha);
        let (camera_uuid, camera_entity_pos) =
            self.locator_camera_identity(alpha, [p.position.x, p.position.y, p.position.z]);
        let view = View {
            gui_width,
            gui_height,
            camera_uuid,
            camera_entity_pos,
            camera_pos,
            yaw,
            pitch,
            fov,
            project: &project,
            entity: &entity,
            styles: &self.waypoint_styles,
            tick: self.visual_ticks(),
        };
        self.waypoints.draw(&view)
    }
}

#[cfg(test)]
mod tests {
    use super::{interpolated, locator_camera_pick};

    /// The spectated entity's interpolated feet position, independent of the
    /// local player's: halfway from the previous tick position to the new one.
    #[test]
    fn interpolation_runs_previous_to_position() {
        let (position, previous) = ([10.0, 66.0, 20.0], [0.0, 64.0, 0.0]);
        assert_eq!(interpolated(position, previous, 0.0), previous);
        assert_eq!(interpolated(position, previous, 0.5), [5.0, 65.0, 10.0]);
        assert_eq!(interpolated(position, previous, 1.0), position);
    }

    /// `Minecraft.getCameraEntity()`: while spectating, the spectated
    /// entity's UUID and position are the locator identity (its own dot
    /// hides); without a camera entity, the local player's are.
    #[test]
    fn a_spectated_camera_replaces_the_player_identity() {
        let own = (9, [0.5, 64.0, 0.5]);
        assert_eq!(locator_camera_pick(own, None), own);
        assert_eq!(
            locator_camera_pick(own, Some((Some(77), [0.5, 64.0, 100.5]))),
            (77, [0.5, 64.0, 100.5])
        );
        // An entity whose UUID the level cannot name still measures from
        // its own position; only the hiding identity falls back.
        assert_eq!(
            locator_camera_pick(own, Some((None, [0.5, 64.0, 100.5]))),
            (9, [0.5, 64.0, 100.5])
        );
    }
}
