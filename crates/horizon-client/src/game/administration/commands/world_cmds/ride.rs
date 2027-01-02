// `/ride` command execution and mob mount/dismount helpers.
impl Game<'_> {
    // ---- /ride ----------------------------------------------------------------------------

    pub(super) fn cmd_ride(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let targets = self.entities(ctx, "target", false)?;
        let Some(target) = targets.first().copied() else {
            return Ok(0);
        };
        let name = self.where_held(target, |g| g.target_name(target));
        // A server player other than the one in place (the console's, a function's or another
        // player's /ride): their riding state is their own, so the command runs as them, as
        // `native_mount` does. In vanilla every ServerPlayer rides alike.
        if let Target::Guest(_) = target {
            return self.ride_guest(id, ctx, target, name);
        }
        if id == "ride.dismount" {
            let vehicle_name = self
                .in_rider_level(target, |g| g.ride_dismount(target))
                .ok_or_else(|| err("commands.ride.not_riding", &[&name.plain()]))?;
            self.feedback(Text::translate(
                "commands.ride.dismount.success",
                &[name, vehicle_name],
            ));
            return Ok(1);
        }
        let vehicles = self.entities(ctx, "vehicle", false)?;
        let Some(vehicle) = vehicles.first().copied() else {
            return Ok(0);
        };
        let vehicle_name = self.where_held(vehicle, |g| g.target_name(vehicle));
        self.in_rider_level(target, |g| g.ride_mount(target, vehicle))?;
        self.feedback(Text::translate(
            "commands.ride.mount.success",
            &[name, vehicle_name],
        ));
        Ok(1)
    }

    /// Run `f` in the level of the rider, which for the player in place need not be the command's.
    fn in_rider_level<R>(&mut self, rider: Target, f: impl FnOnce(&mut Self) -> R) -> R {
        if rider == Target::Player
            && let Some(back) = self.enter_command_level(self.target_level(rider))
        {
            let result = f(self);
            self.enter_command_level(back);
            return result;
        }
        self.where_held(rider, f)
    }

    /// `RideCommand.dismount` of an entity in the level in place; returns the name of the vehicle it left.
    fn ride_dismount(&mut self, target: Target) -> Option<Text> {
        let v = self.passenger_vehicle_target(target)?;
        let vehicle_name = self.target_name(v);
        match target {
            Target::Player => self.stop_riding(),
            Target::Mob(rider) => self.dismount_mob(rider),
            Target::Stand(rider) => self.dismount_stand(rider, None, None),
            Target::General(rider) => {
                if let Some(vehicle) = super::super::native_entities::target_id(v) {
                    self.stop_general_riding(rider, vehicle);
                }
            }
            _ => {
                if let Some(id) = super::super::native_entities::target_id(target) {
                    let vehicle = super::super::native_entities::target_id(v);
                    self.unlink_passenger(id);
                    // `HappyGhast.removePassenger` for the rider getting off.
                    if let Some(vehicle) = vehicle {
                        self.happy_ghast_passenger_left(vehicle);
                    }
                }
            }
        }
        Some(vehicle_name)
    }

    /// `cmd_ride` for a server player not in place (`Target::Guest`): `RideCommand.dismount` and
    /// `RideCommand.mount` run as that player, through `for_player`.
    fn ride_guest(&mut self, id: &str, ctx: &Context, target: Target, name: Text) -> R<i32> {
        if id == "ride.dismount" {
            let not_riding = || err("commands.ride.not_riding", &[&name.plain()]);
            let vehicle_name = self
                .for_player(target, |g| {
                    let vehicle = g.passenger_vehicle_target(Target::Player)?;
                    let vehicle_name = g.target_name(vehicle);
                    g.stop_riding();
                    Some(vehicle_name)
                })
                .flatten()
                .ok_or_else(not_riding)?;
            self.feedback(Text::translate(
                "commands.ride.dismount.success",
                &[name, vehicle_name],
            ));
            return Ok(1);
        }
        let vehicles = self.entities(ctx, "vehicle", false)?;
        let Some(vehicle) = vehicles.first().copied() else {
            return Ok(0);
        };
        let vehicle_name = self.where_held(vehicle, |g| g.target_name(vehicle));
        self.for_player(target, |g| g.ride_mount(Target::Player, vehicle))
            .unwrap_or_else(|| {
                Err(err(
                    "commands.ride.mount.failure.generic",
                    &[&name.plain(), &vehicle_name.plain()],
                ))
            })?;
        self.feedback(Text::translate(
            "commands.ride.mount.success",
            &[name, vehicle_name],
        ));
        Ok(1)
    }

    /// `RideCommand.mount` once the targets are known: `target` (the player
    /// in place, a mob or a general entity) rides `vehicle`, as `startRiding(vehicle, true,
    /// true)` forces it (also for `native_mount`).
    pub(in crate::game) fn ride_mount(&mut self, target: Target, vehicle: Target) -> R<()> {
        let name = self.target_name(target);
        let vehicle_name = self.target_name(vehicle);
        if let Some(current) = self.passenger_vehicle_target(target) {
            let current = self.target_name(current);
            return Err(err(
                "commands.ride.already_riding",
                &[&name.plain(), &current.plain()],
            ));
        }
        // RideCommand.mount: `vehicle.getType() == EntityType.PLAYER`, any server player.
        if matches!(vehicle, Target::Player | Target::Guest(_)) {
            return Err(err("commands.ride.mount.failure.cant_ride_players", &[]));
        }
        // getSelfAndPassengers: the vehicle is the target or rides it.
        let mut up = Some(vehicle);
        while let Some(v) = up {
            if v == target {
                return Err(err("commands.ride.mount.failure.loop", &[]));
            }
            up = self.passenger_vehicle_target(v);
        }
        // `target.level() != vehicle.level()`: a selector without a place (`@e[limit=1]`)
        // reaches every loaded level, so the vehicle can be in another one.
        if self.target_entity_level(target) != self.target_entity_level(vehicle) {
            return Err(err("commands.ride.mount.failure.wrong_dimension", &[]));
        }
        let generic = || {
            err(
                "commands.ride.mount.failure.generic",
                &[&name.plain(), &vehicle_name.plain()],
            )
        };
        if self.target_type(vehicle) == "minecraft:marker"
            || !crate::game::spawner::entity_type_saves(&self.target_type(vehicle))
        {
            return Err(generic());
        }
        // Existing simulated seats keep their rules. Other registered entities
        // use Entity.startRiding's forced relationship, not a mob-only stand-in.
        if !matches!(target, Target::Player | Target::General(_))
            && !matches!(vehicle, Target::General(_))
            && (!matches!(target, Target::Mob(_))
                || !matches!(
                    vehicle,
                    Target::Mob(_)
                        | Target::Boat(_)
                        | Target::Cart(_)
                        | Target::Tnt(_)
                        | Target::Cushion(_)
                ))
        {
            let id = crate::game::native_entities::target_id(target).ok_or_else(generic)?;
            let parent = crate::game::native_entities::target_id(vehicle).ok_or_else(generic)?;
            if !self.native_mob_may_ride(id, parent, true) {
                return Err(generic());
            }
            // `HappyGhast.addPassenger`: goggles down for the first rider.
            self.happy_ghast_goggles_down(parent);
            self.link_loaded_passenger(id, parent);
            self.note_started_riding(parent);
            return Ok(());
        }
        if !self.start_riding_target(target, vehicle, true) {
            return Err(err(
                "commands.ride.mount.failure.generic",
                &[&name.plain(), &vehicle_name.plain()],
            ));
        }
        Ok(())
    }

    /// Non-player graph lookup; player/Guest resolution remains with the
    /// existing command helper (the separate Guest repair owns that method).
    pub(in crate::game) fn passenger_vehicle_target(&self, target: Target) -> Option<Target> {
        match super::super::native_entities::target_id(target) {
            Some(id) => self.passenger_vehicle(id).and_then(|parent| {
                self.level_entity(parent as i32)
                    .or_else(|| self.ride_vehicle(target))
            }),
            None => self.ride_vehicle(target),
        }
    }

    /// Entity.getVehicle for a command rider.
    pub(super) fn ride_vehicle(&self, t: Target) -> Option<Target> {
        let id = match t {
            Target::Player => self.riding?,
            Target::Guest(conn) => self.command_guest(conn)?.vehicle?,
            Target::Mob(id) => self.mobs.iter().find(|m| m.id == id)?.extra.mount?,
            Target::General(id) => self.general_row(id)?.mount?,
            _ => return None,
        };
        Some(if self.general_row(id).is_some() {
            Target::General(id)
        } else if self.boat_object(id).is_some() {
            Target::Boat(id)
        } else if self.cart_object(id).is_some() {
            Target::Cart(id)
        } else if self.armor_stands.iter().any(|a| a.id == id) {
            Target::Stand(id)
        } else if self.others.iter().any(|o| o.id == id) {
            Target::Other(id)
        } else {
            self.level_entity(id as i32).unwrap_or(Target::Mob(id))
        })
    }
    /// LivingEntity.stopRiding for a mob: off its vehicle
    /// (Entity.removePassenger), then to where the vehicle lets it out
    /// (LivingEntity.dismountVehicle).
    pub(in crate::game) fn dismount_mob(&mut self, rider: u32) {
        self.dismount_mob_with_cart(rider, None, None, false);
    }

    pub(in crate::game) fn dismount_mob_from_cart(
        &mut self,
        rider: u32,
        cart: &super::super::minecarts::Minecart,
    ) {
        self.dismount_mob_with_cart(rider, Some(cart), None, false);
    }

    pub(in crate::game) fn dismount_mob_reentrant(&mut self, rider: u32) {
        self.dismount_mob_with_cart(rider, None, None, true);
    }

    pub(in crate::game) fn dismount_mob_from_removed_vehicle(&mut self, rider: u32, y: f64) {
        self.dismount_mob_with_cart(rider, None, Some(y), false);
    }

    fn dismount_mob_with_cart(
        &mut self,
        rider: u32,
        cart: Option<&super::super::minecarts::Minecart>,
        removed_y: Option<f64>,
        notified: bool,
    ) {
        let Some(v) = self
            .mob_object(rider)
            .filter(|mob| !mob.removed)
            .and_then(|mob| mob.extra.mount)
        else {
            return;
        };
        if cart.is_some_and(|cart| cart.id != v) {
            return;
        }
        if !notified && !self.native_mob_may_ride(rider, v, false) {
            return;
        }
        // A callback can remove or remount the rider. Do not overwrite its decision.
        if self
            .mob_object(rider)
            .is_none_or(|mob| mob.removed || mob.extra.mount != Some(v))
        {
            return;
        }
        if let Some(mob) = self.mob_object_mut(rider) {
            mob.extra.mount = None;
        }
        self.unlink_passenger(rider);
        // `HappyGhast.removePassenger` for a mob rider getting off.
        self.happy_ghast_passenger_left(v);
        let remaining = self
            .mob_objects()
            .filter(|m| m.extra.mount == Some(v))
            .min_by_key(|m| (m.extra.vehicle_order, m.id))
            .map(|m| m.id);
        if let Some(vehicle) = self.mob_object_mut(v) {
            vehicle.extra.rider = remaining;
        }
        let setdown = if let Some(y) = removed_y {
            self.mob_object(rider).map(|mob| {
                (
                    self.removed_vehicle_dismount_point(
                        mob.position,
                        f64::from(mob.width()),
                        f64::from(mob.height()),
                        y,
                    ),
                    None,
                )
            })
        } else {
            match cart.filter(|cart| cart.id == v) {
                Some(cart) => self
                    .mob_object(rider)
                    .and_then(|rider| self.cart_dismount_point_from(cart, rider)),
                None => self.mob_dismount_setdown(v, rider),
            }
        };
        let (at, pose) = match setdown {
            Some((at, pose)) => (Some(at), pose),
            None => (None, None),
        };
        let Some(m) = self.mob_object_mut(rider) else {
            return;
        };
        let at = at.unwrap_or(m.position);
        m.extra.passenger = false;
        m.extra.boarding_cooldown = super::super::boat_passengers::BOARDING_COOLDOWN;
        // `setPos` after `removePassenger`: a shulker lands centred on its block.
        let at = horizon_client::mobs::shulker::server_dismount_pos(m, at);
        m.position = at;
        m.previous = at;
        // `setPose`: the dismount pose the vehicle's search fit.
        if let Some(pose) = pose {
            horizon_client::mobs::riders::apply_dismount_pose(m, pose.into());
        }
        self.snap_mob_passengers(rider);
        self.release_removed_vehicle(v);
    }
    /// Where `dismount_mob` sets object `rider` down off the vehicle `v`: None when
    /// `v` is no boat, cart or mob.
    pub(in crate::game) fn mob_dismount_point(
        &self,
        v: u32,
        rider: u32,
    ) -> Option<horizon_core::geometry::Vec3> {
        self.mob_dismount_setdown(v, rider).map(|(at, _)| at)
    }

    /// The same setdown with the pose the rider takes there (`setPose`):
    /// each vehicle's own search — a boat's, a cart's, a mob vehicle's
    /// (a strider's lava-avoiding search, a horse's sides, an animal's
    /// blocks, else on top) — standing only for a mob.
    pub(in crate::game) fn mob_dismount_setdown(
        &self,
        v: u32,
        rider: u32,
    ) -> Option<(horizon_core::geometry::Vec3, Option<crate::pose::Pose>)> {
        let mob = self.mob_object(rider)?;
        let plain = self.player_vehicle_seat(v).map(|seat| seat.position);
        let portal_y = plain.filter(|&at| self.in_portal_block(at)).map(|at| at.y);
        if let Some(y) = self.removed_vehicle_y(v).or(portal_y) {
            return Some((
                self.removed_vehicle_dismount_point(
                    mob.position,
                    f64::from(mob.width()),
                    f64::from(mob.height()),
                    y,
                ),
                None,
            ));
        }
        if let Some(b) = self.boat_object(v) {
            return Some(self.boat_mob_dismount_full(b, mob));
        }
        if let Some(cart) = self.cart_object(v) {
            return self.cart_dismount_point_from(cart, mob);
        }
        if let Some(at) = self.plain_vehicle_dismount(v) {
            return Some((at, None));
        }
        let vehicle = self.mob_object(v)?;
        Some(self.mount_mob_dismount(vehicle, mob))
    }
}
