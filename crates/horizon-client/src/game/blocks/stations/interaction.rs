// Workstation menu interactions, anvil/smithing/enchanting/stonecutter logic, and galactic text.

impl Game<'_> {
    /// The anvil name the menu works with (`AnvilScreen.onNameChanged`).
    pub(super) fn anvil_item_name(&self, s: &Station) -> String {
        match &s.inputs[0] {
            Some(input)
                if input.custom_name().is_none() && s.name == self.stack_hover_name(input) =>
            {
                String::new()
            }
            Some(_) => s.name.clone(),
            None => String::new(),
        }
    }
    /// Apply the client anvil hook once for each input and name combination.
    fn update_anvil_answer(&mut self, s: &mut Station, name: String) {
        if !mod_api::__private::listened(mod_api::HookId::AnvilUpdate) {
            return;
        }
        let Some(left) = s.inputs[0].clone() else {
            return;
        };
        match &s.anvil_answer {
            Some((inputs, asked, answer)) if *inputs == s.inputs && *asked == name => {
                s.anvil = answer.clone();
            }
            _ => {
                let mut update = crate::menu::AnvilUpdate::new(
                    left,
                    s.inputs[1].clone(),
                    Some(name.clone()),
                    &s.anvil,
                );
                let mut cancel = false;
                let (player, entity_id) = (self.own_uuid(), self.own_entity_id());
                self.api_anvil_update(player, entity_id, s.pos, &mut update, &mut cancel);
                update.answer(cancel, &mut s.anvil);
                s.anvil_answer = Some((s.inputs.clone(), name, s.anvil.clone()));
            }
        }
    }
    /// `prepare_smithing` for the player's own smithing table (singleplayer, the LAN host): the
    /// mods change the result the recipes made, as they do for a LAN guest's
    /// (`lan_stations`).
    fn prepare_smithing_answer(&mut self, s: &mut Station) {
        let (player, name) = (self.own_uuid(), self.own_profile_name());
        let mut result = s.result.clone();
        self.native_prepare_smithing(player, &name, s.pos, &mut result);
        if let Some(player) = self.player_handle_of(player, self.own_entity_id() as u32) {
            self.native_prepare_smithing_result(player, &name, s.pos, &s.inputs, &mut result);
        }
        s.result = result;
    }
    /// Recreate the result on a rename, discarding the mod's answer for
    /// the previous name (`AnvilMenu.setItemName`).
    pub(super) fn refresh_open_anvil(&mut self) {
        if let Some(s) = self.station.as_mut().filter(|s| s.kind == Kind::Anvil) {
            s.anvil_answer = None;
            self.station_changed();
        }
    }
    /// `slotsChanged` / `createResult` for the open station.
    pub(super) fn station_changed(&mut self) {
        let Some(mut s) = self.station.take() else {
            return;
        };
        let creative = self.creative;
        let (enchantments, data) = (
            std::sync::Arc::clone(self.item_enchantments()),
            self.stations(),
        );
        let items = self.items();
        match s.kind {
            // A server's table: its data slots carry the offers, and its
            // client menu only clears them without an enchantable item.
            Kind::Enchanting if self.remote.is_some() => {
                let enchantable = s.inputs[0]
                    .as_ref()
                    .is_some_and(|i| stations::is_enchantable(&enchantments, i));
                if !enchantable {
                    s.offers = Default::default();
                }
            }
            Kind::Enchanting => {
                s.bookcases = self.count_bookshelves(s.pos);
                s.offers = stations::enchant_offers(
                    &enchantments,
                    items,
                    self.level.xp_seed,
                    s.bookcases,
                    s.inputs[0].as_ref(),
                );
            }
            Kind::Anvil => {
                let name = self.anvil_item_name(&s);
                let hover = s.inputs[0]
                    .as_ref()
                    .map(|i| self.stack_hover_name(i))
                    .unwrap_or_default();
                // The preview is the server's answer shown early: read the
                // authoritative item tags, not the owner's prepared table.
                let preview_items = self.anvil_preview_items();
                s.anvil = stations::anvil_result(
                    &enchantments,
                    &preview_items,
                    s.inputs[0].as_ref(),
                    s.inputs[1].as_ref(),
                    Some(&name),
                    &hover,
                    creative,
                );
                // AnvilUpdateEvent keeps its answer until an input or the
                // name changes, just as on the server.
                // An empty left slot has no result and forgets the answer.
                if s.inputs[0].is_none() {
                    s.anvil_answer = None;
                } else if self.remote.is_some() {
                    self.update_anvil_answer(&mut s, name);
                }
                s.result = s.anvil.result.clone();
            }
            Kind::Grindstone => {
                s.result = stations::grindstone_result(
                    &self.loop_context,
                    &enchantments,
                    items,
                    s.inputs[0].as_ref(),
                    s.inputs[1].as_ref(),
                );
            }
            // A server's result slot survives the refresh after each menu
            // event. The client menu itself clears it when an input changes.
            Kind::Smithing if self.remote.is_some() => {}
            Kind::Smithing => {
                s.result = data.recipes.smithing_result(
                    &self.loop_context,
                    &data.enchantments,
                    s.inputs[0].as_ref(),
                    s.inputs[1].as_ref(),
                    s.inputs[2].as_ref(),
                );
            }
            // The menu engine keeps the merchant's result (Game::menu_session).
            Kind::Merchant => {}
            Kind::Beacon => {}
            // The menu engine keeps the cartography table's, the loom's and
            // the stonecutter's state (Game::menu_session).
            Kind::Cartography | Kind::Loom | Kind::Stonecutter => {}
        }
        if s.kind == Kind::Smithing && self.remote.is_none() {
            self.prepare_smithing_answer(&mut s);
            s.smithing_error = s.inputs.iter().all(Option::is_some) && s.result.is_none();
        }
        self.station = Some(s);
    }
    /// `ItemStack.getMaxStackSize` for a station slot: the stack's own
    /// `max_stack_size` (a removed one being vanilla's 1), else the item's.
    pub(super) fn max_stack(&self, stack: &ItemStack) -> u32 {
        stack.max_stack_size(self.res.items())
    }
    /// `Slot.mayPlace` and `getMaxStackSize` for station slots.
    fn slot_rules(&self, slot: usize, stack: &ItemStack) -> (bool, u32) {
        if slot >= super::mount_menu::SADDLE {
            return self.mount_slot_rules(slot, stack);
        }
        if let Some(BlockEntity::Crafter(c)) = self.container_kind()
            && (300..309).contains(&slot)
        {
            // CrafterSlot.mayPlace: not a disabled slot.
            return (!c.disabled[slot - 300], 64);
        }
        if (300..400).contains(&slot) && !self.brewing_open() && self.refuses(slot, stack) {
            // ShulkerBoxSlot.mayPlace.
            return (false, 64);
        }
        let Some(s) = self.station.as_ref() else {
            return (true, 64);
        };
        if slot < 36 {
            return (true, 64);
        }
        if slot == RESULT {
            return (false, 64);
        }
        (s.kind != Kind::Loom, 64)
    }
    /// `tryItemClickBehaviourOverride` on a filtered (mount) slot: the
    /// carried stack's `BundleItem.overrideStackedOnOther`, then the
    /// clicked one's `overrideOtherStackedOnMe`, as the menu engine's
    /// PICKUP does. True when a bundle took the click. Every stack here
    /// is worked on as an owned copy first, so the `Items` borrow of the
    /// contents ops never crosses a `&mut self` write-back.
    fn bundle_click_filtered(&mut self, slot: usize, right: bool) -> bool {
        use horizon_client::bundle::{Contents, INSERT, INSERT_FAIL, REMOVE_ONE};
        use horizon_client::menu::container_items::{
            can_be_in_bundle, fits_inside_container_items,
        };
        let other = self.slot_mut(slot).clone();
        let carried = self.carried.clone();
        let items = self.items();
        // `BundleItem.overrideStackedOnOther`: the carried bundle.
        if let Some(mut bundle) = carried.clone()
            && let Some(mut contents) = Contents::of(items, &bundle)
            && other.is_some() != right
        {
            let sound = match &other {
                // tryTransfer: what fits, taken from the slot.
                Some(other) => {
                    let mut moved = 0;
                    let mut slot_after = Some(other.clone());
                    if can_be_in_bundle(&self.loop_context, items, other) {
                        let take = other.count.min(contents.room_for(items, other));
                        if take > 0 {
                            let mut taken = other.clone();
                            taken.count = take;
                            moved = contents.try_insert(items, &mut taken, true);
                            let left = other.count - take + taken.count;
                            slot_after = (left > 0).then(|| ItemStack {
                                count: left,
                                ..other.clone()
                            });
                        }
                    }
                    contents.store(&mut bundle);
                    *self.slot_mut(slot) = slot_after;
                    self.carried = Some(bundle);
                    if moved > 0 { INSERT } else { INSERT_FAIL }
                }
                // removeOne into the empty slot; the rest goes back inside.
                None => {
                    let mut slot_after = None;
                    let mut sound = None;
                    let mut restore = false;
                    if let Some(mut stack) = contents.remove_one(items) {
                        let (ok, cap) = self.slot_rules(slot, &stack);
                        if ok {
                            let amount = stack.count.min(cap.min(self.max_stack(&stack)));
                            slot_after = Some(ItemStack {
                                count: amount,
                                ..stack.clone()
                            });
                            stack.count -= amount;
                        }
                        if stack.count > 0 {
                            let fits =
                                fits_inside_container_items(&self.loop_context, items, &stack);
                            contents.try_insert(items, &mut stack, fits);
                            if stack.count > 0 {
                                // The rest refused to go back inside (a mod
                                // part now refuses this kind inside container
                                // items): keep the bundle as it was, and the
                                // slot empty, instead of losing the rest.
                                restore = true;
                                slot_after = None;
                            }
                        } else {
                            sound = Some(REMOVE_ONE);
                        }
                    }
                    if !restore {
                        contents.store(&mut bundle);
                    }
                    *self.slot_mut(slot) = slot_after;
                    self.carried = Some(bundle);
                    sound.unwrap_or("")
                }
            };
            if !sound.is_empty() {
                self.player_menu_sound(sound);
            }
            return true;
        }
        // `BundleItem.overrideOtherStackedOnMe`: a click on a bundle in
        // the slot. `allowModification` is the slot's rules for a mount
        // slot (`mayPlace`); `mayPickup` always holds here.
        let Some(mut bundle) = other.clone() else {
            return false;
        };
        let Some(mut contents) = Contents::of(items, &bundle) else {
            return false;
        };
        let allowed = self.slot_rules(slot, &bundle).0;
        match (carried, right) {
            (Some(mut held), false) => {
                let moved = if allowed {
                    let fits = fits_inside_container_items(&self.loop_context, items, &held);
                    contents.try_insert(items, &mut held, fits)
                } else {
                    0
                };
                let sound = if moved > 0 { INSERT } else { INSERT_FAIL };
                contents.store(&mut bundle);
                *self.slot_mut(slot) = Some(bundle);
                self.carried = (held.count > 0).then_some(held);
                self.player_menu_sound(sound);
                true
            }
            (None, true) => {
                let removed = allowed.then(|| contents.remove_one(items)).flatten();
                contents.store(&mut bundle);
                *self.slot_mut(slot) = Some(bundle);
                if let Some(removed) = removed {
                    self.carried = Some(removed);
                    self.player_menu_sound(REMOVE_ONE);
                }
                true
            }
            (held, _) => {
                // toggleSelectedItem(-1), then the click goes on.
                horizon_client::bundle::toggle_selected(&mut bundle, -1);
                *self.slot_mut(slot) = Some(bundle);
                self.carried = held;
                false
            }
        }
    }

    /// `AbstractContainerMenu.doClick` PICKUP on a filtered slot.
    pub(super) fn click_filtered(&mut self, slot: usize, right: bool) {
        if self.bundle_click_filtered(slot, right) {
            return;
        }
        let carried = self.carried.take();
        let current = self.slot_mut(slot).take();
        let (new_slot, new_carried) = match (carried, current) {
            (None, None) => (None, None),
            (None, Some(mut s)) => {
                let take = if right { s.count.div_ceil(2) } else { s.count };
                s.count -= take;
                let taken = ItemStack {
                    count: take,
                    ..s.clone()
                };
                ((s.count > 0).then_some(s), Some(taken))
            }
            (Some(mut c), None) => {
                let (ok, cap) = self.slot_rules(slot, &c);
                if ok {
                    let n = if right { 1 } else { c.count }.min(cap.min(self.max_stack(&c)));
                    let placed = ItemStack {
                        count: n,
                        ..c.clone()
                    };
                    c.count -= n;
                    (Some(placed), (c.count > 0).then_some(c))
                } else {
                    (None, Some(c))
                }
            }
            (Some(mut c), Some(mut s)) => {
                let (ok, cap) = self.slot_rules(slot, &c);
                if ok && c.same_item_same_components(&s) {
                    let room = cap.min(self.max_stack(&s)).saturating_sub(s.count);
                    let n = if right { 1 } else { c.count }.min(room);
                    s.count += n;
                    c.count -= n;
                    (Some(s), (c.count > 0).then_some(c))
                } else if ok && c.count <= cap.min(self.max_stack(&c)) {
                    (Some(c), Some(s))
                } else if c.same_item_same_components(&s) {
                    let n = s.count.min(self.max_stack(&c).saturating_sub(c.count));
                    s.count -= n;
                    c.count += n;
                    ((s.count > 0).then_some(s), Some(c))
                } else {
                    (Some(s), Some(c))
                }
            }
        };
        *self.slot_mut(slot) = new_slot;
        self.carried = new_carried;
    }
    /// `moveItemStackTo` over `targets` (menu order), merging first, then empty slots.
    pub(super) fn move_to(
        &mut self,
        stack: &mut ItemStack,
        targets: &[usize],
        reverse: bool,
    ) -> bool {
        let order: Vec<usize> = if reverse {
            targets.iter().rev().copied().collect()
        } else {
            targets.to_vec()
        };
        let start = stack.count;
        if self.max_stack(stack) > 1 {
            for &t in &order {
                if stack.count == 0 {
                    break;
                }
                let (_, cap) = self.slot_rules(t, stack);
                let max = cap.min(self.max_stack(stack));
                if let Some(s) = self.slot_mut(t).as_mut()
                    && s.same_item_same_components(stack)
                {
                    let n = max.saturating_sub(s.count).min(stack.count);
                    s.count += n;
                    stack.count -= n;
                }
            }
        }
        for &t in &order {
            if stack.count == 0 {
                break;
            }
            let (ok, cap) = self.slot_rules(t, stack);
            if self.slot_mut(t).is_none() && (t < 36 || ok) {
                let n = cap.min(self.max_stack(stack)).min(stack.count);
                *self.slot_mut(t) = Some(ItemStack {
                    count: n,
                    ..stack.clone()
                });
                stack.count -= n;
            }
        }
        stack.count != start
    }
    /// After an anvil or smithing click on the menu engine: the anvil's cost
    /// and state back into the station and the rename box following the
    /// input (`AnvilScreen.slotChanged`), then the rest of a taken result's
    /// `onTake` (the levels, the anvil's wear, the use sound) unless a
    /// server does it.
    pub(super) fn combiner_session_end(
        &mut self,
        menu: &horizon_client::menu::Menu,
        predicting: bool,
    ) {
        let Some(s) = self.station.as_mut() else {
            return;
        };
        let (pos, kind) = (s.pos, s.kind);
        if kind == Kind::Anvil {
            // `createResult` ran even if a swap left identical inputs.
            // Ask the hook again using the current tags, as the server does.
            s.anvil_answer = None;
            s.anvil.cost = menu.data[0];
            s.anvil.repair_item_count_cost = menu.anvil.repair_count;
            s.anvil.only_renaming = menu.anvil.only_renaming;
            s.anvil.result = s.result.clone();
        }
        self.station_after_input();
        if !menu.combined || predicting {
            return;
        }
        if kind == Kind::Smithing {
            self.level_event_at(1044, pos, 0);
            return;
        }
        self.give_levels(menu.level_change);
        if self.anvil_used(pos, self.creative) {
            self.close_station();
            self.set_screen(Screen::Playing);
            self.capture(true);
        }
    }
    /// `AnvilMenu.onTake`'s level part: out of creative a 12% chance
    /// (`AnvilBlock.damage`) to wear the anvil a stage (`setBlock` with
    /// `UPDATE_CLIENTS`), or break a damaged one through `Level.removeBlock`
    /// (`UPDATE_ALL`, so a falling block on top drops) and level event 1029;
    /// otherwise level event 1030. True when it broke.
    pub(super) fn anvil_used(&mut self, pos: [i32; 3], creative: bool) -> bool {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let name = self.res.facts().get(state).name.clone();
        let anvil = matches!(
            &*name,
            "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil"
        );
        if !creative && anvil && random_source::entity().next_float() < 0.12 {
            match &*name {
                "minecraft:anvil" | "minecraft:chipped_anvil" => {
                    let next = if &*name == "minecraft:anvil" {
                        "minecraft:chipped_anvil"
                    } else {
                        "minecraft:damaged_anvil"
                    };
                    let _ = self.set_state_named_with_flags(
                        pos,
                        next,
                        &["facing"],
                        horizon_world::level::flags::UPDATE_CLIENTS,
                    );
                    self.native_anvil_damaged(self.dim.id(), pos, &name, next);
                }
                _ => {
                    let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
                    self.with_level(|b, level, ticks| b.remove_block(level, ticks, at, false));
                    let _ = self.process_level_events();
                    self.native_anvil_damaged(self.dim.id(), pos, &name, "minecraft:air");
                    self.level_event_at(1029, pos, 0);
                    return true;
                }
            }
        }
        self.level_event_at(1030, pos, 0);
        false
    }
    /// The grindstone result's `onTake` with a level (`amount`: the menu's
    /// `getExperienceAmount` sum): the orbs at the block's centre
    /// (`ExperienceOrb.award`), then level event 1042, the grindstone's sound
    /// for everyone around.
    pub(super) fn grindstone_taken(&mut self, pos: [i32; 3], amount: i32) {
        let xp = stations::grindstone_xp_roll(amount, &mut self.world.random);
        self.grindstone_award(pos, xp);
    }
    /// The rest of `onTake` with the experience `xp` decided: the orbs and
    /// level event 1042.
    pub(super) fn grindstone_award(&mut self, pos: [i32; 3], xp: u32) {
        if xp > 0 {
            self.spawn_orbs(pos.map(|v| f64::from(v) + 0.5), xp);
        }
        self.level_event_at(1042, pos, 0);
    }
    fn play_at(&mut self, sound: &str, pos: [i32; 3], volume: f32, pitch: f32) {
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        self.audio.play(sound, Some(at), volume, pitch);
    }
    pub(super) fn give_or_drop(&mut self, stack: ItemStack) {
        if let Some(rest) = self.add_stack_to_inventory(stack)
            && let Some(eye) = self.eye_position()
        {
            // Inventory.placeItemBackInInventory: `player.drop(stack, false)`.
            self.throw_from_eyes(rest, eye, false, false);
        }
    }
    /// `Player.giveExperienceLevels`, and the level change reported to the mods.
    pub(super) fn give_levels(&mut self, levels: i32) {
        let old_level = self.experience.level;
        self.add_experience_levels(levels);
        self.native_player_level_changed(old_level);
    }
    /// `ServerPlayer.giveExperienceLevels`: the mods of a server player may change
    /// or cancel the levels, and every fifth level gained plays the level-up sound
    /// (at most every 100 ticks).
    pub(super) fn add_experience_levels(&mut self, mut levels: i32) {
        // ServerPlayer.giveExperienceLevels
        if levels == 0 {
            return;
        }
        if mod_api::__private::listened(mod_api::HookId::PlayerXpLevelChange)
            && let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            let mut cancel = false;
            self.native_player_xp_level_change(player, &name, &mut levels, &mut cancel);
            if cancel {
                return;
            }
        }
        self.experience.add_levels(levels);
        let level = self.experience.level;
        self.play_level_up(levels, level);
    }
    /// `Player.onEnchantmentPerformed`: the cost leaves the level directly, not
    /// through `giveExperienceLevels`, and the mods hear of the level change.
    pub(super) fn enchantment_performed(&mut self, cost: i32) {
        let old_level = self.experience.level;
        self.experience.add_levels(-cost);
        self.native_player_level_changed(old_level);
    }
    /// `Player.giveExperienceLevels`: all players near its feet hear the sound.
    pub(super) fn play_level_up(&mut self, amount: i32, level: i32) {
        if let Some(volume) = self.level_up_sound.give_levels(amount, level) {
            let at = self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]);
            self.audio
                .play("minecraft:entity.player.levelup", at, volume, 1.0);
        }
    }
    /// Whether the result slot may be taken (`mayPickup`).
    fn may_take_result(&self) -> bool {
        let Some(s) = self.station.as_ref() else {
            return false;
        };
        match s.kind {
            Kind::Anvil => {
                (self.creative || self.experience.level >= s.anvil.cost) && s.anvil.cost > 0
            }
            _ => true,
        }
    }
    /// `EnchantmentMenu.clickMenuButton`.
    fn click_enchant(&mut self, button: usize) {
        let Some(s) = self.station.as_ref() else {
            return;
        };
        let cost = s.offers.costs[button];
        let lapis_needed = button as u32 + 1;
        let Some(item) = s.inputs[0].clone() else {
            return;
        };
        let lapis = s.inputs[1].as_ref().map_or(0, |l| l.count);
        if lapis < lapis_needed && !self.creative {
            return;
        }
        if cost <= 0
            || (self.experience.level < lapis_needed as i32 || self.experience.level < cost)
                && !self.creative
        {
            return;
        }
        if self.remote.is_some() {
            // EnchantmentScreen.mouseClicked: the client menu took it, the server enchants.
            self.remote_station_button(button as i32);
            return;
        }
        let Some(enchanted) = self.table_enchant(self.level.xp_seed, button, cost, &item) else {
            return;
        };
        let pos = s.pos;
        let enchanted_item = enchanted.clone();
        self.enchantment_performed(lapis_needed as i32);
        self.level.xp_seed = self.next_enchantment_seed();
        if let Some(s) = self.station.as_mut() {
            s.inputs[0] = Some(enchanted);
            if !self.creative
                && let Some(l) = s.inputs[1].as_mut()
            {
                l.count -= lapis_needed;
                if l.count == 0 {
                    s.inputs[1] = None;
                }
            }
        }
        let pitch = self.world.random.next_float() * 0.1 + 0.9;
        self.award_custom_stat("enchant_item", 1);
        self.trigger_enchanted_item(&enchanted_item, lapis_needed as i32);
        self.play_at("minecraft:block.enchantment_table.use", pos, 1.0, pitch);
        self.station_changed();
    }
    /// Mouse click while a station or the brewing stand is open. True when handled.
    /// A station's own buttons a controller can focus besides its slots
    /// (GUI origin relative): offers, patterns, effects, enchantments and
    /// stonecutter recipes.
    pub(super) fn station_targets(&self) -> Vec<[f32; 4]> {
        let Some(s) = self.station.as_ref() else {
            return Vec::new();
        };
        match s.kind {
            Kind::Merchant => self.merchant_targets(),
            Kind::Loom => self.loom_targets(),
            Kind::Beacon => self.beacon_targets(),
            Kind::Enchanting => (0..3)
                .map(|i| {
                    let (x, y, w, h) = enchant_button(i);
                    [x, y, w, h]
                })
                .collect(),
            Kind::Stonecutter if s.inputs[0].is_some() => (s.start
                ..(s.start + 12).min(s.stone.recipes.len()))
                .map(|index| {
                    let p = index - s.start;
                    [
                        52.0 + (p % 4) as f32 * 16.0,
                        14.0 + (p / 4) as f32 * 18.0,
                        16.0,
                        18.0,
                    ]
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    pub(super) fn station_click(&mut self, right: bool) -> bool {
        let cursor = self.cursor.input();
        // A server's brewing stand: its slots are the server's.
        if self.station.is_none() && (!self.brewing_open() || self.remote.is_some()) {
            return false;
        }
        let batch = HudBatch::new(self.slot_viewport(), self.settings.gui_scale_inputs());
        let (ox, oy) = self.inventory_origin(&batch);
        let local = (cursor.0 - ox, cursor.1 - oy);
        let shift = self.has_shift_down();
        // A slot a mod moved (`set_screen_slot`) is clicked where it is drawn, even
        // over a station button; with no moved slot hit, buttons keep their order.
        let slot = self.slot_at(&batch, cursor.0, cursor.1);
        let moved_hit = slot.is_some_and(|slot| self.moved_slot(slot).is_some());
        if let Some(kind) = self.station.as_ref().map(|s| s.kind) {
            if kind == Kind::Merchant && !right && !moved_hit && self.merchant_click(local) {
                return true;
            }
            if kind == Kind::Merchant && self.remote.is_some() {
                // A server's trading window: its slots are the server's.
                return false;
            }
            if kind == Kind::Loom && !right && !moved_hit && self.loom_click(local) {
                return true;
            }
            if kind == Kind::Beacon && !right && !moved_hit && self.beacon_click(local) {
                return true;
            }
            if kind == Kind::Enchanting && !right && !moved_hit {
                for i in 0..3 {
                    let (x, y, w, h) = enchant_button(i);
                    if inside(local, x, y, w, h) {
                        self.click_enchant(i);
                        return true;
                    }
                }
            }
            if kind == Kind::Stonecutter && !moved_hit && self.stonecutter_click(local) {
                return true;
            }
            if kind == Kind::Anvil && !right && !moved_hit && self.anvil_name_click(ox, oy) {
                return true;
            }
        }
        let Some(slot) = slot else {
            return true;
        };
        // Every station's clicks (and the brewing stand's) run on the
        // verified menu engine.
        let input = if shift {
            horizon_client::menu::Input::QuickMove
        } else {
            horizon_client::menu::Input::Pickup
        };
        self.click_open_inventory(Some(slot), i32::from(right), input);
        true
    }
    /// Recompute after slot changes; the anvil box follows its input item.
    fn station_after_input(&mut self) {
        let anvil_input = self
            .station
            .as_ref()
            .filter(|s| s.kind == Kind::Anvil && s.inputs[0] != s.anvil_last)
            .map(|s| s.inputs[0].clone());
        if let Some(input) = anvil_input {
            // AnvilScreen.slotChanged: the box follows its input item.
            let name = input
                .as_ref()
                .map(|i| self.stack_hover_name(i))
                .unwrap_or_default();
            if let Some(s) = self.station.as_mut() {
                s.anvil_last = input;
                anvil::input_changed(s, name);
            }
            if let Some(search) = self.recipe_ui.search.as_mut() {
                // `setFocused(name)`: the Screen gives the focus to the rename
                // box alone, taking it from the recipe book's search box.
                search.focused = false;
            }
        }
        self.station_changed();
    }
    /// `StonecutterScreen.mouseClicked` on its recipe grid: `clickMenuButton`
    /// with the cell's index (an empty cell's too), and the select sound when
    /// the menu took it.
    /// Beside the grid, a press on the scroller's track holds it (`scrolling`).
    fn stonecutter_click(&mut self, local: (f32, f32)) -> bool {
        let Some(s) = self.station.as_mut() else {
            return false;
        };
        s.scrolling = false;
        if s.inputs[0].is_some() && !s.stone.recipes.is_empty() {
            let start = s.start;
            if self.stonecutter_recipe_click(local, start) {
                return true;
            }
        }
        if inside(local, 119.0, 9.0, 12.0, 54.0)
            && let Some(s) = self.station.as_mut()
        {
            s.scrolling = true;
            return true;
        }
        false
    }
    fn stonecutter_recipe_click(&mut self, local: (f32, f32), start: usize) -> bool {
        for index in start..start + 12 {
            let p = index - start;
            let (x, y) = (52.0 + (p % 4) as f32 * 16.0, 14.0 + (p / 4) as f32 * 18.0);
            if !inside(local, x, y, 16.0, 18.0) {
                continue;
            }
            let mut taken = false;
            let flag = &mut taken;
            self.menu_session(|menu, env, _| {
                *flag = menu.button(env, index as i32);
                Some(*flag)
            });
            if taken {
                self.audio
                    .play("minecraft:ui.stonecutter.select_recipe", None, 0.25, 1.0);
                self.remote_station_button(index as i32);
                return true;
            }
        }
        false
    }
    /// A D-pad step off the visible rows of a station's list, from the row
    /// under the cursor: the list scrolls a row, if it can, and the cursor
    /// stays. False leaves the step to go on to whatever is that way.
    pub(super) fn station_list_step(&mut self, up: bool) -> bool {
        let Some(batch) = self.gui_batch() else {
            return false;
        };
        let (ox, oy) = self.inventory_origin(&batch);
        let local = (self.cursor.input().0 - ox, self.cursor.input().1 - oy);
        if !off_visible_rows(&self.station_targets(), local, up) {
            return false;
        }
        let shown = |g: &Self| {
            g.station.as_ref().map(|s| {
                let merchant = s.merchant.as_ref().map(|m| m.scroll);
                (s.start, s.loom.start_row, merchant)
            })
        };
        let before = shown(self);
        self.station_scroll(if up { 1.0 } else { -1.0 });
        shown(self) != before
    }
    /// `StonecutterScreen.mouseScrolled`.
    pub(super) fn station_scroll(&mut self, d: f32) {
        self.merchant_scroll(d);
        self.loom_scroll(d);
        let Some(s) = self.station.as_mut() else {
            return;
        };
        if s.kind != Kind::Stonecutter || !s.stonecutter_scrolls() {
            return;
        }
        let rows = stonecutter_offscreen_rows(s.stone.recipes.len());
        s.stonecutter_scroll_to(s.scroll - d / rows as f32);
    }
    /// The mouse moved with a button held on a station: the loom's,
    /// stonecutter's and merchant's scrollers follow it.
    pub(super) fn station_drag(&mut self) {
        self.loom_drag();
        self.merchant_drag();
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return;
        };
        let (_, oy) = self.inventory_origin(&HudBatch::new(size, self.settings.gui_scale_inputs()));
        let y = self.cursor.input().1 - oy;
        // `StonecutterScreen.mouseDragged`.
        if let Some(s) = self.station.as_mut()
            && s.kind == Kind::Stonecutter
            && s.scrolling
            && s.stonecutter_scrolls()
        {
            s.stonecutter_scroll_to(stonecutter_drag_offs(y));
        }
    }
    /// A mouse button let go: no scroller is held any more.
    pub(super) fn station_release(&mut self) {
        self.loom_release();
        if let Some(s) = self.station.as_mut() {
            s.scrolling = false;
            if let Some(m) = s.merchant.as_mut() {
                m.dragging = false;
            }
        }
    }
    /// Whether keyboard text goes to the anvil rename box.
    pub(super) fn station_typing(&self) -> bool {
        self.screen == Screen::Inventory
            && self
                .station
                .as_ref()
                .is_some_and(|s| s.kind == Kind::Anvil && s.inputs[0].is_some())
    }
    pub(super) fn station_text(&mut self, text: Option<&str>, backspace: bool) {
        // The recipe book's search box takes scripted typing too.
        if self.recipe_search_focused() {
            self.recipe_text(text, backspace);
            return;
        }
        let Some(s) = self.station.as_mut() else {
            return;
        };
        if backspace {
            s.rename.delete_chars(-1);
        } else if let Some(t) = text {
            s.rename.insert_text(t);
        }
        self.anvil_name_edited();
    }
    /// `AnvilScreen.keyPressed`: the rename box handles the key.
    pub(super) fn station_key(&mut self, key: winit::keyboard::KeyCode) -> bool {
        // `EditBox.keyPressed` (the anvil's rename box): the word modifier
        // is `hasControlDownWithQuirk`.
        let (ctrl, shift) = (self.has_control_down_with_quirk(), self.has_shift_down());
        let Some(s) = self.station.as_mut() else {
            return false;
        };
        if !s.rename.key(key, ctrl, shift) {
            return false;
        }
        self.anvil_name_edited();
        true
    }
    /// Ctrl+A/C/V/X in the anvil's rename box (an `EditBox` of 50) or the
    /// recipe book's search box.
    pub(super) fn station_shortcut(&mut self, shortcut: horizon_client::clipboard::EditShortcut) {
        if self.recipe_search_focused() {
            self.recipe_shortcut(shortcut);
            return;
        }
        let Some(s) = self.station.as_mut() else {
            return;
        };
        if s.rename.shortcut(shortcut, &mut self.clipboard) {
            self.anvil_name_edited();
        }
    }
    /// `AnvilScreen.onNameChanged`: caret movement and selection leave
    /// the result alone. The item's default name is sent as an empty name.
    fn anvil_name_edited(&mut self) {
        let Some(mut s) = self
            .station
            .take_if(|s| s.kind == Kind::Anvil && s.name != s.rename.value)
        else {
            return;
        };
        // A predicted input change can reset the box before its name is sent.
        let previous = self.anvil_item_name(&s);
        s.name.clone_from(&s.rename.value);
        let changed = self.anvil_item_name(&s) != previous;
        self.station = Some(s);
        if changed {
            self.refresh_open_anvil();
            self.remote_anvil_rename();
        }
    }
    /// A click in the anvil's name box (`EditBox.onClick`).
    fn anvil_name_click(&mut self, ox: f32, oy: f32) -> bool {
        let open = self.station.as_ref().is_some_and(|s| s.kind == Kind::Anvil);
        if !open {
            return false;
        }
        let (x, y, w, h) = (ox + 62.0, oy + 24.0, 103.0, 12.0);
        let (mx, my) = self.cursor.input();
        if mx < x || my < y || mx >= x + w || my >= y + h {
            return false;
        }
        let shift = self.has_shift_down();
        let Some(s) = self.station.as_mut() else {
            return false;
        };
        s.rename.x = x;
        s.rename.y = y;
        s.rename.width = w;
        s.rename.click(&self.gui.atlas, mx, shift, false);
        true
    }
    /// AnvilScreen's name box, drawn after the station picture.
    fn draw_anvil_name(&mut self, batch: &mut HudBatch, ox: f32, oy: f32) {
        let Some(s) = self.station.as_mut() else {
            return;
        };
        let edit = &mut s.rename;
        edit.x = ox + 62.0;
        edit.y = oy + 24.0;
        edit.width = 103.0;
        edit.height = 12.0;
        edit.bordered = false;
        edit.focused = true;
        edit.text_color = u32::MAX;
        edit.max_length = anvil::NAME_CHARS;
        let hovered = edit.hovered_at(self.cursor.pixel());
        edit.draw_hovered(batch, &self.gui.atlas, None, hovered);
    }

    // ---------------------------------------------------------------- drawing

    fn part(
        batch: &mut HudBatch,
        atlas: &horizon_client::hud::HudAtlas,
        name: &str,
        src: (f32, f32),
        size: (f32, f32),
        dst: (f32, f32),
    ) {
        if let Some(mut r) = atlas.sprites.get(name).copied() {
            let (du, dv) = ((r.u1 - r.u0) / r.w as f32, (r.v1 - r.v0) / r.h as f32);
            r.u0 += src.0 * du;
            r.v0 += src.1 * dv;
            r.u1 = r.u0 + size.0 * du;
            r.v1 = r.v0 + size.1 * dv;
            batch.rect_uv(dst.0, dst.1, size.0, size.1, r, u32::MAX);
        }
    }
    /// Text in the Standard Galactic alphabet (`minecraft:alt`), cut to `max` pixels.
    fn galactic(&self, batch: &mut HudBatch, text: &str, x: f32, y: f32, max: f32, color: u32) {
        let atlas = &self.gui.atlas;
        let Some(sheet) = atlas.sprites.get("font/ascii_sga").copied() else {
            batch.text(atlas, text, x, y, color, false);
            return;
        };
        let cell = sheet.texels((atlas.width, atlas.height)).0 / 16;
        let (px, py) = (
            (sheet.u0 * atlas.width as f32).round() as u32,
            (sheet.v0 * atlas.height as f32).round() as u32,
        );
        let mut cursor = x;
        for ch in text.chars() {
            let advance = if ch == ' ' {
                4.0
            } else {
                let code = ch as u32;
                if !(0x41..=0x5A).contains(&code) && !(0x61..=0x7A).contains(&code) {
                    continue;
                }
                let (col, row) = (code % 16, code / 16);
                let (cx, cy) = (px + col * cell, py + row * cell);
                let used = u32::from(atlas.galactic_widths[code as usize]);
                let advance = (used as f32 * 8.0 / cell as f32 + 0.5).floor() + 1.0;
                if cursor + advance - x > max {
                    break;
                }
                let r = horizon_client::hud::Rect {
                    u0: cx as f32 / atlas.width as f32,
                    v0: cy as f32 / atlas.height as f32,
                    u1: (cx + cell) as f32 / atlas.width as f32,
                    v1: (cy + cell) as f32 / atlas.height as f32,
                    w: cell,
                    h: cell,
                };
                batch.rect_uv(cursor, y, 8.0, 8.0, r, color);
                advance
            };
            if cursor + advance - x > max {
                break;
            }
            cursor += advance;
        }
    }
    fn galactic_deferred(
        &self,
        batch: &mut HudBatch,
        text: &str,
        x: f32,
        y: f32,
        max: f32,
        color: u32,
    ) {
        self.galactic(batch, text, x, y, max, color);
    }
}
