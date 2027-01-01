// Hopper and hopper-minecart ticking, pushing, pulling, and item entity capture.

impl Game<'_> {
    /// `HopperBlockEntity.pushItemsTick` of the hopper at `pos`, if its block
    /// is still a hopper (`BlockEntityType.isValid`).
    pub(super) fn tick_hopper(&mut self, pos: Pos) {
        let time = self.world.game_time;
        // Every hopper keeps its cooldown and the tick it last ticked
        // (`HopperBlockEntity.tickedGameTime`), idle ones too: a hopper that
        // receives an item reads it for its cooldown (8, or 7 once it ticked).
        let state = self
            .block_activity
            .hoppers
            .entry(self.world.block_entities.stored(pos))
            .or_default();
        state.cooldown = state.cooldown.wrapping_sub(1);
        state.ticked = time;
        if state.cooldown > 0 {
            return;
        }
        state.cooldown = 0;
        // Most ticks only advance the cooldown: the block is checked when the
        // hopper is about to move, not on every tick it waits.
        let state = self.world.block(pos.0, pos.1, pos.2);
        if horizon_client::block_entity_types::factory_block(&self.res.facts().get(state).name)
            != "minecraft:hopper"
        {
            self.block_activity
                .hoppers
                .remove(&self.world.block_entities.stored(pos));
            return;
        }
        self.hopper_try_move_items_with_state(pos, state);
        self.sleep_idle_hopper(pos, state);
    }
    /// Puts the hopper at `pos` to sleep when nothing it can reach could change
    /// without waking it: it is switched off by redstone (`state_changed` wakes
    /// it), or it is empty and has no container (block, minecart or boat) above
    /// to take from. Items that land in its suck area wake it
    /// (`wake_hoppers_near_items`), and so does a change to the block above or
    /// to the container there (`BlockEntities::wake_below`, `container_changed`).
    /// A minecart or boat reaching it wakes it too (`wake_hoppers_near_vehicles`).
    /// It stays awake while a mod answers for entity containers, has a
    /// `prepare_hopper_transfer` subscriber, or has a hopper beside or above it;
    /// a hopper placed there later wakes it (`BlockEntities::wake_neighbours`).
    fn sleep_idle_hopper(&mut self, pos: Pos, state: BlockStateId) {
        if self.block_activity.hoppers
            .get(&self.world.block_entities.stored(pos))
            .is_some_and(|h| h.cooldown > 0)
            // `prepare_hopper_transfer` runs for every attempt of an enabled
            // hopper, empty ones too: a subscriber keeps its hoppers awake.
            || mod_api::__private::listened(mod_api::HookId::PrepareHopperTransfer)
        {
            return;
        }
        let above = (pos.0, pos.1 + 1, pos.2);
        let c = self.containers();
        let facts = self.res.facts();
        // A hopper feeding this one from the side or from above reads when this
        // one ticked (`tickedGameTime`), disabled or not: keep it ticking.
        let hopper_beside = [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)]
            .iter()
            .any(|(dx, dy, dz)| {
                horizon_client::block_entity_types::factory_block(
                    &facts
                        .get(self.world.block(pos.0 + dx, pos.1 + dy, pos.2 + dz))
                        .name,
                ) == "minecraft:hopper"
            });
        let enabled = c.prop(state, "enabled") != Some("false");
        let busy = enabled
            && match c.view(pos, false) {
                None => true,
                Some(view) => {
                    !c.is_empty(&view)
                        || mod_api::has_entity_providers(&ENTITY_AUTOMATION)
                        || c.hopper_insertion_view(above).is_some()
                        || !self
                            .container_entities_at([
                                f64::from(above.0) + 0.5,
                                f64::from(above.1) + 0.5,
                                f64::from(above.2) + 0.5,
                            ])
                            .is_empty()
                }
            };
        if hopper_beside || busy {
            return;
        }
        if enabled && self.item_part_at(above, Direction::Down).is_some() {
            return;
        }
        self.world.block_entities.sleep(pos);
    }
    /// Wakes the sleeping hoppers whose suck area (`Hopper.SUCK_AABB`) a dropped
    /// item's box reaches, before the pickups, again before the hoppers tick, and
    /// after a block entity's tick that added or moved an item.
    pub(super) fn wake_hoppers_near_items(&mut self) {
        let entities = &mut self.world.block_entities;
        if entities.any_asleep() {
            for item in &self.dropped {
                Self::wake_hoppers_reaching(entities, item.bounds());
            }
        }
    }
    /// Wakes the sleeping hoppers a minecart or boat could be taken from: those
    /// whose container cell above, or suck area, the vehicle's box reaches.
    /// Runs before the block entities tick, and again after one that added or
    /// moved a vehicle (a spawner, a mod's).
    pub(super) fn wake_hoppers_near_vehicles(&mut self) {
        let entities = &mut self.world.block_entities;
        if entities.any_asleep() {
            let carts = self.carts.iter().map(|c| c.bounds());
            for b in carts.chain(self.boats.iter().map(|b| b.bounds())) {
                Self::wake_hoppers_reaching(entities, b);
            }
        }
    }
    /// Wakes the block entities (hoppers) whose block or the two above it meet `b`.
    fn wake_hoppers_reaching(
        entities: &mut horizon_client::block_entities::BlockEntities,
        b: horizon_core::geometry::Aabb,
    ) {
        let (lo, hi) = (b.min_position(), b.max_position());
        for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
            for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                for y in lo.y.floor() as i32 - 1..=hi.y.floor() as i32 {
                    entities.wake(&(x, y, z));
                }
            }
        }
    }
    /// Drops the cooldowns of hoppers whose block entity is gone.
    pub(super) fn forget_gone_hoppers(&mut self) {
        let entities = &self.world.block_entities;
        self.block_activity.hoppers.retain(|p, _| {
            matches!(entities.get(p), Some(BlockEntity::Chest(items)) if items.len() == HOPPER_SLOTS)
        });
    }
    /// `HopperBlockEntity.tryMoveItems` with `suckInItems`.
    pub(super) fn hopper_try_move_items(&mut self, pos: Pos) {
        let state = self.world.block(pos.0, pos.1, pos.2);
        self.hopper_try_move_items_with_state(pos, state);
    }
    fn hopper_try_move_items_with_state(&mut self, pos: Pos, state: BlockStateId) {
        let c = self.containers();
        let enabled = c.prop(state, "enabled") != Some("false");
        let Some(view) = c.view(pos, false) else {
            return;
        };
        if self
            .block_activity
            .hoppers
            .get(&self.world.block_entities.stored(pos))
            .is_some_and(|h| h.cooldown > 0)
            || !enabled
        {
            return;
        }
        self.native_prepare_hopper_transfer([pos.0, pos.1, pos.2]);
        self.unpack_loot(super::container_loot::LootTarget::Block(pos), None);
        let c = self.containers();
        let mut changed = false;
        if !c.is_empty(&view) {
            changed = self.hopper_eject(pos, &view);
        }
        if !self.hopper_is_stacked(&view) {
            changed |= self.hopper_suck(pos, &view);
        }
        if changed {
            self.block_activity
                .hoppers
                .entry(self.world.block_entities.stored(pos))
                .or_default()
                .cooldown = 8;
            self.container_changed(pos);
        }
    }
    /// `HopperBlockEntity.entityInside` for the item entities that moved this
    /// tick or ran their tick (`item_ticks`, from `tick_items`, with each
    /// one's original displacement when it moved): an item whose box meets
    /// `Hopper.SUCK_AABB` runs `tryMoveItems` with that item as the pickup, in
    /// the entity phase, before the hopper's own tick counts its cooldown down.
    pub(super) fn hoppers_catch_items(&mut self, item_ticks: &FxHashMap<u32, Option<Vec3>>) {
        self.wake_hoppers_near_items();
        let mut i = 0;
        while i < self.dropped.len() {
            let item = &self.dropped[i];
            // `ItemEntity.tick` moves 1 of 4 ticks while resting. A resting
            // item that ran its tick without moving is still inside the
            // hopper: the parity fuzzer's rows show vanilla catching it then
            // too (the hopper that unlocks under it reads 7 after the tick,
            // not the 8 of a block-tick pickup). An item that didn't tick (a
            // chunk that doesn't tick entities, one that joined during the
            // entity pass, a tick a mod canceled) is left to the block tick,
            // whichever of the four ticks its count stopped on.
            let moved = item.position != item.previous;
            if item.stack.count == 0
                || !(moved || item_ticks.contains_key(&item.id))
                || !self.in_item_phase(item)
            {
                i += 1;
                continue;
            }
            let bounds = item.bounds();
            let movement = MovementRecord {
                from: item.previous,
                to: item.position,
                original: item_ticks.get(&item.id).copied().flatten(),
            };
            let epsilon = f64::from(1.0e-5_f32);
            let deflation = Vec3::new(epsilon, epsilon, epsilon);
            // Axis segments and the final-box retry share the visited hoppers.
            let mut tried = Vec::new();
            let mut visit = |pos: BlockPos| {
                // Hopper.SUCK_AABB is tested against the item's actual box,
                // while the block visitor uses the deflated movement box. The
                // box test comes first: it is the cheap one, and it fails for
                // every item resting on a plain floor.
                let suction = Aabb::new(Vec3::new(0.0, 11.0 / 16.0, 0.0), Vec3::new(1.0, 2.0, 1.0))
                    .move_by(Vec3::from_block(pos));
                if !bounds.intersects(suction) || tried.contains(&pos) {
                    return true;
                }
                let state = self.world.block(pos.x, pos.y, pos.z);
                if horizon_client::block_entity_types::factory_block(
                    &self.res.facts().get(state).name,
                ) == "minecraft:hopper"
                {
                    tried.push(pos);
                    return !self.hopper_take_item((pos.x, pos.y, pos.z), i);
                }
                true
            };
            let still_dropped = sweep_movement_segments(movement, |from, to, budget| {
                let segment_box = bounds.move_by(to.subtract(movement.to)).deflate(deflation);
                let mut iterations = 0;
                let mut taken = false;
                let _ = sweep_intersected_blocks(from, to, segment_box, 1_000_000, |pos, step| {
                    if step >= budget {
                        return false;
                    }
                    iterations = step;
                    taken = !visit(pos);
                    !taken
                });
                if taken { Err(()) } else { Ok(iterations + 1) }
            })
            .is_ok();
            if still_dropped {
                i += 1;
            }
        }
    }
    /// `tryMoveItems(…, () -> addItem(hopper, itemEntity))`; true when the
    /// item entity was taken whole.
    fn hopper_take_item(&mut self, pos: Pos, i: usize) -> bool {
        if self
            .block_activity
            .hoppers
            .get(&self.world.block_entities.stored(pos))
            .is_some_and(|h| h.cooldown > 0)
        {
            return false;
        }
        let state = self.world.block(pos.0, pos.1, pos.2);
        let c = self.containers();
        if c.prop(state, "enabled") == Some("false") {
            return false;
        }
        let Some(view) = c.view(pos, false) else {
            return false;
        };
        self.unpack_loot(super::container_loot::LootTarget::Block(pos), None);
        let c = self.containers();
        let mut changed = false;
        if !c.is_empty(&view) {
            changed = self.hopper_eject(pos, &view);
        }
        let mut taken = false;
        if !self.hopper_is_stacked(&view) && !self.quarantine_holds(&self.dropped[i].stack) {
            let stack = self.dropped[i].stack.clone();
            let allowed = self.with_level(|_, level, _| {
                level.allow_hopper_pickup_item(
                    BlockPos::new(pos.0, pos.1, pos.2),
                    &stack.item,
                    stack.count,
                )
            });
            match allowed
                .then(|| self.add_item(None, &view, stack, None))
                .flatten()
            {
                None if !allowed => {}
                None => {
                    self.remove_dropped(i);
                    taken = true;
                    changed = true;
                }
                Some(rest) => self.dropped[i].stack = rest,
            }
        }
        if changed {
            self.block_activity
                .hoppers
                .entry(self.world.block_entities.stored(pos))
                .or_default()
                .cooldown = 8;
            self.container_changed(pos);
        }
        taken
    }
    /// A mod's item handler through `side`. Vanilla containers and container providers keep
    /// their direct automation path even when a capability overrides their public storage.
    pub(super) fn item_part_at(
        &mut self,
        pos: Pos,
        side: Direction,
    ) -> Option<Capability<dyn ResourceHandler<ItemResource>>> {
        let at = BlockSide {
            level: self.native_level_here()?,
            pos: [pos.0, pos.1, pos.2],
            side: Some(side),
        };
        let providers = mod_api::block_providers(&mod_api::ITEMS, self, at)?;
        if self.vanilla_automation_container(pos) {
            return None;
        }
        let game = self.container_size(at).is_some();
        providers.ask(self, game)
    }
    /// Offers `stack` to a capability part and, in the same transaction, `take`s what it took
    /// from where it came, after the part's own writes, so a part handing it on back into the
    /// source loses nothing: how many went. A part taking none, a part answering more than it
    /// was offered (a mod bug) and a failed `take` undo the move (none went).
    pub(super) fn put_into_part(
        &mut self,
        part: &Capability<dyn ResourceHandler<ItemResource>>,
        at: [i32; 3],
        stack: &ItemStack,
        take: impl FnOnce(&mut Self, u32) -> Option<()>,
    ) -> u32 {
        use super::api_values::TryIntoApi;
        let Ok(snapshot) = stack.try_into_api() else {
            return 0;
        };
        let resource = ItemResource::of(&snapshot);
        mod_api::run_transaction(self, |game, tx| {
            let host: &mut dyn mod_api::ServerHost = game;
            let went = part.insert_any(host, tx, &resource, stack.count);
            match part.checked(went, stack.count, &at) {
                Some(0) | None => Err(()),
                Some(went) => take(game, went).map(|()| went).ok_or(()),
            }
        })
        .unwrap_or(0)
    }
    /// `InventoryMoveItemEvent` for `item` going from `source` to `destination`, where one end
    /// is a capability part: whether a mod canceled the move.
    fn part_move_canceled(&mut self, source: [i32; 3], destination: [i32; 3], item: &str) -> bool {
        let mut cancel = false;
        self.native_inventory_move_item(source, destination, item, &mut cancel);
        cancel
    }
    /// `HopperBlockEntity.ejectItems`: one root attempt across source slots, restoring each
    /// refused slot directly. Only the caller's final cooldown mark changes the hopper.
    fn eject_into_part(
        &mut self,
        hopper: &View,
        part: &Capability<dyn ResourceHandler<ItemResource>>,
        at: [i32; 3],
    ) -> bool {
        if (0..part.size(self)).all(|slot| {
            part.resource(self, slot).is_some_and(|resource| {
                part.amount(self, slot) >= part.capacity(self, slot, &resource)
            })
        }) {
            return false;
        }
        let from = self.container_world_pos(hopper);
        mod_api::run_transaction(self, |game, tx| {
            use super::api_values::TryIntoApi;
            for slot in 0..hopper.len() {
                let Some(original) = game.containers().get(hopper, slot).cloned() else {
                    continue;
                };
                let Ok(snapshot) = original.try_into_api() else {
                    continue;
                };
                let resource = ItemResource::of(&snapshot);
                let item = mod_api::__private::item_key_id(snapshot.item()).unwrap();
                if game.part_move_canceled(from, at, item) {
                    continue;
                }
                let (source, index) = hopper.locate(slot).ok_or(())?;
                game.journal_block_entity_slot(source, index);
                if game.take_one(hopper, slot).is_none() {
                    continue;
                }
                let went = part.insert_any(game, tx, &resource, 1);
                let accepted = part.checked(went, 1, &at);
                if accepted == Some(1) {
                    return Ok(());
                }
                *game.slot_mut_at(hopper, slot).ok_or(())? = Some(original);
                accepted.ok_or(())?;
            }
            Err(())
        })
        .is_ok()
    }
    /// `HopperBlockEntity.suckInItems`: extract before choosing the first receptive hopper
    /// slot. Each nonempty storage index gets its own commit or abort.
    fn suck_from_part(
        &mut self,
        part: &Capability<dyn ResourceHandler<ItemResource>>,
        at: [i32; 3],
        hopper: &View,
    ) -> bool {
        if self.hopper_is_stacked(hopper) {
            return false;
        }
        let into = self.container_world_pos(hopper);
        for slot in 0..part.size(self) {
            let Some(resource) = part.resource(self, slot) else {
                continue;
            };
            use super::api_values::TryIntoEngine;
            let Ok(one) = resource.as_stack().try_into_engine(self.items()) else {
                continue;
            };
            if part.amount(self, slot) == 0 || self.part_move_canceled(at, into, &one.item) {
                continue;
            }
            let moved = mod_api::run_transaction(self, |game, tx| {
                let host: &mut dyn mod_api::ServerHost = game;
                let came = part.extract(host, tx, slot, &resource, 1);
                if part.checked(came, 1, &at) != Some(1) {
                    return Err(());
                }
                let target = (0..hopper.len())
                    .find(|&slot| game.containers().fits(hopper, slot, &one) > 0)
                    .ok_or(())?;
                let (pos, slot) = hopper.locate(target).ok_or(())?;
                game.journal_block_entity_slot(pos, slot);
                game.try_move_in_item(None, hopper, one, target)
                    .map_or(Ok(()), |_| Err(()))
            });
            if moved.is_ok() {
                return true;
            }
        }
        false
    }
    /// `HopperBlockEntity.ejectItems`: into the block container in front, else
    /// a container entity there (`getContainerAt`). A capability part in front takes the
    /// container's place.
    fn hopper_eject(&mut self, pos: Pos, hopper: &View) -> bool {
        let state = self.world.block(pos.0, pos.1, pos.2);
        let Some(facing) = self
            .containers()
            .prop(state, "facing")
            .and_then(dir_from_name)
        else {
            return false;
        };
        let front = offset(pos, facing);
        let face = facing.opposite();
        if let Some(part) = self.item_part_at(front, face) {
            let at = [front.0, front.1, front.2];
            self.native_hopper_inventory_search([pos.0, pos.1, pos.2], Some(at), None);
            return self.eject_into_part(hopper, &part, at);
        }
        if let Some(target) = self.containers().hopper_insertion_view(front) {
            self.native_hopper_inventory_search(
                [pos.0, pos.1, pos.2],
                Some([front.0, front.1, front.2]),
                None,
            );
            return self.eject_into(pos, hopper, &target, face);
        }
        let Some(found) = self.automation_entity_at(
            [
                f64::from(front.0) + 0.5,
                f64::from(front.1) + 0.5,
                f64::from(front.2) + 0.5,
            ],
            face,
        ) else {
            return false;
        };
        match found {
            AutomationEntity::Container(id) => {
                self.native_hopper_inventory_search([pos.0, pos.1, pos.2], None, Some(id));
                self.with_entity_container(id, |g, target| g.eject_into(pos, hopper, target, face))
                    .unwrap_or(false)
            }
            AutomationEntity::Part(entity, part) => {
                self.native_hopper_inventory_search([pos.0, pos.1, pos.2], None, Some(entity.id()));
                self.eject_into_part(hopper, &part, [front.0, front.1, front.2])
            }
        }
    }
    /// Where a container is in the world for the mods: its block, or the block a chest
    /// boat or minecart is in (its view sits under a placeholder key).
    fn container_world_pos(&self, view: &View) -> [i32; 3] {
        let (x, y, z) = view.parts[0].0;
        if x == i32::MAX - 15 && y == super::minecarts::CART_KEY_Y {
            let id = z as u32;
            let at = self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.position)
                .or_else(|| self.boats.iter().find(|b| b.id == id).map(|b| b.position));
            if let Some(p) = at {
                return [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32];
            }
        }
        [x, y, z]
    }
    /// `InventoryMoveItemEvent` for the item in `slot` of `holder` going from `source` to
    /// `destination`: whether a mod canceled the move. Nothing is looked up with no mod loaded.
    fn hopper_move_canceled(
        &self,
        holder: &View,
        slot: usize,
        source: &View,
        destination: &View,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::InventoryMoveItem) {
            return false;
        }
        let containers = self.containers();
        let Some(stack) = containers.get(holder, slot) else {
            return false;
        };
        let mut cancel = false;
        self.native_inventory_move_item(
            self.container_world_pos(source),
            self.container_world_pos(destination),
            &stack.item,
            &mut cancel,
        );
        cancel
    }
    /// The rest of `HopperBlockEntity.ejectItems`: one item into `target`.
    fn eject_into(&mut self, pos: Pos, hopper: &View, target: &View, face: Direction) -> bool {
        self.unpack_inventory_slot(hopper, 0);
        if self.inventory_is_full(target, face) {
            return false;
        }
        for slot in 0..hopper.len() {
            if self.hopper_move_canceled(hopper, slot, hopper, target) {
                continue;
            }
            let Some(one) = self.take_one(hopper, slot) else {
                continue;
            };
            match self.add_item(Some(pos), target, one, Some(face)) {
                None => {
                    self.view_changed(target);
                    return true;
                }
                Some(rest) => self.put_back(hopper, slot, rest),
            }
        }
        false
    }
    /// `HopperBlockEntity.suckInItems`: from the container above, or item entities.
    fn hopper_suck(&mut self, pos: Pos, hopper: &View) -> bool {
        let above = (pos.0, pos.1 + 1, pos.2);
        let at = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1) + 1.5,
            f64::from(pos.2) + 0.5,
        ];
        if let Some(took) = self.suck_from_container(above, at, hopper) {
            return took;
        }
        let above_state = self.world.block(above.0, above.1, above.2);
        let blocked = self.res.facts().get(above_state).full_collision
            && !self
                .res
                .behaviours()
                .tag("minecraft:does_not_block_hoppers")
                .is_some_and(|t| t.contains(self.res.behaviours().block(above_state)));
        if blocked {
            return false;
        }
        if self.dropped.is_empty() {
            return false;
        }
        // Hopper.SUCK_AABB: the hopper bowl and the block above.
        let (min, max) = (
            [
                f64::from(pos.0),
                f64::from(pos.1) + 11.0 / 16.0,
                f64::from(pos.2),
            ],
            [
                f64::from(pos.0) + 1.0,
                f64::from(pos.1) + 2.0,
                f64::from(pos.2) + 1.0,
            ],
        );
        if let Some(columns) = self.item_columns.as_mut()
            && !columns.may_reach(&self.dropped, pos.0, pos.2)
        {
            return false;
        }
        self.suck_item_entities(Some(pos), hopper, min, max)
    }
    /// The container half of `HopperBlockEntity.suckInItems`: one item from the
    /// container at `above`, through its bottom face; with no block container
    /// there, from a container entity whose box meets the one around `at`
    /// (`getSourceContainerOrHandler`). `None` when there is no container. A capability part
    /// above takes the container's place.
    fn suck_from_container(&mut self, above: Pos, at: [f64; 3], hopper: &View) -> Option<bool> {
        let (x, y, z) = hopper.parts[0].0;
        if let Some(part) = self.item_part_at(above, Direction::Down) {
            let above = [above.0, above.1, above.2];
            self.native_hopper_inventory_search([x, y, z], Some(above), None);
            return Some(self.suck_from_part(&part, above, hopper));
        }
        let c = self.containers();
        let Some(source) = c.hopper_insertion_view(above) else {
            let found = self.automation_entity_at(at, Direction::Down)?;
            return match found {
                AutomationEntity::Container(id) => {
                    self.native_hopper_inventory_search([x, y, z], None, Some(id));
                    self.with_entity_container(id, |g, source| {
                        let before = g.provenance_slots(&[source, hopper]);
                        let took = g.suck_from_slots(None, source, hopper);
                        if took {
                            g.record_provenance_take_from_vehicle(&before, source, hopper);
                        }
                        took
                    })
                }
                AutomationEntity::Part(entity, part) => {
                    self.native_hopper_inventory_search([x, y, z], None, Some(entity.id()));
                    Some(self.suck_from_part(&part, [above.0, above.1, above.2], hopper))
                }
            };
        };
        self.native_hopper_inventory_search([x, y, z], Some([above.0, above.1, above.2]), None);
        if let Kind::Composter(level) = source.kind {
            if level != 8 {
                return Some(false);
            }
            // tryTakeInItemFromSlot on the OutputContainer: removeItem calls
            // its setChanged, which empties the composter, and so does the
            // second setChanged after the move or, when the hopper has no
            // room, the setItem putting the bone meal back into the detached
            // container (whose bone meal is lost with it).
            let bone_meal = bone_meal_stack().clone();
            if mod_api::__private::listened(mod_api::HookId::InventoryMoveItem) {
                let mut cancel = false;
                self.native_inventory_move_item(
                    [above.0, above.1, above.2],
                    self.container_world_pos(hopper),
                    &bone_meal.item,
                    &mut cancel,
                );
                if cancel {
                    return Some(false);
                }
            }
            let at = BlockPos::new(above.0, above.1, above.2);
            self.with_level(|b, level, ticks| b.composter_empty(level, ticks, at));
            let moved = self.add_item(None, hopper, bone_meal, None).is_none();
            self.with_level(|b, level, ticks| b.composter_empty(level, ticks, at));
            self.world.mark_dirty((above.0 >> 4, above.2 >> 4));
            return Some(moved);
        }
        let source_hopper = (source.kind == Kind::Hopper).then_some(above);
        Some(self.suck_from_slots(source_hopper, &source, hopper))
    }
    /// `HopperBlockEntity.tryTakeInItemFromSlot` over the `DOWN` face of `source`.
    fn suck_from_slots(
        &mut self,
        source_hopper: Option<Pos>,
        source: &View,
        hopper: &View,
    ) -> bool {
        if source.plain() && self.inventory_is_empty(source) {
            return false;
        }
        let mut prepared = None;
        for slot in source.slots_for_face_iter(Some(Direction::Down)) {
            self.unpack_next_inventory_part(source, slot, &mut prepared);
            {
                let c = self.containers();
                let Some(stack) = c.insertion_item(source, slot).map(Cow::into_owned) else {
                    continue;
                };
                if !c.can_take_into(source, slot, &stack, Direction::Down, hopper) {
                    continue;
                }
            }
            if self.hopper_move_canceled(source, slot, source, hopper) {
                continue;
            }
            let Some(one) = self.take_one(source, slot) else {
                continue;
            };
            match self.add_item(source_hopper, hopper, one, None) {
                None => {
                    self.view_changed(source);
                    // JukeboxBlockEntity.removeItem -> setTheItem(EMPTY): a
                    // disc a hopper takes out stops the song.
                    if source.kind == Kind::Jukebox {
                        let (x, y, z) = source.parts[0].0;
                        self.jukebox_taken([x, y, z]);
                    }
                    return true;
                }
                Some(rest) => {
                    self.put_back(source, slot, rest);
                }
            }
        }
        false
    }
    /// The alive container entities (`EntitySelector.CONTAINER_ENTITY_SELECTOR`: chest and
    /// hopper minecarts, chest boats) whose box meets the 1x1x1 box around `at`.
    fn container_entities_at(&self, at: [f64; 3]) -> Vec<u32> {
        let area = Aabb::new(
            Vec3::new(at[0] - 0.5, at[1] - 0.5, at[2] - 0.5),
            Vec3::new(at[0] + 0.5, at[1] + 0.5, at[2] + 0.5),
        );
        let mut found: Vec<u32> = self
            .carts_meeting(area)
            .filter(|(_, c, _)| {
                matches!(
                    c.kind,
                    super::minecarts::CartKind::Chest | super::minecarts::CartKind::Hopper
                )
            })
            .map(|(_, c, _)| c.id)
            .collect();
        found.extend(
            self.boats_meeting(area)
                .filter(|(_, b, _)| b.chest)
                .map(|(_, b, _)| b.id),
        );
        found
    }
    /// The index `RandomSource.nextInt(len)` picks of `len` candidates: the level's one draw,
    /// none for no candidate.
    fn pick_index(&mut self, len: usize) -> Option<usize> {
        if len == 0 {
            return None;
        }
        let pick = self.world.random.next_int_bound(len as i32).unwrap_or(0);
        Some(pick as usize)
    }
    /// The entity item automation reaches around `at` from `side`, through `ENTITY_AUTOMATION`: one of
    /// the container entities the game has there, and, once a mod registered a provider for it,
    /// the entities whose mod provider answers it, picked at random as `getEntityContainer` picks, the one draw.
    /// Vanilla container entities always keep their direct path, even with a provider.
    fn automation_entity_at(&mut self, at: [f64; 3], side: Direction) -> Option<AutomationEntity> {
        let vanilla = self.container_entities_at(at);
        if !mod_api::has_entity_providers(&ENTITY_AUTOMATION) {
            let pick = self.pick_index(vanilla.len())?;
            return Some(AutomationEntity::Container(vanilla[pick]));
        }
        let mut found: Vec<AutomationEntity> = Vec::new();
        let context = Some(side);
        let ask = |game: &mut Self, entity: EntityRef, has_game_answer: bool| {
            let providers = mod_api::entity_providers(&ENTITY_AUTOMATION, &*game, entity, context)?;
            providers.ask(game, has_game_answer)
        };
        found.extend(vanilla.iter().copied().map(AutomationEntity::Container));
        if let Some(level) = self.native_level_here() {
            let min = [at[0] - 0.5, at[1] - 0.5, at[2] - 0.5];
            let max = [at[0] + 0.5, at[1] + 0.5, at[2] + 0.5];
            for entity in self.level_entities_in(level, min, max).unwrap_or_default() {
                if !vanilla.contains(&entity.id())
                    && let Some(part) = ask(self, entity, false)
                {
                    found.push(AutomationEntity::Part(entity, part));
                }
            }
        }
        let pick = self.pick_index(found.len())?;
        Some(found.swap_remove(pick))
    }
    /// Runs `f` on the block container at `pos`, or one entity there, with providers taking
    /// the game's slots' place when registered ahead of them.
    fn with_container_at<R>(
        &mut self,
        pos: Pos,
        side: Direction,
        f: impl FnOnce(&mut Self, ContainerTarget<'_>) -> R,
    ) -> Option<R> {
        if let Some(part) = self.item_part_at(pos, side) {
            return Some(f(self, ContainerTarget::Part(part)));
        }
        if let Some(view) = self.containers().hopper_insertion_view(pos) {
            return Some(f(self, ContainerTarget::View(&view)));
        }
        let centre = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1) + 0.5,
            f64::from(pos.2) + 0.5,
        ];
        match self.automation_entity_at(centre, side)? {
            AutomationEntity::Container(id) => {
                self.with_entity_container(id, |game, view| f(game, ContainerTarget::View(view)))
            }
            AutomationEntity::Part(_, part) => Some(f(self, ContainerTarget::Part(part))),
        }
    }
    /// Runs `f` on a container entity's items as a container, under the
    /// placeholder key its menu uses (the open menu's copy when it is open),
    /// then hands the items back to the entity.
    fn with_entity_container<R>(
        &mut self,
        id: u32,
        f: impl FnOnce(&mut Self, &View) -> R,
    ) -> Option<R> {
        let mut items = if let Some(i) = self.carts.iter().position(|c| c.id == id) {
            self.unpack_loot(super::container_loot::LootTarget::Cart(id), None);
            let known = self.pass_stamps.as_mut().map(|s| &mut s.carts);
            write_in_place(&mut self.carts, known, |carts| {
                carts.update(i, |c| std::mem::take(&mut c.items))
            })
        } else {
            let i = self.boats.iter().position(|b| b.id == id)?;
            self.unpack_boat_loot(i, false);
            let known = self.pass_stamps.as_mut().map(|s| &mut s.boats);
            write_in_place(&mut self.boats, known, |boats| {
                boats.update(i, |b| std::mem::take(&mut b.items))
            })
        };
        let key = (i32::MAX - 15, super::minecarts::CART_KEY_Y, id as i32);
        let (view, open) = self.lend_items(key, &mut items);
        let result = f(self, &view);
        self.reclaim_items(key, open, &mut items);
        if let Some(i) = self.carts.iter().position(|c| c.id == id) {
            let known = self.pass_stamps.as_mut().map(|s| &mut s.carts);
            write_in_place(&mut self.carts, known, |carts| {
                carts.update(i, |c| c.items = items);
            });
        } else if let Some(i) = self.boats.iter().position(|b| b.id == id) {
            let known = self.pass_stamps.as_mut().map(|s| &mut s.boats);
            write_in_place(&mut self.boats, known, |boats| {
                boats.update(i, |b| b.items = items);
            });
        }
        Some(result)
    }
    /// A vehicle's slots as a container under its placeholder `key`. When its
    /// menu is open the placeholder is the live copy and stays as it is.
    /// Returns the view and whether the menu was open.
    fn lend_items(&mut self, key: Pos, items: &mut Vec<Option<ItemStack>>) -> (View, bool) {
        let open = self.world.block_entities.contains_key(&key);
        if !open {
            let slots = BlockEntity::Chest(std::mem::take(items));
            self.world.block_entities.insert(key, slots);
        }
        let size = self
            .world
            .block_entities
            .get(&key)
            .map_or(0, |e| e.slots().len());
        let view = View {
            parts: Parts::One((key, size)),
            kind: Kind::Generic,
            container: None,
        };
        (view, open)
    }
    /// Gives `lend_items`' slots back to the vehicle, so its own items stay
    /// the one source of truth: a menu copy that is still around (open, or
    /// left by a guest's close) gets the changed items copied to `items`.
    fn reclaim_items(&mut self, key: Pos, open: bool, items: &mut Vec<Option<ItemStack>>) {
        let slots = if open {
            self.world.block_entities.get(&key).cloned()
        } else {
            self.world.block_entities.remove(&key)
        };
        if let Some(BlockEntity::Chest(slots)) = slots {
            *items = slots;
        }
    }
    /// Every slot of `views` in order, with the stack it holds where the censuses file it: a
    /// vehicle's placeholder slots under the vehicle's UUID. Empty without provenance.
    fn provenance_slots(&mut self, views: &[&View]) -> Vec<Option<horizon_core::provenance::Held>> {
        use horizon_core::provenance::{Held, Location, Origin};
        if !self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on())
        {
            return Vec::new();
        }
        let dim = horizon_client::lan::provenance::dimension_id(self.dim.id());
        let mut slots = Vec::new();
        for view in views {
            for &(pos, size) in &view.parts {
                let vehicle = (pos.0 == i32::MAX - 15 && pos.1 == super::minecarts::CART_KEY_Y)
                    .then(|| self.provenance_entity_uuid(pos.2 as u32));
                let entity = self.world.block_entities.get(&pos);
                for slot in 0..size {
                    let stack = entity
                        .and_then(|entity| entity.slots().get(slot))
                        .and_then(Option::as_ref);
                    let slot = slot as u16;
                    slots.push(stack.map(|stack| Held {
                        at: match vehicle {
                            Some(uuid) => Location::Entity { uuid, slot },
                            None => Location::Block {
                                dim,
                                pos: [pos.0, pos.1, pos.2],
                                slot,
                            },
                        },
                        id: stack.stack_id,
                        item: stack.item.clone(),
                        count: stack.count,
                        max: stack.max_stack_size(self.items()),
                        origin: Origin::Kept,
                    }));
                }
            }
        }
        slots
    }
    /// A hopper's take from a vehicle goes to the ledger as a move out of the vehicle's slot.
    /// A stack a player puts in a vehicle has the vehicle's UUID as its home until an entity
    /// census sees it there, and no census covers that UUID alone: a take before that census,
    /// unrecorded, left the ID's home in the vehicle for good, with every later sighting of it,
    /// a copy's too, pending against that home.
    ///
    /// Only the slots the take changed are in it, and of those only the IDs the ledger has live
    /// in that slot: the take moves what the ledger already placed there and is never the first
    /// sighting of an ID. An ID it ended, as an rc11 ledger ended some a player put in a vehicle,
    /// or one it has elsewhere, goes unrecorded, as before takes were recorded at all. It is
    /// closed, so a stack that merged into the hopper's is recorded as merged into it.
    fn record_provenance_take_from_vehicle(
        &mut self,
        before: &[Option<horizon_core::provenance::Held>],
        source: &View,
        hopper: &View,
    ) {
        use horizon_core::provenance::{Actor, Cause, Held, Transaction};
        fn tracked(slot: &Option<Held>) -> Option<&Held> {
            slot.as_ref().filter(|held| held.id.is_tracked())
        }
        if before.iter().all(|slot| tracked(slot).is_none()) {
            return;
        }
        let now = self.provenance_slots(&[source, hopper]);
        if now.len() != before.len() {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(ledger) = host.hub.provenance_host() else {
            return;
        };
        let changed: Vec<_> = (before.iter().zip(&now))
            .filter(|(old, new)| match (old, new) {
                (None, None) => false,
                (Some(old), Some(new)) => {
                    old.id.raw() != new.id.raw() || old.item != new.item || old.count != new.count
                }
                _ => true,
            })
            .collect();
        let was: Vec<Held> = (changed.iter())
            .filter_map(|(old, _)| tracked(old))
            .filter(|old| ledger.live_at(old.id, old.at))
            .cloned()
            .collect();
        if was.is_empty() {
            return;
        }
        let is: Vec<Held> = (changed.iter())
            .filter_map(|(_, new)| tracked(new))
            .filter(|new| was.iter().any(|old| old.id.same_id(new.id)))
            .cloned()
            .collect();
        ledger.transaction(
            &Transaction::new(host.hub.ticks, Actor::Server, Cause::Tick)
                .closed(true)
                .before(&was)
                .after(&is),
        );
    }
    /// The item half of `HopperBlockEntity.suckInItems` (`getItemsAtAndAbove`):
    /// adds the item entities that meet the box, until one is taken whole, in
    /// `getEntitiesOfClass` order: the sections in their walk order, and each
    /// section's items in the order they entered it.
    fn suck_item_entities(
        &mut self,
        hopper_pos: Option<Pos>,
        hopper: &View,
        min: [f64; 3],
        max: [f64; 3],
    ) -> bool {
        let mut meeting: Vec<usize> = (0..self.dropped.len())
            .filter(|&i| {
                let b = self.dropped[i].bounds();
                let (lo, hi) = (b.min_position(), b.max_position());
                lo.x < max[0]
                    && hi.x > min[0]
                    && lo.y < max[1]
                    && hi.y > min[1]
                    && lo.z < max[2]
                    && hi.z > min[2]
            })
            .filter(|&i| !self.quarantine_holds(&self.dropped[i].stack))
            .collect();
        meeting.sort_by_key(|&i| {
            let item = &self.dropped[i];
            (
                super::entity_sections::section_order(item.position),
                item.section_order,
            )
        });
        // A whole take ends the walk, so the indices stay valid until then.
        for i in meeting {
            let stack = self.dropped[i].stack.clone();
            let allowed = hopper_pos.is_none_or(|pos| {
                self.with_level(|_, level, _| {
                    level.allow_hopper_pickup_item(
                        BlockPos::new(pos.0, pos.1, pos.2),
                        &stack.item,
                        stack.count,
                    )
                })
            });
            if !allowed {
                continue;
            }
            match self.add_item(None, hopper, stack, None) {
                None => {
                    self.remove_dropped(i);
                    return true;
                }
                Some(rest) => {
                    let known = self.pass_stamps.as_mut().map(|s| &mut s.dropped);
                    write_in_place(&mut self.dropped, known, |items| items[i].stack = rest);
                }
            }
        }
        false
    }
    /// `suck_item_entities` for a hopper minecart, which first asks the item
    /// columns whether any item's box reaches the columns of the box: an item
    /// that meets it reaches one of them. The columns follow the item list's
    /// stamp, so any write since they were built (an item's move, an
    /// explosion's push, a command, a pickup) makes them scan, then rebuild.
    fn cart_suck_items(&mut self, hopper: &View, min: [f64; 3], max: [f64; 3]) -> bool {
        if !self.pickup_columns.get_or_insert_default().may_reach_area(
            &self.dropped,
            (min[0].floor() as i32, max[0].floor() as i32),
            (min[2].floor() as i32, max[2].floor() as i32),
        ) {
            return false;
        }
        self.suck_item_entities(None, hopper, min, max)
    }
    /// `MinecartHopper.tick`'s `tryConsumeItems` for whichever path ticks the
    /// cart. `ServerLevel.tickNonPassenger` ticks the vehicle, then its
    /// passengers, so a ridden cart pulls too; Horizon ticks that one in its
    /// rider's turn (`tick_cart_riding`). `alive` is `isAlive` after the move.
    pub(super) fn hopper_cart_tick(&mut self, cart: &mut super::minecarts::Minecart, alive: bool) {
        if alive && cart.kind == super::minecarts::CartKind::Hopper && cart.enabled {
            self.hopper_cart_suck(cart);
        }
    }
    /// `MinecartHopper.tick`'s `tryConsumeItems` (`suckInItems`) for an enabled
    /// hopper minecart: one item from the container above, else the item
    /// entities over it or touching it, each tick without a cooldown.
    /// `consumedItemThisFrame` in 26.3 caps a tick at one item: the tick tries
    /// once, and `makeStepAlongTrack` may try again, but only one succeeds.
    pub(super) fn hopper_cart_suck(&mut self, cart: &mut super::minecarts::Minecart) {
        if !self.unpack_ticked_cart_loot(cart) {
            return;
        }
        // The cart's slots are edited as a container under the placeholder key
        // its menu uses; when that menu is open the placeholder is the live copy.
        let key = (i32::MAX - 15, super::minecarts::CART_KEY_Y, cart.id as i32);
        let (view, open) = self.lend_items(key, &mut cart.items);
        let p = cart.position;
        // getLevelY is the cart's y + 0.5, so the container is the block at
        // y + 1.5, and Hopper.SUCK_AABB (moved by getLevel - 0.5) starts 11/16
        // above the cart.
        let above = (
            p.x.floor() as i32,
            (p.y + 1.5).floor() as i32,
            p.z.floor() as i32,
        );
        let at = [p.x, p.y + 1.5, p.z];
        let took = match self.suck_from_container(above, at, &view) {
            Some(took) => took,
            None => self.cart_suck_items(
                &view,
                [p.x - 0.5, p.y + 11.0 / 16.0, p.z - 0.5],
                [p.x + 0.5, p.y + 2.0, p.z + 0.5],
            ),
        };
        if !took {
            // The cart's own box, inflated by 0.25 sideways.
            let b = cart.bounds();
            let (lo, hi) = (b.min_position(), b.max_position());
            self.cart_suck_items(
                &view,
                [lo.x - 0.25, lo.y, lo.z - 0.25],
                [hi.x + 0.25, hi.y, hi.z + 0.25],
            );
        }
        self.reclaim_items(key, open, &mut cart.items);
    }
}
