//! Dropped items and experience orbs: their tick (`tick_items`, `tick_dropped_items`,
//! `tick_experience`), the stacks a destroyed container lets fall, and spawning and merging orbs.
use super::*;

#[path = "item_entities/ordered.rs"]
mod ordered;
pub(super) use ordered::ItemTurns;

/// `saved_refuses_damage` for `$damage` on item `$id`, cached in `$saved[$idx]`:
/// the cache entry is filled on first use, so an untried damage costs nothing.
macro_rules! saved_refusal {
    ($s:ident, $id:expr, $saved:expr, $idx:expr, $damage:expr) => {{
        match $saved[$idx] {
            Some(v) => v,
            None => {
                // Through the fields alone, not a `Game` method: the closure
                // this expands in also borrows the world mutably beside it.
                let v = native_entity_invulnerable::saved_refuses_damage_in(
                    &$s.persist.raw,
                    &$s.health_resources.damage,
                    $id,
                    $damage,
                    false,
                );
                $saved[$idx] = Some(v);
                v
            }
        }
    }};
}

/// Whether a native mod's invulnerability, the vanilla `isInvulnerableTo` and a saved
/// `damage_resistant` refuse `$damage` (one of `ITEM_ENVIRONMENT_DAMAGE`) on item `$id`, with
/// `$saved` the tick cache [`saved_refusal`] fills, in `$world`.
macro_rules! item_refuses {
    ($s:ident, $id:expr, $saved:expr, $world:expr, $damage:expr) => {{
        let damage: &str = $damage;
        // The saved refusal for this damage, asked of the item's saved data
        // only on its first actual attempt this tick ($saved is that tick's
        // cache): most items are never attempted, and asking up front cost
        // a saved-data lookup per damage per item per tick.
        let vanilla = match damage {
            "minecraft:on_fire" => saved_refusal!($s, $id, $saved, 0, damage),
            "minecraft:lava" => saved_refusal!($s, $id, $saved, 1, damage),
            "minecraft:in_fire" => saved_refusal!($s, $id, $saved, 2, damage),
            "minecraft:cactus" => saved_refusal!($s, $id, $saved, 3, damage),
            _ => false,
        };
        let source = horizon_client::health::HurtSource {
            damage_type: damage,
            causing: 0,
            direct: 0,
            position: None,
        };
        horizon_client::health::DamageLevel::of(
            $world,
            &$s.pack.assets.registry,
            Some(world_items!($s)),
            Some(&$s.pack.block_registries),
            &$s.damage_hooks,
        )
        .invulnerability_check(
            horizon_client::health::Hurting::Entity($id as i32, "minecraft:item", source),
            vanilla,
        )
    }};
}

/// A dropped item's `bobOffs` (its bob and spin phase) from its random's draw `drawn`, or under
/// `HORIZON_STILL` from a random seeded by its position alone: a client seeds an item's random
/// with the server's entity id, which follows the order chunks load in and differs between
/// launches. The draw is made either way, so the item's random stays where vanilla's would be.
pub(super) fn bob_offset(position: Vec3, drawn: f32, still: bool) -> f32 {
    let drawn = if still {
        horizon_client::mobs::entity_random(0, position).next_float()
    } else {
        drawn
    };
    drawn * std::f32::consts::PI * 2.0
}

/// `Entity.<init>` takes the orb's UUID from its own random before
/// `ExperienceOrb` draws a launch direction or `Entity.load` restores a UUID.
pub(super) fn orb_random() -> (horizon_core::random::LegacyRandom, [i32; 4]) {
    let mut random = random_source::entity();
    let uuid = horizon_client::save::insecure_uuid(&mut random);
    (random, uuid)
}

/// `Player.aiStep` sees sections in traversal order and each section's orbs
/// in the order they entered it.
pub(super) fn touching_orbs(
    orbs: &horizon_client::join_seq::JoinList<ExperienceOrb>,
    area: Aabb,
) -> Vec<usize> {
    let mut touching: Vec<_> = orbs
        .iter()
        .enumerate()
        .filter(|(_, orb)| orb.bounds().intersects(area))
        .map(|(index, _)| index)
        .collect();
    touching.sort_by_key(|&index| {
        let orb = &orbs[index];
        (
            super::entity_sections::section_order(orb.position),
            orb.section_order,
        )
    });
    touching
}

#[derive(Default)]
pub(in crate::game) struct OrbGrid {
    tick: u64,
    valid: bool,
    max_half_extent: f64,
    /// Each orb's join number and the index it was filed at, which is still its index
    /// until an orb before it leaves the list.
    cells: FxHashMap<(i32, i32), Vec<(crate::join_seq::JoinSeq, usize)>>,
}

impl OrbGrid {
    #[inline]
    pub(in crate::game) fn invalidate(&mut self) {
        self.valid = false;
    }

    #[inline]
    fn cell_key(x: f64, z: f64) -> (i32, i32) {
        ((x.floor() as i32) >> 2, (z.floor() as i32) >> 2)
    }

    fn ensure(&mut self, tick: u64, orbs: &horizon_client::join_seq::JoinList<ExperienceOrb>) {
        if self.valid && self.tick == tick {
            return;
        }
        self.tick = tick;
        self.valid = true;
        self.max_half_extent = 0.0;
        if self.cells.len() > orbs.len().saturating_mul(4).max(64) {
            self.cells.clear();
        } else {
            for bucket in self.cells.values_mut() {
                bucket.clear();
            }
        }
        for (index, orb) in orbs.iter().enumerate() {
            use horizon_core::geometry::Axis;
            let b = orb.bounds();
            let hx = (b.max(Axis::X) - orb.position.x).max(orb.position.x - b.min(Axis::X));
            let hz = (b.max(Axis::Z) - orb.position.z).max(orb.position.z - b.min(Axis::Z));
            self.max_half_extent = self.max_half_extent.max(hx).max(hz);
            let key = Self::cell_key(orb.position.x, orb.position.z);
            self.cells.entry(key).or_default().push((orb.join, index));
        }
    }

    #[inline]
    fn insert(&mut self, orb: &ExperienceOrb, index: usize) {
        use horizon_core::geometry::Axis;
        let b = orb.bounds();
        let hx = (b.max(Axis::X) - orb.position.x).max(orb.position.x - b.min(Axis::X));
        let hz = (b.max(Axis::Z) - orb.position.z).max(orb.position.z - b.min(Axis::Z));
        self.max_half_extent = self.max_half_extent.max(hx).max(hz);
        self.cells
            .entry(Self::cell_key(orb.position.x, orb.position.z))
            .or_default()
            .push((orb.join, index));
    }

    /// The orbs filed round `area` that `keep` takes, in list order.
    fn collect_near_ordered(
        &self,
        area: Aabb,
        orbs: &horizon_client::join_seq::JoinList<ExperienceOrb>,
        keep: impl Fn(&ExperienceOrb) -> bool,
        out: &mut Vec<(usize, crate::join_seq::JoinSeq)>,
    ) {
        use horizon_core::geometry::Axis;
        out.clear();
        let pad = self.max_half_extent;
        let (cx0, cz0) = Self::cell_key(area.min(Axis::X) - pad, area.min(Axis::Z) - pad);
        let (cx1, cz1) = Self::cell_key(area.max(Axis::X) + pad, area.max(Axis::Z) + pad);
        for cx in cx0..=cx1 {
            for cz in cz0..=cz1 {
                if let Some(bucket) = self.cells.get(&(cx, cz)) {
                    for &(join, at) in bucket {
                        // A search only for an orb that has moved in the list: a crowded
                        // cell is read many times a tick.
                        let at = match orbs.get(at) {
                            Some(orb) if orb.join == join => Some(at),
                            _ => orbs.locate(join),
                        };
                        if let Some(at) = at
                            && keep(&orbs[at])
                        {
                            out.push((at, join));
                        }
                    }
                }
            }
        }
        out.sort_unstable_by_key(|&(idx, _)| idx);
    }
}

fn provenance_spill_snapshot(active: bool, stack: &ItemStack) -> Option<ItemStack> {
    if active
        && stack
            .data()
            .is_some_and(|data| !data.container.is_empty() || !data.bundle_contents.is_empty())
    {
        Some(stack.clone())
    } else {
        None
    }
}

/// Whether the stack's patch neither sets nor removes `minecraft:damage_resistant`, which is
/// all [`horizon_client::item_damage::stack_can_be_hurt_by`] reads of it.
fn resists_as_its_item(stack: &ItemStack) -> bool {
    stack.data().is_none_or(|data| {
        !data
            .other
            .iter()
            .any(|(key, _)| key.strip_prefix('!').unwrap_or(key) == "minecraft:damage_resistant")
    })
}

// Each pass may replace the stack. Only reuse this pass's answer for the
// same item, a resistance its patch leaves alone and the in-fire damage type.
fn with_fire_answer<F: Fn(&ItemStack, &str) -> bool>(
    original: &ItemStack,
    in_fire: bool,
    resolver: F,
) -> impl Fn(&ItemStack, &str) -> bool + use<F> {
    let in_fire_item = original.item.clone();
    let in_fire_by_item = resists_as_its_item(original);
    move |stack, damage| {
        if damage == "minecraft:in_fire"
            && in_fire_by_item
            && resists_as_its_item(stack)
            && (std::sync::Arc::ptr_eq(&in_fire_item, &stack.item) || *in_fire_item == *stack.item)
        {
            in_fire
        } else {
            resolver(stack, damage)
        }
    }
}

/// [`Game::entity_joined_this_pass`] from the ids it reads, for a caller that
/// has lent the game out.
pub(super) fn joined_this_pass(id: u32, ticked_through: u32, id_end: u32, last_id: u32) -> bool {
    id > ticked_through && (id_end == 0 || id <= last_id)
}

impl Game<'_> {
    /// `Player.aiStep`'s `pickupArea`, shared by item and orb pickup:
    /// standing, the player's box inflated by (1, 0.5, 1); riding, the union
    /// with the vehicle's box inflated by (1, 0, 1).
    fn pickup_area(&self, p: &horizon_client::motion::PlayerMotion) -> Aabb {
        let w = f64::from(p.dimensions.width) / 2.0;
        let own = Aabb::new(
            Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
            Vec3::new(
                p.position.x + w,
                p.position.y + f64::from(p.dimensions.height),
                p.position.z + w,
            ),
        );
        match self.riding_box() {
            Some(vehicle) => own.union_bounds(vehicle).inflate(Vec3::new(1.0, 0.0, 1.0)),
            None => own.inflate(Vec3::new(1.0, 0.5, 1.0)),
        }
    }
    /// The most an item entity's stack holds for a merge with its neighbours. Quarantine
    /// keeps a held stack as it is: it counts as full, so it joins no stack and takes none in.
    pub(in crate::game) fn item_merge_limit(&self, stack: &ItemStack) -> u32 {
        if self.quarantine_holds(stack) {
            stack.count
        } else {
            self.stack_max_size(stack).max(1)
        }
    }

    /// Item `i` of the lifted `items` merges with its neighbours, each merge first put to
    /// the mods (`item_entity_merge`).
    pub(in crate::game) fn merge_dropped<I>(
        &mut self,
        items: &mut I,
        removed: &mut [bool],
        cells: &mut horizon_client::entities::ItemCells,
        i: usize,
        age_is_ticked: bool,
    ) where
        I: AsRef<[horizon_client::entities::ItemEntity]>
            + std::ops::IndexMut<usize, Output = horizon_client::entities::ItemEntity>
            + ?Sized,
    {
        let dimension = self.dim.id();
        // The stack limit and the hook both ask the game, never at once.
        let game = std::cell::RefCell::new(self);
        horizon_client::entities::merge_with_neighbours_if(
            items,
            removed,
            cells,
            i,
            age_is_ticked,
            &|stack| game.borrow().item_merge_limit(stack),
            &|into, from| {
                let mut canceled = false;
                game.borrow_mut().native_item_entity_merge(
                    dimension,
                    into.id,
                    &into.stack,
                    from.id,
                    &from.stack,
                    &mut canceled,
                );
                !canceled
            },
        );
    }

    /// Whether `stack` can be hurt by fire (`minecraft:in_fire`), which every
    /// item tick asks at least twice (the burning and the environment pass).
    /// A stack whose patch leaves `damage_resistant` alone answers from its
    /// item's prototype, so the last such item's answer is kept in `cache` and
    /// reused: farms drop long runs of one item, and the resolver's two tree
    /// lookups per ask dwarf the name comparison. A stack that patches the
    /// component always asks the resolver, and never fills the cache.
    pub(in crate::game) fn item_hurt_by_in_fire(
        &self,
        stack: &ItemStack,
        cache: &mut Option<(std::sync::Arc<str>, bool)>,
    ) -> bool {
        let ask = |stack: &ItemStack| {
            native_components::stack_can_be_hurt_by(
                &self.pack.item_renderer.models,
                &self.health_resources.damage,
                stack,
                "minecraft:in_fire",
            )
            .unwrap_or(true)
        };
        if !resists_as_its_item(stack) {
            return ask(stack);
        }
        if let Some((item, hurt)) = cache.as_ref()
            && (std::sync::Arc::ptr_eq(item, &stack.item) || **item == *stack.item)
        {
            return *hurt;
        }
        let hurt = ask(stack);
        *cache = Some((stack.item.clone(), hurt));
        hurt
    }

    pub(super) fn tick_items(&mut self) -> FxHashMap<u32, Option<Vec3>> {
        self.native_item_sizes();
        let mut round = self.item_update_round();
        let original_moves = self.tick_dropped_items(&mut round);
        horizon_threads::work::clear_work();
        self.drain_entity_inside();
        self.native_tick_post_batch(round);
        original_moves
    }
    /// The `entity_damage` of an item's own hits, which name no entity (fire,
    /// lava, a cactus). Only the server hurts items.
    fn post_item_hits(&mut self, server: bool, hits: u32, at: Vec3) {
        for _ in 0..if server { hits } else { 0 } {
            self.item_damage_event(at, None);
        }
    }
    /// `Entity.doWaterSplashEffect` posts SPLASH once per entry. Only the
    /// sound is played on the server, alongside the game event.
    fn dropped_item_splash(
        &mut self,
        item: &ItemEntity,
        splash: horizon_client::entities::ItemSplash,
    ) {
        self.apply_item_splash(splash);
        if let horizon_client::entities::ItemSplash::Sound { at, .. } = splash {
            self.post_non_living_move_event(item.id, Some(item), "minecraft:splash", at, None);
        }
    }
    /// Whether `id` was allocated by this game during the current entity pass, so it
    /// must wait until the next tick (`EntityTickList`).
    ///
    /// Region games and the server draw disjoint ID blocks from a shared pool
    /// (`self.regions.entity_id_end != 0`), so an entity transferred from another
    /// region's higher block can already be present with `id > self.ticked_entities_through`.
    /// Locally allocated IDs during the pass always lie in
    /// `(self.ticked_entities_through, self.next_entity]`.
    pub(super) fn entity_joined_this_pass(&self, id: u32) -> bool {
        joined_this_pass(
            id,
            self.ticked_entities_through,
            self.regions.entity_id_end,
            self.next_entity,
        )
    }

    /// An item that joined during this tick's entity pass: it first ticks on
    /// the next one.
    pub(super) fn joined_during_entity_pass(&self, id: u32) -> bool {
        self.entity_joined_this_pass(id)
    }

    /// Standalone item pass for fixtures and the tick benchmark. It uses
    /// the very same movement, merge, discard and pickup paths as the world.
    pub(super) fn tick_dropped_items(
        &mut self,
        round: &mut native_ticks::TickRound,
    ) -> FxHashMap<u32, Option<Vec3>> {
        use horizon_client::join_seq::JoinSeq;
        let mut items = ItemTurns::default();
        items.start(self, JoinSeq::MAX, JoinSeq::MAX);
        let mut work = ordered::ItemWork::default();
        self.tick_item_run(&items.turns, round, &mut work, &mut None);
        self.compact_item_removals(&mut work);
        self.finish_item_moves(&mut work);
        work.moves
    }

    /// One contiguous run in the join-order walk. Merges still see all
    /// dropped items, including those whose own turn is in a later run.
    fn tick_item_run(
        &mut self,
        turns: &[ordered::Turn],
        round: &mut native_ticks::TickRound,
        work: &mut ordered::ItemWork,
        obstacles: &mut Option<horizon_client::entities::ObstacleGrid>,
    ) {
        let reuse_cells = work.cells_at == Some(self.dropped.stamp());
        let mut items = self.dropped.lift();
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        let mut removed = std::mem::take(&mut work.removed);
        removed.resize(items.len(), false);
        let mut may_remove = work.may_remove;
        let mut cells = std::mem::take(&mut self.item_cells_scratch);
        if !reuse_cells {
            cells.reset(&items);
        }
        // A LAN or server guest only shows the host's items.
        let merging = self.remote.is_none();
        // `Entity.checkBelowWorld`: below `Level.getMinY() - 64`.
        let void = f64::from(self.level_min_y() - 64);
        let obstacles = obstacles.get_or_insert_with(|| {
            horizon_client::entities::ObstacleGrid::new(self.item_entity_collisions())
        });
        let mut nearby = Vec::new();
        let mut bubble_tops = Vec::new();
        let each_item = round.each("minecraft:item");
        let update_hook = each_item
            && merging
            && mod_api::__private::has_part_hook(mod_api::HookId::OnEntityItemUpdate);
        // Never speculate past an intervening entity's turn. A later
        // explosion or a mod can change the world or the item in between.
        let mut moves = if turns.len() == items.len() {
            ahead::Moves::work_out(self, &items, obstacles, round, |item| {
                !each_item
                    && !self.joined_during_entity_pass(item.id)
                    && ticking(
                        item.position.x.floor() as i32,
                        item.position.z.floor() as i32,
                    )
            })
        } else {
            ahead::Moves::default()
        };
        // `ItemUtils.onContainerDestroyed`: what a destroyed item held, and
        // where it lay, for adding to the level once its own tick is done.
        let destroyed = &mut work.destroyed;
        use horizon_core::provenance::Destroy;
        let provenance = self.lan.as_ref().is_some_and(|lan| lan.hub.provenance_on());
        let gone = &mut work.gone;
        let item_type = horizon_threads::work::entity_id("minecraft:item");
        // The last prototype fire answer, for `item_hurt_by_in_fire`.
        let mut hurt_cache: Option<(std::sync::Arc<str>, bool)> = None;
        let mut hint = if reuse_cells { work.next_slot } else { 0 };
        for turn in turns {
            // An item part that ended its own turn already ran, even if it
            // discarded the entity. Keep the batch Post queued for it.
            if round.halted(turn.id) {
                continue;
            }
            // A previous turn may have merged or removed a row. A new
            // item at its index never inherits the vanished item's turn.
            let Some(i) = items.locate_hinted(turn.join, hint) else {
                round.not_ticked(turn.id);
                continue;
            };
            hint = i + 1;
            if removed[i]
                || items[i].id != turn.id
                || self.target_removed(&super::commands::Target::Item(turn.id))
            {
                round.not_ticked(turn.id);
                continue;
            }
            // `addFreshEntity` during the entity pass: the item ticks from the
            // next tick on (`EntityTickList`).
            if merging && self.joined_during_entity_pass(items[i].id) {
                continue;
            }
            let (bx, bz) = (
                horizon_core::jmath::floor_i32(items[i].position.x),
                horizon_core::jmath::floor_i32(items[i].position.z),
            );
            if !ticking(bx, bz) {
                self.went_idle(turn.join);
                round.not_ticked(turn.id);
                continue;
            }
            if round.canceled(turn.id) {
                continue;
            }
            horizon_threads::work::set_chunk(bx >> 4, bz >> 4);
            horizon_threads::work::set_entity(item_type);
            let tick_item_id = items[i].id;
            let fake_item = provenance && items[i].age == 5999 && items[i].pickup_delay == 32767;
            macro_rules! finish_each_item {
                () => {
                    if each_item {
                        self.put_back_dropped(items);
                        self.native_entity_tick_post(self.dim.id(), tick_item_id, "minecraft:item");
                        items = self.dropped.lift();
                        if items.len() > removed.len() {
                            removed.resize(items.len(), false);
                        }
                    }
                };
            }
            if each_item {
                self.put_back_dropped(items);
                let mut canceled = false;
                self.native_entity_tick_pre(
                    self.dim.id(),
                    tick_item_id,
                    "minecraft:item",
                    &mut canceled,
                );
                let halted = !canceled
                    && update_hook
                    && self
                        .dropped
                        .iter()
                        .position(|it| it.id == tick_item_id)
                        .is_some_and(|idx| self.item_update_halts(idx));
                if halted {
                    self.native_entity_tick_post(self.dim.id(), tick_item_id, "minecraft:item");
                }
                items = self.dropped.lift();
                if items.len() > removed.len() {
                    removed.resize(items.len(), false);
                }
                if canceled
                    || halted
                    || self.target_removed(&super::commands::Target::Item(tick_item_id))
                    || i >= items.len()
                    || items[i].id != tick_item_id
                {
                    continue;
                }
            }
            #[cfg(feature = "state-digest")]
            self.trace_dispatch(&items[i], false);
            // `ItemEntity.tick` first discards an entity whose stack has gone
            // empty, before it moves, ages or merges.
            if items[i].stack.is_empty() {
                may_remove = true;
                removed[i] = true;
                cells.remove(i, items[i].position);
                finish_each_item!();
                continue;
            }
            self.tick_saved_invulnerable_time(items[i].id);
            let item = &mut items[i];
            // `Entity.baseTick` reads the fluid the item starts the tick in,
            // before `ItemEntity.tick` moves it.
            let (start, start_in_lava) =
                (item.position, item.in_lava(&self.world, self.res.facts()));
            let mut at_turn = |item: &mut ItemEntity| {
                // `getEntityCollisions(entity, bounds.expandTowards(movement))`: the boxes around
                // where the item can reach this tick.
                obstacles.near(ahead::reach(item), &mut nearby);
                // ItemEntity.tick's noPhysics (servers only): out of a block, a solid entity
                // or the border, placed or closed on it, towards the closest open side (arismoko/horizon#1252).
                let no_physics = merging
                    && item.inside_block(
                        &self.world,
                        self.collision,
                        &nearby,
                        Some(self.border.geometry()),
                    );
                // `moveTowardsClosestSpace` draws the speed from the item's own random.
                let escape_speed = no_physics.then(|| item.random.next_float() * 0.2 + 0.1);
                let mut entered = Vec::new();
                let (alive, discarded, landed, original, bubble_surfaces) = self
                    .tick_item_with_block_contacts(
                        item,
                        escape_speed,
                        &nearby,
                        false,
                        &mut |splash| entered.push(splash),
                    );
                (
                    no_physics,
                    alive,
                    discarded,
                    entered,
                    landed,
                    original,
                    bubble_surfaces,
                )
            };
            // A move worked out ahead carries the bubble surfaces its settle
            // passed, at the same box the tick reports them from; a move made
            // at the turn reports them by scanning again below, as before.
            let (moved, ahead_taken) = match moves.take(i, item, &mut at_turn) {
                Some(moved) => (moved, true),
                None => (at_turn(item), false),
            };
            let (no_physics, alive, discarded, entered, landed, original, bubble_surfaces) = moved;
            // Entity.doWaterSplashEffect: the server plays the sound (broadcast
            // to clients). Its addParticle is empty. Entity.checkFallDamage
            // runs the landing block's fallOn during the move: after baseTick's
            // splash, before the water entry after the move.
            let before_landing = landed.map_or(entered.len(), |l| l.3);
            let mut entered = entered.into_iter();
            for splash in entered.by_ref().take(before_landing) {
                self.dropped_item_splash(item, splash);
            }
            if let Some((fall, at, bounds, _)) = landed {
                let support = item.support.supporting_block;
                self.non_living_fall_on(item.id, at, bounds, support, fall);
                self.post_non_living_landing(item.id, at, support, Some(item));
            }
            for splash in entered {
                self.dropped_item_splash(item, splash);
            }
            if discarded && item.destroyed {
                // A mod block destroyed the moving item: its step or its inside walk.
                may_remove = true;
                removed[i] = true;
                if provenance && !fake_item {
                    gone.push((Destroy::Damage, item.id, item.stack.clone()));
                }
                cells.remove(i, item.previous);
                let at = item.position;
                if let Some(spilled) = item.hurt(0) {
                    destroyed.extend(spilled.into_iter().map(|stack| (stack, at)));
                }
                finish_each_item!();
                continue;
            }
            // `Entity.baseTick`'s burning, heard where the tick started.
            let item_id = item.id;
            // The saved refusals, filled only for a damage actually attempted
            // (see `item_refuses`).
            let mut saved: [Option<bool>; 4] = [None; 4];
            let held = provenance_spill_snapshot(provenance && !fake_item, &item.stack);
            let in_fire = self.item_hurt_by_in_fire(&item.stack, &mut hurt_cache);
            // Scoped so the resolver's borrows of the pack end with the call.
            let burning = {
                let resolver = native_components::item_damage_resolver(
                    &self.pack.item_renderer.models,
                    &self.health_resources.damage,
                );
                let resolver = with_fire_answer(&item.stack, in_fire, resolver);
                item.burning_tick_with_hook(start_in_lava, &resolver, |damage| {
                    item_refuses!(self, item_id, saved, &mut self.world, damage)
                })
            };
            self.post_item_hits(merging, burning.events, start);
            if item.destroyed {
                may_remove = true;
                removed[i] = true;
                if provenance && !fake_item {
                    gone.push((
                        Destroy::Burn,
                        item.id,
                        held.unwrap_or_else(|| item.stack.clone()),
                    ));
                }
                cells.remove(i, item.previous);
                destroyed.extend(burning.spilled.into_iter().map(|s| (s, start)));
                finish_each_item!();
                continue;
            }
            if discarded {
                may_remove = true;
                removed[i] = true;
                cells.remove(i, item.previous);
                finish_each_item!();
                continue;
            }
            if merging && !no_physics {
                self.entity_powder_snow_particles(
                    item.previous,
                    item.position,
                    item.bounds(),
                    item.velocity,
                    false,
                );
            }
            cells.moved(i, item.previous, item.position);
            // `Entity.setPosRaw`'s `onMove`: a move into another section files the item
            // there after the items already in it (a hopper's pickup order).
            item.moved_from(item.previous);
            // Entity.handleOnAboveBubbleColumn: the server sends the particles of
            // the surface of a bubble column the item is at the top of. A move
            // worked out ahead already passed those surfaces in its settle, at
            // this box; a move made at the turn scans for them here.
            if merging && ahead_taken {
                bubble_tops.extend(bubble_surfaces);
            } else if merging {
                bubble_tops.extend(horizon_client::motion::bubble_column_surfaces(
                    &self.world,
                    &self.pack.assets.registry,
                    self.res.facts(),
                    self.collision,
                    item.bounds(),
                ));
            }
            // `Entity.applyEffectsFromBlocks` after the move, before the merge
            // and the lifetime check; an item below the world was discarded
            // by `Entity.checkBelowWorld` and takes none.
            // A step through a section the round does not tick ends the item here, before
            // the block effects (the fork's section-step check).
            if round.sections() {
                let (from, to) = (item.previous, item.position);
                let live = self.entity_section_step_visible(
                    item.id,
                    [from.x, from.y, from.z],
                    [to.x, to.y, to.z],
                );
                if !live {
                    may_remove = true;
                    removed[i] = true;
                    cells.remove(i, to);
                    finish_each_item!();
                    continue;
                }
            }
            if start.y >= void {
                // Powder snow and cauldrons put a burning item out (`isOnFire`: one fire can
                // hurt) and melt or lose a level for it.
                if merging && !no_physics && item.fire_ticks > 0 && in_fire {
                    let blocks = horizon_client::block_contact::put_out_by(
                        item.previous,
                        item.position,
                        item.bounds(),
                        item.fall_distance,
                        |p| (self.pack.assets.registry).state(self.world.block(p.x, p.y, p.z)),
                    );
                    if !blocks.is_empty() {
                        item.fire_ticks = 0;
                        for pos in blocks {
                            self.put_out_by_block(pos);
                        }
                        let pitch =
                            1.6 + (item.random.next_float() - item.random.next_float()) * 0.4;
                        self.audio.play(
                            "minecraft:entity.generic.extinguish_fire",
                            Some([item.position.x, item.position.y, item.position.z]),
                            0.7,
                            pitch,
                        );
                    }
                }
                // Entity.applyEffectsFromBlocks asks `isInRain` after the block
                // contacts, which may have ignited the item this tick, so the
                // question is asked every tick. Like Level.precipitationAt, skip
                // the position checks when the rain level is too low.
                // Read live, not cached at tick start: an item hook earlier in
                // this loop (e.g. `entity_tick_pre`) may have set the weather.
                let in_rain = self.weather_levels(1.0).0 > 0.2
                    && self.in_rain(item.position, item.bounds().max_position().y);
                let held = provenance_spill_snapshot(provenance && !fake_item, &item.stack);
                // The stack may have changed since the burning pass (its
                // landing, the block contacts), so its fire answer is asked
                // again here, through the same cache.
                let in_fire = self.item_hurt_by_in_fire(&item.stack, &mut hurt_cache);
                let environment = {
                    let resolver = native_components::item_damage_resolver(
                        &self.pack.item_renderer.models,
                        &self.health_resources.damage,
                    );
                    let resolver = with_fire_answer(&item.stack, in_fire, resolver);
                    item.environment_tick_with_hook(
                        &mut self.world,
                        self.res.facts(),
                        &resolver,
                        in_rain,
                        |world, damage| item_refuses!(self, item_id, saved, world, damage),
                    )
                };
                let at = item.position;
                self.post_item_hits(merging, environment.damage_events, at);
                if environment.should_play_lava_hurt_sound(item.ticks) {
                    // `Entity.lavaHurt` pitches the burn from `this.random`, the item's own.
                    let pitch = 2.0 + item.random.next_float() * 0.4;
                    self.audio.play(
                        "minecraft:entity.generic.burn",
                        Some([at.x, at.y, at.z]),
                        0.4,
                        pitch,
                    );
                }
                // Entity.playEntityOnFireExtinguishedSound: water or rain put the
                // burning item out; a server plays the hiss at it, with the two
                // pitch draws of the item's own random.
                if environment.extinguished && merging {
                    let pitch = 1.6 + (item.random.next_float() - item.random.next_float()) * 0.4;
                    self.audio.play(
                        "minecraft:entity.generic.extinguish_fire",
                        Some([at.x, at.y, at.z]),
                        0.7,
                        pitch,
                    );
                }
                if !environment.alive {
                    may_remove = true;
                    removed[i] = true;
                    if provenance && !fake_item {
                        gone.push((
                            Destroy::Damage,
                            item.id,
                            held.unwrap_or_else(|| item.stack.clone()),
                        ));
                    }
                    cells.remove(i, at);
                    destroyed.extend(environment.spilled.into_iter().map(|s| (s, at)));
                    finish_each_item!();
                    continue;
                }
            }
            // ItemEntity.tick: merge every 2 ticks while moving between
            // blocks, every 40 otherwise, before the lifetime check.
            let block = |v: Vec3| (v.x.floor(), v.y.floor(), v.z.floor());
            let rate = if block(item.previous) == block(item.position) {
                40
            } else {
                2
            };
            if merging
                && (alive || item.age == 6000 && item.position.y >= void)
                && item.ticks.is_multiple_of(rate)
            {
                may_remove = true;
                self.merge_dropped(&mut items, &mut removed, &mut cells, i, true);
            }
            let item = &mut items[i];
            let mut alive = alive || (!item.expired(merging) && item.position.y >= void);
            if merging && !removed[i] && item.age >= 6000 && item.position.y >= void {
                let mut extra_life = 0;
                self.native_item_expire(item.id, &item.stack, &mut extra_life);
                let pos = [item.position.x, item.position.y, item.position.z];
                if extra_life <= 0
                    && mod_api::__private::listened(mod_api::HookId::ItemDespawnPre)
                    && let Some(handle) = self.native_item_handle(item.id)
                    && let Some(level) = self.level(self.dim.id())
                {
                    let mut canceled = false;
                    self.native_item_despawn_pre(handle, level, pos, &item.stack, &mut canceled);
                    if canceled {
                        extra_life = 6000;
                    }
                }
                if extra_life > 0 {
                    item.age = 6000 - extra_life.min(32766);
                    alive = true;
                } else if self.serving.is_some() || self.options.dedicated.is_some() {
                    self.native_item_despawn(
                        item.id,
                        &item.stack.item,
                        item.stack.count as i32,
                        pos,
                    );
                }
            }
            if !alive || removed[i] {
                if provenance && !fake_item && !removed[i] {
                    let reason = if item.position.y < void {
                        Destroy::Void
                    } else {
                        Destroy::Despawn
                    };
                    gone.push((reason, item.id, item.stack.clone()));
                }
                may_remove = true;
                removed[i] = true;
                cells.remove(i, item.position);
                finish_each_item!();
                continue;
            }
            if merging {
                work.moves.insert(item.id, original);
            }
            finish_each_item!();
        }
        horizon_threads::work::clear_work();
        self.item_cells_scratch = cells;
        for pos in bubble_tops {
            self.bubble_column_particles(pos);
        }
        work.removed = removed;
        work.may_remove = may_remove;
        work.next_slot = hint;
        let unchanged_slots = !each_item && self.dropped.is_empty();
        self.put_back_dropped(items);
        work.cells_at = unchanged_slots.then(|| self.dropped.stamp());
    }

    /// Before another turn can observe or rearrange the list, retire the
    /// discarded rows in list order and invalidate the old slot numbers.
    fn compact_item_removals(&mut self, work: &mut ordered::ItemWork) {
        if !std::mem::take(&mut work.may_remove) || !work.removed.contains(&true) {
            return;
        }
        let mut items = self.dropped.lift();
        for (item, gone) in items.iter().zip(&work.removed) {
            if *gone {
                self.note_leave(item.id, mod_api::LeaveReason::Discarded, Some(&item.stack));
            }
        }
        // One that merged away or ran out of time had its
        // `applyEffectsFromBlocks` first; a burnt one never moved.
        let left: Vec<_> = items
            .iter()
            .zip(&work.removed)
            .filter(|(item, gone)| **gone && !item.destroyed)
            .map(|(item, _)| super::block_ticks::BodyContact::of(item))
            .collect();
        let mut mask = work.removed.iter();
        items.retain(|_| !mask.next().copied().unwrap_or(false));
        self.put_back_dropped(items);
        for body in left {
            self.leaving_body_contacts(body);
        }
        work.removed.clear();
        work.cells_at = None;
    }

    fn finish_item_moves(&mut self, work: &mut ordered::ItemWork) {
        if let Some(p) = self.player.as_ref()
            && !p.health.dead_or_dying()
            && !self.spectator()
        {
            let area = self.pickup_area(p);
            let (lo, hi) = (area.min_position(), area.max_position());
            let (min, max) = ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
            let feet = [p.position.x, p.position.y, p.position.z];
            let own = self.level.ensure_player_uuid();
            let mut items = self.dropped.lift();
            self.native_player_pickups(&mut items, (min, max), feet, own);
            self.put_back_dropped(items);
        }
        self.spawn_destroyed_contents_observed(
            std::mem::take(&mut work.destroyed),
            std::mem::take(&mut work.gone),
        );
    }
    pub(super) fn spawn_destroyed_contents_observed(
        &mut self,
        contents: Vec<(ItemStack, Vec3)>,
        gone: Vec<(horizon_core::provenance::Destroy, u32, ItemStack)>,
    ) {
        use horizon_core::provenance::{Cause, Destroy, Location};
        let existing_dropped =
            (!gone.is_empty() && self.provenance_on()).then(|| self.provenance_dropped_snapshot());
        self.spawn_destroyed_contents(contents);
        if gone.is_empty() {
            return;
        }
        let Some(existing_dropped) = existing_dropped else {
            return;
        };
        let mut by_reason: [Vec<_>; 5] = Default::default();
        for (reason, id, stack) in gone {
            let bucket = match reason {
                Destroy::Burn => 0,
                Destroy::Damage => 1,
                Destroy::Void => 2,
                Destroy::Despawn => 3,
                Destroy::Explosion => 4,
                _ => continue,
            };
            by_reason[bucket].push((self.provenance_entity_uuid(id), stack));
        }
        for (reason, gone) in [
            Destroy::Burn,
            Destroy::Damage,
            Destroy::Void,
            Destroy::Despawn,
            Destroy::Explosion,
        ]
        .into_iter()
        .zip(by_reason)
        {
            if gone.is_empty() {
                continue;
            }
            // The host's lock is dropped with the snapshot, before the departure is recorded.
            let before = {
                let Some(observer) = self.lan.as_ref().and_then(|lan| lan.hub.provenance_host())
                else {
                    return;
                };
                let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
                let mut view = observer.snapshot(&max);
                for (uuid, mut stack) in gone {
                    view.stack(Location::Entity { uuid, slot: 0 }, &mut stack);
                }
                view.finish()
            };
            self.record_provenance_departure(
                &existing_dropped,
                &before,
                &before,
                Cause::Destroy(reason),
            );
        }
    }

    /// `ItemUtils.onContainerDestroyed`: spilled stacks use their own constructor
    /// motion (0.2 up and ±0.1 sideways), leaving the level random untouched.
    pub(super) fn spawn_destroyed_contents(&mut self, destroyed: Vec<(ItemStack, Vec3)>) {
        for (stack, at) in destroyed {
            self.spawn_item_own(stack, [at.x, at.y, at.z], 0);
        }
    }
    /// `ExperienceOrb.award`: orbs of the largest sizes; each draws the id
    /// `tryMergeToExisting` compares from the level random, then moves with
    /// its own random.
    pub(super) fn spawn_orbs(&mut self, at: [f64; 3], value: u32) {
        self.spawn_orbs_toward(at, [0.0; 3], value);
    }
    /// `ExperienceOrb.awardWithDirection`: `award` whose fresh orbs start
    /// `roughly` that way (`new ExperienceOrb(level, pos, roughly, value)`).
    pub(super) fn spawn_orbs_toward(&mut self, at: [f64; 3], roughly: [f64; 3], mut value: u32) {
        while value > 0 {
            let v = ExperienceOrb::split(value);
            value -= v;
            let merge_id = self.world.random.next_int_bound(40).unwrap_or(0);
            if !self.merge_new_orb(at, v, merge_id) {
                self.add_orb_toward(at, roughly, v);
            }
        }
    }
    /// `ExperienceOrb.tryMergeToExisting`: an orb of the same value within a
    /// 1 block box of `at`, whose id is a multiple of 40 from `merge_id`, takes
    /// the new one as one more in its count (and restarts its age); otherwise
    /// a fresh orb spawns.
    pub(super) fn award_orb(&mut self, at: [f64; 3], value: u32, merge_id: i32) {
        if !self.merge_new_orb(at, value, merge_id) {
            self.add_orb(at, value);
        }
    }
    /// `tryMergeToExisting`: true when an orb took the new one.
    pub(super) fn merge_new_orb(&mut self, at: [f64; 3], value: u32, merge_id: i32) -> bool {
        let centre = Vec3::new(at[0], at[1], at[2]);
        let half = Vec3::new(0.5, 0.5, 0.5);
        let area = Aabb::new(centre.subtract(half), centre.add_vector(half));
        // A server's orbs are its own; a LAN or server guest only shows them.
        if self.remote.is_none() {
            let can_override = mod_api::__private::listened(mod_api::HookId::ExperienceOrbCanMerge);
            let candidates = if self.orbs.len() >= 16 {
                let tick = self.ticks;
                let orbs = &self.orbs;
                self.orb_grid.ensure(tick, orbs);
                let mut near = Vec::new();
                self.orb_grid
                    .collect_near_ordered(area, orbs, |_| true, &mut near);
                Some(near)
            } else {
                None
            };
            let count = candidates.as_ref().map_or(self.orbs.len(), Vec::len);
            for slot in 0..count {
                // Where the grid found it, unless a merge hook has moved it in the list.
                let Some(i) = candidates.as_ref().map_or(Some(slot), |list| {
                    let (at, join) = list[slot];
                    self.orbs.locate_hinted(join, at)
                }) else {
                    continue;
                };
                let o = &self.orbs[i];
                if !o.bounds().intersects(area) {
                    continue;
                }
                let vanilla = o.can_merge(merge_id as u32, value as i32);
                if !vanilla && !can_override {
                    continue;
                }
                let (join, id, count, age) = (o.join, o.id, o.count, o.age);
                let orb_value = o.value;
                if !self.orb_merges(id, orb_value, count, 0, value as i32, 1, vanilla) {
                    self.restore_orb(join, orb_value, count, age);
                    continue;
                }
                let Some(i) = self.orbs.locate_hinted(join, i) else {
                    continue;
                };
                let o = &mut self.orbs[i];
                // A mod's write in the merge hook is the merged orb; else one more in its count.
                if (o.value, o.count) == (orb_value, count) {
                    if count >= crate::orb_limits::MAX_COUNT {
                        continue;
                    }
                    o.count += 1;
                }
                o.age = 0;
                return true;
            }
        }
        false
    }
    /// Puts back what a merge hook may have written to the orb `join`: a refused merge
    /// leaves both orbs as they were.
    fn restore_orb(&mut self, join: crate::join_seq::JoinSeq, value: i32, count: u32, age: i32) {
        if let Some(i) = self.orbs.locate(join) {
            let orb = &mut self.orbs[i];
            (orb.value, orb.count, orb.age) = (value, count, age);
        }
    }
    /// Whether orb `into` takes orb `from` (0: a spawning orb of `from_value`),
    /// given vanilla's `canMerge` answer: the mods may flip it, then cancel the merge.
    pub(super) fn orb_merges(
        &mut self,
        into: u32,
        into_value: i32,
        into_count: u32,
        from: u32,
        from_value: i32,
        from_count: u32,
        vanilla: bool,
    ) -> bool {
        let dimension = self.dim.id();
        let mut can_merge = vanilla;
        self.native_experience_orb_can_merge(
            dimension,
            into,
            from,
            into_value,
            from_value,
            &mut can_merge,
        );
        if !can_merge {
            return false;
        }
        let mut canceled = false;
        self.native_experience_orb_merge(mod_api::__private::ExperienceOrbMergeCall {
            dimension,
            into,
            from,
            into_value,
            into_count,
            from_value,
            from_count,
            canceled: &mut canceled,
        });
        !canceled
    }
    /// `ExperienceOrb.tick`'s scan before movement, once every twenty ticks.
    /// Hooks can change the resident list, so retain join identities, not indices.
    pub(super) fn merge_orb(&mut self, i: usize) {
        if !self.orbs[i].ticks.is_multiple_of(20) {
            return;
        }
        let into = &self.orbs[i];
        let into_join = into.join;
        let area = into.bounds().inflate(Vec3::new(0.5, 0.5, 0.5));
        // A hook can allow an unlike pair, or change the value for later pairs.
        let hooks = mod_api::__private::listened(mod_api::HookId::ExperienceOrbCanMerge)
            || mod_api::__private::listened(mod_api::HookId::ExperienceOrbMerge);
        let candidate = |o: &ExperienceOrb| {
            o.join != into_join
                && (hooks || o.can_merge(into.id, into.value))
                && o.bounds().intersects(area)
        };
        let mut candidates = Vec::new();
        if self.orbs.len() >= 16 {
            let tick = self.ticks;
            let orbs = &self.orbs;
            self.orb_grid.ensure(tick, orbs);
            self.orb_grid
                .collect_near_ordered(area, orbs, candidate, &mut candidates);
        } else {
            for (j, o) in self.orbs.iter().enumerate() {
                if candidate(o) {
                    candidates.push((j, o.join));
                }
            }
        }
        for (j, from_join) in candidates {
            let Some(i) = self.orbs.locate_hinted(into_join, i) else {
                return;
            };
            let Some(j) = self.orbs.locate_hinted(from_join, j) else {
                continue;
            };
            let (a, b) = (&self.orbs[i], &self.orbs[j]);
            let (into, into_value, into_count, into_age) = (a.id, a.value, a.count, a.age);
            let (from, from_value, from_count) = (b.id, b.value, b.count);
            let vanilla = b.can_merge(a.id, a.value);
            if !self.orb_merges(
                into, into_value, into_count, from, from_value, from_count, vanilla,
            ) {
                self.restore_orb(into_join, into_value, into_count, into_age);
                continue;
            }
            let Some(i) = self.orbs.locate_hinted(into_join, i) else {
                return;
            };
            let written = (self.orbs[i].value, self.orbs[i].count) != (into_value, into_count);
            let fresh = self.orbs.locate_hinted(from_join, j).filter(|&j| {
                let (a, b) = (&self.orbs[i], &self.orbs[j]);
                (b.value, b.count) == (from_value, from_count)
                    && b.bounds()
                        .intersects(a.bounds().inflate(Vec3::new(0.5, 0.5, 0.5)))
            });
            // A mod's write in the merge hook is the merged orb; else `into` adds the
            // source's count. A stale source, or a count past what a save holds, refuses
            // the merge and puts a written `into` back.
            let count = if written {
                Some(self.orbs[i].count)
            } else {
                into_count
                    .checked_add(from_count)
                    .filter(|&c| c <= crate::orb_limits::MAX_COUNT)
            };
            let (Some(j), Some(count)) = (fresh, count) else {
                self.restore_orb(into_join, into_value, into_count, into_age);
                continue;
            };
            let age = self.orbs[j].age;
            self.orbs[i].count = count;
            self.orbs[i].age = self.orbs[i].age.min(age);
            let gone = self.orbs.remove(j);
            self.merged_orb_contacts(&gone);
        }
    }
    /// The `applyEffectsFromBlocks` an orb had before it merged away. One that
    /// joined in this pass has not ticked; what an older one reached last tick
    /// is pressed already.
    fn merged_orb_contacts(&mut self, gone: &ExperienceOrb) {
        if !self.entity_joined_this_pass(gone.id) {
            self.leaving_body_contacts(super::block_ticks::BodyContact::of(gone));
        }
    }
    /// `ExperienceOrb.unstuckIfPossible`, which the orb's constructor runs on an
    /// orb whose box is in a block: the free spot nearest its box's centre. An
    /// orb in open air keeps its position.
    pub(super) fn unstuck_orb(&self, at: [f64; 3]) -> [f64; 3] {
        let b = self.res.behaviours();
        let border = self.border_bounds();
        ExperienceOrb::unstuck(Vec3::new(at[0], at[1], at[2]), &border, |p| {
            b.collision_shape(self.world.block(p.x, p.y, p.z))
                .map(|s| s.moved(Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z))))
        })
        .map_or(at, |p| [p.x, p.y, p.z])
    }
    /// `new ExperienceOrb(level, pos, Vec3.ZERO, value)`: yaw and motion from
    /// the orb's own random.
    pub(super) fn add_orb(&mut self, at: [f64; 3], value: u32) {
        self.add_orb_toward(at, [0.0; 3], value);
    }
    /// `new ExperienceOrb(level, pos, roughly, value)`: a random motion that
    /// points against `roughly` is turned round, and the orb starts half its
    /// size (0.25) along `roughly`, unstuck if it collides there.
    pub(super) fn add_orb_toward(&mut self, at: [f64; 3], roughly: [f64; 3], value: u32) {
        let len_sqr = roughly.iter().map(|v| v * v).sum::<f64>();
        // Vec3.normalize: a vector shorter than 1e-5 has no direction.
        let len = len_sqr.sqrt();
        let unit = if len < 1.0e-5 {
            [0.0; 3]
        } else {
            roughly.map(|v| v / len)
        };
        let at = self.unstuck_orb([0, 1, 2].map(|a| at[a] + unit[a] * 0.25));
        let (mut r, uuid) = orb_random();
        let yaw = r.next_float() * 360.0;
        let p = Vec3::new(at[0], at[1], at[2]);
        let mut velocity = Vec3::new(
            (r.next_double() * 0.2 - 0.1) * 2.0,
            r.next_double() * 0.2 * 2.0,
            (r.next_double() * 0.2 - 0.1) * 2.0,
        );
        let dot = roughly[0] * velocity.x + roughly[1] * velocity.y + roughly[2] * velocity.z;
        if len_sqr > 0.0 && dot < 0.0 {
            velocity = Vec3::new(-velocity.x, -velocity.y, -velocity.z);
        }
        self.next_entity += 1;
        self.persist.uuids.insert(self.next_entity, uuid);
        self.orbs.push(ExperienceOrb {
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            rotation: [yaw, 0.0],
            join: Default::default(),
            section_order: 0,
            no_gravity: false,
            id: self.next_entity,
            position: p,
            previous: p,
            velocity,
            // `getExperienceValue` sizes: 1 to 2477.
            value: value as i32,
            age: 0,
            on_ground: false,
            support: Default::default(),
            count: 1,
            ticks: 0,
            health: 5,
            air: 300,
            following: None,
            first_tick: true,
            fire_ticks: 0,
            size_answer: None,
        });
        if self.orb_grid.valid
            && self.orb_grid.tick == self.ticks
            && let Some(orb) = self.orbs.last()
        {
            self.orb_grid.insert(orb, self.orbs.len() - 1);
        }
        // ServerLevel.addFreshEntity.
        self.native_joins_flush(false, 0);
    }
    /// The orbs' tick, but for the movement: that is `run_ordered_ticks`'s,
    /// in join order with the other kinds.
    pub(in crate::game) fn tick_experience(&mut self) {
        if self.xp_delay > 0 {
            self.xp_delay -= 1;
        }
        let spectator = self.spectator();
        let player = self
            .player
            .as_ref()
            .filter(|p| !p.health.dead_or_dying() && !spectator);
        // Player.aiStep: standing, the pickup area is the player's box
        // inflated by (1, 0.5, 1); riding, the union with the vehicle's box
        // inflated by (1, 0, 1).
        let bounds = player.map(|p| self.pickup_area(p));
        let orbs = self.orbs.lift();
        #[cfg(test)]
        crate::game::entity::taken_pass_tests::after_take(self);
        let mut picked_id = None;
        if let Some(area) = bounds {
            let touching: Vec<usize> = touching_orbs(&orbs, area)
                .into_iter()
                .filter(|&i| !self.target_removed(&super::commands::Target::Orb(orbs[i].id)))
                .collect();
            // Player.aiStep draws before ExperienceOrb.playerTouch checks the cooldown.
            if !touching.is_empty()
                && let Some(player) = self.player.as_mut()
                && let Ok(pick) = player.random.next_int_bound(touching.len() as i32)
                && self.xp_delay == 0
            {
                picked_id = Some(orbs[touching[pick as usize]].id);
            }
        }
        self.orbs
            .restore(orbs, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
        if let Some(id) = picked_id {
            self.host_take_orb(id);
        }
    }

    /// `Player.dropEquipment` for the player who died: unless keep_inventory
    /// is on, `destroyVanishingCursedItems`, then `Inventory.dropAll` from
    /// `at` (the eyes less 0.3): slots 0..36, armor feet to head (36..39),
    /// the off hand (40), each thrown in a random direction. `loot`, what their
    /// loot table gave, drops before it. The mods hear the drops
    /// (`native_living_drops`) before they join the level.
    pub(super) fn drop_inventory(
        &mut self,
        at: [f64; 3],
        loot: Vec<(ItemStack, [f64; 3], i32)>,
        dying: &creatures::DyingDrops<'_>,
    ) {
        let mut stacks: Vec<ItemStack> = Vec::new();
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::KEEP_INVENTORY)
        {
            // Quarantine keeps a held stack with its holder through the death, as it refuses
            // the drop key: on the ground it would be anyone's to take, or nobody's.
            {
                let standing = (self.lan.as_ref()).and_then(|host| host.hub.provenance_host());
                let standing = standing.as_deref();
                let mut drop = |slot: &mut Option<ItemStack>| {
                    slot.take_if(|stack| !standing.is_some_and(|standing| standing.holds(stack)))
                };
                stacks.extend(self.inventory.iter_mut().filter_map(&mut drop));
                stacks.extend(self.armor.iter_mut().rev().filter_map(&mut drop));
                stacks.extend(drop(&mut self.offhand));
                stacks.extend(self.equipment.iter_mut().filter_map(&mut drop));
            }
            let enchantments = &world_stations!(self).enchantments;
            stacks.retain(|s| !enchantments.has_component(s, "minecraft:prevent_equipment_drop"));
            self.apply_equipment();
        }
        if let Some(mint) = &dying.mint {
            mint.moves(&stacks);
        }
        let rolled = loot.len();
        let mut drops = loot;
        drops.extend(stacks.into_iter().map(|stack| (stack, at, 0)));
        let mut random = random_source::entity();
        self.drop_death_items(dying, drops, |game, i| {
            (i >= rolled).then(|| {
                let (yaw, pitch) = (game.yaw, game.pitch);
                let motion = horizon_client::entities::drop_motion(&mut random, yaw, pitch, true);
                (motion, 40)
            })
        });
    }

    /// Item entity `i` leaves the level (`Entity.discard`); mods hear it.
    pub(super) fn remove_dropped(&mut self, i: usize) -> ItemEntity {
        self.remove_dropped_for(i, mod_api::LeaveReason::Discarded)
    }

    /// Item entity `i` leaves the level for `reason` (a portal's
    /// `ChangedDimension`, else `Entity.discard`); mods hear it, with its
    /// stack.
    pub(super) fn remove_dropped_for(
        &mut self,
        i: usize,
        reason: mod_api::LeaveReason,
    ) -> ItemEntity {
        let known = self.pass_stamps.as_mut().map(|s| &mut s.dropped);
        let e =
            crate::game::block_entity_ticks::write_in_place(&mut self.dropped, known, |items| {
                items.remove(i)
            });
        self.note_leave(e.id, reason, Some(&e.stack));
        self.native_entity_left(e.id, reason);
        e
    }

    /// Experience orb `i` leaves the level (`Entity.discard`); mods hear it.
    pub(super) fn remove_orb(&mut self, i: usize) -> ExperienceOrb {
        let o = self.orbs.remove(i);
        self.native_entity_left(o.id, mod_api::LeaveReason::Discarded);
        o
    }

    /// The item entity `spawn_item` just added, unless a native mod kept it
    /// out of the level (`native_entity_join_level`). Kept as it was, a path
    /// a native mod can declare; the spawn paths now return the entity id, and
    /// `dropped_item_mut` is the way to reach that entity.
    #[allow(dead_code)]
    pub(super) fn just_spawned_item(&mut self) -> Option<&mut ItemEntity> {
        let id = self.next_entity;
        self.dropped.last_mut().filter(|d| d.id == id)
    }

    /// The dropped item entity `id`, if it is still in the level.
    pub(super) fn dropped_item_mut(&mut self, id: u32) -> Option<&mut ItemEntity> {
        self.dropped.iter_mut().rev().find(|d| d.id == id)
    }

    /// `new ItemEntity(level, x, y, z, stack, dx, dy, dz)`.
    pub(super) fn spawn_item(
        &mut self,
        stack: ItemStack,
        position: [f64; 3],
        velocity: [f64; 3],
        pickup_delay: u32,
    ) -> Option<u32> {
        self.add_item_entity(stack, position, Some(velocity), pickup_delay)
            .map(|(id, _)| id)
    }

    /// `new ItemEntity(level, x, y, z, stack)`: the item leaves with its own
    /// random's motion, which this returns along with its entity id.
    pub(super) fn spawn_item_own(
        &mut self,
        stack: ItemStack,
        position: [f64; 3],
        pickup_delay: u32,
    ) -> Option<(u32, [f64; 3])> {
        self.add_item_entity(stack, position, None, pickup_delay)
    }

    /// The dispenser constructs default motion before replacing it with the throw.
    pub(super) fn spawn_item_thrown(
        &mut self,
        stack: ItemStack,
        position: [f64; 3],
        velocity: [f64; 3],
    ) -> Option<u32> {
        let random = spill::prepare_item_random(None);
        self.add_item_entity_prepared(stack, position, Some(velocity), 0, Some(random))
            .map(|(id, _)| id)
    }

    /// `ItemEntity.makeFakeItem`: `setNeverPickUp` and `age = 5999`, so the item
    /// can't be picked up and is gone on its next tick. `/give` spawns one when
    /// the whole stack fitted, from `Player.createItemStackToDrop`'s motion.
    fn spawn_item_fake(&mut self, stack: ItemStack, position: [f64; 3], velocity: [f64; 3]) {
        // `new ItemEntity(level, x, y, z, stack)` draws its default motion from
        // its own random before `createItemStackToDrop` replaces it; then
        // `makeFakeItem` sets the pickup delay and the age.
        let mut random = spill::prepare_item_random(None);
        random.state.age = 5999;
        self.add_item_entity_prepared(stack, position, Some(velocity), 32767, Some(random));
    }

    /// `GiveCommand` when the whole stack fitted: one item flashes out of the
    /// player's head (`createItemStackToDrop(stack, false, false)` then
    /// `makeFakeItem`), and the pickup sound plays at the player, its pitch
    /// from two draws of the player's random.
    pub(super) fn give_flash(
        &mut self,
        item: &str,
        damage: u32,
        extra: Option<std::sync::Arc<horizon_client::item_data::StackData>>,
        at: [f64; 3],
    ) {
        let eye = self.eye_position().unwrap_or([
            at[0],
            at[1] + self.target_eye_height(super::commands::Target::Player),
            at[2],
        ]);
        // `createItemStackToDrop` draws the spread, and `giveItem` then the
        // sound's pitch, from the player's own random: six draws of one stream,
        // as `throw_from_eyes` does. A `/give` whose target this game does not
        // hold keeps a fresh one rather than losing the draws.
        fn flash_draws(
            r: &mut impl horizon_core::random::RandomSource,
            yaw: f32,
            pitch: f32,
        ) -> ([f64; 3], f32) {
            let velocity = horizon_client::entities::drop_motion(r, yaw, pitch, false);
            let sound = ((r.next_float() - r.next_float()) * 0.7 + 1.0) * 2.0;
            (velocity, sound)
        }
        let (velocity, pitch) = match self.player.as_mut() {
            Some(player) => flash_draws(&mut player.random, self.yaw, self.pitch),
            None => flash_draws(
                &mut horizon_client::random_source::entity(),
                self.yaw,
                self.pitch,
            ),
        };
        let stack = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.into(),
            count: 1,
            damage,
            extra,
        };
        // `new ItemEntity(level, getX(), getEyeY() - 0.3F, getZ(), stack)`.
        let y = eye[1] - f64::from(0.3f32);
        self.spawn_item_fake(stack, [eye[0], y, eye[2]], velocity);
        self.audio
            .play("minecraft:entity.item.pickup", Some(at), 0.2, pitch);
    }

    pub(super) fn add_item_entity(
        &mut self,
        stack: ItemStack,
        position: [f64; 3],
        velocity: Option<[f64; 3]>,
        pickup_delay: u32,
    ) -> Option<(u32, [f64; 3])> {
        self.add_item_entity_prepared(stack, position, velocity, pickup_delay, None)
    }

    /// Block.popResource
    pub(super) fn pop_resource(&mut self, pos: [i32; 3], mut stack: ItemStack) {
        self.pending.attach(self.res.items(), pos, &mut stack);
        // Block.popResource: Mth.nextDouble offsets from the level random; the
        // motion is `new ItemEntity(..)`'s own, from the item's random.
        let p = spill::pop_position(&mut self.world.random, pos);
        // Block.popResource draws its offsets before the private overload checks the gamerule.
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS)
        {
            return;
        }
        self.spawn_item_own(stack, p, 10);
    }

    /// `Containers.dropItemStack`: a crafting remainder leaves from inside the
    /// block, split by the level random, and can be picked up at once. Unlike
    /// `Block.popResource` it has no `block_drops` test.
    pub(super) fn drop_item_stack_containers(&mut self, pos: [i32; 3], stack: ItemStack) {
        let count = stack.count;
        let at = [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])];
        for piece in
            horizon_world::level::removal::drop_item_stack_at(&mut self.world.random, at, count)
        {
            self.spawn_item_thrown(
                ItemStack {
                    count: piece.count,
                    ..stack.clone()
                },
                piece.pos,
                piece.motion,
            );
        }
    }

    /// `Block.popResourceFromFace`: the loot leaves the clicked face with the
    /// face's own motion instead of the item's random one.
    pub(super) fn pop_resource_from_face(
        &mut self,
        pos: [i32; 3],
        face: [i32; 3],
        mut stack: ItemStack,
    ) {
        self.pending.attach(self.res.items(), pos, &mut stack);
        let (p, v) = spill::pop_position_from_face(&mut self.world.random, pos, face);
        // The private overload checks the gamerule after the offsets are drawn.
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS)
        {
            return;
        }
        self.spawn_item(stack, p, v, 10);
    }

    /// Player.drop: thrown from the eyes along the view direction. True when
    /// the selected stack's `on_dropped_by_player` Part kept it in the slot
    /// (`ServerPlayer.drop(boolean)`, as NeoForge asks it).
    pub(in crate::game) fn drop_held(&mut self, all: bool) -> bool {
        if self.eye_position().is_none() {
            return false;
        }
        let spectator = self.spectator();
        if !spectator && self.native_dropped_by_player_event(all) {
            return true;
        }
        let Some(thrown) = horizon_client::items::take_held_drop(
            &mut self.inventory[self.selected],
            all,
            spectator,
        ) else {
            // `ServerPlayer.drop` ends `resetAttackStrengthTicker` whether
            // or not the selected slot held anything to throw.
            if !spectator {
                self.reset_attack_strength();
            }
            return false;
        };
        // Dropping the whole stack the hand is using empties the use's
        // slot: `split` shrinks the aliased stack to nothing, so vanilla's
        // `ServerPlayer.drop` sees `useItem.isEmpty()` and stops the use
        // itself, on that stack, before the entity spawns.
        let stop_stack = self
            .using
            .is_some_and(|(slot, _)| {
                slot == self.selected && self.inventory[self.selected].is_none()
            })
            .then(|| {
                self.use_start
                    .item
                    .clone()
                    .unwrap_or_else(|| thrown.clone())
            });
        if let Some(stack) = &stop_stack {
            self.stop_using_item(stack);
        }
        self.player_drop(thrown);
        // `ServerPlayer.drop` ends `resetAttackStrengthTicker`.
        self.reset_attack_strength();
        false
    }

    /// `Player#dropItem` for a mod's call: the selected stack thrown as the drop key throws it,
    /// through `drop_held`'s checks. True when a stack was thrown; false for a spectator, no
    /// eye position, a stack a part or listener kept, and an empty hand.
    pub(in crate::game) fn drop_selected_stack(&mut self, all: bool) -> bool {
        if self.spectator() || self.eye_position().is_none() {
            return false;
        }
        if self.native_dropped_by_player_event(all) {
            return false;
        }
        let Some(thrown) =
            horizon_client::items::take_held_drop(&mut self.inventory[self.selected], all, false)
        else {
            return false;
        };
        // The throw can still fail after the slot is emptied (a mod vetoed `item_toss`, which
        // `throw_from_eyes` discards, or the entity ids are used up): the stack goes back, so a
        // `false` answer means nothing changed, as `player_drop_stack` keeps its copy for.
        let kept = thrown.clone();
        if self.player_drop(thrown).is_some() {
            return true;
        }
        match &mut self.inventory[self.selected] {
            Some(slot) => slot.count += kept.count,
            slot @ None => *slot = Some(kept),
        }
        false
    }

    /// A guest's drop key. A drop the held item's Part refused sends the
    /// inventory back, undoing the removal the client predicted, and so does a drop that left
    /// the slot other than a plain drop would (a refund after a canceled toss).
    pub(in crate::game) fn guest_drop_held(&mut self, gi: usize, conn: u32, all: bool) {
        // The slot a plain drop leaves. A mod can change it (a canceled toss that asked for its
        // stack back refunds it), and then the guest's prediction is wrong as well.
        let (kept, diverged) = self
            .as_guest(conn, |g| {
                let selected = g.selected;
                let mut predicted = g.inventory[selected].clone();
                horizon_client::items::take_held_drop(&mut predicted, all, g.spectator());
                let kept = g.drop_held(all);
                // A listener may also have moved the selection, which the guest never predicted.
                (
                    kept,
                    g.selected != selected || g.inventory[selected] != predicted,
                )
            })
            .unwrap_or((false, false));
        if let Some(host) = self.lan.as_mut() {
            if kept || diverged {
                host.hub.send_inventory(gi);
            } else {
                host.hub.guests.update(gi, |g| g.told_selected());
            }
        }
    }

    /// `Player.createItemStackToDrop`: an item entity thrown from the eyes
    /// along the view direction. `thrown_from_hand` (`drop(stack, true)`, the
    /// drop key) names the player as the thrower; `drop(stack, false)`, for
    /// what no longer fits in the inventory, does not.
    pub(super) fn throw_from_eyes(
        &mut self,
        thrown: ItemStack,
        eye: [f64; 3],
        randomly: bool,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        let (at, v) = self.throw_path(eye, randomly);
        let uuid = thrown_from_hand.then(|| self.acting_player_uuid());
        // Only `drop(.., false)` tosses ask `item_toss`: a death's scatter (`randomly`) does not.
        let id = if randomly {
            self.spawn_item(thrown, at, v, 40)?
        } else {
            self.toss_item(thrown, at, v, uuid)?
        };
        let item = self.dropped_item_mut(id)?;
        item.thrower = uuid;
        Some(item.id)
    }

    pub(super) fn throw_path(&mut self, eye: [f64; 3], randomly: bool) -> ([f64; 3], [f64; 3]) {
        // `Player.drop` draws the spread from the player's own random. A throw with no player
        // in place (a `/give` remainder whose target this game doesn't hold) keeps a fresh one
        // rather than losing the item.
        let v = match self.player.as_mut() {
            Some(player) => horizon_client::entities::drop_motion(
                &mut player.random,
                self.yaw,
                self.pitch,
                randomly,
            ),
            None => horizon_client::entities::drop_motion(
                &mut random_source::entity(),
                self.yaw,
                self.pitch,
                randomly,
            ),
        };
        ([eye[0], eye[1] - f64::from(0.3f32), eye[2]], v)
    }

    /// `AbstractFurnaceBlockEntity.awardUsedRecipesAndPopExperience`'s first half
    /// (`getRecipesToAwardAndPopExperience`), from `FurnaceResultSlot.checkTakeAchievements`:
    /// the player took from the output of the furnace at `pos`, which pops the experience of
    /// what it made at them and forgets it. Returns the recipes it paid for, which
    /// [`Self::award_furnace_used_recipes`] then awards as the player who took.
    #[must_use]
    pub(super) fn award_furnace_recipes(
        &mut self,
        pos: (i32, i32, i32),
        at: [f64; 3],
    ) -> Vec<String> {
        let used = match self.world.block_entities.get_mut(&pos) {
            Some(BlockEntity::Furnace(f)) => {
                let used = f.recipe_experience(world_recipes!(self));
                f.recipes_used.clear();
                used
            }
            _ => return Vec::new(),
        };
        let mut awarded = Vec::with_capacity(used.len());
        for (id, count, experience) in used {
            let xp = horizon_client::containers::create_experience(
                count,
                experience,
                &mut self.world.random,
            );
            self.spawn_orbs(at, xp);
            awarded.push(id);
        }
        awarded
    }

    /// `AbstractFurnaceBlockEntity.awardUsedRecipesAndPopExperience`'s second half, for the
    /// acting player: `ServerPlayer.awardRecipes` (the recipe book, its toast and
    /// `recipe_unlocked`), then `triggerRecipeCrafted` for each recipe with the furnace's
    /// three items as they are after the take.
    pub(super) fn award_furnace_used_recipes(&mut self, pos: (i32, i32, i32), recipes: &[String]) {
        if recipes.is_empty() {
            return;
        }
        let items = match self.world.block_entities.get(&pos) {
            Some(BlockEntity::Furnace(f)) => f.items.to_vec(),
            _ => return,
        };
        self.award_recipes(recipes);
        for recipe in recipes {
            self.trigger_recipe_crafted("minecraft:recipe_crafted", recipe, &items);
        }
    }
}

#[cfg(test)]
mod destroyed_contents_tests {
    use super::*;
    use crate::game::game_tests::tests::server_game;
    use horizon_client::items::ItemStack;
    use horizon_core::random::RandomSource;

    /// The motion of each spilled stack, in the order the spill made them.
    fn spilled_motions(game: &Game<'_>) -> Vec<[f64; 3]> {
        game.dropped
            .iter()
            .map(|item| [item.velocity.x, item.velocity.y, item.velocity.z])
            .collect()
    }

    /// `ItemUtils.onContainerDestroyed` makes each stack with
    /// `new ItemEntity(level, x, y, z, stack)`, whose motion is 0.2 up and
    /// ±0.1 sideways from the *item's* random (ItemEntity.java:61-66), and
    /// draws nothing from the level's. Every destroyed container funnels here:
    /// lava, fire and cactus in the item's environment tick, an explosion, and
    /// the damage command.
    #[test]
    #[ignore = "daily"]
    fn spilled_stacks_rise_from_their_own_randoms() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let at = Vec3::new(8.5, 70.0, 8.5);
        let stacks = ["minecraft:stone", "minecraft:dirt", "minecraft:glass"]
            .into_iter()
            .map(|id| (ItemStack::new(id, 1), at))
            .collect();
        let mut level = game.world.random.clone();
        game.spawn_destroyed_contents(stacks);
        let motions = spilled_motions(&game);
        assert_eq!(motions.len(), 3);
        for motion in &motions {
            assert_eq!(motion[1], 0.2, "the four-argument constructor rises 0.2");
            assert!((-0.1..0.1).contains(&motion[0]), "{motion:?}");
            assert!((-0.1..0.1).contains(&motion[2]), "{motion:?}");
        }
        // Three stacks, three different sideways motions: each drew its own.
        assert_ne!(motions[0], motions[1]);
        assert_ne!(motions[1], motions[2]);
        assert_ne!(motions[0], motions[2]);
        // The spill leaves the level's random alone.
        assert_eq!(game.world.random.next_double(), level.next_double());
        assert_eq!(game.world.random.next_double(), level.next_double());
    }

    /// `ItemEntity.tick`'s first line: an entity whose stack has gone empty is
    /// discarded before it moves or ages (a save or a mod can leave one).
    #[test]
    #[ignore = "daily"]
    fn an_empty_item_stack_is_discarded_before_it_ticks() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(8.5, 70.0, 8.5),
            )
            .unwrap(),
        );
        game.update_chunk_tickets();
        game.spawn_item_own(ItemStack::new("minecraft:stone", 0), [8.5, 70.0, 8.5], 0);
        game.ticked_entities_through = u32::MAX;
        game.tick_items();
        assert!(
            game.dropped.is_empty(),
            "the empty stack left before its tick"
        );
    }

    /// The damage command is one of those callers: killing a shulker box item
    /// spills its contents with the same upward motion.
    #[test]
    #[ignore = "daily"]
    fn a_damaged_shulker_box_spills_its_stacks_upward() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let feet = Vec3::new(8.5, 70.0, 8.5);
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, feet).unwrap());
        game.update_chunk_tickets();
        let boxed = horizon_client::item_data::parse_stack(
            r#"{id:"minecraft:shulker_box",count:1,components:{"minecraft:container":[
                {slot:0,item:{id:"minecraft:stone",count:2}},
                {slot:4,item:{id:"minecraft:dirt",count:1}},
                {slot:8,item:{id:"minecraft:glass",count:3}}]}}"#,
        )
        .unwrap()
        .unwrap();
        game.spawn_item(boxed, [8.5, 70.0, 8.5], [0.0; 3], 0);
        assert_eq!(game.dropped.len(), 1);
        assert!(game.run_command("damage @e[type=minecraft:item,limit=1] 100 minecraft:generic"));
        let mut spilled: Vec<_> = game
            .dropped
            .iter()
            .map(|item| (item.stack.item.to_string(), item.stack.count))
            .collect();
        spilled.sort();
        assert_eq!(
            spilled,
            [
                ("minecraft:dirt".to_owned(), 1),
                ("minecraft:glass".to_owned(), 3),
                ("minecraft:stone".to_owned(), 2)
            ]
        );
        for item in &game.dropped {
            assert_eq!(item.velocity.y, 0.2, "{item:?}");
        }
    }
}

#[cfg(test)]
mod escape_tests {
    use crate::game::game_tests::tests::server_game;
    use horizon_client::items::ItemStack;
    use horizon_core::random::RandomSource;

    /// `Entity.moveTowardsClosestSpace` uses the item's own random, never the
    /// level's random. Seeded Java values pin vanilla's float arithmetic (#13043).
    #[test]
    #[ignore = "daily"]
    fn an_item_escapes_a_block_at_its_own_randoms_speed() {
        let mut game_resources = None;
        let mut game = server_game(&mut game_resources);
        let feet = horizon_core::geometry::Vec3::new(8.5, 70.0, 8.5);
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, feet).unwrap());
        super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
            &mut game,
            horizon_core::position::ChunkPos::new(0, 0),
        );
        game.update_chunk_tickets();
        assert!(game.entity_ticking_area()(8, 8));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(8, 64, 8, stone).unwrap();
        let stack = ItemStack::new("minecraft:stone", 2);
        game.spawn_item(stack, [8.5, 64.4, 8.5], [0.0, 0.0, 0.0], 10);
        let item = game.dropped.last_mut().unwrap();
        item.random =
            horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(12345));
        let mut level = game.world.random.clone();
        game.ticked_entities_through = u32::MAX;
        game.tick_items();
        let item = game.dropped.last().unwrap();
        // Up is the nearest open side. Independent Java Random(12345):
        // nextFloat()*0.2F+0.1F, widened before multiplying by widened 0.98F.
        assert_eq!(item.velocity.y, f64::from_bits(0x3fc5_9ef4_570f_5500));
        assert_eq!(item.random.clone().next_float().to_bits(), 0x3f03_61b3);
        assert_eq!(game.world.random.next_float(), level.next_float());
    }
}

#[cfg(test)]
#[path = "tests/death_drop_position_tests.rs"]
mod death_drop_position_tests;
#[cfg(test)]
#[path = "tests/give_fake_item_tests.rs"]
mod give_fake_item_tests;
#[cfg(test)]
#[path = "tests/item_cactus_damage_tests.rs"]
mod item_cactus_damage_tests;
#[cfg(test)]
#[path = "tests/item_despawn_tests.rs"]
mod item_despawn_tests;
#[cfg(test)]
#[path = "tests/item_rain_fire_tests.rs"]
mod item_rain_fire_tests;
#[cfg(test)]
#[path = "tests/thrown_items_tests.rs"]
mod thrown_items_tests;

#[cfg(test)]
mod bob_tests {
    use horizon_core::geometry::Vec3;
    use horizon_core::random::RandomSource;

    /// The bob a client gives the item with entity id `id` at `at`.
    fn bob(id: u32, at: Vec3, still: bool) -> f32 {
        let mut random = horizon_client::mobs::entity_random(id, at);
        super::bob_offset(at, random.next_float(), still)
    }

    /// Under `HORIZON_STILL` the item's position decides its bob, not the id the server gave
    /// it; without it the bob is the id-seeded random's own draw.
    #[test]
    fn a_still_items_bob_comes_from_its_position() {
        let at = Vec3::new(0.5, 64.0, 2.5);
        assert_eq!(bob(17, at, true), bob(22, at, true));
        for id in [17, 22] {
            let mut random = horizon_client::mobs::entity_random(id, at);
            let vanilla = random.next_float() * std::f32::consts::PI * 2.0;
            assert_eq!(bob(id, at, false), vanilla);
        }
        assert_ne!(bob(17, at, false), bob(22, at, false));
    }
}

#[cfg(test)]
mod orb_pickup_tests {
    use crate::game::game_tests::tests::server_game;
    use crate::motion::PlayerMotion;
    use horizon_client::entities::ExperienceOrb;
    use horizon_core::{geometry::Vec3, random::RandomSource};
    use horizon_mod_runtime::attachments::{
        AttachmentType, Attachments, Holder, index::AttachmentIndex,
    };
    use std::sync::{Arc, Mutex};

    #[test]
    #[ignore = "daily"]
    fn a_player_picks_a_random_orb_not_the_first() {
        static VALUE: AttachmentType<i32> = AttachmentType {
            namespace: "test",
            name: "orb_pickup",
            default: || 0,
            codec: None,
            copy_on_death: false,
            sync: false,
        };

        let mut resources = None;
        let mut game = server_game(&mut resources);
        let at = Vec3::new(16.5, 64.0, 2.5);
        let mut player = PlayerMotion::new(game.motion, at).unwrap();
        player.random.set_seed(0);
        game.player = Some(player);
        game.tick_experience(); // Empty lists consume no draw.
        let mut picked =
            ExperienceOrb::new(12, Vec3::new(15.75, 64.0, 2.5), Vec3::new(0.5, 0.0, 0.0), 7);
        picked.no_gravity = true;
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let mut attachments = Attachments::default();
        VALUE.set(&mut attachments, Holder::Level, 1).unwrap();
        picked
            .attachment_lifetime
            .bind(&mut attachments, &index, picked.id);
        let key = ("test".into(), "orb_pickup".into());
        assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
        game.orbs.push(picked);
        let mut waiting = ExperienceOrb::new(11, at, Vec3::ZERO, 1);
        waiting.no_gravity = true;
        game.orbs.push(waiting);

        // Orb 12 joined first and now enters the section where orb 11 already waits.
        game.load_ticking_neighbourhood(1, 0);
        game.tickets.update(None);
        game.begin_ordered_ticks();
        game.run_ordered_ticks(horizon_client::join_seq::JoinSeq::MAX, false)
            .unwrap();
        assert!(game.orbs[0].position.x >= 16.0);

        // Seed 0 selects the newly arrived orb at index 1. The cooldown tick
        // and the last pickup each consume a nextInt(1) draw.
        for (total, remaining) in [(7, 1), (7, 1), (8, 0)] {
            game.tick_experience();
            assert_eq!(game.experience.total, total);
            assert_eq!(game.orbs.len(), remaining);
            assert!(index.lock().unwrap().snapshot(&key).is_empty());
        }
        assert_eq!(game.pickups.made().get("orb"), Some(&2));
        assert_eq!(
            game.player.as_mut().unwrap().random.next_int(),
            -1_690_734_402
        );
    }
}

#[cfg(test)]
mod pickup_area_tests {
    use crate::game::game_tests::tests::server_game;
    use horizon_core::geometry::Vec3;

    /// `Player.aiStep`: riding, an item beside the mount is inside the pickup
    /// area (the union with the vehicle's box, inflated by (1, 0, 1)); standing,
    /// the same spot is outside the player's box inflated by (1, 0.5, 1).
    #[test]
    #[ignore = "daily"]
    fn an_item_beside_the_mount_is_in_reach_only_while_riding() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let feet = Vec3::new(8.5, 70.0, 8.5);
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, feet).unwrap());
        assert!(game.run_command("summon horse 8.5 70 8.5 {NoAI:1b,Silent:1b}"));
        let horse = game
            .mobs
            .iter()
            .find(|m| &*m.kind.id == "minecraft:horse")
            .unwrap()
            .id;
        // The horse is 1.3965 wide, so its box starts at x 7.80: riding reaches
        // x 6.80, standing (the player is 0.6 wide) only x 7.2.
        let beside = Vec3::new(7.0, 70.5, 8.5);
        let player = game.player.clone().unwrap();
        assert!(!game.pickup_area(&player).contains(beside));
        game.riding = Some(horse);
        assert!(game.pickup_area(&player).contains(beside));
    }
}

#[cfg(test)]
mod saved_health_tests {
    use horizon_client::items::ItemStack;

    /// `ItemEntity.tick` discards nothing over a loaded `Health` of 0; a burn does.
    #[test]
    #[ignore = "daily"]
    fn a_dropped_item_saved_without_health_stays_until_burnt() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world = horizon_client::world::World::new(game.res.facts().air, 1);
            let column = std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0));
            game.world.chunks.insert((0, 0), column);
            let book = ItemStack::new("minecraft:written_book", 1);
            game.spawn_item(book, [8.5, 64.0, 8.5], [0.0; 3], 10);
            game.dropped[0].health = 0;
            game.ticked_entities_through = game.next_entity;
            for _ in 0..3 {
                game.tick_items();
            }
            assert_eq!(game.dropped.len(), 1);
            game.dropped[0].fire_ticks = 20;
            game.tick_items();
            assert!(game.dropped.is_empty());
        });
    }
}
