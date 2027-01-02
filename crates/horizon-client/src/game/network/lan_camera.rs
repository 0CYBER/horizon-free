//! A spectating guest's camera (`ServerPlayer.camera`): chosen by a click
//! (`handleSpectatorAction`) or `/spectate`, followed every tick, dropped
//! when the entity dies, the player sneaks, is teleported or leaves
//! spectator mode.
use super::{Game, commands::Target};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::packets::play::{self, Clientbound as C};

/// Where a camera entity is, which way it looks and its box.
pub(super) struct CameraExtra {
    pub position: [f64; 3],
    pub rotation: [f32; 2],
    pub bounds: Aabb,
}

/// `ServerPlayer.camera` of one guest other than itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GuestCamera {
    /// The camera entity's network id.
    pub id: i32,
    /// The guest's teleport counter once the view moved to the camera: a
    /// later teleport is `teleportTo(.., resetCamera = true)`.
    teleports: i32,
}

/// Whether `ServerPlayer.tick` hands the view back to the player: the
/// camera is gone (`!isAlive`), the player wants to stop riding (sneaks),
/// left spectator mode (`setGameMode`) or was teleported (`resetCamera`).
fn camera_ends(alive: bool, sneaking: bool, spectator: bool, teleported: bool) -> bool {
    !alive || sneaking || !spectator || teleported
}

impl Game<'_> {
    /// `ServerPlayer.isAlive` of the camera, with where it is and how it
    /// looks (`absSnapTo`'s arguments): a player, the host or any other
    /// entity of the level, by network id.
    pub(super) fn camera_state(&self, id: i32) -> Option<([f64; 3], [f32; 2])> {
        let host = self.lan.as_ref()?;
        if let Some(g) = host
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id == id && host.hub.here(g))
        {
            return (!g.dead).then_some((g.position, [g.yaw, g.pitch]));
        }
        if let Some(special) = self.camera_extra(id) {
            return Some((special.position, special.rotation));
        }
        let t = self.level_entity(id)?;
        if let Target::Mob(m) = t
            && !self.mobs.iter().any(|x| x.id == m && x.alive())
        {
            return None;
        }
        Some((self.target_position(t)?, self.target_rotation(t)))
    }

    /// The camera targets `Target` does not name: primed TNT and falling
    /// blocks (`isPickable` is `!isRemoved`) and `EnderDragonPart`s
    /// (`ServerLevel.getEntityOrPart`; `isPickable` is `true`, and a part
    /// never turns).
    pub(super) fn camera_extra(&self, id: i32) -> Option<CameraExtra> {
        let id = u32::try_from(id).ok().filter(|&id| id != 0)?;
        let at = |v: Vec3| [v.x, v.y, v.z];
        if let Some(t) = self.tnts.iter().find(|t| t.id == id) {
            return Some(CameraExtra {
                position: at(t.position),
                rotation: [0.0; 2],
                bounds: t.bounds(),
            });
        }
        if let Some(f) = self.falling.iter().find(|f| f.id == id) {
            // EntityType.FALLING_BLOCK: 0.98 x 0.98.
            let h = 0.49;
            return Some(CameraExtra {
                position: at(f.position),
                rotation: [0.0; 2],
                bounds: Aabb::new(
                    Vec3::new(f.position.x - h, f.position.y, f.position.z - h),
                    Vec3::new(f.position.x + h, f.position.y + 0.98, f.position.z + h),
                ),
            });
        }
        let (position, bounds) = self.dragon_part(id)?;
        Some(CameraExtra {
            position: at(position),
            rotation: [0.0; 2],
            bounds,
        })
    }

    /// `Entity.isPickable` of the entity with that id.
    fn camera_pickable(&self, id: i32) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        // Player.isPickable: not a spectator.
        if let Some(g) = host.hub.guests.iter().find(|g| g.entity_id == id) {
            return !g.spectator() && !g.dead;
        }
        if self.camera_extra(id).is_some() {
            return true;
        }
        match self.level_entity(id) {
            // Projectile.isPickable: a redirectable projectile
            // (`#minecraft:redirectable_projectile`) that is not stuck in the
            // ground (`AbstractArrow.isPickable`), or a shulker bullet, whose
            // `isPickable` is `true`: `attackable_projectile`, as a blow asks.
            Some(Target::Projectile(pid)) => self
                .creatures
                .projectiles
                .iter()
                .any(|p| p.id == pid && self.attackable_projectile(p)),
            // LivingEntity: not removed. ArmorStand: not a marker.
            Some(Target::Mob(_)) => self.camera_state(id).is_some(),
            Some(Target::Stand(s)) => self.armor_stands.iter().any(|a| a.id == s && !a.marker),
            // BlockAttachedEntity, minecarts, boats, end crystals.
            Some(Target::Frame(_) | Target::Painting(_) | Target::Boat(_) | Target::Cart(_))
            | Some(Target::Crystal(_)) => true,
            // Interaction.
            Some(t @ Target::Other(_)) => self.target_type(t) == "minecraft:interaction",
            _ => false,
        }
    }

    /// `ServerGamePacketListenerImpl.handleSpectatorAction`.
    pub(super) fn guest_spectator_action(&mut self, gi: usize, target: Option<i32>) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let g = &host.hub.guests[gi];
        if !g.loaded || !g.spectator() {
            return;
        }
        let conn = g.conn;
        let Some(id) = target else {
            return;
        };
        let Some(bounds) = self
            .guest_target_box(gi, id)
            .or_else(|| self.camera_extra(id).map(|e| e.bounds))
        else {
            return;
        };
        let Some((at, _)) = self.camera_state(id) else {
            return;
        };
        let block = at.map(|v| v.floor() as i32);
        if !self
            .border
            .contains(f64::from(block[0]), f64::from(block[2]))
        {
            return;
        }
        let in_range = self.as_guest(conn, |g| g.within_entity_interaction_range(&bounds, 3.0));
        if in_range != Some(true) {
            return;
        }
        if self.camera_pickable(id) {
            self.guest_set_camera(gi, Some(id));
        }
    }

    /// `ServerPlayer.setCamera`: the view moves to the new camera, which
    /// the client is told, or back to the player (`None`).
    pub(super) fn guest_set_camera(&mut self, gi: usize, camera: Option<i32>) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let guest = &host.hub.guests[gi];
        let (conn, own, uuid, name) = (guest.conn, guest.entity_id, guest.uuid, guest.name.clone());
        let previous = self.cmds.guest_cameras.get(&conn).map(|c| c.id);
        let camera = camera.filter(|id| *id != own);
        if self.cmds.guest_cameras.get(&conn).map(|c| c.id) == camera {
            return;
        }
        // A target with no state (gone, dead, in another level) is no camera: nothing changes
        // and nobody is told.
        let at = match camera {
            Some(id) => match self.camera_state(id) {
                Some((position, _)) => Some(position),
                None => return,
            },
            None => Some(host.hub.guests[gi].position),
        };
        match camera {
            Some(id) => {
                self.cmds
                    .guest_cameras
                    .insert(conn, GuestCamera { id, teleports: 0 });
            }
            None => {
                self.cmds.guest_cameras.remove(&conn);
            }
        }
        // ServerPlayer.broadcastToPlayer: a spectator with a camera is shown to nobody.
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        {
            let value = camera.is_some();
            // The camera a mod set is replaced or ended here, so a disguise change later does not
            // put the view back on it (`camera_target` is what the hub's repair restores).
            host.hub.guests.update(gi, |guest| {
                guest.watching = value;
                guest.camera_target = None;
            });
        }
        // teleportTo(level, camera.x, y, z): same look.
        host.hub.teleport(gi, at);
        // `setCamera` moves the tickets at once: to the camera, or back to the player.
        host.hub.guests.update(gi, |guest| guest.release_tickets());
        host.hub.send_to(
            conn,
            &C::SetCamera(play::SetCamera {
                camera_id: camera.unwrap_or(own),
            }),
        );
        let teleports = host.hub.guests[gi].teleport_counter;
        if let Some(c) = self.cmds.guest_cameras.get_mut(&conn) {
            c.teleports = teleports;
        }
        if let Some(entity_id) = camera {
            self.native_player_start_spectating_entity(uuid, &name, entity_id);
        }
        if camera.is_none()
            && let Some(entity_id) = previous
        {
            self.native_player_stop_spectating_entity(uuid, &name, entity_id);
        }
    }

    /// The camera part of `ServerPlayer.tick` for every guest in the level in
    /// place, after the `/spectate` requests commands queued and the
    /// spectators the entities that went through a portal take along.
    pub(super) fn tick_guest_cameras(&mut self) {
        for (conn, camera) in std::mem::take(&mut self.cmds.camera_requests) {
            if let Some((id, level)) = camera
                && self.spectate_across(conn, id, level)
            {
                continue;
            }
            if let Some(gi) = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
            {
                self.guest_set_camera(gi, camera.map(|(id, _)| id));
            }
        }
        self.run_camera_travels();
        let cameras: Vec<(u32, GuestCamera)> = self
            .cmds
            .guest_cameras
            .iter()
            .map(|(c, v)| (*c, *v))
            .collect();
        for (conn, camera) in cameras {
            if self.player_tick_canceled(conn) {
                continue;
            }
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
                self.cmds.guest_cameras.remove(&conn);
                continue;
            };
            let g = &host.hub.guests[gi];
            // ServerPlayer.tick runs in the player's own level: a spectator elsewhere
            // watches an entity that is not in this one.
            if !host.hub.here(g) {
                continue;
            }
            let state = self.camera_state(camera.id);
            if camera_ends(
                state.is_some(),
                g.sneaking,
                g.spectator(),
                g.teleport_counter != camera.teleports,
            ) {
                self.guest_set_camera(gi, None);
            } else if let Some((at, [yaw, pitch])) = state {
                // absSnapTo; the level's chunk source follows the player.
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.guests.update(gi, |g| {
                    g.position = at;
                    (g.yaw, g.pitch) = (yaw, pitch);
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::camera_ends;

    /// `Projectile.isPickable` for a spectator's camera: a flying wind
    /// charge (in `#minecraft:redirectable_projectile`) may be watched, a
    /// stuck one may not (`AbstractArrow.isPickable` asks `!isInGround`).
    #[test]
    #[ignore = "daily"]
    fn a_stuck_redirectable_projectile_is_no_spectator_camera() {
        use crate::game::game_tests::tests::server_game;
        use horizon_client::lan::{NetConfig, hub::HubConfig};
        use horizon_core::position::ChunkPos;
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        game.lan_host(
            crate::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "camera-test".into(), 2)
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
        let before = game.next_entity;
        assert!(game.run_command("summon wind_charge 0.5 200.5 0.5 {NoGravity:1b}"));
        game.lan_assign_ids();
        assert!(game.next_entity > before, "the charge joined the level");
        let id = game.next_entity as i32;
        assert!(game.camera_pickable(id), "a flying wind charge is a camera");
        let i = game
            .creatures
            .projectiles
            .iter()
            .position(|p| p.id as i32 == id)
            .expect("the summoned charge");
        game.creatures.projectiles.update(i, |p| p.stuck = true);
        assert!(
            !game.camera_pickable(id),
            "a stuck wind charge is no spectator camera"
        );
    }

    /// A living camera is followed until the player sneaks, leaves
    /// spectator mode or is teleported; a dead one ends it at once.
    #[test]
    fn camera_ends_like_server_player_tick() {
        assert!(!camera_ends(true, false, true, false));
        assert!(camera_ends(false, false, true, false));
        assert!(camera_ends(true, true, true, false));
        assert!(camera_ends(true, false, false, false));
        assert!(camera_ends(true, false, true, true));
    }
}
