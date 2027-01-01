//! `ExperienceOrb` physics/merging, orb lava contact scans, and player `Experience` / `LevelUpSound`.
use super::*;

/// `ExperienceOrbRenderer.submit`'s billboard before its 0.3 scale, in the
/// order of its four `vertex` calls (bottom left, bottom right, top right, top
/// left). The quad is a whole block tall about the orb's centre and hangs a
/// quarter of it below.
pub const ORB_QUAD: [[f32; 2]; 4] = [[-0.5, -0.25], [0.5, -0.25], [0.5, 0.75], [-0.5, 0.75]];
/// `poseStack.scale(0.3F, 0.3F, 0.3F)`.
pub const ORB_QUAD_SCALE: f32 = 0.3;
static NEXT_ORB_SECTION_ORDER: AtomicU64 = AtomicU64::new(1);

impl ExperienceOrb {
    /// A fresh orb (`new ExperienceOrb(level, pos, motion, value)`): full
    /// health, no age, fall or followed player, not yet ticked.
    pub fn new(id: u32, position: Vec3, velocity: Vec3, value: i32) -> Self {
        Self {
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            id,
            position,
            previous: position,
            velocity,
            value,
            age: 0,
            on_ground: false,
            support: Default::default(),
            count: 1,
            ticks: 0,
            health: 5,
            air: 300,
            no_gravity: false,
            following: None,
            first_tick: true,
            fall_distance: 0.0,
            fire_ticks: 0,
            stuck: Vec3::ZERO,
            size_answer: None,
        }
    }
    /// `PersistentEntitySectionManager.Callback.onMove` appends to the new section.
    pub fn set_position(&mut self, position: Vec3) {
        if self.join.is_joined()
            && SectionPos::containing(self.position) != SectionPos::containing(position)
        {
            self.enter_section();
        }
        self.position = position;
    }

    pub(super) fn enter_section(&mut self) {
        self.section_order = NEXT_ORB_SECTION_ORDER.fetch_add(1, Ordering::Relaxed);
    }

    /// `ExperienceOrb.hurtServer`: the damage comes off the health as an
    /// `int`; an orb at 0 or below is discarded. True when it is gone.
    pub fn hurt(&mut self, damage: f32) -> bool {
        self.health = (self.health as f32 - damage) as i32;
        self.health <= 0
    }
    /// Vanilla `[width, height, eye_height]` (`EntityType.EXPERIENCE_ORB`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [0.5_f32, 0.5_f32, 0.5_f32 * 0.85_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    /// The box of an orb whose `position` (the bottom of the box) is `at`.
    pub fn box_at(at: Vec3) -> Aabb {
        let h = 0.25;
        Aabb::new(
            Vec3::new(at.x - h, at.y, at.z - h),
            Vec3::new(at.x + h, at.y + 0.5, at.z + h),
        )
    }
    pub fn bounds(&self) -> Aabb {
        let [w, height, _] = self.dims();
        let h = f64::from(w) / 2.0;
        let at = self.position;
        Aabb::new(
            Vec3::new(at.x - h, at.y, at.z - h),
            Vec3::new(at.x + h, at.y + f64::from(height), at.z + h),
        )
    }
    /// `ExperienceOrb.unstuckIfPossible`, which the orb's constructor runs as
    /// `if (!level.noCollision(box)) unstuckIfPossible(box.getSize())`: the free
    /// spot nearest the box's centre, searched in a cube of the box's size
    /// around it. `None` when the box is already free (the orb then keeps its
    /// exact position) or when nothing free is that close. `shape(p)` is the
    /// block's collision shape at `p`, in world coordinates.
    pub fn unstuck(
        at: Vec3,
        border: &BorderBounds,
        mut shape: impl FnMut(BlockPos) -> Option<VoxelShape>,
    ) -> Option<Vec3> {
        let bounds = Self::box_at(at);
        let size = bounds.average_size();
        let lo = bounds.min_position();
        let cells = |v: f64| (v - 1.0e-7).floor_i32() - 1..=(v + 1.0e-7).floor_i32() + 1;
        // noCollision(box): a block shape reaching into it leaves the orb stuck.
        let mut stuck = false;
        'cells: for x in cells(lo.x) {
            for y in cells(lo.y) {
                for z in cells(lo.z) {
                    if shape(BlockPos::new(x, y, z))
                        .is_some_and(|s| s.boxes().iter().any(|b| b.intersects(bounds)))
                    {
                        stuck = true;
                        break 'cells;
                    }
                }
            }
        }
        if !stuck {
            return None;
        }
        // `AABB.ofSize(center, size, size, size)`: where the box's centre may
        // go, a cube of the box's mean size around its centre.
        let allowed = Aabb::of_size(bounds.center(), Vec3::new(size, size, size));
        find_free_position(allowed, bounds.center(), bounds.size(), border, shape)
            .map(|p| p.subtract(Vec3::new(0.0, bounds.size().y / 2.0, 0.0)))
    }
    /// `ExperienceOrb.canMerge(orb, id, value)` for an orb that is not removed:
    /// the same value and ids a multiple of 40 apart.
    pub fn can_merge(&self, id: u32, value: i32) -> bool {
        self.value == value && (self.id as i32).wrapping_sub(id as i32) % 40 == 0
    }
    /// The experience one pickup gives: `playerTouch` gives only a positive
    /// remainder, so an orb of value 0 or below gives none. Mods see this too.
    pub fn points(&self) -> u32 {
        self.value.max(0) as u32
    }
    /// ExperienceOrb.getExperienceValue: the largest orb size not above `value`.
    pub fn split(value: u32) -> u32 {
        [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3, 1]
            .into_iter()
            .find(|&v| value >= v)
            .unwrap_or(1)
    }
    /// ExperienceOrb.getIcon
    pub fn icon(&self) -> u32 {
        match self.value {
            2477.. => 10,
            1237.. => 9,
            617.. => 8,
            307.. => 7,
            149.. => 6,
            73.. => 5,
            37.. => 4,
            17.. => 3,
            7.. => 2,
            3.. => 1,
            _ => 0,
        }
    }
    /// `Entity.getLightProbePosition`: the block an entity is lit from is the
    /// one its eye is in. An orb's box is half a block, so its eye is
    /// `0.5 * 0.85` above its feet (`EntityDimensions.defaultEyeHeight`).
    pub fn light_probe_y(&self) -> f64 {
        self.position.y + self.eye_height()
    }
    /// `ExperienceOrbRenderer.getBlockLightLevel` over `EntityRenderer`'s
    /// packing: the level's block light raised by 7 and clamped, the sky
    /// light unchanged. `light` is the level's packed light.
    pub fn render_light(&self, light: i32) -> u32 {
        let block = ((light & 15) + 7).clamp(0, 15);
        let sky = light >> 4;
        (u32::try_from(sky).unwrap_or(0) * 16) | ((u32::try_from(block).unwrap_or(15) * 16) << 8)
    }
    /// `ExperienceOrb.setUnderwaterMovement`: buoyancy and drag before moving.
    pub(super) fn set_underwater_movement(&mut self) {
        // Vanilla widens float constants before applying double arithmetic.
        self.velocity = Vec3::new(
            self.velocity.x * f64::from(0.99_f32),
            (self.velocity.y + f64::from(5.0e-4_f32)).min(f64::from(0.06_f32)),
            self.velocity.z * f64::from(0.99_f32),
        );
    }
    pub fn tick(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry,
        player: Option<[f64; 3]>,
        server: bool,
        next_float: &mut dyn FnMut() -> f32,
        border: Option<&BorderGeometry>,
        fluids: &crate::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        on_sound: &mut dyn FnMut([f64; 3], f32),
    ) -> bool {
        let (stays, _) = self.tick_among(
            world,
            facts,
            collision,
            player,
            server,
            next_float,
            border,
            fluids,
            context,
            on_sound,
            &[],
        );
        stays
    }
    /// [`Self::tick`], its move also stopped by `entities`: the boxes of the
    /// entities that `canBeCollidedWith` it (`EntityGetter.getEntityCollisions`).
    /// Also gives the move it made, whose fall bookkeeping the caller finishes.
    pub fn tick_among(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry,
        player: Option<[f64; 3]>,
        server: bool,
        next_float: &mut dyn FnMut() -> f32,
        border: Option<&BorderGeometry>,
        fluids: &crate::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        on_sound: &mut dyn FnMut([f64; 3], f32),
        entities: &[Aabb],
    ) -> (bool, OrbMove) {
        let mut world = world;
        self.tick_among_inner(
            &mut world,
            facts,
            collision,
            player,
            server,
            next_float,
            border,
            fluids,
            context,
            Some(on_sound),
            entities,
            None,
            &mut |_, _| false,
        )
    }

    /// `ExperienceOrb.tick` as in `tick_among`, consulting the hook at
    /// each actual hurt. A silent orb has no sound callback or pitch draw.
    pub fn tick_among_with_hook(
        &mut self,
        mut world: &mut World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry,
        player: Option<[f64; 3]>,
        server: bool,
        next_float: &mut dyn FnMut() -> f32,
        border: Option<&BorderGeometry>,
        fluids: &crate::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        on_sound: Option<&mut dyn FnMut([f64; 3], f32)>,
        entities: &[Aabb],
        blocks: Option<&BoundMovementProperties>,
        invulnerable: &mut dyn FnMut(&mut World, &str) -> bool,
    ) -> (bool, OrbMove) {
        self.tick_among_inner(
            &mut world,
            facts,
            collision,
            player,
            server,
            next_float,
            border,
            fluids,
            context,
            on_sound,
            entities,
            blocks,
            &mut |world, damage| invulnerable(world, damage),
        )
    }

    fn tick_among_inner<W: std::ops::Deref<Target = World>>(
        &mut self,
        world: &mut W,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry,
        player: Option<[f64; 3]>,
        server: bool,
        next_float: &mut dyn FnMut() -> f32,
        border: Option<&BorderGeometry>,
        fluids: &crate::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        on_sound: Option<&mut dyn FnMut([f64; 3], f32)>,
        entities: &[Aabb],
        blocks: Option<&BoundMovementProperties>,
        invulnerable: &mut dyn FnMut(&mut W, &str) -> bool,
    ) -> (bool, OrbMove) {
        // `ExperienceOrb.tick`'s client prologue: on a client the orb's first
        // tick only clears `firstTick` — no fluids, gravity, move or age. The
        // server takes the full tick (which clears the flag as well).
        if !server && self.first_tick {
            self.first_tick = false;
            return (
                true,
                OrbMove {
                    skipped: true,
                    from: self.position,
                    original: None,
                    in_water: false,
                    in_lava: false,
                    reset_fall: false,
                    clear_freeze: false,
                    was_on_fire: false,
                    cactuses: 0,
                },
            );
        }
        self.first_tick = false;
        self.ticks += 1;
        self.previous = self.position;
        // `Entity.baseTick`'s fluid step, whose `updateFluidOnEyes` answer the
        // water branch below reads: the orb's eye, not its feet, decides.
        let (eye_in_water, in_water, in_lava) = self.update_fluids(world, fluids, context);
        // `Entity.baseTick`'s fire step, right after the fluid step: an orb is
        // not fire immune, so each 20th tick of a burn hurts it for 1 (out of
        // lava; `isInLava` is false on the first tick), unless it refuses
        // `on_fire` (`ExperienceOrb.hurtServer`'s `isInvulnerableToBase`: an
        // `Invulnerable` orb keeps its health). The client only
        // `clearFire`s (`min(0, ticks)`). A burn that empties its health discards it.
        let mut burnt_out = false;
        if !server {
            self.fire_ticks = self.fire_ticks.min(0);
        } else {
            if self.fire_ticks > 0 {
                if self.fire_ticks % 20 == 0 && !(in_lava && self.ticks > 1) {
                    burnt_out = !invulnerable(world, "minecraft:on_fire") && self.hurt(1.0);
                }
                self.fire_ticks -= 1;
            }
        }
        let block = world.block(
            self.position.x.floor_i32(),
            self.position.y.floor_i32(),
            self.position.z.floor_i32(),
        );
        let bounds = self.bounds();
        let mut scene = SceneCollisions {
            world,
            binding: collision,
            subject: None,
        };
        // `boolean colliding = !level.noCollision(getBoundingBox())`: an orb
        // inside blocks takes no gravity until it is pushed out below.
        let colliding = !crate::collisions::no_collision_empty(&mut scene, bounds);
        // ExperienceOrb.tick: `isEyeInFluid(FluidTags.WATER)` floats the orb,
        // so an orb whose eye dips into the surface floats with its feet
        // still in the air block above it.
        if eye_in_water {
            self.set_underwater_movement();
        } else if !colliding {
            self.velocity.y -= self.get_gravity();
        }
        if facts.get(block).fluid == Fluid::Lava {
            // ExperienceOrb.tick: lava throws the orb back out.
            self.velocity = Vec3::new(
                f64::from((next_float() - next_float()) * 0.2),
                f64::from(0.2f32),
                f64::from((next_float() - next_float()) * 0.2),
            );
        }
        if let Some(p) = player {
            let d = [
                (p[0] - self.position.x) / 8.0,
                (p[1] - self.position.y) / 8.0,
                (p[2] - self.position.z) / 8.0,
            ];
            let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let power = 1.0 - length;
            if power > 0.0 && length > 1e-6 {
                let power = power * power;
                self.velocity = Vec3::new(
                    self.velocity.x + d[0] / length * power * 0.1,
                    self.velocity.y + d[1] / length * power * 0.1,
                    self.velocity.z + d[2] / length * power * 0.1,
                );
            }
        }
        if player.is_none() && server && colliding {
            // `followingPlayer == null && !level().isClientSide() && colliding`: an orb that would still
            // be stuck at its next position gets
            // `Entity.moveTowardsClosestSpace`, a nudge towards the nearest
            // free side of its block.
            if !crate::collisions::no_collision_empty(&mut scene, bounds.move_by(self.velocity)) {
                let speed = next_float() * 0.2 + 0.1;
                self.move_towards_closest_space(world, facts, speed);
            }
        }
        // `double fallSpeed = getDeltaMovement().y`, taken after the stuck
        // push and before the move.
        let wanted = self.velocity;
        // The orb's Entity.move goes through the move gate (arismoko/horizon#2414); PR 1a
        // records the movement unchanged.
        let mut gate = crate::move_gate::armed(
            context,
            self.id,
            "minecraft:experience_orb",
            horizon_world::entity_move::MoverType::SelfMovement,
            wanted,
        );
        let requested = gate.delta();
        let mut wanted = requested;
        // Entity.move: a block the orb sits in (cobweb, powder snow) scales this move once
        // and stops it.
        if !gate.skipped() {
            if self.stuck.length_squared() > 1.0e-7 {
                wanted = wanted.multiply(self.stuck);
                self.velocity = Vec3::ZERO;
            }
            self.stuck = Vec3::ZERO;
        }
        // Entity.collide: the world border's walls and the entities that
        // `canBeCollidedWith` it (a boat, a shulker) stop the orb too.
        let border = border.map(|b| (b, [self.position.x, self.position.z]));
        // `PowderSnowBlock.getCollisionShape`: a fall over 2.5 blocks lands on the falling shape.
        let subject = Some(
            crate::collisions::PowderSnowSubject {
                fall_distance: self.fall_distance,
                position_class: true,
                ..Default::default()
            }
            .with_walkable(context, self.id, crate::motion::powder_snow_walkable),
        );
        let mut collisions = crate::collisions::EntityCollisions {
            blocks: SceneCollisions {
                world,
                binding: collision,
                subject,
            },
            entities,
            border,
        };
        let moved = crate::move_gate::entities_resolve_with_context(
            &mut gate,
            &mut collisions,
            bounds,
            wanted,
            0.0,
            self.on_ground,
            SceneCollisions::subject_context(subject, self.position.y),
        )
        .unwrap_or(Vec3::ZERO);
        let from = self.position;
        self.set_position(Vec3::new(
            self.position.x + moved.x,
            self.position.y + moved.y,
            self.position.z + moved.z,
        ));
        if !gate.skipped()
            && (wanted.y != 0.0
                || context.side() == horizon_world::native_load_context::LoopSide::Server)
        {
            self.on_ground = wanted.y < 0.0 && moved.y != wanted.y;
            check_body_support(
                &mut collisions.blocks,
                self.position,
                self.bounds(),
                self.on_ground,
                Some(moved),
                None,
                &mut self.support,
            );
        }
        // Entity.move's restituteMovementAfterCollisions, an orb's bounciness
        // 0: each collided axis's velocity is zeroed — x and z by Mth.equal's
        // 1.0E-5, y exactly.
        if (wanted.x - moved.x).abs() >= 1.0e-5 {
            self.velocity.x = 0.0;
        }
        if (wanted.z - moved.z).abs() >= 1.0e-5 {
            self.velocity.z = 0.0;
        }
        if moved.y != wanted.y {
            self.velocity.y = 0.0;
        }
        // ExperienceOrb.tick applies block effects after moving, before drag: a bubble
        // column lifts or drags the orb. `applyEffectsFromBlocks` walks the move's
        // axis-ordered path, the lava contact's walk, so a column the orb leaves this tick
        // still counts and one beside its path does not; one it is inside resets its fall
        // before the drop is added (the caller's `OrbMove::reset_fall`). The same walk meets
        // the cobwebs and powder snow that make the orb stuck, and the fires and cactuses that
        // hurt it.
        let mut reset_fall = false;
        let mut velocity = self.velocity;
        let mut stuck = None;
        let mut fires = Vec::new();
        let mut cactuses = 0;
        let fall_distance = self.fall_distance;
        let dims = crate::pose::Dimensions::from_array(self.dims());
        orb_inside_blocks(
            dims,
            self.previous,
            self.position,
            wanted,
            |p, start, end, precise| {
                use horizon_items::blocks::contact::{CACTUS, FIRE, SOUL_FIRE};
                let contact = facts.contact(world.block(p.x, p.y, p.z));
                if let Some(by) = stuck_by(contact, dims, fall_distance, p, start, end) {
                    stuck = Some(by);
                    return true;
                }
                match contact {
                    CACTUS => {
                        cactuses += 1;
                        return true;
                    }
                    FIRE => {
                        fires.push(1.0);
                        return true;
                    }
                    SOUL_FIRE => {
                        fires.push(2.0);
                        return true;
                    }
                    _ => {}
                }
                // A bubble column's inside shape is the whole block: reaching it is inside it
                // (and counts it), but `BubbleColumnBlock.entityInside` pushes only on a precise
                // visit.
                let Some(column) =
                    crate::motion::bubble_column_at_fluids(world, fluids, facts, collision, p)
                else {
                    return false;
                };
                if precise {
                    reset_fall |= column.push(&mut velocity);
                }
                true
            },
        );
        self.velocity = velocity;
        if let Some(stuck) = stuck {
            self.stuck = stuck;
            reset_fall = true;
        }
        let was_on_fire = self.fire_ticks > 0;
        let (discarded, clear_freeze) = if !server || burnt_out {
            (false, false)
        } else if self.burn_in_fires(world, &fires, invulnerable) {
            (true, true)
        } else {
            let (discarded, cauldron) = self.apply_lava_contact_damage_inner(
                world,
                fluids,
                wanted,
                next_float,
                on_sound,
                invulnerable,
            );
            (discarded, cauldron || !fires.is_empty())
        };
        // `Entity.move` ends in `applyEffectsFromBlocks`, which puts an orb that is not on fire,
        // nor in one, at `-getFireImmuneTicks()`, 0.
        if server && fires.is_empty() {
            self.fire_ticks = self.fire_ticks.max(0);
        }
        // `float friction = getAirDrag()` (0.98F), the ground's block
        // friction multiplied in as a float, widened once for the scale.
        let mut friction = 0.98_f32;
        if self.on_ground {
            let below = body_on_pos(
                world,
                facts,
                blocks,
                self.position,
                self.support.supporting_block,
                0.999_999,
            );
            let kind = "minecraft:experience_orb";
            friction *= block_friction(context, self.id, kind, world, facts, below);
        }
        let friction = f64::from(friction);
        // The drag scales every axis by the same friction, the ground's
        // block friction included.
        self.velocity = Vec3::new(
            self.velocity.x * friction,
            self.velocity.y * friction,
            self.velocity.z * friction,
        );
        // `if (verticalCollisionBelow && fallSpeed < -getGravity())`: the
        // landing bounce is 0.4 of the pre-move speed, not a fixed
        // restitution.
        if self.on_ground && requested.y < -0.03 {
            self.velocity.y = -requested.y * 0.4;
        }
        self.age += 1;
        let step = OrbMove {
            skipped: gate.skipped(),
            from,
            original: move_applies(wanted, moved).then_some(wanted),
            in_water,
            in_lava,
            reset_fall,
            clear_freeze,
            was_on_fire,
            cactuses,
        };
        (!discarded && !burnt_out && self.age < 6000, step)
    }
    /// `Entity.move` by a piston: it uses a pending [`ExperienceOrb::stuck`] up without scaling
    /// the push, and stops the orb.
    pub fn unstick_for_piston(&mut self) {
        if self.stuck.length_squared() > 1.0e-7 {
            self.stuck = Vec3::ZERO;
            self.velocity = Vec3::ZERO;
        }
    }
    /// `WebBlock` and `PowderSnowBlock.entityInside` after a piston's push from `from`
    /// (`PistonMovingBlockEntity.moveEntityByPiston` applies the block effects itself).
    pub fn stick_in_blocks(&mut self, world: &World, facts: &BlockFacts, from: Vec3) {
        let dims = crate::pose::Dimensions::from_array(self.dims());
        let (to, fall) = (self.position, self.fall_distance);
        let mut stuck = None;
        orb_inside_blocks(dims, from, to, to.subtract(from), |p, start, end, _| {
            let contact = facts.contact(world.block(p.x, p.y, p.z));
            let by = stuck_by(contact, dims, fall, p, start, end);
            stuck = by.or(stuck);
            by.is_some()
        });
        if let Some(stuck) = stuck {
            self.stuck = stuck;
            self.fall_distance = 0.0;
        }
    }
    /// `BaseFireBlock.entityInside` for the fire blocks the move met: FIRE_IGNITE lights the
    /// orb for 8 seconds, or counts a negative `Fire` up by one, even one that refuses the
    /// hurt, then each block hurts it with `inFire` by its own damage (`damages`). True when
    /// that discarded the orb.
    fn burn_in_fires<W>(
        &mut self,
        world: &mut W,
        damages: &[f32],
        invulnerable: &mut dyn FnMut(&mut W, &str) -> bool,
    ) -> bool {
        if damages.is_empty() {
            return false;
        }
        if self.fire_ticks < 0 {
            self.fire_ticks += 1;
        }
        if self.fire_ticks >= 0 {
            self.fire_ticks = self.fire_ticks.max(160);
        }
        damages
            .iter()
            .any(|&damage| !invulnerable(world, "minecraft:in_fire") && self.hurt(damage))
    }
    /// `LavaCauldronBlock.entityInside` and `LavaFluid.entityInside` ->
    /// `Entity.lavaHurt`: four damage on the
    /// server, through the orb's existing hurt/discard policy, playing the generic
    /// burn sound (`minecraft:entity.generic.burn`, volume 0.4, pitch 2.0 + random * 0.4)
    /// on each hurt contact. This is separate from the lava impulse at the start of the tick.
    pub fn apply_lava_contact_damage(
        &mut self,
        world: &World,
        fluids: &crate::motion::FluidResources,
        wanted: Vec3,
        next_float: &mut dyn FnMut() -> f32,
        on_sound: &mut dyn FnMut([f64; 3], f32),
    ) -> bool {
        let mut world = world;
        self.apply_lava_contact_damage_inner(
            &mut world,
            fluids,
            wanted,
            next_float,
            Some(on_sound),
            &mut |_, _| false,
        )
        .0
    }

    /// Returns whether the orb was discarded and whether to clear freeze.
    fn apply_lava_contact_damage_inner<W: std::ops::Deref<Target = World>>(
        &mut self,
        world: &mut W,
        fluids: &crate::motion::FluidResources,
        wanted: Vec3,
        next_float: &mut dyn FnMut() -> f32,
        mut on_sound: Option<&mut dyn FnMut([f64; 3], f32)>,
        invulnerable: &mut dyn FnMut(&mut W, &str) -> bool,
    ) -> (bool, bool) {
        let dims = crate::pose::Dimensions::from_array(self.dims());
        let (contacts, cauldron) =
            orb_lava_contacts(dims, self.previous, self.position, wanted, |p| {
                let state = world.block(p.x, p.y, p.z);
                if Some(state) == fluids.lava_cauldron {
                    return Some(OrbLava::Cauldron);
                }
                let fluid = fluids.fluid(state);
                if !fluid
                    .kind()
                    .same_family(horizon_world::fluid::FluidKind::Lava)
                {
                    return None;
                }
                let above = fluids.fluid(world.block(p.x, p.y + 1, p.z));
                Some(OrbLava::Fluid(if fluid.kind().same_family(above.kind()) {
                    1.0
                } else {
                    f64::from(fluid.own_height())
                }))
            });
        // `LavaCauldronBlock.entityInside`: ignition precedes even a refused
        // hurt. No fluid impulse, current or fall-distance change.
        if cauldron {
            self.fire_ticks = self.fire_ticks.max(300);
        }
        for _ in 0..contacts {
            // Entity.lavaHurt: the burn sound (and its pitch draw) only for a
            // hurt `hurtServer` took; an Invulnerable orb's refusal makes none.
            if invulnerable(world, "minecraft:lava") {
                continue;
            }
            let dead = self.hurt(4.0);
            if let Some(play) = &mut on_sound {
                let pitch = 2.0 + next_float() * 0.4;
                play([self.position.x, self.position.y, self.position.z], pitch);
            }
            if dead {
                return (true, cauldron);
            }
        }
        (false, cauldron)
    }
    /// `Entity.moveTowardsClosestSpace` from the middle of the orb's box:
    /// towards the nearest side of its block (north, south, west, east or
    /// up) without a full collision cube, at `speed` (the orb's own
    /// random, `nextFloat() * 0.2 + 0.1`).
    fn move_towards_closest_space(&mut self, world: &World, facts: &BlockFacts, speed: f32) {
        self.velocity = towards_closest_space(
            self.position,
            self.bounds(),
            self.velocity,
            world,
            facts,
            speed,
        );
    }
}

impl Experience {
    /// `Player.getBaseExperienceReward`: keep-inventory and spectators drop none.
    pub fn death_reward(&self, keep: bool) -> u32 {
        if keep {
            0
        } else {
            self.level.wrapping_mul(7).clamp(0, 100) as u32
        }
    }
    /// `ServerPlayer.restoreFrom`: only keep-inventory and spectators keep XP and the score.
    pub fn respawn(&mut self, keep: bool) {
        if !keep {
            *self = Self::default();
        }
    }
    /// `Player.getXpNeededForNextLevel`, wrapping as Java's `int` does for
    /// a level a command or a mod set out of range.
    pub fn needed(level: i32) -> i32 {
        if level >= 30 {
            (level - 30).wrapping_mul(9).wrapping_add(112)
        } else if level >= 15 {
            (level - 15).wrapping_mul(5).wrapping_add(37)
        } else {
            level.wrapping_mul(2).wrapping_add(7)
        }
    }
    /// The first half of `Player.giveExperiencePoints`: the points go to the
    /// bar and the total, and the levels they cross follow one at a time.
    pub fn add_points(&mut self, points: i32) {
        self.score = self.score.wrapping_add(points);
        self.progress += points as f32 / Self::needed(self.level) as f32;
        self.total = self.total.saturating_add(points).max(0);
    }
    /// The change `Player.giveExperienceLevels` makes: below level 0 the level,
    /// the progress and the total are 0.
    pub fn add_levels(&mut self, levels: i32) {
        self.level = self.level.saturating_add(levels);
        if self.level < 0 {
            self.level = 0;
            self.progress = 0.0;
            self.total = 0;
        }
    }
}

impl LevelUpSound {
    /// `Entity.commonTick`: called once for this player, including spectators.
    pub fn tick(&mut self) {
        self.ticks = self.ticks.wrapping_add(1);
    }

    /// `Player.giveExperienceLevels`: return the sound's volume and start its
    /// cooldown when a positive change lands on a fifth level.
    pub fn give_levels(&mut self, amount: i32, level: i32) -> Option<f32> {
        if amount > 0 && level % 5 == 0 && (self.last as f32) < self.ticks as f32 - 100.0 {
            self.last = self.ticks;
            Some((if level > 30 { 1.0 } else { level as f32 / 30.0 }) * 0.75)
        } else {
            None
        }
    }
}

/// Lava fluid has a height; a cauldron uses its filled collision shape.
pub(super) enum OrbLava {
    Fluid(f64),
    Cauldron,
}

/// The `makeStuckInBlock` multiplier of a block of kind `contact` at `p` for an orb of `dims` that
/// moves from `start` to `end`: a cobweb's, or powder snow's when the orb reaches into the shape
/// it has for an entity that fell `fall_distance`.
fn stuck_by(
    contact: u16,
    dims: crate::pose::Dimensions,
    fall_distance: f64,
    p: BlockPos,
    start: Vec3,
    end: Vec3,
) -> Option<Vec3> {
    use horizon_items::blocks::contact::{COBWEB, POWDER_SNOW};
    match contact {
        COBWEB => Some(Vec3::new(0.25, f64::from(0.05_f32), 0.25)),
        POWDER_SNOW => {
            let inside = fall_distance <= 2.5 || {
                let min = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
                let top = Vec3::new(1.0, f64::from(0.9_f32), 1.0);
                dims.bounds(start).collided_along_vector(
                    end.subtract(start),
                    &[Aabb::new(min, min.add_vector(top))],
                )
            };
            inside.then(|| Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32)))
        }
        _ => None,
    }
}

/// `Entity.checkInsideBlocks`: count each lava contact once along the
/// axis-ordered move and report whether a cauldron queued ignition.
pub(super) fn orb_lava_contacts(
    dims: crate::pose::Dimensions,
    from: Vec3,
    to: Vec3,
    wanted: Vec3,
    mut lava: impl FnMut(BlockPos) -> Option<OrbLava>,
) -> (usize, bool) {
    let mut cauldron = false;
    let hits = orb_inside_blocks(dims, from, to, wanted, |p, start, end, _| {
        let height = match lava(p) {
            None => return false,
            Some(OrbLava::Cauldron) => {
                let inside = touches_lava_cauldron(p, dims.bounds(start), end.subtract(start));
                cauldron |= inside;
                return inside;
            }
            Some(OrbLava::Fluid(height)) => height,
        };
        let min = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
        let fluid = Aabb::new(min, min.add_vector(Vec3::new(1.0, height, 1.0)));
        dims.bounds(start)
            .collided_along_vector(end.subtract(start), &[fluid])
    });
    (hits, cauldron)
}

/// `Entity.checkInsideBlocks` over an orb's move as vanilla walks it: the blocks the box
/// sweeps along Entity.move's axis-ordered path (`Direction.axisStepOrder` of `wanted`, the
/// uncollided movement), sixteen iterations in all, and the final box once more when they
/// run out. `inside(block, leg start, leg end, precise)` is asked for each block the walk
/// reaches that is not counted yet; a block it answers true for is counted once. `precise` is
/// vanilla's `isPrecise`: the leg's final box meets the block, or the leg is a block long or
/// more. Returns the count. The lava contact and the bubble-column push both walk it, so they
/// reach the same blocks.
pub(super) fn orb_inside_blocks(
    dims: crate::pose::Dimensions,
    from: Vec3,
    to: Vec3,
    wanted: Vec3,
    mut inside: impl FnMut(BlockPos, Vec3, Vec3, bool) -> bool,
) -> usize {
    let delta = to.subtract(from);
    let mut visited = std::collections::HashSet::new();
    let mut contacts = 0;
    let mut remaining = 16;
    let mut segment = |start: Vec3, end: Vec3, budget: i32| {
        let mut iterations = 0;
        let epsilon = f64::from(1.0e-5_f32);
        let target = dims
            .bounds(end)
            .deflate(Vec3::new(epsilon, epsilon, epsilon));
        // Mth.square(0.9999900000002526): a long leg makes every block it crosses precise.
        let far = 0.999_990_000_000_252_6_f64;
        let moved_far = start.distance_squared(end) > far * far;
        let _ = horizon_core::geometry::sweep_intersected_blocks(
            start,
            end,
            target,
            1_000_000,
            |p, step| {
                if step >= budget {
                    return false;
                }
                iterations = step;
                if visited.contains(&p) {
                    return true;
                }
                let precise = moved_far || target.intersects(Aabb::block(p));
                if inside(p, start, end, precise) {
                    visited.insert(p);
                    contacts += 1;
                }
                true
            },
        );
        iterations + 1
    };
    if delta.length_squared() > 0.0 {
        // Direction.axisStepOrder uses the original, uncollided movement.
        let order = if wanted.x.abs() < wanted.z.abs() {
            [1, 2, 0]
        } else {
            [1, 0, 2]
        };
        let components = delta.components();
        let mut start = from;
        for axis in order {
            if components[axis] != 0.0 {
                let mut end = start.components();
                end[axis] += components[axis];
                let end = Vec3::new(end[0], end[1], end[2]);
                remaining -= segment(start, end, remaining);
                start = end;
            }
        }
    } else {
        remaining -= segment(from, to, remaining);
    }
    if remaining <= 0 {
        segment(to, to, 1);
    }
    contacts
}
