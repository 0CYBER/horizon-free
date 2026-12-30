use super::*;

impl Game<'_> {
    pub(super) fn apply_container_set_content_packet(&mut self, p: play::ContainerSetContent) {
        self.remote_menu_state(p.container, p.state);
        if p.container == 0
            && let Some(r) = self.remote.as_mut()
        {
            r.own_synced.inventory = true;
        }
        for (slot, item) in p.items.iter().enumerate() {
            let stack = self.to_stack(item);
            self.set_menu_slot(p.container, slot as i32, stack);
        }
        if p.container == self.remote_menu().0 {
            self.carried = self.to_stack(&p.carried);
        }
        self.remote_synced();
        self.observe_menu_contents_synced(p.container, p.state);
    }

    pub(super) fn apply_container_set_slot_packet(&mut self, p: play::ContainerSetSlot) {
        self.remote_menu_state(p.container, p.state);
        let stack = self.to_stack(&p.item);
        self.tutorial_get_item(stack.as_ref());
        // ClientPacketListener.handleContainerSetSlot: a hotbar slot that
        // gains items squeezes for 5 ticks.
        if p.container == 0
            && (36..=45).contains(&p.slot)
            && let Some(new) = &stack
        {
            let (pop, old) = match p.slot {
                45 => (9, self.offhand.as_ref()),
                s => (s as usize - 36, self.inventory[s as usize - 36].as_ref()),
            };
            if old.is_none_or(|old| old.count < new.count) {
                self.hotbar_pop[pop] = 5;
            }
        }
        let before = self.creative_stacks();
        self.set_menu_slot(p.container, i32::from(p.slot), stack);
        self.remote_synced_since(&before);
        self.observe_menu_contents_synced(p.container, p.state);
    }

    pub(super) fn apply_set_player_inventory_packet(&mut self, p: play::SetPlayerInventory) {
        let stack = self.to_stack(&p.item);
        self.tutorial_get_item(stack.as_ref());
        let before = self.creative_stacks();
        let held = match p.slot {
            0..=35 => self.inventory[p.slot as usize].as_ref(),
            40 => self.offhand.as_ref(),
            _ => None,
        };
        let changed = !super::super::super::hand::matches_for_swap(held, stack.as_ref());
        if let Ok(slot) = usize::try_from(p.slot) {
            self.remote_hand_slot_set(slot, changed);
        }
        match p.slot {
            0..=35 => self.inventory[p.slot as usize] = stack,
            36..=39 => self.armor[3 - (p.slot - 36) as usize] = stack,
            // Inventory.SLOT_OFFHAND.
            40 => self.offhand = stack,
            _ => {}
        }
        self.remote_synced_since(&before);
    }

    pub(super) fn apply_container_set_data_packet(&mut self, p: &play::ContainerSetData) {
        let v = i32::from(p.value);
        match self
            .container
            .and_then(|key| self.world.block_entities.get_mut(&key))
        {
            Some(BlockEntity::Furnace(f)) => match p.id {
                0 => f.lit_remaining = v,
                1 => f.lit_total = v,
                2 => f.cooking_timer = v,
                3 => f.cooking_total = v,
                _ => {}
            },
            // CrafterBlockEntity.containerData.
            Some(BlockEntity::Crafter(c)) => match usize::try_from(p.id) {
                Ok(k @ 0..9) => c.disabled[k] = v == 1,
                Ok(9) => c.triggered = v,
                _ => {}
            },
            // BrewingStandBlockEntity.dataAccess.
            Some(BlockEntity::Brewing(b)) => match p.id {
                0 => b.brew_time = v,
                1 => b.fuel = v,
                2 => b.total_brew_time = v,
                3 => b.total_fuel = v,
                _ => {}
            },
            _ => {}
        }
    }
}
