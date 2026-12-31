//! Inside-block contact effects, swept block walks, fire/lava contact damage, and honey sliding.
use super::{ai_step::hurt_teleports, breathing::freeze_tick};
use crate::health::DamageLevel;
use crate::mobs::{Damage, DamageKind, Mob, MobEvent, MobWorld, Species};
use crate::powder_snow::particle_velocity as powder_snow_particle_velocity;
use horizon_core::{geometry::Vec3, jmath::Floor, random::RandomSource};

/// The inside-block effects of fire and lava (`InsideBlockEffectType`
/// FIRE_IGNITE and LAVA_IGNITE): ignite, then hurt.
pub(super) fn block_contact_damage(
    m: &mut Mob,
    _w: &MobWorld,
    level: &mut DamageLevel<'_>,
    fire: f32,
    lava: bool,
) {
    if fire > 0.0 && !m.kind.flags.fire_immune {
        let multiplier = m.burning_time();
        m.fire_ticks = crate::motion::environment::ignite_contact(
            m.fire_ticks,
            false,
            &mut m.random,
            multiplier,
        );
        m.damage(level, fire, Damage::of(DamageKind::InFire));
    }
    if lava && !m.kind.flags.fire_immune {
        m.ignite_for_ticks(300);
        m.damage(level, 4.0, Damage::of(DamageKind::Lava));
    }
}

fn contact_body(m: &Mob) -> mod_api::SweptEntity {
    mod_api::SweptEntity::new(
        m.position,
        m.previous,
        m.velocity,
        m.extra.avatar_pose == crate::pose::Pose::Crouching,
        m.extra.crouching,
        m.fall_distance,
        true,
    )
}

/// `LivingEntity.aiStep` -> `Entity.applyEffectsFromBlocks` for the blocks
/// that hurt, hold or slide a mob: the cactus (`CactusBlock.entityInside`, 1),
/// the cobweb (stuck at 0.25, 0.05, 0.25), the sweet berry bush
/// (`SweetBerryBushBlock.entityInside`: stuck at 0.8, 0.75, 0.8, and a grown bush pricks for 1 when the mob moved at least 0.003 on X
/// or Z this tick), the honey block (`honey_slide`), the lava cauldron
/// (`LavaCauldronBlock.entityInside`: clear freeze, ignite for 15 s, then
/// lava hurt 4) and the layered cauldrons (`LayeredCauldronBlock.entityInside`:
/// extinguish). The blocks are those vanilla's own sweep reaches along the
/// mob's move this tick, on the shared inside walk; a part's contact fires
/// mid-walk there.
pub(crate) fn effects_from_blocks(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    // Entity.isAffectedByBlocks: a mob with noPhysics (a mod's setter) takes none.
    if m.no_physics {
        return;
    }
    // Entity.applyEffectsFromBlocks fixes the tick's movements before stepOn:
    // a hurt below that teleports an enderman or a shulker leaves the scan on
    // the path it had. A stepOn teleport (snapTo) has rewritten the mob's
    // live fields by the time the walk below reads them, so the walk reads
    // these.
    let (tick_from, tick_to) = (m.previous, m.position);
    // Block.stepOn for the block under a mob on the ground (`getOnPosLegacy`):
    // MagmaBlock.stepOn's hot floor, 1 damage, unless it steps carefully.
    let support = (m.on_ground && m.alive()).then(|| {
        // 0.2 below the feet, or the supporting block when the centre is over
        // its edge.
        let [x, y, z] = m.block_on_legacy(w);
        let state = w.world.block(x, y, z);
        let name: &str = &w.facts.get(state).name;
        ([x, y, z], state, name)
    });
    if let Some(([x, y, z], state, name)) = support {
        let contact = crate::block_contact::Contact {
            entity: m.id as i32,
            kind: &m.kind.id,
            state,
            position: horizon_core::position::BlockPos::new(x, y, z),
        };
        crate::block_contact::step_on(name, contact);
        if let Some(step) = crate::block_contact::step_parts(w.loop_context, contact, || {
            (contact_body(m), m.stuck_multiplier)
        }) {
            m.velocity = step.velocity;
            m.stuck_multiplier = step.stuck;
            if step.damage > 0.0 {
                m.damage(level, step.damage, Damage::of(DamageKind::Generic));
                hurt_teleports(m, w, events);
                if !m.alive() {
                    return;
                }
            }
        }
    }
    // BubbleColumnBlock.entityInside must see the step's movement edits too.
    // Keep its existing position before the vanilla hazard and slime handling.
    m.apply_bubbles_on_path(w, events, tick_from, tick_to);
    if let Some(([x, y, z], _, name)) = support {
        if name == "minecraft:magma_block" && !m.stepping_carefully() {
            m.damage(level, 1.0, Damage::of(DamageKind::HotFloor));
            // Enderman.hurtServer finishes before stepOn returns; the scan
            // below still uses the movements captured before that hurt.
            hurt_teleports(m, w, events);
        }
        // SlimeBlock.stepOn: a slow walk on slime drags the horizontal speed.
        if name == "minecraft:slime_block"
            && !m.stepping_carefully()
            && let Some(scale) = crate::entities::slime_step_on_scale(m.velocity.y)
        {
            m.velocity.x *= scale;
            m.velocity.z *= scale;
        }
        // BrittleIceBlock.shouldEntityIncreaseCracking for a mob: not one of
        // the tagged kinds, and only with mob griefing.
        if name == "minecraft:brittle_ice"
            && !w.entity_type_is("minecraft:does_not_break_brittle_ice", &m.kind.id)
            && w.can_grief(m.id)
        {
            events.push(MobEvent::StepBrittleIce { pos: [x, y, z] });
        }
        // TurtleEggBlock.stepOn: an egg under a mob breaks one time in a hundred
        // (`destroyEgg`), unless the mob steps carefully, is a turtle or a bat,
        // or mob griefing is off (`canDestroyEgg`); the roll is the level's and
        // comes only after those checks.
        if name == "minecraft:turtle_egg"
            && !m.stepping_carefully()
            && !matches!(m.species(), Species::Turtle | Species::Bat)
            && w.can_grief(m.id)
            && level.random().next_int_bound(100).unwrap_or(1) == 0
        {
            events.push(MobEvent::CrackTurtleEgg { pos: [x, y, z] });
        }
    }
    // The walk below changes the mob only at the blocks `MobInside::entity_inside`
    // names and at a mod part's listening blocks: where no section the move
    // reaches holds one, it would find nothing to do.
    let start_box = m.bounds_at(tick_from).deflate(Vec3::new(1e-5, 1e-5, 1e-5));
    if !inside_walk_may_act(w, start_box, m.bounds_at(tick_to)) {
        return;
    }
    // `Entity.checkInsideBlocks` itself, the shared walk: each axis of the
    // move in vanilla's order, a 16-iteration budget, one visited set, the
    // alive check. The mob's own per-block moments run mid-walk where vanilla
    // runs them, and the part's contact fires there too, staged. (This is the
    // parity change: the 0.2-block sampling over every box cell this replaced
    // visited blocks in another order; the walk's own commit carries it.)
    thread_local! {
        static INSIDE_VISITED: std::cell::RefCell<crate::fast_hash::FxHashSet<i64>> =
            std::cell::RefCell::new(crate::fast_hash::FxHashSet::default());
    }
    struct VisitedGuard(crate::fast_hash::FxHashSet<i64>);
    impl Drop for VisitedGuard {
        fn drop(&mut self) {
            let mut set = std::mem::take(&mut self.0);
            set.clear();
            if set.capacity() <= 1024 {
                INSIDE_VISITED.with(|cell| {
                    if let Ok(mut slot) = cell.try_borrow_mut()
                        && slot.capacity() < set.capacity()
                    {
                        *slot = set;
                    }
                });
            }
        }
    }
    let mut visited_guard = VisitedGuard(INSIDE_VISITED.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut slot| std::mem::take(&mut *slot))
            .unwrap_or_default()
    }));
    let visited = &mut visited_guard.0;
    visited.clear();
    let mut effects = mod_api::InsideEffects::default();
    // `Entity.applyEffectsFromBlocks` walks the tick's own movements; a hurt
    // below that teleports an enderman or a shulker has left the old position
    // as the path's start (#9607), so the walk begins where the tick began:
    // the box's own cells at the start are visited first, as the tick's own
    // first movement would, then the move itself sweeps the path (the shared
    // visited set keeps each block once).
    let start = tick_from;
    let movements = [horizon_world::entity_move::MovementRecord {
        from: start,
        to: tick_to,
        original: None,
    }];
    // The box's own cells at the start (`start_box` above), as the tick's
    // first movement would visit them (a hurt that teleports leaves the old
    // position as the path's start, #9607); `start_bounds` is the same box
    // undeflated, for the shape test below.
    let start_bounds = m.bounds_at(start);
    let mut inside = MobInside {
        m,
        w,
        level,
        events: &mut *events,
        put_out_at: None,
    };
    let lo = start_box.min_position();
    let hi = start_box.max_position();
    'start_scan: for x in lo.x.floor_i32()..=hi.x.floor_i32() {
        for y in lo.y.floor_i32()..=hi.y.floor_i32() {
            for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                // `Entity.checkInsideBlocks` stops the moment the entity
                // dies: a dead mob is not walked, nor re-ignited while its
                // death ticks run down.
                if !inside.m.alive() {
                    break 'start_scan;
                }
                let at = horizon_core::position::BlockPos::new(x, y, z);
                let state = w.world.block(x, y, z);
                // A state the table doesn't have counts as a block here.
                let solid = w
                    .facts
                    .contacts()
                    .get(state.0 as usize)
                    .is_none_or(|bits| bits & horizon_items::blocks::contact::AIR == 0);
                // The start box at a standstill: inside only where the shape
                // says so (a cauldron's filled shape, not its whole cell), as
                // the sweep below decides for the move itself. A start in the
                // gap above a cauldron's lava stays unvisited, so the sweep
                // can still hit the filled shape when the mob moves down
                // into it (#21770).
                let inside_start = solid
                    && match crate::block_contact::InsideWalk::inside_shape(&mut inside, state, at)
                    {
                        crate::block_contact::InsideShape::Full => true,
                        crate::block_contact::InsideShape::Empty => false,
                        crate::block_contact::InsideShape::Boxes(boxes) => {
                            start_bounds.collided_along_vector(Vec3::ZERO, &boxes)
                        }
                    };
                if inside_start
                    && visited.insert(at.pack())
                    && let Ok(()) = crate::block_contact::InsideWalk::entity_inside(
                        &mut inside,
                        at,
                        state,
                        0,
                        false,
                        &mut effects,
                    )
                {}
            }
        }
    }
    // A mob that stood still sweeps the start box's own cells again, every one
    // of them decided above (`MobInside` has no fluid of its own to be inside,
    // and the sweep's shape test at a zero move is the start scan's).
    if tick_from != tick_to {
        let _ =
            crate::block_contact::sweep_movements(&mut inside, &movements, visited, &mut effects);
    }
    let MobInside {
        m,
        w,
        level,
        events,
        ..
    } = inside;
    // `applyAndClear` for the part's queued writes, in the collector's order,
    // in this mob's tick, until it dies.
    for planned in effects.take_planned() {
        if !m.alive() {
            break;
        }
        match planned {
            // The engine effects a part asks for apply as powder snow's own do: FREEZE
            // sets `in_powder_snow` (the freezing read after the walk then raises
            // `ticks_frozen`), EXTINGUISH puts the fire out.
            mod_api::PlannedInside::Effect(mod_api::InsideEffect::Freeze) => {
                m.in_powder_snow = true;
            }
            mod_api::PlannedInside::Effect(mod_api::InsideEffect::Extinguish) => {
                m.extinguish_fire();
            }
            mod_api::PlannedInside::Effect(_) => {}
            mod_api::PlannedInside::Write(write) => {
                apply_entity_write(m, w, level, events, write);
            }
        }
    }
}

/// Whether the inside walk of a mob whose deflated box moves from `start_box`
/// to `end` may act on it: whether a section the move reaches may hold a block
/// `MobInside::entity_inside` handles (`HANDLED`) or one a mod's `entity_inside`
/// part listens to (asked now: a mod's hooks come and go).
pub(super) fn inside_walk_may_act(
    w: &MobWorld,
    start_box: horizon_core::geometry::Aabb,
    end: horizon_core::geometry::Aabb,
) -> bool {
    use horizon_items::blocks::contact::{
        CACTUS, CAMPFIRE, COBWEB, HONEY_BLOCK, LAVA_CAULDRON, POWDER_SNOW, POWDER_SNOW_CAULDRON,
        SWEET_BERRY_BUSH, WATER_CAULDRON,
    };
    const HANDLED: u16 = CACTUS
        | CAMPFIRE
        | COBWEB
        | SWEET_BERRY_BUSH
        | POWDER_SNOW
        | HONEY_BLOCK
        | LAVA_CAULDRON
        | WATER_CAULDRON
        | POWDER_SNOW_CAULDRON;
    let (lo, hi) = crate::block_contact::swept_cells(start_box, end);
    if crate::block_contact::may_touch(w.world, w.facts, lo, hi, HANDLED) {
        return true;
    }
    crate::block_contact::HOOKS
        .get()
        .filter(|hooks| (hooks.any_inside)())
        .is_some_and(|hooks| {
            crate::block_contact::may_hold_near(w.world, lo, hi, |state| {
                (hooks.inside_listens)(state)
            })
        })
}

/// `LivingEntity.aiStep`'s block walk (`applyEffectsFromBlocks`) and freezing,
/// in vanilla order before `pushEntities` (cramming) and the water hurt.
pub(super) fn walk_and_freeze(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    effects_from_blocks(m, w, level, events);
    if m.alive() {
        freeze_tick(m, w, level, events);
    }
}

/// A typed entity write an `entity_inside` part queued for a mob, applied in
/// its own tick. `Hurt` uses the generic damage kind: the block's own hurts
/// keep their named kinds in the walk's arms above.
pub(super) fn apply_entity_write(
    m: &mut Mob,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    write: mod_api::EntityWrite,
) {
    let triple = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
    match write {
        mod_api::EntityWrite::Push(v) => {
            m.velocity = m.velocity.add_vector(triple(v));
        }
        mod_api::EntityWrite::SetMovement(v) => m.velocity = triple(v),
        mod_api::EntityWrite::StuckIn(v) => {
            m.fall_distance = 0.0;
            m.stuck_multiplier = triple(v);
        }
        mod_api::EntityWrite::Hurt { amount, .. } => {
            m.damage(level, amount, Damage::of(DamageKind::Generic));
            hurt_teleports(m, w, events);
        }
        mod_api::EntityWrite::ResetFallDistance => m.fall_distance = 0.0,
        mod_api::EntityWrite::SetFireTicks(ticks) => m.fire_ticks = ticks,
        mod_api::EntityWrite::AddEffect {
            effect,
            duration,
            amplifier,
        } => {
            // LivingEntity.addEffect: an effect the mob refuses is never added
            // (the effect ticks don't check the mob again).
            if let Some(id) = mod_api::__private::effect_key_id(effect)
                && m.species() != Species::Wither
                && m.can_be_affected(id)
            {
                let mut incoming =
                    crate::effects::EffectInstance::new(id, duration, i32::from(amplifier));
                incoming.registry_index = mod_api::__private::effect_index(effect);
                m.add_effect_instance(id, incoming);
            }
        }
    }
}

/// The mob's view of the shared inside walk: its box, its life, the level's
/// blocks, its own `entityInside` moments (kept as their own code, run
/// mid-walk where vanilla runs them), and the part's contact, fired mid-walk
/// over the level random host the mob's tick already holds.
struct MobInside<'a, 'w, 'l> {
    m: &'a mut Mob,
    w: &'a MobWorld<'w>,
    level: &'a mut DamageLevel<'l>,
    events: &'a mut Vec<MobEvent>,
    /// The step whose blocks put the fire out.
    put_out_at: Option<i32>,
}

impl MobInside<'_, '_, '_> {
    /// EXTINGUISH in `step`. True when the mob burned as the step began: every block of
    /// that step has its `runBefore(EXTINGUISH)` before the fire goes out.
    fn put_out(&mut self, step: i32) -> bool {
        let burning = self.m.is_on_fire() || self.put_out_at == Some(step);
        self.put_out_at = burning.then_some(step);
        self.m.extinguish_fire();
        burning
    }
}

impl crate::block_contact::InsideWalk for MobInside<'_, '_, '_> {
    type Error = ();
    fn bounds_at(&self, at: Vec3) -> horizon_core::geometry::Aabb {
        self.m.bounds_at(at)
    }
    fn is_alive(&self) -> bool {
        self.m.alive()
    }
    fn block(&self, at: horizon_core::position::BlockPos) -> horizon_world::registry::BlockStateId {
        self.w.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: horizon_world::registry::BlockStateId) -> bool {
        // A state the registry doesn't have is passed over as air.
        self.w
            .facts
            .contacts()
            .get(state.0 as usize)
            .is_none_or(|bits| bits & horizon_items::blocks::contact::AIR != 0)
    }
    fn inside_shape(
        &mut self,
        state: horizon_world::registry::BlockStateId,
        at: horizon_core::position::BlockPos,
    ) -> crate::block_contact::InsideShape {
        // `getEntityInsideCollisionShape` for the mob: the whole block but
        // for powder snow falling fast, the filled cauldrons, tripwires and
        // end portals.
        match self.w.registry.state(state) {
            Some(definition) => crate::block_contact::entity_inside_shape(
                &definition.name,
                &definition.properties,
                self.m.fall_distance,
                at,
            ),
            None => crate::block_contact::InsideShape::Full,
        }
    }
    fn entity_inside(
        &mut self,
        at: horizon_core::position::BlockPos,
        state: horizon_world::registry::BlockStateId,
        step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> std::result::Result<(), ()> {
        let (x, y, z) = (at.x, at.y, at.z);
        let p = [x, y, z];
        // The part's contact, mid-walk, staged: its writes join this step only
        // when it answered, and a panic is contained.
        if let Some(hooks) = crate::block_contact::HOOKS.get()
            && let Some(dimension) = crate::block_contact::current_level()
            && (hooks.inside_listens)(state)
        {
            let mut staged = mod_api::InsideEffects::default();
            let mut writes = Vec::new();
            let m = &*self.m;
            (hooks.inside_fire)(
                self.level,
                dimension,
                crate::block_contact::Contact {
                    entity: m.id as i32,
                    kind: &m.kind.id,
                    state,
                    position: at,
                },
                precise,
                &contact_body(m),
                &mut staged,
                &mut writes,
            );
            effects.absorb_step(staged);
            crate::block_contact::inside_written(state, at, writes);
        }
        // The walk reads `state` from the level the mob's tick only reads.
        let name: &str = &self.w.facts.get(state).name;
        // PowderSnowBlock.entityInside: sets `isInPowderSnow` (FREEZE), and a
        // burning mob destroys the block (`canEntityGrief` for the mob), then
        // EXTINGUISH puts it out.
        if name == "minecraft:powder_snow" {
            self.m.in_powder_snow = true;
            if self.put_out(step) && self.w.can_grief(self.m.id) {
                self.events.push(MobEvent::BreakBlock {
                    pos: p,
                    drop: false,
                    by: None,
                    breaker: None,
                });
            }
        }
        match name {
            "minecraft:cactus" => {
                self.m
                    .damage(self.level, 1.0, Damage::of(DamageKind::Cactus));
                hurt_teleports(self.m, self.w, self.events);
            }
            // CampfireBlock.entityInside: a lit campfire hurts a
            // living entity by its fire damage (1, soul 2).
            name @ ("minecraft:campfire" | "minecraft:soul_campfire")
                if self.w.prop(x, y, z, "lit") == Some("true") =>
            {
                let damage = if name == "minecraft:campfire" {
                    1.0
                } else {
                    2.0
                };
                self.m
                    .damage(self.level, damage, Damage::of(DamageKind::Campfire));
                hurt_teleports(self.m, self.w, self.events);
            }
            // LavaCauldronBlock.entityInside: CLEAR_FREEZE, LAVA_IGNITE
            // (Entity.lavaIgnite, 15 s) and then Entity.lavaHurt (lava, 4)
            // after the ignite, as ordinary lava does. The walk has already
            // swept the cauldron's filled shape along this tick's move, so a
            // mob that only crosses it between its endpoints burns here, in
            // step order with the blocks around it.
            "minecraft:lava_cauldron" => {
                self.m.ticks_frozen = 0;
                if !self.m.kind.flags.fire_immune {
                    self.m.ignite_for_ticks(300);
                    self.m.damage(self.level, 4.0, Damage::of(DamageKind::Lava));
                    // Enderman.hurtServer / Shulker.hurtServer teleport
                    // inside the hurt, as in lava.
                    hurt_teleports(self.m, self.w, self.events);
                }
            }
            // LayeredCauldronBlock.entityInside: EXTINGUISH, in this step's
            // order against the lava cauldron's ignite above. A burning mob lowers
            // the level whatever mob_griefing says (`Entity.mayInteract`).
            "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
                if self.put_out(step) {
                    self.events.push(MobEvent::LowerCauldron { pos: p });
                }
            }
            // WebBlock.entityInside -> makeStuckInBlock, which a
            // spider ignores for cobwebs and a wither always.
            "minecraft:cobweb"
                if !matches!(
                    self.m.species(),
                    Species::Spider | Species::CaveSpider | Species::Wither
                ) =>
            {
                self.m.fall_distance = 0.0;
                self.m.stuck_multiplier = if self.m.has_effect("minecraft:weaving") {
                    Vec3::new(0.5, 0.25, 0.5)
                } else {
                    Vec3::new(0.25, f64::from(0.05_f32), 0.25)
                };
            }
            "minecraft:sweet_berry_bush"
                if !matches!(self.m.species(), Species::Fox | Species::Bee) =>
            {
                if self.m.species() != Species::Wither {
                    self.m.fall_distance = 0.0;
                    self.m.stuck_multiplier =
                        Vec3::new(f64::from(0.8_f32), 0.75, f64::from(0.8_f32));
                }
                let moved = self.m.previous.subtract(self.m.position);
                if self.w.prop(x, y, z, "age") != Some("0")
                    && crate::gameplay_knobs::berry_bush_pricks(self.m)
                    && moved.horizontal_distance_squared() > 0.0
                    && (moved.x.abs() >= f64::from(0.003_f32)
                        || moved.z.abs() >= f64::from(0.003_f32))
                {
                    self.m
                        .damage(self.level, 1.0, Damage::of(DamageKind::SweetBerryBush));
                    hurt_teleports(self.m, self.w, self.events);
                }
            }
            // PowderSnowBlock.entityInside: a living entity is stuck
            // (and forgets its fall) only while the block at its
            // own feet is powder snow.
            "minecraft:powder_snow"
                if self.w.block_name(
                    self.m.position.x.floor_i32(),
                    self.m.position.y.floor_i32(),
                    self.m.position.z.floor_i32(),
                ) == "minecraft:powder_snow" =>
            {
                if !matches!(self.m.species(), Species::Wither | Species::Frostbite) {
                    self.m.fall_distance = 0.0;
                    self.m.stuck_multiplier =
                        Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32));
                }
                let known_movement = self
                    .w
                    .controlling_player_movement
                    .unwrap_or(self.m.velocity);
                if let Some(velocity) =
                    powder_snow_particle_velocity(known_movement, self.level.random())
                {
                    self.events.push(MobEvent::PowderSnowParticle {
                        at: [self.m.position.x, f64::from(y + 1), self.m.position.z],
                        velocity,
                    });
                }
            }
            "minecraft:honey_block" => honey_slide(self.m, p, self.level, self.events),
            _ => {}
        }
        Ok(())
    }
}

/// `HoneyBlock.entityInside` for a mob: a falling mob beside the honey block at
/// `p` slides down it (`isSlidingDown`, `doSlideMovement`, `maybeDoSlideEffects`).
pub(super) fn honey_slide(
    m: &mut Mob,
    p: [i32; 3],
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    let old_delta_y = |dy: f64| dy / f64::from(0.98_f32) + 0.08;
    let new_delta_y = |dy: f64| (dy - 0.08) * f64::from(0.98_f32);
    let [x, y, z] = p.map(f64::from);
    let pos = m.position;
    if m.on_ground || pos.y > y + 0.9375 - 1.0e-7 || old_delta_y(m.velocity.y) >= -0.08 {
        return;
    }
    let dx = (x + 0.5 - pos.x).abs();
    let dz = (z + 0.5 - pos.z).abs();
    let overlap = 0.4375 + f64::from(m.width()) / 2.0;
    if dx + 1.0e-7 <= overlap && dz + 1.0e-7 <= overlap {
        return;
    }
    // doSlideMovement
    let v = m.velocity;
    let old = old_delta_y(v.y);
    m.velocity = if old < -0.13 {
        let factor = -0.05 / old;
        Vec3::new(v.x * factor, new_delta_y(-0.05), v.z * factor)
    } else {
        Vec3::new(v.x, new_delta_y(-0.05), v.z)
    };
    m.fall_distance = 0.0;
    // maybeDoSlideEffects: the slide sound (one time in five, unless silent),
    // then the server's entity event 53 (one time in five).
    let sound = level.random().next_int_bound(5).unwrap_or(1) == 0;
    if sound && !m.silent {
        events.push(MobEvent::Sound(
            "block.honey_block.slide",
            [pos.x, pos.y, pos.z],
            1.0,
            1.0,
        ));
    }
    if level.random().next_int_bound(5).unwrap_or(1) == 0 {
        events.push(MobEvent::EntityEvent {
            mob: m.id,
            event: 53,
            at: [pos.x, pos.y, pos.z],
        });
    }
}
