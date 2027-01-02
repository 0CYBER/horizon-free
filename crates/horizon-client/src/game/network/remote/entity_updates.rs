//! An entity's data, motion, health, look and teleports from the server.

use super::*;

/// A dropped item spawned by `AddEntity` whose `ItemEntity.DATA_ITEM` stack
/// has not arrived yet: keeps its position, motion, and any `DATA_NO_GRAVITY`
/// flag received before the stack so the item inherits them on creation.
pub(in crate::game) struct PendingItem {
    pub(super) position: [f64; 3],
    pub(super) velocity: Vec3,
    pub(super) no_gravity: bool,
}

impl Game<'_> {
    pub(in crate::game) fn movement_trig(&self) -> horizon_world::view_direction::MovementTrig {
        self.player
            .as_ref()
            .map(|p| p.movement_trig)
            .unwrap_or_default()
    }

    pub(super) fn remote_item_data_body(
        &mut self,
        id: i32,
        stack: &Option<Stack>,
        no_gravity: Option<bool>,
    ) {
        let Some(stack) = self.to_stack(stack) else {
            return;
        };
        let pending = self
            .remote
            .as_mut()
            .and_then(|r| r.pending_items.remove(&id));
        if let Some(item) = self.dropped.iter_mut().find(|d| d.id == id as u32) {
            item.stack = stack;
            if let Some(no_gravity) = no_gravity {
                item.no_gravity = no_gravity;
            }
            return;
        }
        let Some(pending) = pending else {
            return;
        };
        let at = Vec3::new(
            pending.position[0],
            pending.position[1],
            pending.position[2],
        );
        // ItemEntity's constructor draws bobOffs from the item's own random.
        let mut random = horizon_client::mobs::entity_random(id as u32, at);
        let bob =
            super::super::item_entities::bob_offset(at, random.next_float(), self.clock.still());
        let mut item = ItemEntity {
            no_gravity: pending.no_gravity,
            random,
            ..ItemEntity::new(id as u32, stack, at, pending.velocity, bob)
        };
        if let Some(no_gravity) = no_gravity {
            item.no_gravity = no_gravity;
        }
        self.dropped.push(item);
    }
    /// `ClientPacketListener.handleAddEntityMotion`: `lerpMotion` of the entity's own motion plus
    /// `impulse`. An entity whose motion this client doesn't keep is left alone.
    pub(super) fn remote_add_motion(&mut self, id: i32, impulse: [f64; 3]) {
        let n = id as u32;
        let current = if let Some(m) = self.remote_mob_slot(id).map(|i| &self.mobs[i]) {
            m.velocity
        } else if let Some(d) = self.dropped.iter().find(|d| d.id == n) {
            d.velocity
        } else if let Some(f) = self.falling.iter().rev().find(|f| f.id == n) {
            f.velocity
        } else if let Some(t) = self.tnts.iter().rev().find(|t| t.id == n) {
            t.velocity
        } else if let Some(o) = self.orbs.iter().find(|o| o.id == n) {
            o.velocity
        } else if let Some(c) = self.carts.iter().find(|c| c.id == n) {
            c.velocity
        } else if let Some(b) = self.boats.iter().find(|b| b.id == n) {
            b.velocity
        } else if let Some(p) = self.creatures.projectiles.iter().find(|p| p.id == n) {
            p.velocity
        } else if let Some(t) = self.tridents.iter().find(|t| t.id == n) {
            t.velocity
        } else if let Some(r) = self.rockets.iter().find(|r| r.id == n) {
            r.velocity
        } else {
            return;
        };
        let v = Vec3::new(
            current.x + impulse[0],
            current.y + impulse[1],
            current.z + impulse[2],
        );
        self.remote_motion_body(id, [v.x, v.y, v.z]);
    }
    /// `Entity.lerpMotion` (and `recreateFromPacket`'s motion) for the
    /// entities whose own tick moves them on a client: dropped items, experience
    /// orbs, falling blocks and primed TNT.
    pub(super) fn remote_motion_body(&mut self, id: i32, velocity: [f64; 3]) {
        self.remote_dragon_motion(id, velocity);
        let v = Vec3::new(velocity[0], velocity[1], velocity[2]);
        // An item, falling block, primed TNT or experience orb goes straight
        // to its own indexed list (#13007); a miss falls through to the
        // searches below, as before.
        match self.tracked_entity_kind(id) {
            TrackedKind::Item => {
                if let Some(i) = self.dropped_index.find(&self.dropped, |d| d.id, id as u32) {
                    self.dropped.update(i, |d| d.velocity = v);
                    return;
                }
            }
            TrackedKind::FallingBlock => {
                if let Some(i) = self.falling_index.find(&self.falling, |f| f.id, id as u32) {
                    self.falling.update(i, |f| f.velocity = v);
                    return;
                }
            }
            TrackedKind::Tnt => {
                if let Some(i) = self.tnt_index.find(&self.tnts, |t| t.id, id as u32) {
                    self.tnts.update(i, |t| t.velocity = v);
                    return;
                }
            }
            TrackedKind::ExperienceOrb => {
                if let Some(i) = self.orb_index.find(&self.orbs, |o| o.id, id as u32) {
                    self.orbs.update(i, |o| o.velocity = v);
                    return;
                }
            }
            TrackedKind::Discarded => return,
            TrackedKind::Other => {}
        }
        // `falling` and `tnts` are searched from the back: AddEntity calls this right after
        // appending the block or TNT, so a spawn doesn't walk the whole list.
        if let Some(i) = self.remote_mob_slot(id) {
            let m = &mut self.mobs[i];
            // Squid.aiStep derives its body pitch and roll from network motion.
            m.velocity = v;
        } else if let Some(d) = self.dropped.iter_mut().find(|d| d.id == id as u32) {
            d.velocity = v;
        } else if let Some(i) = self.falling.iter().rposition(|f| f.id == id as u32) {
            self.falling.update(i, |f| f.velocity = v);
        } else if let Some(t) = self.tnts.iter_mut().rev().find(|t| t.id == id as u32) {
            t.velocity = v;
        } else if let Some(o) = self.orbs.iter_mut().find(|o| o.id == id as u32) {
            o.velocity = v;
        } else if let Some(row) = self
            .resident_entities
            .general
            .rows
            .iter_mut()
            .rev()
            .find(|row| row.id == id as u32)
        {
            row.velocity = v;
        } else if let Some(i) = self.carts.iter().position(|c| c.id == id as u32) {
            self.carts.update(i, |c| c.velocity = v);
        } else if let Some(i) = self.boats.iter().position(|b| b.id == id as u32) {
            self.boats.update(i, |b| b.velocity = v);
        } else if let Some(i) = self
            .creatures
            .projectiles
            .iter()
            .position(|p| p.id == id as u32)
        {
            self.creatures.projectiles.update(i, |p| {
                p.velocity = v;
                // AbstractArrow.lerpMotion: the stuck timer restarts, and an
                // arrow the server set moving leaves the block it was stuck in.
                if let Some(st) = p.arrow.as_mut() {
                    st.life = 0;
                    if st.in_ground && v.length_squared() > 0.0 {
                        st.in_ground = false;
                        p.stuck = false;
                    }
                }
            });
        } else if let Some(t) = self.tridents.iter_mut().find(|t| t.id == id as u32) {
            t.velocity = v;
            // AbstractArrow.lerpMotion (ThrownTrident keeps it): `life`
            // restarts, and a trident set moving leaves its block.
            t.in_ground_time = 0;
            if t.in_ground && v.length_squared() > 0.0 {
                t.in_ground = false;
            }
        } else if let Some(r) = self.rockets.iter_mut().find(|r| r.id == id as u32) {
            r.velocity = v;
        } else if self.remote_hook_motion(id as u32, v) {
        } else if let Some(p) = self
            .remote
            .as_mut()
            .and_then(|r| r.pending_items.get_mut(&id))
        {
            p.velocity = v;
        } else if self
            .remote
            .as_mut()
            .is_some_and(|r| r.general_entities.set_motion(id, velocity))
        {
        } else if !self.potions.remote_thrown_motion(id as u32, v) {
            self.end.remote_eye_motion(id as u32, velocity);
        }
    }
    pub(super) fn apply_remote_health_body(&mut self) {
        let Some((health, food, saturation)) = self.remote.as_ref().map(|r| r.health) else {
            return;
        };
        if let Some(p) = self.player.as_mut() {
            if (p.health.health() - health).abs() > f32::EPSILON {
                let _ = p.set_health(health.max(0.0), false);
            }
            p.health.food.food = food;
            p.health.food.saturation = saturation;
        }
    }
    /// `ServerPlayer.dismountTo` lands a rider at the ghast's own (x, maxY, z)
    /// (`HappyGhast.getDismountLocationForPassenger`). A vanilla client
    /// simulates the ghast it rides, so its copy is where the server has it;
    /// this window's copy trails the server's by the stepped interpolation and
    /// would rise into the rider's feet, which lets the rider fall through.
    /// Put the copy under the landing spot.
    pub(super) fn place_ghast_under_body(&mut self, id: u32, spot: Vec3) {
        let Some(m) = self
            .mobs
            .iter_mut()
            .find(|m| m.id == id && m.species() == horizon_client::mobs::Species::HappyGhast)
        else {
            return;
        };
        let at = Vec3::new(spot.x, spot.y - f64::from(m.height()), spot.z);
        // Only a teleport that is that dismount: right above the ghast.
        if (at.x - m.position.x).powi(2) + (at.z - m.position.z).powi(2) > 25.0
            || (at.y - m.position.y).abs() > 5.0
        {
            return;
        }
        m.position = at;
        m.previous = at;
        if let Some(handler) = self
            .remote
            .as_mut()
            .and_then(|r| r.stepped.get_mut(&(id as i32)))
        {
            handler.cancel();
        }
    }
    /// `ClientPacketListener.handleLookAt`: `Entity.lookAt` from this
    /// player's feet or eyes, towards the packet's entity (its feet or eyes)
    /// when this client tracks it, else towards the packet's point.
    pub(super) fn remote_look_at_body(&mut self, p: &play::PlayerLookAt) {
        // `EntityAnchorArgument.Anchor`: 0 feet, 1 eyes.
        const EYES: i32 = 1;
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let mut from = [player.position.x, player.position.y, player.position.z];
        if p.from == EYES {
            from[1] += f64::from(player.dimensions.eye_height);
        }
        // `ClientboundPlayerLookAtPacket.getPosition`: the named entity's
        // live anchor (`Anchor.apply`) while this client tracks it — a mob,
        // boat, cart, display, item or any other kind — else the point the
        // packet carries.
        let to = p
            .entity
            .as_ref()
            .and_then(|e| {
                if let Some(view) = self.camera_entities().view(e.id as u32) {
                    let y = if e.anchor == EYES {
                        view.position[1] + f64::from(view.eye_height)
                    } else {
                        view.position[1]
                    };
                    return Some([view.position[0], y, view.position[2]]);
                }
                // A thrown eye of ender flies in `end.eyes`, outside the
                // camera view, but it is a tracked entity all the same:
                // its live anchor (feet, or eyes at `EntityType.EYE_OF_ENDER`'s
                // default eye height, 0.85 of its 0.25 height) applies too.
                let (_, at) = self
                    .end
                    .eye_positions()
                    .find(|(id, _)| *id == e.id as u32 && *id != 0)?;
                let y = if e.anchor == EYES {
                    at[1] + 0.2125
                } else {
                    at[1]
                };
                Some([at[0], y, at[2]])
            })
            .unwrap_or(p.target);
        let (yaw, pitch) = look_at_rotation(from, to);
        self.yaw = yaw;
        self.pitch = pitch;
        // `Entity.lookAt`: `yHeadRot` and `yRotO` take the new yaw with
        // `yRot`, and `xRotO` the new pitch with `xRot`, so the model's
        // head and the held lead's old look snap instead of easing.
        self.rope_rot_old = (yaw, pitch);
        if let Some(m) = self.player_model.as_mut() {
            m.previous_yaw = yaw;
            m.yaw = yaw;
            m.head_yaw = yaw;
            m.previous_head_pitch = pitch;
            m.head_pitch = pitch;
        }
    }

    /// Forgets the server's position of before a client mod's unsent move: the server has
    /// placed the player another way since.
    pub(in crate::game) fn drop_local_position_base(&mut self) {
        if let Some(r) = self.remote.as_mut() {
            r.local_position_base = None;
        }
    }

    /// ClientPacketListener.handleMovePlayer.
    pub(super) fn remote_teleport_body(&mut self, p: &play::PlayerPosition) -> Result<()> {
        use play::relative as rel;
        let (had_player, current) = self
            .player
            .as_ref()
            .map(|pl| (true, pl.position))
            .unwrap_or((false, Vec3::ZERO));
        // A client mod moved the player ahead of the server (`set_local_player_position`) and
        // the server has not heard of it: its relative axes count from where it has the
        // player, not from the prediction, or the move would be applied twice.
        let pending_base = self
            .remote
            .as_mut()
            .and_then(|r| r.local_position_base.take())
            .filter(|_| had_player);
        let base = pending_base.unwrap_or(current);
        let velocity = self
            .player
            .as_ref()
            .map(|pl| pl.velocity)
            .unwrap_or(Vec3::ZERO);
        let pick = |bit: i32, base: f64, v: f64| if p.relatives & bit != 0 { base + v } else { v };
        let position = Vec3::new(
            pick(rel::X, base.x, p.position[0]),
            pick(rel::Y, base.y, p.position[1]),
            pick(rel::Z, base.z, p.position[2]),
        );
        let yaw = if p.relatives & rel::Y_ROT != 0 {
            self.yaw + p.yaw
        } else {
            p.yaw
        };
        let relative_pitch = p.relatives & rel::X_ROT != 0;
        let pitch = position_packet_pitch(self.pitch, p.pitch, relative_pitch);
        let delta = horizon_client::player_sync::teleport_velocity(
            velocity,
            (self.yaw, self.pitch),
            (yaw, pitch),
            p,
        );
        // BlockStatePredictionHandler.onTeleport: a prior prediction keeps its block, not its remembered player position.
        if let Some(r) = self.remote.as_mut() {
            r.last_teleport_sequence = r.sequence;
        }
        // The server's answer to a passage crossed (`cross_passage`), or any other.
        self.passages.crossing = None;
        // handleMovePlayer: a passenger keeps its own position and look (its vehicle
        // carries it), so a vehicle a datapack teleports every tick doesn't snap the
        // rider's view; the teleport is still accepted, with where the player is.
        if self.riding.is_some()
            && let Some(player) = self.player.as_ref()
        {
            let at = player.position;
            self.send(S::AcceptTeleportation(play::AcceptTeleportation {
                id: p.teleport,
                x: at.x,
                y: at.y,
                z: at.z,
                yaw: self.yaw,
                pitch: self.pitch,
            }));
            self.stop_remote_mining();
            self.mining = None;
            return Ok(());
        }
        match self.player.as_mut() {
            Some(player) => {
                player.position = position;
                player.velocity = delta;
            }
            None => {
                let mut player = PlayerMotion::new(self.motion, position)?;
                if let Some(remote) = &self.remote {
                    player.movement_trig =
                        horizon_client::motion::movement_trig(remote.session.server_version());
                }
                // The id the server gave, for the hooks the motion fires.
                player.entity_id = self.own_entity_id();
                // Player.tick derives noPhysics from the current game mode.
                player.spectator = self.spectator();
                player.velocity = delta;
                self.take_carried_attributes(&mut player)?;
                self.hook.discard();
                self.player_state.attachments.retire();
                self.resident_entities.local_player.renew();
                self.player = Some(player);
                self.bind_local_player_residency();
                self.input_player_replaced();
                self.sway = Default::default();
                self.eye = 1.62;
                self.previous_eye = 1.62;
                self.clock.reset();
                self.apply_remote_health();
                self.apply_remote_abilities();
            }
        }
        entity_section_steps::player_teleport(self, had_player, current, position);
        // setValuesFromPositionPacket: setOldPosAndRot puts the old position
        // through the same relative rules, so a relative axis keeps the
        // movement this tick made and an absolute one snaps to the target.
        if !self.replay.playing() {
            self.previous_position = if had_player {
                // After a client mod's move the old position is the one the server has too.
                let old = pending_base.unwrap_or(self.previous_position);
                Vec3::new(
                    pick(rel::X, old.x, p.position[0]),
                    pick(rel::Y, old.y, p.position[1]),
                    pick(rel::Z, old.z, p.position[2]),
                )
            } else {
                position
            };
        }
        self.yaw = yaw;
        self.pitch = pitch;
        // setValuesFromPositionPacket: setOldPosAndRot gives yRotO/xRotO the
        // same change, so a relative axis keeps the model's ease and an
        // absolute one snaps it. Head yaw is not written here (vanilla sets
        // `yHeadRot` only in `Player.aiStep`), so it eases in the next tick.
        let relative_yaw = p.relatives & rel::Y_ROT != 0;
        if let Some(m) = self.player_model.as_mut() {
            m.previous_yaw = if relative_yaw {
                m.previous_yaw + p.yaw
            } else {
                yaw
            };
            m.yaw = yaw;
            m.previous_head_pitch =
                position_packet_pitch(m.previous_head_pitch, p.pitch, relative_pitch);
            m.head_pitch = pitch;
        }
        if let Some(id) = self.remote.as_mut().and_then(|r| r.ghast_dismount.take()) {
            self.place_ghast_under(id, position);
        }
        // handleMovePlayer does not change LocalPlayer.sendPosition's baseline:
        // the next tick must still report the corrected state.
        self.send(S::AcceptTeleportation(play::AcceptTeleportation {
            id: p.teleport,
            x: position.x,
            y: position.y,
            z: position.z,
            yaw,
            pitch,
        }));
        // Then MultiPlayerGameMode.stopDestroyBlock: a dig the teleport (an
        // anticheat's setback, a /tp) interrupts is aborted on the wire, and the
        // attack strength starts again.
        self.stop_remote_mining();
        self.mining = None;
        Ok(())
    }
}
