impl Game<'_> {
    /// `ClientPacketListener.postAddEntitySoundInstance` for the carts that
    /// joined the level since the last tick, and `LocalPlayer.startRiding`'s
    /// two inside sounds when the player got in one; then what the sound
    /// instances read this tick (the ridden cart and every cart).
    pub(super) fn start_cart_sounds(&mut self) -> (Option<u32>, Vec<CartSound>) {
        let carts: Vec<CartSound> = self
            .carts
            .iter()
            .map(|c| CartSound {
                id: c.id,
                position: [c.position.x, c.position.y, c.position.z],
                // Vec3.horizontalDistance.
                speed: (c.velocity.x * c.velocity.x + c.velocity.z * c.velocity.z).sqrt(),
            })
            .collect();
        self.cart_sounds.retain(super::mob_sounds::sound_id_present(
            &carts,
            |c| c.id,
            self.cart_sounds.len(),
        ));
        for cart in &carts {
            if !self.cart_sounds.contains(&cart.id) {
                let instance = SoundInstance::minecart(cart, random_source::create());
                let (_, res) = self.audio.play_instance(instance, false);
                if res != PlayResult::NotStarted {
                    self.cart_sounds.insert(cart.id);
                }
            }
        }
        let vehicle = self.riding.filter(|id| carts.iter().any(|c| c.id == *id));
        if vehicle != self.riding_cart_sounds
            && let Some(cart) = carts.iter().find(|c| Some(c.id) == vehicle)
        {
            let mut started = true;
            for underwater in [true, false] {
                let instance =
                    SoundInstance::riding_minecart(cart, underwater, random_source::create());
                let (_, res) = self.audio.play_instance(instance, false);
                if res == PlayResult::NotStarted {
                    started = false;
                }
            }
            if started {
                self.riding_cart_sounds = vehicle;
            }
        } else if vehicle.is_none() {
            self.riding_cart_sounds = None;
        }
        (vehicle, carts)
    }
    /// The rider's tick: the cart moves with the rider's input as its push.
    pub(super) fn tick_cart_riding(&mut self, keys: Keys) -> bool {
        let Some(i) = self.carts.iter().position(|c| Some(c.id) == self.riding) else {
            return false;
        };
        if keys.shift {
            self.dismount_cart(i);
            return true;
        }
        // ServerPlayer.getLastClientMoveIntent: getInputVector((left, 0, forward), 1, yRot).
        let intent = cart_rider_intent(keys, self.yaw);
        let id = self.carts[i].id;
        self.rest_riding_cart(i);
        let result =
            self.with_entity_held_out(id, |game| section_steps::tick_riding(game, id, i, intent));
        let Some((_, alive, cart_step, player_step)) = result else {
            return true;
        };
        section_steps::tell(self, id, cart_step);
        section_steps::tell_player(self, player_step);
        // AbstractMinecart.activateMinecart: a powered activator rail ejects
        // the rider, and getDismountLocationForPassenger places it beside the
        // cart instead of leaving it at the seat.
        if alive
            && self.riding.is_none()
            && let Some(i) = self.carts.iter().position(|cart| cart.id == id)
        {
            self.dismount_cart(i);
        }
        true
    }
    /// `getDismountLocationForPassenger`: beside the cart's motion direction,
    /// else on top, in the pose that fits there (`LivingEntity.setPose`).
    pub(super) fn dismount_cart(&mut self, i: usize) {
        let id = self.carts[i].id;
        if self.riding == Some(id) && !self.native_may_leave(id) {
            return;
        }
        self.riding = None;
        if self.dismount_in_portal(self.carts[i].position) {
            return;
        }
        let poses = self
            .player
            .as_ref()
            .map_or_else(Vec::new, super::mounts::rider_poses);
        let (target, pose) = self.cart_player_dismount(i, &poses);
        let from = self.player.as_ref().map(|player| player.position);
        if let Some(p) = self.player.as_mut() {
            p.position = target;
            p.velocity = Vec3::ZERO;
            if let Some(pose) = pose
                && let Err(e) = p.set_pose(pose)
            {
                log::warn!("cart dismount pose: {e}");
            }
        }
        section_steps::tell_player(self, from.map(|from| (from, target)));
    }
    /// `AbstractMinecart.getDismountLocationForPassenger` for a player whose box
    /// in each of `Player.getDismountPoses` is `poses`: the first pose, then
    /// height (`POSE_DISMOUNT_HEIGHTS`), then cell beside the cart
    /// (`DismountHelper.offsetsForDirection`) with a floor under
    /// `nonClimbableShape` and room for the box (`canDismountTo`: no block
    /// collision, inside the border; fluids don't count). Else the top of the
    /// cart (`Entity.getDismountLocationForPassenger`) in the first pose that
    /// fits under the ceiling there (`findCeilingFrom`). The pose is the one
    /// to set, `None` when none fits.
    pub(super) fn cart_player_dismount(
        &self,
        i: usize,
        poses: &[(Pose, Dimensions)],
    ) -> (Vec3, Option<Pose>) {
        use horizon_core::geometry::{Axis, VoxelShape, block_floor_height};
        let c = &self.carts[i];
        let (bx, by, bz) = (
            c.position.x.floor() as i32,
            c.position.y.floor() as i32,
            c.position.z.floor() as i32,
        );
        let face = cart_motion_face(c.yaw, c.flipped, self.minecart_improvements());
        let offsets = dismount_offsets(face);
        let level = self.stand_up_level();
        for &(pose, dimensions) in poses {
            let reach = f64::from(dimensions.width.min(1.0) / 2.0);
            let heights: &[i32] = if pose == Pose::Swimming {
                &[0, 1]
            } else {
                &[0, 1, -1]
            };
            for &dy in heights {
                for (dx, dz) in offsets {
                    let p = [bx + dx, by + dy, bz + dz];
                    let shape = level.non_climbable_shape(p);
                    let below = std::cell::OnceCell::<VoxelShape>::new();
                    let floor = block_floor_height(&shape, || {
                        below.get_or_init(|| level.non_climbable_shape([p[0], p[1] - 1, p[2]]))
                    });
                    // DismountHelper.isBlockFloorValid.
                    if floor.is_infinite() || floor >= 1.0 {
                        continue;
                    }
                    // Vec3.upFromBottomCenterOf.
                    let at = Vec3::new(
                        f64::from(p[0]) + 0.5,
                        f64::from(p[1]) + floor,
                        f64::from(p[2]) + 0.5,
                    );
                    let bounds = Aabb::new(
                        Vec3::new(at.x - reach, at.y, at.z - reach),
                        Vec3::new(
                            at.x + reach,
                            at.y + f64::from(dimensions.height),
                            at.z + reach,
                        ),
                    );
                    if self.can_dismount_to(bounds) {
                        return (at, Some(pose));
                    }
                }
            }
        }
        let top = c.bounds().max_position().y;
        let ty = top.floor() as i32;
        let fit = poses.iter().find_map(|&(pose, dimensions)| {
            let height = f64::from(dimensions.height);
            let blocks = (top - f64::from(ty) + height).ceil() as i32;
            // DismountHelper.findCeilingFrom with the plain collision shapes.
            let ceiling = (0..blocks)
                .find_map(|y| {
                    let shape = self.block_collision_shape([bx, ty + y, bz]);
                    (!shape.is_empty()).then(|| f64::from(ty + y) + shape.min(Axis::Y))
                })
                .unwrap_or(f64::INFINITY);
            (top + height <= ceiling).then_some(pose)
        });
        (Vec3::new(c.position.x, top, c.position.z), fit)
    }
    /// A newly placed, dispensed or summoned cart carries its constructor
    /// UUID before its first configuration, tracking pass or save.
    pub(super) fn new_minecart(&mut self, kind: CartKind, at: Vec3) -> Minecart {
        let (cart, uuid) = Minecart::new_with_uuid(self.take_entity_id(), kind, at);
        self.persist.uuids.insert(cart.id, uuid);
        cart
    }

    /// The cart type `AbstractMinecart.createMinecart` makes from a minecart item: the one
    /// its entity data names (`TypedEntityData.getType`), None for no type or one that is
    /// no `AbstractMinecart`.
    pub(super) fn cart_item_kind(&self, stack: &ItemStack) -> Option<CartKind> {
        CartKind::from_id(&stack.item)?;
        CartKind::from_id(&self.vehicle_item_type(stack)?)
    }
    /// `MinecartItem.useOn`: a cart on the clicked rail. Another block, or an item that makes
    /// no cart, is its FAIL, which ends the click, so the off hand gets no turn.
    pub(super) fn place_minecart(&mut self, hit: &Hit, stack: &ItemStack) -> bool {
        if CartKind::from_id(&stack.item).is_none() {
            return false;
        }
        let rail = self.rail(None, hit.pos[0], hit.pos[1], hit.pos[2]);
        let (Some(rail), Some(kind)) = (rail, self.cart_item_kind(stack)) else {
            self.use_failed = true;
            return true;
        };
        let offset = if rail.shape.is_slope() { 0.5 } else { 0.0 };
        let at = Vec3::new(
            f64::from(hit.pos[0]) + 0.5,
            f64::from(hit.pos[1]) + 0.0625 + offset,
            f64::from(hit.pos[2]) + 0.5,
        );
        let cart = self.new_minecart(kind, at);
        let id = cart.id;
        self.world
            .modified
            .insert((hit.pos[0] >> 4, hit.pos[2] >> 4));
        self.carts.push(cart);
        self.apply_item_stack_config(super::commands::Target::Cart(id), kind.id(), stack, true);
        if self.serving.is_some() || self.options.dedicated.is_some() {
            let cart = self.carts.last().unwrap();
            self.native_vehicle_create(
                cart.kind.id(),
                [cart.position.x, cart.position.y, cart.position.z],
            );
        }
        // MinecartItem.useOn: ENTITY_PLACE at the rail, by the player, with the block under it.
        let below = self.world.block(hit.pos[0], hit.pos[1] - 1, hit.pos[2]);
        self.post_block_game_event(
            "minecraft:entity_place",
            hit.pos,
            self.sculk_actor(),
            Some(below),
        );
        if !self.creative {
            self.consume_held_for_transfer();
        }
        // ItemStack.useOn counts the use.
        self.award_stat("used", &stack.item, 1);
        self.swing_arm();
        true
    }
    pub(super) fn cart_hit(&self) -> Option<(usize, f64)> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let mut best: Option<(usize, f64)> = None;
        let in_chain = self.camera_chain();
        for (i, c) in self.carts.iter().enumerate() {
            if in_chain(c.id) {
                continue;
            }
            let bb = self.client_cart_bounds(c);
            let (lo, hi) = (bb.min_position(), bb.max_position());
            let (lo, hi) = ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
            let (mut t0, mut t1) = (0.0f64, reach);
            let mut hit = true;
            for a in 0..3 {
                if dir[a].abs() < 1e-9 {
                    hit &= eye[a] >= lo[a] && eye[a] <= hi[a];
                    continue;
                }
                let (mut ta, mut tb) = ((lo[a] - eye[a]) / dir[a], (hi[a] - eye[a]) / dir[a]);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if hit && t0 <= t1 && best.is_none_or(|b| t0 < b.1) {
                best = Some((i, t0));
            }
        }
        best
    }
    /// The slots of the cart `id`, for a command: `getChestVehicleItem` and
    /// `setChestVehicleItem` first unpack its loot table with no player, so
    /// no `player_generates_container_loot` fires later. While its menu is
    /// open the live slots are the placeholder copy (`open_cart_container`).
    pub(super) fn edit_cart_slots<R>(
        &mut self,
        id: u32,
        edit: impl FnOnce(&mut Vec<Option<ItemStack>>) -> R,
    ) -> Option<R> {
        let i = self.carts.iter().position(|c| c.id == id)?;
        self.unpack_loot(super::container_loot::LootTarget::Cart(id), None);
        let key = (i32::MAX - 15, CART_KEY_Y, id as i32);
        match self.world.block_entities.get_mut(&key) {
            // The menu's copy: the cart takes it at once, so a save has it.
            Some(BlockEntity::Chest(open)) => {
                let result = edit(open);
                self.store_cart_items(key);
                Some(result)
            }
            _ => Some(self.carts.update(i, |c| edit(&mut c.items))),
        }
    }
    /// Pass the admitted opener and cart identity to the shared loot roll.
    pub(super) fn unpack_cart_loot(&mut self, i: usize) {
        let player = self.breaking_player();
        self.unpack_loot(
            super::container_loot::LootTarget::Cart(self.carts[i].id),
            player,
        );
    }
    /// `interact`: ride, open or fuel the cart under the crosshair, or the one
    /// a guest's interact packet named. A TNT cart has no interact of its own
    /// (`Entity.interact` passes), so nothing here lights it.
    pub(super) fn interact_cart(&mut self, target: Option<InteractTarget>) -> bool {
        let Some((i, d)) = (match target {
            Some(t) => Self::named_entity(&self.carts, t.id, |c| c.id).map(|i| (i, 0.0)),
            None => self.cart_hit(),
        }) else {
            return false;
        };
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none() && !self.before_block(d) {
            return false;
        }
        let sneaking = self.keys.held(Action::Sneak);
        let held = self.held().cloned();
        let cart = super::commands::Target::Cart(self.carts[i].id);
        match self.carts[i].kind {
            CartKind::Rideable => {
                let id = self.carts[i].id;
                // `Entity.startRiding` leaves the player's previous vehicle.
                if sneaking || self.cart_is_vehicle(id) {
                    return false;
                }
                self.start_riding_target(super::commands::Target::Player, cart, false);
            }
            // AbstractMinecartContainer.interact: no sneak check.
            CartKind::Chest | CartKind::Hopper => self.open_cart_container(i),
            // `MinecartFurnace.addFuel`: the held stack `is(#furnace_minecart_fuel)`,
            // the world's data packs' tag (vanilla's holds coal and charcoal).
            CartKind::Furnace => {
                let fuel = held.as_ref().is_some_and(|s| {
                    self.items()
                        .item_tags
                        .get("minecraft:furnace_minecart_fuel")
                        .is_some_and(|tag| tag.contains(&*s.item))
                });
                // Java int arithmetic: a mod can set any fuel.
                let fueled = self.carts.update(i, |c| {
                    if !fuel {
                        return false;
                    }
                    let Some(next) = furnace_fuel_after(c.fuel) else {
                        return false;
                    };
                    c.fuel = next;
                    if c.fuel > 0 {
                        let p = self.player.as_ref().map_or(c.position, |p| p.position);
                        c.push = Vec3::new(c.position.x - p.x, 0.0, c.position.z - p.z);
                    }
                    true
                });
                if fueled && !self.creative {
                    self.consume_held();
                }
            }
            // MinecartTNT has no interact of its own (`Entity.interact` passes).
            CartKind::Tnt => return false,
            // MinecartCommandBlock.interact: a game master gets SUCCESS (the
            // client opens the editor, `open_cart_command_block`), anyone else
            // PASSes to the held item. SUCCESS swings on the client only.
            CartKind::CommandBlock => {
                let used = self.can_use_game_master_blocks();
                if used {
                    self.entity_took_click(cart, held.as_ref());
                }
                return used;
            }
            // MinecartSpawner has no interact of its own (`Entity.interact` passes).
            CartKind::Spawner => return false,
        }
        self.entity_took_click(cart, held.as_ref());
        self.swing_arm();
        true
    }
    /// `AbstractMinecartContainer.interact`: ask before `createMenu` can
    /// unpack the loot table or share the cart's slots with another viewer.
    pub(super) fn open_cart_container(&mut self, i: usize) {
        self.open_vehicle_container(self.carts[i].id);
    }
    /// Closing the cart's container open under `key` copies the items back.
    pub(super) fn close_cart_container(&mut self, key: (i32, i32, i32)) {
        if key.1 != CART_KEY_Y {
            return;
        }
        self.store_cart_items(key);
        let guest_viewers = self
            .lan
            .as_ref()
            .is_some_and(|host| Self::vehicle_has_other_viewers(None, &host.hub.guests, None, key));
        if !guest_viewers {
            self.world.block_entities.remove(&key);
        }
    }
    /// A chest or hopper minecart or a chest boat is about to be removed
    /// (`Containers.dropContents` / `AbstractChestBoat.remove`): what an open
    /// menu edited goes back to the vehicle, so it is what drops or travels
    /// with it, and the menu's stand-in leaves the level. A menu that is
    /// still open over it then has nothing left to take.
    pub(super) fn release_vehicle_container(&mut self, id: u32) {
        let key = (i32::MAX - 15, CART_KEY_Y, id as i32);
        self.store_cart_items(key);
        self.world.block_entities.remove(&key);
        if self.container == Some(key) {
            self.container = None;
        }
    }
    /// The menu of a chest or hopper minecart or a chest boat works on the
    /// vehicle's own items (`ContainerEntity`): the placeholder under `key`
    /// that the menu edits is copied back to the vehicle.
    pub(super) fn store_cart_items(&mut self, key: (i32, i32, i32)) {
        if key.1 != CART_KEY_Y {
            return;
        }
        let Some(BlockEntity::Chest(items)) = self.world.block_entities.get(&key) else {
            return;
        };
        let items = items.clone();
        if let Some(i) = self.carts.iter().position(|c| c.id as i32 == key.2) {
            self.carts.update(i, |c| c.items = items);
        } else if let Some(i) = self.boats.iter().position(|b| b.id as i32 == key.2) {
            self.boats.update(i, |b| {
                b.items = items;
            });
        }
    }
    /// The open cart's kind when a cart container is shown.
    pub(super) fn open_cart_kind(&self) -> Option<CartKind> {
        let key = self.container.filter(|k| k.1 == CART_KEY_Y)?;
        // A chest boat's chest shows like a chest minecart's.
        self.carts
            .iter()
            .find(|c| c.id as i32 == key.2)
            .map(|c| c.kind)
            .or_else(|| {
                self.boats
                    .iter()
                    .any(|b| b.chest && b.id as i32 == key.2)
                    .then_some(CartKind::Chest)
            })
    }
    /// An arrow hit cart `i` (`MinecartTNT.hurtServer`, then
    /// `VehicleEntity.hurtServer`): a burning arrow sets off a TNT minecart.
    /// `owner` is `AbstractArrow.getOwner`; with none, the hit's
    /// `DamageSource.getEntity` is the arrow itself (`arrow_id`), as
    /// `AbstractArrow.onHitEntity` falls back to `this`.
    pub(super) fn arrow_hits_cart(
        &mut self,
        i: usize,
        damage: f32,
        arrow_velocity: Vec3,
        burning: bool,
        creative: bool,
        owner: Option<Who>,
        guest: Option<u32>,
        arrow_id: u32,
    ) {
        if i >= self.carts.len() {
            return;
        }
        if burning && self.carts[i].kind == CartKind::Tnt {
            let mut c = self.carts[i].clone();
            // `MinecartTNT.hurtServer`: a burning arrow sets the cart off with
            // a fresh `explosion(this, source.getEntity())`, not its recorded
            // ignition.
            let igniter = match owner {
                Some(who) => self.cart_ignition_who(who, guest),
                None => self.cart_ignition(crate::game::commands::Target::Projectile(arrow_id)),
            };
            if self.explode_cart(&mut c, arrow_velocity.length_squared(), igniter) {
                return;
            }
        }
        let hit = CartHit::arrow(owner, guest, arrow_id);
        self.hurt_cart(i, damage, creative, false, hit);
    }
    /// `Containers.dropContents(level, entity, container)` at a vehicle's
    /// position `at`: each slot (an empty one too) from a spot in its block,
    /// in pieces of 10 to 30 with the level random's scatter, no pickup
    /// delay. `AbstractChestBoat.remove` and `AbstractMinecartContainer.remove`
    /// spill this way for a destroying removal (kill or discard), and
    /// `chestVehicleDestroyed` again for the emptied container.
    pub(in crate::game) fn drop_vehicle_contents(
        &mut self,
        at: [f64; 3],
        items: &[Option<ItemStack>],
    ) {
        // ContainerEntity.chestVehicleRemoved (26.4): the contents spill on a
        // destroying removal only with the entity_drops gamerule on.
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
        {
            return;
        }
        for stack in items {
            let count = stack.as_ref().map_or(0, |s| s.count);
            let pieces = horizon_world::level::removal::drop_item_stack_at(
                &mut self.world.random,
                at,
                count,
            );
            if let Some(stack) = stack {
                for piece in pieces {
                    let piece_stack = ItemStack {
                        count: piece.count,
                        ..stack.clone()
                    };
                    self.spawn_item(piece_stack, piece.pos, piece.motion, 0);
                }
            }
        }
    }
}

/// `ServerPlayer.getLastClientMoveIntent`: `Entity.getInputVector((left, 0, forward), 1, yaw)`.
fn cart_rider_intent(keys: Keys, yaw: f32) -> [f64; 2] {
    let left = f64::from(i8::from(keys.left) - i8::from(keys.right));
    let forward = f64::from(i8::from(keys.forward) - i8::from(keys.backward));
    let v = horizon_world::living_air::input_vector(Vec3::new(left, 0.0, forward), 1.0, yaw);
    [v.x, v.z]
}
