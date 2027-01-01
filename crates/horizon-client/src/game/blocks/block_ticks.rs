//! The block phases of a level's tick (`ServerLevel.tick`): scheduled ticks, random ticks in the
//! chunks the tickets simulate, block events and moving pistons (`tick_blocks`).
use super::item_entities::joined_this_pass;
use super::*;
use horizon_client::join_seq::{JoinSeq, Joined as _};
use horizon_client::portal_sections::PortalSections;
use horizon_core::jmath::Floor;
use horizon_world::entity_move::MovementRecord;

/// The last [`Game::random_tick_chunks`] answer and what it was read from.
#[derive(Default)]
pub(super) struct TickingList {
    /// The tickets' revision, the chunk map's membership revision and its touch cursor.
    read: Option<(u64, u64, (u64, u64))>,
    chunks: Vec<(i32, i32)>,
    /// Changes each time `chunks` is made again; never shared by two lists.
    generation: u64,
}

/// Drops the comparator outputs, hopper states and moving pistons of chunks
/// that left. More than two removals at once share one retain per map, so a
/// mass unload scans each map once instead of once per chunk; one or two keep
/// the direct per-key path. Surviving entries keep their map order either way.
fn retain_removed_chunk_machines(
    removed: &[(i32, i32)],
    comparators: &mut FxHashMap<BlockPos, i32>,
    hoppers: &mut FxHashMap<(i32, i32, i32), super::machines::HopperState>,
    moving_pistons: &mut Vec<(BlockPos, horizon_world::level::MovingPiston)>,
) {
    if removed.len() > 2 {
        let removed: horizon_client::fast_hash::FxHashSet<(i32, i32)> =
            removed.iter().copied().collect();
        comparators.retain(|p, _| !removed.contains(&(p.x >> 4, p.z >> 4)));
        hoppers.retain(|p, _| !removed.contains(&(p.0 >> 4, p.2 >> 4)));
        // Its moving pistons were saved with it and load back with it.
        moving_pistons.retain(|(p, _)| !removed.contains(&(p.x >> 4, p.z >> 4)));
    } else {
        for &key in removed {
            comparators.retain(|p, _| (p.x >> 4, p.z >> 4) != key);
            hoppers.retain(|p, _| (p.0 >> 4, p.2 >> 4) != key);
            moving_pistons.retain(|(p, _)| (p.x >> 4, p.z >> 4) != key);
        }
    }
}

/// Whose block contacts [`Game::tick_contacts`] runs.
enum Contacts {
    /// The host and the guests: `ServerPlayer.doTick` runs once every level
    /// has ticked, so theirs come at the start of the next tick.
    Players,
    /// Every other entity, at the end of the pass they move in.
    Entities,
}

/// One body's move, for the blocks it went through.
pub(in crate::game) struct BodyContact {
    pub(in crate::game) movement: MovementRecord,
    /// Its box where the move ended.
    pub(in crate::game) bounds: Aabb,
    /// `AbstractArrow`, which a wooden button counts.
    pub(in crate::game) arrow: bool,
    pub(in crate::game) on_ground: bool,
    pub(in crate::game) id: u32,
}

impl BodyContact {
    pub(in crate::game) fn of(body: &impl entity::Entity) -> Self {
        Self {
            movement: movement_record(body),
            bounds: body.bounds(),
            arrow: false,
            on_ground: body.on_ground(),
            id: body.id(),
        }
    }
}

/// `body`'s move this tick: along each axis in turn, or straight to where
/// `setPos` put it.
fn movement_record(body: &impl entity::Entity) -> MovementRecord {
    let (from, to) = (body.previous_position(), body.position());
    MovementRecord {
        from,
        to,
        original: (!body.moves_by_set_pos()).then(|| to.subtract(from)),
    }
}

/// The square of the smallest body's width: what moves no further than its
/// own size leaves no block untouched between its last box and this one.
const PASSING_STEP_SQR: f64 = 0.25 * 0.25;

/// The entity-sensing blocks a body was inside during `movement`
/// (`Entity.checkInsideBlocks`); `bounds` is its box where it ended. A
/// tripwire is one only when the body met its shape on the way.
fn moved_through(
    behaviours: &Behaviours,
    registry: &horizon_world::registry::BlockRegistry,
    world: &World,
    sensing: &mut PortalSections,
    movement: MovementRecord,
    bounds: Aabb,
    out: &mut Vec<BlockPos>,
) {
    use horizon_client::block_contact::{
        InsideShape, entity_inside_shape, sweep_movement_segments,
    };
    let swept = bounds.union_bounds(bounds.move_by(movement.from.subtract(movement.to)));
    let state_count = behaviours.table.state_count();
    if !sensing.may_hold(
        &world.chunks,
        world.bottom_y(),
        world.layout().sections() as i32 - 1,
        BlockPos::containing(swept.min_position()),
        BlockPos::containing(swept.max_position()),
        |v| (v as usize) < state_count && behaviours.senses_entities(BlockStateId(v)),
    ) {
        return;
    }
    let shrink = f64::from(1.0e-5_f32);
    let _ = sweep_movement_segments(movement, |from, to, budget| {
        let end = bounds.move_by(to.subtract(movement.to));
        let start = bounds.move_by(from.subtract(movement.to));
        let mut steps = 0;
        horizon_core::geometry::sweep_intersected_blocks(
            from,
            to,
            end.deflate(Vec3::new(shrink, shrink, shrink)),
            1_000_000,
            |p, step| {
                if step >= budget {
                    return false;
                }
                steps = step;
                let state = world.block(p.x, p.y, p.z);
                if behaviours.senses_entities(state)
                    && registry.state(state).is_some_and(|s| {
                        match entity_inside_shape(&s.name, &s.properties, 0.0, p) {
                            InsideShape::Full => true,
                            InsideShape::Empty => false,
                            InsideShape::Boxes(boxes) => {
                                start.collided_along_vector(to.subtract(from), &boxes)
                            }
                        }
                    })
                {
                    out.push(p);
                }
                true
            },
        )
        .map(|_| steps + 1)
    });
}

impl Game<'_> {
    /// `Entity.checkInsideBlocks` for the entity-sensing blocks (plates,
    /// tripwires, detector rails, buttons), the lily pads under boats and the
    /// big dripleaves, for the players or for every other entity.
    fn tick_contacts(&mut self, scratch: &mut TickScratch, contacts: Contacts) -> Result<()> {
        let players = matches!(contacts, Contacts::Players);
        scratch.inside.clear();
        let guests = if players {
            self.lan_block_trigger_boxes()
        } else {
            Vec::new()
        };
        let triggering_player = self
            .player
            .as_ref()
            .filter(|_| players && !self.spectator() && !self.current_staff_vanished());
        let (ticked_through, id_end, last_id) = (
            self.ticked_entities_through,
            self.regions.entity_id_end,
            self.next_entity,
        );
        let joined = |id: u32| joined_this_pass(id, ticked_through, id_end, last_id);
        let carts = if players { &[][..] } else { &self.carts[..] };
        let carts = carts.iter().filter(|c| !joined(c.id));
        let boxes = triggering_player
            .into_iter()
            .map(|p| {
                let w = f64::from(p.dimensions.width) / 2.0;
                let h = f64::from(p.dimensions.height);
                (
                    [p.position.x - w, p.position.y, p.position.z - w],
                    [p.position.x + w, p.position.y + h, p.position.z + w],
                )
            })
            .chain(carts.clone().map(|c| {
                let p = c.position;
                (
                    [p.x - 0.49, p.y, p.z - 0.49],
                    [p.x + 0.49, p.y + 0.7, p.z + 0.49],
                )
            }))
            .chain(guests);
        for (lo, hi) in boxes {
            for x in (lo[0] + 1e-7).floor_i32()..=(hi[0] - 1e-7).floor_i32() {
                for y in (lo[1] + 1e-7).floor_i32()..=(hi[1] - 1e-7).floor_i32() {
                    for z in (lo[2] + 1e-7).floor_i32()..=(hi[2] - 1e-7).floor_i32() {
                        scratch.inside.push(BlockPos::new(x, y, z));
                    }
                }
            }
        }
        // ServerLevel.tick ticks only the entities in entity-ticking chunks, and
        // applyEffectsFromBlocks runs in their tick: a mob or item past the
        // simulation distance presses, burns and slows on nothing, and neither
        // does one that joined during this pass.
        let entity_ticking = self.entity_ticking_area();
        // A shot that flew out of the ticking chunks still ticked where it
        // started; one past them keeps no old position (its tick clears it).
        let ticked = |at: Vec3, from: Vec3, shot: bool| {
            entity_ticking(at.x.floor_i32(), at.z.floor_i32())
                || shot && entity_ticking(from.x.floor_i32(), from.z.floor_i32())
        };
        // Primed TNT and falling blocks that no spawn packet has named yet
        // tick later in this tick (`tick_late_contacts`).
        let announced = self.ordered.announced;
        let waits = |id: u32, join: JoinSeq, late: bool| joined(id) || late && join >= announced;
        // BigDripleafBlock.entityInside also asks whether the entity stands on
        // the ground and how high its feet are: the leaves its box's feet
        // layer is inside. The host, LAN guests, mobs, dropped items, boats,
        // minecarts and other entities feed it; fishing bobbers come later
        // (`tick_late_contacts`).
        scratch.standing.clear();
        // Only a big dripleaf under an entity's feet and an entity-sensing
        // block under an entity's box act below, so with none in any loaded
        // palette (the usual overworld) both sweeps read nothing: the
        // answers are kept per chunk (`sensing_sections`/`dripleaf_sections`)
        // and re-read only for chunks touched since. A global palette asks
        // about state ids no registry holds, which `state_count` turns away.
        let behaviours = self.res.behaviours();
        let state_count = behaviours.table.state_count();
        let any_dripleaf = scratch.dripleaf_sections.any(&self.world.chunks, |v| {
            (v as usize) < state_count
                && behaviours
                    .data(BlockStateId(v))
                    .is(horizon_world::level::classes::Class::BigDripleaf)
        });
        if any_dripleaf {
            if let Some(p) = triggering_player {
                standing_feet(
                    &mut scratch.standing,
                    [p.position.x, p.position.y, p.position.z],
                    p.ground.on_ground,
                    f64::from(p.dimensions.width) / 2.0,
                    self.own_entity_id() as u32,
                );
            }
            if players {
                for (at, on_ground, id) in self.lan_guest_feet() {
                    standing_feet(&mut scratch.standing, at, on_ground, 0.3, id);
                }
            } else {
                use entity::{Entity as _, entity_lists_of, for_each_entity};
                let lists = entity_lists_of!(self);
                for_each_entity!(lists, e => {
                    // A kind that `applyEffectsFromBlocks` never reaches says so
                    // (`sweeps_blocks_inside`); the carts, swept with the players
                    // below, say so too.
                    let at = e.position();
                    if !e.is_removed()
                        && e.is_alive()
                        && !waits(e.id(), e.join_seq(), e.waits_for_spawn_packet())
                        && e.sweeps_blocks_inside()
                        && entity_ticking(at.x.floor_i32(), at.z.floor_i32())
                    {
                        let b = e.bounds();
                        standing_feet(
                            &mut scratch.standing,
                            [at.x, at.y, at.z],
                            e.on_ground(),
                            (b.max_position().x - b.min_position().x) / 2.0,
                            e.id(),
                        );
                    }
                });
                // AbstractArrow.applyEffectsFromBlocks reaches a trident in the
                // ground too: it is off the box sweep only because its blocks
                // are taken from its path (`moved_through`).
                for t in lists.tridents {
                    let at = t.position;
                    if !t.is_removed()
                        && t.is_alive()
                        && !joined(t.id)
                        && entity_ticking(at.x.floor_i32(), at.z.floor_i32())
                    {
                        let b = t.bounds();
                        standing_feet(
                            &mut scratch.standing,
                            [at.x, at.y, at.z],
                            t.on_ground,
                            (b.max_position().x - b.min_position().x) / 2.0,
                            t.id,
                        );
                    }
                }
            }
            for c in carts {
                let at = c.position;
                if entity_ticking(at.x.floor_i32(), at.z.floor_i32()) {
                    standing_feet(
                        &mut scratch.standing,
                        [at.x, at.y, at.z],
                        c.on_ground,
                        0.49,
                        c.id,
                    );
                }
            }
        }
        // `with_level` copies what the blocks may ask about, so without a
        // block to tell it is not opened.
        let senses = |v| (v as usize) < state_count && behaviours.senses_entities(BlockStateId(v));
        if scratch.standing.is_empty()
            && (players || self.boats.is_empty())
            && !scratch.sensing_sections.any(&self.world.chunks, senses)
        {
            return self.process_level_events();
        }
        self.with_level(|b, level, ticks| {
            // LilyPadBlock.entityInside: a boat inside a lily pad breaks it.
            scratch.boat_cells.clear();
            let boxes = level.boat_trigger_boxes_with_positions();
            for (boat, (at, bounds)) in level.entities().boats.iter().zip(boxes) {
                if players
                    || joined(boat.id)
                    || !entity_ticking(at.x.floor() as i32, at.z.floor() as i32)
                {
                    continue;
                }
                let (lo, hi) = (bounds.min_position(), bounds.max_position());
                for x in (lo.x + 1e-7).floor_i32()..=(hi.x - 1e-7).floor_i32() {
                    for y in (lo.y + 1e-7).floor_i32()..=(hi.y - 1e-7).floor_i32() {
                        for z in (lo.z + 1e-7).floor_i32()..=(hi.z - 1e-7).floor_i32() {
                            scratch.boat_cells.push(BlockPos::new(x, y, z));
                        }
                    }
                }
            }
            for pos in scratch.boat_cells.drain(..) {
                b.boat_inside(level, ticks, pos);
            }
            // A boat can break a lily pad and trigger updates, so check the
            // sensing palettes only after those contacts.
            let state_count = b.table.state_count();
            let senses = |v| (v as usize) < state_count && b.senses_entities(BlockStateId(v));
            let any_sensing = scratch.sensing_sections.any(&level.world.chunks, senses);
            // The mobs and the other entities (items, orbs, projectiles...) too.
            // With no entity-sensing block in any loaded palette nothing they
            // touch can act, so the boxes are not walked at all.
            scratch.touched.clear();
            scratch.crossed.clear();
            if any_sensing && !players {
                use entity::{Entity as _, for_each_entity};
                let mut touch = |bounds: Aabb| {
                    let (lo, hi) = (bounds.min_position(), bounds.max_position());
                    for x in (lo.x + 1e-7).floor_i32()..=(hi.x - 1e-7).floor_i32() {
                        for y in (lo.y + 1e-7).floor_i32()..=(hi.y - 1e-7).floor_i32() {
                            for z in (lo.z + 1e-7).floor_i32()..=(hi.z - 1e-7).floor_i32() {
                                scratch.touched.push(BlockPos::new(x, y, z));
                            }
                        }
                    }
                };
                for_each_entity!(level.entities(), entity => {
                    if entity.triggers_blocks()
                        && entity.sweeps_blocks_inside()
                        && !waits(
                            entity.id(),
                            entity.join_seq(),
                            entity.waits_for_spawn_packet(),
                        )
                    {
                        let at = entity.position();
                        let from = entity.previous_position();
                        if ticked(at, from, entity.moves_by_set_pos()) {
                            let bounds = entity.bounds();
                            touch(bounds);
                            // A body can pass a string within one tick, and the
                            // string counts it then too. A mob's step can be a
                            // teleport, which passes nothing.
                            if !entity.is_living()
                                && at.subtract(from).length_squared() > PASSING_STEP_SQR
                            {
                                moved_through(
                                    b,
                                    level.registry,
                                    &*level.world,
                                    &mut scratch.sensing_sections,
                                    movement_record(entity),
                                    bounds,
                                    &mut scratch.crossed,
                                );
                            }
                        }
                    }
                });
                for crystal in level.crystals {
                    touch(crystal.bounds());
                }
                for &bounds in &level.trigger_extras {
                    touch(bounds);
                }
                for t in level.entities().tridents {
                    let at = t.position;
                    if !t.no_physics && !joined(t.id) && ticked(at, t.previous, true) {
                        moved_through(
                            b,
                            level.registry,
                            &*level.world,
                            &mut scratch.sensing_sections,
                            movement_record(t),
                            t.bounds(),
                            &mut scratch.crossed,
                        );
                    }
                }
            }
            let bottom_y = level.world.bottom_y();
            let top_section = level.world.layout().sections() as i32 - 1;
            let mut memo = None;
            let mut may_sense = |chunks: &_, pos| {
                block_may_hold(
                    &mut scratch.sensing_sections,
                    chunks,
                    bottom_y,
                    top_section,
                    &mut memo,
                    pos,
                    senses,
                )
            };
            // Keep the players and the carts in contact order. An
            // empty section cannot change during a skipped run. For a possible
            // hit, each contact reads the live state and the next run checks
            // its mask again in case a neighbour update added a sensor.
            if any_sensing {
                for run in scratch.inside.chunk_by(|a, b| a.section() == b.section()) {
                    if may_sense(&level.world.chunks, run[0]) {
                        for &pos in run {
                            b.entity_inside(level, ticks, pos);
                        }
                    }
                }
            }
            for pos in scratch.crossed.drain(..) {
                b.entity_crossed(level, ticks, pos);
            }
            // The touched blocks go once each, in (x, y, z) order. Only an
            // entity-sensing block does anything there, so the others are
            // passed over while no block has changed since they were looked
            // at (they are still not sensing), and only the few sensing ones
            // are sorted. Once a block changes, every later one goes, as the
            // whole sorted list would.
            let key = |p: &BlockPos| (p.x, p.y, p.z);
            scratch.sensing.clear();
            scratch.rest.clear();
            for pos in scratch.touched.drain(..) {
                if may_sense(&level.world.chunks, pos)
                    && b.senses_entities(level.world.block(pos.x, pos.y, pos.z))
                {
                    scratch.sensing.push(pos);
                } else {
                    scratch.rest.push(pos);
                }
            }
            scratch.sensing.sort_unstable_by_key(key);
            scratch.sensing.dedup();
            let looked = (
                level.world.revision,
                level.world.chunks.membership_revision(),
            );
            let mut i = 0;
            while i < scratch.sensing.len() {
                let pos = scratch.sensing[i];
                b.entity_inside(level, ticks, pos);
                i += 1;
                let now = (
                    level.world.revision,
                    level.world.chunks.membership_revision(),
                );
                if now != looked {
                    scratch.later.clear();
                    scratch.later.append(&mut scratch.rest);
                    scratch.later.extend(scratch.sensing.drain(i..));
                    scratch.later.retain(|p| key(p) > key(&pos));
                    scratch.later.sort_unstable_by_key(key);
                    scratch.later.dedup();
                    for pos in scratch.later.drain(..) {
                        b.entity_inside(level, ticks, pos);
                    }
                    break;
                }
            }
            let mut memo = None;
            for (pos, on_ground, feet_y, entity) in scratch.standing.drain(..) {
                // As above: no big dripleaf in the section, no tilt to ask for.
                if block_may_hold(
                    &mut scratch.dripleaf_sections,
                    &level.world.chunks,
                    bottom_y,
                    top_section,
                    &mut memo,
                    pos,
                    |v| {
                        (v as usize) < state_count
                            && b.data(BlockStateId(v))
                                .is(horizon_world::level::classes::Class::BigDripleaf)
                    },
                ) {
                    b.entity_on_big_dripleaf(level, ticks, pos, on_ground, feet_y, entity);
                }
            }
        });
        self.process_level_events()?;
        Ok(())
    }
    /// The entities' part of [`Self::tick_contacts`], once they have all
    /// moved: what they press and tilt changes in the tick they reach it
    /// (`applyEffectsFromBlocks` runs in each entity's own tick).
    pub(super) fn tick_entity_contacts(&mut self) -> Result<()> {
        let mut scratch = std::mem::take(&mut self.tick_scratch);
        let result = self.tick_contacts(&mut scratch, Contacts::Entities);
        self.tick_scratch = scratch;
        result
    }
    /// [`Self::tick_entity_contacts`] for what moves after it: the primed TNT
    /// and the falling blocks whose first tick ran in the late ordered pass,
    /// and the fishing bobbers, which tick with their guests.
    pub(super) fn tick_late_contacts(&mut self) {
        use entity::{Entity as _, entity_lists_of, for_each_entity};
        let announced = self.ordered.announced;
        let ticking = self.entity_ticking_area();
        let mut late = Vec::new();
        for_each_entity!(entity_lists_of!(self), e => {
            let at = e.position();
            if e.waits_for_spawn_packet()
                && e.join_seq() >= announced
                && !self.entity_joined_this_pass(e.id())
                && ticking(at.x.floor_i32(), at.z.floor_i32())
            {
                late.push(BodyContact::of(e));
            }
        });
        for (hook, _) in self.fishing_hooks_here() {
            let at = hook.position;
            if hook.applies_block_effects() && ticking(at.x.floor_i32(), at.z.floor_i32()) {
                late.push(BodyContact {
                    movement: MovementRecord {
                        from: hook.previous,
                        to: at,
                        original: Some(at.subtract(hook.previous)),
                    },
                    bounds: hook.bounds(),
                    arrow: false,
                    on_ground: hook.on_ground,
                    id: hook.id,
                });
            }
        }
        drop(ticking);
        for body in late {
            self.body_contacts(body, false);
        }
    }
    /// `applyEffectsFromBlocks` for a body that leaves the level in the tick
    /// it moved (a snowball that breaks, a falling block that lands), which
    /// [`Self::tick_entity_contacts`] would no longer find. The blocks count
    /// it as if it were still there. What they emit stays queued for the
    /// running pass.
    pub(super) fn leaving_body_contacts(&mut self, body: BodyContact) {
        self.body_contacts(body, true);
    }
    /// `leaving`: the body is in no list any more.
    pub(super) fn body_contacts(&mut self, body: BodyContact, leaving: bool) {
        let behaviours = self.res.behaviours();
        let mut crossed = Vec::new();
        moved_through(
            behaviours,
            &self.pack.assets.registry,
            &self.world,
            &mut self.tick_scratch.sensing_sections,
            body.movement,
            body.bounds,
            &mut crossed,
        );
        let mut standing = Vec::new();
        let half = (body.bounds.max_position().x - body.bounds.min_position().x) / 2.0;
        let at = body.movement.to.components();
        standing_feet(&mut standing, at, body.on_ground, half, body.id);
        standing.retain(|(p, ..)| {
            behaviours
                .data(self.world.block(p.x, p.y, p.z))
                .is(horizon_world::level::classes::Class::BigDripleaf)
        });
        if crossed.is_empty() && standing.is_empty() {
            return;
        }
        self.with_level(|b, level, ticks| {
            if leaving {
                level.trigger_extras.push(body.bounds);
                if body.arrow {
                    level.arrow_boxes.push((
                        body.bounds.min_position().components(),
                        body.bounds.max_position().components(),
                    ));
                }
            }
            for pos in crossed {
                b.entity_crossed(level, ticks, pos);
            }
            for (pos, on_ground, feet_y, entity) in standing {
                b.entity_on_big_dripleaf(level, ticks, pos, on_ground, feet_y, entity);
            }
        });
    }
    /// ServerLevel.tick block phases: scheduled ticks, random ticks in the
    /// chunks the tickets simulate, block events and moving pistons.
    /// The length the block log had after the changed blocks went out
    /// (`ServerChunkCache.tick`'s broadcast), before the block events and the
    /// block entities ran.
    pub(super) fn tick_blocks(&mut self) -> Result<Option<usize>> {
        let mut scratch = std::mem::take(&mut self.tick_scratch);
        let result = self.tick_blocks_with_scratch(&mut scratch);
        self.tick_scratch = scratch;
        result
    }
    pub(super) fn tick_blocks_with_scratch(
        &mut self,
        scratch: &mut TickScratch,
    ) -> Result<Option<usize>> {
        let mut laps = horizon_client::spans::laps();
        // An aliased level's ticks are kept at their stored positions. The alias is given at level
        // open; this only catches a world whose alias was swapped since (a test's).
        if !self.block_ticks.alias().same(self.world.chunks.alias()) {
            self.block_ticks
                .set_alias(self.world.chunks.alias().clone());
        }
        // Due ticks run at the alias the players are at (`Ticks::in_view`).
        let viewers = self.alias_viewers();
        self.block_ticks.set_viewers(viewers);
        // ServerChunkCache.tick: the tickets that time out.
        let spawn_before = self.tickets.player_spawn_tickets().len();
        let (world, streaming) = (&self.world, &self.streaming);
        self.tickets
            .tick_portal(|ticket| timed_ticket_can_expire(world, streaming, ticket));
        if self.tickets.player_spawn_tickets().len() != spawn_before {
            self.update_chunk_tickets();
        }
        self.sync_tick_chunks();
        // `tick_blocks` took `tick_scratch` out, so the sync above pruned the
        // empty placeholder it left behind: prune the taken scratch read
        // below too. `removed()` still lists the last batch and no cache
        // entry is read before this point, so a batch an earlier sync already
        // pruned re-removes as a no-op.
        for &key in self.tick_chunks.removed() {
            scratch.sensing_sections.remove(&key);
            scratch.dripleaf_sections.remove(&key);
        }
        self.start_ticking_chunks();
        laps.lap("tb_tickets");
        self.tick_contacts(scratch, Contacts::Players)?;
        laps.lap("tb_entity_inside");
        // `ServerLevel.tick` sets `handlingTick` before its block ticks and
        // clears it after `runBlockEvents` (ServerLevel.java:360, :412), so
        // every phase below runs inside it: the scheduled ticks (:394-396),
        // the random ticks of `ServerChunkCache.tick` (:406, whose broadcast is
        // `lan_broadcast_changes`) and the block events (:409). A piston that
        // loses its signal in any of them answers `checkIfExtend`'s
        // `isHandlingTick()` (PistonBaseBlock.java:108) with event 2
        // (`TRIGGER_DROP`) when the block it pushed is still in flight, as
        // vanilla does. One flag for the whole tick, not one per phase: phases
        // between them (the broadcast, an eager save, the level events of the
        // ticks already run) are inside the same span in vanilla too.
        //
        // The phases vanilla runs above :394 but before the bracket here (the
        // world border, the weather and the clock, `tickTime` with its
        // scheduled data pack functions, :365-388 and :485; the raids, :402)
        // run with the flag down: a function that sets a block there still
        // reaches a piston with event 1 where vanilla answers 2 (see
        // `Ticks::begin_handling_tick`, which names the gap).
        //
        // The players' contacts above are the end of vanilla's last tick
        // (`ServerGamePacketListenerImpl.tick` runs after the levels'); they
        // stay outside the flag, as do the entities
        // (`tick_entity_contacts` with them, :423-453) and the block entities
        // (`tick_moving_pistons`, `tick_block_entities`, vanilla's :455) that
        // tick below :412.
        self.block_ticks.begin_handling_tick();
        // ServerLevel.tick: a Debug world runs no scheduled block or fluid ticks, and
        // ServerChunkCache.tickChunks no random ticks.
        let debug = self.world_debug;
        if !debug {
            let switched = mod_api::__private::mods_switched();
            if switched != self.block_ticks.last_mods_switched {
                self.block_ticks.last_mods_switched = switched;
                self.block_ticks.wake_deferred();
            }
            // A failed tick still leaves the flag down behind it.
            if let Err(e) = self.tick_scheduled() {
                self.block_ticks.end_handling_tick();
                return Err(e);
            }
        }
        horizon_threads::work::clear_work();
        // Read `RANDOM_TICK_SPEED` after scheduled ticks so any callback fired during
        // `tick_scheduled()` (e.g. a sniffer egg hatch listener) that raises it from 0
        // still takes effect on this tick.
        let random_ticks_on = !debug
            && self
                .ui
                .rules
                .int_at(horizon_client::gamerules::vanilla::RANDOM_TICK_SPEED)
                > 0;
        scratch.ticking.clear();
        if random_ticks_on {
            self.keep_random_tick_chunks(&mut scratch.ticking_list);
            scratch
                .ticking
                .extend_from_slice(&scratch.ticking_list.chunks);
        }
        let list = scratch.ticking_list.generation;
        laps.lap("tb_chunks");
        if random_ticks_on && !scratch.ticking.is_empty() {
            self.with_level(|b, level, ticks| {
                // The masks the random ticks will read, built on helper threads first while the
                // parallel tick is on (`HORIZON_PARALLEL_TICK`): the draws and ticks don't depend on them.
                if horizon_client::parallel::lanes() > 1 {
                    horizon_client::spans::time("random_tick_masks", || {
                        let chunks = &level.world.chunks;
                        level.random_tick_sections.prepare_masks(
                            &scratch.ticking,
                            |key| chunks.get(&key),
                            level.facts,
                            &|id| b.random_tick_candidate(BlockStateId(id)),
                        );
                    });
                }
                horizon_client::spans::time("random_ticks", || {
                    // With no randomly ticking section in any of them, the chunks' ticks
                    // are their precipitation draws alone, made in one run until one of
                    // the precipitation ticks changes something.
                    let at = |level: &GameLevel<'_>| {
                        (
                            level.world.revision,
                            level.world.chunks.membership_revision(),
                        )
                    };
                    let begin = at(level);
                    let (mut next, mut drawn) = (0, None);
                    if level.random_tick_sections.known_all_empty(list, begin) {
                        drawn =
                            b.tick_chunks_precipitation(level, ticks, &scratch.ticking, |level| {
                                at(level) != begin
                            });
                        next = drawn.unwrap_or(scratch.ticking.len());
                    }
                    let prefetch = scratch.ticking.len()
                        >= horizon_client::random_tick_sections::RandomTickSections::PREFETCH_FROM;
                    for (at_chunk, &(x, z)) in scratch.ticking.iter().enumerate().skip(next) {
                        if prefetch {
                            level
                                .random_tick_sections
                                .prefetch_ahead(&level.world.chunks, &scratch.ticking[at_chunk..]);
                        }
                        // A chunk read with no randomly ticking section, with no block
                        // changed and no chunk loaded or unloaded since: only the
                        // precipitation draws of `tickChunk` are left.
                        let stamp = at(level);
                        let pos = horizon_core::position::ChunkPos::new(x, z);
                        let mut precipitated = drawn.take().is_some();
                        if !precipitated && level.random_tick_sections.known_empty((x, z), stamp) {
                            b.tick_chunk_precipitation(level, ticks, pos);
                            // Precipitation may have changed a block (water to ice):
                            // vanilla reads the sections after it, so then run the
                            // section phase as well, without drawing precipitation again.
                            if (
                                level.world.revision,
                                level.world.chunks.membership_revision(),
                            ) == stamp
                            {
                                continue;
                            }
                            precipitated = true;
                        }
                        // The chunk's cached sections, out of the map for this
                        // tick: asking it for the next section (below) is then
                        // no map lookup, and no chunk fetch while no block has
                        // changed anywhere (the world revision stands).
                        let mut cursor = level.random_tick_sections.take_cursor((x, z));
                        // The last answer, asked from Y `from` at a world revision:
                        // the next ticking section. It stands for a later Y up to
                        // that section's until a block changes; the mask itself is
                        // retained by tick_chunk_random_masked between callback asks.
                        let mut last: Option<(u64, i32, Option<i32>)> = None;
                        if !precipitated {
                            b.tick_chunk_precipitation(level, ticks, pos);
                        }
                        b.tick_chunk_sections_masked(level, ticks, pos, |level, from| {
                            let revision = level.world.revision;
                            if let Some((r, f, next_y)) = last
                                && r == revision
                            {
                                if f <= from && next_y.is_none_or(|y| from <= y) {
                                    return next_y.map(|y| (y, RandomTickMaskUpdate::Keep));
                                }
                                // The next section up in a chunk no block has
                                // changed in since it was read: the cursor's
                                // sections and masks stand as they are.
                                let next = cursor.next_masked_unchanged(
                                    |id| b.random_tick_candidate(BlockStateId(id)),
                                    from,
                                );
                                let next_y = next.as_ref().map(|(y, _)| *y);
                                last = Some((revision, from, next_y));
                                return next.map(|(y, mask)| {
                                    (y, RandomTickMaskUpdate::Replace(Some(mask)))
                                });
                            }
                            let next = level.world.chunks.get(&(x, z)).and_then(|chunk| {
                                cursor.next_masked(
                                    chunk,
                                    level.facts,
                                    |id| b.random_tick_candidate(BlockStateId(id)),
                                    from,
                                )
                            });
                            let next_y = next.as_ref().map(|(y, _)| *y);
                            last = Some((revision, from, next_y));
                            next.map(|(y, mask)| (y, RandomTickMaskUpdate::Replace(Some(mask))))
                        });
                        if (
                            level.world.revision,
                            level.world.chunks.membership_revision(),
                        ) == stamp
                        {
                            level
                                .random_tick_sections
                                .put_back_at((x, z), cursor, stamp);
                        } else {
                            level.random_tick_sections.put_back((x, z), cursor);
                        }
                    }
                    if at(level) == begin
                        && !level.random_tick_sections.known_all_empty(list, begin)
                    {
                        level
                            .random_tick_sections
                            .note_all_empty(list, &scratch.ticking, begin);
                    }
                    scratch.ticking.clear();
                });
            });
        }
        horizon_threads::work::clear_work();
        laps = horizon_client::spans::laps();
        let sent = self.lan_broadcast_changes();
        laps.lap("tb_broadcast");
        self.save_chunks_eagerly();
        if !self.block_ticks.block_events.is_empty() {
            self.run_queued_block_events();
        }
        laps.lap("tb_block_events");
        // `ServerLevel`: `handlingTick = false` right after `runBlockEvents`
        // (:412), before the entities and the block entities.
        self.block_ticks.end_handling_tick();
        self.process_level_events()?;
        laps.lap("tb_level_events");
        self.sync_moving_pistons();
        laps.lap("tb_pistons");
        Ok(sent)
    }

    /// The ticks shown by this frame; still mode follows world time.
    /// `ChunkMap.forEachBlockTickingChunk`: the chunks that random tick this
    /// tick, empty ones included (`tickChunk` still draws for precipitation in
    /// those).
    ///
    /// Vanilla walks the simulation tracker's own table, whose order doesn't
    /// follow chunk loading. The world map's order does: it is filled as the
    /// streaming workers finish, so the level random's draws landed on other
    /// blocks from one run of a world to the next (#15164). Chunk position
    /// order is the same every run; vanilla's exact order is its fastutil
    /// table's slot order, which follows that table's whole history.
    pub(super) fn random_tick_chunks(&self, out: &mut Vec<(i32, i32)>) {
        let levels = self.tickets.levels();
        let bounds = levels.random_tick_bounds();
        out.clear();
        // The levels give the chunks that random tick already in order: the resident ones among
        // them are the same list the scan of every resident chunk and its sort make.
        if levels.random_ticking_sorted(out) {
            out.retain(|&(x, z)| ticking_chunk(&self.world, x, z));
            return;
        }
        out.extend(self.world.chunks.keys().copied().filter(|&(x, z)| {
            if let Some((min_x, min_z, max_x, max_z)) = bounds
                && (x < min_x || x > max_x || z < min_z || z > max_z)
            {
                return false;
            }
            levels.random_ticking(x, z) && ticking_chunk(&self.world, x, z)
        }));
        out.sort_unstable();
    }
    /// [`Self::random_tick_chunks`] in `list`, made again only when the tickets, the loaded
    /// chunks or a written chunk's readiness changed since it was last made.
    fn keep_random_tick_chunks(&self, list: &mut TickingList) {
        let chunks = &self.world.chunks;
        let tickets = self.tickets.revision();
        let membership = chunks.membership_revision();
        let cursor = chunks.touch_cursor();
        // An aliased map lists a chunk under keys other than the one it is written at.
        if let Some((was_tickets, was_membership, was_cursor)) = list.read
            && was_tickets == tickets
            && was_membership == membership
            && !chunks.alias().is_some()
            && let Some(mut touched) = chunks.touched_since(was_cursor)
        {
            let levels = self.tickets.levels();
            // Past one key a listed chunk, making the list again is the cheaper way.
            let mut left = list.chunks.len();
            if touched.all(|&(x, z)| {
                let ticks = levels.random_ticking(x, z) && ticking_chunk(&self.world, x, z);
                let listed = list.chunks.binary_search(&(x, z)).is_ok();
                left = left.saturating_sub(1);
                left > 0 && ticks == listed
            }) {
                list.read = Some((tickets, membership, cursor));
                return;
            }
        }
        self.random_tick_chunks(&mut list.chunks);
        list.read = Some((tickets, membership, cursor));
        static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        list.generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    /// Track which chunks are ticking (Ticks needs chunk load/unload).
    pub(super) fn sync_tick_chunks(&mut self) {
        if !self.tick_chunks.synchronize(&self.world.chunks) {
            return;
        }
        // Move only the added/returned keys out so registration can borrow all of Game.
        let added = self.tick_chunks.take_added();
        let returned = self.tick_chunks.take_returned();
        for &key in &added {
            self.register_chunk_ticks(key);
        }
        for &key in &returned {
            self.register_returned_chunk_ticks(key);
        }
        let removed = self.tick_chunks.removed();
        {
            let ticks = &mut self.block_ticks;
            retain_removed_chunk_machines(
                removed,
                &mut ticks.comparator_outputs,
                &mut self.hoppers,
                &mut ticks.moving_pistons,
            );
        }
        for &key in removed {
            self.random_tick_sections.remove(&key);
            self.portals.level.forget_chunk(&key);
            self.tick_scratch.sensing_sections.remove(&key);
            self.tick_scratch.dripleaf_sections.remove(&key);
            self.end.gateway_sections.remove(&key);
            self.block_ticks
                .remove_chunk(horizon_core::position::ChunkPos::new(key.0, key.1));
            // Modified chunks already wrote inhabited time in `attach_save_data` and reload it in
            // `register_chunk_ticks`; unmodified chunks drop unsaved increments, matching vanilla's
            // `ChunkAccess.inhabitedTime` field lifetime.
            self.world.inhabited.remove(&key);
        }
        self.tick_chunks.recycle_added(added);
        self.tick_chunks.recycle_returned(returned);
    }

    /// `ServerLevel.tick`: moving block entities push after entity travel.
    /// The geysers' pushes run between them in the order their tickers
    /// joined `Level.blockEntityTickers` (a moving piston's id is that
    /// number), each after the pushes of the pistons before it: a piston's
    /// push after a geyser's wipes the geyser's motion out of a stuck
    /// entity, and keeps it when the piston joined first. With no moving
    /// piston, or no geyser pushing, this is the plain pass below and the
    /// geysers launch in `tick_block_entities` as before.
    pub(super) fn tick_moving_pistons(&mut self) -> Result<()> {
        self.tick_moving_pistons_impl(false)
    }

    /// [`Self::tick_moving_pistons`] with the level pass always built: what the skip is compared with.
    #[cfg(test)]
    pub(super) fn tick_moving_pistons_full(&mut self) -> Result<()> {
        self.tick_moving_pistons_impl(true)
    }

    fn tick_moving_pistons_impl(&mut self, always_level: bool) -> Result<()> {
        // Last tick's early launches are spent: the block entity pass that
        // followed this call read them, and a pass on its own from here
        // launches every geyser itself.
        self.geyser_early_launches.clear();
        // With no moving piston the level pass ticks nothing, and building the level would only list every
        // player again: do what `with_level` does around the pass and no more.
        if self.block_ticks.moving_pistons.is_empty() {
            // Nothing for a geyser to order against: it launches in the
            // block entity pass, as before.
            if always_level {
                self.with_level(|b, level, ticks| b.tick_block_entities(level, ticks));
            } else {
                self.skip_level_call();
            }
            return self.finish_moving_pistons();
        }
        let geysers = self.geyser_launchers();
        if geysers.is_empty() {
            self.with_level(|b, level, ticks| b.tick_block_entities(level, ticks));
            return self.finish_moving_pistons();
        }
        self.tick_moving_pistons_with_geysers(geysers);
        self.process_level_events()?;
        self.sync_moving_pistons();
        Ok(())
    }

    /// [`Self::tick_moving_pistons_impl`] with geysers among the tickers: the
    /// pistons that joined before each geyser tick and push, then it pushes.
    /// Pistons that start moving during the pass wait for the next tick, as
    /// the plain pass's snapshot does.
    fn tick_moving_pistons_with_geysers(
        &mut self,
        geysers: Vec<((horizon_client::block_entities::Pos, u32), u64)>,
    ) {
        let mut pistons: Vec<(BlockPos, u64)> = self
            .block_ticks
            .moving_pistons
            .iter()
            .map(|(p, m)| (*p, m.id))
            .collect();
        // Join order is id order (production appends rising ids); sorting
        // keeps the partition below by join order even for a list edited
        // from outside.
        pistons.sort_by_key(|&(_, id)| id);
        let mut pricked = Vec::new();
        let mut next = 0;
        for (slot, joined) in geysers {
            let end = next + pistons[next..].partition_point(|&(_, id)| id < joined);
            self.tick_piston_run(&pistons[next..end], &mut pricked);
            next = end;
            self.launch_geyser(slot);
        }
        self.tick_piston_run(&pistons[next..], &mut pricked);
        self.hurt_cactus_pricked_vehicles(pricked);
    }

    /// The moving pistons in `run`, in order, then the pushes they asked for.
    fn tick_piston_run(&mut self, run: &[(BlockPos, u64)], pricked: &mut Vec<u32>) {
        if run.is_empty() {
            return;
        }
        self.with_level(|b, level, ticks| {
            for &(pos, id) in run {
                b.tick_moving_piston(level, ticks, pos, id);
            }
        });
        let pushes = std::mem::take(&mut self.block_ticks.piston_pushes);
        self.push_piston_entities_in(pushes, pricked);
    }

    fn finish_moving_pistons(&mut self) -> Result<()> {
        let pushes = std::mem::take(&mut self.block_ticks.piston_pushes);
        self.push_piston_entities(pushes);
        self.process_level_events()?;
        self.sync_moving_pistons();
        Ok(())
    }

    /// `ServerLevel.tick`'s scheduled block then fluid ticks, one at a time:
    /// the side effects of each (a shrieker summoning a warden, drops, game
    /// events) happen before the next tick runs, as they do inline in vanilla.
    pub(super) fn tick_scheduled(&mut self) -> Result<()> {
        let mut laps = horizon_client::spans::laps();
        // An empty collection would build three level views (begin, step,
        // finish), each listing the players. Keep the normal path if
        // flushing pending work could run callbacks.
        if self.block_ticks.blocks.can_skip_tick(self.world.game_time)
            && self.level_events.is_empty()
            && self.spill.is_empty()
            && self.creatures.lan_particles.is_empty()
            && self.creatures.lan_sounds.is_empty()
        {
            self.skip_level_call();
        } else if self.with_level(|b, level, ticks| b.scheduled_begin(level, ticks, false)) {
            loop {
                // Due ticks run against one level while each leaves nothing for
                // the game to apply (level events, spilled items or orbs): the
                // next one would see the same level built again.
                let more = self.with_level(|b, level, ticks| {
                    loop {
                        let more = b.scheduled_step(level, ticks, false);
                        if !more || !level.events.is_empty() || !level.spill.is_empty() {
                            break more;
                        }
                    }
                });
                if !self.level_events.is_empty() {
                    self.process_level_events()?;
                }
                if !more {
                    break;
                }
            }
            self.with_level(|b, _, ticks| b.scheduled_finish(ticks, false));
        }
        laps.lap("tb_scheduled");
        self.tick_scheduled_fluids()?;
        laps.lap("tb_fluids");
        self.sync_dirty_tick_chunks();
        Ok(())
    }
    /// Mark every resident chunk whose scheduled block or fluid tick queue was
    /// modified (insert, dequeue, or clear) so saves and clean unloads persist it.
    pub(in crate::game) fn sync_dirty_tick_chunks(&mut self) {
        self.sync_dirty_tick_chunks_with(&[]);
    }
    /// Variant that also includes departing chunks already removed from `self.world.chunks`.
    pub(in crate::game) fn sync_dirty_tick_chunks_with(
        &mut self,
        extra: &[std::sync::Arc<horizon_client::chunk::Chunk>],
    ) {
        for pos in self.block_ticks.drain_dirty_chunks() {
            let key = (pos.x, pos.z);
            if self.world.chunks.contains_key(&key) || extra.iter().any(|c| (c.x, c.z) == key) {
                self.world.modified.insert(key);
            }
        }
    }
}

/// A sensor or leaf tilt can change blocks between contacts in the same chunk.
/// Reuse the last mask only until the map is touched.
struct LastSectionMask {
    key: (i32, i32),
    cursor: (u64, u64),
    mask: horizon_client::section_mask::SectionMask,
}

/// Whether the section holding `pos` may hold a state `pred` matches, by its
/// palette (unused entries included).
fn block_may_hold(
    cache: &mut horizon_client::portal_sections::PortalSections,
    chunks: &horizon_client::chunk_map::ChunkMap,
    bottom_y: i32,
    top_section: i32,
    memo: &mut Option<LastSectionMask>,
    pos: BlockPos,
    mut pred: impl FnMut(u32) -> bool,
) -> bool {
    let section = pos.y.wrapping_sub(bottom_y) >> 4;
    if !(0..=top_section).contains(&section) {
        return false;
    }
    let key = (pos.x >> 4, pos.z >> 4);
    let cursor = chunks.touch_cursor();
    let mask = match memo {
        Some(last) if last.key == key && last.cursor == cursor => last.mask,
        _ => {
            let mask = chunks.get(&key).map_or(
                horizon_client::section_mask::SectionMask::EMPTY,
                |chunk| {
                    // Cache once under the stored key that chunk removal prunes.
                    cache.get(chunks.canonical(key), chunk, &mut pred)
                },
            );
            *memo = Some(LastSectionMask { key, cursor, mask });
            mask
        }
    };
    mask.contains(section as usize)
}

/// The blocks the feet layer of an entity centred at `at` and `w` wide is
/// inside, with whether it stands on the ground and how high its feet are:
/// what `BigDripleafBlock.canEntityTilt` reads, and its id `entity`. Vanilla's `checkInsideBlocks`
/// sweeps the whole deflated box, but `canEntityTilt` needs the feet above the
/// leaf's 0.6875 and a box starts at its feet, so only a leaf in the feet
/// layer can pass it.
pub(in crate::game) fn standing_feet(
    out: &mut Vec<(BlockPos, bool, f64, u32)>,
    at: [f64; 3],
    on_ground: bool,
    w: f64,
    entity: u32,
) {
    let epsilon = f64::from(1.0e-5_f32);
    let y = (at[1] + epsilon).floor_i32();
    // Every cell in this layer has the same answer. Nothing else reads
    // the standing list, even if earlier contacts change the blocks.
    if !horizon_world::level::feet_can_tilt_big_dripleaf(on_ground, at[1], y) {
        return;
    }
    for x in (at[0] - w + epsilon).floor_i32()..=(at[0] + w - epsilon).floor_i32() {
        for z in (at[2] - w + epsilon).floor_i32()..=(at[2] + w - epsilon).floor_i32() {
            out.push((BlockPos::new(x, y, z), on_ground, at[1], entity));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn next_contact_sees_a_new_leaf_in_the_same_chunk() {
        use horizon_client::chunk::{Chunk, MIN_Y, SECTIONS};
        use horizon_client::chunk_map::ChunkMap;
        use horizon_core::position::BlockPos;
        use std::sync::Arc;

        let mut chunks = ChunkMap::default();
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(0, MIN_Y, 0, 7);
        chunks.insert((0, 0), Arc::new(chunk));
        let mut cache = horizon_client::portal_sections::PortalSections::default();
        let mut memo = None;
        let mut holds = |chunks: &ChunkMap, y| {
            super::block_may_hold(
                &mut cache,
                chunks,
                MIN_Y,
                SECTIONS as i32 - 1,
                &mut memo,
                BlockPos::new(0, y, 0),
                |id| id == 7,
            )
        };
        assert!(holds(&chunks, MIN_Y));
        assert!(!holds(&chunks, MIN_Y + 16));
        // A hook during a tilt can add a leaf in a previously empty section.
        Arc::make_mut(chunks.get_mut(&(0, 0)).unwrap()).set(0, MIN_Y + 16, 0, 7);
        assert!(holds(&chunks, MIN_Y + 16));
    }

    #[test]
    fn removed_chunk_machine_pruning_matches_per_key_retains() {
        use super::retain_removed_chunk_machines;
        use crate::game::machines::HopperState;
        use horizon_client::fast_hash::FxHashMap;
        use horizon_core::geometry::Direction;
        use horizon_core::position::BlockPos;
        use horizon_world::level::MovingPiston;
        use horizon_world::registry::BlockStateId;

        let mut comparators: FxHashMap<BlockPos, i32> = FxHashMap::default();
        let mut hoppers: FxHashMap<(i32, i32, i32), HopperState> = FxHashMap::default();
        let mut pistons: Vec<(BlockPos, MovingPiston)> = Vec::new();
        for cx in -2..=2 {
            for cz in -2..=2 {
                for slot in 0..5 {
                    let p = BlockPos::new(cx * 16 + slot, 64 + slot, cz * 16 + slot);
                    comparators.insert(p, cx * 7 + cz * 3 + slot);
                    hoppers.insert((p.x, 65 + slot, p.z), HopperState::with_cooldown(slot));
                    pistons.push((
                        BlockPos::new(p.x, 80 + slot, p.z),
                        MovingPiston {
                            moved_state: BlockStateId(slot as u32),
                            direction: Direction::East,
                            extending: slot % 2 == 0,
                            source: false,
                            progress: slot as f32 / 8.0,
                            progress_o: slot as f32 / 8.0,
                            last_ticked: slot.into(),
                            death_ticks: 0,
                            id: (cx * 100 + cz * 10 + slot) as u64,
                        },
                    ));
                }
            }
        }
        let removed_sets = [
            Vec::new(),
            vec![(0, 0)],
            vec![(1, -1), (-2, 0)],
            vec![(0, 0), (1, 1), (-2, -2)],
            vec![(0, 0), (1, 1), (-2, -2), (2, 2), (0, 2), (-1, 1), (2, -1)],
            (0..14).map(|i| (i % 5 - 2, i / 5 - 1)).collect(),
        ];
        for removed in &removed_sets {
            let mut old_comparators = comparators.clone();
            let mut old_hoppers = hoppers.clone();
            let mut old_pistons = pistons.clone();
            for &key in removed {
                old_comparators.retain(|p, _| (p.x >> 4, p.z >> 4) != key);
                old_hoppers.retain(|p, _| (p.0 >> 4, p.2 >> 4) != key);
                old_pistons.retain(|(p, _)| (p.x >> 4, p.z >> 4) != key);
            }

            let mut new_comparators = comparators.clone();
            let mut new_hoppers = hoppers.clone();
            let mut new_pistons = pistons.clone();
            retain_removed_chunk_machines(
                removed,
                &mut new_comparators,
                &mut new_hoppers,
                &mut new_pistons,
            );

            let old_comparators: Vec<_> = old_comparators.into_iter().collect();
            let new_comparators: Vec<_> = new_comparators.into_iter().collect();
            assert_eq!(old_comparators, new_comparators, "{removed:?} comparators");
            let old_hoppers: Vec<_> = old_hoppers
                .into_iter()
                .map(|(p, state)| (p, state.cooldown))
                .collect();
            let new_hoppers: Vec<_> = new_hoppers
                .into_iter()
                .map(|(p, state)| (p, state.cooldown))
                .collect();
            assert_eq!(old_hoppers, new_hoppers, "{removed:?} hoppers");
            assert_eq!(old_pistons, new_pistons, "{removed:?} moving pistons");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn air_chunks_draw_the_same_however_the_ticking_list_is_kept() {
        use horizon_client::{chunk::Chunk, motion::PlayerMotion};
        use horizon_core::{
            geometry::Vec3,
            position::ChunkPos,
            random::{LegacyRandom, LevelRandom, RandomSource},
        };
        use std::sync::Arc;

        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.build_registries();
            game.set_allow_commands(true);
            for cx in -2..=2 {
                for cz in -2..=2 {
                    let mut chunk = Chunk::empty(cx, cz);
                    chunk.lit = true;
                    game.world.chunks.insert((cx, cz), Arc::new(chunk));
                    let _ = game.block_ticks.add_empty_chunk(ChunkPos::new(cx, cz));
                }
            }
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)).unwrap());
            game.update_chunk_tickets();
            game.world.random = LevelRandom::for_level(LegacyRandom::new(12345));
            assert!(game.run_command("gamerule random_tick_speed 50"));

            // `tickChunk` draws `nextInt(48)` `randomTickSpeed` times in each ticking
            // chunk, and takes a random position for each 0.
            let mut random = LegacyRandom::new(12345);
            let mut position = game.block_ticks.random_tick_value;
            let mut tick = |game: &mut crate::game::Game<'_>, chunks: usize| {
                for _ in 0..chunks * 50 {
                    if random.next_int_bound(48).unwrap() == 0 {
                        position = position.wrapping_mul(3).wrapping_add(1_013_904_223);
                    }
                }
                game.tick_blocks().unwrap();
                assert_eq!(game.world.random.state(), random.state());
                assert_eq!(game.block_ticks.random_tick_value, position);
            };
            // The middle 3 x 3 have their neighbours.
            for _ in 0..3 {
                tick(game, 9);
            }
            // A block written: the chunks are read again, the draws stand.
            assert!(game.run_command("setblock 5 64 5 minecraft:stone"));
            tick(game, 9);
            tick(game, 9);
            // A chunk that stops being lit leaves the list, and comes back.
            for (lit, chunks) in [(false, 8), (true, 9)] {
                Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap()).lit = lit;
                tick(game, chunks);
                tick(game, chunks);
            }
            // So does one whose neighbour unloads.
            game.world.chunks.remove(&(2, 0));
            tick(game, 6);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn random_tick_speed_zero_and_empty_block_events_skip_without_breaking_active_ticks() {
        use horizon_client::{chunk::Chunk, motion::PlayerMotion};
        use horizon_core::{geometry::Vec3, position::ChunkPos};
        use std::sync::Arc;

        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.build_registries();
            game.set_allow_commands(true);
            for cx in -1..=1 {
                for cz in -1..=1 {
                    let mut chunk = Chunk::empty(cx, cz);
                    chunk.lit = true;
                    game.world.chunks.insert((cx, cz), Arc::new(chunk));
                    let _ = game.block_ticks.add_empty_chunk(ChunkPos::new(cx, cz));
                }
            }
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)).unwrap());
            game.update_chunk_tickets();
            game.world.random = horizon_core::random::LevelRandom::for_level(
                horizon_core::random::LegacyRandom::new(12345),
            );

            assert!(game.run_command("gamerule random_tick_speed 0"));
            assert!(game.run_command("setblock 5 64 5 minecraft:farmland[moisture=7]"));
            let before = game.world.block(5, 64, 5);

            // Sentinel proves the fast path clears `tick_scratch.ticking` and skips random ticks.
            game.tick_scratch.ticking.push((99, 99));
            assert!(game.block_ticks.block_events.is_empty());
            game.tick_blocks().unwrap();
            assert!(game.tick_scratch.ticking.is_empty());
            for _ in 0..9 {
                game.tick_blocks().unwrap();
            }
            assert_eq!(game.world.block(5, 64, 5), before);

            // Re-enabling random_tick_speed still random-ticks farmland moisture.
            assert!(game.run_command("gamerule random_tick_speed 4096"));
            for _ in 0..8 {
                game.tick_blocks().unwrap();
                if game.world.block(5, 64, 5) != before {
                    break;
                }
            }
            assert_ne!(
                game.world.block(5, 64, 5),
                before,
                "active random_tick_speed must still tick blocks"
            );

            // Non-empty block_events still run cleanly (piston extension triggers moving_pistons).
            assert!(game.run_command("setblock 2 65 4 minecraft:piston[facing=east]"));
            assert!(game.run_command("setblock 1 65 4 minecraft:redstone_block"));
            assert!(!game.block_ticks.block_events.is_empty());
            game.tick_blocks().unwrap();
            assert!(game.block_ticks.block_events.is_empty());
            assert!(
                !game.block_ticks.moving_pistons.is_empty(),
                "queued piston block event must still execute"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn vanished_guest_only_trips_wire_after_reappearing() {
        use crate::game::lan_mobs::view_tests::game_of;

        let mut resources = None;
        let (mut game, _received) = game_of(&mut resources, &[(2, "Staff", 8.5)]);
        game.tick_guests();
        let node = mod_api::PermissionNode::new(
            "staff-tools.vanish.see",
            mod_api::PermissionValueType::Boolean,
        );
        let hub = &mut game.lan.as_mut().unwrap().hub;
        assert!(hub.set_node_hidden(2, Some(node)));
        let registry = &game.pack.assets.registry.clone();
        let wire = registry.default_state("minecraft:tripwire").unwrap();
        game.world.set(8, 100, 8, wire).unwrap();
        game.tick_blocks().unwrap();
        assert_eq!(game.world.block(8, 100, 8), wire);
        assert!(game.lan.as_mut().unwrap().hub.set_node_hidden(2, None));
        game.tick_blocks().unwrap();
        let state = registry.state(game.world.block(8, 100, 8)).unwrap();
        assert_eq!(state.properties.get("powered").unwrap(), "true");
    }

    #[test]
    #[ignore = "daily"]
    fn vanished_guest_contributes_no_weight_to_a_shared_plate() {
        use crate::game::lan_mobs::view_tests::game_of;

        let mut resources = None;
        let (mut game, _received) =
            game_of(&mut resources, &[(2, "Staff", 8.5), (3, "Guest", 8.5)]);
        game.tick_guests();
        let node = mod_api::PermissionNode::new(
            "staff-tools.vanish.see",
            mod_api::PermissionValueType::Boolean,
        );
        let hub = &mut game.lan.as_mut().unwrap().hub;
        assert!(hub.set_node_hidden(2, Some(node)));
        let registry = &game.pack.assets.registry.clone();
        let plate = registry
            .default_state("minecraft:light_weighted_pressure_plate")
            .unwrap();
        game.world.set(8, 100, 8, plate).unwrap();
        game.tick_blocks().unwrap();
        let state = registry.state(game.world.block(8, 100, 8)).unwrap();
        assert_eq!(state.properties.get("power").unwrap(), "1");
    }
}

#[cfg(test)]
#[path = "tests/entity_inside_tests.rs"]
mod entity_inside_tests;
