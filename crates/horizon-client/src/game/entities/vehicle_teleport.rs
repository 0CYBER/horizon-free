//! The writers `/tp` and `/rotate` share with a vehicle's riders: a vehicle
//! that is teleported takes its passengers along in the same operation, by the
//! vehicle's offset and the angles it was placed at (`Entity.teleport` ->
//! `teleportSameDimension` -> `calculatePassengerTransition`), and `/rotate`
//! turns an entity without teleporting it (`RotateCommand` ->
//! `Entity.forceSetRotation`).
use super::Game;
use super::commands::Target;
use super::entity::{Entity as _, with_entity, with_entity_mut};
use horizon_client::{advancements::EntityView, mobs::Mob};
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;
use horizon_protocol::packets::play::{self, Clientbound as C};

fn is_horse(species: horizon_client::mobs::Species) -> bool {
    use horizon_client::mobs::Species::*;
    matches!(
        species,
        Horse
            | Donkey
            | Mule
            | SkeletonHorse
            | ZombieHorse
            | Camel
            | CamelHusk
            | Llama
            | TraderLlama
    )
}

/// `Entity.calculatePassengerTransition` with no relative axes: the passenger
/// keeps its offset from the vehicle.
pub(super) fn passenger_destination(old_vehicle: Vec3, new_vehicle: Vec3, passenger: Vec3) -> Vec3 {
    Vec3::new(
        new_vehicle.x + (passenger.x - old_vehicle.x),
        new_vehicle.y + (passenger.y - old_vehicle.y),
        new_vehicle.z + (passenger.z - old_vehicle.z),
    )
}

/// `PositionMoveRotation.calculateAbsolute` then `Entity.setXRot`: the pitch
/// is clamped to -90..90 first (so 360 and +infinity are +90), and NaN is
/// discarded (`None`).
pub(super) fn absolute_pitch(pitch: f32) -> Option<f32> {
    let clamped = pitch.clamp(-90.0, 90.0);
    (!clamped.is_nan()).then(|| (clamped % 360.0).clamp(-90.0, 90.0))
}

/// `Entity.calculatePassengerTransition` for the angles: a rider turns by what
/// the vehicle turned, keeping `passenger.getYRot() - getYRot()`. An absolute
/// angle adds that offset to the vehicle's new one; a relative one (`~`) is a
/// delta the rider adds to its own: the same sum. `after` is the angle before
/// the vehicle's pitch clamp; the rider's pitch is clamped on its own
/// (`Entity.setXRot`), and an axis the command did not set leaves the rider's.
pub(super) fn passenger_rotation(before: [f32; 2], after: [f32; 2], rider: [f32; 2]) -> [f32; 2] {
    let axis = |i: usize| {
        if after[i].is_finite() {
            after[i] + (rider[i] - before[i])
        } else {
            rider[i]
        }
    };
    [axis(0), absolute_pitch(axis(1)).unwrap_or(rider[1])]
}

/// The angles a command turned a vehicle to, with the angles it had before:
/// what `Entity.calculatePassengerTransition` needs for the riders.
#[derive(Clone, Copy)]
pub(super) struct PlacedRotation {
    pub before: [f32; 2],
    pub after: [f32; 2],
}

/// What a teleport's `TeleportTransition` does with the entity's motion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum TeleportMotion {
    /// `Entity.teleportTo(ServerLevel, ..)`, as `/tp` calls it: no delta and no
    /// `Relative.DELTA`, so the entity arrives still.
    Stop,
    /// The same transition from a relative destination: `TeleportCommand.getRelatives`
    /// drops only `Relative.position` across levels and keeps `Relative.direction`,
    /// so the axes it names keep the entity's motion
    /// (`PositionMoveRotation.calculateAbsolute`) and the others go to zero.
    KeepAxes([bool; 3]),
    /// A portal's `Relative.DELTA` with no delta of its own: the entity keeps
    /// the motion it had (`PositionMoveRotation.of(this)`), unturned.
    Keep,
}

/// `AbstractMinecart.getKnownMovement` with `OldMinecartBehavior`: the cart's
/// motion clamped to 0.4 either way along x and z (or zero when any component
/// is NaN), what a teleport's `PositionMoveRotation.of(this)` carries over.
pub(super) fn cart_known_movement(velocity: Vec3) -> Vec3 {
    if velocity.x.is_nan() || velocity.y.is_nan() || velocity.z.is_nan() {
        return Vec3::ZERO;
    }
    Vec3::new(
        velocity.x.clamp(-0.4, 0.4),
        velocity.y,
        velocity.z.clamp(-0.4, 0.4),
    )
}

/// The entity id a vehicle's riders point at, for the targets that carry some.
fn vehicle_id(t: Target) -> Option<u32> {
    super::native_entities::target_id(t)
}

#[cfg(test)]
#[path = "vehicle_teleport/teleport_cross_tests.rs"]
mod teleport_cross_tests;

/// What the clicked mob left behind when a reward function took it to another level.
pub(super) struct LeftMob {
    view: EntityView,
    uuid: Option<[i32; 4]>,
    /// The block under it if `/tp` took the mob itself and now lands it, until that happens.
    landing: Option<Option<[i32; 3]>>,
}

impl LeftMob {
    /// The pet sits down after it left.
    pub(super) fn sit(&mut self) {
        if let Some(Tag::Compound(tag)) = &mut self.view.nbt {
            tag.insert("Sitting".into(), Tag::Byte(1));
        }
    }
}

impl Game<'_> {
    pub(super) fn cart_dismount_mob(
        &self,
        vehicle: u32,
        rider: &horizon_client::mobs::Mob,
    ) -> Option<Vec3> {
        self.cart_dismount_point_from(self.cart_object(vehicle)?, rider)
            .map(|(at, _)| at)
    }

    /// The live tick snapshot may have moved beyond the cart's owning slot.
    /// The spot, and the pose the rider takes there: standing when the
    /// search beside the cart finds room, standing on top of it too when it
    /// fits under the ceiling there (`findCeilingFrom`, as the player
    /// search checks), unchanged when it does not.
    pub(super) fn cart_dismount_point_from(
        &self,
        cart: &super::minecarts::Minecart,
        rider: &horizon_client::mobs::Mob,
    ) -> Option<(Vec3, Option<crate::pose::Pose>)> {
        // The search returns the standing pose, so a candidate must fit the
        // standing box, not the rider's current-pose box.
        let (stand_width, stand_height, _) = rider.dims_in_pose(mod_api::Pose::Standing);
        let (position, standing) = horizon_gameplay::vehicle_teleport::cart_dismount(
            cart,
            self.minecart_improvements(),
            stand_width,
            stand_height,
            |pos| self.block_collision_shape(pos),
            |bounds| self.can_dismount_to(bounds),
        );
        Some((position, standing.then_some(crate::pose::Pose::Standing)))
    }

    /// Mob `id` as `Mob.removeAfterChangingDimensions` leaves it, off its vehicle too.
    pub(super) fn left_mob(&self, id: u32) -> Option<Mob> {
        let mut mob = self.mobs.iter().find(|m| m.id == id).cloned()?;
        mob.extra.mount = None;
        mob.extra.passenger = false;
        mob.extra.leash = None;
        mob.extra.equipment = Default::default();
        Some(mob)
    }

    /// The mob that the click in progress is on, when it first leaves this level with `root`: where
    /// it stood, off its vehicle and without riders, lead or items
    /// (`Mob.removeAfterChangingDimensions`). A lead whose holder is not found yet stays
    /// (`Leashable.dropLeash`).
    fn keep_clicked_mob(&mut self, root: u32) {
        let Some((id, None)) = self.clicked_mob else {
            return;
        };
        if !self.passenger_tree(root).contains(&id) {
            return;
        }
        let Some(mut mob) = self.left_mob(id) else {
            return;
        };
        let view = self.removed_mob_entity(&mob);
        mob.on_ground = true;
        let landing = (id == root).then(|| {
            let found = mob.supporting_query().and_then(|(area, from)| {
                self.mob_world_base_without_teams(&[])
                    .supporting_block(area, from)
            });
            if found.is_some() || mob.on_ground_no_blocks {
                found
            } else {
                mob.supporting
            }
        });
        let left = LeftMob {
            view,
            uuid: self.persist.uuid_of(id),
            landing,
        };
        self.clicked_mob = Some((id, Some(Box::new(left))));
    }

    /// The end of `TeleportCommand.performTeleport` for a clicked mob it sent to another level: it
    /// works on the entity that stayed behind (`tp_lands` in the same level).
    pub(super) fn clicked_mob_lands(&mut self, t: Target) {
        let Some((id, Some(left))) = &mut self.clicked_mob else {
            return;
        };
        if t != Target::Mob(*id) {
            return;
        }
        let Some(support) = left.landing.take() else {
            return;
        };
        let view = &mut left.view;
        if view.fall_flying {
            return;
        }
        view.on_ground = true;
        view.supporting_block = support;
        if let Some(movement) = &mut view.movement {
            movement.per_tick[1] = 0.0;
        }
        if let Some(Tag::Compound(tag)) = &mut view.nbt {
            tag.insert("OnGround".into(), Tag::Byte(1));
            if let Some(Tag::List(motion)) = tag.get_mut(&"Motion".into())
                && let Some(y) = motion.get_mut(1)
            {
                *y = Tag::Double(0f64.to_bits());
            }
        }
    }

    /// The clicked mob that left, with the scores and the team that the scoreboard has for it now.
    pub(super) fn left_mob_entity(&self, left: &LeftMob) -> EntityView {
        let mut view = left.view.clone();
        if let Some(uuid) = left.uuid {
            self.refresh_board_view(&mut view, &horizon_client::save::uuid_text(uuid));
        }
        view
    }
    /// Gives `view` the scores and the team that the scoreboard has for `holder` now.
    pub(super) fn refresh_board_view(&self, view: &mut EntityView, holder: &str) {
        view.team = self
            .score
            .board
            .players_team(holder)
            .map(|t| t.name.clone());
        if view.scores.is_some() {
            view.scores = Some(self.holder_scores(holder));
        }
    }

    /// `Entity.teleportCrossDimension` retains its ordered passenger list before
    /// ejecting riders. Dismounting also seats their own passengers again.
    fn prepare_vehicle_transition(&mut self, root: u32) {
        let riders = self.mob_passenger_ids(root);
        if riders.is_empty() {
            return;
        }
        let slots = self.ordered_passenger_slots(root);
        for &rider in riders.iter().rev() {
            self.dismount_mob(rider);
        }
        for rider in riders {
            self.prepare_vehicle_transition(rider);
            if let Some(m) = self.mob_object_mut(rider) {
                // Preserve the tree for serialization after all transitions
                // have used the positions left by ejectPassengers.
                m.extra.mount = Some(root);
                m.extra.passenger = true;
            }
        }
        // Dismounting removes live slots. Restoring only mob mounts would append
        // those riders after every other kind when the transfer tree is captured.
        self.persist.passenger_slots.insert(root, slots);
    }

    /// `Entity.teleportPassengers` on a mob dismounted during a transition.
    pub(super) fn snap_mob_passengers(&mut self, root: u32) {
        use horizon_client::mobs::riders;
        let Some(vehicle) = self.mob_object(root) else {
            return;
        };
        let (position, yaw, width, vehicle_box) = (
            vehicle.position,
            vehicle.yaw,
            vehicle.width(),
            vehicle.bounds(),
        );
        let children = self.seated_passengers(root);
        for (seat, &(_, id, player)) in children.iter().enumerate() {
            if player {
                continue;
            }
            let Some(m) = self.mob_object(id) else {
                continue;
            };
            let attachment = Self::mob_passenger_attachment(
                self.mob_object(root).unwrap(),
                m,
                seat,
                children.len(),
            );
            let offset = riders::vehicle_attachment(m, width);
            let m = self.mob_object_mut(id).unwrap();
            m.seated(root, offset, vehicle_box);
            m.position = riders::seat(attachment, offset, position, yaw);
            m.previous = m.position;
        }
        for (_, child, player) in children {
            if !player {
                self.snap_mob_passengers(child);
            }
        }
    }

    /// `PositionMoveRotation.of(entity).deltaMovement()`: the motion a
    /// transition that keeps it (`TeleportMotion::Keep`) carries over, a
    /// minecart's clamped (`cart_known_movement`). None for a player, whose
    /// client holds its motion, and an entity no level holds.
    pub(in crate::game) fn transition_motion(&mut self, t: Target) -> Option<Vec3> {
        let id = super::native_entities::target_id(t)?;
        let motion = self
            .in_target_level(t, |g| {
                let h = g.native_walk_entity(id)?;
                Some(with_entity!(g, h, e => e.velocity()))
            })
            .flatten()?;
        Some(if matches!(t, Target::Cart(_)) {
            cart_known_movement(motion)
        } else {
            motion
        })
    }
    /// After a teleport placed `t` in its level: `motion` is its motion again
    /// (`Entity.teleportSetPosition` with `Relative.DELTA`).
    pub(in crate::game) fn restore_transition_motion(&mut self, t: Target, motion: Vec3) {
        let Some(id) = super::native_entities::target_id(t) else {
            return;
        };
        let _ = self.in_target_level(t, |g| {
            if let Some(h) = g.native_walk_entity(id) {
                with_entity_mut!(g, h, e => *e.velocity_mut() = motion);
            }
        });
    }

    /// The cross-level teleport of a command's or a mod's target: a general
    /// entity tree carries itself across (identity kept, join identity new)
    /// and always answers; an entity that changes level alone answers; a
    /// vehicle tree answers only when it moved. `None` leaves the target to
    /// the caller's player path.
    pub(in crate::game) fn teleport_target_across(
        &mut self,
        target: Target,
        destination: super::Dim,
        at: [f64; 3],
        rotation: Option<[f32; 2]>,
        turn_riders: bool,
        motion: TeleportMotion,
    ) -> horizon_client::Result<Option<bool>> {
        if let Target::General(id) = target {
            // The command source can be in a different level from the selected
            // entity. Only a genuinely same-level request may fall through to
            // placement; a refused transfer must never move the source row.
            return self
                .in_target_level(target, |game| {
                    if game.dim == destination {
                        return Ok(Some(false));
                    }
                    if !game.teleport_general_tree_across(id, destination, at)? {
                        return Err("cannot change the level of a general passenger".into());
                    }
                    Ok(Some(true))
                })
                .unwrap_or_else(|| Err("general entity is no longer in its level".into()));
        }
        if let Some(moved) =
            self.teleport_lone_across(target, destination, at, rotation, turn_riders, motion)?
        {
            return Ok(Some(moved));
        }
        Ok(self
            .teleport_vehicle_across(target, destination, at, rotation, turn_riders, motion)?
            .then_some(true))
    }

    /// `Entity.teleportCrossDimension` for an entity that changes level alone
    /// (`lone_traveller_box`: an item, a primed TNT, a trident, a firework, an
    /// experience orb, an arrow or another saved projectile): saved, removed
    /// from its level, and recreated at `at` in `destination` under a new id,
    /// its stack, owner, thrower and portal cooldown kept (`restoreFrom`), its
    /// motion as `motion` says, turned to `rotation` when there is one. None
    /// for a target of another kind, or one that carries more than players;
    /// Some(false) for one no level holds, one already in `destination`, or one
    /// with no saved form;
    /// Some(true) when it moved, or a mod canceled the travel
    /// (`entity_travel_to_dimension`) and it stayed.
    fn teleport_lone_across(
        &mut self,
        target: Target,
        destination: super::Dim,
        at: [f64; 3],
        rotation: Option<[f32; 2]>,
        turn_riders: bool,
        motion: TeleportMotion,
    ) -> horizon_client::Result<Option<bool>> {
        let (Target::Item(id)
        | Target::Tnt(id)
        | Target::Trident(id)
        | Target::Rocket(id)
        | Target::Orb(id)
        | Target::Projectile(id)
        | Target::Stand(id)
        | Target::Frame(id)
        | Target::Painting(id)
        | Target::Falling(id)
        | Target::Cushion(id)
        | Target::Other(id)
        | Target::Fangs(id)
        | Target::Crystal(id)
        | Target::Dragon(id)
        | Target::Spawner(id)
        | Target::Cloud(id)) = target
        else {
            return Ok(None);
        };
        self.in_target_level(target, |game| {
            let source = game.dim;
            if source == destination || game.lone_traveller_box(id).is_none() {
                return Ok(Some(false));
            }
            // Entity.teleportCrossDimension carries the riders. The players come
            // along below; any other rider makes it a vehicle tree.
            if !game.ordered_passenger_slots(id).is_empty() {
                return Ok(None);
            }
            if !game.entity_may_travel(id, destination, super::server_travel::TravelCause::Teleport)
            {
                return Ok(Some(true));
            }
            // Open the destination before removing the entity.
            game.enter_level(destination)?;
            game.enter_level(source)?;
            let cooldown = game
                .portals
                .level
                .entities
                .get(&id)
                .map_or(0, |s| s.cooldown);
            let from = game.target_position(target);
            let players = game.players_aboard(&[id]);
            let left = game.leaving_entities(&[id]);
            let Some((mut tag, state)) = game.take_lone_traveller(id) else {
                return Ok(Some(false));
            };
            game.left_entities.extend(left);
            game.native_leaves_flush();
            let before = horizon_client::entity_nbt::rotation(&tag);
            let [yaw, pitch] = before;
            // PositionMoveRotation.calculateAbsolute: an axis the teleport
            // does not set keeps the entity's own, the pitch is clamped.
            let [yaw, pitch] = rotation.map_or([yaw, pitch], |[y, p]| {
                [
                    if y.is_finite() { y } else { yaw },
                    absolute_pitch(p).unwrap_or(pitch),
                ]
            });
            let kept = match motion {
                TeleportMotion::Keep => horizon_client::entity_nbt::motion(&tag),
                TeleportMotion::KeepAxes(relative) => super::commands::teleport_velocity(
                    horizon_client::entity_nbt::motion(&tag),
                    relative,
                    false,
                ),
                TeleportMotion::Stop => Vec3::ZERO,
            };
            let to = Vec3::new(at[0], at[1], at[2]);
            super::nether_portal::set_arrival_pose(&mut tag, to, kept, [yaw, pitch], [0.0, 0.0]);
            if matches!(
                target,
                Target::Frame(_) | Target::Painting(_) | Target::Cushion(_)
            ) && let Tag::Compound(c) = &mut tag
            {
                c.insert(
                    "block_pos".into(),
                    Tag::IntArray(at.map(|v| v.floor() as i32).to_vec()),
                );
            }
            if let Tag::Compound(c) = &mut tag {
                c.insert("PortalCooldown".into(), Tag::Int(cooldown));
            }
            // ServerLevel.addDuringTeleport: a fresh add, not loaded from disk.
            super::persist::mark_fresh(&mut tag);
            game.enter_level(destination)?;
            let uuid = horizon_client::entity_nbt::uuid(&tag);
            game.spawn_teleported_entity(Self::chunk_of(to), tag.into(), Some(state));
            let arrived = uuid.and_then(|uuid| game.vehicle_by_uuid(uuid));
            if let Some(from) = from {
                let turned = rotation.filter(|_| turn_riders);
                for (conn, own, look, _) in players {
                    let own = passenger_destination(
                        Vec3::new(from[0], from[1], from[2]),
                        to,
                        Vec3::new(own[0], own[1], own[2]),
                    );
                    let own = match arrived {
                        Some(_) => own,
                        None => game.off_removed_vehicle(conn, own, to.y),
                    };
                    game.level_teleports
                        .push(super::server_travel::LevelTeleport {
                            conn,
                            dim: destination,
                            from: None,
                            at: [own.x, own.y, own.z],
                            rotation: Some(
                                turned
                                    .map_or(look, |after| passenger_rotation(before, after, look)),
                            ),
                            vehicle: arrived,
                            hurt: None,
                        });
                }
            }
            game.enter_level(source)?;
            game.teleport_spectators_of(
                &[id],
                &super::server_travel::Along {
                    to: destination,
                    at: Some(at),
                    rotation: Some([yaw, pitch]),
                    portal: None,
                },
            );
            Ok(Some(true))
        })
        .unwrap_or(Ok(Some(false)))
    }

    /// `LivingEntity.dismountVehicle` for the player `conn`, seated at `at`, whose vehicle at height `y`
    /// was removed as it arrived in this level: an item that merged into a larger stack.
    fn off_removed_vehicle(&self, conn: u32, at: Vec3, y: f64) -> Vec3 {
        let Some(guest) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return at;
        };
        let size = guest.dimensions();
        self.removed_vehicle_dismount_point(at, size.width.into(), size.height.into(), y)
    }

    /// The players riding one of `vehicles`: their connection, position, rotation and mount.
    fn players_aboard(&self, vehicles: &[u32]) -> Vec<(u32, [f64; 3], [f32; 2], u32)> {
        let mut players = Vec::new();
        // A command runs with its source player swapped out of the hub.
        if let Some(mount) = self.riding.filter(|id| vehicles.contains(id))
            && let (Some(conn), Some(player)) = (self.lan_acting, self.player.as_ref())
        {
            let at = player.position;
            players.push((conn, [at.x, at.y, at.z], [self.yaw, self.pitch], mount));
        }
        if let Some(host) = self.lan.as_ref() {
            for guest in &host.hub.guests {
                if Some(guest.conn) != self.lan_acting
                    && let Some(mount) = guest.vehicle.filter(|id| vehicles.contains(id))
                {
                    players.push((guest.conn, guest.position, [guest.yaw, guest.pitch], mount));
                }
            }
        }
        players
    }

    /// `Entity.teleportCrossDimension`: carry a command's entire vehicle tree
    /// into the destination level, retaining UUIDs and the passengers' mounts,
    /// the root's motion as `motion` says.
    pub(super) fn teleport_vehicle_across(
        &mut self,
        target: Target,
        destination: super::Dim,
        at: [f64; 3],
        rotation: Option<[f32; 2]>,
        turn_riders: bool,
        motion: TeleportMotion,
    ) -> horizon_client::Result<bool> {
        let Some(root) = vehicle_id(target) else {
            return Ok(false);
        };
        self.in_target_level(target, |game| {
            let source = game.dim;
            if source == destination {
                return Ok(false);
            }
            // Refused passengers are dismounted and remain in the source level.
            if !game.tree_may_travel(root, destination) {
                return Ok(true);
            }
            // Open the destination before changing or removing any entity.
            game.enter_level(destination)?;
            game.enter_level(source)?;
            if game
                .mobs
                .iter()
                .any(|m| m.id == root && m.extra.mount.is_some())
            {
                game.dismount_mob(root);
            }
            game.prepare_vehicle_transition(root);
            game.keep_clicked_mob(root);
            let before = game.passenger_tree(root);
            let mut left = game.leaving_entities(&before);
            let kept = match motion {
                TeleportMotion::Keep => game.transition_motion(target),
                TeleportMotion::KeepAxes(relative) => game
                    .transition_motion(target)
                    .map(|motion| super::commands::teleport_velocity(motion, relative, false)),
                TeleportMotion::Stop => None,
            };
            let from =
                game.place_teleport_in_level(target, at, rotation, [false; 3], turn_riders, false);
            if let Some(from) = from
                && game.options.dedicated.is_some()
            {
                game.native_entity_teleport(game.dim.id(), root, from, at);
            }
            match kept {
                Some(kept) => game.restore_transition_motion(target, kept),
                None => game.teleport_stops(target),
            }
            let tree = game.passenger_tree(root);
            // A mod's hook can take a rider off, who then stays.
            let stays = |id: u32| !tree.contains(&id) && game.level_entity(id as i32).is_some();
            left.retain(|(t, _)| !super::native_entities::target_id(*t).is_some_and(stays));
            if let Some((id, _)) = game.clicked_mob
                && before.contains(&id)
                && stays(id)
            {
                game.clicked_mob = Some((id, None));
            }
            // NBT and runtime ownership come from the same ordered object walk,
            // including off-level mobs and riders of every other live kind.
            let (tag, state) = game
                .take_vehicle_tree_transfer(root)
                .ok_or("missing vehicle object tree")?;
            let players: Vec<_> = (game.players_aboard(&tree).into_iter())
                .map(|player| {
                    let mount = game.level_entity(player.3 as i32);
                    let height = mount.and_then(|t| game.target_position(t)).map(|at| at[1]);
                    (player, height)
                })
                .collect();
            // The tree changes level, as `Entity.changeDimension` does.
            for id in &tree {
                game.note_leave(*id, mod_api::LeaveReason::ChangedDimension, None);
            }
            let knots = game.lead_fences_of(&tree);
            game.mobs.retain(|m| !tree.contains(&m.id));
            game.persist.off_level.retain(|id, _| !tree.contains(id));
            game.boats.retain(|b| !tree.contains(&b.id));
            game.carts.retain(|c| !tree.contains(&c.id));
            // Mobs, boats and carts above, the other riders and every id's
            // container, lead and identity here.
            game.take_passenger_entities(&tree, true);
            game.left_entities.extend(left);
            for knot in knots {
                game.notify_knot_leashee_removed(Some(knot), 0);
            }
            game.native_leaves_flush();
            game.enter_level(destination)?;
            // restoreFrom reloads saved state into fresh entities, rather than
            // retaining navigation paths or goals from the old level.
            let restored_objects = game
                .restore_vehicle_tree_state(tag, state)
                .ok_or("could not restore vehicle tree")?;
            // AbstractHorse.addPassenger snaps a reattached passenger to the
            // new horse's getViewYRot(0) / getViewXRot(0). A fresh living
            // entity's previous head yaw is still zero, before its first tick.
            let new_root = restored_objects.root;
            let mounts: Vec<_> = game.mob_objects().map(|m| (m.id, m.extra.mount)).collect();
            let restored = super::persist::vehicle_tree(new_root, &mounts);
            let horses: Vec<_> = game
                .mob_objects()
                .filter(|m| restored.contains(&m.id) && is_horse(m.species()))
                .map(|m| (m.id, m.head_pitch))
                .collect();
            for (horse, pitch) in horses {
                for id in game.mob_passenger_ids(horse) {
                    let Some(rider) = game.mob_object_mut(id) else {
                        continue;
                    };
                    rider.yaw = 0.0;
                    rider.previous_yaw = 0.0;
                    rider.head_pitch = pitch;
                    rider.previous_head_pitch = pitch;
                }
            }
            for ((conn, at, rotation, mount), height) in players {
                let vehicle = restored_objects.by_source.get(&mount).copied();
                let at = match (vehicle, height) {
                    (None, Some(y)) => {
                        let off = game.off_removed_vehicle(conn, Vec3::new(at[0], at[1], at[2]), y);
                        [off.x, off.y, off.z]
                    }
                    _ => at,
                };
                game.level_teleports
                    .push(super::server_travel::LevelTeleport {
                        conn,
                        dim: destination,
                        from: None,
                        at,
                        rotation: Some(rotation),
                        vehicle,
                        hurt: None,
                    });
            }
            game.native_joins_flush(false, 0);
            game.enter_level(source)?;
            game.teleport_spectators_of(
                &tree,
                &super::server_travel::Along {
                    to: destination,
                    at: Some(at),
                    rotation,
                    portal: None,
                },
            );
            Ok(true)
        })
        .unwrap_or(Ok(false))
    }

    /// Whether the vehicle `root` and the server players riding it (or what it
    /// carries) may all travel to `destination` by a teleport
    /// (`entity_travel_to_dimension`).
    fn tree_may_travel(&mut self, root: u32, destination: super::Dim) -> bool {
        self.entity_may_travel(
            root,
            destination,
            super::server_travel::TravelCause::Teleport,
        )
    }

    /// `BlockAttachedEntity.setPos`: a frame or painting moves to the block
    /// holding the position; its bounds follow from it.
    pub(super) fn teleport_hanging(&mut self, t: Target, v: Vec3) {
        let pos = [v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32];
        match t {
            Target::Frame(id) => {
                if let Some(f) = self.item_frames.iter_mut().find(|f| f.id == id) {
                    f.pos = pos;
                }
            }
            Target::Painting(id) => {
                if let Some(p) = self.paintings.iter_mut().find(|p| p.id == id) {
                    p.pos = pos;
                }
            }
            _ => {}
        }
    }

    /// `Entity.teleportSameDimension`: after `t` moved from `from` to `to`, its
    /// riders move by the same offset, and to the angles the vehicle was
    /// placed at when it turned (`calculatePassengerTransition`), staying
    /// seated and recursive. The player in place and the hub's guests (a guest
    /// also gets its own position packet, as `ServerPlayer.teleport` sends one
    /// for a passenger).
    pub(super) fn teleport_passengers(
        &mut self,
        t: Target,
        from: [f64; 3],
        to: [f64; 3],
        rotation: Option<PlacedRotation>,
    ) {
        let Some(id) = vehicle_id(t) else {
            return;
        };
        let (old, new) = (
            Vec3::new(from[0], from[1], from[2]),
            Vec3::new(to[0], to[1], to[2]),
        );
        self.move_riders(id, old, new, rotation);
    }
    fn move_riders(
        &mut self,
        vehicle: u32,
        old: Vec3,
        new: Vec3,
        rotation: Option<PlacedRotation>,
    ) {
        let mut riders = self.ordered_live_passengers(vehicle);
        for id in self.mob_passenger_ids(vehicle) {
            if !riders.contains(&id) {
                riders.push(id);
            }
        }
        let mut guest_steps = Vec::new();
        for id in riders {
            let mut carried = None;
            if self.mob_object(id).is_none() {
                // A rider that is not a mob: moved by its own kind's writer.
                if let Some(target) = self.level_entity(id as i32)
                    && (!matches!(target, Target::General(_))
                        || self.native_vehicle_id(target) == Some(vehicle))
                    && let Some(at) = self.target_position(target)
                {
                    let at = passenger_destination(old, new, Vec3::new(at[0], at[1], at[2]));
                    let turn = rotation.map(|placed| {
                        passenger_rotation(
                            placed.before,
                            placed.after,
                            self.target_rotation(target),
                        )
                    });
                    if matches!(target, Target::Frame(_) | Target::Painting(_)) {
                        self.place_saved_passenger(target, at);
                        self.move_riders(id, old, new, rotation);
                    } else {
                        // This existing writer also carries this rider's descendants.
                        self.teleport_to_in_level(
                            target,
                            [at.x, at.y, at.z],
                            turn,
                            [false; 3],
                            true,
                            false,
                        );
                    }
                }
                continue;
            }
            if let Some(m) = self.mob_object_mut(id) {
                let from = m.position;
                m.position = passenger_destination(old, new, m.position);
                m.previous = m.position;
                carried = Some((from, m.position));
                // Entity.calculatePassengerTransition turns the rider with the
                // vehicle, then Entity.teleportSetPosition keeps the old angles
                // for the interpolation.
                if let Some(placed) = rotation {
                    let [yaw, pitch] =
                        passenger_rotation(placed.before, placed.after, [m.yaw, m.head_pitch]);
                    m.yaw = yaw;
                    m.body_yaw = yaw;
                    m.head_yaw = yaw;
                    m.head_pitch = pitch;
                    m.previous_yaw = yaw;
                    m.previous_head_pitch = pitch;
                }
            }
            // Each rider's `teleportSetPosition` is a position update of its own.
            if let Some((from, to)) = carried {
                self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
                // `Entity.teleport` walks no distance for a carried rider either.
                self.sculk_mob_teleported(id, to);
            }
            self.move_riders(id, old, new, rotation);
        }
        if self.riding == Some(vehicle)
            && let Some(p) = self.player.as_mut()
        {
            let from = p.position;
            p.position = passenger_destination(old, new, p.position);
            p.teleported = true;
            self.previous_position = p.position;
            let (to, own) = (p.position, self.own_entity_id());
            if let Ok(own) = u32::try_from(own) {
                self.entity_section_step(own, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
        }
        if let Some(placed) = rotation
            && self.riding == Some(vehicle)
        {
            let [yaw, pitch] =
                passenger_rotation(placed.before, placed.after, [self.yaw, self.pitch]);
            if yaw.is_finite() {
                self.yaw = yaw;
            }
            if pitch.is_finite() {
                self.pitch = pitch;
            }
        }
        let [yaw, pitch] = self.vehicle_rotation(vehicle);
        if let Some(host) = self.lan.as_mut() {
            for i in 0..host.hub.guests.len() {
                if host.hub.guests[i].vehicle != Some(vehicle) {
                    continue;
                }
                // Entity.sendTeleportTransitionToRidingPlayers: the rider's
                // client moves the vehicle it drives itself, so it hears the
                // vehicle's teleport (else its next MoveVehicle undoes it).
                host.hub.guests[i].send(&C::TeleportEntity(play::TeleportEntity {
                    id: vehicle as i32,
                    position: [new.x, new.y, new.z],
                    delta: [0.0; 3],
                    yaw,
                    pitch,
                    relatives: 0,
                    on_ground: false,
                }));
                if let Some(placed) = rotation {
                    host.hub.guests.update(i, |g| {
                        let [yaw, pitch] =
                            passenger_rotation(placed.before, placed.after, [g.yaw, g.pitch]);
                        g.yaw = yaw;
                        g.head_yaw = yaw;
                        g.pitch = pitch;
                    });
                }
                let id = host.hub.guests[i].entity_id as u32;
                let g = host.hub.guests[i].position;
                let from = Vec3::new(g[0], g[1], g[2]);
                let at = passenger_destination(old, new, Vec3::new(g[0], g[1], g[2]));
                if rotation.is_some() {
                    // A rider turned with its vehicle: its position packet
                    // carries the new rotation and keeps its motion.
                    host.hub.teleport_rider(i, [at.x, at.y, at.z]);
                } else {
                    host.hub.teleport_keeping_motion(i, [at.x, at.y, at.z]);
                }
                guest_steps.push((id, from, at));
            }
        }
        for (id, from, to) in guest_steps {
            self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
        }
    }

    /// A vehicle's yaw and pitch, for the riders' teleport packet.
    fn vehicle_rotation(&self, id: u32) -> [f32; 2] {
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            [b.yaw, b.pitch]
        } else if let Some(c) = self.carts.iter().find(|c| c.id == id) {
            [c.yaw, c.pitch]
        } else if let Some(m) = self.mob_object(id) {
            [m.yaw, m.head_pitch]
        } else if let Some(row) = self.general_row(id) {
            row.rotation
        } else {
            [0.0, 0.0]
        }
    }

    /// `Entity.forceSetRotation`: yaw, head yaw, pitch and their old values
    /// only. Position, motion, the vehicle and the riders stay.
    pub(super) fn set_rotation(&mut self, t: Target, rotation: [f32; 2]) {
        let _ = self.in_target_level(t, |g| g.set_rotation_in_level(t, rotation));
    }
    fn set_rotation_in_level(&mut self, t: Target, [yaw, pitch]: [f32; 2]) {
        let pitch = absolute_pitch(pitch);
        if let Some(left) = self.left_entity_mut(t) {
            left.turn(yaw, pitch);
            return;
        }
        match t {
            Target::Guest(_) => {
                self.for_player(t, |g| {
                    g.set_rotation_in_level(Target::Player, [yaw, pitch.unwrap_or(f32::NAN)])
                });
            }
            Target::Player => {
                if yaw.is_finite() {
                    self.yaw = yaw;
                }
                if let Some(pitch) = pitch {
                    self.pitch = pitch;
                }
                // A server's player hears the turn alone when its turn ends.
                self.rotation_forced = self.lan_acting.is_some();
            }
            Target::Mob(id) => {
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                    if yaw.is_finite() {
                        m.yaw = yaw;
                        m.body_yaw = yaw;
                        m.head_yaw = yaw;
                    }
                    if let Some(pitch) = pitch {
                        m.head_pitch = pitch;
                    }
                    m.previous_yaw = m.yaw;
                    m.previous_head_pitch = m.head_pitch;
                }
            }
            Target::Other(id) => {
                if let Some(i) = self.others.iter().position(|e| e.id == id) {
                    self.others.update(i, |o| {
                        if yaw.is_finite() {
                            o.yaw = yaw;
                        }
                        if let Some(pitch) = pitch {
                            o.pitch = pitch;
                        }
                    });
                }
            }
            Target::Stand(id) if yaw.is_finite() => {
                if let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) {
                    a.yaw = yaw;
                    if let Some(pitch) = pitch {
                        a.pitch = pitch;
                    }
                    a.previous_yaw = yaw;
                    a.previous_pitch = a.pitch;
                }
            }
            Target::Boat(id) if yaw.is_finite() => {
                if let Some(i) = self.boats.iter().position(|b| b.id == id) {
                    self.boats.update(i, |b| {
                        b.yaw = yaw;
                        if let Some(pitch) = pitch {
                            b.pitch = pitch;
                        }
                        b.previous_yaw = yaw;
                        b.previous_pitch = b.pitch;
                    });
                }
            }
            Target::Cart(id) if yaw.is_finite() => {
                if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                    self.carts.update(i, |c| {
                        c.yaw = yaw;
                        if let Some(pitch) = pitch {
                            c.pitch = pitch;
                        }
                    });
                }
            }
            Target::Item(id) if yaw.is_finite() => {
                if let Some(i) = self.dropped.iter().position(|e| e.id == id) {
                    self.dropped.update(i, |item| {
                        if yaw.is_finite() {
                            item.rotation[0] = yaw;
                        }
                        if let Some(pitch) = pitch {
                            item.rotation[1] = pitch;
                        }
                    });
                }
            }
            Target::Orb(id) if yaw.is_finite() => {
                if let Some(o) = self.orbs.iter_mut().find(|o| o.id == id) {
                    o.rotation[0] = yaw;
                    if let Some(pitch) = pitch {
                        o.rotation[1] = pitch;
                    }
                }
            }
            Target::Projectile(id) if yaw.is_finite() => {
                if let Some(i) = self.creatures.projectiles.iter().position(|p| p.id == id) {
                    self.creatures.projectiles.update(i, |p| {
                        p.yaw = yaw;
                        if let Some(pitch) = pitch {
                            p.pitch = pitch;
                        }
                        p.previous_yaw = p.yaw;
                        p.previous_pitch = p.pitch;
                    });
                }
            }
            Target::Fangs(id) if yaw.is_finite() => {
                if let Some(i) = self.fangs.list.iter().position(|e| e.id == id) {
                    self.fangs.list.update(i, |f| {
                        f.yaw = yaw;
                    });
                }
            }
            // The kinds below: `Entity.forceSetRotation` sets every entity's
            // yRot/xRot (and their old values), and `Entity.saveWithoutId`
            // writes that pair as `Rotation`. Each arm turns the slot the
            // kind's save reads its `Rotation` from, where it has one.
            Target::Tnt(id) => {
                if let Some(t) = self.tnts.iter_mut().find(|t| t.id == id) {
                    t.set_rotation([yaw, pitch.unwrap_or(f32::NAN)]);
                }
            }
            Target::Falling(id) => {
                if let Some(i) = self.falling.iter().position(|f| f.id == id) {
                    self.falling
                        .update(i, |f| f.set_rotation([yaw, pitch.unwrap_or(f32::NAN)]));
                }
            }
            Target::Rocket(id) => {
                if let Some(r) = self.rockets.iter_mut().find(|r| r.id == id) {
                    r.set_rotation([yaw, pitch.unwrap_or(f32::NAN)]);
                }
            }
            Target::Trident(id) => {
                if let Some(t) = self.tridents.iter_mut().find(|t| t.id == id) {
                    t.set_rotation([yaw, pitch.unwrap_or(f32::NAN)]);
                }
            }
            Target::Crystal(id) => {
                if let Some(c) = self.crystals.iter_mut().find(|c| c.id == id) {
                    if yaw.is_finite() {
                        c.rotation[0] = yaw;
                    }
                    if let Some(pitch) = pitch {
                        c.rotation[1] = pitch;
                    }
                }
            }
            // The dragon model keeps no pitch: its save writes 0.0, as a
            // loaded pitch is dropped there too.
            Target::Dragon(id) => {
                if let Some(d) = self.dragon.get_mut(id)
                    && yaw.is_finite()
                {
                    d.yaw = yaw;
                    d.previous_yaw = yaw;
                }
            }
            Target::Cushion(id) => {
                // `cushion_to_nbt`: the yaw is the cushion's, the pitch stays
                // in its saved compound, as loaded.
                let mut cushion_yaw = None;
                if let Some(c) = self.cushions.iter_mut().find(|c| c.id == id) {
                    if yaw.is_finite() {
                        c.yaw = yaw;
                    }
                    cushion_yaw = Some(c.yaw);
                }
                if let (Some(pitch), Some(yaw)) = (pitch, cushion_yaw) {
                    self.write_raw_rotation(id, [yaw, pitch]);
                }
            }
            Target::Cloud(id) => {
                // A cloud's model has no rotation slot: its saved compound
                // holds it, where `/data get` and the save read it.
                if self.breath_clouds.iter().any(|c| c.id == id) {
                    let cur = self
                        .persist
                        .raw
                        .get(&id)
                        .map_or([0.0, 0.0], horizon_client::entity_nbt::loaded_rotation);
                    self.write_raw_rotation(
                        id,
                        [
                            if yaw.is_finite() { yaw } else { cur[0] },
                            pitch.unwrap_or(cur[1]),
                        ],
                    );
                }
            }
            Target::Spawner(id) => {
                // The spawner's saved compound holds its rotation (normalized
                // at load); its save writes it back from there.
                if let Some(i) = self.ominous_spawners.iter().position(|e| e.id == id) {
                    self.ominous_spawners.update(i, |s| {
                        let cur = s
                            .raw
                            .as_deref()
                            .map_or([0.0, 0.0], horizon_client::entity_nbt::loaded_rotation);
                        let rotation = [
                            if yaw.is_finite() { yaw } else { cur[0] },
                            pitch.unwrap_or(cur[1]),
                        ];
                        let raw = s.raw.get_or_insert_with(|| {
                            Box::new(Tag::Compound(horizon_core::nbt::Compound::new()))
                        });
                        if let Tag::Compound(map) = &mut **raw {
                            map.insert(
                                "Rotation".into(),
                                Tag::List(
                                    rotation
                                        .iter()
                                        .map(|v| {
                                            Tag::Float(if *v == 0.0 { 0 } else { v.to_bits() })
                                        })
                                        .collect(),
                                ),
                            );
                        }
                    });
                }
            }
            Target::General(id) => {
                if let Some(row) = self
                    .resident_entities
                    .general
                    .rows
                    .iter_mut()
                    .find(|row| row.id == id)
                {
                    if yaw.is_finite() {
                        row.rotation[0] = yaw;
                    }
                    if let Some(pitch) = pitch {
                        row.rotation[1] = pitch;
                    }
                    row.previous_rotation = row.rotation;
                }
            }
            Target::Painting(id) => {
                // `Painting.readAdditionalSaveData` -> `HangingEntity.setDirection`
                // rewrites the yaw from the facing on load but leaves the pitch
                // as loaded, so the pitch alone persists: it lives in the saved
                // compound, where `painting_to_nbt` reads it. The yaw a turn
                // sets is transient in vanilla too (dropped at the next load).
                if let Some(pitch) = pitch
                    && self.paintings.iter().any(|p| p.id == id)
                {
                    let cur = self
                        .persist
                        .raw
                        .get(&id)
                        .map_or([0.0, pitch], horizon_client::entity_nbt::loaded_rotation);
                    self.write_raw_rotation(id, [cur[0], pitch]);
                }
            }
            // No turn survives (or is modelled) for these kinds:
            // - `ItemFrame.setDirection` rewrites yaw and pitch from the facing
            //   on load (`readAdditionalSaveData`), and the frame's bounds,
            //   facing and item rotation never follow yRot/xRot; the saved
            //   `Rotation` is the facing's, as vanilla's is after load.
            // - A fishing hook keeps no saved form here (`/data get` answers
            //   none) and its flight recomputes the angles from its motion;
            //   only a mod's handle names one.
            // - A dragon part is unsaved (`shouldBeSaved` false) and is placed
            //   by its dragon each tick.
            // - A natural leash knot is left out by `without_knots` before
            //   `/rotate` ever turns a target.
            Target::Frame(_) | Target::Hook(_) | Target::DragonPart(_) | Target::Knot(_) => {}
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn passenger_keeps_its_offset() {
        let at = passenger_destination(
            Vec3::new(0.0, 64.0, 0.0),
            Vec3::new(100.0, 70.0, -20.0),
            Vec3::new(0.0, 64.5, 0.25),
        );
        assert_eq!((at.x, at.y, at.z), (100.0, 70.5, -19.75));
    }
    #[test]
    fn pitch_clamps_before_the_setter() {
        assert_eq!(absolute_pitch(360.0), Some(90.0));
        assert_eq!(absolute_pitch(-360.0), Some(-90.0));
        assert_eq!(absolute_pitch(f32::INFINITY), Some(90.0));
        assert_eq!(absolute_pitch(f32::NEG_INFINITY), Some(-90.0));
        assert_eq!(absolute_pitch(45.0), Some(45.0));
        assert_eq!(absolute_pitch(f32::NAN), None);
    }
    /// `/rotate` is `Entity.forceSetRotation` on every entity: an experience
    /// orb and a projectile take the turn, and the `Rotation` `/data get`
    /// reads back (the saved form) is the turn's.
    #[test]
    #[ignore = "daily"]
    fn rotate_turns_orbs_and_projectiles() {
        use crate::game::game_tests::tests::server_game;
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("summon minecraft:experience_orb 0.5 100 0.5 {NoGravity:1b}"));
        assert!(game.run_command("summon minecraft:arrow 2.5 100 0.5 {NoGravity:1b,inGround:1b}"));
        assert!(game.run_command(
            "summon minecraft:item 4.5 100 0.5 {NoGravity:1b,Item:{id:\"minecraft:stone\",count:1}}"
        ));
        assert!(game.run_command("rotate @e[type=minecraft:item,limit=1] 90 -45"));
        assert!(game.run_command("rotate @e[type=minecraft:experience_orb,limit=1] 90 -45"));
        assert!(game.run_command("rotate @e[type=minecraft:arrow,limit=1] 90 -45"));
        let orb_id = game.orbs.last().expect("the orb is in the level").id;
        assert_eq!(game.orbs.last().unwrap().rotation, [90.0, -45.0]);
        let orb_tag = game.command_target_nbt(Target::Orb(orb_id)).unwrap();
        assert_eq!(
            horizon_client::entity_nbt::rotation(&orb_tag),
            [90.0, -45.0]
        );
        let shot_id = game
            .creatures
            .projectiles
            .last()
            .expect("the arrow is in the level")
            .id;
        let shot = game.creatures.projectiles.last().unwrap();
        assert_eq!([shot.yaw, shot.pitch], [90.0, -45.0]);
        assert_eq!([shot.previous_yaw, shot.previous_pitch], [90.0, -45.0]);
        let arrow_tag = game
            .command_target_nbt(Target::Projectile(shot_id))
            .unwrap();
        assert_eq!(
            horizon_client::entity_nbt::rotation(&arrow_tag),
            [90.0, -45.0]
        );
        // `/execute at` and a relative turn read the same slots back.
        let item_id = game.dropped.last().expect("the item is in the level").id;
        for target in [
            Target::Item(item_id),
            Target::Orb(orb_id),
            Target::Projectile(shot_id),
        ] {
            assert_eq!(game.target_rotation(target), [90.0, -45.0], "{target:?}");
        }
    }
    /// `/rotate` is `Entity.forceSetRotation` on every entity: the remaining
    /// kinds take the turn in the slot their save reads `Rotation` from. A
    /// painting's yaw reverts to its facing's (as vanilla's does at load:
    /// `HangingEntity.setDirection` rewrites it), its pitch persists; an item
    /// frame's turn does not survive at all (its `setDirection` rewrites both
    /// axes on load), and a dragon keeps no pitch.
    #[test]
    #[ignore = "daily"]
    fn rotate_turns_remaining_kinds() {
        use crate::game::game_tests::tests::server_game;
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        for command in [
            "summon minecraft:tnt 0.5 100 0.5 {NoGravity:1b,Fuse:10000}",
            "summon minecraft:falling_block 5.5 100 0.5 {BlockState:{Name:\"minecraft:sand\"},Time:1,NoGravity:1b}",
            "summon minecraft:firework_rocket 10.5 100 0.5 {NoGravity:1b}",
            "summon minecraft:trident 15.5 100 0.5 {NoGravity:1b,inGround:1b}",
            "summon minecraft:end_crystal 20.5 100 0.5",
            "summon minecraft:cushion 25.5 100 0.5",
            "summon minecraft:area_effect_cloud 30.5 100 0.5 {Duration:100000}",
            "summon minecraft:ominous_item_spawner 35.5 100 0.5 {item:{id:\"minecraft:diamond\",count:1},spawn_item_after_ticks:1000000}",
            "summon minecraft:painting 40.5 100 0.5 {block_pos:[I;40,100,0],facing:0b,variant:\"minecraft:kebab\"}",
            "summon minecraft:item_frame 45.5 100 0.5 {block_pos:[I;45,100,0],Facing:2b}",
            "summon minecraft:ender_dragon 50.5 100 0.5 {NoAI:1b}",
        ] {
            assert!(game.run_command(command), "{command}");
        }
        for ty in [
            "minecraft:tnt",
            "minecraft:falling_block",
            "minecraft:firework_rocket",
            "minecraft:trident",
            "minecraft:end_crystal",
            "minecraft:cushion",
            "minecraft:area_effect_cloud",
            "minecraft:ominous_item_spawner",
            "minecraft:painting",
            "minecraft:item_frame",
            "minecraft:ender_dragon",
        ] {
            assert!(
                game.run_command(&format!("rotate @e[type={ty},limit=1] 90 -45")),
                "{ty}"
            );
        }
        macro_rules! rotation {
            ($t:expr) => {
                horizon_client::entity_nbt::rotation(&game.command_target_nbt($t).unwrap())
            };
        }
        assert_eq!(game.tnts.last().unwrap().rotation, [90.0, -45.0]);
        let tnt = game.tnts.last().unwrap().id;
        assert_eq!(rotation!(Target::Tnt(tnt)), [90.0, -45.0]);
        assert_eq!(game.falling.last().unwrap().rotation, [90.0, -45.0]);
        let falling = game.falling.last().unwrap().id;
        assert_eq!(rotation!(Target::Falling(falling)), [90.0, -45.0]);
        assert_eq!(game.rockets.last().unwrap().rotation, [90.0, -45.0]);
        let rocket = game.rockets.last().unwrap().id;
        assert_eq!(rotation!(Target::Rocket(rocket)), [90.0, -45.0]);
        let trident = game.tridents.last().unwrap();
        assert_eq!([trident.yaw, trident.pitch], [90.0, -45.0]);
        let trident_id = trident.id;
        assert_eq!(rotation!(Target::Trident(trident_id)), [90.0, -45.0]);
        assert_eq!(game.crystals.last().unwrap().rotation, [90.0, -45.0]);
        let crystal = game.crystals.last().unwrap().id;
        assert_eq!(rotation!(Target::Crystal(crystal)), [90.0, -45.0]);
        assert_eq!(game.cushions.last().unwrap().yaw, 90.0);
        let cushion = game.cushions.last().unwrap().id;
        assert_eq!(rotation!(Target::Cushion(cushion)), [90.0, -45.0]);
        let cloud = game.breath_clouds.last().unwrap().id;
        assert_eq!(rotation!(Target::Cloud(cloud)), [90.0, -45.0]);
        let spawner = game.ominous_spawners.last().unwrap().id;
        assert_eq!(rotation!(Target::Spawner(spawner)), [90.0, -45.0]);
        // Facing 0 (south): the yaw stays the facing's, the pitch persists.
        let painting = game.paintings.last().unwrap().id;
        assert_eq!(rotation!(Target::Painting(painting)), [0.0, -45.0]);
        // Facing 2 (north): both axes stay the facing's; the turn is dropped,
        // as vanilla drops it at load.
        let frame = game.item_frames.last().unwrap().id;
        assert_eq!(rotation!(Target::Frame(frame)), [180.0, 0.0]);
        let dragon = game.dragon.as_ref().unwrap();
        assert_eq!([dragon.yaw, dragon.previous_yaw], [90.0, 90.0]);
        let dragon_id = dragon.id;
        assert_eq!(rotation!(Target::Dragon(dragon_id)), [90.0, 0.0]);
        // The command readers (`target_rotation`, behind the `x_rotation` /
        // `y_rotation` selector arguments, `execute at`/`rotated as` and a
        // relative turn) read the same slots back, not [0, 0].
        assert_eq!(game.target_rotation(Target::Tnt(tnt)), [90.0, -45.0]);
        assert_eq!(
            game.target_rotation(Target::Falling(falling)),
            [90.0, -45.0]
        );
        assert_eq!(game.target_rotation(Target::Rocket(rocket)), [90.0, -45.0]);
        assert_eq!(
            game.target_rotation(Target::Trident(trident_id)),
            [90.0, -45.0]
        );
        assert_eq!(
            game.target_rotation(Target::Crystal(crystal)),
            [90.0, -45.0]
        );
        assert_eq!(
            game.target_rotation(Target::Cushion(cushion)),
            [90.0, -45.0]
        );
        assert_eq!(game.target_rotation(Target::Cloud(cloud)), [90.0, -45.0]);
        assert_eq!(
            game.target_rotation(Target::Spawner(spawner)),
            [90.0, -45.0]
        );
        assert_eq!(
            game.target_rotation(Target::Painting(painting)),
            [0.0, -45.0]
        );
        // Facing 2 (north), as the save above has it (#28902).
        assert_eq!(game.target_rotation(Target::Frame(frame)), [180.0, 0.0]);
        assert_eq!(game.target_rotation(Target::Dragon(dragon_id)), [90.0, 0.0]);
        // A relative turn under `at @s` keeps the turned angles, and the
        // rotation selector arguments match them.
        assert!(
            game.run_command("execute as @e[type=minecraft:tnt,limit=1] at @s run rotate @s ~ ~")
        );
        assert_eq!(game.tnts.last().unwrap().rotation, [90.0, -45.0]);
        assert!(game.run_command(
            "execute if entity @e[type=minecraft:tnt,y_rotation=90,x_rotation=-45,limit=1]"
        ));
    }
    #[test]
    fn an_absolute_turn_keeps_the_riders_angle_to_the_vehicle() {
        // A rider 30 degrees off a vehicle that turns from 0 to 90 ends at
        // 120: it keeps the 30 degrees it had on it.
        assert_eq!(
            passenger_rotation([0.0, 0.0], [90.0, 0.0], [30.0, 0.0]),
            [120.0, 0.0]
        );
        // The pitch keeps its offset the same way, through Entity.setXRot's
        // clamp: 40 - 10 = 30 degrees off a vehicle placed at 70 would be 100.
        assert_eq!(
            passenger_rotation([10.0, 10.0], [0.0, 70.0], [0.0, 40.0]),
            [-10.0, 90.0]
        );
    }
    #[test]
    fn a_rider_turns_from_the_vehicles_unclamped_pitch() {
        // `~ ~100` on a level vehicle: the vehicle stops at 90, a rider 50
        // below it adds the whole 100 (calculatePassengerTransition) and ends at 50.
        assert_eq!(
            passenger_rotation([0.0, 0.0], [0.0, 100.0], [0.0, -50.0]),
            [0.0, 50.0]
        );
    }
    #[test]
    fn an_axis_the_command_did_not_set_leaves_the_riders_own() {
        assert!(passenger_rotation([0.0, 0.0], [f32::NAN, 0.0], [30.0, 0.0])[0] == 30.0);
        assert!(passenger_rotation([0.0, 0.0], [0.0, f32::NAN], [0.0, 40.0])[1] == 40.0);
    }
    #[test]
    fn cart_known_movement_zeros_nan_and_clamps_horizontal() {
        let clamped = cart_known_movement(Vec3::new(1.25, -0.75, -0.9));
        assert_eq!((clamped.x, clamped.y, clamped.z), (0.4, -0.75, -0.4));

        for nan_vec in [
            Vec3::new(f64::NAN, 0.1, 0.2),
            Vec3::new(0.1, f64::NAN, 0.2),
            Vec3::new(0.1, 0.2, f64::NAN),
        ] {
            let zeroed = cart_known_movement(nan_vec);
            assert_eq!((zeroed.x, zeroed.y, zeroed.z), (0.0, 0.0, 0.0));
        }
    }
}
