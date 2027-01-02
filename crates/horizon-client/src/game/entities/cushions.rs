// game-module-visibility: pub(crate)
//! Cushions: `CushionItem.useOn` placement on the top face of a block,
//! `Cushion.canBePlacedAt`/`survives`, `Cushion.interact` (sit),
//! `BlockAttachedEntity.hurtServer` (break, dropping the matching colour),
//! `BlockAttachedEntity.tick` and `CushionRenderer`.
//!
//! A cushion is a `BlockAttachedEntity`, not a block: it has no block state,
//! only an entity whose `Pos` is the click point's height. Placement uses
//! outline bounds, collision shapes and suffocation predicates.
use super::{Game, Hit, InteractTarget, Keys, entity_culling::default_range, ray_box};
use horizon_client::actions::Action;
use horizon_client::entities::{Cushion, dye_index};
use horizon_client::items::ItemStack;
use horizon_client::mobs::anim::Poses;
use horizon_core::geometry::{Aabb, Vec3};

/// `Direction.fromYRot(yaw).toYRot()`: the nearest 90 degree step.
pub(crate) fn snap_yaw(yaw: f32) -> f32 {
    (((f64::from(yaw) / 90.0 + 0.5).floor() as i64) & 3) as f32 * 90.0
}

fn aabb(bounds: ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(bounds.0[0], bounds.0[1], bounds.0[2]),
        Vec3::new(bounds.1[0], bounds.1[1], bounds.1[2]),
    )
}

fn overlaps(a: Aabb, b: Aabb) -> bool {
    a.intersects(b)
}
use horizon_client::cushion::blocks_in;

struct PlacementWorld<'a, 'r>(&'a Game<'r>);
impl horizon_client::cushion::World for PlacementWorld<'_, '_> {
    fn outline_bounds(&self, p: [i32; 3]) -> Option<Aabb> {
        let boxes = self.0.outline_boxes(p);
        let mut shape = *boxes.first()?;
        for b in &boxes[1..] {
            for k in 0..3 {
                shape[k] = shape[k].min(b[k]);
                shape[k + 3] = shape[k + 3].max(b[k + 3]);
            }
        }
        Some(Aabb::new(
            Vec3::new(shape[0], shape[1], shape[2]),
            Vec3::new(shape[3], shape[4], shape[5]),
        ))
    }

    fn collision_shapes(&self, bounds: Aabb) -> Vec<horizon_core::geometry::VoxelShape> {
        let binding = self.0.res.collision();
        let mut world = horizon_client::collisions::SceneCollisions {
            world: &self.0.world,
            binding,
            subject: None,
        };
        // Include neighbour blocks whose collision shape can reach outside their cell.
        blocks_in(bounds.inflate(Vec3::new(1.0, 1.0, 1.0)))
            .filter_map(|p| {
                let state = self.0.world.block(p[0], p[1], p[2]);
                binding
                    .collision_shape(&mut world, state, p)
                    .ok()
                    .map(|s| s.moved(Vec3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2]))))
            })
            .collect()
    }
    fn suffocating(&self, p: [i32; 3]) -> bool {
        self.0
            .state_suffocating(self.0.world.block(p[0], p[1], p[2]))
    }
}

impl Game<'_> {
    /// `BlockBehaviour.Properties.isSuffocating` of a state: the block's
    /// explicit predicate, else `causes_suffocation` with a full collision
    /// shape.
    pub(in crate::game) fn state_suffocating(
        &self,
        state: horizon_world::registry::BlockStateId,
    ) -> bool {
        let facts = self.res.facts().get(state);
        let name = facts.name.as_ref();
        // ShulkerBoxBlock: suffocating while closed; a box seen open here is rare
        // enough to count as closed. Asked of the class before the name-suffix
        // arms below, so a content block of a shulker box's template counts even
        // if its id ends in `_leaves`, `glass`, or `copper_grate`.
        if self.res.behaviours().is_shulker_box(state) {
            return true;
        }
        // Blocks' explicit predicates, then the default causes_suffocation/full-shape rule.
        match name {
            "minecraft:dirt_path"
            | "minecraft:farmland"
            | "minecraft:mud"
            | "minecraft:soul_sand" => true,
            "minecraft:piston" | "minecraft:sticky_piston" => self
                .pack
                .assets
                .registry
                .state(state)
                .is_some_and(|s| s.properties.get("extended").is_some_and(|p| p == "false")),
            "minecraft:mangrove_roots" | "minecraft:moving_piston" => false,
            _ if name.ends_with("_leaves")
                || name.ends_with("glass")
                || name.ends_with("copper_grate") =>
            {
                false
            }
            _ => {
                facts.full_collision
                    && self
                        .res
                        .items()
                        .block_in_tag("minecraft:causes_suffocation", name)
            }
        }
    }

    /// `BlockState.isViewBlocking(level, pos, nearPlaneBox)`: stairs and
    /// slabs (`NEAR_PLANE_INTERSECTS_OUTLINE`) block when the near plane
    /// touches a box of their shape, snow only at eight layers, anything else
    /// when it is suffocating.
    pub(super) fn state_view_blocking(
        &self,
        state: horizon_world::registry::BlockStateId,
        pos: [i32; 3],
        near_plane: Aabb,
    ) -> bool {
        let name = self.res.facts().get(state).name.as_ref();
        if name == "minecraft:snow" {
            return self
                .pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get("layers"))
                .is_some_and(|l| l.parse::<i32>().is_ok_and(|l| l >= 8));
        }
        if (name.ends_with("_stairs") || name.ends_with("_slab"))
            && name != "minecraft:petrified_oak_slab"
        {
            return self
                .outline_boxes(pos)
                .iter()
                .any(|b| aabb(([b[0], b[1], b[2]], [b[3], b[4], b[5]])).intersects(near_plane));
        }
        self.state_suffocating(state)
    }
}

impl Game<'_> {
    /// The cushion under the crosshair, its distance and the hit point.
    pub(super) fn cushion_hit(&self) -> Option<(usize, f64, [f64; 3])> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let mut best: Option<(usize, f64, [f64; 3])> = None;
        let in_chain = self.camera_chain();
        for (i, c) in self.cushions.iter().enumerate() {
            if in_chain(c.id) {
                continue;
            }
            let Some(d) = ray_box(eye, dir, reach, aabb(c.bounds())) else {
                continue;
            };
            if best.is_none_or(|b| d < b.1) {
                best = Some((i, d, std::array::from_fn(|k| eye[k] + dir[k] * d)));
            }
        }
        best
    }

    pub(super) fn cushion_survives(&self, c: &Cushion) -> bool {
        horizon_client::cushion::survives(&PlacementWorld(self), aabb(c.bounds()))
    }

    /// `Cushion.destroyIfInFire`: a fire-tagged block inside the deflated box.
    fn cushion_in_fire(&self, c: &Cushion) -> bool {
        let bounds = aabb(c.bounds()).next_deflated();
        blocks_in(bounds).any(|p| {
            let facts = self.res.facts().get(self.world.block(p[0], p[1], p[2]));
            self.items().block_in_tag("minecraft:fire", &facts.name)
        })
    }

    /// `CushionItem.useOn` up to `Cushion.canBePlacedAt`, which the client
    /// checks too: on the top face only, at the click's height above the
    /// clicked block (or the replaceable block itself). The position and
    /// spawn box of a cushion that may go there.
    pub(super) fn cushion_spawn(&self, hit: &Hit) -> Option<(Vec3, Aabb)> {
        // CushionItem.recalculateContextForSpecialCollisionShapes: open containers
        // (cauldrons, hoppers and composters) use the collision ray's actual height.
        let mut adjusted = *hit;
        let state = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        if self.items().block_in_tag(
            "minecraft:cushion_uses_collision_shape",
            &self.res.facts().get(state).name,
        ) && let Some(eye) = self.eye_position()
        {
            let start = Vec3::new(eye[0], eye[1], eye[2]);
            let point = Vec3::new(hit.point[0], hit.point[1], hit.point[2]);
            let end = point.add_vector(point.subtract(start).normalize().scale(0.001));
            let binding = self.res.collision();
            let mut world = horizon_client::collisions::SceneCollisions {
                world: &self.world,
                binding,
                subject: None,
            };
            if let Ok(shape) = binding.collision_shape(&mut world, state, hit.pos)
                && let Some(result) = shape.clip(
                    start,
                    end,
                    horizon_core::position::BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
                )
            {
                adjusted.face = result.direction.normal();
                adjusted.point = [result.location.x, result.location.y, result.location.z];
            }
        }
        let hit = &adjusted;
        if hit.face != [0, 1, 0] {
            return None;
        }
        // BlockPlaceContext: a replaceable clicked block is replaced.
        let clicked = self
            .res
            .facts()
            .get(self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]));
        let pos = if clicked.replaceable {
            hit.pos
        } else {
            std::array::from_fn(|i| hit.pos[i] + hit.face[i])
        };
        // `Vec3.atCenterOfWithY(clickedPos, clickLocation.y)`.
        let y = hit.point[1];
        let position = Vec3::new(f64::from(pos[0]) + 0.5, y, f64::from(pos[2]) + 0.5);
        let bounds = aabb((
            [position.x - 0.5, position.y, position.z - 0.5],
            [position.x + 0.5, position.y + 0.25, position.z + 0.5],
        ));
        horizon_client::cushion::can_place(&PlacementWorld(self), bounds)
            .then_some((position, bounds))
    }

    /// `CushionItem.useOn`: spawn the cushion where `cushion_spawn` allows,
    /// unless another cushion is in the way. Either refusal is its FAIL, which
    /// ends the click, so the off hand gets no turn.
    pub(super) fn place_cushion(&mut self, hit: &Hit, stack: &ItemStack) -> bool {
        let Some(info) = self.items().get(&stack.item).cloned() else {
            return false;
        };
        let Some(mut default_color) = info.cushion_color.as_deref() else {
            return false;
        };
        // `applyImplicitComponentIfPresent`: without the component, `Cushion.DEFAULT_COLOR` stays.
        if stack
            .data()
            .is_some_and(|d| d.other("!minecraft:cushion/color").is_some())
        {
            default_color = "white";
        }
        let color_override = stack
            .data()
            .and_then(|d| d.other("minecraft:cushion/color"))
            .and_then(|tag| match tag {
                horizon_core::nbt::Tag::String(s) => Some(s.to_string_lossy()),
                _ => None,
            });
        let color = dye_index(color_override.as_deref().unwrap_or(default_color));
        let Some((position, bounds)) = self.cushion_spawn(hit) else {
            self.use_failed = true;
            return true;
        };
        // `getEntitiesOfClass(Cushion.class, spawnAABB).isEmpty()`.
        if self
            .cushions
            .iter()
            .any(|c| overlaps(aabb(c.bounds()), bounds))
        {
            self.use_failed = true;
            return true;
        }
        self.next_entity += 1;
        let id = self.next_entity;
        // `BlockAttachedEntity.setPos`: `BlockPos.containing(position)`.
        let attached = [
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        ];
        let mut cushion = Cushion {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            position,
            pos: attached,
            yaw: snap_yaw(self.yaw),
            color,
            check_interval: 0,
            // `EntityType.createDefaultStackConfig`: `Entity.applyImplicitComponents`
            // copies the stack's `CUSTOM_NAME` onto the placed cushion.
            custom_name: stack.data().and_then(|d| d.custom_name.clone()),
            size_answer: None,
        };
        // `createDefaultStackConfig`'s other half: the stack's `custom_data`
        // and its `entity_data` merged over the cushion (`TypedEntityData.loadInto`),
        // so a command/datapack cushion's `minecraft:entity_data` (a `CustomName`,
        // a `color`, `Tags`...) is kept on the placed cushion, as for frames.
        let own = horizon_client::entity_nbt::cushion_to_nbt(&cushion, [0; 4], None);
        let mut raw = horizon_client::block_entity_item::stack_configured_entity_by(
            stack,
            world_items!(self).get(&stack.item),
            "minecraft:cushion",
            &own,
            false,
        );
        if let Some(loaded) = horizon_client::entity_nbt::cushion_from_nbt(&raw, id) {
            cushion = loaded;
        }
        // `CushionItem.useOn` snaps the configured cushion to the clicked
        // placement (`snapTo(pos, Direction.fromYRot(rotation).toYRot(), 0)`)
        // after `createDefaultStackConfig`: a `Pos`/`Rotation`/`block_pos` in
        // the entity_data does not move it, its other fields still apply.
        cushion.position = position;
        cushion.pos = attached;
        cushion.yaw = snap_yaw(self.yaw);
        if let horizon_core::nbt::Tag::Compound(map) = &mut raw {
            map.remove(&"UUID".into());
            map.insert(
                "Rotation".into(),
                horizon_core::nbt::Tag::List(vec![
                    horizon_core::nbt::Tag::Float(cushion.yaw.to_bits()),
                    horizon_core::nbt::Tag::Float(0.0f32.to_bits()),
                ]),
            );
        }
        // The item's `entity_data` is a compound `Entity.load` reads, `Tags` included.
        Self::normalize_loaded_tags(&mut raw);
        self.persist.raw.insert(id, raw);
        self.cushions.push(cushion);
        self.world
            .modified
            .insert((attached[0] >> 4, attached[2] >> 4));
        // `destroyIfInFire`: placed into fire, it breaks at once.
        let placed = self.cushions.len() - 1;
        if self.cushion_in_fire(&self.cushions[placed]) {
            self.break_cushion(placed, false);
        }
        self.audio.play(
            "minecraft:entity.cushion.place",
            Some([position.x, position.y, position.z]),
            0.75,
            0.8,
        );
        let ctx = self.who_context(Some(horizon_client::mobs::Who::Player), None);
        self.post_game_event(
            "minecraft:entity_place",
            [position.x, position.y, position.z],
            ctx,
        );
        if !self.creative {
            self.consume_held_for_transfer();
        }
        // `CushionItem.useOn` returns SUCCESS: the hand swings.
        self.swing_arm();
        true
    }

    /// `Cushion.interact`: sit down unless sneaking or already occupied. The
    /// cushion under the crosshair, or the one a guest's interact packet named.
    pub(super) fn interact_cushion(&mut self, target: Option<InteractTarget>) -> bool {
        let Some((i, d, _)) = (match target {
            Some(t) => {
                Self::named_entity(&self.cushions, t.id, |c| c.id).map(|i| (i, 0.0, [0.0; 3]))
            }
            None => self.cushion_hit(),
        }) else {
            return false;
        };
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none() && !self.before_block(d) {
            return false;
        }
        // isSecondaryUseActive.
        if self.keys.held(Action::Sneak) {
            return false;
        }
        let id = self.cushions[i].id;
        // `Cushion.interact`: an occupied cushion (`isVehicle`) passes.
        if self.seat_counts(id).0 != 0 {
            return false;
        }
        let used = self.held().cloned();
        self.sit_on_cushion(id);
        // `SUCCESS_SERVER`, or `CONSUME` when the player did not sit down.
        self.entity_took_click(super::commands::Target::Cushion(id), used.as_ref());
        true
    }

    /// `Entity.startRiding` on a free cushion, with its sound.
    fn sit_on_cushion(&mut self, id: u32) {
        // A passenger first gets off what it rides (`stopRiding`), so a seated player moves to
        // this cushion.
        if !self.native_may_board(id) {
            return;
        }
        self.stop_riding();
        // startRiding stops when stopRiding left the passenger seated (a mod
        // canceled the dismount).
        if self.riding.is_some() {
            return;
        }
        // The hooks above had `&mut self`: find the cushion again by id.
        let Some(i) = self.cushions.iter().position(|c| c.id == id) else {
            return;
        };
        let p = self.cushions[i].position;
        self.riding = Some(id);
        self.seat_acting_player(id);
        // Inside `startRiding`, so a reward has run before the click counts. Nobody else is aboard.
        self.trigger_player("minecraft:started_riding");
        self.audio.play(
            "minecraft:entity.cushion.sit",
            Some([p.x, p.y, p.z]),
            1.0,
            1.0,
        );
        self.swing_arm();
    }

    /// `BlockAttachedEntity.skipAttackInteraction`, then `Cushion.hurtServer`
    /// from a player: killed, then the item dropped.
    pub(super) fn attack_cushion(&mut self) -> bool {
        let Some((i, d, _)) = self.cushion_hit() else {
            return false;
        };
        if !self.before_block(d) || self.mob_hit().is_some_and(|m| m.1 < d) {
            return false;
        }
        self.strike_cushion(i)
    }

    pub(super) fn strike_cushion(&mut self, i: usize) -> bool {
        // BlockAttachedEntity.skipAttackInteraction: where `mayInteract`
        // refuses (spawn protection, the world border) the attack goes no
        // further, not even to onAttack.
        let at = self.cushions[i].pos;
        if !self.may_interact_at(horizon_core::position::BlockPos::new(at[0], at[1], at[2])) {
            return true;
        }
        // `Cushion.hurtServer` refuses a player who may not build
        // (`isBreakingDeniedFor`), then `BlockAttachedEntity.hurtServer`
        // refuses through `isInvulnerableToBase`. Either way
        // skipAttackInteraction is false and Player.attack goes on to onAttack.
        let id = self.cushions[i].id;
        if !self.may_build() || self.native_player_hit_invulnerable(id, "minecraft:cushion") {
            self.attack_ticks = 0;
            return true;
        }
        // The mod hook above had `&mut self`: find the cushion again by id.
        if let Some(i) = self.cushions.iter().position(|c| c.id == id) {
            self.break_cushion(i, true);
        }
        true
    }

    /// `BlockAttachedEntity.hurtServer`: `kill` (the `entity_die` event), then
    /// `Cushion.dropItem`.
    pub(super) fn break_cushion(&mut self, index: usize, by_player: bool) {
        self.break_cushion_by(index, by_player.then_some(super::commands::Target::Player))
    }
    pub(super) fn break_cushion_by(
        &mut self,
        index: usize,
        source: Option<super::commands::Target>,
    ) {
        self.remove_cushion(index, source, true);
    }
    /// `BlockAttachedEntity.tick` on lost support: `discard()` and then
    /// `dropItem(level, null)`, which posts no game event.
    pub(super) fn discard_cushion(&mut self, index: usize) {
        self.remove_cushion(index, None, false);
    }
    /// The removal both paths share; `killed` posts `BlockAttachedEntity.kill`'s
    /// `entity_die` event before `dropItem`'s sound and drop.
    fn remove_cushion(
        &mut self,
        index: usize,
        source: Option<super::commands::Target>,
        killed: bool,
    ) {
        let c = self.cushions.remove(index);
        let p = c.position;
        self.world.mark_dirty((c.pos[0] >> 4, c.pos[2] >> 4));
        if self.riding == Some(c.id) {
            self.dismount_removed_vehicle(p.y);
        }
        self.dismount_removed_passengers(c.id, Some(p.y));
        if killed {
            // BlockAttachedEntity.kill, before dropItem.
            self.entity_killed_event_by([p.x, p.y, p.z], source);
        }
        self.audio.play(
            "minecraft:entity.cushion.break",
            Some([p.x, p.y, p.z]),
            1.0,
            1.0,
        );
        self.cushion_break_particles(&c);
        // `Cushion.dropItem` suppresses drops for a player with infinite materials.
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
            || self.infinite_materials(source.as_ref())
        {
            return;
        }
        let stack = c.item_stack_with_data();
        self.spawn_item_own(stack, [p.x, p.y, p.z], 10);
    }

    /// `Player.hasInfiniteMaterials` of a hurt's cause: the mode of the body in
    /// place, or of the guest the blast names.
    fn infinite_materials(&self, source: Option<&super::commands::Target>) -> bool {
        use super::commands::Target;
        match source {
            Some(Target::Player) => self.creative,
            // The guest whose turn it is is in place already (the hub is out of
            // `self.lan` while it acts), as `sculk::entity_event_by` reads it.
            Some(Target::Guest(conn)) if self.lan_acting == Some(*conn) => self.creative,
            Some(Target::Guest(conn)) => self.command_guest(*conn).is_some_and(|g| g.creative()),
            _ => false,
        }
    }

    /// `Entity.kill` of a cushion (`/kill`): gone with no drop, its rider let go.
    pub(super) fn kill_cushion(&mut self, id: u32) {
        let Some(i) = self.cushions.iter().position(|c| c.id == id) else {
            return;
        };
        let c = self.cushions.remove(i);
        self.world.mark_dirty((c.pos[0] >> 4, c.pos[2] >> 4));
        if self.riding == Some(c.id) {
            self.dismount_removed_vehicle(c.position.y);
        }
    }

    /// `Cushion.showBreakingParticles`: ten of the matching wool block.
    fn cushion_break_particles(&mut self, c: &Cushion) {
        let name = format!("minecraft:{}_wool", c.color_name());
        let Some(state) = self.pack.assets.registry.default_state(&name) else {
            return;
        };
        let p = c.position;
        // Entity.getY(2/3) is relative to the cushion's quarter-block height.
        let particle_at = [p.x, p.y + 0.25 * (2.0 / 3.0), p.z];
        // Guest actions temporarily take self.lan; flush once the hub is back.
        // Queue before resolving a sprite: a dedicated server has no renderer.
        if self.audio.capture.is_some() {
            self.hub_outbox.cushion_breaks.push((state, particle_at));
        }
        let at = [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32];
        let Some((sprite, tint)) = self.particle_sprite(state, at) else {
            return;
        };
        let options = horizon_client::particles::ParticleOptions::block(
            horizon_client::particles::ParticleType::Block,
            sprite,
            tint,
        );
        self.particles
            .send_particles(&options, particle_at, [0.25, 0.0625, 0.25], 0.05, 10);
    }

    /// `BlockAttachedEntity.tick`: survive and burn checks after the post-increment reaches 100.
    pub(super) fn tick_cushions(&mut self) {
        self.native_cushion_sizes();
        let ticking = self.entity_ticking_area();
        let mut i = 0;
        while i < self.cushions.len() {
            let p = self.cushions[i].position;
            if !ticking(p.x.floor() as i32, p.z.floor() as i32) {
                i += 1;
                continue;
            }
            // `Entity.checkBelowWorld`: discarded silently every tick, before
            // the 100-tick check below (no drop, no sound, no game event).
            if p.y < self.world.below_world_y() {
                let c = self.cushions.remove(i);
                self.world.modified.insert((c.pos[0] >> 4, c.pos[2] >> 4));
                if self.riding == Some(c.id) {
                    self.dismount_removed_vehicle(c.position.y);
                }
                continue;
            }
            let previous = self.cushions[i].check_interval;
            self.cushions[i].check_interval += 1;
            if previous < 100 {
                i += 1;
                continue;
            }
            self.cushions[i].check_interval = 0;
            if !self.check_cushion(i) {
                i += 1;
            }
        }
    }

    /// `Cushion.tickAtCheckInterval` plus the survive check; true when the cushion broke.
    fn check_cushion(&mut self, i: usize) -> bool {
        let c = self.cushions[i].clone();
        let p = c.position;
        let (x, y, z) = (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
        // collidedWithFluid: the fluid box of the cushion's own block against its box.
        if let Some((height, _)) =
            self.fluid_height_of(x, y, z, Some(horizon_client::blocks::Fluid::Lava))
        {
            let fluid = Aabb::new(
                Vec3::new(f64::from(x), f64::from(y), f64::from(z)),
                Vec3::new(
                    f64::from(x) + 1.0,
                    f64::from(y) + f64::from(height),
                    f64::from(z) + 1.0,
                ),
            );
            if aabb(c.bounds())
                .deflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7))
                .intersects(fluid)
                // `BlockAttachedEntity.hurtServer`: `isInvulnerableToBase`
                // refuses the lava hurt of an invulnerable cushion.
                && !self.saved_refuses_damage(c.id, "minecraft:lava", false)
            {
                // LAVA_IGNITE's lavaHurt deals 4 damage, which breaks the cushion.
                self.break_cushion(i, false);
                self.lava_hurt_sound([p.x, p.y, p.z]);
                return true;
            }
        }
        // `destroyIfInFire` hurts the cushion (`kill`), so it is removed before
        // the survive check below. `BlockAttachedEntity.hurtServer`:
        // `isInvulnerableToBase` refuses an invulnerable cushion's fire hurt.
        if self.cushion_in_fire(&c) && !self.saved_refuses_damage(c.id, "minecraft:in_fire", false)
        {
            self.break_cushion(i, false);
            return true;
        }
        // BlockAttachedEntity.tick: `discard()` then `dropItem(level, null)`.
        if !self.cushion_survives(&c) {
            self.discard_cushion(i);
            return true;
        }
        false
    }

    /// `LivingEntity.stopRiding` off a cushion: `dismountVehicle` beside it,
    /// and `Cushion.removePassenger`'s get-up sound for a rider that left
    /// rather than one whose cushion was killed.
    pub(super) fn get_up_from_cushion(&mut self, c: &Cushion) {
        if self.riding == Some(c.id) && !self.native_may_leave(c.id) {
            return;
        }
        let at = c.dismount();
        self.riding = None;
        if let Some(p) = self.player.as_mut() {
            self.previous_position = p.position;
            p.position = at;
            p.velocity = Vec3::ZERO;
            p.fall_distance = 0.0;
        }
        self.audio.play(
            "minecraft:entity.cushion.get_up",
            Some([c.position.x, c.position.y, c.position.z]),
            1.0,
            1.0,
        );
    }

    /// `LivingEntity.dismountVehicle` from a removed vehicle (a broken
    /// cushion) whose position was at `vehicle_y`: up to the higher of the
    /// rider's and the vehicle's heights, then the free spot nearest there
    /// (`findFreePosition` within the rider's own box). No get-up sound:
    /// `Cushion.removePassenger` plays none once the cushion is removed.
    pub(super) fn dismount_removed_vehicle(&mut self, vehicle_y: f64) {
        self.riding = None;
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let (w, h) = (
            f64::from(p.dimensions.width),
            f64::from(p.dimensions.height),
        );
        let at = self.removed_vehicle_dismount_point(p.position, w, h, vehicle_y);
        if let Some(p) = self.player.as_mut() {
            self.previous_position = p.position;
            p.position = at;
            p.velocity = Vec3::ZERO;
            p.fall_distance = 0.0;
        }
    }

    /// Free-position branch shared by removed vehicles and portal dismounts.
    pub(super) fn removed_vehicle_dismount_point(
        &self,
        position: Vec3,
        w: f64,
        h: f64,
        vehicle_y: f64,
    ) -> Vec3 {
        let border = self.border_bounds();
        let b = self.res.behaviours();
        let mut at = Vec3::new(position.x, position.y.max(vehicle_y), position.z);
        // `getBbWidth() <= 4 && getBbHeight() <= 4`.
        if w <= 4.0 && h <= 4.0 {
            let center = at.add_vector(Vec3::new(0.0, h / 2.0, 0.0));
            let size = Vec3::new(w, h, w);
            let free = horizon_world::level::portal_travel::find_free_position(
                Aabb::of_size(center, size),
                center,
                size,
                &border,
                |q| {
                    b.collision_shape(self.world.block(q.x, q.y, q.z))
                        .map(|s| s.moved(Vec3::new(f64::from(q.x), f64::from(q.y), f64::from(q.z))))
                },
            );
            if let Some(free) = free {
                at = free.add_vector(Vec3::new(0.0, -h / 2.0, 0.0));
            }
        }
        at
    }

    /// Whether the block at `at` is in `#minecraft:portals`.
    pub(in crate::game) fn in_portal_block(&self, at: Vec3) -> bool {
        let pos = at.components().map(|v| v.floor() as i32);
        self.named_block_in_tag("minecraft:portals", &self.block_name(pos))
    }

    /// `LivingEntity.dismountVehicle` from a live vehicle at `vehicle` whose
    /// block (`blockPosition`) is in `#minecraft:portals`: the rider leaves by
    /// the same free-position branch as from a removed vehicle, not beside it.
    /// True when it did.
    pub(super) fn dismount_in_portal(&mut self, vehicle: Vec3) -> bool {
        if !self.in_portal_block(vehicle) {
            return false;
        }
        self.dismount_removed_vehicle(vehicle.y);
        true
    }

    /// `Entity.positionRider` for the mobs (and other players) sitting on a
    /// cushion: its passenger attachment `(0, 0.25, 0)`, less the rider's own
    /// vehicle attachment. A server sends no position for a passenger, so
    /// every client seats it here.
    pub(super) fn seat_cushion_mobs(&mut self, riding: &super::passengers::Riders) {
        for c in &self.cushions {
            let Some(js) = riding.get(&c.id) else {
                continue;
            };
            for &j in js {
                let m = &mut self.mobs[j];
                // Cushion's box is 1 wide.
                let offset = horizon_client::mobs::riders::vehicle_attachment(m, 1.0);
                let at = Vec3::new(c.position.x, c.position.y + 0.25 - offset, c.position.z);
                m.position = at;
                m.previous = at;
                m.velocity = Vec3::ZERO;
                m.fall_distance = 0.0;
                m.on_ground = false;
                m.extra.passenger = true;
                m.ai.nav.stop();
            }
        }
    }

    /// `Player.rideTick` on a cushion: hold the seat, and get up on sneak.
    pub(super) fn tick_cushion_riding(&mut self, keys: Keys) -> bool {
        let Some(c) = self
            .cushions
            .iter()
            .find(|c| Some(c.id) == self.riding)
            .cloned()
        else {
            return false;
        };
        if keys.shift {
            self.get_up_from_cushion(&c);
            return true;
        }
        let seat = c.seat(self.rider_attachment());
        if let Some(p) = self.player.as_mut() {
            self.previous_position = p.position;
            p.position = seat;
            p.velocity = Vec3::ZERO;
            p.fall_distance = 0.0;
        }
        true
    }

    /// `CushionRenderer`: the coloured model, rotated to the nearest
    /// direction, with its bottom on the cushion's position.
    pub(super) fn cushion_geometry<'a>(
        &'a self,
        camera: glam::DVec3,
        key: &'a mut String,
    ) -> impl FnMut(&Cushion, &mut Vec<horizon_client_render::render_geometry::Vertex>) + 'a {
        let scale = self.view_scale();
        let sprites = &self.gui.atlas.sprites;
        let model = self.cushion_model.as_ref();
        let mut poses = Poses::pooled();
        if let Some(model) = model {
            poses.reset(model);
        }
        move |c, out| {
            let Some(model) = model else { return };
            let a = aabb(c.bounds());
            let (lo, hi) = (a.min_position(), a.max_position());
            let (lo, hi) = (
                glam::DVec3::new(lo.x, lo.y, lo.z),
                glam::DVec3::new(hi.x, hi.y, hi.z),
            );
            let range = default_range(hi - lo, scale);
            let Some(sight) = self.entity_sight(camera, (lo + hi) / 2.0, range, lo, hi) else {
                return;
            };
            key.clear();
            key.push_str("entity/cushion/");
            key.push_str(c.color_name());
            key.push_str("_cushion");
            let Some(uv) = sprites.get(key.as_str()).map(|r| [r.u0, r.v0, r.u1, r.v1]) else {
                return;
            };
            let culling = self.sighted_decision(sight, || self.entity_cull_decision(c, 1.0));
            if culling.hides_entity() {
                return;
            }
            // `EntityRenderer.getPackedLightCoords` probes at the eye height.
            let l = self.world.light(
                c.position.x.floor() as i32,
                (c.position.y + 0.2125).floor() as i32,
                c.position.z.floor() as i32,
            );
            let packed = (u32::from(l >> 4) * 16) | ((u32::from(l & 15) * 16) << 8);
            if !self.mod_entity_pre(camera, out, || {
                let at = super::entity_culling::at(c.position);
                super::native_thing_draw::Thing::new(
                    c.id,
                    "minecraft:cushion",
                    self.frame_partial_ticks().0,
                    at,
                    at,
                )
                .turned(None, [c.yaw, 0.0])
                .lit(packed)
                .culled(culling)
                .in_run()
            }) {
                return;
            }
            let entity_start = out.len();
            let p = glam::DVec3::new(c.position.x, c.position.y, c.position.z) - camera;
            let base = glam::Mat4::from_translation(p.as_vec3())
                * glam::Mat4::from_rotation_y((180.0 - snap_yaw(c.yaw)).to_radians())
                * glam::Mat4::from_rotation_x(std::f32::consts::PI)
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.25, 0.0));
            horizon_client::mobs::render::draw(
                model,
                base,
                &poses,
                uv,
                0xFFFF_FFFF,
                packed,
                0,
                out,
            );
            self.finish_lit_entity(culling, c, out, entity_start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;

    /// `Entity.saveWithoutId` writes `OnGround` and `fall_distance`; a
    /// cushion never moves, so a save keeps what it was loaded with.
    #[test]
    fn a_cushion_save_keeps_its_loaded_ground_state() {
        use crate::entity_nbt::{cushion_from_nbt, cushion_to_nbt};
        let d = |v: f64| Tag::Double(v.to_bits());
        let pos = Tag::List(vec![d(0.5), d(64.0), d(0.5)]);
        let raw = Tag::compound([
            ("Pos", pos),
            ("block_pos", Tag::IntArray(vec![0, 64, 0])),
            ("OnGround", Tag::Byte(1)),
            ("fall_distance", d(20.0)),
        ]);
        let c = cushion_from_nbt(&raw, 1).unwrap();
        let saved = cushion_to_nbt(&c, [1, 2, 3, 4], Some(&raw));
        assert_eq!(saved.get("OnGround"), Some(&Tag::Byte(1)));
        assert_eq!(saved.get("fall_distance"), Some(&d(20.0)));
        let fresh = cushion_to_nbt(&c, [1, 2, 3, 4], None);
        assert_eq!(fresh.get("OnGround"), Some(&Tag::Byte(0)));
        assert_eq!(fresh.get("fall_distance"), Some(&d(0.0)));
    }

    /// `Cushion.getCushionItemStackWithData`: a named cushion drops named.
    #[test]
    fn a_named_cushion_drops_with_its_name() {
        let c = Cushion {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 1,
            position: Vec3::ZERO,
            pos: [0, 64, 0],
            yaw: 0.0,
            color: 1,
            check_interval: 0,
            custom_name: Some(Tag::String("Seat".into())),
            size_answer: None,
        };
        let stack = c.item_stack_with_data();
        assert_eq!(&*stack.item, "minecraft:orange_cushion");
        assert!(stack.data().is_some_and(|d| d.custom_name.is_some()));
        // An unnamed one gains no component.
        let c = Cushion {
            custom_name: None,
            ..c
        };
        assert!(c.item_stack_with_data().data().is_none());
    }
}

#[cfg(test)]
#[path = "tests/cushion_drop_tests.rs"]
mod cushion_drop_tests;
