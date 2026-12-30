//! Clicks on an open container menu: `AbstractContainerMenu.clicked` run by the menu engine
//! (`menu_session`, `click_open_inventory`, `menu_ops`), a shift-click's quick move, the creative screen's own
//! display and throw clicks, and a mouse button over the inventory (`click_inventory`).
use super::*;

/// `ArmorSlot.mayPlace`: the stack's own `equippable` slot is the slot's.
fn armor_slot_accepts(
    items: &horizon_client::items::Items,
    stack: &ItemStack,
    slot: usize,
) -> bool {
    let wanted = ["head", "chest", "legs", "feet"][slot - 560];
    horizon_client::item_sync::equippable_slot(stack, items).as_deref() == Some(wanted)
}

/// `ItemStack.getMaxStackSize` of the stack a click merges into, with the native
/// `item_stack_max_stack_size` hook applied through the player's loop context.
fn merge_max(
    context: &horizon_world::native_load_context::LoopContext,
    items: &horizon_client::items::Items,
    stack: &ItemStack,
) -> u32 {
    horizon_client::menu::item_max_stack(Some(context), items, stack)
}

impl Game<'_> {
    /// `quickMoveStack` of the open plain menu for a shift-click.
    pub(super) fn inventory_quick_move(&mut self, slot: usize) -> bool {
        self.click_open_inventory(Some(slot), 0, horizon_client::menu::Input::QuickMove)
    }
    /// `AbstractContainerMenu.clicked` on the open inventory, crafting table,
    /// chest, hopper, dispenser or furnace menu, run by the verified menu
    /// engine (`horizon_client::menu`). `slot` None is outside the window.
    /// False when the open screen is not one the engine models.
    pub(super) fn click_open_inventory(
        &mut self,
        slot: Option<usize>,
        button: i32,
        input: horizon_client::menu::Input,
    ) -> bool {
        // CreativeModeInventoryScreen.slotClicked checks before touching a
        // display slot, hotbar stack or the Survival Inventory tab.
        if self.screen == Screen::Creative
            && input == horizon_client::menu::Input::Throw
            && self.local_throw_limit() == Some(0)
        {
            return true;
        }
        if let Some(slot) = slot
            && slot >= Creative::DISPLAY
            && self.creative_tab_open()
        {
            self.creative_display_click(slot, button, input);
            return true;
        }
        if let Some(slot) = slot
            && input == horizon_client::menu::Input::Throw
            && self.carried.is_some()
            && self.remote.is_some()
            && ((slot < 9 && self.creative_tab_open()) || self.creative_inventory_open())
        {
            self.creative_throw_carrying(slot, button);
            return true;
        }
        self.menu_ops(&[(slot, button, input)])
    }
    /// `CreativeModeInventoryScreen.slotClicked`: THROW while a stack is carried, on an item
    /// tab's hotbar slot or any slot of the Survival Inventory tab. The menu's own THROW needs an
    /// empty hand, so the screen drops from the slot itself: one item, or with the control key
    /// the whole stack (on the inventory tab `Slot.remove(getMaxStackSize())`), through
    /// `handleCreativeModeItemDrop`, then sends the slot (`broadcastChanges`,
    /// `handleCreativeModeItemAdd`); the carried stack stays. Only the server drops it: this is
    /// the client of a server (`remote`).
    pub(super) fn creative_throw_carrying(&mut self, slot: usize, button: i32) {
        let Some(old) = self.slot_mut(slot).clone() else {
            return;
        };
        let count = if button == 0 {
            1
        } else if self.creative_inventory_open() {
            let max = world_items!(self)
                .get(&old.item)
                .map_or(64, |i| i.max_stack);
            old.count.min(max)
        } else {
            old.count
        };
        let before = self.player_equipment();
        let left = old.count - count;
        *self.slot_mut(slot) = (left > 0).then(|| ItemStack {
            count: left,
            ..old.clone()
        });
        self.player_equipment_changed(&before);
        self.apply_equipment();
        self.remote_creative_throw(ItemStack { count, ..old });
        self.send_creative_slots();
    }
    /// A click on an item tab's display slot: the screen's own handling
    /// (`creative::click_display`), never the menu's.
    pub(super) fn creative_display_click(
        &mut self,
        slot: usize,
        button: i32,
        input: horizon_client::menu::Input,
    ) {
        use horizon_client::creative::{DisplayClick, click_display};
        if self.creative_screen.tab().search {
            // CreativeModeInventoryScreen.slotClicked: moveCursorToEnd, then
            // setHighlightPos(0), so typing replaces the whole query.
            let search = &mut self.creative_screen.search;
            search.move_cursor_to_end(false);
            search.highlight = 0;
        }
        let shown = self
            .creative_screen
            .display_window(&self.pack.names)
            .stack(slot)
            .cloned();
        let catalog = world_items!(self);
        // `ItemStack.getMaxStackSize`: the stack's own component before the item's,
        // so a stack that says 16 is taken 16 at a time.
        let max = |s: &ItemStack| {
            horizon_client::creative::creative_stack_limit(
                s,
                catalog.get(&s.item).map_or(64, |i| i.max_stack),
            )
        };
        match click_display(&mut self.carried, shown.as_ref(), max, button, input) {
            DisplayClick::Hotbar(i, stack) if i < self.inventory.len() => {
                self.inventory[i] = Some(stack);
            }
            DisplayClick::Offhand(stack) => self.offhand = Some(stack),
            // handleCreativeModeItemDrop: on a server the stack goes to it (SetCreativeModeSlot
            // to slot -1), which drops it; a local drop here would never reach the server.
            DisplayClick::Drop(stack) if self.remote.is_some() => self.remote_creative_throw(stack),
            DisplayClick::Drop(stack) => {
                self.player_drop(stack);
            }
            _ => {}
        }
        // handleCreativeModeItemAdd / broadcastChanges: a swapped-in hotbar slot goes out now.
        if self.remote.is_some() {
            self.send_creative_slots();
        }
    }
    /// Bedrock's tick when a stack splits: a right-click with an empty hand on a stack of more
    /// than one, which the menu halves. Returns the clicked slot and the counts that confirm
    /// the click actually did it (the stack before, and the half the hand should hold after).
    /// Read through `slot_view`: a crafting result slot is computed, not stored. `&mut self`
    /// stays, as for `split_done`: a mod point's signature hash covers the receiver.
    pub(super) fn split_click(
        &mut self,
        ops: &[(Option<usize>, i32, horizon_client::menu::Input)],
    ) -> Option<(usize, u32, u32)> {
        let [(Some(slot), 1, horizon_client::menu::Input::Pickup)] = ops else {
            return None;
        };
        if self.carried.is_some() {
            return None;
        }
        let stack = self.slot_view(*slot)?;
        (stack.count > 1).then(|| (*slot, stack.count, stack.count.div_ceil(2)))
    }
    /// Whether the menu did the split `split_click` described: the hand took the upper half and
    /// the clicked slot kept the lower one.
    pub(super) fn split_done(&mut self, split: (usize, u32, u32)) -> bool {
        let (slot, before, half) = split;
        let carried = self.carried.as_ref().is_some_and(|c| c.count == half);
        carried
            && self
                .slot_view(slot)
                .is_some_and(|s| s.count.saturating_add(half) == before)
    }
    /// Several clicks on one menu instance (a quick craft drag is three).
    pub(super) fn menu_ops(
        &mut self,
        ops: &[(Option<usize>, i32, horizon_client::menu::Input)],
    ) -> bool {
        use horizon_client::menu::Input;
        // BundleMouseActions.onSlotClicked: a Shift click or a swap clears the bundle's selection.
        for &(slot, _, input) in ops {
            if let (Some(slot), Input::QuickMove | Input::Swap) = (slot, input) {
                self.unselect_bundle(slot);
            }
        }
        if self.remote.is_some() && self.screen == Screen::Inventory {
            // On a server the clicks are the server's: predicted and sent.
            return self.remote_menu_ops(ops);
        }
        // The owner's shift-click in a mod block entity's menu asks the mods first, as a
        // guest's does (`lan_mod_quick_move`).
        if let [(Some(slot), button @ 0..=1, Input::QuickMove)] = ops
            && self.owner_mod_quick_move(*slot, *button)
        {
            // The mod moved the stack: the selected tool may be gone, as after any menu click.
            self.apply_equipment();
            return true;
        }
        if let [(Some(slot), button, input)] = ops {
            self.crafter_slot_clicked(*slot, *button, *input);
        }
        let split = self.split_click(ops);
        let ops = ops.to_vec();
        let done = self.menu_session(move |menu, env, to_menu| {
            let mut clicks = Vec::new();
            for &(slot, button, input) in &ops {
                let menu_slot = match slot {
                    Some(g) => {
                        if g == 200 && input != Input::QuickMove {
                            return None;
                        }
                        match to_menu(g) {
                            Some(i) => i as i32,
                            None => return None,
                        }
                    }
                    None => -999,
                };
                clicks.push((menu_slot, button, input));
            }
            let mut detail_keys = Vec::new();
            for (menu_slot, button, input) in clicks {
                // `AbstractContainerMenu.clicked`: the "Container click"
                // crash details are set before the click runs, because a
                // throw becomes a `ReportedException` naming them.
                let details = menu.crash_details(menu_slot, button, input);
                for (key, value) in &details {
                    horizon_client::crash::set_detail(key, value.clone());
                    if !detail_keys.contains(key) {
                        detail_keys.push(*key);
                    }
                }
                if let Err(exception) = menu.click(env, menu_slot, button, input) {
                    // The `ReportedException` equivalent: the crash hook
                    // writes the report with the details above. The panic
                    // unwinds `menu_session` before anything is copied
                    // back, so nothing of this click is kept.
                    panic!("{exception}");
                }
            }
            for key in detail_keys {
                horizon_client::crash::clear_detail(key);
            }
            Some(true)
        });
        // CreativeModeInventoryScreen.slotClicked: the changed slots go out with the click.
        if done && self.remote.is_some() && self.screen == Screen::Creative {
            self.send_creative_slots();
        }
        // The pad's own click, and only the pad's: the mouse's split doesn't buzz.
        if done
            && self.input_made_pointer_event()
            && let Some(split) = split
            && self.split_done(split)
        {
            self.input_feedback(horizon_client::input_source::Feedback::ItemStackSplit);
        }
        done
    }

    /// The same slot model used for prediction, without running the click or
    /// recomputing recipes. Populate the rule context only if a part reads it.
    fn inventory_menu_slot_model(
        &self,
        name: &str,
        slot: usize,
    ) -> Option<(horizon_client::menu::Kind, horizon_client::menu::Menu)> {
        use horizon_client::menu::{Kind, PLAYER_INVENTORY_MENU, SlotRules};
        let kind = self.screen_menu_kind()?;
        let mut menu = self.screen_menu_model(kind);
        (slot < menu.slot_count()).then_some(())?;
        // A mod screen's hidden slots (`native_screen_slots`) are not in the
        // menu the server keeps either: nothing can go there.
        if let Kind::Mod(_) = kind
            && let Some(internal) = i32::try_from(slot)
                .ok()
                .and_then(|s| Self::inventory_screen_slot(name, s))
            && !self.slots().contains(&internal)
        {
            menu.hide_slot(slot);
        }
        if kind == Kind::CrafterBlock
            && let Some(BlockEntity::Crafter(c)) = self.container_kind()
        {
            for (i, off) in c.disabled.iter().enumerate() {
                menu.data[i] = i32::from(*off);
            }
        }
        let rules_id = menu
            .registry_id()
            .or((kind == Kind::Inventory).then_some(PLAYER_INVENTORY_MENU));
        if rules_id.is_some_and(|id| self.listens(id)) {
            for (i, internal) in (0..)
                .map_while(|s| Self::inventory_screen_slot(name, s))
                .take(menu.slot_count())
                .enumerate()
            {
                // The rule context contains the menu's own containers, not the player's.
                if internal >= 100 && !(560..=564).contains(&internal) {
                    menu.load_slot(i, self.slot_view(internal));
                }
            }
        }
        Some((kind, menu))
    }

    pub(super) fn inventory_menu_slot_holds(
        &self,
        name: &str,
        slot: usize,
        stack: &ItemStack,
    ) -> Option<u32> {
        use horizon_client::menu::Env;
        let (_, menu) = self.inventory_menu_slot_model(name, slot)?;
        let can_equip = self.menu_can_equip();
        let env = Env {
            enchantments: self.item_enchantments(),
            can_equip: Some(&can_equip),
            ..self.menu_env()
        };
        Some(menu.slot_holds(&env, slot, stack))
    }

    /// Client-side prediction of `Slot.mayPickup` from the open container screen's
    /// menu model, using the client's own creative, level, station, and slot state.
    pub(super) fn inventory_menu_slot_gives(&self, name: &str, slot: usize) -> Option<bool> {
        use horizon_client::menu::{Env, Kind};
        let (kind, mut menu) = self.inventory_menu_slot_model(name, slot)?;
        menu.creative = self.creative;
        menu.levels = self.experience.level;
        if kind == Kind::Anvil
            && let Some(s) = self.station.as_ref()
        {
            menu.data[0] = s.anvil.cost;
        }
        if kind == Kind::Merchant
            && let Some(m) = self.station.as_ref().and_then(|s| s.merchant.as_ref())
        {
            menu.merchant = Some(m.session.clone());
            for i in 0..2 {
                if let Some(internal) = Self::inventory_screen_slot(name, i as i32) {
                    menu.load_slot(i, self.slot_view(internal));
                }
            }
        }
        if matches!(kind, Kind::Inventory | Kind::Crafting | Kind::Mod(_))
            && self.recipes().has_mod_crafting()
        {
            for (i, internal) in (0..)
                .map_while(|s| Self::inventory_screen_slot(name, s))
                .take(menu.slot_count())
                .enumerate()
            {
                if internal >= 100 && !(560..=564).contains(&internal) {
                    menu.load_slot(i, self.slot_view(internal));
                }
            }
        }
        if let Some(internal) = i32::try_from(slot)
            .ok()
            .and_then(|s| Self::inventory_screen_slot(name, s))
        {
            menu.load_slot(slot, self.slot_view(internal));
        }
        let can_equip = self.menu_can_equip();
        let env = Env {
            enchantments: self.item_enchantments(),
            can_equip: Some(&can_equip),
            ..self.menu_env()
        };
        Some(menu.slot_gives(&env, slot))
    }

    fn screen_menu_kind(&self) -> Option<horizon_client::menu::Kind> {
        use horizon_client::menu::Kind;
        if self.creative_tab_open() {
            return Some(Kind::ItemPicker);
        }
        if let Some(columns) = self.mount_menu_columns().filter(|_| {
            // A mod's screen in the mount screen's place keeps the mount's menu.
            self.remote.is_some()
                && (self.mount_active()
                    || self.screen == super::Screen::Mod
                        && self.native_replaced_screen
                            == Some(super::ReplacedScreen::Stock(super::Screen::Inventory)))
        }) {
            return Some(Kind::Mount(columns));
        }
        let station = self.station.as_ref().map(|s| s.kind);
        if station == Some(stations::Kind::Merchant) {
            return Some(Kind::Merchant);
        }
        if matches!(self.container_kind(), Some(BlockEntity::Crafter(_))) {
            return Some(Kind::CrafterBlock);
        }
        Some(match station {
            Some(stations::Kind::Loom) => Kind::Loom,
            Some(stations::Kind::Stonecutter) => Kind::Stonecutter,
            Some(stations::Kind::Grindstone) => Kind::Grindstone,
            Some(stations::Kind::Cartography) => Kind::Cartography,
            Some(stations::Kind::Anvil) => Kind::Anvil,
            Some(stations::Kind::Smithing) => Kind::Smithing,
            Some(stations::Kind::Enchanting) => Kind::Enchanting,
            Some(stations::Kind::Beacon) => Kind::Beacon,
            _ if self.container.is_some() => match self.container_kind()? {
                BlockEntity::Chest(_) => match self.open_container_size() {
                    5 => Kind::Hopper,
                    9 => Kind::Dispenser,
                    27 if self.container.is_some_and(|(x, y, z)| {
                        let id = self.world.block(x, y, z);
                        storage::is_shulker_box(self.res.behaviours(), id)
                    }) =>
                    {
                        Kind::Shulker
                    }
                    n => Kind::Chest((n / 9).clamp(1, 6)),
                },
                BlockEntity::Brewing(_) => Kind::Brewing,
                BlockEntity::Mod(_) => Kind::Mod(horizon_client::containers::mod_menu_type(
                    self.remote_menu_type()?,
                )?),
                BlockEntity::Furnace(f) => Kind::Furnace(
                    match f.kind.recipe_type().trim_start_matches("minecraft:") {
                        "blasting" => "blasting",
                        "smoking" => "smoking",
                        _ => "smelting",
                    },
                ),
                _ => return None,
            },
            None if !self.mount_active() && self.craft_size == 3 => Kind::Crafting,
            None if !self.mount_active() => Kind::Inventory,
            _ => return None,
        })
    }

    fn screen_menu_model(&self, kind: horizon_client::menu::Kind) -> horizon_client::menu::Menu {
        use horizon_client::menu::{Kind, Menu};
        let mut menu = Menu::new(kind);
        let menu_id = if matches!(kind, Kind::Mount(_)) {
            Some("horizon:mount_inventory")
        } else if matches!(kind, Kind::Inventory | Kind::ItemPicker) {
            None
        } else {
            self.remote_menu_type()
        };
        menu.set_registry_id(menu_id);
        menu.set_block_pos(self.container.map(|(x, y, z)| [x, y, z]));
        if matches!(kind, Kind::Mount(_)) {
            menu.mount = self.mount_menu_entity();
        }
        menu
    }

    /// Works the open trading screen's result out again. Apart from `menu_session`, which
    /// calls it and is generic over what it runs.
    fn merchant_result_again(&mut self) {
        self.menu_session(|menu, env, _| {
            menu.merchant_update(env);
            Some(true)
        });
    }

    /// The open menu as the verified engine (`horizon_client::menu`): the
    /// game's slots are copied in, `run` acts on it, and the slots, carried
    /// stack, menu data and drops are copied back when it returns Some(true)
    /// (Some(false): handled, nothing kept; None: not handled). False when the
    /// open screen is not one the engine models or `run` did not handle it.
    pub(super) fn menu_session(
        &mut self,
        run: impl FnOnce(
            &mut horizon_client::menu::Menu,
            &horizon_client::menu::Env,
            &dyn Fn(usize) -> Option<usize>,
        ) -> Option<bool>,
    ) -> bool {
        use horizon_client::menu::{Env, Kind};
        #[derive(Clone, Copy)]
        struct Map {
            container: usize,
            table: bool,
            cells: usize,
            plain: bool,
            equipment: bool,
        }
        impl Map {
            fn main(&self) -> usize {
                match (self.plain, self.table) {
                    (false, _) => self.container,
                    (true, true) => 10,
                    (true, false) => 9,
                }
            }
            fn to_menu(self, g: usize) -> Option<usize> {
                let main = self.main();
                if self.plain {
                    match g {
                        200 => Some(0),
                        100..109 if g - 100 < self.cells => Some(1 + g - 100),
                        560..564 if !self.table => Some(5 + g - 560),
                        564 if !self.table => Some(45),
                        9..36 => Some(main + g - 9),
                        0..9 => Some(main + 27 + g),
                        _ => None,
                    }
                } else {
                    match g {
                        300.. if g < 300 + self.container => Some(g - 300),
                        9..36 => Some(main + g - 9),
                        0..9 => Some(main + 27 + g),
                        560..564 if self.equipment => Some(main + 36 + g - 560),
                        564 if self.equipment => Some(main + 40),
                        _ => None,
                    }
                }
            }
            fn to_game(self, i: usize) -> Option<usize> {
                let main = self.main();
                if self.plain {
                    match i {
                        0 => None,
                        1..=9 if i - 1 < self.cells => Some(100 + i - 1),
                        5..9 if !self.table => Some(560 + i - 5),
                        45 if !self.table => Some(564),
                        _ if i >= main && i < main + 27 => Some(9 + i - main),
                        _ if i >= main + 27 && i < main + 36 => Some(i - main - 27),
                        _ => None,
                    }
                } else if i < self.container {
                    Some(300 + i)
                } else if i < self.container + 27 {
                    Some(9 + i - self.container)
                } else if i < self.container + 36 {
                    Some(i - self.container - 27)
                } else if self.equipment && i < self.container + 40 {
                    Some(560 + i - (self.container + 36))
                } else if self.equipment && i == self.container + 40 {
                    Some(564)
                } else {
                    None
                }
            }
        }
        let Some(kind) = self.screen_menu_kind() else {
            return false;
        };
        let mut menu = self.screen_menu_model(kind);
        let anvil_open = kind == Kind::Anvil;
        let merchant_open = kind == Kind::Merchant;
        // Menu slot -> game slot, for every menu slot.
        let mut plain_map = None;
        let game_of: Vec<Option<usize>> = match kind {
            Kind::ItemPicker => {
                // ItemPickerMenu: the display slots (clicked by the screen), then the hotbar.
                (0..45).map(|_| None).chain((0..9).map(Some)).collect()
            }
            Kind::Mount(columns) => [Some(mount_menu::SADDLE), Some(mount_menu::ARMOR)]
                .into_iter()
                .chain((0..columns * 3).map(|i| Some(mount_menu::CHEST + i)))
                .chain((9..36).chain(0..9).map(Some))
                .collect(),
            Kind::CrafterBlock => (300..309)
                .chain(9..36)
                .chain(0..9)
                .map(Some)
                .chain([None])
                .collect(),
            Kind::Merchant
            | Kind::Loom
            | Kind::Stonecutter
            | Kind::Grindstone
            | Kind::Cartography
            | Kind::Enchanting
            | Kind::Beacon
            | Kind::Anvil
            | Kind::Smithing => {
                let (inputs, result) = match kind {
                    Kind::Stonecutter => (1, Some(stations::RESULT)),
                    Kind::Beacon => (1, None),
                    Kind::Enchanting => (2, None),
                    Kind::Loom | Kind::Smithing => (3, Some(stations::RESULT)),
                    _ => (2, Some(stations::RESULT)),
                };
                (stations::INPUT..stations::INPUT + inputs)
                    .chain(result)
                    .chain(9..36)
                    .chain(0..9)
                    .map(Some)
                    .collect()
            }
            _ => {
                let plain = matches!(kind, Kind::Inventory | Kind::Crafting);
                let map = Map {
                    container: match kind {
                        Kind::Brewing => 5,
                        Kind::Furnace(_) => 3,
                        Kind::Mod(t) => t.slots,
                        _ if plain => 0,
                        _ => self.open_container_size(),
                    },
                    table: kind == Kind::Crafting,
                    cells: self.craft_size * self.craft_size,
                    plain,
                    equipment: matches!(kind, Kind::Mod(t) if t.player_equipment),
                };
                plain_map = Some(map);
                (0..menu.slot_count()).map(|i| map.to_game(i)).collect()
            }
        };
        // The plain map also takes the crafting result slot (a shift-click on it).
        let to_menu = |g: usize| match plain_map {
            Some(map) => map.to_menu(g),
            None => game_of.iter().position(|x| *x == Some(g)),
        };
        menu.brewed_potion_hook = !mod_api::__private::mods().is_empty();
        menu.mod_result_hook = self.remote.is_none()
            && matches!(kind, Kind::Mod(_))
            && self.container.is_some()
            && menu.registry_id().is_some()
            && mod_api::__private::listened(mod_api::HookId::MenuSlotTake);
        menu.prepare_result_hook = kind == Kind::Smithing
            && self.remote.is_none()
            && mod_api::__private::listened(mod_api::HookId::PrepareSmithingResult);
        let total = menu.slot_count();
        let before: Vec<Option<ItemStack>> = game_of
            .iter()
            .map(|g| g.and_then(|g| self.slot_mut(g).clone()))
            .collect();
        let carried = self.carried.clone();
        let creative = self.creative;
        // CreativeModeInventoryScreen clicks the menu itself and sends every
        // changed slot, which the server sets by player.
        let equipment_before = (self.screen == Screen::Creative).then(|| self.player_equipment());
        let station_menu = self.station.as_ref().map(|s| {
            (
                s.loom.selected.map_or(-1, |i| i as i32),
                s.loom.patterns.clone(),
            )
        });
        let stone = self
            .station
            .as_ref()
            .map(|s| (s.selected.map_or(-1, |i| i as i32), s.stone.clone()));
        let crafter_data = match self.container_kind() {
            Some(BlockEntity::Crafter(c)) => Some((c.disabled, c.is_triggered())),
            _ => None,
        };
        // The merchant's session, lent to the menu for this click.
        let mut session = self
            .station
            .as_ref()
            .and_then(|s| s.merchant.as_ref())
            .map(|m| (m.session.clone(), m.mob));
        if let Some((s, mob)) = session.as_mut() {
            self.merchant_sync_in(s, *mob);
        }
        // Crafting and cartography read and derive the level's maps; a
        // server's (the client menu's ContainerLevelAccess.NULL) doesn't.
        let level_maps = (matches!(kind, Kind::Cartography | Kind::Crafting | Kind::Inventory)
            && self.remote.is_none())
        .then(|| {
            before
                .iter()
                .flatten()
                .chain(self.inventory.iter().flatten())
                .chain(self.carried.iter())
                .cloned()
                .collect::<Vec<_>>()
        })
        .filter(|held| {
            kind == Kind::Cartography
                || held
                    .iter()
                    .filter_map(maps::map_id)
                    .any(|id| self.map(id).is_some())
        })
        .map(|held| self.level_maps(&held));
        let next_map = if merchant_open { self.peek_map_id() } else { 0 };
        let map_pool = if merchant_open {
            self.map_id_pool()
        } else {
            None
        };
        let tag = |t: &str| self.structure_tag(t);
        let maps = trading::GameMaps {
            terrain: self.end.locator(),
            structure_tag: &tag,
            made: Default::default(),
            next_id: std::cell::Cell::new(next_map),
            pool: map_pool,
        };
        let trade_env = horizon_client::merchant::TradeEnv {
            trades: &self.stations().trades,
            enchantments: &self.stations().enchantments,
            maps: Some(&maps),
        };
        let menu_can_equip = self.menu_can_equip();
        let env = Env {
            enchantments: self.item_enchantments(),
            trade: Some(&trade_env),
            maps: level_maps.as_ref().map(|m| m as _),
            can_equip: Some(&menu_can_equip),
            ..self.menu_env()
        };
        menu.creative = creative;
        menu.throws_left = self.local_throw_limit();
        menu.selected = self.selected;
        menu.levels = self.experience.level;
        if anvil_open {
            // The rename box as AnvilScreen.onNameChanged gives it to the menu.
            menu.anvil.name = self.station.as_ref().map(|s| self.anvil_item_name(s));
        }
        for (i, stack) in before.iter().enumerate() {
            // Restoring an open anvil is not an input change. Only the
            // operation below can run `AnvilMenu.createResult`.
            if anvil_open {
                menu.load_slot(i, stack.clone());
            } else {
                menu.set_slot(&env, i, stack.clone());
            }
        }
        // The off hand is part of the inventory even when the menu has no slot for it.
        let offhand_mapped = game_of.contains(&Some(564));
        if !offhand_mapped {
            menu.set_player_item(40, self.offhand.clone());
        }
        menu.settle(&env);
        if kind == Kind::Loom
            && let Some((selected, patterns)) = station_menu
        {
            // The menu's state between clicks: what set_slot recomputed is replaced.
            menu.data[0] = selected;
            menu.loom_patterns = patterns;
            menu.set_slot(&env, 3, before[3].clone());
        }
        if kind == Kind::Stonecutter
            && let Some((selected, state)) = stone
        {
            // The same: the list and selection between clicks, then the result.
            menu.stone_restore(&env, selected, state);
            menu.set_slot(&env, 1, before[1].clone());
        }
        if anvil_open && let Some(s) = self.station.as_ref() {
            // The same: the cost, material cost and rename flag between clicks, as
            // the station's createResult and the mods' anvil_update left them (the
            // result came with the slots), so a take is predicted as the server makes it.
            menu.data[0] = s.anvil.cost;
            menu.anvil.repair_count = s.anvil.repair_item_count_cost;
            menu.anvil.only_renaming = s.anvil.only_renaming;
        }
        if kind == Kind::Enchanting
            && let Some(s) = self.station.as_ref()
        {
            // The offers between clicks (what copying the slots in flagged is not a change).
            menu.enchant_changed = false;
            for i in 0..3 {
                menu.data[i] = s.offers.costs[i];
                menu.data[7 + i] = s.offers.clues[i].as_ref().map_or(-1, |(_, l)| *l as i32);
            }
            menu.data[3] = self.level.xp_seed;
        }
        if let Some((disabled, triggered)) = crafter_data {
            for (i, d) in disabled.iter().enumerate() {
                menu.data[i] = i32::from(*d);
            }
            menu.data[9] = i32::from(triggered);
        }
        menu.carried = carried;
        menu.drops.clear();
        if kind == Kind::Merchant {
            // Attached after the slots were set: setting them is not a click.
            menu.merchant = session.map(|(s, _)| s);
        }
        // `FurnaceResultSlot.checkTakeAchievements` pays out on what left the output slot.
        let furnace_before = if matches!(kind, Kind::Furnace(_)) {
            menu.slot(2).cloned().map_or(0, |s| s.count)
        } else {
            0
        };
        let outcome = run(&mut menu, &env, &to_menu);
        let made = maps.made.take();
        match outcome {
            None => return false,
            Some(false) => return true,
            Some(true) => {}
        }
        // On a server the clicks only predict: the server drops, crafts and
        // makes maps itself.
        let predicting = self.remote.is_some();
        if !predicting {
            self.register_exploration_maps(made);
            for (item, count) in std::mem::take(&mut menu.crafted_counts) {
                self.award_stat("crafted", &item, count);
            }
        }
        let mut offers_heard = false;
        if let Some(s) = menu.merchant.take() {
            offers_heard = s.unheard;
            self.merchant_sync_out(s);
        }
        let after: Vec<Option<ItemStack>> = (0..total).map(|i| menu.slot(i).cloned()).collect();
        // Only a furnace has a result slot to compare: an enchanting table has two slots.
        let furnace_after = if matches!(kind, Kind::Furnace(_)) {
            after[2].as_ref().map_or(0, |s| s.count)
        } else {
            0
        };
        let carried = menu.carried.take();
        let dropped = std::mem::take(&mut menu.dropped);
        let sounds = std::mem::take(&mut menu.sounds);
        // A bundle's sounds are the player's own (`Entity.playSound`): the
        // client plays them as it clicks, predicting or not.
        for sound in std::mem::take(&mut menu.player_sounds) {
            self.player_menu_sound(sound);
        }
        let crafted = std::mem::take(&mut menu.crafted);
        let brewed = std::mem::take(&mut menu.brewed);
        let brewed_potion_takes = std::mem::take(&mut menu.brewed_potion_takes);
        let mod_result_takes = menu.take_mod_result_notices();
        let equipped = std::mem::take(&mut menu.equipped);
        let item_crafted = std::mem::take(&mut menu.item_crafted);
        for (_, stack, _) in &item_crafted {
            self.tutorial_get_item(Some(stack));
        }
        for (i, stack) in after.into_iter().enumerate() {
            if let Some(g) = game_of[i] {
                *self.slot_mut(g) = stack;
            }
        }
        self.carried = carried;
        if !offhand_mapped {
            self.offhand = menu.player_item(40).cloned();
        }
        if offers_heard {
            // The offers a level-up rolled are the mods' now, so one can be sold.
            self.merchant_result_again();
        }
        if !predicting {
            // The result slot and the player's inventory are already written.
            // A listener can now refill the machine without being overwritten.
            if !mod_result_takes.is_empty()
                && let (Some(menu_id), Some((x, y, z))) = (menu.registry_id(), self.container)
            {
                let uuid = self.native_acting_id();
                for (slot, taken, left) in &mod_result_takes {
                    self.native_menu_slot_take(
                        uuid,
                        menu_id,
                        Some([x, y, z]),
                        *slot,
                        taken,
                        left.as_ref(),
                    );
                }
            }
            if !brewed_potion_takes.is_empty() {
                let (player, entity_id) = (self.native_acting_id(), self.own_entity_id());
                for stack in &brewed_potion_takes {
                    self.native_player_brewed_potion(player, entity_id, stack);
                }
            }
            for stack in dropped {
                self.player_drop(stack);
            }
            self.award_crafted(&crafted);
            for stack in &brewed {
                self.trigger_brewed_potion(stack);
            }
            if furnace_before > furnace_after
                && self.remote.is_none()
                && let (Some(pos), Some(p)) = (self.container, self.player.as_ref())
            {
                let at = [p.position.x, p.position.y, p.position.z];
                let recipes = self.award_furnace_recipes(pos, at);
                self.award_furnace_used_recipes(pos, &recipes);
            }
        } else if self.screen == Screen::Creative {
            // A THROW in the creative screen with an empty hand: on an item tab's hotbar
            // `AbstractContainerMenu.doClick` calls `Player.handleCreativeModeItemDrop`, on the
            // Survival Inventory tab the screen does. The stack goes to the server, the slot
            // follows with the others (SetCreativeModeSlot). Only the server can drop it; the
            // slot has already given it up.
            for stack in dropped {
                self.remote_creative_throw(stack);
            }
        }
        if kind == Kind::Loom {
            if let Some(s) = self.station.as_mut() {
                s.loom.selected = usize::try_from(menu.data[0]).ok();
                s.loom.patterns = std::mem::take(&mut menu.loom_patterns);
            }
            // A server's loom plays its own sounds (the client's menu has no level).
            for sound in sounds.into_iter().filter(|_| !predicting) {
                self.station_sound(sound);
            }
            self.loom_screen_changed();
        } else if kind == Kind::Cartography {
            for sound in sounds.into_iter().filter(|_| !predicting) {
                self.station_sound(sound);
            }
        } else if kind == Kind::Stonecutter {
            let input_changed = before[0] != menu.slot(0).cloned();
            if let Some(s) = self.station.as_mut() {
                s.selected = usize::try_from(menu.data[0]).ok();
                s.stone = std::mem::take(&mut menu.stone);
                if input_changed {
                    s.stonecutter_changed();
                }
            }
            for sound in sounds.into_iter().filter(|_| !predicting) {
                self.station_sound(sound);
            }
        }
        if let Some(amount) = menu.ground.take().filter(|_| !predicting)
            && let Some(pos) = self.station.as_ref().map(|s| s.pos)
        {
            self.grindstone_taken(pos, amount);
        }
        // `ItemCombinerMenu.slotsChanged`: changing a player slot does not
        // recreate the anvil result, even if a reload changed its eligibility.
        if kind == Kind::Smithing || (anvil_open && menu.anvil_created()) {
            self.combiner_session_end(&menu, predicting);
        }
        if kind == Kind::Enchanting && (menu.enchant_changed || before[0] != menu.slot(0).cloned())
        {
            // EnchantmentMenu.slotsChanged: new offers for the item.
            self.station_changed();
        }
        if kind == Kind::CrafterBlock {
            self.apply_crafter_slot_states(&menu);
        }
        if matches!(kind, Kind::Furnace(_))
            && let Some(BlockEntity::Furnace(f)) = self
                .container
                .and_then(|k| self.world.block_entities.get_mut(&k))
        {
            // AbstractFurnaceBlockEntity.setItem: only a new input restarts cooking.
            f.input_clicked(
                &self.loop_context,
                world_recipes!(self),
                world_items!(self),
                before[0].clone(),
            );
        }
        match equipment_before {
            Some(before) => self.player_equipment_changed(&before),
            None => {
                for (slot, stack) in equipped {
                    self.player_equipped(slot, stack.as_ref());
                }
            }
        }
        self.apply_equipment();
        if let Some(maps) = level_maps {
            self.register_made_maps(maps);
        }
        true
    }
    /// `CrafterBlockEntity.setSlotState`: the menu's slot states land on the
    /// block entity, whose `setChanged` marks the chunk for saving.
    pub(super) fn apply_crafter_slot_states(&mut self, menu: &horizon_client::menu::Menu) {
        let Some(key) = self.container else {
            return;
        };
        let Some(BlockEntity::Crafter(c)) = self.world.block_entities.get_mut(&key) else {
            return;
        };
        let mut changed = false;
        for (i, d) in c.disabled.iter_mut().enumerate() {
            let disabled = menu.data[i] == 1;
            changed |= *d != disabled;
            *d = disabled;
        }
        if changed {
            self.container_changed(key);
        }
    }
    pub(super) fn click_inventory(&mut self, right: bool) {
        self.click_inventory_inner(right, true);
    }
    /// `click_inventory` for `inventory_press`, which already offered this
    /// press to the recipe book: a refused repeat click on the last placed
    /// recipe is unclaimed (`recipe_book_click` false), and dispatching to
    /// the book again would reach the button underneath the alternatives
    /// overlay it just consumed and place a different recipe instead.
    pub(super) fn click_inventory_after_book(&mut self, right: bool) {
        self.click_inventory_inner(right, false);
    }
    fn click_inventory_inner(&mut self, right: bool, try_book: bool) {
        if self.mod_browser_press(right) || self.mount_click(right) {
            return;
        }
        if try_book && self.recipe_book_click(right) {
            return;
        }
        if self.station_click(right) {
            return;
        }
        if self.remote.is_some() {
            return self.remote_click(right);
        }
        let batch = HudBatch::new(self.slot_viewport(), self.settings.gui_scale_inputs());
        let Some(slot) = self.slot_at(&batch, self.cursor.input().0, self.cursor.input().1) else {
            return;
        };
        let held_shift = self.has_shift_down();
        if self.crafter_click(slot, held_shift, right) {
            return;
        }
        if held_shift && self.container.is_some() && self.container_quick_move(slot) {
            if let Some(key) = self.container {
                self.world.mark_dirty((key.0 >> 4, key.2 >> 4));
            }
            return;
        }
        if let Some(c) = &self.carried
            && self.refuses(slot, c)
        {
            return;
        }
        let shift = held_shift;
        if slot >= 300
            && let Some(key) = self.container
        {
            self.world.mark_dirty((key.0 >> 4, key.2 >> 4));
        }
        let is_furnace = matches!(self.container_kind(), Some(BlockEntity::Furnace(_)));
        if is_furnace && slot == 302 {
            // FurnaceResultSlot: take only.
            let Some(result) = self.slot_mut(302).take() else {
                return;
            };
            match &mut self.carried {
                None => self.carried = Some(result),
                Some(c)
                    if c.item == result.item
                        && c.count + result.count
                            <= merge_max(&self.loop_context, world_items!(self), c) =>
                {
                    c.count += result.count
                }
                _ => *self.slot_mut(302) = Some(result),
            }
            return;
        }
        // Changing the input restarts cooking (AbstractFurnaceBlockEntity.setItem).
        let furnace_input = (is_furnace && slot == 300).then(|| self.slot_mut(300).clone());
        if slot == 200 {
            // ResultSlot: take the crafted stack and consume one of each ingredient.
            let mut crafted = 0;
            while let Some((recipe, result)) = self.craft_recipe() {
                let made = (result.item.clone(), result.count);
                let taken = result.clone();
                let cells = self.craft_size * self.craft_size;
                let ingredients = self.craft_grid[..cells].to_vec();
                if shift {
                    // A partial add would keep the inserted part without spending ingredients.
                    if !self.inventory_fits_stack(&result) {
                        break;
                    }
                    if self.add_stack_to_inventory(result).is_some() {
                        break;
                    }
                } else {
                    match &mut self.carried {
                        None => self.carried = Some(result),
                        Some(c)
                            if c.item == result.item
                                && c.count + result.count
                                    <= merge_max(&self.loop_context, world_items!(self), c) =>
                        {
                            c.count += result.count
                        }
                        _ => return,
                    }
                }
                let remainders = self.craft_grid_remainders(&recipe);
                for cell in self.craft_grid.iter_mut() {
                    if let Some(s) = cell {
                        s.count -= 1;
                        if s.count == 0 {
                            *cell = None;
                        }
                    }
                }
                for (i, rest) in remainders.into_iter().enumerate() {
                    let Some(rest) = rest else { continue };
                    match &mut self.craft_grid[i] {
                        cell @ None => *cell = Some(rest),
                        Some(c) if c.same_item_same_components(&rest) => c.count += rest.count,
                        _ => self.give_or_drop(rest),
                    }
                }
                crafted += 1;
                // `ResultSlot.onTake` (native_item_crafted): recipe, stack taken, grid before.
                let player = self.native_acting_id();
                let id = horizon_client::crafting::qualified(&recipe);
                self.native_item_crafted(player, &id, &taken, &ingredients);
                self.tutorial_get_item(Some(&taken));
                self.award_stat("crafted", &made.0, made.1 as i32);
                self.award_crafted(&[(id, ingredients)]);
                if !shift || crafted >= 64 {
                    break;
                }
            }
            return;
        }
        if shift
            && (slot < 36 || (560..564).contains(&slot) || (100..109).contains(&slot))
            && self.inventory_quick_move(slot)
        {
            return;
        }
        if (560..564).contains(&slot) {
            let fits = self
                .carried
                .as_ref()
                .is_none_or(|c| armor_slot_accepts(self.res.items(), c, slot));
            if !fits {
                return;
            }
            std::mem::swap(&mut self.carried, &mut self.armor[slot - 560]);
            self.apply_equipment();
            return;
        }
        let carried = self.carried.take();
        let current = self.slot_mut(slot).take();
        let items = self.items();
        let (new_slot, new_carried) = match (carried, current) {
            (None, Some(mut s)) if right => {
                let half = s.count.div_ceil(2);
                s.count -= half;
                let taken = ItemStack {
                    count: half,
                    ..s.clone()
                };
                ((s.count > 0).then_some(s), Some(taken))
            }
            (None, s) => (None, s),
            (Some(mut c), None) if right => {
                let one = ItemStack {
                    count: 1,
                    ..c.clone()
                };
                c.count -= 1;
                (Some(one), (c.count > 0).then_some(c))
            }
            (Some(c), None) => (Some(c), None),
            (Some(mut c), Some(mut s)) if c.same_item_same_components(&s) => {
                let room = merge_max(&self.loop_context, items, &s).saturating_sub(s.count);
                let moved = if right {
                    1.min(room).min(c.count)
                } else {
                    room.min(c.count)
                };
                s.count += moved;
                c.count -= moved;
                (Some(s), (c.count > 0).then_some(c))
            }
            (Some(c), Some(s)) => (Some(c), Some(s)),
        };
        self.carried = new_carried;
        *self.slot_mut(slot) = new_slot;
        if let Some(before) = furnace_input
            && let Some(BlockEntity::Furnace(f)) = self
                .container
                .and_then(|k| self.world.block_entities.get_mut(&k))
        {
            f.input_clicked(
                &self.loop_context,
                world_recipes!(self),
                world_items!(self),
                before,
            );
        }
    }

    /// A screen closed or lost its pointer: discard the unfinished click gesture.
    pub(super) fn reset_inventory_clicks(&mut self) {
        self.inv_clicks.cancel_drag();
        self.inv_drag = None;
        self.last_inv_click = None;
        // A fresh `AbstractContainerScreen` starts with no pending double
        // click and an empty `lastQuickMoved`.
        self.inv_double_click = false;
        self.last_quick_moved = None;
    }

    /// A sound a menu click made the player play (a bundle's insert or
    /// remove): `Entity.playSound` at the player.
    pub(super) fn player_menu_sound(&mut self, sound: &str) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let at = [p.position.x, p.position.y, p.position.z];
        let (volume, pitch) =
            horizon_client::bundle::sound_volume_pitch(sound, || self.world.random.next_float());
        if self.is_logical_server() {
            self.audio.play(sound, Some(at), volume, pitch);
        } else {
            self.play_client_player_sound(sound, volume, pitch);
        }
    }
}

#[cfg(test)]
mod stack_component_click_tests {
    use super::{armor_slot_accepts, merge_max};
    use horizon_client::items::{ItemInfo, ItemStack, Items};
    use horizon_core::nbt::Tag;

    /// A click into an armour slot reads the carried stack's `equippable`
    /// component, so a patched item fits where it says and a removed one
    /// fits nowhere.
    #[test]
    fn an_armour_slot_click_reads_the_stacks_equippable() {
        let mut items = Items::for_tests(Default::default());
        std::sync::Arc::make_mut(&mut items.items).insert(
            "minecraft:iron_helmet".into(),
            ItemInfo {
                equip_slot: Some("head".into()),
                ..Default::default()
            },
        );
        let helmet = ItemStack::new("minecraft:iron_helmet", 1);
        assert!(armor_slot_accepts(&items, &helmet, 560));
        assert!(!armor_slot_accepts(&items, &helmet, 561));

        let mut patched = helmet.clone();
        patched.data_mut().set_other(
            "minecraft:equippable",
            Some(Tag::compound([("slot", Tag::String("chest".into()))])),
        );
        assert!(!armor_slot_accepts(&items, &patched, 560));
        assert!(armor_slot_accepts(&items, &patched, 561));

        let mut removed = helmet.clone();
        removed.data_mut().set_other(
            "!minecraft:equippable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(!armor_slot_accepts(&items, &removed, 560));
    }

    /// A merge takes as much as the target stack's own `max_stack_size`, so a
    /// removed component leaves room for none.
    #[test]
    fn a_merge_reads_the_stacks_own_max_stack_size() {
        let items = Items::for_tests(Default::default());
        let server_load = crate::game::test_server_load();
        let context =
            server_load.loop_context(horizon_world::native_load_context::LoopSide::Server, []);
        let mut stone = ItemStack::new("minecraft:stone", 1);
        stone
            .data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(16)));
        assert_eq!(merge_max(&context, &items, &stone), 16);
        stone.data_mut().set_other(
            "!minecraft:max_stack_size",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(merge_max(&context, &items, &stone), 1);
    }
}
