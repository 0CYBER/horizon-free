impl Game<'_> {
    /// `ShulkerBoxBlockEntity.moveCollidedEntities` for the bodies this game
    /// moves itself: every entity the sweeping lid box meets moves out along
    /// the box's facing by the box's own size plus 0.01, through [`Self::lid_push`].
    pub(super) fn push_shulker_entities(&mut self, pushes: Vec<ShulkerPush>) {
        for (_, facing, lid) in pushes {
            let (movement, area) = shulker_lid(facing, lid);
            self.lid_push(Lid::Box, area, movement);
        }
    }

    /// An opening lid's push, the one path the shulker box and the shulker
    /// share for every kind of entity: `Entity.move(mover, movement)` on each
    /// body the swept `area` meets (`getEntities`, which leaves out the
    /// spectators). The move is collided as a piston's is (`Entity.move` stops
    /// at the blocks, the world border and the entities a body collides
    /// with), without a piston's per-tick travel limit or its noclip; a
    /// `noPhysics` body moves the whole way. The local player takes the
    /// client's own move (`shulker_push_player`), an armor stand its own
    /// (`lid_shoves_armor_stand`), and a painting, an item frame or a cushion
    /// breaks (`lid_breaks_attached`).
    ///
    /// Not reached: the ender dragon is not in the walk (it is `noPhysics`
    /// anyway), nor is a leash knot, which here has no body of its own to
    /// remove; an item's `noPhysics` (set inside its own tick while it is
    /// stuck in a block) is not kept, so a stuck item is collided.
    pub(super) fn lid_push(&mut self, lid: Lid, area: Aabb, movement: Vec3) {
        let steps = self.push_step_heights();
        let root = self.lid_root(lid);
        // The armor stands' obstacles, built at the first stand the lid meets.
        let mut stand_grid = None;
        self.push_targets().for_each(|target| {
            let Some(body) = self.push_body(target, None, &steps, lid.shulker().is_none()) else {
                return;
            };
            if !body.bounds.intersects(area) {
                return;
            }
            let no_physics = match target {
                MoveWho::Entity(handle) => with_entity!(self, handle, entity => {
                    // The four kinds whose struct keeps no `noPhysics` field (a
                    // shulker bullet among them) hold a mod's write here.
                    let stored = self.persist.no_physics.get(&entity.id()).copied();
                    entity.no_physics(stored)
                }),
                _ => false,
            };
            if self.lid_spares(lid, root, target, no_physics) {
                return;
            }
            self.move_by_lid(lid, target, body, movement, no_physics, &mut stand_grid);
        });
        self.lid_breaks_attached(area, root);
    }

    /// An opening lid's push for the player this game moves itself, applied
    /// to its own body. A client owns its player's position (the server
    /// thread's guest included), so the push is the client's own
    /// `Entity.move`; the other bodies are the server's to push. A shulker's
    /// lid leaves the player out as `lid_push` does (`lid_spares`).
    pub(super) fn lid_push_local(&mut self, lid: Lid, area: Aabb, movement: Vec3) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        if player.spectator || !player.bounds().intersects(area) {
            return;
        }
        // A player's `noPhysics` is its spectating, checked above.
        if self.lid_spares(lid, self.lid_root(lid), MoveWho::Player, false) {
            return;
        }
        self.shulker_push_player(lid.mover(), movement);
    }

    /// [`Self::lid_push_local`] for this tick's shulker box lids.
    pub(super) fn push_shulker_local(&mut self, pushes: Vec<ShulkerPush>) {
        for (_, facing, lid) in pushes {
            let (movement, area) = shulker_lid(facing, lid);
            self.lid_push_local(Lid::Box, area, movement);
        }
    }

    /// The root vehicle of a shulker whose lid pushes, which the bodies
    /// sharing it are spared (`isPassengerOfSameVehicle`); none for a box.
    fn lid_root(&self, lid: Lid) -> Option<u32> {
        let id = lid.shulker()?;
        self.native_root_vehicle_id(id, super::commands::Target::Mob(id))
    }

    /// Whether a shulker's lid leaves a body it meets where it is: one with
    /// `noPhysics`, another shulker, or one riding the shulker's root
    /// vehicle `root`. A box's lid spares none of them.
    fn lid_spares(&self, lid: Lid, root: Option<u32>, target: MoveWho, no_physics: bool) -> bool {
        lid.shulker().is_some()
            && (no_physics
                || self.pushed_shulker(target)
                || root.is_some() && self.push_root(target) == root)
    }

    /// `BlockAttachedEntity.move`: a lid that moves a painting, an item frame
    /// (`ItemFrame.move`: not a fixed one) or a cushion breaks it on the
    /// server, `kill` then `dropItem(level, null)`, whichever lid it is. Only
    /// a cushion can be a shulker's root vehicle (`root`), which its lid spares.
    fn lid_breaks_attached(&mut self, area: Aabb, root: Option<u32>) {
        let meets = |(lo, hi): ([f64; 3], [f64; 3])| {
            Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )
            .intersects(area)
        };
        let mut i = 0;
        while i < self.paintings.len() {
            // A painting a mod keeps stays at `i`.
            if !(meets(self.paintings[i].bounds()) && self.break_painting_by(i, false, None)) {
                i += 1;
            }
        }
        let mut i = 0;
        while i < self.item_frames.len() {
            let f = &self.item_frames[i];
            if f.fixed || !meets(f.bounds()) || !self.break_frame_by(i, None) {
                i += 1;
            }
        }
        let mut i = 0;
        while i < self.cushions.len() {
            let c = &self.cushions[i];
            if root == Some(c.id) || !meets(c.bounds()) {
                i += 1;
            } else {
                self.break_cushion_by(i, None);
            }
        }
    }

    /// Whether a pushed body is a shulker, which a shulker's lid leaves out.
    fn pushed_shulker(&self, target: MoveWho) -> bool {
        matches!(target, MoveWho::Entity(EntityHandle::Mob(i)) if self.mobs[i].species() == Species::Shulker)
    }

    /// The id of the lowest vehicle under a pushed body: its own when it
    /// rides nothing (only the players and the mobs ride here). Nothing rides
    /// a player, so a player riding nothing is no shulker's root: `None`.
    fn push_root(&self, target: MoveWho) -> Option<u32> {
        use super::commands::Target as Named;
        let vehicle_root = |v: u32| self.native_root_vehicle_id(v, Named::Mob(v));
        match target {
            MoveWho::Player => self.riding.and_then(vehicle_root),
            MoveWho::Guest(conn) => self.command_guest(conn)?.vehicle.and_then(vehicle_root),
            MoveWho::Entity(handle) => {
                let (id, named) =
                    with_entity!(self, handle, entity => (entity.id(), entity.selector_target()));
                match named {
                    Some(named) => self.native_root_vehicle_id(id, named),
                    None => Some(id),
                }
            }
        }
    }

    /// `Entity.move(SELF)` for an independently simulated non-player body.
    /// Like a lid push, this uses the family's position write after the
    /// ordinary world/border sweep; it has no piston movement budget.
    pub(super) fn move_unridden_entity(&mut self, handle: EntityHandle, delta: Vec3) -> bool {
        if !matches!(
            handle,
            EntityHandle::Mob(_)
                | EntityHandle::Item(_)
                | EntityHandle::Orb(_)
                | EntityHandle::Boat(_)
                | EntityHandle::Cart(_)
                | EntityHandle::ArmorStand(_)
                | EntityHandle::Tnt(_)
                | EntityHandle::Falling(_)
                | EntityHandle::Projectile(_)
                | EntityHandle::Rocket(_)
                | EntityHandle::Trident(_)
                | EntityHandle::General(_)
        ) {
            return false;
        }
        let (id, from, bounds, on_ground, step, no_physics, alive) = with_entity!(self, handle, entity => (
            entity.id(),
            entity.position(),
            Entity::bounds(entity),
            entity.on_ground(),
            entity.get_step_height(),
            entity.no_physics(self.persist.no_physics.get(&entity.id()).copied()),
            entity.is_alive(),
        ));
        if !alive
            || !self.ordered_live_passengers(id).is_empty()
            || matches!(handle, EntityHandle::General(_)) && self.seat_counts(id).1 != 0
        {
            return false;
        }
        let target = MoveWho::Entity(handle);
        let mut gate = self.entity_move(target, MoverType::SelfMovement, delta);
        let movement = gate.delta();
        let in_bounds = super::native_entity_moves::in_bounds;
        if gate.skipped() || !in_bounds(from.add_vector(movement).components()) {
            return false;
        }
        if no_physics {
            if let EntityHandle::Mob(i) = handle {
                let mob = &mut self.mobs[i];
                mob.horizontal_collision = false;
                mob.vertical_collision = false;
                mob.vertical_collision_below = false;
            }
            self.write_entity_displacement(handle, id, &mut gate, movement);
            return true;
        }
        let (stuck, fall) = with_entity!(self, handle, entity => (
            entity.stuck_multiplier(),
            entity.current_fall_distance(),
        ));
        let held = stuck.length_squared() > 1.0e-7;
        let movement = if held {
            movement.multiply(stuck)
        } else {
            movement
        };
        let step = match handle {
            EntityHandle::Mob(i) => self.mobs[i].max_up_step(&self.motion.attributes),
            _ => step,
        };
        let entities = match handle {
            EntityHandle::Boat(i) => self.boat_move_obstacles(&self.boats[i]),
            EntityHandle::Cart(i) => self.cart_entity_collisions(&self.carts[i]),
            _ => self.pushed_entity_colliders(target),
        };
        let scene = || SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        let Ok(moved) = pushed_movement(
            &mut gate,
            scene(),
            self.border.geometry(),
            [from.x, from.z],
            bounds,
            movement,
            step,
            on_ground,
            None,
            &entities,
        ) else {
            return false;
        };
        let length = moved.length_squared();
        let moved = if length > 1.0e-7 || movement.length_squared() - length < 1.0e-7 {
            moved
        } else {
            Vec3::ZERO
        };
        let position = from.add_vector(moved);
        if !in_bounds(position.components()) {
            return false;
        }
        let mut ground = horizon_world::ground_support::GroundState::default();
        if ground
            .check_support(true, bounds.move_by(moved), None, |area| {
                horizon_world::ground_support::find_supporting_block(
                    &mut scene(),
                    CollisionContext::position(position.y),
                    position,
                    area,
                    1_000_000,
                )
            })
            .is_err()
        {
            return false;
        }
        // A mod's explicit SELF displacement only spends an existing fall.
        // Follow the same axis order and body size as the ordinary block walk.
        let reset_fall = fall != 0.0 && {
            let broken = self.fall_break(
                horizon_world::entity_move::MovementRecord {
                    from,
                    to: position,
                    original: Some(movement),
                },
                |at| bounds.move_by(at.subtract(from)),
            );
            broken.reset || broken.water
        };
        let below = movement.y < 0.0 && movement.y != moved.y;
        let grounded = below || ground.supporting_block.is_some();
        // Only spend a pending multiplier once the whole sweep succeeded.
        with_entity_mut!(self, handle, entity => {
            if held && let Some(stuck) = entity.stuck_multiplier_mut() {
                *stuck = Vec3::ZERO;
                *entity.velocity_mut() = Vec3::ZERO;
            }
            if reset_fall {
                entity.reset_fall_distance();
            }
            entity.set_on_ground(grounded);
        });
        if let EntityHandle::Mob(i) = handle {
            let mob = &mut self.mobs[i];
            mob.supporting = ground.supporting_block.map(|b| [b.x, b.y, b.z]);
            mob.horizontal_collision = (movement.x - moved.x).abs() >= f64::from(1.0e-5_f32)
                || (movement.z - moved.z).abs() >= f64::from(1.0e-5_f32);
            mob.vertical_collision = movement.y != moved.y;
            mob.vertical_collision_below = below;
        }
        if moved != Vec3::ZERO {
            self.write_entity_displacement(handle, id, &mut gate, moved);
        }
        if let EntityHandle::Mob(i) = handle {
            if self.mobs[i].horizontal_collision || movement.y != moved.y {
                self.restitute_mob_move(i, movement, moved);
            }
        } else {
            self.restitute_piston(target, movement, moved);
        }
        true
    }

    fn write_entity_displacement(
        &mut self,
        handle: EntityHandle,
        id: u32,
        gate: &mut MoveGate,
        movement: Vec3,
    ) {
        with_entity_mut!(self, handle, entity => entity.move_entity(gate, movement));
        self.entity_section_moved_id(id);
    }

    /// `Entity.move(lid.mover(), movement)` for one body a lid pushes.
    fn move_by_lid(
        &mut self,
        lid: Lid,
        target: MoveWho,
        body: Body,
        movement: Vec3,
        no_physics: bool,
        stand_grid: &mut Option<horizon_client::entities::ObstacleGrid>,
    ) {
        if target == MoveWho::Player {
            self.shulker_push_player(lid.mover(), movement);
            return;
        }
        // Armor stands arm their gate in their own collided shove.
        if let MoveWho::Entity(EntityHandle::ArmorStand(i)) = target {
            self.lid_shoves_armor_stand(i, lid.shulker(), movement, stand_grid);
            return;
        }
        let mut gate = self.entity_move(target, lid.mover(), movement);
        if gate.skipped() {
            return;
        }
        let movement = gate.delta();
        // `Entity.move` with `noPhysics`: `setPos` the whole way.
        if no_physics {
            match target {
                MoveWho::Entity(EntityHandle::Mob(i)) => {
                    let mob = &mut self.mobs[i];
                    mob.horizontal_collision = false;
                    mob.vertical_collision = false;
                    mob.vertical_collision_below = false;
                }
                MoveWho::Guest(conn) => {
                    if let Some(host) = self.lan.as_mut() {
                        host.hub.update_guest(conn, |g| {
                            g.horizontal_collision = false;
                            g.vertical_collision = false;
                            g.vertical_collision_below = false;
                            if let Some(m) = g.motion.as_deref_mut() {
                                m.collision = Default::default();
                            }
                        });
                    }
                }
                _ => {}
            }
            self.apply_push(&mut gate, target, movement, None);
            return;
        }
        let entities = self.pushed_entity_colliders(target);
        let Ok(moved) = pushed_movement(
            &mut gate,
            SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            },
            self.border.geometry(),
            [body.position.x, body.position.z],
            body.bounds,
            movement,
            // A lid's `Entity.move` steps and reads the ground flag.
            body.step_height,
            body.on_ground,
            None,
            &entities,
        ) else {
            return;
        };
        if moved.length_squared() > 0.0 {
            self.apply_push(&mut gate, target, moved, None);
        }
        self.set_pushed_on_ground(target, movement, moved);
        if let MoveWho::Entity(EntityHandle::Mob(i)) = target
            && self.is_unoccupied_server_mob(i)
            && self.mobs[i].no_ai
        {
            self.mobs[i].on_ground = movement.y < 0.0 && movement.y != moved.y;
        }
    }

    /// `Entity.move(mover, …)` for the local player pushed by a lid: ordinary move with
    /// collision/step/ground updates (`Entity.setOnGroundWithMovement`).
    fn shulker_push_player(&mut self, mover: MoverType, movement: Vec3) {
        let entities = self.player_entity_collisions();
        self.with_local_player_section_observer(|game| {
            if let Some(player) = game.player.as_mut() {
                let _ = MotionWorld {
                    entities: &entities,
                    player,
                    scene: &mut game.world,
                    assets: &game.pack.assets,
                    collision_binding: game.collision,
                    resources: game.motion,
                    health: &game.health_resources,
                    loop_context: &game.loop_context,
                    damage_hooks: &game.damage_hooks,
                    tag_items: Some(world_items!(game)),
                    block_registries: Some(&game.pack.block_registries),
                }
                .lid_push(mover, movement);
            }
        });
    }
}

/// The lid's push: the swept box in world space (`Shulker.
/// getProgressDeltaAabb`) and the movement out along the facing, the box's own
/// size plus 0.01 (`ShulkerBoxBlockEntity.moveCollidedEntities`).
fn shulker_lid(facing: u8, lid: [f64; 6]) -> (Vec3, Aabb) {
    let direction = Direction::ALL[usize::from(facing) % Direction::ALL.len()];
    let [x, y, z] = direction.normal();
    (
        Vec3::new(
            (lid[3] - lid[0] + 0.01) * f64::from(x),
            (lid[4] - lid[1] + 0.01) * f64::from(y),
            (lid[5] - lid[2] + 0.01) * f64::from(z),
        ),
        Aabb::new(
            Vec3::new(lid[0], lid[1], lid[2]),
            Vec3::new(lid[3], lid[4], lid[5]),
        ),
    )
}

/// The lid of the box at `pos` moved from `before` to `after` in this tick: a guest's client moves
/// its own, and pushes itself by it, once it hears of it.
pub(in crate::game) fn note_lid(
    hub: &mut horizon_client::lan::hub::Hub,
    pos: [i32; 3],
    facing: u8,
    before: Shulker,
    after: &Shulker,
    push: Option<[f64; 6]>,
) {
    use horizon_client::lan::lids::{Push, at_rest};
    let push = push.map(|lid| {
        let (step, area) = shulker_lid(facing, lid);
        Push { area, step }
    });
    let way = Direction::ALL[usize::from(facing) % Direction::ALL.len()].normal();
    let lids = (at_rest(before), after);
    hub.lids
        .moved(&hub.config.dimension, (pos, way), lids, push, hub.ticks);
}
