// Included in commands/mod.rs to preserve its existing module scope.

impl Game<'_> {
    /// `Entity.teleportTo(level, x, y, z, relatives, yRot, xRot, ...)`, as
    /// `/tp` and `/spreadplayers` call it: its transition has no motion and no
    /// relative delta, so `teleportSetPosition` leaves the moving entity still.
    /// (An end gateway's or a vehicle's transition carries its motion.)
    pub(super) fn teleport_stops(&mut self, t: Target) {
        let _ = self.in_target_level(t, |g| {
            target_entity_mut!(g, t, e => *e.velocity_mut() = Vec3::ZERO);
            // The dragon's flight builds on the motion it carries.
            if let Target::Dragon(id) = t
                && let Some(d) = g.dragon.get_mut(id)
            {
                d.teleport_motion([false; 3]);
            }
        });
    }
    /// `TeleportCommand.performTeleport` after a successful `teleportTo` in
    /// the target's own level: unless it is a fall-flying living entity, its
    /// vertical motion is zeroed and it is on the ground; a mob's navigation
    /// stops (`PathfinderMob`; the others hold no path). The players' own
    /// ground is their clients'.
    fn tp_lands(&mut self, t: Target) {
        // Player placement already handles motion and fall-flying ground state.
        if matches!(t, Target::Player | Target::Guest(_)) {
            return;
        }
        let _ = self.in_target_level(t, |g| {
            if let Target::Mob(id) = t
                && let Some(m) = g.mobs.iter_mut().find(|m| m.id == id)
            {
                m.nav_stop();
                if m.extra.fall_flying {
                    return;
                }
            }
            target_entity_mut!(g, t, e => {
                e.velocity_mut().y = 0.0;
                e.set_ground_with_support(&mut horizon_client::collisions::SceneCollisions {
                    world: &g.world,
                    binding: g.collision,
                    subject: None,
                }, true);
            });
            // `Entity.setOnGround` runs `checkSupportingBlock(onGround, null)`
            // before it returns, so a mob's supporting block is settled at its
            // new feet this tick (a piston's carry reads it), not left as the
            // one under where it stood before the teleport — with vanilla's
            // retain rule for the null movement: a miss stores the empty
            // result only when `onGroundNoBlocks` was already set, and keeps
            // the previous block (setting the flag) on a first miss. The trait
            // write above carries no world, so the refresh is done here, its
            // only caller.
            if let Target::Mob(id) = t
                && let Some((area, from)) = g
                    .mobs
                    .iter()
                    .find(|m| m.id == id)
                    .and_then(|m| m.supporting_query())
            {
                let found = g
                    .mob_world_base_without_teams(&[])
                    .supporting_block(area, from);
                if let Some(m) = g.mobs.iter_mut().find(|m| m.id == id) {
                    if found.is_some() || m.on_ground_no_blocks {
                        m.supporting = found;
                    }
                    m.on_ground_no_blocks = found.is_none();
                }
            }
        });
    }
    /// Writes `rotation` to the saved compound of an entity whose model has no slot for it (a cloud, a
    /// cushion's pitch): where `/data get` and the save read it.
    pub(in crate::game) fn write_raw_rotation(&mut self, id: u32, rotation: [f32; 2]) {
        use horizon_core::nbt::{Compound, JavaString, Tag};
        let float = |v: f32| Tag::Float(if v == 0.0 { 0 } else { v.to_bits() });
        if let Tag::Compound(raw) = self
            .persist
            .raw
            .entry(id)
            .or_insert_with(|| Tag::Compound(Compound::new()))
        {
            raw.insert(
                JavaString::from("Rotation"),
                Tag::List(vec![float(rotation[0]), float(rotation[1])]),
            );
        }
    }
    pub(in crate::game) fn teleport_to(
        &mut self,
        t: Target,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        turn_riders: bool,
        reset_camera: bool,
    ) {
        self.teleport_to_relative(t, pos, rotation, [false; 3], turn_riders, reset_camera);
    }
    pub(super) fn teleport_to_relative(
        &mut self,
        t: Target,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        relative: [bool; 3],
        turn_riders: bool,
        reset_camera: bool,
    ) -> bool {
        // Only the explicit target leaves its vehicle. Carried passengers enter
        // teleport_to_in_level directly and retain their links.
        self.in_target_level(t, |g| {
            if let Target::General(id) = t {
                if let Some(vehicle) = g.native_vehicle_id(t)
                    && !g.stop_general_riding(id, vehicle)
                {
                    return false;
                }
                // A dismount callback may have removed the rider.
                if g.level_entity(id as i32) != Some(t) || g.target_removed(&t) {
                    return false;
                }
            }
            g.teleport_to_in_level(t, pos, rotation, relative, turn_riders, reset_camera);
            true
        }) == Some(true)
    }
    pub(super) fn teleport_to_in_level(
        &mut self,
        t: Target,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        relative: [bool; 3],
        turn_riders: bool,
        reset_camera: bool,
    ) {
        let from = self.place_teleport_filed(t, pos, rotation, relative, turn_riders, reset_camera);
        if let (Some(entity), Some(to)) = (self.network_entity_id(t), self.target_position(t))
            && let (true, Some(from)) = (self.options.dedicated.is_some(), from)
        {
            self.native_entity_teleport(self.dim.id(), entity as u32, from, to);
        }
    }

    /// `Entity.teleportSameDimension`: shared entity/passenger placement.
    /// Returns its old position for the command caller's completion notification.
    pub(super) fn place_teleport_in_level(
        &mut self,
        t: Target,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        relative: [bool; 3],
        turn_riders: bool,
        reset_camera: bool,
    ) -> Option<[f64; 3]> {
        use super::entity::Entity;
        let from = self.target_position(t);
        // Entity.calculatePassengerTransition compares a rider's angle with the
        // vehicle's own, so the vehicle's angles are read before the teleport,
        // beside its position.
        let from_rotation = self.target_rotation(t);
        let v = Vec3::new(pos[0], pos[1], pos[2]);
        // The riders turn from the unclamped angles (calculatePassengerTransition
        // adds their offset to the transition's, each rider's own setXRot clamps).
        let requested = rotation;
        // PositionMoveRotation.calculateAbsolute clamps pitch before setXRot.
        let rotation = rotation.map(|[yaw, pitch]| [yaw, pitch.clamp(-90.0, 90.0)]);
        match t {
            Target::General(id) => {
                let Some(super::entity::EntityHandle::General(i)) = self.native_walk_entity(id)
                else {
                    return None;
                };
                let row = &mut self.resident_entities.general.rows[i];
                row.position = v;
                row.previous = v;
                row.velocity = teleport_velocity(row.velocity, relative, false);
                if let Some(r) = rotation {
                    row.set_rotation(r);
                }
                row.previous_rotation = row.rotation;
            }
            Target::Guest(_) => {
                self.for_player(t, |g| {
                    g.teleport_to_relative(
                        Target::Player,
                        pos,
                        rotation,
                        relative,
                        turn_riders,
                        reset_camera,
                    )
                });
            }
            Target::Player => {
                let from = self
                    .player
                    .as_ref()
                    .map(|p| [p.position.x, p.position.y, p.position.z]);
                // ServerPlayer.teleportTo wakes a sleeper before the move
                // (`stopSleepInBed(true, true)`), which stands them beside the bed
                // and tells their client where they are before the teleport does.
                // A relative destination then moves from where they got up:
                // `Entity.teleportSetPosition` reads `PositionMoveRotation.of(this)`
                // after the wake.
                let v = self.tp_wake(v, relative);
                // ServerPlayer.teleportTo(resetCamera): after the wake and
                // before the move, setCamera(this) hands the view back to the
                // player, so the tick camera does not drag them to the watched
                // entity again. `TeleportCommand.performTeleport` and
                // `SpreadPlayersCommand` pass true. A guest acting through
                // this swapped body keeps the host's camera: their own ends
                // on the teleport counter in their tick (lan_camera.rs).
                if reset_camera && self.lan_acting.is_none() {
                    self.set_camera(None);
                }
                // ServerPlayer.teleport: removeVehicle before placing the player.
                self.stop_riding();
                // A server's player teleported within their level is placed at once;
                // its pending arrival (whose chunks lose their tickets) is abandoned.
                if let Some(conn) = self.lan_acting {
                    self.hold_for_chunks(conn, v);
                }
                if let Some(p) = self.player.as_mut() {
                    p.position = v;
                    p.velocity = teleport_velocity(p.velocity, relative, p.fall_flying);
                    if !p.fall_flying {
                        p.ground.on_ground = true;
                    }
                    // The end of a guest's turn sends the position packet
                    // with the command's relatives, even without a move.
                    p.teleported = true;
                    p.teleported_delta = relative;
                }
                // `Entity.setOnGround` looks for the supporting block at the new
                // feet, with the same retain rule as for a mob in `tp_lands`.
                if let Some(bounds) = self
                    .player
                    .as_ref()
                    .filter(|p| !p.fall_flying)
                    .map(|p| p.bounds())
                {
                    let found = self.supporting_block(v, bounds);
                    if let Some(p) = self.player.as_mut() {
                        if found.is_some() || p.ground.on_ground_no_blocks {
                            p.ground.supporting_block = found;
                        }
                        p.ground.on_ground_no_blocks = found.is_none();
                    }
                }
                self.previous_position = v;
                if let Some([yaw, pitch]) = rotation {
                    if yaw.is_finite() {
                        self.yaw = yaw;
                    }
                    if !pitch.is_nan() {
                        self.pitch = entity_pitch(pitch);
                    }
                }
                // A server player's teleport is told to the mods once their
                // move is in the hub (`leave_guest`).
                if let (Some(conn), Some(uuid), Some(name), Some(from)) = (
                    self.lan_acting,
                    self.lan_acting_uuid,
                    self.lan_acting_name.clone(),
                    from,
                ) {
                    self.teleport_notes
                        .push(super::server_travel::TeleportNote {
                            conn,
                            uuid,
                            name,
                            from,
                            // Where the teleport placed them: a wake moves a
                            // relative destination off the command's own.
                            to: [v.x, v.y, v.z],
                            dimension: self.dim.id().to_owned(),
                        });
                }
            }
            Target::Mob(id) => {
                // Entity.teleport: stopRiding() before the entity is placed (a
                // command's transition is never asPassenger; a rider moved without
                // it is seated again by the next sync), and no distance is walked.
                self.dismount_mob(id);
                self.sculk_mob_teleported(id, v);
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                    m.ai.nav.stop();
                    m.velocity = teleport_velocity(m.velocity, relative, m.extra.fall_flying);
                    if !m.extra.fall_flying {
                        m.on_ground = true;
                    }
                    m.position = v;
                    m.previous = v;
                    m.needs_sync = true;
                    // Entity.teleportSetPosition: setYRot, setYHeadRot, setXRot
                    // (clamped to -90..90), then setOldRot.
                    if let Some([yaw, pitch]) = rotation {
                        if yaw.is_finite() {
                            m.yaw = yaw;
                            m.body_yaw = yaw;
                            m.head_yaw = yaw;
                        }
                        if !pitch.is_nan() {
                            m.head_pitch = entity_pitch(pitch);
                        }
                        m.previous_yaw = m.yaw;
                        m.previous_head_pitch = m.head_pitch;
                    }
                }
            }
            Target::Item(id) => {
                if let Some(i) = self.dropped.iter_mut().find(|i| i.id == id) {
                    i.set_position(v);
                    i.previous = v;
                    if let Some(r) = rotation {
                        Entity::set_rotation(i, r);
                    }
                }
            }
            Target::Orb(id) => {
                if let Some(o) = self.orbs.iter_mut().find(|o| o.id == id) {
                    o.set_position(v);
                    o.previous = v;
                    if let Some(r) = rotation {
                        Entity::set_rotation(o, r);
                    }
                }
            }
            Target::Projectile(id) => {
                if let Some(i) = self.creatures.projectiles.iter().position(|a| a.id == id) {
                    self.creatures.projectiles.update(i, |a| {
                        a.position = v;
                        a.previous = v;
                        if let Some(r) = rotation {
                            Entity::set_rotation(a, r);
                        }
                    });
                }
            }
            Target::Stand(id) => {
                if let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) {
                    a.position = v;
                    a.previous = v;
                    // Entity.teleport's stopRiding(), as for a mob: a stand a
                    // server seats on a vehicle (a name tag hologram) leaves it.
                    a.vehicle = None;
                    if let Some(r) = rotation {
                        Entity::set_rotation(a, r);
                    }
                }
            }
            Target::Boat(id) => {
                if let Some(i) = self.boats.iter().position(|b| b.id == id) {
                    self.boats.update(i, |b| {
                        b.position = v;
                        b.previous = v;
                        if let Some(r) = rotation {
                            Entity::set_rotation(b, r);
                        }
                    });
                }
            }
            Target::Cart(id) => {
                if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                    self.carts.update(i, |c| {
                        c.position = v;
                        c.previous = v;
                        if let Some(r) = rotation {
                            Entity::set_rotation(c, r);
                        }
                    });
                }
            }
            Target::Fangs(id) => {
                if let Some(i) = self.fangs.list.iter().position(|e| e.id == id) {
                    self.fangs.list.update(i, |f| {
                        f.pos = [v.x, v.y, v.z];
                        if let Some([yaw, _]) = rotation.filter(|r| r[0].is_finite()) {
                            f.yaw = yaw;
                        }
                    });
                }
            }
            Target::Other(id) => {
                if let Some(i) = self.others.iter().position(|e| e.id == id) {
                    let from = self.others[i].position;
                    self.others.update(i, |o| {
                        o.position = v;
                        if let Some([yaw, pitch]) = rotation {
                            if yaw.is_finite() {
                                o.yaw = yaw;
                            }
                            if !pitch.is_nan() {
                                o.pitch = entity_pitch(pitch);
                            }
                        }
                    });
                    self.summoned_knot_moved(id, from.components().map(|v| v.floor() as i32));
                }
            }
            Target::Crystal(id) => {
                if let Some(c) = self.crystals.iter_mut().find(|c| c.id == id) {
                    (c.position, c.fall.0) = (v, true); // performTeleport: setOnGround(true)
                }
            }
            Target::Dragon(id) => {
                if let Some(d) = self.dragon.get_mut(id) {
                    d.position = v;
                    d.previous = v;
                }
            }
            Target::Tnt(id) => {
                if let Some(t) = self.tnts.iter_mut().find(|t| t.id == id) {
                    // `PrimedTnt.teleport` includes same-level command teleports.
                    t.used_portal = true;
                    t.position = v;
                    t.previous = v;
                    if let Some(r) = rotation {
                        Entity::set_rotation(t, r);
                    }
                }
            }
            Target::Cushion(id) => {
                // BlockAttachedEntity.setPos: the block it rests on follows the position.
                if let Some(c) = self.cushions.iter_mut().find(|c| c.id == id) {
                    c.position = v;
                    c.pos = [v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32];
                    if let Some(r) = rotation {
                        c.yaw = r[0];
                        // The cushion keeps its pitch in its saved compound, which a save writes back.
                        self.write_raw_rotation(id, r);
                    }
                }
            }
            Target::Falling(id) => {
                if let Some(i) = self.falling.iter().position(|f| f.id == id) {
                    self.falling.update(i, |f| {
                        f.position = v;
                        f.previous = v;
                        if let Some(r) = rotation {
                            Entity::set_rotation(f, r);
                        }
                    });
                }
            }
            Target::Rocket(id) => {
                if let Some(r) = self.rockets.iter_mut().find(|r| r.id == id) {
                    r.position = v;
                    r.previous = v;
                    if let Some(rot) = rotation {
                        Entity::set_rotation(r, rot);
                    }
                }
            }
            Target::Trident(id) => {
                if let Some(t) = self.tridents.iter_mut().find(|t| t.id == id) {
                    t.position = v;
                    t.previous = v;
                    if let Some(r) = rotation {
                        Entity::set_rotation(t, r);
                    }
                }
            }
            Target::Spawner(id) => {
                if let Some(i) = self.ominous_spawners.iter().position(|e| e.id == id) {
                    self.ominous_spawners.update(i, |s| {
                        s.position = [v.x, v.y, v.z];
                    });
                }
            }
            Target::Cloud(id) => {
                if let Some(i) = self.breath_clouds.iter().position(|e| e.id == id) {
                    self.breath_clouds.update(i, |c| {
                        c.at = pos;
                    });
                    // The cloud keeps its rotation in its saved compound: a teleport that sets one
                    // writes it there, where `/data get` and the save read it.
                    if let Some(r) = rotation {
                        self.write_raw_rotation(id, r);
                    }
                }
            }
            // Wall-mounted entities do not move; a hook follows its own tick and a
            // dragon part its dragon's.
            Target::Frame(_) | Target::Painting(_) => self.teleport_hanging(t, v),
            Target::Hook(_) | Target::DragonPart(_) | Target::Knot(_) => {}
        }
        if !matches!(
            t,
            Target::Player | Target::Guest(_) | Target::Mob(_) | Target::General(_)
        ) {
            target_entity_mut!(self, t, entity => {
                let velocity = entity.velocity_mut();
                *velocity = teleport_velocity(*velocity, relative, false);
            });
            if let Target::Dragon(id) = t
                && let Some(dragon) = self.dragon.get_mut(id)
            {
                dragon.teleport_motion(relative);
            }
        }
        // Entity.teleportSameDimension: the riders go with their vehicle at
        // once, by the offset it took and the turn it was given.
        if let (Some(from), Some(to)) = (from, self.target_position(t)) {
            let placed = requested.filter(|_| turn_riders).map(|after| {
                super::vehicle_teleport::PlacedRotation {
                    before: from_rotation,
                    after,
                }
            });
            self.teleport_passengers(t, from, to, placed);
        }
        from
    }

    /// `t` teleported into another level than its own: an entity crosses at
    /// once (`teleport_target_across`), a server's player is queued to move
    /// after the command (ServerPlayer.teleport). False when `t` cannot
    /// change level or is already in `level`.
    pub(in crate::game) fn teleport_across(
        &mut self,
        t: Target,
        level: super::Dim,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        turn_riders: bool,
        motion: TeleportMotion,
    ) -> R<bool> {
        // A region's player is moved by their own region at its next tick, as a task, when the place is not in
        // this region's part of its level: another region's, nobody's, or another level's (game/runtime/
        // region_tasks.rs). No region comes home for it.
        if let Some(uuid) = self.guest_uuid_of(t)
            && !self.guest_is_virtual_operator(t)
            && let Some(link) = self.regions.link.as_ref()
        {
            let chunk = ((pos[0].floor() as i32) >> 4, (pos[2].floor() as i32) >> 4);
            let here = level == self.dim
                && link
                    .shared
                    .map
                    .owner_of_chunk(chunk)
                    .is_some_and(|o| o.id == link.id)
                && self.world.chunks.contains_key(&chunk);
            if !here {
                self.regions.tasks.entity(
                    uuid,
                    move |owner| {
                        owner.teleport_player_task(
                            uuid,
                            super::region_tasks::Arrival {
                                dim: level,
                                position: pos,
                                rotation,
                                keep_motion: false,
                            },
                        );
                    },
                    None,
                    self.regions.abandoned.as_deref(),
                );
                return Ok(true);
            }
        }
        match self.teleport_target_across(t, level, pos, rotation, turn_riders, motion) {
            Ok(Some(moved)) => return Ok(moved),
            Ok(None) => {}
            Err(error) => {
                log::error!("entity teleport into {}: {error}", level.id());
                return Err(err("command.failed", &[]));
            }
        }
        let conn = match t {
            Target::Player => self.lan_acting,
            Target::Guest(conn) => Some(conn),
            _ => None,
        };
        let at = self.target_level(t);
        let Some(conn) = conn.filter(|_| at != level) else {
            return Ok(false);
        };
        // A fake player stays in its level. True: the teleport is taken, so no
        // same-level teleport stands in for it.
        if Some(conn) == self.lan_acting && self.fake_blocks(mod_api::FakeEffect::ChangeDimension) {
            return Ok(true);
        }
        // A canceled travel keeps the player where they are.
        if !self.server_player_travel_allowed(
            conn,
            level,
            super::server_travel::TravelCause::Teleport,
        ) {
            return Ok(true);
        }
        self.level_teleports
            .push(super::server_travel::LevelTeleport {
                conn,
                dim: level,
                from: None,
                at: pos,
                rotation,
                vehicle: None,
                hurt: None,
            });
        Ok(true)
    }
    /// The UUID of the player a target is, when it is one held by a hub of this game.
    pub(in crate::game) fn guest_uuid_of(&self, t: Target) -> Option<u128> {
        let host = self.lan.as_ref()?;
        match t {
            Target::Guest(conn) => host.hub.guest(conn).map(|g| g.uuid),
            Target::Player => self
                .lan_acting
                .and_then(|c| host.hub.guest(c))
                .map(|g| g.uuid),
            _ => None,
        }
    }
    /// Whether `t` refers to the hidden dedicated-server virtual operator actor.
    fn guest_is_virtual_operator(&self, t: Target) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        match t {
            Target::Guest(conn) => host
                .hub
                .guest(conn)
                .is_some_and(|g| g.is_virtual_operator()),
            Target::Player => self
                .lan_acting
                .and_then(|c| host.hub.guest(c))
                .is_some_and(|g| g.is_virtual_operator()),
            _ => false,
        }
    }
    /// `ServerPlayer.lookAt`: besides turning the player, tell their client
    /// with a `ClientboundPlayerLookAtPacket` (`from` anchor, the point, and
    /// the entity with its anchor when the target is one). Only a connected
    /// player has a client to tell. The entity form is sent whenever the
    /// target is an entity with a network id (`LookAt.LookAtEntity.perform`);
    /// a player whose id is not known here (a guest's turn, with the host
    /// out of reach) falls back to the point, which a client takes the same
    /// unless the entity moves first.
    /// `Entity.getId` as the players' clients know it: a player's is the one the
    /// hub gave it, any other entity's is its own id.
    pub(in crate::game) fn network_entity_id(&self, t: Target) -> Option<i32> {
        let host = self.lan.as_ref();
        match t {
            Target::Player => self.player_entity_id_by_connection(self.lan_acting),
            Target::Guest(conn) => host?.hub.guest(conn).map(|g| g.entity_id),
            other => targets::non_player_entity_id(other),
        }
    }
    pub(super) fn send_player_look_at(
        &mut self,
        t: Target,
        from_eyes: bool,
        target: [f64; 3],
        entity: Option<(Target, bool)>,
    ) {
        let packet = C::PlayerLookAt(play::PlayerLookAt {
            from: i32::from(from_eyes),
            target,
            entity: entity.and_then(|(e, eyes)| {
                Some(play::LookAtEntity {
                    id: self.network_entity_id(e)?,
                    anchor: i32::from(eyes),
                })
            }),
        });
        match t {
            Target::Player if self.lan_acting.is_some() => self.guest_packets.push(packet),
            Target::Guest(conn) => {
                if let Some(host) = self.lan.as_ref() {
                    host.hub.send_to(conn, &packet);
                }
            }
            _ => {}
        }
    }
    /// `TeleportCommand.performTeleport`'s `EntityTeleportEvent.TeleportCommand`:
    /// where `t` goes in `level`, or None when a mod canceled the teleport.
    /// A target that is not a number keeps the command's. Only a server's
    /// entities with a network id are asked.
    fn teleport_command_target(
        &mut self,
        t: Target,
        level: super::Dim,
        pos: [f64; 3],
    ) -> Option<[f64; 3]> {
        if let Target::General(id) = t {
            // Resolve the command hook in the selected row's level, and never
            // apply its answer to a removal or a fresh admission under the id.
            return self.in_target_level(t, |g| {
                let join = g.general_row(id)?.join;
                let to = g.teleport_command_destination(t, level, pos)?;
                (g.general_row(id)?.join == join && !g.target_removed(&t)).then_some(to)
            })?;
        }
        self.teleport_command_destination(t, level, pos)
    }

    fn teleport_command_destination(
        &mut self,
        t: Target,
        level: super::Dim,
        pos: [f64; 3],
    ) -> Option<[f64; 3]> {
        let from = self.where_held(t, |g| g.target_position(t));
        let (Some(entity), Some(from)) = (self.network_entity_id(t), from) else {
            return Some(pos);
        };
        if !self.native_authoritative() {
            return Some(pos);
        }
        let mut to = pos;
        let mut cancel = false;
        self.native_teleport_command(level.id(), entity as u32, from, &mut to, &mut cancel);
        if cancel {
            return None;
        }
        Some(if to.iter().all(|v| v.is_finite()) {
            to
        } else {
            pos
        })
    }
    /// Where `/tp <targets> <destination>` goes: the destination entity's place, level, rotation and name. A
    /// player in another region is asked of that region first (game/runtime/region_tasks.rs): the command is held
    /// and run again once it has answered.
    fn teleport_destination(
        &mut self,
        ctx: &Context,
    ) -> R<([f64; 3], Dim, Option<[f32; 2]>, Text)> {
        match self.entities(ctx, "destination", false) {
            Ok(found) => {
                let dest = found[0];
                self.in_target_level(dest, |game| {
                    (
                        game.target_position(dest).unwrap_or(game.source_position()),
                        game.target_level(dest),
                        Some(game.target_rotation(dest).map(wrap_degrees)),
                        game.target_name(dest),
                    )
                })
                .ok_or_else(|| err("argument.entity.notfound.entity", &[]))
            }
            Err(notfound) => {
                let place = self.remote_destination(ctx)?.ok_or(notfound)?;
                Ok((
                    place.position,
                    place.dim,
                    Some(place.rotation.map(wrap_degrees)),
                    Text::literal(place.name),
                ))
            }
        }
    }
    /// The place of the player a `destination` argument names when they are in another region, asked of it:
    /// None when the argument names nobody there (or the answer never came).
    fn remote_destination(&mut self, ctx: &Context) -> R<Option<super::region_tasks::Place>> {
        use super::region_tasks::Answer;
        let Some(Arg::Entity(selector)) = ctx.get("destination") else {
            return Ok(None);
        };
        // A player another hub holds stands where their hub last said, at most a tick ago: no question to ask,
        // so a function or an `execute` chain finds them too.
        if let Some((_, name, place)) = self.lan.as_ref().and_then(|h| {
            h.hub
                .roster_other_place(selector.player_name.as_deref(), selector.uuid)
        }) {
            return Ok(Some(super::region_tasks::Place {
                name,
                dim: Dim::from_id(&place.dimension),
                position: place.position,
                rotation: place.rotation,
            }));
        }
        let Some((uuid, _)) = self.remote_player_of(selector) else {
            return Ok(None);
        };
        // Only a command that can be run again from the start asks: a function's lines or an `execute` chain
        // would repeat what they did before the teleport.
        if !self.regions.deferrable {
            return Ok(None);
        }
        match self.place_of_remote(uuid) {
            Answer::Ready(place) => Ok(Some(place)),
            Answer::Asked => {
                self.defer_command();
                Err(err("command.deferred", &[]))
            }
            Answer::Gone => Ok(None),
        }
    }
    /// `/tp <player in another region> <destination>`: the player's own region moves them, at its next tick.
    fn teleport_remote_subject(&mut self, ctx: &Context, notfound: CommandError) -> R<i32> {
        let Some(Arg::Entity(selector)) = ctx.get("targets") else {
            return Err(notfound);
        };
        let Some((uuid, name)) = self.remote_player_of(selector) else {
            return Err(notfound);
        };
        let (position, dim, rotation, destination_name) = self.teleport_destination(ctx)?;
        self.regions.tasks.entity(
            uuid,
            move |owner| {
                owner.teleport_player_task(
                    uuid,
                    super::region_tasks::Arrival {
                        dim,
                        position,
                        rotation,
                        keep_motion: false,
                    },
                );
            },
            None,
            self.regions.abandoned.as_deref(),
        );
        self.feedback(Text::translate(
            "commands.teleport.success.entity.single",
            &[Text::literal(name), destination_name],
        ));
        Ok(1)
    }
    fn cmd_teleport(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let targets = if id.starts_with("teleport.targets") {
            match self.entities(ctx, "targets", false) {
                Ok(found) => without_knots(found)?,
                Err(notfound) if id.ends_with("destination") => {
                    return self.teleport_remote_subject(ctx, notfound);
                }
                Err(notfound) => return Err(notfound),
            }
        } else {
            vec![
                self.source_entity()
                    .ok_or_else(|| err("permissions.requires.entity", &[]))?,
            ]
        };
        if id.ends_with("destination") {
            let (pos, level, rotation, destination_name) = self.teleport_destination(ctx)?;
            let target_name = (targets.len() == 1).then(|| {
                self.in_target_level(targets[0], |game| game.target_name(targets[0]))
                    .unwrap_or_else(Text::empty)
            });
            for &t in &targets {
                // Entity.teleport does nothing for a removed entity.
                if self.left_entity(t).is_some() {
                    continue;
                }
                let Some(pos) = self.teleport_command_target(t, level, pos) else {
                    continue;
                };
                if self.teleport_across(t, level, pos, rotation, true, TeleportMotion::Stop)? {
                    self.left_entity_lands(t);
                } else {
                    // TeleportCommand.teleportToEntity: the destination's angles,
                    // which the riders turn to as well.
                    // TeleportCommand.performTeleport passes resetCamera=true.
                    if self.teleport_to_relative(t, pos, rotation, [false; 3], true, true) {
                        self.tp_lands(t);
                    }
                }
            }
            let message = if targets.len() == 1 {
                Text::translate(
                    "commands.teleport.success.entity.single",
                    &[target_name.unwrap(), destination_name],
                )
            } else {
                Text::translate(
                    "commands.teleport.success.entity.multiple",
                    &[Text::literal(targets.len().to_string()), destination_name],
                )
            };
            self.feedback(message);
            return Ok(targets.len() as i32);
        }
        let pos = self
            .position_arg(ctx, "location")
            .unwrap_or(self.source_position());
        if !(-30_000_000.0..30_000_000.0).contains(&pos[0])
            || !(-30_000_000.0..30_000_000.0).contains(&pos[2])
            || !(-20_000_000.0..20_000_000.0).contains(&pos[1])
        {
            return Err(err("commands.teleport.invalidPosition", &[]));
        }
        let relative = match ctx.get("location") {
            Some(Arg::Coords(Coordinates::World(coords))) => coords.each_ref().map(|c| c.relative),
            Some(Arg::Coords(Coordinates::Local(_) | Coordinates::LocalXZ(_))) => [true; 3],
            _ => [false; 3],
        };
        let rotation = match ctx.get("rotation") {
            Some(Arg::Coords(c @ Coordinates::World(axes))) => Some((
                c.rotation(self.source_rotation()),
                [axes[0].relative, axes[1].relative],
            )),
            _ => None,
        };
        // facing: look from the new position at a location or entity.
        let facing = self.position_arg(ctx, "facingLocation").or_else(|| {
            let Some(Arg::Entity(_)) = ctx.get("facingEntity") else {
                return None;
            };
            None
        });
        let mut facing_entity = None;
        let facing = match (facing, ctx.get("facingEntity")) {
            (Some(f), _) => Some(f),
            (None, Some(_)) => {
                let e = self.entities(ctx, "facingEntity", false)?[0];
                // EntityAnchorArgument.Anchor.apply: the feet, or the eyes.
                let eyes = matches!(ctx.get("facingAnchor"), Some(Arg::Anchor(true)));
                facing_entity = Some((e, eyes));
                self.where_held(e, |g| {
                    let eye_height = if eyes { g.target_eye_height(e) } else { 0.0 };
                    g.target_position(e)
                        .map(|p| [p[0], p[1] + eye_height, p[2]])
                })
            }
            _ => None,
        };
        // Entity.lookAt: from the source's anchor (the feet, unless `anchored
        // eyes`) on the teleported entity, so the eyes depend on the target.
        let anchored_eyes = self.command_source.is_some_and(|s| s.eyes);
        let look_at = |this: &mut Self, t: Target, at: [f64; 3]| {
            let f = facing?;
            let eye = if anchored_eyes {
                at[1] + this.where_held(t, |g| g.target_eye_height(t))
            } else {
                at[1]
            };
            Some(world_cmds::look_at([at[0], eye, at[2]], f))
        };
        // A server's player in another level than the source's (`execute
        // in`, the console's Overworld) moves there (ServerPlayer.teleport
        // into another level), after the command.
        let source_level = self.source_level();
        let target_name = (targets.len() == 1).then(|| {
            self.in_target_level(targets[0], |game| game.target_name(targets[0]))
                .unwrap_or_else(Text::empty)
        });
        for &t in &targets {
            if self.left_entity(t).is_some() {
                continue;
            }
            let Some(pos) = self.teleport_command_target(t, source_level, pos) else {
                continue;
            };
            let looked = look_at(self, t, pos);
            let turn_riders = looked.is_none();
            let rotation = looked.or_else(|| {
                let (angles, relative) = rotation?;
                let current = self
                    .in_target_level(t, |game| game.target_rotation(t))
                    .unwrap_or([0.0, 0.0]);
                // performTeleport wraps relative deltas before calculateAbsolute
                // adds them back; wrapping the resolved pitch changes its clamp.
                Some(std::array::from_fn(|axis| {
                    if relative[axis] {
                        current[axis] + wrap_degrees(angles[axis] - current[axis])
                    } else {
                        wrap_degrees(angles[axis])
                    }
                }))
            });
            // `TeleportCommand.getRelatives` keeps the direction bits across
            // levels (`Relative.direction`; only `Relative.position` is dropped
            // there), so a relative destination carries the motion of its axes.
            if self.teleport_across(
                t,
                source_level,
                pos,
                rotation,
                turn_riders,
                TeleportMotion::KeepAxes(relative),
            )? {
                // LookAt.perform turns the entity that stayed behind, from where it stands.
                if let Some(from) = self.left_entity(t).map(|left| left.position)
                    && let Some([yaw, pitch]) = look_at(self, t, from)
                    && let Some(left) = self.left_entity_mut(t)
                {
                    left.turn(yaw, Some(pitch));
                }
                self.left_entity_lands(t);
                continue;
            }
            // TeleportCommand.performTeleport passes resetCamera=true.
            if !self.teleport_to_relative(t, pos, rotation, relative, turn_riders, true) {
                continue;
            }
            // LookAt.perform after a successful teleportTo.
            if let Some(f) = facing {
                self.send_player_look_at(t, anchored_eyes, f, facing_entity);
            }
            self.tp_lands(t);
        }
        let [x, y, z] = pos.map(|v| Text::literal(format_double(v)));
        let message = if targets.len() == 1 {
            Text::translate(
                "commands.teleport.success.location.single",
                &[target_name.unwrap(), x, y, z],
            )
        } else {
            Text::translate(
                "commands.teleport.success.location.multiple",
                &[Text::literal(targets.len().to_string()), x, y, z],
            )
        };
        self.feedback(message);
        Ok(targets.len() as i32)
    }
}
