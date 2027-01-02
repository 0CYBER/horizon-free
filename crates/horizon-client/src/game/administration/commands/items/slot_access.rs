// Included in commands/items.rs to preserve its existing module scope.

impl Game<'_> {
    pub(in crate::game) fn slot_get(&mut self, s: &Slot) -> Option<ItemStack> {
        if let Some(t) = s.entity()
            && let Some(stack) = self.in_other_level(t, |g| g.slot_get(s))
        {
            return stack;
        }
        match s {
            Slot::Contents(..) => None,
            Slot::ContentItem(parent, component, index) => {
                let stack = self.slot_get(parent)?;
                component.items(&stack).get(*index).cloned().flatten()
            }
            Slot::Guest(conn, slot) => self
                .for_player(Target::Guest(*conn), |g| g.slot_get(slot))
                .flatten(),
            Slot::Inv(i) => self.inventory.get(*i).cloned().flatten(),
            Slot::MainHand => self.inventory.get(self.selected).cloned().flatten(),
            Slot::Armor(i) => self.armor.get(*i).cloned().flatten(),
            Slot::Offhand => self.offhand.clone(),
            Slot::Equipment(i) => self.equipment.get(*i).cloned(),
            Slot::Ender(i) => self.live_ender_items().get(*i).cloned().flatten(),
            Slot::Cursor => self.carried.clone(),
            Slot::Crafting(i) => {
                let grid: &[Option<ItemStack>] = if let Some(conn) = self.lan_acting {
                    &self.lan.as_ref()?.hub.guest(conn)?.craft_grid
                } else if self.craft_size == 3 {
                    &self.parked_inventory_grid
                } else {
                    &self.craft_grid
                };
                grid.get(*i).cloned().flatten()
            }
            Slot::MobInventory(id, i) => {
                let m = self.mobs.iter().find(|m| m.id == *id)?;
                villager::inventory_item(m, *i).cloned()
            }
            Slot::Mob(id, key) => {
                let m = self.mobs.iter().find(|m| m.id == *id)?;
                m.equipment_stacks()[mob_slot(key)?].clone()
            }
            Slot::MountChest(id) => self
                .mobs
                .iter()
                .find(|m| m.id == *id)?
                .extra
                .chested
                .then(|| ItemStack::new("minecraft:chest", 1)),
            Slot::Mount(id, i) => self
                .edit_entity_slots(*id, |slots, _| slots.get(*i).cloned().flatten())
                .flatten(),
            Slot::Stand(id, i) => self
                .armor_stands
                .iter()
                .find(|a| a.id == *id)?
                .equipment
                .get(*i)
                .cloned(),
            Slot::Item(id) => self
                .dropped
                .iter()
                .find(|e| e.id == *id)
                .map(|e| e.stack.clone())
                .filter(|s| &*s.item != "minecraft:air" && s.count > 0),
            Slot::Dragon(id, i) => self.dragon.get(*id)?.equipment.get(*i).cloned(),
            Slot::Frame(id) => self.item_frames.iter().find(|f| f.id == *id)?.item.clone(),
            Slot::Display(id) => {
                let item = self.persist.raw.get(id)?.get("item")?;
                horizon_client::lan::provenance::maybe_disk_codec(self.provenance_on(), || {
                    horizon_client::save::item_from_nbt(item)
                })
            }
            Slot::Projectile(id) => {
                let mut projectiles = self.creatures.projectiles.iter();
                projectiles.find(|p| p.id == *id)?.slot_item().cloned()
            }
            Slot::Trident(id) => {
                let trident = self.tridents.iter().find(|t| t.id == *id)?;
                Some(trident.stack.clone())
            }
            Slot::Cart(id, i) => self
                .edit_cart_slots(*id, |slots| slots.get(*i).cloned().flatten())
                .flatten(),
            Slot::Boat(id, i) => self
                .edit_chest_boat_slots(*id, |slots| slots.get(*i).cloned().flatten())
                .flatten(),
            Slot::Block(p, i) => {
                if *i == 0
                    && let Some(tag) = self.pot_tag(*p)
                {
                    let had_loot = self
                        .pot_data(*p)
                        .is_some_and(|t| t.get("LootTable").is_some());
                    let item = self.pot_item_for_transfer(&tag);
                    if had_loot {
                        let mut tag = tag;
                        self.pot_store((p[0], p[1], p[2]), &mut tag, item.clone());
                    }
                    item
                } else {
                    self.loot_inventory_item((p[0], p[1], p[2]), *i)
                }
            }
        }
    }
    pub(in crate::game) fn slot_accepts(&self, s: &Slot, stack: Option<&ItemStack>) -> bool {
        let Slot::Block(p, i) = s else {
            return true;
        };
        let stack = match stack {
            Some(stack) => stack,
            None => &ItemStack::new("minecraft:air", 0),
        };
        self.block_can_place(*p, *i, stack)
    }
    pub(super) fn block_container_size(&self, p: [i32; 3]) -> Option<usize> {
        // A decorated pot is a one-slot ContainerSingleItem kept in its
        // saved tag, outside world.block_entities.
        if self.pot_data(p).is_some() {
            return Some(1);
        }
        let state = self.world.block(p[0], p[1], p[2]);
        // `EnderChestBlockEntity` is no `Container`: the items are the player's.
        if &*self.res.facts().get(state).name == ENDER_CHEST {
            return None;
        }
        let size = match self.world.block_entities.get(&(p[0], p[1], p[2]))? {
            BlockEntity::Mod(m) if m.id().is_empty() => 0,
            BlockEntity::Mod(_) => self
                .world
                .block_entities
                .mod_container(state.0)
                .map_or(0, |c| c.slots),
            entity => entity.slots().len(),
        };
        (size > 0).then_some(size)
    }
    /// `BaseContainerBlockEntity.setItem` and `ListBackedContainer.setItemNoUpdate`
    /// cap the stored stack. Chiseled bookshelves override setItem, and the
    /// single-item containers and mod containers have their own writers.
    fn limit_block_stack(&self, pos: [i32; 3], stack: &mut ItemStack) {
        if matches!(
            self.world.block_entities.get(&(pos[0], pos[1], pos[2])),
            Some(
                BlockEntity::Chest(_)
                    | BlockEntity::Furnace(_)
                    | BlockEntity::Brewing(_)
                    | BlockEntity::Crafter(_)
                    | BlockEntity::Shelf(_)
            )
        ) {
            crate::furnace::limit_size(world_items!(self), stack);
        }
    }

    fn is_bookshelf_book(&self, stack: &ItemStack) -> bool {
        self.items()
            .item_tags
            .get("minecraft:bookshelf_books")
            .is_some_and(|books| books.contains(&*stack.item))
    }

    /// `Container.setItem`: each container decides whether to call `setChanged`.
    fn block_slot_set(&mut self, p: [i32; 3], i: usize, mut stack: Option<ItemStack>) -> bool {
        let key = (p[0], p[1], p[2]);
        let Some(size) = self.block_container_size(p).filter(|&size| i < size) else {
            return false;
        };
        self.unpack_loot(crate::game::container_loot::LootTarget::Block(key), None);
        if let Some(stack) = &mut stack {
            self.limit_block_stack(p, stack);
        }
        let book = stack.as_ref().is_none_or(|s| self.is_bookshelf_book(s));
        let recipes = world_recipes!(self);
        let items = world_items!(self);
        // `ChiseledBookShelfBlockEntity.setItem`: the slot written is the one
        // `updateState` takes, even when its occupancy does not change.
        let mut shelf_slot = None;
        let mut notify = true;
        match self.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Furnace(f)) if i == 0 => {
                notify = f.set_input(&self.loop_context, recipes, items, stack);
            }
            // HopperBlockEntity.setItem stores the stack without setChanged.
            Some(BlockEntity::Chest(slots)) if slots.len() == HOPPER_SLOTS => {
                slots[i] = stack;
                notify = false;
            }
            // BlockItemAccessor.getContainer addresses a single chest block
            // entity, even when opening it would create a double chest.
            Some(BlockEntity::Chest(slots)) if slots.len() == 27 => {
                slots[i] = stack;
                self.notify_contents_changed(key);
                self.container_changed_at(key);
                return true;
            }
            Some(BlockEntity::Furnace(f)) => {
                f.items[i] = stack;
                notify = false;
            }
            Some(BlockEntity::ChiseledBookshelf(_)) if !book => return true,
            Some(BlockEntity::ChiseledBookshelf(b)) => {
                // A book put in, or a stack taken out: `removeItem` only
                // updates the state when it found something.
                let had_book = b.items[i].is_some();
                b.items[i] = stack;
                if had_book || b.items[i].is_some() {
                    shelf_slot = Some(i);
                }
            }
            Some(BlockEntity::Jukebox(_)) => {
                self.jukebox_set_item(p, stack);
                return true;
            }
            Some(BlockEntity::Crafter(c)) => {
                c.disabled[i] = false;
                c.items[i] = stack;
            }
            Some(BlockEntity::Mod(m)) => {
                if m.items.len() < size {
                    m.items.resize(size, None);
                }
                m.items[i] = stack;
            }
            Some(entity) => entity.slots_mut()[i] = stack,
            None => {
                if i != 0 {
                    return false;
                }
                let Some(mut tag) = self.pot_tag(p) else {
                    return false;
                };
                self.pot_store(key, &mut tag, stack);
                self.container_changed(key);
                return true;
            }
        }
        if let Some(slot) = shelf_slot {
            self.chiseled_bookshelf_update_state(p, slot);
        }
        if notify {
            self.container_changed(key);
        } else {
            self.container_written_without_signal(key);
        }
        true
    }
    /// `LivingEntity.createEquipmentSlotAccess`'s predicate for the slots of a
    /// living entity that are not the head or a hand: an empty stack, or
    /// one whose `getEquipmentSlotForItem` is this very slot: the stack's
    /// `equippable` slot when the entity's `canUseSlot` allows it, else
    /// MAINHAND. A stand's `canUseSlot` refuses body, saddle and the slots
    /// its `DisabledSlots` lock; a mob's is its species'
    /// (`dispenser::mob_can_use_slot`); a player's and the dragon's allow
    /// every slot.
    fn equipment_slot_accepts(&self, slot: &Slot, stack: &Option<ItemStack>) -> bool {
        use horizon_items::equipment::{BODY, CHEST, FEET, LEGS, MAINHAND, SADDLE};
        let mob = match slot {
            Slot::Mob(id, _) => self.mobs.iter().find(|m| m.id == *id),
            _ => None,
        };
        let (index, stand) = match slot {
            Slot::Stand(id, i) => (*i, self.armor_stands.iter().find(|a| a.id == *id)),
            // `Player.getSlot` hands body and saddle to `LivingEntity.getSlot`.
            Slot::Equipment(i) => (*i, None),
            Slot::Dragon(_, i) => (*i, None),
            Slot::Guest(_, inner) => return self.equipment_slot_accepts(inner, stack),
            Slot::Armor(i @ 1..=3) => ([CHEST, LEGS, FEET][*i - 1], None),
            Slot::Mob(_, key) => match *key {
                "chest" => (CHEST, None),
                "body" => (BODY, None),
                "saddle" => (SADDLE, None),
                "legs" => (LEGS, None),
                "feet" => (FEET, None),
                _ => return true,
            },
            _ => return true,
        };
        let Some(stack) = stack else { return true };
        if ![FEET, LEGS, CHEST, BODY, SADDLE].contains(&index) {
            return true;
        }
        let worn = self.equippable_slot_sound(stack).map(|(s, _)| s as usize);
        let usable = |s: usize| match (&stand, slot) {
            (Some(a), _) => s != BODY && s != SADDLE && !a.is_disabled(s),
            (None, Slot::Stand(..)) => false,
            // `LivingEntity.canUseSlot` and the species' overrides.
            _ => mob.is_none_or(|m| super::super::dispenser::mob_can_use_equipment_slot(m, s)),
        };
        // SulfurCube.getEquipmentSlotForItem: a swallowable stack is a body
        // item, whatever its `equippable` component says.
        if mob.is_some_and(|m| {
            m.species() == horizon_client::mobs::Species::SulfurCube
                && horizon_client::mobs::sulfur_cube::swallowable(m, &stack.item)
        }) {
            return index == BODY;
        }
        worn.filter(|s| usable(*s)).unwrap_or(MAINHAND) == index
    }
    /// `SlotAccess.set` of a command: `slot_set` when the slot's predicate
    /// takes the stack. A mod's `set_equipment` calls `slot_set` itself and is
    /// not asked.
    pub(in crate::game) fn slot_set_by_command(
        &mut self,
        slot: &Slot,
        stack: Option<ItemStack>,
    ) -> bool {
        let stack = stack.filter(|s| s.count > 0 && &*s.item != "minecraft:air");
        let written = self.equipment_slot_accepts(slot, &stack) && self.slot_set(slot, stack);
        if written && let Slot::Block([x, y, z], _) = slot {
            self.post_shelf_activation((*x, *y, *z));
        }
        written
    }
    /// `SimpleContainer.setItem` for ender chests and mob inventories: capped at
    /// `min(99, stack.getMaxStackSize())` (`Container.getMaxStackSize`), the
    /// stack's own effective max in any numeric `max_stack_size` form. Applied
    /// before a command mint is prepared so the recorded count is the stored
    /// count, and by the slot writer itself for every other write.
    fn ender_limited(&self, slot: &Slot, stack: Option<ItemStack>) -> Option<ItemStack> {
        fn limited(slot: &Slot) -> bool {
            match slot {
                Slot::Ender(_) | Slot::MobInventory(..) => true,
                Slot::Guest(_, inner) => limited(inner),
                _ => false,
            }
        }
        if !limited(slot) {
            return stack;
        }
        stack.map(|mut s| {
            s.count = s.count.min(99).min(self.stack_max_size(&s));
            s
        })
    }

    pub(super) fn slot_set_minted_by_command(
        &mut self,
        slot: &Slot,
        stack: Option<ItemStack>,
        original: Option<&ItemStack>,
    ) -> bool {
        if let Some(t) = slot.entity()
            && let Some(back) = self.enter_level_holding(t)
        {
            let written = self.slot_set_minted_by_command(slot, stack, original);
            self.enter_command_level(back);
            return written;
        }
        if !self.provenance_on() || !self.equipment_slot_accepts(slot, &stack) {
            return self.slot_set_by_command(slot, stack);
        }
        let mut stack = self.ender_limited(slot, stack);
        // Prepare the mint for the amount the slot will actually store.
        let block = match slot {
            Slot::Block(pos, _) => Some(*pos),
            Slot::Guest(_, inner) => match &**inner {
                Slot::Block(pos, _) => Some(*pos),
                _ => None,
            },
            _ => None,
        };
        if let (Some(pos), Some(item)) = (block, &mut stack) {
            // Container.getSlot reports success even when
            // ChiseledBookShelfBlockEntity.setItem ignores a non-book.
            if matches!(
                self.world.block_entities.get(&(pos[0], pos[1], pos[2])),
                Some(BlockEntity::ChiseledBookshelf(_))
            ) && !self.is_bookshelf_book(item)
            {
                return self.slot_set_by_command(slot, stack);
            }
            self.limit_block_stack(pos, item);
        }
        // `Fireball.setItem` keeps one of the stack.
        if let (Slot::Projectile(id), Some(item)) = (slot, &mut stack)
            && (self.creatures.projectiles.iter()).any(|p| p.id == *id && p.kind.is_item_fireball())
        {
            item.count = item.count.min(1);
        }
        let event = stack
            .as_mut()
            .and_then(|stack| self.prepare_command_slot_mint(slot, stack, original));
        self.with_command_mints(slot, event, |game| game.slot_set_by_command(slot, stack))
    }

    fn with_command_mints(
        &mut self,
        slot: &Slot,
        mints: impl IntoIterator<Item = horizon_core::provenance::Minted>,
        set: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        fn guest(slot: &Slot) -> Option<u32> {
            match slot {
                Slot::Guest(conn, _) => Some(*conn),
                Slot::ContentItem(parent, ..) => guest(parent),
                _ => None,
            }
        }

        let mut mints = mints.into_iter().peekable();
        if mints.peek().is_none() {
            return set(self);
        }
        self.observe_give(guest(slot), |game| {
            let set = set(game);
            if set {
                for mint in mints {
                    game.report_command_mint(Some(mint));
                }
            }
            set
        })
    }

    fn prepare_command_slot_mint(
        &self,
        slot: &Slot,
        stack: &mut ItemStack,
        original: Option<&ItemStack>,
    ) -> Option<horizon_core::provenance::Minted> {
        if !self.provenance_on() {
            return None;
        }
        let at = match slot {
            Slot::Block(pos, _) => *pos,
            _ => self.source_position().map(|v| v.floor() as i32),
        };
        if let Some(old) = original.filter(|old| old.item == stack.item) {
            stack.stack_id = old.stack_id;
            let added = stack.count.saturating_sub(old.count);
            self.prepare_command_mint(stack, at, Some(added))
        } else {
            self.prepare_command_mint(stack, at, None)
        }
    }

    /// `Player.getSlot(500..504)`'s `set`: the 2x2's slot, then `InventoryMenu.slotsChanged`. A
    /// guest's grid stays on the guest during their turn. The local player's result is made from
    /// the grid whenever it is asked for.
    fn set_inventory_crafting_slot(&mut self, i: usize, stack: Option<ItemStack>) -> bool {
        if let Some(conn) = self.lan_acting {
            let set = self.lan.as_mut().and_then(|host| {
                host.hub.update_guest(conn, |g| {
                    g.craft_grid.get_mut(i).map(|slot| *slot = stack).is_some()
                })
            });
            self.guest_craft_result(conn);
            return set == Some(true);
        }
        let grid = if self.craft_size == 3 {
            &mut self.parked_inventory_grid[..]
        } else {
            &mut self.craft_grid[..4]
        };
        grid.get_mut(i).map(|slot| *slot = stack).is_some()
    }

    fn store_ender_slot(&mut self, i: usize, stack: Option<ItemStack>) -> bool {
        let Some(slot) = self.ender_items.get_mut(i) else {
            return false;
        };
        *slot = stack.clone();
        // Closing an open ender menu copies its slots back over ender_items.
        // Mirror writes only while the same block entity is open.
        if let Some((key, expected)) = self.ender_open
            && expected.is_none_or(|generation| {
                self.world.block_entities.generation(&key) == Some(generation)
            })
            && let Some(BlockEntity::Chest(items)) = self.world.block_entities.get_mut(&key)
            && let Some(open) = items.get_mut(i)
        {
            *open = stack;
        }
        true
    }

    /// Put a stack (or nothing) in a slot; false when the slot cannot take it.
    pub(in crate::game) fn slot_set(&mut self, s: &Slot, stack: Option<ItemStack>) -> bool {
        self.slot_set_with_effects(s, stack, true)
    }

    /// The shared slot writer, without `onEquipItem` of a mob, stand or dragon for a
    /// transactional replay or an edit of the stack it wears already.
    pub(in crate::game) fn slot_set_with_effects(
        &mut self,
        s: &Slot,
        stack: Option<ItemStack>,
        effects: bool,
    ) -> bool {
        if let Some(t) = s.entity()
            && let Some(back) = self.enter_level_holding(t)
        {
            let written = self.slot_set_with_effects(s, stack, effects);
            self.enter_command_level(back);
            return written;
        }
        let stack = stack.filter(|s| s.count > 0 && &*s.item != "minecraft:air");
        if matches!(
            s,
            Slot::Inv(_)
                | Slot::MainHand
                | Slot::Armor(_)
                | Slot::Offhand
                | Slot::Equipment(_)
                | Slot::Cursor
        ) {
            let uuid = self.native_acting_id();
            self.journal_player(uuid);
        }
        match s {
            Slot::Contents(..) => false,
            Slot::ContentItem(parent, component, index) => {
                let Some(mut outer) = self.slot_get(parent) else {
                    return false;
                };
                let mut slots = component.items(&outer);
                let Some(slot) = slots.get_mut(*index) else {
                    return false;
                };
                *slot = stack;
                component.store(&mut outer, slots);
                self.store_contents_parent(parent, outer)
            }
            Slot::Guest(conn, slot) => self
                .for_player(Target::Guest(*conn), |g| g.slot_set(slot, stack))
                .unwrap_or(false),
            Slot::Inv(i) if *i < self.inventory.len() => {
                self.stop_use_replaced(*i, stack.as_ref());
                self.inventory[*i] = stack;
                true
            }
            Slot::Inv(_) => false,
            // LivingEntity's equipment SlotAccess: setItemSlot, so onEquipItem.
            Slot::MainHand if self.selected < self.inventory.len() => {
                self.stop_use_replaced(self.selected, stack.as_ref());
                let old = std::mem::replace(&mut self.inventory[self.selected], stack.clone());
                self.player_on_equip("mainhand", old.as_ref(), stack.as_ref());
                true
            }
            Slot::MainHand => false,
            Slot::Armor(i) => match self.armor.get_mut(*i) {
                Some(slot) => {
                    let old = std::mem::replace(slot, stack.clone());
                    let name = ["head", "chest", "legs", "feet"][*i];
                    self.player_on_equip(name, old.as_ref(), stack.as_ref());
                    if self.transactions.is_empty() {
                        self.apply_equipment();
                    }
                    true
                }
                None => false,
            },
            Slot::Offhand => {
                self.stop_use_replaced(crate::game::shield::OFFHAND_SLOT, stack.as_ref());
                let old = std::mem::replace(&mut self.offhand, stack.clone());
                self.player_on_equip("offhand", old.as_ref(), stack.as_ref());
                true
            }
            // setItemSlot, so onEquipItem: the equip sound, but no game event
            // for body and saddle.
            Slot::Equipment(i) => {
                let old = self.equipment[*i].clone();
                self.equipment.set(*i, stack.clone());
                self.player_on_equip(
                    horizon_items::equipment::SLOT_NAMES[*i],
                    old.as_ref(),
                    stack.as_ref(),
                );
                true
            }
            Slot::Ender(i) => self.store_ender_slot(*i, self.ender_limited(s, stack)),
            // A guest hears of it with the tick's menu sync (`Hub::sync_carried`).
            Slot::Cursor => {
                self.carried = stack;
                true
            }
            Slot::Crafting(i) => self.set_inventory_crafting_slot(*i, stack),
            Slot::MobInventory(id, i) => {
                let stack = self.ender_limited(s, stack);
                self.mobs
                    .iter_mut()
                    .find(|m| m.id == *id)
                    .is_some_and(|m| villager::set_inventory_item(m, *i, stack))
            }
            Slot::Mob(id, key) => {
                let Some(index) = self.mobs.iter().position(|m| m.id == *id) else {
                    return false;
                };
                let Some(slot) = mob_slot(key) else {
                    return false;
                };
                let m = &self.mobs[index];
                let old = m.equipment_stacks()[slot].clone();
                let (first_tick, at, source) = (m.first_tick, m.position, m.sound_source());
                let same = match (&old, &stack) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.same_item_same_components(b),
                    _ => false,
                };
                let changed = self.mobs[index].set_equipment_stack(slot, stack.clone());
                if effects && changed && !first_tick && !same && self.remote.is_none() {
                    self.living_on_equip(*id, at, source, slot, stack.as_ref());
                }
                changed
            }
            // `AbstractChestedHorse.getSlot`'s access: empty takes the chest
            // off with what it holds, a chest puts an empty one on.
            Slot::MountChest(id) => {
                let chested = match &stack {
                    None => false,
                    Some(s) if &*s.item == "minecraft:chest" => true,
                    Some(_) => return false,
                };
                let Some(m) = self.mobs.iter_mut().find(|m| m.id == *id) else {
                    return false;
                };
                if m.extra.chested != chested {
                    m.extra.chested = chested;
                    // createInventory: open menus of the old one close.
                    m.extra.items.clear();
                    self.invalidate_mount_windows(*id);
                    self.mount_menu_written(*id, true);
                }
                true
            }
            Slot::Mount(id, i) => {
                let set = self
                    .edit_entity_slots(*id, |slots, _| match slots.get_mut(*i) {
                        Some(slot) => {
                            *slot = stack;
                            true
                        }
                        None => false,
                    })
                    .unwrap_or(false);
                self.mount_menu_written(*id, false);
                set
            }
            Slot::Stand(id, i) => {
                let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == *id) else {
                    return false;
                };
                let same = match (a.equipment.get(*i), stack.as_ref()) {
                    (None, None) => true,
                    (Some(old), Some(new)) => old.same_item_same_components(new),
                    _ => false,
                };
                let emit = !a.first_tick && !same;
                let at = a.position;
                if !a.equipment.set(*i, stack.clone()) {
                    return false;
                }
                if effects && emit && self.remote.is_none() {
                    self.living_on_equip(*id, at, SoundSource::Neutral, *i, stack.as_ref());
                }
                true
            }
            Slot::Dragon(id, i) => {
                let Some(d) = self.dragon.get_mut(*id) else {
                    return false;
                };
                let same = match (d.equipment.get(*i), stack.as_ref()) {
                    (None, None) => true,
                    (Some(old), Some(new)) => old.same_item_same_components(new),
                    _ => false,
                };
                let emit = !d.first_tick() && !same;
                let at = d.position;
                if !d.equipment.set(*i, stack.clone()) {
                    return false;
                }
                if effects && emit && self.remote.is_none() {
                    self.living_on_equip(*id, at, SoundSource::Hostile, *i, stack.as_ref());
                }
                true
            }
            Slot::Item(id) => match self.dropped.iter_mut().find(|e| e.id == *id) {
                Some(entity) => {
                    // `ItemEntity.setItem`: the stack is the entity's.
                    match stack.filter(|s| &*s.item != "minecraft:air" && s.count > 0) {
                        Some(stack) => entity.stack = stack,
                        None => entity.stack = ItemStack::new("minecraft:air", 0),
                    }
                    true
                }
                None => false,
            },
            Slot::Frame(id) => match self.item_frames.iter().position(|f| f.id == *id) {
                Some(i) => {
                    self.set_frame_item(i, stack);
                    true
                }
                None => false,
            },
            // `ItemDisplay.setItemStack`: the display is kept as the compound it saves.
            Slot::Display(id) => {
                let tag = self.persist.raw.entry(*id);
                let Tag::Compound(saved) = tag.or_insert_with(|| Tag::Compound(Default::default()))
                else {
                    return false;
                };
                match stack {
                    Some(stack) => {
                        // The stack keeps its id here; `write_display_nbt` leaves it out of `/data get`.
                        let item = horizon_client::lan::provenance::maybe_disk_codec(
                            stack.stack_id.is_tracked(),
                            || horizon_client::save::item_to_nbt(&stack),
                        );
                        saved.insert("item".into(), item);
                    }
                    None => {
                        saved.remove(&"item".into());
                    }
                }
                true
            }
            Slot::Projectile(id) => {
                let projectiles = &mut self.creatures.projectiles;
                let Some(i) = projectiles.iter().position(|p| p.id == *id) else {
                    return false;
                };
                projectiles.update(i, |p| {
                    p.set_slot_item(stack, crate::game::dispenser::tipped_effect)
                })
            }
            // `AbstractArrow.setPickupItemStack`: empty puts `ThrownTrident.getDefaultPickupItem`
            // back. The synced loyalty is not read again.
            Slot::Trident(id) => match self.tridents.iter_mut().find(|t| t.id == *id) {
                Some(trident) => {
                    trident.stack = stack.unwrap_or_else(|| ItemStack::new("minecraft:trident", 1));
                    true
                }
                None => false,
            },
            Slot::Cart(id, i) => self
                .edit_cart_slots(*id, |slots| match slots.get_mut(*i) {
                    Some(slot) => {
                        *slot = stack;
                        true
                    }
                    None => false,
                })
                .unwrap_or(false),
            Slot::Boat(id, i) => self
                .edit_chest_boat_slots(*id, |slots| match slots.get_mut(*i) {
                    Some(slot) => {
                        *slot = stack;
                        true
                    }
                    None => false,
                })
                .unwrap_or(false),
            Slot::Block(p, i) => self.block_slot_set(*p, *i, stack),
        }
    }

    /// `LivingEntity.onEquipItem` of the mob, armor stand or dragon `id`, once the item in `slot`
    /// changed after its first tick. `source` is its `getSoundSource`.
    fn living_on_equip(
        &mut self,
        id: u32,
        at: Vec3,
        source: SoundSource,
        slot: usize,
        new: Option<&ItemStack>,
    ) {
        let feet = [at.x, at.y, at.z];
        let mob = self.mobs.iter().position(|m| m.id == id);
        if !self.entity_silent(id)
            && let Some((sound, range)) = self.worn_equip_sound(mob, slot, new)
        {
            // The stand keeps no random of its own.
            let seed = if let Some(index) = mob {
                Some(self.mobs[index].random.next_long())
            } else {
                self.dragon.get_mut(id).map(|d| d.random.next_long())
            };
            self.audio
                .play_with_range(source.index(), &sound, Some(feet), range, seed);
        }
        let equippable = new.and_then(|s| item_sync::equippable(s, self.items()));
        self.mob_equip_event(id, feet, equippable.is_some());
    }

    /// `LivingEntity.getEquipSound` of a stack put in the slot its `equippable` names, and its
    /// fixed range: nothing when the component names no sound, and a saddled mob's own sound in
    /// place of the default.
    fn worn_equip_sound(
        &mut self,
        mob: Option<usize>,
        slot: usize,
        new: Option<&ItemStack>,
    ) -> Option<(String, Option<f32>)> {
        use crate::game::dispenser;
        let stack = new?;
        let name = horizon_items::equipment::SLOT_NAMES[slot];
        if item_sync::equippable(stack, self.items())?.slot != name {
            return None;
        }
        let mut own = item_sync::equip_sound(stack, self.items());
        let range = item_sync::equip_sound_range(stack);
        if let (Some(index), None) = (mob, range)
            && let Some("minecraft:entity.horse.saddle" | "entity.horse.saddle") = own.as_deref()
        {
            let slot = dispenser::Slot::from_name(name)?;
            own = dispenser::equip_sound(&self.mobs[index], slot, own);
        }
        let sound = self.mod_equip_sound(stack, name, own.clone())?;
        // The range belongs to the component's sound, not to one a mod put in its place.
        let kept = own.is_some_and(|own| {
            own.trim_start_matches("minecraft:") == sound.trim_start_matches("minecraft:")
        });
        Some((sound, range.filter(|_| kept)))
    }
}
