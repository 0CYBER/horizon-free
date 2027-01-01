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
                // LivingEntity.baseTick: `hurtTime` counts down on a dead body too.
                if let Some(body) = guest.motion.as_mut()
                    && body.health.hurt.hurt_time > 0
                {
                    body.health.hurt.hurt_time -= 1;
                }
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

    /// The fence of the knot whose entity id is `id`, whatever made the knot.
    pub(super) fn knot_at_id(&self, id: i32) -> Option<[i32; 3]> {
        self.knot_ids
            .iter()
            .map(|(&fence, &knot)| (knot, fence))
            .chain(self.summoned_knots())
            .find(|&(knot, _)| knot as i32 == id)
            .map(|(_, fence)| fence)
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
}

// Keep the existing native method paths under interaction.
include!("interaction/entity.rs");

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
#[path = "interaction/provenance_tests.rs"]
mod provenance_tests;

#[cfg(test)]
#[path = "interaction/display_provenance_tests.rs"]
mod display_provenance_tests;
