//! Falling block entities (`FallingBlockEntity.tick`): one block's tick (`tick_one_falling`), its move
//! (`fall_step`) and the item entity it leaves as a drop (`drop_falling_block`, `Entity.spawnAtLocation`).
use super::*;

/// The most model variants cached for one block state: past it a falling
/// block rebuilds its model each frame instead of growing the cache. A
/// state's seeded selection has few distinct outcomes (one for a plain cube).
const FALLING_CACHE_PER_STATE: usize = 16;
/// The most falling model variants cached across all states, bounding the
/// cache however many states a server sends falling blocks of.
const FALLING_CACHE_TOTAL: usize = 2048;

/// The fewest falling blocks whose in-air ticks are worth waking the frame's helpers for.
const SHARED_AIR_MOVES: usize = 512;

/// What a tick that only moves a falling block writes ([`AirScene::air_move`]).
pub(in crate::game) struct AirMove {
    from: Vec3,
    next: Vec3,
    wanted: Vec3,
    age: i32,
    support: horizon_world::ground_support::GroundState,
}

impl AirMove {
    pub(in crate::game) fn apply(&self, f: &mut FallingBlock) {
        f.previous = self.from;
        f.position = self.next;
        f.age = self.age;
        f.velocity = horizon_client::entity_rules::scale_air_drag(self.wanted);
        f.on_ground = false;
        f.support = self.support;
        f.add_drop(self.from.y);
    }
}

/// The parts of the game an in-air tick reads, none of them changed by one.
struct AirScene<'a> {
    world: &'a World,
    collision: &'a horizon_world::block_collision::BlockCollisionRegistry,
    border: &'a horizon_core::geometry::border::BorderGeometry,
    facts: &'a horizon_items::blocks::BlockFacts,
    entities: &'a [Aabb],
}

impl AirScene<'_> {
    /// `f`'s tick when it only moves the block: every cell its box crosses is air and nothing
    /// stops it, so no block or entity can act on it. None for any other tick.
    fn air_move(&self, f: &FallingBlock) -> Option<AirMove> {
        if self.facts.is_air(f.state)
            || f.stuck.length_squared() > 1.0e-7
            || f.portal.cooldown != 0
            || f.portal.process.is_some()
            || f.touched_water
        {
            return None;
        }
        let mut wanted = f.velocity;
        wanted.y -= horizon_client::entity_rules::EntityRules::get_gravity(f);
        let from = f.position;
        let next = Vec3::new(from.x + wanted.x, from.y + wanted.y, from.z + wanted.z);
        // Where it would be placed or dropped for leaving the world or its age is a full tick.
        let age = f.age.wrapping_add(1);
        let y = next.y.floor() as i32;
        let outside = y <= self.world.bottom_y() || y >= self.world.top_y();
        if age > 600 || age > 100 && outside {
            return None;
        }
        // With the block's own size too: a mod may shrink it, and the portal step still sweeps
        // that box.
        let block = horizon_client::falling_block::bounds(from);
        let swept = f.bounds().union_bounds(block).expand_towards(wanted);
        let mut blocks = collisions::SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: Some(collisions::PowderSnowSubject {
                fall_distance: f.fall_distance,
                falling_block: true,
                ..Default::default()
            }),
        };
        let near = swept.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        if self.border.is_inside_close_to_border(from.x, from.z, swept)
            || self.entities.iter().any(|e| e.intersects(near))
            || !blocks.cells_without_collision(swept)
        {
            return None;
        }
        let (min, max) = (swept.min_position(), swept.max_position());
        // The cells of the whole move, which its effects, fall damage and concrete's water clip
        // read. After the collision test, which refuses a box of too many cells to walk.
        let cell = |v: f64| v.floor() as i32;
        for x in cell(min.x - 1.0e-7)..=cell(max.x + 1.0e-7) {
            for z in cell(min.z - 1.0e-7)..=cell(max.z + 1.0e-7) {
                for y in cell(min.y - 1.0e-7)..=cell(max.y + 1.0e-7) {
                    if !self.facts.is_air(self.world.block(x, y, z)) {
                        return None;
                    }
                }
            }
        }
        let mut support = f.support;
        horizon_client::entities::check_body_support(
            &mut blocks,
            next,
            horizon_client::falling_block::bounds(next),
            false,
            Some(wanted),
            None,
            &mut support,
        );
        Some(AirMove {
            from,
            next,
            wanted,
            age,
            support,
        })
    }
}

/// The cell under the feet of a box that stands in one column of cells.
fn one_column(bounds: Aabb) -> Option<BlockPos> {
    let (min, max) = (bounds.min_position(), bounds.max_position());
    (min.x.floor() == max.x.floor() && min.z.floor() == max.z.floor()).then(|| {
        BlockPos::new(
            min.x.floor() as i32,
            (min.y - 1.0e-6).floor() as i32,
            min.z.floor() as i32,
        )
    })
}

impl FallingBlock {
    /// `Entity.updateFallDistanceAndCheckFallDamage` uses the recorded
    /// heights. A falling block never refreshes its fluid sample, so water
    /// touched on a previous tick still zeroes a piston's drop too.
    fn add_drop(&mut self, from_y: f64) {
        let dy = self.position.y - from_y;
        if self.touched_water {
            self.fall_distance = 0.0;
        } else if dy < 0.0 {
            self.fall_distance -= dy;
        }
    }

    /// `Entity.<init>` makes the UUID from the block's own random even when
    /// `Entity.load` or `Entity.recreateFromPacket` will replace that UUID.
    pub(super) fn initial_random() -> (horizon_core::random::EntityRandom, [i32; 4]) {
        let mut random =
            horizon_core::random::EntityRandom::own(horizon_client::random_source::entity());
        let uuid = horizon_client::save::insecure_uuid(&mut random);
        (random, uuid)
    }
}

impl Game<'_> {
    /// `FallingBlockEntity.<init>`: both a block released by the level and
    /// one thrown by a mod have a UUID before the first track or save.
    pub(super) fn add_falling_block(
        &mut self,
        state: BlockStateId,
        start_pos: BlockPos,
        position: Vec3,
        velocity: Vec3,
        damage: horizon_client::falling_block::Damage,
        drop_item: bool,
    ) {
        let id = self.take_entity_id();
        let (random, uuid) = FallingBlock::initial_random();
        self.persist.uuids.insert(id, uuid);
        self.falling.push(Box::new(FallingBlock {
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            id,
            random,
            state,
            start_pos,
            position,
            previous: position,
            velocity,
            age: 0,
            no_gravity: false,
            portal: Default::default(),
            drop_item,
            fall_distance: 0.0,
            on_ground: false,
            support: Default::default(),
            stuck: Vec3::ZERO,
            touched_water: false,
            damage,
            saved: None,
            size_answer: None,
        }));
    }

    /// The cached model a falling `state` shows that started at
    /// `start_pos`, given to `with` along with which of the state's cached models it is (None
    /// past the cache's caps). Cache only model-dependent work, never an entity's seed, light or pose.
    fn falling_mesh<R>(
        &self,
        state: BlockStateId,
        start_pos: BlockPos,
        with: impl FnOnce(Option<usize>, &FallingModel) -> R,
    ) -> Option<R> {
        // `FallingBlockRenderer`: the model is picked by the block's starting position.
        // The slot list is written into the reused scratch, so a cache hit
        // allocates nothing; a miss collects the models once to build it.
        let seed = horizon_core::random::position_seed(start_pos);
        let mut slots = self.falling_slots.borrow_mut();
        self.pack
            .render
            .model_catalog
            .model_slots_at(state, start_pos, &mut slots)
            .ok()?;
        // Baked-model slots are stable until the pack is replaced, which
        // clears the cache. Keep multipart order and duplicates: both affect
        // the emitted vertices. Past the caps a miss is built uncached and
        // not stored, so the cache stays bounded however many states and
        // variants a server sends falling blocks of.
        let mut cache = self.falling_vertices.borrow_mut();
        let hit = cache
            .entries
            .get(&state)
            .and_then(|entries| entries.iter().position(|model| model.slots == *slots));
        if let Some(i) = hit {
            return Some(with(Some(i), &cache.entries.get(&state)?[i]));
        }
        let model = self.falling_model_uncached(state, seed, slots.clone());
        let per_state = cache.entries.get(&state).map_or(0, Vec::len);
        if per_state < FALLING_CACHE_PER_STATE && cache.total < FALLING_CACHE_TOTAL {
            cache.total += 1;
            let entry = cache.entries.entry(state).or_default();
            entry.push(model);
            Some(with(Some(per_state), entry.last()?))
        } else {
            Some(with(None, &model))
        }
    }

    pub(super) fn falling_model_vertices(
        &self,
        state: BlockStateId,
        start_pos: BlockPos,
        origin: glam::Vec3,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let start = out.len();
        self.falling_mesh(state, start_pos, |_, model| {
            out.extend_from_slice(&model.vertices)
        });
        let matrix = glam::Mat4::from_translation(origin);
        for vertex in &mut out[start..] {
            vertex.pos = matrix
                .transform_point3(glam::Vec3::from_array(vertex.pos))
                .to_array();
            vertex.light = light;
        }
        self.lit_entity(start..out.len());
    }

    /// [`Self::instance_falling_block`] for a block [`Self::moving_block_vertices`] would write:
    /// each face lit at its own cell. False when a face is tinted, which depends on where it is.
    pub(super) fn instance_moving_block(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        origin: glam::Vec3,
        out: &[Vertex],
    ) -> bool {
        let tables = &self.pack.context.tables;
        let mut blocks = self.block_instances.borrow_mut();
        let mut lights = [0; 6];
        let mesh = self.falling_mesh(state, pos, |entry, model| {
            for (light, quad) in lights.iter_mut().zip(model.faces.as_ref()?) {
                let coords = tables.flat_light(state, [pos.x, pos.y, pos.z], quad, |p| {
                    self.world.light(p[0], p[1], p[2])
                });
                // Light coords (block << 4 | sky << 20) as the vertex packs them.
                *light = ((coords >> 16 & 0xF0) | ((coords & 0xF0) << 8)) as u16;
            }
            // Keys of their own: a falling block's mesh carries the entity's tint.
            let key = (u64::from(state.0) << 32) | 1 << 31 | entry? as u64;
            blocks.mesh(key, || Some(model.vertices.clone()))
        });
        let Some(Some(mesh)) = mesh else {
            return false;
        };
        self.push_block_instance(&mut blocks, mesh, origin, lights, out)
    }

    /// Whether this frame's blocks can be drawn as instances: nothing wants their vertices,
    /// neither a pack nor the renderer's own passes over them.
    pub(super) fn instances_blocks(&self) -> bool {
        self.pack_ids.is_none()
            && self.native_shaders.picked.is_empty()
            && self.renderer.as_ref().is_some_and(|r| r.instances_blocks())
    }

    /// Stages the block [`Self::falling_model_vertices`] would write, tinted `tint`, as an
    /// instance drawn after `out`. False when its model can't be one: not a plain cube, blended,
    /// or one model too many this frame.
    pub(super) fn instance_falling_block(
        &self,
        state: BlockStateId,
        start_pos: BlockPos,
        tint: u32,
        origin: glam::Vec3,
        light: u32,
        out: &[Vertex],
    ) -> bool {
        let mut blocks = self.block_instances.borrow_mut();
        let mesh = self.falling_mesh(state, start_pos, |entry, model| {
            let key = (u64::from(state.0) << 32) | entry? as u64;
            blocks.mesh(key, || {
                // Blended faces are sorted with the rest of the frame's from the stream.
                (!model.blended).then(|| {
                    let mut vertices = model.vertices.clone();
                    for v in &mut vertices {
                        v.color = horizon_client::hud_layout::multiply(v.color, tint);
                    }
                    vertices
                })
            })
        });
        let Some(Some(mesh)) = mesh else {
            return false;
        };
        self.push_block_instance(&mut blocks, mesh, origin, [light as u16; 6], out)
    }

    // Moving and falling blocks share the buffer with flag layers and beams.
    // Reserve first so a failed growth leaves earlier draws intact and the
    // caller can still emit this block's ordinary vertices.
    fn push_block_instance(
        &self,
        blocks: &mut horizon_client::gfx::BlockInstances,
        mesh: u32,
        origin: glam::Vec3,
        lights: [u16; 6],
        out: &[Vertex],
    ) -> bool {
        if !self
            .renderer
            .as_ref()
            .is_some_and(|r| r.reserve_block_instances(blocks, 1))
        {
            return false;
        }
        blocks.push(
            &mut self.prepared_model_draws.borrow_mut(),
            out.len() as u32,
            mesh,
            origin.to_array(),
            lights,
        );
        true
    }

    /// One falling model, as the cache builds it
    /// on a miss: the seeded models' faces in order, at their own untransformed
    /// positions.
    fn falling_model_uncached(
        &self,
        state: BlockStateId,
        seed: i64,
        slots: Vec<u32>,
    ) -> FallingModel {
        let Ok(models) = self.pack.render.model_catalog.collect_seeded(state, seed) else {
            return FallingModel {
                slots,
                vertices: Vec::new(),
                blended: false,
                faces: None,
            };
        };
        let mut vertices = Vec::new();
        self.block_model_vertices(state, seed, glam::Mat4::IDENTITY, 0, false, &mut vertices);
        // Preserve the original coordinates, including signed zero, rather
        // than composing an identity transform with the frame's translation.
        let drawn: Vec<_> = models
            .iter()
            .flat_map(|(_, model)| &model.faces)
            .filter(|face| {
                self.pack
                    .layer_names
                    .get(&face.layer)
                    .is_some_and(|name| self.gui.atlas.sprites.contains_key(name))
            })
            .collect();
        let positions = drawn.iter().flat_map(|face| face.quad.positions);
        for (vertex, pos) in vertices.iter_mut().zip(positions) {
            vertex.pos = pos;
        }
        let blended = models
            .iter()
            .any(|(_, model)| model.faces.iter().any(|face| face.translucent));
        let faces =
            (!blended && drawn.len() <= 6 && drawn.iter().all(|face| face.quad.tint_index < 0))
                .then(|| drawn.iter().map(|face| face.quad.clone()).collect());
        FallingModel {
            slots,
            vertices,
            blended,
            faces,
        }
    }
    /// Whether every cell inside `bounds` holds air: no fluid or `entityInside`.
    /// Cells it only touches don't count (`checkInsideBlocks` deflates the box).
    fn all_air(&self, bounds: Aabb) -> bool {
        let (min, max) = (bounds.min_position(), bounds.max_position());
        let low = |v: f64| (v + 1.0e-7).floor() as i32;
        let high = |v: f64| (v - 1.0e-7).floor() as i32;
        let facts = self.res.facts();
        (low(min.x)..=high(max.x)).all(|x| {
            (low(min.z)..=high(max.z)).all(|z| {
                (low(min.y)..=high(max.y)).all(|y| facts.is_air(self.world.block(x, y, z)))
            })
        })
    }

    /// `moveEntityByPiston` applies block effects from the block's previous
    /// position (the bottom of its box) to its position after the push.
    pub(super) fn finish_falling_piston_move(&mut self, i: usize, from_y: f64) {
        let mut f = self.falling[i].clone();
        f.add_drop(from_y);
        if f.on_ground {
            self.falling_block_landed(&mut f);
        }
        self.falling.update(i, |block| *block = f);
    }
    /// `Entity.checkFallDamage` on the ground: after a fall, the block it lands
    /// on runs `fallOn`, whose `causeFallDamage` distance the falling block
    /// hurts by (`FallingBlockEntity.causeFallDamage`), then HIT_GROUND; the
    /// fall is forgotten.
    fn falling_block_landed(&mut self, f: &mut FallingBlock) {
        if f.fall_distance > 0.0 {
            let bounds = f.bounds();
            if let Some((distance, _, _)) = self.non_living_fall_on(
                f.id,
                f.position,
                bounds,
                f.support.supporting_block,
                f.fall_distance,
            ) {
                self.falling_block_impact(f, distance);
            }
            self.post_non_living_landing(f.id, f.position, f.support.supporting_block, None);
        }
        f.fall_distance = 0.0;
    }
    /// FallingBlockEntity.tick: fall with 0.04 gravity and 0.98F drag, then land.
    /// One falling block's `tick`: places or drops its block in its own tick,
    /// so a block falling onto one that just landed lands on top of it. `i` is
    /// its place in the list; the caller has checked it is ticking.
    /// `entities` are the boxes that stop its move.
    pub(in crate::game) fn tick_one_falling(&mut self, i: usize, entities: &[Aabb]) -> Result<()> {
        if self.tick_falling_in_air(i, entities)? {
            return Ok(());
        }
        // The full step can land, damage entities or create drops.
        self.flush_ordered_item_removals();
        let entity_drops = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS);
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let mut f = self.falling.extract(self.falling[i].join).unwrap();
        let original = f.clone();
        let (id, join) = (f.id, f.join);
        let step = self.fall_step(&mut f, entity_drops, entities);
        // Its move is filed at once, also for one that lands or drops.
        if step.is_ok() {
            let (from, to) = (original.position, f.position);
            self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
        }
        // `Entity.move`'s block effects come before the landing below.
        if !matches!(step, Ok(FallStep::Falling) | Err(_)) && !self.res.facts().is_air(f.state) {
            self.leaving_body_contacts(block_ticks::BodyContact::of(&f));
        }
        match step {
            Ok(FallStep::Falling) => {
                let state = f.state;
                self.falling.put_back(i.min(self.falling.len()), f);
                self.note_falling_tick(id, join, state);
                return Ok(());
            }
            Ok(FallStep::Gone) => {}
            Ok(FallStep::Dropped(at)) => self.drop_falling_block(f.state, at),
            Ok(FallStep::Landed(pos)) => self.finish_falling_block(f, pos),
            Err(error) => {
                horizon_client::join_seq::store_back(&mut f, original);
                self.falling.put_back(i.min(self.falling.len()), f);
                return Err(error);
            }
        }
        // Gone, dropped and landed owners have completed their terminal work;
        // unlike a continuing fall, they will never be put back into the list.
        self.falling.retire_extracted(id, join);
        Ok(())
    }
    /// [`Self::tick_one_falling`] for a tick that only moves the block, when no mod hears of
    /// the move ([`air_move`]). It is written where it stands: `extract` and `put_back` move the
    /// shorter side of the list, for thousands of blocks half of it each time. False, with
    /// nothing changed, for any other tick.
    fn tick_falling_in_air(&mut self, i: usize, entities: &[Aabb]) -> Result<bool> {
        if mod_api::__private::listened(mod_api::HookId::EntityMove)
            || mod_api::__private::listened(mod_api::HookId::EntityGravity)
            || self.entity_section_scope().is_some()
        {
            return Ok(false);
        }
        let f = &self.falling[i];
        let Some(moved) = self.air_scene(entities).air_move(f) else {
            return Ok(false);
        };
        let (id, join, state) = (f.id, f.join, f.state);
        self.falling.update(i, |f| moved.apply(f));
        self.note_falling_tick(id, join, state);
        Ok(true)
    }

    /// What [`AirScene::air_move`] reads, the blocks moving among `entities`.
    fn air_scene<'a>(&'a self, entities: &'a [Aabb]) -> AirScene<'a> {
        AirScene {
            world: &self.world,
            collision: self.collision,
            border: self.border.geometry(),
            facts: self.res.facts(),
            entities,
        }
    }

    /// Each block's in-air tick, or None for one that needs [`Self::fall_step`], worked out on
    /// the frame's pool: a tick that only moves a block reads the world and that block alone, so
    /// the blocks are independent of each other. Run gravity and movement hooks on
    /// the ticking thread, outside this speculative pass.
    pub(in crate::game) fn air_moves(&self, falling: &[Box<FallingBlock>]) -> Vec<Option<AirMove>> {
        let mut moves = Vec::new();
        if !mod_api::__private::listened(mod_api::HookId::EntityMove)
            && !mod_api::__private::listened(mod_api::HookId::EntityGravity)
        {
            let scene = self.air_scene(&[]);
            horizon_client::par::extend_frame(
                falling,
                falling.len() >= SHARED_AIR_MOVES,
                &mut moves,
                |part, out| out.extend(part.iter().map(|f| scene.air_move(f))),
            );
        }
        moves
    }

    /// `FrogspawnBlock.entityInside` at each of `cells`, which `f` is inside. The vanilla client's
    /// own falling block breaks them too, so a guest does not wait for the server. The level events
    /// stay queued for the pass that moves `f`: what they set off could change its entity lists.
    pub(super) fn falling_block_breaks(&mut self, f: &FallingBlock, cells: Vec<BlockPos>) {
        if cells.is_empty() {
            return;
        }
        let _cause = self.falling_block_cause(f);
        self.with_level(|b, level, ticks| {
            for pos in cells {
                b.falling_block_inside(level, ticks, pos);
            }
        });
    }

    /// One `FallingBlockEntity.tick` move of `f`.
    pub(super) fn fall_step(
        &mut self,
        f: &mut FallingBlock,
        entity_drops: bool,
        entities: &[Aabb],
    ) -> Result<FallStep> {
        if self.res.facts().is_air(f.state) {
            return Ok(FallStep::Gone);
        }
        f.previous = f.position;
        f.age = f.age.wrapping_add(1);
        f.velocity = horizon_client::entity_rules::velocity_with_gravity(
            &self.loop_context,
            f.id,
            "minecraft:falling_block",
            f.position,
            f.velocity,
            horizon_client::entity_rules::EntityRules::get_gravity(f),
        );
        let wanted = f.velocity;
        // The falling block's Entity.move goes through the move gate (arismoko/horizon#2414),
        // armed before the stuck multiplier of the move itself; PR 1a records
        // the movement unchanged.
        let mut gate = horizon_client::move_gate::armed(
            &self.loop_context,
            f.id,
            "minecraft:falling_block",
            MoverType::SelfMovement,
            wanted,
        );
        let mut wanted = gate.delta();
        // Entity.move: a cobweb it was in scales this move, which then
        // starts from rest.
        if f.stuck.length_squared() > 1.0e-7 {
            wanted = wanted.multiply(f.stuck);
            f.stuck = Vec3::ZERO;
            f.velocity = Vec3::ZERO;
        }
        let scene = collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: Some(collisions::PowderSnowSubject {
                fall_distance: f.fall_distance,
                falling_block: true,
                ..Default::default()
            }),
        };
        // Entity.isDescending: only sneaking entities descend through
        // scaffolding. Falling blocks do not sneak, so descending is always
        // false (Entity.isDescending returns isShiftKeyDown, fixes #7553).
        let context = CollisionContext::for_entity(
            CollisionEntity {
                identity: EntityIdentity(0),
                kind: horizon_world::collision_context::EntityContextKind::Other,
                y: f.position.y,
                descending: false,
                main_hand: None,
            },
            false,
        );
        // On an error the caller keeps the block as it was before this tick.
        // Entity.collide: the world border's walls and the entities that
        // `canBeCollidedWith` it (a boat, a shulker) stop it too.
        let mut collisions = collisions::EntityCollisions {
            blocks: scene,
            entities,
            border: Some((self.border.geometry(), [f.position.x, f.position.z])),
        };
        // Most falling blocks are either in open air or at rest on flat ground,
        // waiting for the server: both are told from the cells alone, without the
        // collision scan.
        let bounds = f.bounds();
        let swept = bounds.expand_towards(wanted);
        let unobstructed = !gate.skipped()
            && entities.is_empty()
            // The resolver asks this of the swept box too.
            && !(self.border.geometry()).is_inside_close_to_border(
                f.position.x,
                f.position.z,
                swept,
            );
        let known = if !unobstructed {
            None
        } else if collisions.blocks.cells_without_collision(swept) {
            Some(wanted)
        } else {
            collisions.blocks.level_ground_move(bounds, wanted)
        };
        let movement = match known {
            Some(movement) => movement,
            None => horizon_client::move_gate::entities_resolve_with_context(
                &mut gate,
                &mut collisions,
                bounds,
                wanted,
                0.0,
                false,
                context,
            )?,
        };
        // And with air in every cell it passes, no block, fluid or portal acts on it.
        let through_air = known.is_some() && self.all_air(bounds.expand_towards(movement));
        let next = Vec3::new(
            f.position.x + movement.x,
            f.position.y + movement.y,
            f.position.z + movement.z,
        );
        let from = f.position;
        f.position = next;
        if !gate.skipped() {
            f.on_ground = wanted.y < 0.0 && movement.y != wanted.y;
            let under = (known.is_some() && f.on_ground)
                .then(|| one_column(horizon_client::falling_block::bounds(f.position)))
                .flatten()
                .filter(|p| {
                    (collisions.blocks.binding).is_full_cube(self.world.block(p.x, p.y, p.z))
                });
            if let Some(under) = under {
                // The only block `findSupportingBlock` could name.
                f.support.supporting_block = Some(under);
                f.support.on_ground_no_blocks = false;
            } else {
                horizon_client::entities::check_body_support(
                    &mut collisions.blocks,
                    f.position,
                    horizon_client::falling_block::bounds(f.position),
                    f.on_ground,
                    Some(movement),
                    None,
                    &mut f.support,
                );
            }
        }
        let on_ground = !gate.skipped() && f.on_ground;
        // Entity.move stops it on the axes it collided on.
        if movement.x != wanted.x {
            f.velocity.x = 0.0;
        }
        if movement.y != wanted.y {
            f.velocity.y = 0.0;
        }
        if movement.z != wanted.z {
            f.velocity.z = 0.0;
        }
        // applyEffectsFromBlocks: WebBlock.entityInside makes it stuck
        // (Entity.makeStuckInBlock), BubbleColumnBlock.entityInside lifts or
        // drags it. Entity.move records the move unless it was blocked short
        // of a tiny one.
        let moved = movement.length_squared();
        let recorded =
            !gate.skipped() && (moved > 1.0e-7 || wanted.length_squared() - moved < 1.0e-7);
        // applyEffectsFromBlocks steps on the block below before the blocks of the move.
        if on_ground {
            self.body_steps_on_ore(f.position, f.support.supporting_block);
        }
        let world = &self.world;
        let facts = self.res.facts();
        let (registry, collision) = (&self.pack.assets.registry, self.collision);
        let mut tops = Vec::new();
        let behaviours = self.res.behaviours();
        let mut spawn = Vec::new();
        let dims = horizon_client::pose::Dimensions::from_array(f.dims());
        let effects = if through_air {
            Default::default()
        } else {
            horizon_client::falling_block::apply_effects_from_blocks_of(
                horizon_client::falling_block::Effects {
                    bounds: move |p| dims.bounds(p),
                    from,
                    to: f.position,
                    original: recorded.then_some(wanted),
                },
                &mut f.velocity,
                &mut f.fall_distance,
                &mut tops,
                |p| {
                    use horizon_client::falling_block::Inside;
                    let state = world.block(p.x, p.y, p.z);
                    if behaviours.breaks_for_falling_block(state) {
                        spawn.push(p);
                    }
                    let name = &*facts.get(state).name;
                    if name == "minecraft:cobweb" {
                        Inside::Cobweb
                    } else if name == "minecraft:lava_cauldron" {
                        Inside::LavaCauldron
                    } else if let Some(column) = horizon_client::motion::bubble_column_at(
                        world, registry, facts, collision, p,
                    ) {
                        Inside::BubbleColumn(column)
                    } else {
                        Inside::Nothing
                    }
                },
            )
        };
        // Before the landing below reads the cell it broke the spawn in.
        self.falling_block_breaks(f, spawn);
        if let Some(multiplier) = effects.stuck {
            f.stuck = multiplier;
        }
        // `LavaCauldronBlock.entityInside`: ignite before hurt. A falling
        // block skips baseTick; `FallingBlockEntity.hurtServer` always
        // returns false, so there is no burn sound, drop or early discard.
        let mut sync_velocity = false;
        if self.remote.is_none() && effects.lava_cauldrons != 0 {
            use horizon_core::nbt::{Compound, Tag};
            let raw = &mut f
                .saved
                .get_or_insert_with(|| {
                    Box::new((self.uuid_for(f.id), Tag::Compound(Compound::new())))
                })
                .1;
            if let Tag::Compound(fields) = raw {
                fields.remove(&"TicksFrozen".into());
                let fire = fields
                    .get(&"Fire".into())
                    .and_then(horizon_client::nbt_path::int_value);
                if fire.unwrap_or(0) < 300 {
                    fields.insert("Fire".into(), Tag::Short(300));
                }
            }
            let vanilla = horizon_client::entity_nbt::flag(raw, "Invulnerable")
                || horizon_client::save::number(raw.get("invulnerable_time")).unwrap_or(0) > 0;
            for _ in 0..effects.lava_cauldrons {
                let source = horizon_client::health::HurtSource {
                    damage_type: "minecraft:lava",
                    causing: 0,
                    direct: 0,
                    position: None,
                };
                sync_velocity |= !self.native_nonliving_invulnerable(
                    f.id,
                    "minecraft:falling_block",
                    source,
                    vanilla,
                );
            }
            let top = horizon_client::falling_block::bounds(f.position)
                .max_position()
                .y;
            if self.in_rain(f.position, top)
                && let Tag::Compound(fields) = raw
            {
                fields.remove(&"Fire".into());
            }
        }
        for pos in tops {
            self.bubble_column_particles(pos);
        }
        if !through_air {
            self.entity_powder_snow_particles(from, f.position, f.bounds(), f.velocity, false);
        }
        // The end of applyEffectsFromBlocks: `updateFallDistanceAndCheckFallDamage`, after the
        // blocks of the move, so what it fell through counts in the tick it lands too.
        if !through_air && !f.touched_water && (f.fall_distance > 0.0 || f.position.y < from.y) {
            let record = MovementRecord {
                from,
                to: f.position,
                original: recorded.then_some(wanted),
            };
            let broken = self.fall_break(record, |at| dims.bounds(at));
            if broken.reset {
                f.fall_distance = 0.0;
            }
            f.touched_water = broken.water;
        }
        f.add_drop(from.y);
        if on_ground {
            self.falling_block_landed(f);
        }
        // FallingBlockEntity.tick handles its portal after the move's block
        // effects, before placing/dropping on the floor under an End portal.
        let teleported = self.falling_through_portal(f);
        // FallingBlockEntity.forceTickAfterTeleportToDuplicate: crossing
        // either way through the End deliberately keeps the source's final
        // placement/drop branch, even though the source entity was removed,
        // unless `[exploits] disable_gravity_block_duplication = true`.
        if let Some(target) = teleported
            && (self.exploits.disable_gravity_block_duplication
                || (self.dim != Dim::End && target != Dim::End))
        {
            return Ok(FallStep::Gone);
        }
        let y = next.y.floor() as i32;
        let outside = y <= self.world.bottom_y() || y >= self.world.top_y();
        // isStuckInWater: concrete powder in water lands there like on the
        // ground (only the server runs this branch).
        let mut at = [
            f.position.x.floor() as i32,
            f.position.y.floor() as i32,
            f.position.z.floor() as i32,
        ];
        let mut stuck_in_water = self.remote.is_none() && self.concrete_stuck_in_water(f.state, at);
        // moveVec > 1.0: concrete powder faster than a block a tick lands in
        // the first water source block its path from last tick crossed.
        if self.remote.is_none()
            && f.velocity.length_squared() > 1.0
            && self.is_concrete_powder(f.state)
            && let Some(water) = self.concrete_water_clip(f)
        {
            at = water;
            stuck_in_water = true;
        }
        if !on_ground && !stuck_in_water && (f.age > 100 && outside || f.age > 600) {
            return Ok(if f.drop_item && entity_drops {
                FallStep::Dropped(next)
            } else {
                FallStep::Gone
            });
        }
        if on_ground || stuck_in_water {
            // On the ground the motion is multiplied by (0.7, -0.5, 0.7); in a
            // moving piston's cell the place/drop/discard branch is skipped and
            // the entity goes on to the air drag below.
            let facts = self.res.facts();
            if &*facts.get(self.world.block(at[0], at[1], at[2])).name != "minecraft:moving_piston"
            {
                return Ok(FallStep::Landed(at));
            }
            f.velocity = f.velocity.multiply(Vec3::new(0.7, -0.5, 0.7));
        }
        // Entity.scale(getAirDrag()): 0.98F, widened before it scales motion.
        f.velocity = horizon_client::entity_rules::scale_air_drag(f.velocity);
        // `Entity.markHurt` sets syncVelocity even though hurtServer
        // returns false. Only a continuing fall has a tracker to update.
        if sync_velocity
            && teleported.is_none()
            && let Some(host) = &self.lan
        {
            use horizon_protocol::packets::play::{Clientbound, SetEntityMotion};
            let id = f.id as i32;
            host.hub.send_to_tracking(
                id,
                &Clientbound::SetEntityMotion(SetEntityMotion {
                    id,
                    velocity: f.velocity.components(),
                }),
            );
        }
        Ok(if teleported.is_some() {
            FallStep::Gone
        } else {
            FallStep::Falling
        })
    }
    /// `FallingBlockEntity.tick`'s `isStuckInWater`: a concrete-powder block
    /// whose cell `at` holds water stops falling there.
    pub(in crate::game) fn concrete_stuck_in_water(
        &self,
        state: BlockStateId,
        at: [i32; 3],
    ) -> bool {
        self.is_concrete_powder(state)
            && self
                .res
                .facts()
                .get(self.world.block(at[0], at[1], at[2]))
                .fluid
                == horizon_client::blocks::Fluid::Water
    }
    /// `FallingBlockEntity.tick`'s `blockState.getBlock() instanceof ConcretePowderBlock`.
    fn is_concrete_powder(&self, state: BlockStateId) -> bool {
        self.res
            .behaviours()
            .data(state)
            .is(horizon_world::level::classes::Class::ConcretePowder)
    }
    /// `FallingBlockEntity.tick`'s clip for concrete powder moving faster than
    /// a block a tick: `Level.clip` from last tick's position to this one with
    /// `ClipContext.Block.COLLIDER` and `ClipContext.Fluid.SOURCE_ONLY`. The
    /// block it hits, when that block holds water and `f` carries concrete
    /// powder.
    fn concrete_water_clip(&self, f: &FallingBlock) -> Option<[i32; 3]> {
        use horizon_world::world_ray::{RayBlockMode, RayFluidMode, clip_world};
        let context = CollisionContext::for_entity(
            CollisionEntity {
                identity: EntityIdentity(0),
                kind: horizon_world::collision_context::EntityContextKind::Other,
                y: f.position.y,
                descending: false,
                main_hand: None,
            },
            false,
        );
        let mut rays = ColliderSourceRays {
            blocks: super::explosion::ColliderRays {
                scene: collisions::SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: Some(collisions::PowderSnowSubject {
                        fall_distance: f.fall_distance,
                        falling_block: true,
                        ..Default::default()
                    }),
                },
                context,
                clip_data: None,
            },
            fluids: super::boats::OutlineFluidRay(self, false),
        };
        let hit = clip_world(
            &mut rays,
            f.previous,
            f.position,
            RayBlockMode::Collider,
            RayFluidMode::SourceOnly,
            4096,
        )
        .ok()?;
        let at = [hit.hit.block.x, hit.hit.block.y, hit.hit.block.z];
        (!hit.miss && self.concrete_stuck_in_water(f.state, at)).then_some(at)
    }
    /// `Entity.spawnAtLocation`: an item entity where the block was.
    pub(super) fn drop_falling_block(&mut self, state: BlockStateId, at: Vec3) {
        // Entity.spawnAtLocation: an item entity where the block was.
        let item = self.res.facts().get(state).item.clone();
        if &*item != "minecraft:air" {
            // new ItemEntity(level, x, y, z, stack): the motion is from the
            // item's own random, not the level's.
            let stack = ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item,
                count: 1,
                damage: 0,
                extra: None,
            };
            self.spawn_item_own(stack, [at.x, at.y, at.z], 10);
        }
    }
}

/// `ClipContext(Block.COLLIDER, Fluid.SOURCE_ONLY, entity)`: the blocks'
/// collision shapes in the falling block's context, and the source fluids'
/// shapes.
struct ColliderSourceRays<'a, 'r> {
    blocks: super::explosion::ColliderRays<'a, 'r>,
    fluids: super::boats::OutlineFluidRay<'a, 'r>,
}
type SourceFluid<'a, 'r> =
    <super::boats::OutlineFluidRay<'a, 'r> as horizon_world::world_ray::RayWorld>::Fluid;
impl<'a, 'r> horizon_world::world_ray::RayWorld for ColliderSourceRays<'a, 'r> {
    type Error = std::io::Error;
    type Block = BlockStateId;
    type Fluid = SourceFluid<'a, 'r>;
    fn block_state(&mut self, p: BlockPos) -> std::io::Result<BlockStateId> {
        self.blocks.block_state(p)
    }
    fn fluid_state(&mut self, p: BlockPos) -> std::io::Result<Self::Fluid> {
        self.fluids.fluid_state(p)
    }
    fn block_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
        mode: horizon_world::world_ray::RayBlockMode,
    ) -> std::io::Result<horizon_core::geometry::VoxelShape> {
        self.blocks.block_shape(state, p, mode)
    }
    fn interaction_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
    ) -> std::io::Result<horizon_core::geometry::VoxelShape> {
        self.blocks.interaction_shape(state, p)
    }
    fn fluid_is_source(&mut self, s: Self::Fluid) -> std::io::Result<bool> {
        self.fluids.fluid_is_source(s)
    }
    fn fluid_is_empty(&mut self, s: Self::Fluid) -> std::io::Result<bool> {
        self.fluids.fluid_is_empty(s)
    }
    fn fluid_is_water(&mut self, s: Self::Fluid) -> std::io::Result<bool> {
        self.fluids.fluid_is_water(s)
    }
    fn fluid_shape(
        &mut self,
        s: Self::Fluid,
        p: BlockPos,
    ) -> std::io::Result<horizon_core::geometry::VoxelShape> {
        self.fluids.fluid_shape(s, p)
    }
}

#[cfg(test)]
mod geometry_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn falling_model_cache_matches_direct_vertices() {
        // Geometry belongs to the client resource graph; server packs have no models.
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            for frame in 0..2 {
                for (name, pos, origin, light) in [
                    (
                        "minecraft:sand",
                        BlockPos::new(1, 80, 3),
                        glam::Vec3::new(-3.25, 12.5, 0.0),
                        0x7010,
                    ),
                    (
                        "minecraft:sand",
                        BlockPos::new(9, 90, -4),
                        glam::Vec3::new(8.125, -0.0, -9.5),
                        0xf020,
                    ),
                    (
                        "minecraft:gravel",
                        BlockPos::new(-2, 70, 5),
                        glam::Vec3::new(-0.0, -17.75, 2.5),
                        0x5080,
                    ),
                ] {
                    let state = game.pack.assets.registry.default_state(name).unwrap();
                    let seed = horizon_core::random::position_seed(pos);
                    let mut expected = Vec::new();
                    game.block_model_vertices(
                        state,
                        seed,
                        glam::Mat4::from_translation(origin),
                        light,
                        false,
                        &mut expected,
                    );
                    let mut actual = Vec::new();
                    game.falling_model_vertices(state, pos, origin, light, &mut actual);
                    let (_, tint) = game.falling_block_face_sprite(state).unwrap();
                    let tint = horizon_client::mobs::render::abgr(tint);
                    for vertices in [&mut expected, &mut actual] {
                        for v in vertices {
                            v.color = horizon_client::hud_layout::multiply(v.color, tint);
                        }
                    }
                    assert!(!expected.is_empty());
                    assert_eq!(actual.len(), expected.len());
                    for (a, b) in actual.iter().zip(&expected) {
                        assert_eq!(
                            a.pos.map(f32::to_bits),
                            b.pos.map(f32::to_bits),
                            "frame {frame}"
                        );
                        assert_eq!(a.uv.map(f32::to_bits), b.uv.map(f32::to_bits));
                        assert_eq!(a.glint_uv.map(f32::to_bits), b.glint_uv.map(f32::to_bits));
                        assert_eq!(
                            (a.color, a.light, a.normal, a.layer),
                            (b.color, b.light, b.normal, b.layer)
                        );
                    }
                }
            }
        });
    }
}
