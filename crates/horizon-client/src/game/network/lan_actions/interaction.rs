use super::*;
use horizon_core::provenance::{Actor, Cause, Destroy, Held, Location, MintSource, Transaction};

pub(in crate::game) struct Gone {
    player: u128,
    reason: Destroy,
    held: Held,
}

pub(in crate::game) struct PlayerObservation {
    conn: u32,
    player: u128,
    before: Vec<Held>,
    menu_inputs: Vec<Held>,
    token: std::sync::Arc<()>,
    existing_dropped: horizon_client::fast_hash::FxHashSet<u32>,
    pickup: Option<(u32, u128)>,
    blocks: Vec<(i32, i32, i32)>,
    mount: Option<(u32, u128)>,
    holder: Option<(u32, u128)>,
    pot: Option<Location>,
    pub(in crate::game) closed: bool,
    pub(in crate::game) consumed_inputs: bool,
    pub(in crate::game) mint: MintSource,
}

impl PlayerObservation {
    pub(in crate::game) fn provenance_consumed_crafting_grid(&mut self) {
        let cursor = horizon_client::lan::provenance::CURSOR_SLOT;
        self.menu_inputs.extend(
            self.before
                .iter()
                .filter(|held| {
                    matches!(held.at, Location::PlayerSlot { player, slot }
                if player == self.player && (cursor + 1..=cursor + 4).contains(&slot))
                })
                .cloned(),
        );
        self.consumed_inputs = true;
    }

    pub(in crate::game) fn provenance_consumed_block_inputs(&mut self) {
        self.menu_inputs.extend(
            self.before
                .iter()
                .filter(|held| matches!(held.at, Location::Block { .. }))
                .cloned(),
        );
        self.consumed_inputs = true;
    }
}

impl Game<'_> {
    fn refuse_quarantined_hand(&mut self, gi: usize, hand: Hand) -> bool {
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        let guest = &host.hub.guests[gi];
        let hand = match hand {
            Hand::Main => guest.inventory.get(guest.selected).and_then(Option::as_ref),
            Hand::Off => guest.offhand.as_ref(),
        };
        if hand
            .zip(host.hub.provenance_host())
            .is_some_and(|(stack, host)| host.holds(stack))
        {
            host.hub.send_inventory(gi);
            true
        } else {
            false
        }
    }

    pub(in crate::game) fn provenance_player_destruction_on(&self) -> bool {
        self.lan_acting_uuid.is_some()
            && self
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.provenance_on())
    }

    pub(in crate::game) fn provenance_hand_slot(&self) -> u16 {
        match self.hand {
            Hand::Main => self.selected as u16,
            Hand::Off => 150,
        }
    }

    pub(in crate::game) fn provenance_record_gone(
        &mut self,
        slot: u16,
        mut stack: ItemStack,
        reason: Destroy,
    ) {
        if self.lan_acting_virtual_operator {
            return;
        }
        let Some(player) = self.lan_acting_uuid else {
            return;
        };
        let Some(host) = self.lan.as_ref().and_then(|lan| lan.hub.provenance_host()) else {
            return;
        };
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let mut view = host.snapshot(&max);
        view.stack(Location::PlayerSlot { player, slot }, &mut stack);
        self.provenance_gone.extend(
            view.finish()
                .into_iter()
                .filter(|held| held.id.is_tracked())
                .map(|held| Gone {
                    player,
                    reason,
                    held,
                }),
        );
    }

    pub(super) fn provenance_guest_pending(&self, index: usize) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        let player = host.hub.guests[index].uuid;
        host.hub.provenance_turn_pending(index)
            || self
                .provenance_gone
                .iter()
                .any(|gone| gone.player == player)
    }

    pub(super) fn observe_finished_guest(&mut self, index: usize) {
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        if let Some(host) = self.lan.as_mut() {
            host.hub.provenance_turn(index, &max);
        }
        self.flush_provenance_gone(index);
    }

    fn flush_provenance_gone(&mut self, index: usize) {
        if self.provenance_gone.is_empty() {
            return;
        }
        use horizon_client::lan::provenance::{player_actor, player_has_stack};
        let Some(lan) = self.lan.as_ref() else { return };
        let Some(observer) = lan.hub.provenance_host() else {
            return;
        };
        let guest = &lan.hub.guests[index];
        if guest.is_virtual_operator() {
            return;
        }
        if guest
            .provenance_observation
            .as_ref()
            .is_some_and(|token| std::sync::Arc::strong_count(token) > 1)
        {
            return;
        }
        let actor = player_actor(guest);
        for reason in [Destroy::Used, Destroy::Broke, Destroy::Command] {
            let mut destroyed = Vec::new();
            self.provenance_gone.retain(|gone| {
                if gone.player != guest.uuid
                    || std::mem::discriminant(&reason) != std::mem::discriminant(&gone.reason)
                {
                    return true;
                }
                if !player_has_stack(guest, gone.held.id) {
                    destroyed.push(gone.held.clone());
                }
                false
            });
            if !destroyed.is_empty() {
                observer.transaction(
                    &Transaction::new(lan.hub.ticks, actor, Cause::Destroy(reason))
                        .before(&destroyed)
                        .destroyed(&destroyed),
                );
            }
        }
    }

    pub(in crate::game) fn provenance_entity_uuid(&mut self, id: u32) -> u128 {
        horizon_client::lan::playerdata::ints_uuid(self.uuid_for(id))
    }

    pub(in crate::game) fn provenance_player_before(
        &mut self,
        conn: u32,
        pickup: Option<u32>,
    ) -> Option<PlayerObservation> {
        let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let hub = &mut self.lan.as_mut()?.hub;
        let index = hub.guests.connection_index(conn)?;
        let mut before = hub.provenance_player_before(index, &max_stack)?;
        let (player, token) = hub.guests.update(index, |guest| {
            (
                guest.uuid,
                guest.provenance_observation.get_or_insert_default().clone(),
            )
        });
        let pickup = pickup.map(|id| (id, self.provenance_entity_uuid(id)));
        if let Some((id, uuid)) = pickup
            && let Some(stack) = self.dropped.iter_mut().find(|item| item.id == id)
            && let Some(host) = self
                .lan
                .as_mut()
                .and_then(|lan| lan.hub.provenance_host_mut())
        {
            let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
            let mut view = host.snapshot(&max_stack);
            view.stack(Location::Entity { uuid, slot: 0 }, &mut stack.stack);
            before.extend(view.finish());
        }
        Some(PlayerObservation {
            conn,
            player,
            before,
            menu_inputs: Vec::new(),
            token,
            existing_dropped: self.provenance_dropped_snapshot(),
            pickup,
            blocks: Vec::new(),
            mount: None,
            holder: None,
            pot: None,
            closed: false,
            consumed_inputs: false,
            mint: MintSource::Unattributed,
        })
    }

    /// Guest `conn` before taking thrown trident `id`: the trident's stack is in the view, as a
    /// taken item entity's is.
    pub(in crate::game) fn provenance_trident_pickup_before(
        &mut self,
        conn: u32,
        id: u32,
        stack: &ItemStack,
    ) -> Option<PlayerObservation> {
        let mut observation = self.provenance_player_before(conn, None)?;
        let uuid = self.provenance_entity_uuid(id);
        let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let host = self.lan.as_mut()?.hub.provenance_host_mut()?;
        let mut view = host.snapshot(&max_stack);
        view.stack(Location::Entity { uuid, slot: 0 }, &mut stack.clone());
        observation.before.extend(view.finish());
        Some(observation)
    }

    pub(in crate::game) fn provenance_click_before(
        &mut self,
        conn: u32,
        p: &play::ContainerClick,
    ) -> Option<PlayerObservation> {
        if p.input == 5 && p.button & 3 != 2 {
            return None;
        }
        self.provenance_window_before(conn, p.container)
    }

    /// The stacks of guest `conn` and of the blocks behind their window `window`, before the
    /// guest moves stacks between them.
    pub(in crate::game) fn provenance_window_before(
        &mut self,
        conn: u32,
        window: i32,
    ) -> Option<PlayerObservation> {
        let host = self.lan.as_ref()?;
        if !host.hub.provenance_on() || host.hub.guest(conn)?.spectator() {
            return None;
        }
        let mut observation = self.provenance_player_before(conn, None)?;
        self.provenance_open_menu_before(&mut observation, window);
        Some(observation)
    }

    pub(in crate::game) fn provenance_click_after(
        &mut self,
        observation: Option<PlayerObservation>,
        p: &play::ContainerClick,
    ) {
        if let Some(observation) = observation {
            self.provenance_player_after(
                observation,
                Cause::Click {
                    menu: p.container,
                    mode: p.input as u8,
                },
                None,
            );
        }
    }

    pub(in crate::game) fn provenance_menu_input_before(
        &self,
        observation: &mut PlayerObservation,
        slots: &mut [Option<ItemStack>],
    ) {
        let Some(observer) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.provenance_host())
        else {
            return;
        };
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let mut view = observer.snapshot(&max);
        provenance_menu_inputs(&mut view, observation.player, slots);
        observation.menu_inputs = view.finish();
        observation
            .before
            .extend(observation.menu_inputs.iter().cloned());
    }

    pub(in crate::game) fn provenance_menu_input_after(
        &mut self,
        observation: PlayerObservation,
        p: &play::ContainerClick,
        slots: &mut [Option<ItemStack>],
    ) {
        let cause = Cause::Click {
            menu: p.container,
            mode: p.input as u8,
        };
        self.provenance_menu_input_after_as(observation, cause, slots);
    }

    pub(in crate::game) fn provenance_menu_input_after_as(
        &mut self,
        observation: PlayerObservation,
        cause: Cause,
        slots: &mut [Option<ItemStack>],
    ) {
        let player = observation.player;
        self.provenance_player_after_with(observation, cause, None, |view| {
            provenance_menu_inputs(view, player, slots)
        });
    }

    /// Guest `conn`'s stacks and those of the armor stand or item frame `id`, before a use of
    /// the guest's hand on it swaps a stack between the two. None for any other target.
    pub(in crate::game) fn provenance_holder_before(
        &mut self,
        conn: u32,
        id: i32,
    ) -> Option<PlayerObservation> {
        if !self.provenance_on() {
            return None;
        }
        let id = u32::try_from(id).ok()?;
        let stands = self.armor_stands.iter().any(|stand| stand.id == id);
        if !stands && !self.item_frames.iter().any(|frame| frame.id == id) {
            return None;
        }
        let mut observation = self.provenance_player_before(conn, None)?;
        let uuid = self.provenance_entity_uuid(id);
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let host = self.lan.as_mut()?.hub.provenance_host_mut()?;
        let mut view = host.snapshot(&max);
        provenance_holder(
            &mut view,
            (id, uuid),
            &mut self.armor_stands,
            &mut self.item_frames,
        );
        observation.before.extend(view.finish());
        observation.holder = Some((id, uuid));
        Some(observation)
    }

    /// Guest `conn`'s stacks and the item of the decorated pot at `pos`, before a use of the
    /// guest's hand on it puts one in. None for any other block, or a pot whose loot is still to
    /// roll: the census leaves that one out too. A pot no one used yet has no data, and is empty.
    pub(in crate::game) fn provenance_pot_before(
        &mut self,
        conn: u32,
        pos: [i32; 3],
    ) -> Option<PlayerObservation> {
        if !self.provenance_on() {
            return None;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if &*self.res.facts().get(state).name != "minecraft:decorated_pot"
            || crate::game::spill::saved_entity(&self.world, pos)
                .is_some_and(|tag| tag.get("LootTable").is_some())
        {
            return None;
        }
        let mut observation = self.provenance_player_before(conn, None)?;
        let dim = horizon_client::lan::provenance::dimension_id(self.dim.id());
        let at = Location::Block { dim, pos, slot: 0 };
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let host = self.lan.as_mut()?.hub.provenance_host_mut()?;
        let mut view = host.snapshot(&max);
        crate::game::saving::provenance_pot(&mut view, &mut self.world, world_items!(self), at);
        observation.before.extend(view.finish());
        observation.pot = Some(at);
        Some(observation)
    }

    /// Add a concrete block-backed mod slot to both sides of the player observation.
    pub(in crate::game) fn provenance_inventory_block_before(
        &mut self,
        observation: &mut PlayerObservation,
        pos: [i32; 3],
        slot: usize,
    ) -> bool {
        let key = (pos[0], pos[1], pos[2]);
        // Combined chest capabilities use indices spanning two physical block entities.
        // Until those indices are mapped, observing one half would corrupt the ledger.
        if self.chest_partner(key).is_some() {
            return false;
        }
        let Some(block) = self.world.block_entities.get(&key) else {
            return false;
        };
        if slot >= block.slots().len() || block.slots().len() > u16::MAX as usize {
            return false;
        }
        let dim = horizon_client::lan::provenance::dimension_id(self.dim.id());
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let Some(host) = self
            .lan
            .as_mut()
            .and_then(|lan| lan.hub.provenance_host_mut())
        else {
            return false;
        };
        let mut view = host.snapshot(&max);
        for (index, stack) in block.slots().iter().enumerate() {
            view.slot(
                Location::Block {
                    dim,
                    pos,
                    slot: index as u16,
                },
                &mut stack.clone(),
            );
        }
        observation.before.extend(view.finish());
        observation.blocks.push(key);
        true
    }

    pub(in crate::game) fn provenance_mount_before(
        &mut self,
        observation: &mut PlayerObservation,
        id: u32,
    ) {
        let uuid = self.provenance_entity_uuid(id);
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        if let Some(mob) = self.mobs.iter_mut().find(|mob| mob.id == id)
            && let Some(host) = self
                .lan
                .as_mut()
                .and_then(|host| host.hub.provenance_host_mut())
        {
            let mut view = host.snapshot(&max);
            provenance_mount(&mut view, uuid, mob);
            observation.before.extend(view.finish());
            observation.mount = Some((id, uuid));
        }
    }

    fn provenance_open_menu_before(&mut self, observation: &mut PlayerObservation, window: i32) {
        use horizon_client::lan::{menu::SlotBacking, provenance::dimension_id};

        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let dim = dimension_id(self.dim.id());
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let (guests, observer) = host.hub.provenance_parts();
        let Some(observer) = observer else { return };
        let mut view = observer.snapshot(&max);
        if let Some(guest) = guests
            .connection_index(observation.conn)
            .map(|i| &guests[i])
            && let Some(menu) = guest.menu.as_ref().filter(|menu| menu.window == window)
        {
            for index in 0..menu.size {
                if let Some(SlotBacking::Block(pos, _)) =
                    menu.slots.provenance_backing(&self.world, guest, index)
                    && pos.1 != horizon_client::lan::menu::VEHICLE_KEY_Y
                    && !observation.blocks.contains(&pos)
                {
                    observation.blocks.push(pos);
                }
            }
            for &(x, y, z) in &observation.blocks {
                if let Some(entity) = self.world.block_entities.get(&(x, y, z)) {
                    for (slot, stack) in entity.slots().iter().enumerate() {
                        view.slot(
                            Location::Block {
                                dim,
                                pos: [x, y, z],
                                slot: slot as u16,
                            },
                            &mut stack.clone(),
                        );
                    }
                }
            }
        }
        observation.before.extend(view.finish());
    }

    pub(in crate::game) fn provenance_player_after(
        &mut self,
        before: PlayerObservation,
        cause: Cause,
        actor: Option<Actor>,
    ) {
        self.provenance_player_after_with(before, cause, actor, |_| {});
    }

    fn provenance_player_after_with(
        &mut self,
        before: PlayerObservation,
        cause: Cause,
        actor: Option<Actor>,
        mut extra: impl FnMut(&mut horizon_client::lan::provenance::View<'_>),
    ) {
        drop(before.token);
        let mut entities: Vec<_> = self
            .dropped
            .iter()
            .filter(|item| item.age != 5999 && !before.existing_dropped.contains(&item.id))
            .map(|item| item.id)
            .collect();
        let mut locations: horizon_client::fast_hash::FxHashMap<_, _> = entities
            .drain(..)
            .map(|id| (id, self.provenance_entity_uuid(id)))
            .collect();
        locations.extend(before.pickup);
        let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let dim = horizon_client::lan::provenance::dimension_id(self.dim.id());
        if let Some(host) = self.lan.as_mut()
            && let Some(index) = host.hub.guests.connection_index(before.conn)
        {
            host.hub.provenance_player_after_with_destroyed(
                index,
                &max_stack,
                cause,
                actor,
                &before.before,
                before.closed,
                if before.consumed_inputs {
                    &before.menu_inputs
                } else {
                    &[]
                },
                before.mint,
                |view| {
                    if let Some((id, uuid)) = before.mount
                        && let Some(mob) = self.mobs.iter_mut().find(|mob| mob.id == id)
                    {
                        provenance_mount(view, uuid, mob);
                    }
                    if let Some(holder) = before.holder {
                        provenance_holder(
                            view,
                            holder,
                            &mut self.armor_stands,
                            &mut self.item_frames,
                        );
                    }
                    if let Some(at) = before.pot {
                        let items = world_items!(self);
                        crate::game::saving::provenance_pot(view, &mut self.world, items, at);
                    }
                    for item in self.dropped.iter_mut() {
                        if let Some(&uuid) = locations.get(&item.id) {
                            view.stack(Location::Entity { uuid, slot: 0 }, &mut item.stack);
                        }
                    }
                    extra(view);
                    for &(x, y, z) in &before.blocks {
                        if let Some(block) = self.world.block_entities.get_mut(&(x, y, z)) {
                            for (slot, stack) in block.slots_mut().iter_mut().enumerate() {
                                view.slot(
                                    Location::Block {
                                        dim,
                                        pos: [x, y, z],
                                        slot: slot as u16,
                                    },
                                    stack,
                                );
                            }
                        }
                        if view.changed_ids() {
                            self.world.mark_dirty((x >> 4, z >> 4));
                        }
                    }
                },
            );
            self.flush_provenance_gone(index);
        }
    }

    pub(in crate::game) fn provenance_player_action<R>(
        &mut self,
        conn: u32,
        cause: Cause,
        action: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let before = self.provenance_player_before(conn, None);
        let result = action(self);
        if let Some(before) = before {
            self.provenance_player_after(before, cause, None);
        }
        result
    }

    pub(super) fn guest_tick_death(&mut self, gi: usize) {
        let removed = self.lan.as_mut().and_then(|host| {
            host.hub.guests.update(gi, |guest| {
                if !guest.tick_death() || guest.death_time != 20 {
                    return None;
                }
                let dimensions = guest.dimensions();
                Some((
                    guest.entity_id,
                    guest.position,
                    dimensions,
                    guest.death_canceled,
                ))
            })
        });
        if let Some((entity, position, dimensions, death_canceled)) = removed {
            self.lan_entity_event(entity, 60, position);
            self.death_poof(
                position,
                f64::from(dimensions.width),
                f64::from(dimensions.height),
            );
            if !death_canceled {
                self.guest_body_removed(gi);
            }
        }
    }

    /// `Player.remove` of a dead guest's body (`LivingEntity.tickDeath` on its twentieth
    /// death tick, or `PlayerList.respawn` before then; both remove it as `KILLED`):
    /// `InventoryMenu.removed` drops the cursor stack and the 2x2 grid where the body is
    /// (`AbstractContainerMenu.dropOrPlaceInInventory` drops for a removed player), whether
    /// keepInventory kept the inventory or not. Held stacks stay in custody exactly as
    /// `drop_inventory` leaves them in their slots through the death: a held cursor
    /// through `guest_return_held_cursor`, a held grid stack in its grid slot.
    pub(super) fn guest_body_removed(&mut self, gi: usize) {
        let cursor_held = self.guest_return_held_cursor(gi);
        let Some((conn, grid_held)) = self.lan.as_ref().map(|host| {
            let standing = host.hub.provenance_host();
            (
                host.hub.guests[gi].conn,
                host.hub.guests[gi]
                    .craft_grid
                    .iter()
                    .map(|slot| {
                        slot.as_ref().is_some_and(|stack| {
                            standing
                                .as_ref()
                                .is_some_and(|standing| standing.holds(stack))
                        })
                    })
                    .collect::<Vec<_>>(),
            )
        }) else {
            return;
        };
        let mut grid: Vec<ItemStack> = Vec::new();
        if let Some(host) = self.lan.as_mut() {
            grid = host.hub.guests.update(gi, |g| {
                g.craft_result = None;
                g.craft_grid
                    .iter_mut()
                    .zip(&grid_held)
                    .filter_map(|(slot, held)| if *held { None } else { slot.take() })
                    .collect()
            });
        }
        let mut stacks: Vec<ItemStack> = Vec::new();
        if !cursor_held {
            stacks.extend(self.guest_take_carried(gi));
        }
        stacks.extend(grid);
        if let Some(host) = self.lan.as_mut()
            && let Some(menus) = host.menus.get_mut(&conn)
        {
            *menus.crafting.inventory = None;
        }
        if !stacks.is_empty() {
            self.drop_guest_items(gi, stacks);
        }
    }

    /// The cursor's stack leaves a player who died or left. Quarantine keeps a held one
    /// with them: in a free slot, else on the cursor.
    pub(super) fn guest_drop_carried(&mut self, gi: usize) {
        if self.guest_return_held_cursor(gi) {
            return;
        }
        if let Some(c) = self.guest_take_carried(gi) {
            self.drop_guest_items(gi, vec![c]);
        }
    }

    /// The stack on the guest's own cursor, taken off it.
    pub(in crate::game) fn guest_take_carried(&mut self, gi: usize) -> Option<ItemStack> {
        self.with_own_items(gi, |host| {
            host.hub.guests.update(gi, |g| {
                g.retained_cursor = false;
                g.carried.take()
            })
        })?
    }

    /// Recover a held cursor intact on a live menu close. Keep it on the
    /// inventory cursor if every slot is occupied, and correct client prediction.
    pub(in crate::game) fn guest_return_held_cursor(&mut self, gi: usize) -> bool {
        let acting = self
            .lan
            .as_ref()
            .is_some_and(|host| self.lan_acting == Some(host.hub.guests[gi].conn));
        let carried = if acting {
            self.carried.as_ref()
        } else {
            self.lan
                .as_ref()
                .and_then(|host| host.hub.guests[gi].carried.as_ref())
        };
        let Some(stack) = carried else {
            return false;
        };
        if !self.quarantine_holds(stack) {
            return false;
        }
        let max = stack.max_stack_size(self.items());
        self.with_own_items(gi, |host| {
            host.hub.guests.update(gi, |guest| {
                if let Some(stack) = &guest.carried
                    && crate::game::place_whole_in_empty(&mut guest.inventory, max, stack)
                {
                    guest.carried = None;
                }
                guest.retained_cursor = guest.carried.is_some();
            });
            host.hub.send_inventory(gi);
        });
        true
    }

    /// `AbstractContainerMenu.removed`: what a closing player held on the
    /// cursor goes back into their inventory (`placeItemBackInInventory`,
    /// dropped only if it doesn't fit), and their client's cursor empties
    /// with the inventory it is sent.
    pub(in crate::game) fn guest_carried_back(&mut self, gi: usize) {
        if self.guest_return_held_cursor(gi) {
            self.guest_return_retained_inputs(gi);
            return;
        }
        if let Some(c) = self.guest_take_carried(gi) {
            self.lan_place_back(gi, vec![c]);
            self.guest_return_retained_inputs(gi);
            self.with_own_items(gi, |host| host.hub.send_inventory(gi));
        } else {
            self.guest_return_retained_inputs(gi);
        }
    }

    /// What a guest's menu gives back when it closes (`Player.drop(stack, false)`): each stack is thrown
    /// as the guest, so a mod's `item_toss` hears it.
    pub(in crate::game) fn drop_guest_items(&mut self, gi: usize, stacks: Vec<ItemStack>) {
        self.drop_guest_items_reporting(gi, stacks, false, |_, _| {});
    }

    /// What a click of the guest's menu threw out (a click outside the window, a throw key over a
    /// slot): `Player.drop(stack, true)`.
    pub(in crate::game) fn drop_guest_items_thrown(&mut self, gi: usize, stacks: Vec<ItemStack>) {
        self.drop_guest_items_reporting(gi, stacks, true, |_, _| {});
    }

    /// Throws each stack as the guest `gi`, the way the host's own drops go: through `Player.drop`, so the
    /// `item_toss` hook hears it, a cancel with `return_on_cancel` gives the stack back and the item entity
    /// has the guest as its thrower. `thrown_from_hand` is `Player.drop(stack, true)`, a click outside the
    /// window and a menu's throw; `false` is what a menu hands back when it closes. `spawned` hears each
    /// item's id (none for a toss a mod canceled).
    pub(super) fn drop_guest_items_reporting(
        &mut self,
        gi: usize,
        stacks: Vec<ItemStack>,
        thrown_from_hand: bool,
        mut spawned: impl FnMut(&mut Self, Option<u32>),
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let g = &host.hub.guests[gi];
        let conn = g.conn;
        let eye = [
            g.position[0],
            g.position[1] + g.eye_height() - f64::from(0.3f32),
            g.position[2],
        ];
        let (yaw, pitch) = (g.yaw, g.pitch);
        for stack in stacks {
            let kept = stack.clone();
            let thrown = self.as_guest_here(conn, |game| {
                if thrown_from_hand {
                    game.player_drop(stack)
                } else {
                    game.drop_stack_from_eyes(stack, false)
                }
            });
            let id = match thrown {
                Some(id) => id,
                // The guest could not be put in place (another turn is running): the stack is thrown
                // from where the guest stands, as before, rather than lost.
                None => {
                    let mut r = horizon_client::random_source::entity();
                    let v = horizon_client::entities::drop_motion(&mut r, yaw, pitch, false);
                    self.spawn_item(kept, eye, v, 40)
                }
            };
            spawned(self, id);
        }
    }

    /// Whether a block outline occludes the straight line from `eye` to `point`.
    pub(super) fn block_between(&self, eye: [f64; 3], point: [f64; 3]) -> bool {
        let d = [point[0] - eye[0], point[1] - eye[1], point[2] - eye[2]];
        let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if dist < 1e-9 {
            return false;
        }
        let dir = [d[0] / dist, d[1] / dist, d[2] / dist];
        self.clip_ray(eye, dir, dist).is_some_and(|h| {
            let hd = [
                h.point[0] - eye[0],
                h.point[1] - eye[1],
                h.point[2] - eye[2],
            ];
            let hit_dist = (hd[0] * hd[0] + hd[1] * hd[1] + hd[2] * hd[2]).sqrt();
            hit_dist < dist - 1e-6
        })
    }

    /// Aim the swapped-in player at an entity; returns where it aims and the
    /// eye. A boat, minecart, armor stand, item frame or painting is aimed at
    /// the point the client hit (the interact packet's location) when that
    /// is on it, else at its centre.
    pub(super) fn look_at_entity(
        &mut self,
        gi: usize,
        id: i32,
        location: Option<[f64; 3]>,
    ) -> Option<([f64; 3], [f64; 3])> {
        let eye = {
            let g = &self.lan.as_ref()?.hub.guests[gi];
            [g.position[0], g.position[1] + g.eye_height(), g.position[2]]
        };
        let object = || {
            let (lo, hi, origin) = self.object_target(id)?;
            let middle = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
            let Some(l) = location else {
                // Non-player passengers sit over the boat's middle. Aim low
                // at its near side so the ray meets the boat before them.
                let v = crate::game::wire_entity_id_to_u32(id);
                let carries = self.boats.iter().any(|b| b.id == v) && {
                    let mut occupied = false;
                    self.boat_mobs(v, |_| occupied = true);
                    occupied || self.general_riders(v).next().is_some()
                };
                if carries {
                    let near = |k: usize| eye[k].clamp(lo[k] + 0.01, hi[k] - 0.01);
                    return Some([near(0), lo[1] + 0.05, near(2)]);
                }
                return Some(middle);
            };
            let point = [0, 1, 2].map(|k| origin[k] + l[k]);
            // A little inside the box, so the ray from the eye meets it.
            let inside = [0, 1, 2].map(|k| {
                let margin = ((hi[k] - lo[k]) / 2.0).min(0.01);
                point[k].clamp(lo[k] + margin, hi[k] - margin)
            });
            let on = (0..3).all(|k| (point[k] - inside[k]).abs() < 0.1);
            Some(if on { inside } else { middle })
        };
        let mob_box = self
            .mobs
            .iter()
            .find(|m| m.id as i32 == id && !m.removed)
            .map(|m| {
                let b = m.bounds();
                let (mn, mx) = (b.min_position(), b.max_position());
                ([mn.x, mn.y, mn.z], [mx.x, mx.y, mx.z])
            });
        let centre = match mob_box {
            Some((lo, hi)) => visible_aim_point(eye, lo, hi, |p| self.block_between(eye, p)),
            None if self.object_target(id).is_some() => object()?,
            // A dragon part or an end crystal (game/mobs/dragon.rs).
            None => {
                let b = self.tracked_special_box(id)?;
                let (lo, hi) = (b.min_position(), b.max_position());
                [
                    (lo.x + hi.x) / 2.0,
                    (lo.y + hi.y) / 2.0,
                    (lo.z + hi.z) / 2.0,
                ]
            }
        };
        let d = [centre[0] - eye[0], centre[1] - eye[1], centre[2] - eye[2]];
        let horizontal = (d[0] * d[0] + d[2] * d[2]).sqrt();
        self.lan.as_mut()?.hub.guests.update(gi, |g| {
            g.yaw = (-d[0].atan2(d[2])).to_degrees() as f32;
            g.pitch = (-d[1].atan2(horizontal)).to_degrees() as f32;
        });
        Some((centre, eye))
    }

    /// `ServerGamePacketListenerImpl.handlePlayerAction` for STAB: the spear in
    /// the guest's main hand jabs once its charge allows it (with five ticks
    /// of tolerance). The guest's client is sent the dash Lunge gave them.
    pub(super) fn guest_jab(&mut self, conn: u32) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(g) = host.hub.guest(conn) else {
            return;
        };
        let at = g.position;
        if host.hub.recorder_active() {
            let yaw = g.yaw;
            let pitch = g.pitch;
            if let Some(host) = self.lan.as_mut() {
                host.hub.record_combat_event(
                    conn,
                    horizon_client::lan::prediction::window::CombatEventKind::Attack {
                        target_id: 0,
                        target_uuid: None,
                        target_kind: "jab".to_owned(),
                        target_pos: None,
                        attacker_pos: at,
                        yaw,
                        pitch,
                        jab: true,
                    },
                    None,
                    None,
                );
            }
        }
        let players = self.stab_players_for(conn);
        let sound = self
            .guest_hit_by(conn, |g| {
                if g.cannot_attack_with_item(g.attack_ticks, 5) {
                    None
                } else {
                    let outer = std::mem::replace(&mut g.stab_players, players);
                    let sound = g.jab();
                    g.stab_players = outer;
                    sound
                }
            })
            .flatten();
        self.land_player_stabs();
        // PiercingWeapon.makeSound: `playSound(causer, ...)`, so the guest's
        // own client plays it.
        if let Some(name) = sound {
            self.send_level_sound(LevelSound::new(name, at, 1.0, 1.0), Some(conn));
        }
    }

    /// An attack the checks refused, recorded without anything of its target.
    fn record_refused_attack(&mut self, gi: usize, target_id: i32) {
        if let Some(host) = self.lan.as_mut() {
            host.hub.record_rejected_attack(gi, target_id);
        }
    }

    /// Records a guest attack (`S::Attack`) for PvP/crystal ACW evidence when the recorder is on.
    pub(super) fn record_guest_attack(&mut self, conn: u32, gi: usize, target_id: i32, jab: bool) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if !host.hub.recorder_active() {
            return;
        }
        let Some(attacker) = host.hub.guests.get(gi) else {
            return;
        };
        let attacker_pos = attacker.position;
        let yaw = attacker.yaw;
        let pitch = attacker.pitch;
        let attacker_part = horizon_client::lan::prediction::window::Participant {
            uuid: attacker.uuid,
            name: attacker.name.clone(),
            entity_id: attacker.entity_id,
        };
        let mut target_uuid = None;
        let mut target_kind = String::new();
        let mut target_pos = None;
        let mut target_guest = None;
        if let Some(other) = host
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id == target_id && g.conn != conn && host.hub.here(g))
        {
            target_uuid = Some(other.uuid);
            target_kind = "minecraft:player".to_owned();
            target_pos = Some(other.position);
            target_guest = Some((
                other.conn,
                horizon_client::lan::prediction::window::Participant {
                    uuid: other.uuid,
                    name: other.name.clone(),
                    entity_id: other.entity_id,
                },
            ));
        } else if let Some(c) = self.crystals.iter().find(|c| c.id as i32 == target_id) {
            target_kind = "minecraft:end_crystal".to_owned();
            target_pos = Some([c.position.x, c.position.y, c.position.z]);
        } else if let Some(m) = self
            .mobs
            .iter()
            .find(|m| m.id as i32 == target_id && !m.removed)
        {
            target_kind = m.kind.id.clone();
            target_pos = Some([m.position.x, m.position.y, m.position.z]);
        }
        let focus = if target_guest.is_some() || target_kind == "minecraft:end_crystal" {
            target_pos.map(|p| {
                [
                    p[0].floor() as i32,
                    p[1].floor() as i32,
                    p[2].floor() as i32,
                ]
            })
        } else {
            None
        };
        let other_part = target_guest.as_ref().map(|(_, p)| p.clone());
        if let Some(host) = self.lan.as_mut() {
            host.hub.record_combat_event(
                conn,
                horizon_client::lan::prediction::window::CombatEventKind::Attack {
                    target_id,
                    target_uuid,
                    target_kind,
                    target_pos,
                    attacker_pos,
                    yaw,
                    pitch,
                    jab,
                },
                focus,
                other_part,
            );
            if let Some((victim_conn, _)) = target_guest {
                host.hub.record_note_combatant(victim_conn, attacker_part);
            }
        }
    }

    /// `WorldBorder.isWithinBounds(target.blockPosition())` for an entity of this box:
    /// the block its feet are in (the box's bottom centre).
    pub(super) fn inside_border(&self, target: &Aabb) -> bool {
        let feet = target.bottom_center();
        self.border.contains(feet.x.floor(), feet.z.floor())
    }

    /// `Level.getEntityOrPart(id).getBoundingBox()` for a guest's attack or
    /// interaction: the host, another player, a mob, a vehicle or object (a boat,
    /// a minecart, an armour stand, an item frame, a painting or the level's own
    /// `minecraft:interaction`), a dragon part or crystal, a projectile. None for
    /// an id the level doesn't have (the handlers then find nothing either).
    pub(in crate::game) fn guest_target_box(&self, gi: usize, id: i32) -> Option<Aabb> {
        let host = self.lan.as_ref()?;
        let viewer = &host.hub.guests[gi];
        let conn = viewer.conn;
        if let Some(g) = host.hub.guests.simulation_iter().find(|g| {
            g.entity_id == id
                && g.conn != conn
                && host.hub.here(g)
                && host.hub.viewer_sees_guest(viewer, g)
        }) {
            return Some(g.bounds());
        }
        // A mob discarded earlier this tick waits in the list for the creature pass, but
        // `ServerLevel.getEntityOrPart` no longer finds it.
        if let Some(m) = self.mobs.iter().find(|m| m.id as i32 == id && !m.removed) {
            return Some(m.bounds());
        }
        if let Some((lo, hi, _)) = self.object_target(id) {
            return Some(Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            ));
        }
        if let Some(b) = self.tracked_special_box(id) {
            return Some(b);
        }
        if !self.resident_entities.general.rows.is_empty()
            && let Some(target @ crate::game::commands::Target::General(_)) = self.level_entity(id)
        {
            return self.selector_target_bounds(target);
        }
        if let Some(knot) = self.knot_at_id(id) {
            let knot = horizon_client::mobs::leash::knot_state(knot);
            let p = knot.position;
            let half = knot.width / 2.0;
            return Some(Aabb::new(
                Vec3::new(p.x - half, p.y, p.z - half),
                Vec3::new(p.x + half, p.y + knot.height, p.z + half),
            ));
        }
        self.creatures
            .projectiles
            .iter()
            .find(|p| p.id != 0 && p.id as i32 == id)
            .map(|p| p.bounds())
    }

    /// The fence of the knot whose entity id is `id` (`lan_assign_ids`).
    pub(super) fn knot_at_id(&self, id: i32) -> Option<[i32; 3]> {
        self.knot_ids
            .iter()
            .find(|&(_, &knot)| knot as i32 == id)
            .map(|(&fence, _)| fence)
    }

    /// `ServerGamePacketListenerImpl.handleUseItemOn` for guest `conn` (at `gi`) clicking
    /// `hit` with `hand`, after the packet's sequence is acknowledged: reach, the hit's place in
    /// its block, the build height, spawn protection and the border, then
    /// `ServerPlayerGameMode.useItemOn`, and the blocks the client predicted sent back. True
    /// when the use consumed (`InteractionResult` a success or a consume). A fake player's
    /// `PlayerRef::perform_action` runs it as the packet does.
    pub(in crate::game) fn guest_use_item_on(
        &mut self,
        conn: u32,
        gi: usize,
        hit: Hit,
        hand: Hand,
    ) -> Result<bool, ActionRefused> {
        let mut consumed = false;
        let Some(host) = self.lan.as_mut() else {
            return Err(ActionRefused::Stale);
        };
        // handleUseItemOn: within reach, then the hit point within
        // a block of the block's centre (logged when it isn't).
        let context = &host.hub.loop_context;
        if !host
            .hub
            .guests
            .update(gi, |g| g.may_reach_block(context, hit.pos))
        {
            // The client may have predicted this placement and consumed the
            // held block locally; the acknowledgement only undoes predicted
            // blocks, so resend the authoritative inventory to restore the
            // held stack (a mod shortening reach can refuse a block the
            // client predicted in reach).
            host.hub.send_inventory(gi);
            return Err(ActionRefused::OutOfReach);
        }
        let inside = (0..3).all(|k| (hit.point[k] - f64::from(hit.pos[k]) - 0.5).abs() < 1.0000001);
        if !inside {
            let d = horizon_core::java_number::double_to_string;
            let at = |k: usize| d(hit.point[k]);
            let line = format!(
                "Rejecting UseItemOnPacket from {}: Location ({}, {}, {}) too far away from hit block BlockPos{{x={}, y={}, z={}}}.",
                host.hub.guests[gi].name,
                at(0),
                at(1),
                at(2),
                hit.pos[0],
                hit.pos[1],
                hit.pos[2]
            );
            self.lan_log_event(horizon_client::lan::hub::HostEvent::Warn(line));
            return Err(ActionRefused::OutOfReach);
        }
        if self.refuse_quarantined_hand(gi, hand) {
            if let Some(host) = self.lan.as_mut() {
                for pos in [hit.pos, hit.beside()] {
                    host.hub.send_block_correction(conn, &self.world, pos);
                }
            }
            return Ok(false);
        }
        let (spectator, awaiting) = self.lan.as_mut().map_or((false, false), |host| {
            host.hub.guests.update(gi, |g| {
                // The state when the packet was read, when it came as one (`use_on_waits`).
                let awaiting = g
                    .use_on_waiting
                    .take()
                    .unwrap_or(g.awaiting_teleport.is_some());
                (g.spectator(), awaiting)
            })
        });
        let face = hit.face;
        // handleUseItemOn: above or below the world nothing is used and
        // the player is told the limit (the blocks are not resent);
        // under spawn protection nothing is used or placed; the player
        // is told and the blocks below go back. mayInteract: nothing is
        // used on a block outside the world border either. Nor while a
        // teleport waits for the client's acceptance
        // (`awaitingPositionFromClient`): the blocks go back as well.
        let min_y = self.world.shape.min_y;
        let max_y = self.world.shape.max_y() - 1;
        if hit.pos[1] > max_y {
            self.build_limit_message(conn, true, max_y);
            return Err(ActionRefused::Protected);
        }
        if hit.pos[1] < min_y {
            self.build_limit_message(conn, false, min_y);
            return Err(ActionRefused::Protected);
        }
        let mut refused = None;
        let mut resync = false;
        if self.under_spawn_protection(gi, hit.pos) {
            self.spawn_protection_message(conn, hit.pos);
            refused = Some(ActionRefused::Protected);
        } else if !awaiting
            && self
                .border
                .contains(f64::from(hit.pos[0]), f64::from(hit.pos[2]))
        {
            if spectator && self.spectator_use_portal(conn, gi, hit.pos) {
                return Ok(true);
            }
            let logged = self.world.block_log.as_ref().map_or(0, Vec::len);
            let heard = self.audio.capture.as_ref().map_or(0, Vec::len);
            let used = self
                .as_guest_at(gi, conn, |g| {
                    let attempt = g.was_block_placement_attempt(hand);
                    let saved = (g.forced_hit, g.guest_use);
                    g.forced_hit = Some(hit);
                    g.guest_use = Some(GuestUse::OnBlock(hand));
                    let swings = g.swings_started;
                    let predicted = g.predicted_swings;
                    // A route that never reaches `use_hand` leaves this as it was.
                    let failed_before = std::mem::replace(&mut g.use_failed, false);
                    let (consumed, failed) = g.with_block_use_original(hand, |g| {
                        let consumed = matches!(g.use_item(), Ok(Some(_)));
                        if consumed && !g.use_failed {
                            g.finish_block_use(hit.pos, hand);
                        }
                        (consumed, g.use_failed)
                    });
                    g.use_failed |= failed_before;
                    (g.forced_hit, g.guest_use) = saved;
                    reset_use_attack_strength(&mut g.attack_ticks, swings, g.swings_started);
                    (
                        g.swings_started != swings && g.predicted_swings == predicted,
                        consumed,
                        attempt,
                        failed,
                    )
                })
                .ok();
            resync =
                used.is_some_and(|(_, consumed, attempt, failed)| attempt && (!consumed || failed));
            consumed = used.is_some_and(|u| u.1);
            let swung = used.map(|u| u.0);
            self.lan_swing_back(conn, swung);
            self.guest_use_sounds(conn, Some(hit.pos), logged, heard);
            // A placement that did nothing at the top or bottom of the
            // world says why. Vanilla asks twice for the top (once
            // before the swing, once in the check that also has the
            // bottom), so a player there is told twice.
            if let Some((_, false, true, _)) = used {
                if face == [0, 1, 0] && hit.pos[1] >= max_y {
                    self.build_limit_message(conn, true, max_y);
                    self.build_limit_message(conn, true, max_y);
                } else if face == [0, -1, 0] && hit.pos[1] <= min_y {
                    self.build_limit_message(conn, false, min_y);
                }
            }
        } else {
            self.build_limit_message(conn, true, max_y);
            refused = Some(ActionRefused::Protected);
        }
        // The client predicted a result: correct it with what really is.
        let Some(host) = self.lan.as_mut() else {
            return refused.map_or(Ok(consumed), Err);
        };
        for pos in [hit.pos, hit.beside()] {
            host.hub.send_block_correction(conn, &self.world, pos);
        }
        // The client may have shrunk its stack for a placement that didn't happen.
        if (resync || refused.is_some())
            && let Some(gi) = self.guest_index(conn)
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.send_inventory(gi);
        }
        refused.map_or(Ok(consumed), Err)
    }

    /// `ServerGamePacketListenerImpl.handleUseItem` for guest `conn` (at `gi`) using the item in
    /// `hand`, after the packet's sequence is acknowledged: the rotation the client sent, if any
    /// (`absSnapRotationTo`), a spawn egg's own `mayInteract`, then `ServerPlayerGameMode.useItem`.
    /// True when the use consumed (`InteractionResult` a success or a consume). A fake player's
    /// `PlayerRef::perform_action` runs it as the packet does, with no rotation.
    pub(in crate::game) fn guest_use_item(
        &mut self,
        conn: u32,
        gi: usize,
        hand: Hand,
        rotation: Option<(f32, f32)>,
    ) -> Result<bool, ActionRefused> {
        if self.refuse_quarantined_hand(gi, hand) {
            return Ok(false);
        }

        let Some(host) = self.lan.as_ref() else {
            return Err(ActionRefused::Stale);
        };
        // ServerPlayerGameMode.useItem: a spectator's use passes.
        if host.hub.guests[gi].spectator() {
            return Ok(false);
        }
        // What the anticheat makes of a Riptide trident raised, whatever the server's copy does.
        self.guest_riptide_used(conn, hand == Hand::Off);
        // handleUseItem: the client's rotation (Mth.wrapDegrees, then
        // absSnapRotationTo, which sends nothing back), then the item alone. What it looked at a
        // moment ago (a block, a mob) is UseItemOn's or Interact's.
        let Some(host) = self.lan.as_mut() else {
            return Err(ActionRefused::Stale);
        };
        host.hub.snap_rotation(gi, rotation);
        let g = &host.hub.guests[gi];
        // SpawnEggItem.use calls ServerLevel.mayInteract at its own
        // fluid ray's position, unlike useOn's packet-supplied block:
        // spawn protection, then the world border.
        let held = if hand == Hand::Off {
            g.offhand.as_ref()
        } else {
            g.inventory.get(g.selected).and_then(Option::as_ref)
        };
        if held.is_some_and(|s| {
            horizon_client::block_entity_item::is_spawn_egg(s, world_items!(self).get(&s.item))
        }) {
            let hit = self
                .as_guest_at(gi, conn, |g| g.with_hand(hand, |g| g.spawn_egg_fluid_hit()))
                .ok()
                .flatten();
            if hit.is_some_and(|h| {
                self.under_spawn_protection(gi, h.pos)
                    || !self
                        .border
                        .contains(f64::from(h.pos[0]), f64::from(h.pos[2]))
            }) {
                return Err(ActionRefused::Protected);
            }
        }
        let placed = self.blocks_placed;
        let logged = self.world.block_log.as_ref().map_or(0, Vec::len);
        let heard = self.audio.capture.as_ref().map_or(0, Vec::len);
        let used = self
            .as_guest_at(gi, conn, |g| {
                // A horn's sound, inline instruments included.
                let horn = g.with_hand(hand, |g| {
                    let held = g.held()?;
                    g.items().instrument(held).map(|i| i.sound)
                });
                let saved = g.guest_use;
                g.guest_use = Some(GuestUse::Item(hand));
                let swings = g.swings_started;
                let predicted = g.predicted_swings;
                let consumed = matches!(g.use_item(), Ok(Some(_)));
                g.guest_use = saved;
                reset_use_attack_strength(&mut g.attack_ticks, swings, g.swings_started);
                (
                    g.swings_started != swings && g.predicted_swings == predicted,
                    horn,
                    consumed,
                )
            })
            .ok();
        let (swung, horn, consumed) = match used {
            Some((swung, horn, consumed)) => (Some(swung), horn, consumed),
            None => (None, None, false),
        };
        self.lan_swing_back(conn, swung);
        if self.blocks_placed != placed {
            self.guest_use_sounds(conn, None, logged, heard);
        }
        self.guest_instrument_sound(conn, heard, horn);
        Ok(consumed)
    }

    /// `handleInteract`'s entity use for a guest or the persistent fake: the border and
    /// interaction range, then that entity and hand only, never an air-use fallback.
    pub(in crate::game) fn guest_interact(
        &mut self,
        conn: u32,
        gi: usize,
        id: i32,
        hand: Hand,
        location: [f64; 3],
    ) -> Result<bool, ActionRefused> {
        // An armor stand or an item frame swaps a stack with the hand: the ledger sees both
        // sides, so the stack's move off the entity is proven.
        let observation = self.provenance_holder_before(conn, id);
        let used = self.guest_interact_unobserved(conn, gi, id, hand, location);
        if let Some(observation) = observation {
            self.provenance_player_after(observation, Cause::Place, None);
        }
        used
    }

    fn guest_interact_unobserved(
        &mut self,
        conn: u32,
        gi: usize,
        id: i32,
        hand: Hand,
        location: [f64; 3],
    ) -> Result<bool, ActionRefused> {
        if self.refuse_quarantined_hand(gi, hand) {
            return Ok(false);
        }

        if let Some(target) = self.guest_target_box(gi, id) {
            if !self.inside_border(&target) {
                return Err(ActionRefused::Protected);
            }
            if self.as_guest_at(gi, conn, |g| {
                g.within_entity_interaction_range(&target, 3.0)
            }) != Ok(true)
            {
                return Err(ActionRefused::OutOfReach);
            }
        } else {
            return Err(ActionRefused::InvalidTarget);
        }
        // LeashFenceKnotEntity.interact: a knot has no entity here, only its fence.
        if let Some(knot) = self.knot_at_id(id) {
            let used = self
                .as_guest_at(gi, conn, |g| {
                    let swings = g.swings_started;
                    let consumed = g.with_use_animations(|g| {
                        g.with_hand(hand, |g| !g.held_on_cooldown() && g.use_knot(knot, true))
                    });
                    reset_use_attack_strength(&mut g.attack_ticks, swings, g.swings_started);
                    (g.swings_started != swings, consumed)
                })
                .ok();
            self.lan_swing_back(conn, used.map(|u| u.0));
            return Ok(used.is_some_and(|u| u.1));
        }
        let host = self.lan.as_ref().ok_or(ActionRefused::Stale)?;
        let before = host.hub.guests[gi].vehicle;
        // Packet interactions aim the server's ray at the clicked entity. A fake already
        // supplies its own viewpoint; its explicit target must not change that rotation.
        if !host.hub.guests[gi].is_fake() && self.look_at_entity(gi, id, Some(location)).is_none() {
            return Ok(false);
        }
        let target = InteractTarget { id, location };
        let used = self
            .as_guest_at(gi, conn, |g| {
                let saved = g.guest_use;
                let failed = std::mem::replace(&mut g.use_failed, false);
                g.guest_use = Some(GuestUse::Entity(hand, target));
                let swings = g.swings_started;
                let consumed = matches!(g.use_item(), Ok(Some(_))) && !g.use_failed;
                g.guest_use = saved;
                g.use_failed = failed;
                reset_use_attack_strength(&mut g.attack_ticks, swings, g.swings_started);
                (g.swings_started != swings, consumed)
            })
            .ok();
        self.lan_swing_back(conn, used.map(|u| u.0));
        self.guest_boarded(conn, before);
        Ok(used.is_some_and(|u| u.1))
    }

    /// `ServerGamePacketListenerImpl.handleAttack` for guest `conn` (at `gi`) hitting
    /// entity `id`: the border and the attack range, the native mods' `attack_entity`, then
    /// `Player.attack` for a player, a mob or another entity, and the deflection of a fireball,
    /// a wind charge or a shulker bullet. True when the blow landed. A fake player's
    /// `PlayerRef::perform_action` runs it as the packet does.
    pub(in crate::game) fn guest_attack(
        &mut self,
        conn: u32,
        gi: usize,
        id: i32,
    ) -> Result<bool, ActionRefused> {
        if self.refuse_quarantined_hand(gi, Hand::Main) {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }

        let Some(host) = self.lan.as_ref() else {
            return Err(ActionRefused::Stale);
        };
        let attacker = &host.hub.guests[gi];
        if attacker.spectator() {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        // Reject hidden targets and vanished attackers before range checks or hooks.
        if host.hub.guests.iter().any(|g| {
            g.entity_id == id
                && g.conn != conn
                && host.hub.here(g)
                && !host.hub.guests_can_melee(attacker, g)
        }) {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        // handleAttack: a target inside the world border, then
        // `isWithinAttackRange(mainHandItem, box, 3.0)` before anything else, players,
        // mobs, objects and fireballs alike.
        if let Some(target) = self.guest_target_box(gi, id) {
            if !self.inside_border(&target) {
                self.record_refused_attack(gi, id);
                return Err(ActionRefused::Protected);
            }
            if self.as_guest_at(gi, conn, |g| g.within_attack_range(&target)) != Ok(true) {
                self.record_refused_attack(gi, id);
                return Err(ActionRefused::OutOfReach);
            }
        }
        // `handleAttack`, next: a main hand with a `PIERCING_WEAPON` ends
        // the attack here, before the invalid-target disconnect in
        // `guest_attack_stops` — a spear only jabs, through the Stab
        // player action (`guest_jab`), so a raw Attack packet naming a
        // mob, a player or a fireball lands nothing.
        let held = self.as_guest_at(gi, conn, |g| {
            // With the 5 ticks a client may be ahead.
            let too_early = g.cannot_attack_with_item(g.attack_ticks, 5);
            (g.holds_piercing_weapon(), too_early)
        });
        let (pierces, too_early) = held.unwrap_or_default();
        if pierces {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        if self.guest_attack_stops(gi, id) {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        // `handleAttack`, last: an item that has to charge first.
        if too_early {
            self.record_refused_attack(gi, id);
            return Ok(false);
        }
        self.guest_player_attack(conn, gi, id, true)
            .map_err(|refused| match refused {
                mod_api::AttackRefused::Stale | mod_api::AttackRefused::OtherLevel => {
                    ActionRefused::Stale
                }
                mod_api::AttackRefused::Busy => ActionRefused::Busy,
                _ => ActionRefused::InvalidTarget,
            })
    }

    /// `Player.attack(target)` for guest `conn` (at `gi`) hitting entity `id`.
    /// Both the packet path (`guest_attack`, with `packet_reach = true`) and `PlayerRef::attack`
    /// (`packet_reach = false`, under an unswung `Acting` guard) run through here.
    pub(in crate::game) fn guest_player_attack(
        &mut self,
        conn: u32,
        gi: usize,
        id: i32,
        packet_reach: bool,
    ) -> Result<bool, mod_api::AttackRefused> {
        use mod_api::AttackRefused;
        // Native mods, where Player.attack starts: the global `attack_entity`,
        // then the held item's `on_left_click_entity` Part. A canceled blow
        // does nothing (game/native_hooks.rs).
        let Some(host) = self.lan.as_ref() else {
            return Err(AttackRefused::Stale);
        };
        let attacker = &host.hub.guests[gi];
        let target_entity = if let Some(g) = host
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id == id && g.conn != conn && host.hub.here(g))
        {
            if !host.hub.guests_can_melee(attacker, g) {
                if packet_reach {
                    self.record_refused_attack(gi, id);
                }
                return Ok(false);
            }
            Some((None, "minecraft:player".to_owned(), g.position))
        } else {
            // The mod hooks hear no natural fence knot (#13036).
            self.level_entity(id)
                .filter(|t| !matches!(t, crate::game::commands::Target::Knot(_)))
                .map(|t| {
                    (
                        Some(t),
                        self.target_type(t),
                        self.target_position(t).unwrap_or_default(),
                    )
                })
        };
        if let Some((target_opt, kind, at)) = target_entity {
            if self.as_guest_at(gi, conn, |g| {
                let mut canceled = false;
                let dimension = g.dim.id();
                g.native_attack_entity(dimension, id, &kind, at, &mut canceled);
                canceled || g.native_left_click_entity_event(id, &kind)
            }) == Ok(true)
            {
                if packet_reach {
                    self.record_refused_attack(gi, id);
                }
                return Ok(false);
            }
            // `Player.cannotAttack`: `!target.isAttackable()` stops the attack cleanly.
            if let Some(target) = target_opt
                && !self.entity_is_attackable(target)
            {
                if packet_reach {
                    self.record_refused_attack(gi, id);
                }
                return Ok(false);
            }
            // ServerGamePacketListenerImpl.handleAttack names the entity.
            // Revalidate after hooks, never pick a different target by ray.
            use crate::game::commands::Target;
            if let Some(named @ (Target::Tnt(_) | Target::General(_))) = target_opt {
                if self.level_entity(id) == Some(named) {
                    if packet_reach {
                        self.record_guest_attack(conn, gi, id, false);
                    }
                    let _ = self.as_guest_at(gi, conn, |g| {
                        if let Target::Tnt(tnt) = named {
                            g.attack_primed_tnt(tnt);
                        } else {
                            let ((_, scale, _, _), admitted) = g.melee_damage_with_admission(
                                &kind,
                                false,
                                Some(crate::game::wire_entity_id_to_u32(id)),
                            );
                            g.attack_nonliving_without_damage(&kind, scale, admitted);
                        }
                    });
                    return Ok(!packet_reach);
                }
                if packet_reach {
                    self.record_refused_attack(gi, id);
                }
                return Ok(false);
            }
        }
        // Every refusal is behind: only now does the recorder learn who and where the
        // target of a guest's own packet is.
        if packet_reach {
            self.record_guest_attack(conn, gi, id, false);
        }
        // `Interaction.skipAttackInteraction` keeps the blow on itself, and
        // `Player.attack` for it is not ported: re-picking the crosshair here
        // must not find a mob behind the interaction's box (#19010).
        if let Ok(id) = u32::try_from(id)
            && self
                .others
                .iter()
                .any(|o| o.id == id && o.interaction.is_some())
        {
            return Ok(false);
        }
        if let Some(victim) = self.pvp_victim(conn, id) {
            if let Ok(Some(strike)) = self.as_guest_at(gi, conn, |g| g.pvp_strike(id as u32))
                && let Some(dealt) = self.pvp_land(victim, &strike)
            {
                let target = self.pvp_smash_target(victim);
                let sent = self
                    .as_guest_at(gi, conn, |g| g.pvp_hit_after(&dealt, target, &strike))
                    .ok()
                    .flatten();
                self.send_guest_motion(conn, sent);
                return Ok(true);
            }
            return Ok(!packet_reach);
        }
        // A ghast's fireball or a wind charge: turned along the guest's own
        // view (ServerGamePacketListenerImpl.handleInteract, then
        // Player.attack's AIM_DEFLECT).
        if let Some(i) = self
            .creatures
            .projectiles
            .iter()
            .position(|p| p.id != 0 && p.id as i32 == id && self.attackable_projectile(p))
        {
            return Ok(self.as_guest_at(gi, conn, |g| {
                if packet_reach && !g.within_interaction_range(i) {
                    return false;
                }
                if matches!(
                    g.creatures.projectiles[i].kind,
                    horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. }
                ) {
                    g.hit_shulker_bullet(i);
                } else {
                    g.deflect(i);
                }
                true
            }) == Ok(true));
        }
        if let Some(index) = self
            .mobs
            .iter()
            .position(|m| m.id as i32 == id && !m.removed && m.alive())
            .filter(|_| self.dragon.get(id as u32).is_none())
        {
            let Some(host) = self.lan.as_ref() else {
                return Err(AttackRefused::Stale);
            };
            if host.hub.guests[gi].vehicle == Some(self.mobs[index].id) {
                return Ok(false);
            }
            // A mace's smash sets the attacker's velocity and sends it at once, before the
            // Wind Burst's push (MaceItem.hurtEnemy, then the post-attack effects).
            let sent = self
                .as_guest_at(gi, conn, |g| {
                    let marked = g
                        .player
                        .as_mut()
                        .is_some_and(|p| std::mem::take(&mut p.health.sync_velocity));
                    g.attack_mob(index);
                    g.swing_arm();
                    let p = g.player.as_mut()?;
                    let sent = std::mem::replace(&mut p.health.sync_velocity, marked);
                    sent.then_some(p.velocity)
                })
                .ok()
                .flatten();
            self.send_guest_motion(conn, sent);
            // The mob now answers to this guest (game/network/lan_mobs.rs).
            if let Ok(id) = u32::try_from(id)
                && let Some(host) = self.lan.as_ref()
                && host.hub.guests[gi].participates_in_player_simulation()
            {
                self.bind_mob_attacker(id, Some(conn));
            }
            return Ok(true);
        }
        let Some(host) = self.lan.as_ref() else {
            return Err(AttackRefused::Stale);
        };
        let (old_yaw, old_pitch) = (host.hub.guests[gi].yaw, host.hub.guests[gi].pitch);
        let boat = self.boats.iter().position(|boat| boat.id as i32 == id);
        if !packet_reach && boat.is_none() {
            return self
                .as_guest_at(gi, conn, |g| g.strike_named_special(id as u32))
                .map_err(|_| AttackRefused::Stale)?;
        }
        // A packet names its target already. Keep the attacker's actual yaw
        // for the boat's knockback instead of aiming a ray at its center.
        if boat.is_none() && self.look_at_entity(gi, id, None).is_none() {
            return Err(AttackRefused::Unsupported);
        }
        // A mace's smash sets the attacker's velocity and sends it at once, before the
        // Wind Burst's push (MaceItem.hurtEnemy, then the post-attack effects).
        let sent = self
            .as_guest_at(gi, conn, |g| {
                let marked = g
                    .player
                    .as_mut()
                    .is_some_and(|p| std::mem::take(&mut p.health.sync_velocity));
                if let Some(index) = boat {
                    g.strike_boat(index);
                    g.swing_arm();
                } else {
                    g.attack();
                }
                let p = g.player.as_mut()?;
                let sent = std::mem::replace(&mut p.health.sync_velocity, marked);
                sent.then_some(p.velocity)
            })
            .ok()
            .flatten();
        self.send_guest_motion(conn, sent);
        // The mob now answers to this guest (game/network/lan_mobs.rs).
        if let Ok(id) = u32::try_from(id)
            && let Some(host) = self.lan.as_ref()
            && host.hub.guests[gi].participates_in_player_simulation()
        {
            self.bind_mob_attacker(id, Some(conn));
        }
        let Some(host) = self.lan.as_mut() else {
            return Err(AttackRefused::Stale);
        };
        {
            let value = old_yaw;
            host.hub.guests.update(gi, |guest| guest.yaw = value);
        }
        {
            let value = old_pitch;
            host.hub.guests.update(gi, |guest| guest.pitch = value);
        }
        Ok(true)
    }
}

fn provenance_mount(
    view: &mut horizon_client::lan::provenance::View<'_>,
    uuid: u128,
    mob: &mut horizon_client::mobs::Mob,
) {
    for slot in [
        horizon_items::equipment::SADDLE,
        horizon_items::equipment::BODY,
    ] {
        view.slot(
            Location::Entity {
                uuid,
                slot: slot as u16,
            },
            &mut mob.extra.equipment[slot],
        );
    }
    for (slot, stack) in mob.extra.items.iter_mut().enumerate() {
        view.slot(
            Location::Entity {
                uuid,
                slot: 256 + slot as u16,
            },
            stack,
        );
    }
}

/// The slots of the armor stand or item frame `id`, as its entity census reports them.
fn provenance_holder(
    view: &mut horizon_client::lan::provenance::View<'_>,
    (id, uuid): (u32, u128),
    stands: &mut horizon_client::join_seq::JoinList<horizon_client::entities::ArmorStand>,
    frames: &mut horizon_client::join_seq::JoinList<horizon_client::entities::ItemFrame>,
) {
    if let Some(stand) = stands.iter_mut().find(|stand| stand.id == id) {
        for (slot, stack) in stand.equipment.iter_mut().enumerate() {
            view.slot(
                Location::Entity {
                    uuid,
                    slot: slot as u16,
                },
                stack,
            );
        }
    }
    if let Some(frame) = frames.iter_mut().find(|frame| frame.id == id) {
        view.slot(Location::Entity { uuid, slot: 0 }, &mut frame.item);
    }
}

fn provenance_menu_inputs(
    view: &mut horizon_client::lan::provenance::View<'_>,
    player: u128,
    slots: &mut [Option<ItemStack>],
) {
    for (slot, stack) in slots.iter_mut().enumerate() {
        view.slot(
            Location::PlayerSlot {
                player,
                slot: 270 + slot as u16,
            },
            stack,
        );
    }
}

#[cfg(test)]
fn test_ledger() -> (
    tempfile::TempDir,
    std::sync::Arc<dyn horizon_core::provenance::Sink>,
) {
    use horizon_core::provenance::Loaded;
    let dir = tempfile::tempdir().unwrap();
    let Loaded::Active(sink) =
        horizon_antidupe::load_from_server_toml("[antidupe]\nenabled=true\nlog=''", dir.path())
    else {
        panic!("expected ledger");
    };
    (dir, sink)
}

#[cfg(test)]
mod provenance_tests {
    use super::*;
    use horizon_client::{
        lan::provenance::ProvenanceHost,
        mobs::{Mob, MobTypes},
    };
    use horizon_core::provenance::{AlertKind, Loaded, Pass, Place};
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn provenance_unchanged_nested_turn_does_not_allocate() {
        let (_dir, sink) = test_ledger();
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan.as_mut().unwrap().hub.set_provenance(Some(sink));
            game.as_guest(12, |game| {
                game.as_guest(13, |_| {}).unwrap();
                assert_eq!(game.provenance_finished_guests.capacity(), 0);
                game.as_guest(13, |game| {
                    game.inventory[0] = Some(ItemStack::new("minecraft:diamond_sword", 1));
                })
                .unwrap();
                assert_eq!(game.provenance_finished_guests, [13]);
            })
            .unwrap();
            assert!(game.provenance_finished_guests.is_empty());
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert!(guest.inventory[0].as_ref().unwrap().stack_id.is_tracked());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_totem_use_consumes_the_offhand_identity() {
        use horizon_core::provenance::{Census, Origin};
        let (_dir, sink) = test_ledger();
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.as_guest(12, |game| {
                game.offhand = Some(ItemStack::new("minecraft:totem_of_undying", 1));
            })
            .unwrap();
            let guest = |game: &Game<'_>| {
                game.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .offhand
                    .clone()
            };
            let original = guest(game).unwrap();
            assert!(original.stack_id.is_tracked());
            game.as_guest(12, |game| {
                game.player.as_mut().unwrap().health.totem_used = true
            })
            .unwrap();
            assert!(guest(game).is_none());
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");
            sink.census(&Census {
                tick: 1,
                pass: Pass::Load,
                place: Place::Player(12),
                held: &[Held {
                    at: Location::PlayerSlot {
                        player: 12,
                        slot: 150,
                    },
                    id: original.stack_id,
                    item: original.item,
                    count: 1,
                    max: 1,
                    origin: Origin::Kept,
                }],
            });
            sink.alerts(&mut alerts);
            assert_eq!(alerts.len(), 1, "{alerts:?}");
            assert!(
                matches!(alerts[0].kind, AlertKind::Resurrection)
                    && alerts[0].detail.contains("terminal")
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_guest_disappearance_is_soft_and_attributed_uses_are_terminal() {
        use horizon_core::provenance::Origin;
        let (_dir, sink) = test_ledger();
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.build_registries();
            game.set_allow_commands(true);
            let get = |game: &Game<'_>| {
                game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory[0]
                    .clone()
                    .unwrap()
            };
            game.as_guest(12, |game| {
                game.inventory[0] = Some(ItemStack::new("minecraft:diamond_sword", 1))
            })
            .unwrap();
            let sword = get(game);
            assert!(sword.stack_id.is_tracked());
            game.as_guest(12, |game| game.inventory[0] = None).unwrap();
            game.as_guest(12, |game| game.inventory[1] = Some(sword.clone()))
                .unwrap();
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");

            for item in [
                "minecraft:potion",
                "minecraft:powder_snow_bucket",
                "minecraft:diamond_pickaxe",
                "minecraft:diamond_axe",
                "minecraft:diamond_helmet",
            ] {
                let armor = item == "minecraft:diamond_helmet";
                let current = |game: &Game<'_>| {
                    let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                    if armor {
                        guest.armor[0].clone()
                    } else {
                        guest.inventory[0].clone()
                    }
                };
                game.as_guest(12, |game| {
                    game.selected = 0;
                    if armor {
                        game.armor[0] = Some(ItemStack::new(item, 1));
                    } else {
                        game.inventory[0] = Some(ItemStack::new(item, 1));
                    }
                })
                .unwrap();
                let used = current(game).unwrap();
                assert!(used.stack_id.is_tracked(), "{item}");
                match item {
                    "minecraft:diamond_axe" => assert!(game.as_console(|game| {
                        game.run_command("clear guest12 minecraft:diamond_axe")
                    })),
                    _ => {
                        game.as_guest(12, |game| match item {
                            "minecraft:powder_snow_bucket" => {
                                game.world.chunks.insert(
                                    (0, 0),
                                    Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
                                );
                                game.block_ticks
                                    .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                                    .unwrap();
                                let stone = game
                                    .pack
                                    .assets
                                    .registry
                                    .default_state("minecraft:stone")
                                    .unwrap();
                                game.world.set(3, 63, 3, stone).unwrap();
                                let hit = crate::game::Hit {
                                    pos: [3, 63, 3],
                                    face: [0, 1, 0],
                                    point: [3.5, 64.0, 3.5],
                                    inside: false,
                                };
                                assert!(game.use_hand(Some(&hit)).unwrap());
                                assert_eq!(&*game.block_name([3, 64, 3]), "minecraft:powder_snow");
                            }
                            "minecraft:diamond_pickaxe" => game.damage_held(u32::MAX),
                            "minecraft:diamond_helmet" => game.hurt_armor(
                                &horizon_client::health::HurtSource {
                                    damage_type: "minecraft:generic",
                                    causing: 0,
                                    direct: 0,
                                    position: None,
                                },
                                100_000.0,
                            ),
                            _ => game.consume_held(),
                        })
                        .unwrap();
                    }
                }
                if item == "minecraft:powder_snow_bucket" {
                    let returned = current(game).unwrap();
                    assert_eq!((&*returned.item, returned.count), ("minecraft:bucket", 1));
                    assert!(!returned.stack_id.same_id(used.stack_id));
                } else {
                    assert!(current(game).is_none(), "{item}");
                }
                let at = Location::PlayerSlot {
                    player: 12,
                    slot: if armor { 103 } else { 0 },
                };
                let stale = Held {
                    at,
                    id: used.stack_id,
                    item: used.item,
                    count: 1,
                    max: 1,
                    origin: Origin::Kept,
                };
                sink.census(&horizon_core::provenance::Census {
                    tick: 10,
                    pass: Pass::Load,
                    place: Place::Player(12),
                    held: &[stale],
                });
                sink.alerts(&mut alerts);
                assert_eq!(alerts.len(), 1, "{item}: {alerts:?}");
                assert!(
                    matches!(alerts[0].kind, AlertKind::Resurrection),
                    "{alerts:?}"
                );
                assert!(alerts[0].detail.contains("terminal"), "{alerts:?}");
                alerts.clear();
            }

            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| {
                    for slot in 0..2 {
                        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
                        sword.damage = 1000;
                        guest.craft_grid[slot] = Some(sword);
                    }
                })
                .unwrap();
            game.as_guest(12, |_| {}).unwrap();
            // The result is offered before it can be taken.
            game.guest_craft_result(12);
            let grid = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .craft_grid
                .clone();
            let click = play::ContainerClick {
                container: 0,
                slot: 0,
                state: 0,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            };
            assert!(game.lan_inventory_click(12, &click));
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert!(guest.craft_grid.iter().all(Option::is_none));
            assert_eq!(
                &*guest.carried.as_ref().unwrap().item,
                "minecraft:diamond_sword"
            );
            let old_grid: Vec<_> = grid
                .into_iter()
                .enumerate()
                .filter_map(|(slot, stack)| {
                    let stack = stack?;
                    Some(Held {
                        item: stack.item,
                        id: stack.stack_id,
                        count: 1,
                        max: 1,
                        origin: Origin::Kept,
                        at: Location::PlayerSlot {
                            player: 12,
                            slot: horizon_client::lan::provenance::CURSOR_SLOT + 1 + slot as u16,
                        },
                    })
                })
                .collect();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");
            sink.census(&horizon_core::provenance::Census {
                tick: 11,
                pass: Pass::Load,
                place: Place::Player(12),
                held: &old_grid,
            });
            sink.alerts(&mut alerts);
            assert_eq!(alerts.len(), 2);
            assert!(
                alerts
                    .iter()
                    .all(|alert| matches!(alert.kind, AlertKind::Resurrection)
                        && alert.detail.contains("terminal")),
                "{alerts:?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_ground_tick_consumes_burn_damage_void_and_despawn() {
        use horizon_client::motion::PlayerMotion;
        use horizon_core::position::BlockPos;
        use horizon_core::provenance::{Census, Origin, StackId};
        let (_dir, sink) = test_ledger();
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 70.0, 8.5)).unwrap());
            game.update_chunk_tickets();
            game.ticked_entities_through = u32::MAX;
            let cactus = game
                .pack
                .assets
                .registry
                .default_state("minecraft:cactus")
                .unwrap();
            game.world.set(10, 70, 8, cactus).unwrap();
            let place = Place::EntityChunk {
                dim: 1,
                cx: 0,
                cz: 0,
            };
            let mut stale = Vec::new();
            let first_id = sink.reserve(7).start;
            let child_id = StackId::from_raw(first_id + 5);
            let blast_child_id = StackId::from_raw(first_id + 6);
            for (index, at) in [
                [12.5, 70.0, 8.5],
                [10.5, 70.0, 8.5],
                [12.5, -200.0, 8.5],
                [13.5, 70.0, 8.5],
                [5.5, 80.0, 8.5],
            ]
            .into_iter()
            .enumerate()
            {
                let mut stack = ItemStack::new(
                    if index == 0 || index == 4 {
                        "minecraft:shulker_box"
                    } else {
                        "minecraft:diamond_sword"
                    },
                    1,
                );
                stack.stack_id = StackId::from_raw(first_id + index as u64);
                if index == 0 || index == 4 {
                    let mut child = ItemStack::new("minecraft:diamond_sword", 1);
                    child.stack_id = if index == 0 { child_id } else { blast_child_id };
                    stack.data_mut().container.push((7, child));
                }
                game.spawn_item(stack.clone(), at, [0.0; 3], 40);
                let spawned = game.dropped.len() - 1;
                let uuid = game.provenance_entity_uuid(game.dropped[spawned].id);
                stale.push(Held {
                    at: Location::Entity { uuid, slot: 0 },
                    id: stack.stack_id,
                    item: stack.item,
                    count: 1,
                    max: 1,
                    origin: Origin::Kept,
                });
                match index {
                    0 => {
                        game.dropped[spawned].health = 1;
                        game.dropped[spawned].fire_ticks = 20;
                    }
                    1 => game.dropped[spawned].health = 1,
                    3 => game.dropped[spawned].age = 5999,
                    _ => {}
                }
            }
            let mut before = stale.clone();
            before.push(Held {
                at: Location::Nested {
                    within: stale[0].id,
                    index: 7,
                },
                id: child_id,
                item: "minecraft:diamond_sword".into(),
                count: 1,
                max: 1,
                origin: Origin::Kept,
            });
            before.push(Held {
                at: Location::Nested {
                    within: stale[4].id,
                    index: 7,
                },
                id: blast_child_id,
                item: "minecraft:diamond_sword".into(),
                count: 1,
                max: 1,
                origin: Origin::Kept,
            });
            sink.census(&Census {
                tick: 0,
                pass: Pass::Load,
                place,
                held: &before,
            });
            game.tick_items();
            assert_eq!(
                game.dropped.len(),
                2,
                "the spilled sword and TNT target survive the tick"
            );
            assert!(
                game.dropped
                    .iter()
                    .any(|item| item.stack.stack_id.same_id(child_id))
            );
            game.explode(
                None,
                [5.5, 80.0, 8.5],
                2.0,
                crate::game::explosion::ExplosionSource::default().with_entity(0, "minecraft:tnt"),
            )
            .unwrap();
            assert_eq!(game.dropped.len(), 2, "both spilled swords survive");
            assert!(
                game.dropped
                    .iter()
                    .any(|item| item.stack.stack_id.same_id(blast_child_id))
            );
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");
            sink.census(&Census {
                tick: 1,
                pass: Pass::Load,
                place,
                held: &stale,
            });
            sink.alerts(&mut alerts);
            assert_eq!(alerts.len(), 5, "{alerts:?}");
            assert!(
                alerts
                    .iter()
                    .all(|alert| matches!(alert.kind, AlertKind::Resurrection)
                        && alert.detail.contains("terminal")),
                "{alerts:?}"
            );
        });
    }

    #[test]
    fn provenance_mount_cargo_and_equipment_share_the_closed_click_view() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("entity-types.json"),
            r#"{"minecraft:donkey":{}}"#,
        )
        .unwrap();
        let catalog = horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION, "attributes": [], "entities": {}
        }))
        .unwrap();
        let mut types = MobTypes::load_for_server(dir.path(), &catalog).unwrap();
        let kind = Arc::new(types.types.remove("minecraft:donkey").unwrap());
        let mut mount = Mob::new(12, kind, Vec3::default(), 0.0);
        mount
            .extra
            .items
            .push(Some(ItemStack::new("minecraft:diamond", 5)));
        mount.extra.equipment[horizon_items::equipment::SADDLE] =
            Some(ItemStack::new("minecraft:saddle", 1));

        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
            dir.path(),
        ) else {
            panic!("missing ledger")
        };
        let mut observer = ProvenanceHost::new(sink.clone());
        let max = |stack: &ItemStack| {
            if stack.item.as_ref() == "minecraft:saddle" {
                1
            } else {
                64
            }
        };
        let mut view = observer.census_view(&max);
        provenance_mount(&mut view, 12, &mut mount);
        let before = view.finish();
        assert_eq!(before.len(), 2);
        observer.census(
            1,
            Pass::Load,
            Place::EntityChunk {
                dim: 0,
                cx: 0,
                cz: 0,
            },
            &before,
        );

        let mut cargo = mount.extra.items[0].take().unwrap();
        let location = Location::PlayerSlot { player: 3, slot: 0 };
        let mut visit = |observer: &mut ProvenanceHost, cargo: &mut ItemStack| {
            let mut view = observer.hygiene_and_collect(&max);
            provenance_mount(&mut view, 12, &mut mount);
            view.stack(location, cargo);
            view.finish()
        };
        let after = visit(&mut observer, &mut cargo);
        let action = Transaction::new(
            2,
            Actor::Player {
                uuid: 3,
                creative: false,
                op: 0,
            },
            Cause::Click { menu: 1, mode: 1 },
        )
        .closed(true)
        .before(&before)
        .after(&after);
        observer.transaction(&action);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");

        cargo.count += 2;
        let inflated = visit(&mut observer, &mut cargo);
        observer.transaction(
            &{
                let mut t = action;
                t.tick = 3;
                t
            }
            .before(&after)
            .after(&inflated),
        );
        sink.alerts(&mut alerts);
        assert!(
            alerts
                .iter()
                .any(|alert| matches!(alert.kind, AlertKind::CountInflation))
        );
    }
}

#[cfg(test)]
mod display_provenance_tests {
    use super::*;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{Loaded, Pass, Query, Sink, StackId};
    use std::sync::Arc;

    const JUKEBOX: [i32; 3] = [2, 64, 4];
    const BOOKSHELF: [i32; 3] = [3, 64, 3];
    const LECTERN: [i32; 3] = [2, 64, 6];
    const CAMPFIRE: [i32; 3] = [1, 64, 5];
    const SHELF: [i32; 3] = [5, 64, 3];
    const POWERED_SHELF: [i32; 3] = [1, 64, 3];
    const POT: [i32; 3] = [4, 64, 6];
    const BLOCKS: [(&str, [i32; 3]); 8] = [
        ("jukebox", JUKEBOX),
        ("chiseled_bookshelf[facing=south]", BOOKSHELF),
        ("lectern", LECTERN),
        ("campfire[lit=false]", CAMPFIRE),
        ("oak_shelf[facing=south]", SHELF),
        ("redstone_block", [1, 63, 3]),
        ("oak_shelf[facing=south,powered=true]", POWERED_SHELF),
        ("decorated_pot", POT),
    ];
    /// The face of a click and its place on the block: the middle of the top, and the upper
    /// middle of the front of a block that faces south.
    const TOP: (i32, [f32; 3]) = (1, [0.5, 1.0, 0.5]);
    const FRONT: (i32, [f32; 3]) = (3, [0.5, 0.75, 1.0]);

    /// Guest 12 beside an armor stand with arms, an item frame and `BLOCKS`, and a ledger in
    /// quarantine mode that tracks every stack.
    fn with_displays(test: impl FnOnce(&mut Game<'_>, &Arc<dyn Sink>)) {
        let dir = tempfile::tempdir().unwrap();
        with_guests(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            // The fixture's guests took entity IDs 12 and 13 without the allocator knowing.
            game.next_entity = game.next_entity.max(1_000);
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\ntrack='all'\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("ledger did not open");
            };
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.set_provenance(Some(sink.clone()));
            hub.update_guest(12, |guest| guest.place([3.0, 64.0, 5.0]))
                .unwrap();
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command("fill 0 63 0 9 63 9 stone"));
            assert!(game.run_command("summon armor_stand 4.5 64 5.5 {NoGravity:1b,ShowArms:1b}"));
            assert!(game.run_command("summon item_frame 4 64 4 {Facing:1b}"));
            for (block, [x, y, z]) in BLOCKS {
                let command = format!("setblock {x} {y} {z} {block}");
                assert!(game.run_command(&command), "{command}");
            }
            test(game, &sink);
            census(game, &sink);
        });
    }

    /// A save's census of the chunk, which raises nothing.
    fn census(game: &mut Game<'_>, sink: &Arc<dyn Sink>) {
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Save, &census);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");
    }

    /// Guest 12's hand: the count and the ID of its stack.
    fn hand(game: &Game<'_>) -> Option<(u32, u64)> {
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        let stack = guest.inventory[guest.selected].as_ref();
        stack.map(|stack| (stack.count, stack.stack_id.raw()))
    }

    /// `stack` in guest 12's hand, with the ID the ledger gives it.
    fn take(game: &mut Game<'_>, stack: Option<ItemStack>) -> u64 {
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |guest| guest.inventory[guest.selected] = stack)
            .unwrap();
        let index = game.guest_index(12).unwrap();
        game.observe_finished_guest(index);
        hand(game).map_or(0, |(_, id)| id)
    }

    /// Guest 12's click on entity `id`, at height `y` of it.
    fn interact(game: &mut Game<'_>, id: u32, y: f64) {
        game.lan_guest_packet(
            12,
            S::Interact(play::Interact {
                id: id as i32,
                hand: 0,
                location: [0.0, y, 0.0],
                secondary: false,
            }),
        );
        let index = game.guest_index(12).unwrap();
        game.observe_finished_guest(index);
    }

    /// Guest 12's use of the hand's stack on a block.
    fn use_on(game: &mut Game<'_>, pos: [i32; 3], (face, cursor): (i32, [f32; 3])) {
        game.lan_guest_packet(
            12,
            S::UseItemOn(play::UseItemOn {
                hand: 0,
                pos,
                face,
                cursor,
                inside: false,
                world_border: false,
                sequence: 0,
            }),
        );
        let index = game.guest_index(12).unwrap();
        game.observe_finished_guest(index);
    }

    /// What the block at `pos` keeps: the count and the ID of each stack.
    fn inside(game: &Game<'_>, pos: [i32; 3]) -> Vec<(u32, u64)> {
        let entity = game.world.block_entities.get(&(pos[0], pos[1], pos[2]));
        let stacks = entity.map(|entity| entity.contents()).unwrap_or_default();
        let shown = stacks.iter();
        shown
            .map(|stack| (stack.count, stack.stack_id.raw()))
            .collect()
    }

    /// An operator's command to the ledger, which the hub hears of at once.
    fn ask(game: &mut Game<'_>, sink: &Arc<dyn Sink>, query: Query, answer: &str) {
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");
        let report = sink.query_as(0, &query, 1, Actor::Server);
        assert!(report.lines[0].ends_with(answer), "{:?}", report.lines);
        game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
    }

    fn hold(game: &mut Game<'_>, sink: &Arc<dyn Sink>, id: u64) {
        ask(
            game,
            sink,
            Query::Quarantine(StackId::from_raw(id)),
            "held.",
        );
    }

    fn release(game: &mut Game<'_>, sink: &Arc<dyn Sink>, id: u64) {
        ask(
            game,
            sink,
            Query::Release(StackId::from_raw(id)),
            "released.",
        );
    }

    /// A packet of guest 12.
    fn packet(game: &mut Game<'_>, packet: S) {
        game.lan_guest_packet(12, packet);
        let index = game.guest_index(12).unwrap();
        game.observe_finished_guest(index);
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_one_item_goes_on_a_stand_or_in_a_frame_without_the_stack_identity() {
        with_displays(|game, _| {
            let (stand, frame) = (game.armor_stands[0].id, game.item_frames[0].id);
            let shown = |stack: &Option<ItemStack>| {
                let stack = stack.as_ref();
                stack.map(|stack| (stack.count, stack.stack_id.raw()))
            };

            // One of three: the hand keeps the ID, the item on display gets one of its own.
            let diamonds = take(game, Some(ItemStack::new("minecraft:diamond", 3)));
            assert_ne!(diamonds, 0);
            interact(game, stand, 1.0);
            assert_eq!(hand(game), Some((2, diamonds)));
            let one = shown(&game.armor_stands[0].equipment[0]);
            assert!(
                matches!(one, Some((1, id)) if id != 0 && id != diamonds),
                "{one:x?}"
            );
            let emeralds = take(game, Some(ItemStack::new("minecraft:emerald", 2)));
            assert_ne!(emeralds, 0);
            interact(game, frame, 0.5);
            assert_eq!(hand(game), Some((1, emeralds)));
            let one = shown(&game.item_frames[0].item);
            assert!(
                matches!(one, Some((1, id)) if id != 0 && id != emeralds),
                "{one:x?}"
            );

            // A whole stack takes its ID along.
            let ingot = take(game, Some(ItemStack::new("minecraft:netherite_ingot", 1)));
            assert_ne!(ingot, 0);
            interact(game, stand, 1.0);
            assert_eq!(shown(&game.armor_stands[0].equipment[0]), Some((1, ingot)));
            assert_eq!(hand(game).map(|(count, _)| count), Some(1));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_keeps_a_held_stack_on_an_armor_stand() {
        with_displays(|game, sink| {
            let stand = game.armor_stands[0].id;
            let head = |game: &Game<'_>| {
                let stack = game.armor_stands[0].equipment[5].as_ref();
                stack.map(|stack| stack.stack_id.raw())
            };
            let helmet = take(game, Some(ItemStack::new("minecraft:netherite_helmet", 1)));
            assert_ne!(helmet, 0);
            interact(game, stand, 1.8);
            assert_eq!((hand(game), head(game)), (None, Some(helmet)));
            hold(game, sink, helmet);

            // Neither an empty hand nor another helmet takes it off the stand.
            interact(game, stand, 1.8);
            assert_eq!((hand(game), head(game)), (None, Some(helmet)));
            let other = take(game, Some(ItemStack::new("minecraft:golden_helmet", 1)));
            interact(game, stand, 1.8);
            assert_eq!((hand(game), head(game)), (Some((1, other)), Some(helmet)));

            // Released, it comes off as any other.
            release(game, sink, helmet);
            take(game, None);
            interact(game, stand, 1.8);
            assert_eq!((hand(game), head(game)), (Some((1, helmet)), None));
        });
    }

    /// A stack taken off an armor stand leaves the stand in the ledger too: dropped beside it,
    /// it is one stack at the next save, not the stand's and the ground's.
    #[test]
    #[ignore = "daily"]
    fn provenance_a_stack_taken_off_a_stand_is_not_still_on_it() {
        with_displays(|game, sink| {
            let stand = game.armor_stands[0].id;
            let ingot = take(game, Some(ItemStack::new("minecraft:netherite_ingot", 1)));
            assert_ne!(ingot, 0);
            interact(game, stand, 1.0);
            assert_eq!(hand(game), None);
            census(game, sink);
            interact(game, stand, 1.0);
            assert_eq!(hand(game), Some((1, ingot)));
            packet(
                game,
                S::PlayerAction(play::PlayerAction {
                    action: 4,
                    pos: [0, 0, 0],
                    direction: 0,
                    sequence: 1,
                }),
            );
            assert_eq!(hand(game), None);
            assert!(
                game.dropped
                    .iter()
                    .any(|item| item.stack.stack_id.raw() == ingot)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_one_item_goes_in_a_block_without_the_stack_identity() {
        with_displays(|game, _| {
            // One of three: the hand keeps the ID.
            for (item, pos, at) in [
                ("minecraft:book", BOOKSHELF, FRONT),
                ("minecraft:written_book", LECTERN, TOP),
                ("minecraft:beef", CAMPFIRE, TOP),
            ] {
                let id = take(game, Some(ItemStack::new(item, 3)));
                assert_ne!(id, 0);
                use_on(game, pos, at);
                assert_eq!(hand(game), Some((2, id)), "{item}");
                let kept = inside(game, pos);
                assert!(
                    matches!(kept[..], [(1, one)] if one != id),
                    "{item}: {kept:x?}"
                );
            }

            // A creative hand keeps its disc, and the ID with it.
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(12, |guest| guest.game_mode = 1).unwrap();
            let disc = take(game, Some(ItemStack::new("minecraft:music_disc_13", 1)));
            assert_ne!(disc, 0);
            use_on(game, JUKEBOX, TOP);
            assert_eq!(hand(game), Some((1, disc)));
            let kept = inside(game, JUKEBOX);
            assert!(matches!(kept[..], [(1, one)] if one != disc), "{kept:x?}");
        });
    }

    /// One of three goes in a pot: the ledger hears of it from the use, and the item in the pot
    /// has an ID of its own at once, which the chunk's census keeps.
    #[test]
    #[ignore = "daily"]
    fn provenance_one_item_goes_in_a_pot_with_an_id_of_its_own() {
        with_displays(|game, sink| {
            let id = take(game, Some(ItemStack::new("minecraft:diamond", 3)));
            assert_ne!(id, 0);
            use_on(game, POT, TOP);
            assert_eq!(hand(game), Some((2, id)));
            let in_pot = |game: &Game<'_>| {
                let tag = crate::game::spill::saved_entity(&game.world, POT).unwrap();
                let item = game.pot_item_for_transfer(&tag).unwrap();
                (item.count, item.stack_id.raw())
            };
            let (count, one) = in_pot(game);
            assert_eq!(count, 1);
            assert!(one != 0 && one != id, "{one:x}");
            census(game, sink);
            assert_eq!(in_pot(game), (1, one));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_keeps_a_held_stack_in_the_block_that_shows_it() {
        with_displays(|game, sink| {
            for (item, pos, at) in [
                ("minecraft:music_disc_13", JUKEBOX, TOP),
                ("minecraft:book", BOOKSHELF, FRONT),
                ("minecraft:totem_of_undying", SHELF, FRONT),
            ] {
                let id = take(game, Some(ItemStack::new(item, 1)));
                assert_ne!(id, 0);
                use_on(game, pos, at);
                let kept = (None, vec![(1, id)]);
                assert_eq!((hand(game), inside(game, pos)), kept, "{item}");
                hold(game, sink, id);
                let ground = game.dropped.len();

                // Neither an empty hand nor another stack takes it out.
                use_on(game, pos, at);
                assert_eq!((hand(game), inside(game, pos)), kept, "{item}");
                let stick = take(game, Some(ItemStack::new("minecraft:stick", 1)));
                use_on(game, pos, at);
                let kept = (Some((1, stick)), vec![(1, id)]);
                assert_eq!((hand(game), inside(game, pos)), kept, "{item}");
                assert_eq!(game.dropped.len(), ground, "{item}");

                // Released, it comes out as any other.
                release(game, sink, id);
                take(game, None);
                use_on(game, pos, at);
                assert!(inside(game, pos).is_empty(), "{item}");
            }

            // A lectern gives its book up through its menu: Take Book, or a click on the slot.
            let carries = |game: &Game<'_>, id: u64| {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                let mut stacks = guest.inventory.iter().chain([&guest.carried]).flatten();
                stacks.any(|stack| stack.stack_id.raw() == id)
            };
            let book = take(game, Some(ItemStack::new("minecraft:written_book", 1)));
            use_on(game, LECTERN, TOP);
            assert_eq!((hand(game), inside(game, LECTERN)), (None, vec![(1, book)]));
            hold(game, sink, book);
            use_on(game, LECTERN, TOP);
            let host = game.lan.as_ref().unwrap();
            let container = host.play[&12].lectern.as_ref().unwrap().window;
            let take_book = || {
                S::ContainerButtonClick(play::ContainerButtonClick {
                    container,
                    button: 3,
                })
            };
            packet(game, take_book());
            assert_eq!(inside(game, LECTERN), [(1, book)]);
            packet(
                game,
                S::ContainerClick(play::ContainerClick {
                    container,
                    state: 0,
                    slot: 0,
                    button: 0,
                    input: 0,
                    changed: vec![],
                    carried: None,
                }),
            );
            assert_eq!(inside(game, LECTERN), [(1, book)]);
            assert!(!carries(game, book));
            release(game, sink, book);
            packet(game, take_book());
            assert!(inside(game, LECTERN).is_empty() && carries(game, book));

            // A powered shelf swaps its slots with the last three of the hotbar.
            let sixth = |game: &Game<'_>| {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                guest.inventory[6]
                    .as_ref()
                    .map(|stack| stack.stack_id.raw())
            };
            take(game, None);
            let hub = &mut game.lan.as_mut().unwrap().hub;
            let totem = Some(ItemStack::new("minecraft:totem_of_undying", 1));
            hub.update_guest(12, |guest| guest.inventory[6] = totem)
                .unwrap();
            let index = game.guest_index(12).unwrap();
            game.observe_finished_guest(index);
            let totem = sixth(game).unwrap();
            use_on(game, POWERED_SHELF, FRONT);
            let shelved = (None, vec![(1, totem)]);
            assert_eq!((sixth(game), inside(game, POWERED_SHELF)), shelved);
            hold(game, sink, totem);
            use_on(game, POWERED_SHELF, FRONT);
            assert_eq!((sixth(game), inside(game, POWERED_SHELF)), shelved);
            release(game, sink, totem);
            use_on(game, POWERED_SHELF, FRONT);
            assert_eq!(
                (sixth(game), inside(game, POWERED_SHELF)),
                (Some(totem), vec![])
            );
            hold(game, sink, totem);
            use_on(game, POWERED_SHELF, FRONT);
            assert_eq!(
                (sixth(game), inside(game, POWERED_SHELF)),
                (Some(totem), vec![])
            );
            release(game, sink, totem);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_keeps_a_held_stack_through_a_punch_and_a_break() {
        with_displays(|game, sink| {
            let (stand, frame) = (game.armor_stands[0].id, game.item_frames[0].id);
            let punch = |game: &mut Game<'_>, id: u32| {
                packet(game, S::Attack(play::Attack { id: id as i32 }));
            };
            let dig = |game: &mut Game<'_>| {
                let broken = game.as_guest(12, |game| game.player_break_block(JUKEBOX).unwrap());
                let index = game.guest_index(12).unwrap();
                game.observe_finished_guest(index);
                broken
            };
            let shown = |game: &Game<'_>| {
                let stand = game.armor_stands.first();
                let head = stand.and_then(|stand| stand.equipment[5].as_ref());
                let frame = game.item_frames.first();
                let framed = frame.and_then(|frame| frame.item.as_ref());
                (
                    head.map(|stack| stack.stack_id.raw()),
                    framed.map(|stack| stack.stack_id.raw()),
                    inside(game, JUKEBOX),
                )
            };
            let helmet = take(game, Some(ItemStack::new("minecraft:netherite_helmet", 1)));
            interact(game, stand, 1.8);
            let emerald = take(game, Some(ItemStack::new("minecraft:emerald", 1)));
            interact(game, frame, 0.5);
            let disc = take(game, Some(ItemStack::new("minecraft:music_disc_13", 1)));
            use_on(game, JUKEBOX, TOP);
            let all = (Some(helmet), Some(emerald), vec![(1, disc)]);
            assert_eq!((hand(game), shown(game)), (None, all.clone()));
            for id in [helmet, emerald, disc] {
                hold(game, sink, id);
            }

            // Two punches break an armor stand, one empties a frame, and a broken jukebox
            // drops its disc.
            for target in [stand, stand, frame] {
                punch(game, target);
            }
            assert_eq!(dig(game), Some(false));
            assert_eq!(shown(game), all);
            assert!(game.dropped.is_empty());

            // Released, the stacks come out as any other.
            for id in [helmet, emerald, disc] {
                release(game, sink, id);
            }
            punch(game, frame);
            assert_eq!(dig(game), Some(true));
            assert_eq!(shown(game), (Some(helmet), None, vec![]));
            let ground: Vec<u64> = (game.dropped.iter())
                .map(|item| item.stack.stack_id.raw())
                .collect();
            assert!(
                ground.contains(&emerald) && ground.contains(&disc),
                "{ground:x?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_summon_raises_no_alert_for_what_reached_the_chunk_since_its_save() {
        with_displays(|game, sink| {
            let (stand, frame) = (game.armor_stands[0].id, game.item_frames[0].id);
            // The entities are saved with a stack in the frame. Then one stack goes on the
            // stand and another on the ground.
            take(game, Some(ItemStack::new("minecraft:emerald", 1)));
            interact(game, frame, 0.5);
            game.save_entities(true).unwrap();
            let pickaxe = take(game, Some(ItemStack::new("minecraft:diamond_pickaxe", 1)));
            interact(game, stand, 1.0);
            let sword = take(game, Some(ItemStack::new("minecraft:netherite_sword", 1)));
            packet(
                game,
                S::PlayerAction(play::PlayerAction {
                    action: 4,
                    pos: [0, 0, 0],
                    direction: 0,
                    sequence: 0,
                }),
            );
            assert_eq!(hand(game), None);

            // A summon brings a load census of the chunk's entities, which never left.
            assert!(game.run_command("summon armor_stand 6.5 64 6.5 {NoGravity:1b}"));
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:#?}");
            let shown = game.armor_stands[0].equipment[0].as_ref();
            assert_eq!(shown.map(|stack| stack.stack_id.raw()), Some(pickaxe));
            assert_eq!(
                game.dropped.iter().next().unwrap().stack.stack_id.raw(),
                sword
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_keeps_a_held_stack_on_the_ground_out_of_a_merge() {
        with_displays(|game, sink| {
            let ground = |game: &Game<'_>| {
                let stacks = game.dropped.iter().map(|item| &item.stack);
                let mut stacks: Vec<(u32, u64)> = stacks
                    .map(|stack| (stack.count, stack.stack_id.raw()))
                    .collect();
                stacks.sort_unstable();
                stacks
            };
            // Two stacks of diamonds, thrown to one spot.
            let mut thrown = [0; 2];
            for (id, count) in thrown.iter_mut().zip([3, 2]) {
                *id = take(game, Some(ItemStack::new("minecraft:diamond", count)));
                packet(
                    game,
                    S::PlayerAction(play::PlayerAction {
                        action: 4,
                        pos: [0, 0, 0],
                        direction: 0,
                        sequence: 0,
                    }),
                );
                assert_eq!(hand(game), None);
            }
            let [three, two] = thrown;
            assert_eq!(ground(game), [(2, two), (3, three)]);

            // The smaller stack of two merges into the larger: a held one stays as it is.
            hold(game, sink, two);
            for _ in 0..80 {
                game.tick_items();
            }
            assert_eq!(ground(game), [(2, two), (3, three)]);

            // Released, it merges as any other.
            release(game, sink, two);
            for _ in 0..80 {
                game.tick_items();
            }
            assert_eq!(ground(game), [(5, three)]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_a_stack_keeps_its_identity_in_a_pot_on_a_lectern_and_on_a_campfire() {
        with_displays(|game, sink| {
            // A held stack stays in the hand that uses it on a block.
            let disc = take(game, Some(ItemStack::new("minecraft:music_disc_13", 1)));
            hold(game, sink, disc);
            use_on(game, JUKEBOX, TOP);
            assert_eq!(
                (hand(game), inside(game, JUKEBOX)),
                (Some((1, disc)), vec![])
            );
            release(game, sink, disc);

            for (item, pos) in [
                ("minecraft:totem_of_undying", POT),
                ("minecraft:written_book", LECTERN),
                ("minecraft:beef", CAMPFIRE),
            ] {
                let id = take(game, Some(ItemStack::new(item, 1)));
                assert_ne!(id, 0);
                use_on(game, pos, TOP);
                assert_eq!(hand(game), None, "{item}");
                census(game, sink);
                let broken = game.as_guest(12, |game| game.player_break_block(pos).unwrap());
                assert_eq!(broken, Some(true), "{item}");
                let index = game.guest_index(12).unwrap();
                game.observe_finished_guest(index);
                let ground: Vec<u64> = (game.dropped.iter())
                    .map(|item| item.stack.stack_id.raw())
                    .collect();
                assert!(ground.contains(&id), "{item}: {id:x} is not in {ground:x?}");
                census(game, sink);
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_a_stack_that_comes_back_from_a_stand_is_one_stack() {
        with_displays(|game, sink| {
            let stand = game.armor_stands[0].id;
            // A totem is on the shelf at the chunk's census.
            let totem = take(game, Some(ItemStack::new("minecraft:totem_of_undying", 1)));
            assert_ne!(totem, 0);
            use_on(game, SHELF, FRONT);
            assert_eq!(inside(game, SHELF), [(1, totem)]);
            census(game, sink);
            // It goes on to the stand, where the save of the entities sees it.
            use_on(game, SHELF, FRONT);
            assert_eq!(hand(game), Some((1, totem)));
            interact(game, stand, 1.0);
            assert_eq!(hand(game), None);
            game.save_entities(true).unwrap();
            // Back on the shelf before the entities are read again, it is one stack.
            interact(game, stand, 1.0);
            assert_eq!(hand(game), Some((1, totem)));
            use_on(game, SHELF, FRONT);
            assert_eq!(inside(game, SHELF), [(1, totem)]);
            census(game, sink);
        });
    }

    /// A villager beside guest 12, which buys diamonds and wheat for emeralds.
    fn villager(game: &mut Game<'_>) -> u32 {
        use crate::game::native_merchant_refs::tests::offer;
        assert!(game.run_command("summon villager 3.5 64 6.5 {NoAI:1b}"));
        let villager = game.mobs.last_mut().unwrap();
        villager.extra.profession = horizon_client::mobs::villager::ProfessionState::from_index(5);
        let offers = ["minecraft:diamond", "minecraft:wheat"];
        let offers = offers.map(|cost| offer(cost, "minecraft:emerald"));
        villager.extra.trade = Some(Box::new(horizon_client::merchant::Trader {
            offers: offers.into(),
            ..Default::default()
        }));
        villager.id
    }

    /// Guest 12's open trade: its window, and the count and the ID of each payment.
    fn trade(game: &Game<'_>) -> Option<(i32, [Option<(u32, u64)>; 2])> {
        let play = game.lan.as_ref().unwrap().play.get(&12)?;
        let trade = play.merchant.as_ref()?;
        let paid = |slot: usize| {
            let stack = trade.slots[slot].as_ref();
            stack.map(|stack| (stack.count, stack.stack_id.raw()))
        };
        Some((trade.window, [paid(0), paid(1)]))
    }

    /// The count of every stack with `id` that guest 12 has, in a slot, on the cursor or kept
    /// for a free slot.
    fn kept(game: &Game<'_>, id: u64) -> Vec<u32> {
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        let stacks = (guest.inventory.iter().flatten())
            .chain(&guest.carried)
            .chain(&guest.retained_inputs);
        let stacks = stacks.filter(|stack| stack.stack_id.raw() == id);
        stacks.map(|stack| stack.count).collect()
    }

    /// Guest 12's left click on a slot of the trade's window.
    fn click_trade(game: &mut Game<'_>, slot: i16) {
        let container = trade(game).unwrap().0;
        packet(
            game,
            S::ContainerClick(play::ContainerClick {
                container,
                state: 0,
                slot,
                button: 0,
                input: 0,
                changed: vec![],
                carried: None,
            }),
        );
    }

    /// Guest 12 opens the trade with seven diamonds in the inventory and lays five more in
    /// the first payment slot. The five's ID.
    fn pay(game: &mut Game<'_>, villager: u32) -> u64 {
        let hub = &mut game.lan.as_mut().unwrap().hub;
        let more = Some(ItemStack::new("minecraft:diamond", 7));
        hub.update_guest(12, |guest| guest.inventory[20] = more)
            .unwrap();
        let paid = take(game, Some(ItemStack::new("minecraft:diamond", 5)));
        assert_ne!(paid, 0);
        interact(game, villager, 1.0);
        // After the three slots of the trade come the inventory's rows, then the hotbar.
        let selected = game.lan.as_ref().unwrap().hub.guest(12).unwrap().selected;
        click_trade(game, 30 + selected as i16);
        click_trade(game, 0);
        assert_eq!(trade(game).unwrap().1, [Some((5, paid)), None]);
        paid
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_keeps_held_stacks_whole_when_a_trade_closes() {
        with_displays(|game, sink| {
            let villager = villager(game);
            let close = |game: &mut Game<'_>| {
                let container = trade(game).unwrap().0;
                packet(game, S::ContainerClose(play::ContainerClose { container }));
                assert!(trade(game).is_none());
            };
            // A held payment does not join the other diamonds when the trade closes.
            let paid = pay(game, villager);
            hold(game, sink, paid);
            close(game);
            assert_eq!(kept(game, paid), [5]);

            // Nor does a held stack on the cursor.
            release(game, sink, paid);
            interact(game, villager, 1.0);
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            let slot = |stack: &Option<ItemStack>| {
                (stack.as_ref()).is_some_and(|stack| stack.stack_id.raw() == paid)
            };
            let slot = guest.inventory.iter().position(slot).unwrap();
            click_trade(game, 3 + ((slot + 27) % 36) as i16);
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            let carried = guest.carried.as_ref();
            assert_eq!(carried.map(|stack| stack.stack_id.raw()), Some(paid));
            hold(game, sink, paid);
            close(game);
            assert_eq!(kept(game, paid), [5]);
            release(game, sink, paid);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_keeps_a_held_payment_in_its_slot_when_a_trade_is_chosen() {
        with_displays(|game, sink| {
            let villager = villager(game);
            let paid = pay(game, villager);
            hold(game, sink, paid);
            // The choice of another offer sends the payment back to the inventory, where it
            // would join the other diamonds.
            packet(game, S::SelectTrade(play::SelectTrade { item: 1 }));
            assert_eq!(trade(game).unwrap().1, [Some((5, paid)), None]);
            assert!(kept(game, paid).is_empty());

            release(game, sink, paid);
            packet(game, S::SelectTrade(play::SelectTrade { item: 1 }));
            assert_eq!(trade(game).unwrap().1, [None, None]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_a_chosen_trade_takes_part_of_a_stack_without_the_stack_identity() {
        with_displays(|game, _| {
            let villager = villager(game);
            let hub = &mut game.lan.as_mut().unwrap().hub;
            let more = Some(ItemStack::new("minecraft:diamond", 40));
            hub.update_guest(12, |guest| guest.inventory[20] = more)
                .unwrap();
            assert_ne!(take(game, Some(ItemStack::new("minecraft:diamond", 40))), 0);
            interact(game, villager, 1.0);
            // The two stacks fill the payment slot, and sixteen diamonds stay behind.
            packet(game, S::SelectTrade(play::SelectTrade { item: 0 }));
            let Some((_, [Some((64, paid)), None])) = trade(game) else {
                panic!("{:?}", trade(game));
            };
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            let diamonds = (guest.inventory.iter().flatten())
                .filter(|stack| &*stack.item == "minecraft:diamond");
            let left: Vec<_> = diamonds
                .map(|stack| (stack.count, stack.stack_id.raw()))
                .collect();
            assert!(
                matches!(left[..], [(16, left)] if left != 0 && left != paid),
                "{left:?} stay, and the payment is {paid}"
            );
            assert_ne!(paid, 0);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_closed_menu_click_ignores_higher_id_ground_items_from_other_regions() {
        use crate::game::ItemEntity;
        use horizon_core::{geometry::Vec3, provenance::AlertKind};
        use horizon_protocol::packets::play;
        let (_dir, sink) = test_ledger();
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            // Seed a pre-existing ground item with an entity ID higher than this region's
            // `next_entity` (as happens after region merge or entity handoff between regions with
            // disjoint entity ID blocks).
            let higher_id = game.next_entity.saturating_add(5000);
            game.dropped.push(ItemEntity::new(
                higher_id,
                ItemStack::new("minecraft:bone", 4),
                Vec3::new(0.5, 64.0, 0.5),
                Vec3::ZERO,
                0.0,
            ));
            game.as_guest(12, |game| {
                game.inventory[0] = Some(ItemStack::new("minecraft:wheat_seeds", 3));
            })
            .unwrap();
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");

            // Pick up the stack in menu 0 (slot 36 = hotbar 0): a closed survival transaction.
            let click = play::ContainerClick {
                container: 0,
                state: 0,
                slot: 36,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            };
            assert!(game.lan_inventory_click(12, &click));
            sink.alerts(&mut alerts);
            assert!(
                alerts.is_empty(),
                "pre-existing higher-ID ground items must not inflate menu 0 clicks: {alerts:?}"
            );

            // Genuine count inflation inside a closed menu 0 transaction must still trigger.
            let mut obs = game.provenance_click_before(12, &click).unwrap();
            obs.closed = true;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| {
                    guest.inventory[1] = Some(ItemStack::new("minecraft:bone", 2));
                })
                .unwrap();
            game.provenance_click_after(Some(obs), &click);
            sink.alerts(&mut alerts);
            assert!(
                alerts.iter().any(|a| {
                    matches!(a.kind, AlertKind::CountInflation)
                        && a.item.as_ref() == "minecraft:bone"
                }),
                "genuine closed-transaction inflation must still alert: {alerts:?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_hooked_grindstone_quick_move_does_not_inflate_count() {
        use crate::game::stations::Kind as StationKind;
        use horizon_protocol::packets::play;
        let (_dir, sink) = test_ledger();
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            let mut enchanted_book = ItemStack::new("minecraft:enchanted_book", 1);
            enchanted_book
                .data_mut()
                .stored_enchantments
                .push(("minecraft:sharpness".into(), 1));
            let window = game
                .lan_open_station_at(
                    12,
                    StationKind::Grindstone,
                    [0, 64, 0],
                    vec![Some(enchanted_book)],
                )
                .expect("guests use grindstones")
                .expect("grindstone window opened");
            // Simulate a loaded native mod deferring Grindstone onTake until after menu.click().
            game.lan
                .as_mut()
                .unwrap()
                .menus
                .get_mut(&12)
                .unwrap()
                .station
                .as_mut()
                .unwrap()
                .menu
                .grind_hook = true;
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");

            // QUICK_MOVE (mode 1) on the grindstone result slot (slot 2) disenchants
            // `enchanted_book` into `minecraft:book`.
            let click = play::ContainerClick {
                container: window,
                state: 0,
                slot: 2,
                button: 0,
                input: 1,
                changed: Vec::new(),
                carried: None,
            };
            assert!(game.lan_station_click(12, &click));
            sink.alerts(&mut alerts);
            assert!(
                alerts.is_empty(),
                "hooked grindstone QUICK_MOVE result take must not trigger CountInflation: {alerts:?}"
            );
            let has_book = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .inventory
                .iter()
                .flatten()
                .any(|stack| stack.item.as_ref() == "minecraft:book");
            assert!(has_book, "player should receive the disenchanted book");
        });
    }
}
