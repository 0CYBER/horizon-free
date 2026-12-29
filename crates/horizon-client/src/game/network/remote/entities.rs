//! Spawning and moving the server's entities.

use super::*;

impl Game<'_> {
    /// `Entity.isVehicle` on a client: the entities a tracked entity rides.
    pub(super) fn remote_vehicle_ids_body(&self) -> impl Iterator<Item = u32> + '_ {
        self.remote
            .iter()
            .flat_map(|r| r.entities.values().filter_map(|t| t.vehicle))
    }
    /// The `SetPassengers` bookkeeping of the tracked entities.
    pub(super) fn remote_seat_passengers_body(
        &mut self,
        vehicle: u32,
        passengers: &[i32],
        previous: &[i32],
    ) {
        if let Some(r) = self.remote.as_mut() {
            seat_passengers(&mut r.entities, vehicle, passengers, previous);
        }
    }
    /// `recreateFromPacket`: yRot and xRot from the packet, the body and head
    /// both at its head yaw (LivingEntity).
    pub(super) fn client_attachment_entity_exists_body(&self, holder: Holder) -> bool {
        self.remote.as_ref().is_some_and(|remote| match holder {
            Holder::Entity(id) => remote.entities.contains_key(&(id as i32)),
            Holder::Player(uuid) => {
                remote.profile == uuid || remote.level_players.values().any(|p| *p == uuid)
            }
            _ => false,
        })
    }

    pub(super) fn spawn_entity_body(
        &mut self,
        id: i32,
        uuid: u128,
        kind: &str,
        position: [f64; 3],
        rotation: [f32; 3],
    ) {
        self.detach_remote_tracking_entity(id);
        if self.tracks_remote_entity(id) {
            self.detach_replaced_rider(id);
        }
        // ClientLevel.addEntity removes the entity under this id first
        // (removeEntity, DISCARDED): a camera on the entity it replaces
        // returns to the local player, with its spectator chain cleared.
        if self.remote.as_ref().is_some_and(|r| r.camera == Some(id)) {
            if let Some(r) = self.remote.as_mut() {
                r.camera = None;
            }
            self.check_entity_post_effect(true);
        }
        let [yaw, pitch, head] = rotation;
        let at = Vec3::new(position[0], position[1], position[2]);
        let mob_type = if kind == "minecraft:player" {
            self.remote.as_ref().and_then(|r| r.player_type.clone())
        } else {
            self.res.mob_types().get(kind).cloned()
        };
        if kind == "minecraft:ender_dragon" {
            self.spawn_remote_dragon(id, position, yaw);
        }
        if kind == "minecraft:experience_orb" {
            // Its value (ExperienceOrb.DATA_VALUE) follows in SetEntityData.
            self.orbs.retain(|o| o.id != id as u32);
            let mut orb = ExperienceOrb::new(id as u32, at, Vec3::ZERO, 1);
            orb.rotation = [yaw, pitch];
            self.orbs.push(orb);
        }
        if let Some(t) = mob_type {
            // The window's copy of the server's mob: no mod part goals —
            // their `register_goals` ran on the authoritative side (arismoko/horizon#1077).
            let mut mob = Mob::new_remote(id as u32, t, at, head);
            super::super::remote_mob_data::client_defaults(&mut mob);
            (mob.yaw, mob.previous_yaw) = (yaw, yaw);
            (mob.head_pitch, mob.previous_head_pitch) = (pitch, pitch);
            mob.persistent = true;
            self.mobs.retain(|m| m.id != id as u32);
            self.mobs.push(mob);
        }
        if let Some(r) = self.remote.as_mut() {
            r.forget_interpolation(id);
            r.discarded.remove(&id);
            if kind == "minecraft:item" {
                r.pending_items.insert(
                    id,
                    super::entity_updates::PendingItem {
                        position,
                        velocity: Vec3::ZERO,
                        no_gravity: false,
                    },
                );
            }

            r.glowing.remove(&id);
            // An AddEntity can replace an id without RemoveEntities. A discarded
            // entity's old UUID may already have been assigned to a different id.
            if let Some(old) = r.entities.get(&id)
                && old.uuid != uuid
                && r.entity_uuids.get(&old.uuid) == Some(&id)
            {
                r.entity_uuids.remove(&old.uuid);
            }
            r.entity_uuids.insert(uuid, id);
            r.entities.insert(
                id,
                Tracked {
                    kind: kind.to_owned(),
                    uuid,
                    position,
                    codec_base: position,
                    silent: false,
                    spawn_data: 0,
                    vehicle: None,
                    pose: mod_api::Pose::Standing,
                    size_answer: None,
                    tick_count: 0,
                },
            );
        }
        // A declared general entity arriving here gets a client row unless
        // the object-spawn path already made one: the draw reads the rows,
        // and move packets below keep the copy in step.
        if let Some(slot) = crate::game::general::general_type_catalog().slot(kind)
            && self
                .resident_entities
                .general
                .rows
                .iter()
                .all(|row| row.id != id as u32)
        {
            self.resident_entities
                .general
                .rows
                .push(crate::game::general::GeneralRow {
                    id: id as u32,
                    uuid: horizon_client::lan::playerdata::uuid_ints(uuid),
                    join: horizon_client::join_seq::JoinSeq::UNJOINED,
                    type_slot: slot,
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    rotation: [yaw, pitch],
                    previous_rotation: [yaw, pitch],
                    on_ground: false,
                    age: 0,
                    dimensions_override: None,
                    render_bounds_override: None,
                    pickable_override: None,
                    fall_distance: 0.0,
                    payload_version: 0,
                    payload_bytes: Vec::new(),
                    custom_name: None,
                    custom_name_visible: false,
                    mount: None,
                    vehicle_order: 0,
                    boarding_cooldown: 0,
                    attachment_lifetime: Default::default(),
                    base: Default::default(),
                });
        }
    }
    /// A move packet for entity `id`: to the end of `path` (None: a
    /// rotation alone), turned to `rotation` if it has one. `packet` says
    /// whether a living entity more than 64 blocks away is put there at once
    /// (its `snaps`).
    pub(super) fn move_entity_body(
        &mut self,
        id: i32,
        path: Option<Path>,
        rotation: Option<(f32, f32)>,
        on_ground: bool,
        packet: MovePacket,
    ) {
        // The dragon is drawn from its own state (game/mobs/dragon.rs), which
        // tick_remote_dragon eases to the server's moves through `lerps`. Its
        // copy in the mob list draws nothing: given the move, it kept the
        // dragon where it spawned (arismoko/horizon#2083).
        let dragon = self.dragon.get(id as u32).is_some();
        // Its own list, when the tracked kind names one of the four below:
        // their moves then skip every other kind's list (and their own scan
        // is indexed), instead of walking projectiles, tridents and rockets
        // of thousands of falling blocks first (#13007). A miss still falls
        // through to the searches below, as before.
        use crate::game::entity::Entity as _;
        let own_kind = self.tracked_entity_kind(id);
        if own_kind == TrackedKind::Discarded {
            return;
        }
        // handleMoveEntity and handleEntityPositionSync updated the codec
        // base already. Neither changes a driver's pose, ground or handler.
        if self.riding == Some(id as u32)
            && (self.driven_mount().is_some()
                || self.controls_boat(id as u32) && self.boats.iter().any(|b| b.id == id as u32))
        {
            return;
        }
        let mob_at = self.remote_mob_slot(id).filter(|_| !dragon);
        let mut scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        let mob = mob_at.map(|i| &mut self.mobs[i]);
        let tracked = self
            .remote
            .as_ref()
            .and_then(|r| r.entities.get(&id))
            .map(|t| t.position);
        let position = path
            .as_ref()
            .map(Path::end)
            .or(tracked)
            .or_else(|| {
                mob.as_ref()
                    .map(|m| [m.position.x, m.position.y, m.position.z])
            })
            .unwrap_or([0.0; 3]);
        if let Some(r) = self.remote.as_mut() {
            if let Some(t) = r.entities.get_mut(&id) {
                t.position = position;
            }
            if let Some(m) = mob {
                // Shulker.createInterpolationHandler is NO_OP, so a move packet
                // is setPos at once. The 6-tick slide starts from the block
                // the shulker occupied before this packet.
                if m.species() == horizon_client::mobs::Species::Shulker {
                    r.stepped.remove(&id);
                    if path.is_some() {
                        horizon_client::mobs::shulker::client_set_pos(
                            m,
                            position[0],
                            position[1],
                            position[2],
                        );
                    }
                    if let Some((yaw, pitch)) = rotation {
                        m.yaw += wrap_degrees(yaw - m.yaw);
                        m.head_pitch = (pitch % 360.0).clamp(-90.0, 90.0);
                    }
                    m.on_ground = on_ground;
                    return;
                }
                // A living entity: LivingEntity.createInterpolationHandler's
                // SteppedInterpolationHandler, over its type's update interval.
                let entity = PosRot {
                    position: [m.position.x, m.position.y, m.position.z],
                    yaw: m.yaw,
                    pitch: m.head_pitch,
                };
                let pace = interpolation_pace(r.session.server_version());
                let handler = r.stepped.entry(id).or_insert_with(|| {
                    let interval = horizon_client::lan::tracking::settings(&m.kind.id).1 as i32;
                    let handler = SteppedInterpolation::paced(interval, pace);
                    if &*m.kind.id == "minecraft:player" {
                        handler.over(3)
                    } else {
                        handler
                    }
                });
                if let Some(at) = stepped_move(handler, packet, entity, position, path, rotation) {
                    // snapTo: setOldPosAndRot too.
                    place_interpolated(m, at);
                    m.previous = m.position;
                    m.previous_yaw = m.yaw;
                    m.previous_head_pitch = m.head_pitch;
                }
                m.on_ground = on_ground;
                return;
            }
            // An armor stand is a living entity too: the same handler, over
            // its type's update interval, stepped in `tick_remote_entities`.
            if let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id as u32) {
                let entity = PosRot {
                    position: [a.position.x, a.position.y, a.position.z],
                    yaw: a.yaw,
                    pitch: 0.0,
                };
                let pace = interpolation_pace(r.session.server_version());
                let handler = r.stepped.entry(id).or_insert_with(|| {
                    let interval =
                        horizon_client::lan::tracking::settings("minecraft:armor_stand").1;
                    SteppedInterpolation::paced(interval as i32, pace)
                });
                if let Some(at) = stepped_move(handler, packet, entity, position, path, rotation) {
                    a.snap(
                        Vec3::new(at.position[0], at.position[1], at.position[2]),
                        at.yaw,
                    );
                }
                a.on_ground = on_ground;
                return;
            }
            // Interaction extends Entity and keeps its NO_OP interpolation
            // handler: the server's position replaces its own at once.
            if let Some(i) = self.interactions.get_mut(&id) {
                if path.is_some() {
                    i.position = Vec3::new(position[0], position[1], position[2]);
                }
                return;
            }
            // An item, falling block, primed TNT or experience orb goes
            // straight to its own indexed list (the tail below, reached
            // without the scans in between); a miss falls through to them.
            {
                let at = Vec3::new(position[0], position[1], position[2]);
                match own_kind {
                    TrackedKind::Item => {
                        if let Some(i) = self.dropped_index.find(&self.dropped, |d| d.id, id as u32)
                        {
                            self.dropped.update(i, |d| {
                                d.set_position(at);
                                d.set_ground_with_support(&mut scene, on_ground);
                            });
                            return;
                        }
                    }
                    TrackedKind::FallingBlock => {
                        if let Some(i) = self.falling_index.find(&self.falling, |f| f.id, id as u32)
                        {
                            self.falling.update(i, |f| {
                                f.position = at;
                                f.set_ground_with_support(&mut scene, on_ground);
                            });
                            return;
                        }
                    }
                    TrackedKind::Tnt => {
                        if let Some(i) = self.tnt_index.find(&self.tnts, |t| t.id, id as u32) {
                            self.tnts.update(i, |t| {
                                t.position = at;
                                t.set_ground_with_support(&mut scene, on_ground);
                            });
                            return;
                        }
                    }
                    TrackedKind::ExperienceOrb => {
                        if let Some(i) = self.orb_index.find(&self.orbs, |o| o.id, id as u32) {
                            self.orbs
                                .update(i, |o| o.set_ground_with_support(&mut scene, on_ground));
                            r.lerps.insert(
                                id,
                                Lerp {
                                    target: position,
                                    rotation: None,
                                    steps: 3,
                                },
                            );
                            return;
                        }
                    }
                    TrackedKind::Other | TrackedKind::Discarded => {}
                }
            }
            // Projectiles keep Entity's NO_OP InterpolationHandler too: the
            // server's position replaces theirs at once and their own tick
            // flies them on (`tick_remote_projectiles`). Eased towards it
            // instead, they only moved when an update came, every 10 to 20
            // ticks.
            if let Some(i) = self
                .creatures
                .projectiles
                .iter()
                .position(|p| p.id == id as u32)
            {
                self.creatures.projectiles.update(i, |p| {
                    if path.is_some() {
                        p.position = Vec3::new(position[0], position[1], position[2]);
                    }
                    if let Some((yaw, pitch)) = rotation {
                        p.yaw = yaw;
                        p.pitch = pitch;
                    }
                    p.set_ground_with_support(&mut scene, on_ground);
                });
                return;
            }
            if path.is_some()
                && (self.potions.move_remote_thrown(
                    id as u32,
                    Vec3::new(position[0], position[1], position[2]),
                ) || self.end.move_remote_eye(id as u32, position))
            {
                return;
            }
            // A fishing hook keeps a LinearInterpolationHandler: eased towards the
            // update over three ticks, on top of its own movement (`tick_remote_hooks`).
            if path.is_some() {
                if let Some(h) = self.hook.as_mut().filter(|h| h.id() == id as u32) {
                    h.move_to(position, on_ground);
                    return;
                }
                if let Some(h) = self.remote_hooks.iter_mut().find(|h| h.id() == id as u32) {
                    h.move_to(position, on_ground);
                    return;
                }
            }
            // A thrown trident is an arrow: placed at once, flown on by its tick.
            if let Some(t) = self.tridents.iter_mut().find(|t| t.id == id as u32) {
                if path.is_some() {
                    t.position = Vec3::new(position[0], position[1], position[2]);
                }
                if let Some((yaw, pitch)) = rotation {
                    t.yaw = yaw;
                    t.pitch = pitch;
                }
                t.set_ground_with_support(&mut scene, on_ground);
                return;
            }
            // So does a firework rocket: its own tick flies it on.
            if let Some(f) = self.rockets.iter_mut().find(|f| f.id == id as u32) {
                if path.is_some() {
                    f.position = Vec3::new(position[0], position[1], position[2]);
                }
                f.set_ground_with_support(&mut scene, on_ground);
                return;
            }
            if let Some(p) = r.pending_items.get_mut(&id) {
                p.position = position;
            }
            // ItemEntity, FallingBlockEntity and PrimedTnt keep Entity's
            // NO_OP InterpolationHandler: moveOrInterpolateTo puts them there
            // at once, and their own tick moves them on between the server's
            // updates (`tick_remote_entities`, `tick_remote_projectiles`).
            let at = Vec3::new(position[0], position[1], position[2]);
            if let Some(d) = self.dropped.iter_mut().find(|d| d.id == id as u32) {
                d.set_position(at);
                d.set_ground_with_support(&mut scene, on_ground);
                return;
            }
            if let Some(i) = self.falling.iter().rposition(|f| f.id == id as u32) {
                self.falling.update(i, |f| {
                    f.position = at;
                    f.set_ground_with_support(&mut scene, on_ground);
                });
                return;
            }
            if let Some(t) = self.tnts.iter_mut().rev().find(|t| t.id == id as u32) {
                t.position = at;
                t.set_ground_with_support(&mut scene, on_ground);
                return;
            }
            // ExperienceOrb.createInterpolationHandler is a
            // LinearInterpolationHandler: the correction is spread over 3
            // ticks (`tick_remote_entities`), while `ExperienceOrb.tick` keeps
            // moving it.
            if let Some(o) = self.orbs.iter_mut().find(|o| o.id == id as u32) {
                o.set_ground_with_support(&mut scene, on_ground);
                r.lerps.insert(
                    id,
                    Lerp {
                        target: position,
                        rotation: None,
                        steps: 3,
                    },
                );
                return;
            }
            // General rows have Entity's immediate interpolation handler.
            let rows = &mut self.resident_entities.general.rows;
            if let Some(i) = rows.iter().position(|row| row.id == id as u32) {
                rows.update(i, |row| {
                    row.on_ground = on_ground;
                    if path.is_some() {
                        row.position = at;
                        row.previous = at;
                    }
                    if let Some((yaw, pitch)) = rotation {
                        row.rotation = [yaw, pitch];
                        row.previous_rotation = row.rotation;
                    }
                });
                return;
            }
            if r.cart_lerps.contains_key(&id) {
                // A minecart on NewMinecartBehavior keeps Entity's NO_OP
                // InterpolationHandler: a teleport puts it there at once.
                if let Some(i) = self.carts.iter().position(|c| c.id == id as u32) {
                    self.carts.update(i, |c| {
                        if path.is_some() {
                            c.position = at;
                        }
                        if let Some((yaw, pitch)) = rotation {
                            c.yaw = yaw;
                            c.pitch = pitch;
                        }
                    });
                }
            } else {
                // AbstractInterpolationHandler.interpolateTo: without a
                // rotation, the one it was heading for.
                let rotation = rotation.or_else(|| r.lerps.get(&id).and_then(|l| l.rotation));
                r.general_entities.set_on_ground(id, on_ground);
                r.lerps.insert(
                    id,
                    Lerp {
                        target: position,
                        rotation,
                        steps: 3,
                    },
                );
            }
        }
        // A declared general entity's client row follows its server copy:
        // moves set position (and rotation when the packet carries it).
        if let Some(row) = self
            .resident_entities
            .general
            .rows
            .iter_mut()
            .find(|row| row.id == id as u32)
        {
            row.previous = row.position;
            row.position = Vec3::new(position[0], position[1], position[2]);
            if let Some((yaw, pitch)) = rotation {
                row.previous_rotation = row.rotation;
                row.rotation = [yaw, pitch];
            }
        }
        self.turn_remote_object(id, rotation.map(|(yaw, _)| yaw), on_ground);
        self.move_remote_text_display(id, position, rotation);
        self.turn_remote_projectile(id, rotation);
    }
    pub(super) fn detach_remote_tracking_entity_body(&mut self, id: i32) {
        let mobs = &self.mobs;
        let index = &mut self.mob_index;
        self.particles
            .detach_tracking_target(TrackingTarget::Entity(id), || {
                index.get(mobs, id as u32).map(mob_tracking_body)
            });
    }
}
