//! Crafting for LAN guests: the inventory's 2x2 grid (window 0) and the
//! crafting table (`minecraft:crafting`) run the host's menu engine
//! (`horizon_client::menu`, `Kind::Inventory` / `Kind::Crafting`) over the
//! guest's inventory, with vanilla's packets: OpenScreen, container clicks
//! and their corrections, and the grid back into the inventory when the menu
//! closes (`AbstractContainerMenu.clearContainer`).
use super::{Game, transactions::decision::MenuOwner};
use horizon_client::lan::recipes;
use horizon_client::{
    containers::{BlockEntity, ModMenuType},
    furnace::FurnaceCooking,
    items::{ItemStack, Items},
    lan::{
        guest::Guest,
        menu::{ModCraft, Slots, linked_slot_count, read_links, write_links},
    },
    menu::{
        Env, Input, Kind, Menu,
        place::{PostPlace, TransferCheck, TransferError},
    },
};
use horizon_protocol::packets::play::{self, Clientbound as C};

/// `AbstractContainerMenu.dropOrPlaceInInventory`: actual network disconnects
/// drop inputs; a live close still returns them to the inventory.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuRemoval {
    Live,
    Disconnected,
}

/// The guest's menus the game runs: kept between clicks, so a drag (quick
/// craft) spans them as in vanilla.
#[derive(Default)]
pub(super) struct GuestCrafting {
    /// The inventory menu; its grid lives in the hub's guest.
    pub(super) inventory: MenuOwner<Option<Box<Menu>>>,
    /// The open crafting table: its window, state id, menu and block.
    pub(super) table: MenuOwner<Option<(i32, i32, Box<Menu>, [i32; 3])>>,
    /// The open furnace's or brewing stand's window and menu (`AbstractFurnaceMenu`,
    /// `BrewingStandMenu`); its slots live in the block entity and the hub's
    /// container menu keeps the client in sync.
    pub(super) machine: MenuOwner<Option<(i32, Box<Menu>)>>,
}

/// The most containers `native_recipe_sources` adds to one placement.
const MAX_RECIPE_SOURCES: usize = 64;
/// `GuestPlay::recipe_checks`: what one viewer check adds, and from what the
/// next goes unanswered: 40 at once, then four a second.
const RECIPE_CHECK_COST: u32 = 5;
const RECIPE_CHECK_LIMIT: u32 = 200;
/// The most containers `native_menu_links` links one menu's slots to.
const MAX_MENU_LINKS: usize = 64;

/// ServerboundContainerClickPacket's input.
pub(super) fn input(id: i32) -> Input {
    match id {
        0 => Input::Pickup,
        1 => Input::QuickMove,
        2 => Input::Swap,
        3 => Input::Clone,
        4 => Input::Throw,
        5 => Input::QuickCraft,
        _ => Input::PickupAll,
    }
}

/// The armor's player-container slots, head to feet (`Inventory` 39..36).
const ARMOR: [usize; 4] = [39, 38, 37, 36];
const OFFHAND: usize = 40;

/// The guest's inventory, armor, off hand, selection and carried stack into `menu`.
pub(super) fn load_player(menu: &mut Menu, g: &Guest) {
    for i in 0..36 {
        menu.set_player_item(i, g.inventory[i].clone());
    }
    for (k, slot) in ARMOR.into_iter().enumerate() {
        menu.set_player_item(slot, g.armor[k].clone());
    }
    menu.set_player_item(OFFHAND, g.offhand.clone());
    menu.selected = g.selected;
    menu.creative = g.creative();
    menu.levels = g.xp_level;
    menu.carried = g.carried.clone();
}

/// The guest's 2x2 crafting grid (`craft_grid`) into their kept inventory menu: only the slots
/// that differ. In vanilla the grid lives in the menu, so a click on an unchanged grid makes no
/// result again; writing the same stacks back would, with no recipe hint, and replace what a
/// recipe-book placement made (`InventoryMenu.finishPlacingRecipe`) with the first match.
fn load_craft_grid(menu: &mut Menu, env: &Env, grid: [Option<ItemStack>; 4]) {
    for (k, stack) in grid.into_iter().enumerate() {
        if menu.slot(1 + k) != stack.as_ref() {
            menu.set_slot(env, 1 + k, stack);
        }
    }
}

/// The vanilla menu engine's kind for a guest's menu over block entity `entity`, with the
/// container's slots: a furnace's, a brewing stand's, a crafter's, or a content mod's menu type
/// with its slots' rules. None for the others, whose clicks the hub runs.
pub(super) fn machine_menu(
    entity: &BlockEntity,
    mod_type: Option<&'static horizon_client::containers::ModMenuType>,
) -> Option<(Kind, Vec<Option<ItemStack>>)> {
    Some(match entity {
        BlockEntity::Furnace(f) => {
            let recipe = match f.kind.recipe_type() {
                "minecraft:blasting" => "blasting",
                "minecraft:smoking" => "smoking",
                _ => "smelting",
            };
            (Kind::Furnace(recipe), f.items.to_vec())
        }
        BlockEntity::Brewing(b) => (Kind::Brewing, b.items.to_vec()),
        BlockEntity::Crafter(c) => (Kind::CrafterBlock, c.items.to_vec()),
        BlockEntity::Mod(m) => {
            let t = mod_type?;
            let mut items = m.items.clone();
            items.resize(t.slots, None);
            (Kind::Mod(t), items)
        }
        _ => return None,
    })
}

/// `load_player` back.
pub(super) fn store_player(menu: &mut Menu, g: &mut Guest) {
    for i in 0..36 {
        g.inventory[i] = menu.player_item(i).cloned();
    }
    for (k, slot) in ARMOR.into_iter().enumerate() {
        g.armor[k] = menu.player_item(slot).cloned();
    }
    g.offhand = menu.player_item(OFFHAND).cloned();
    g.carried = menu.carried.take();
}

/// Try intact insertion into the guest's main inventory. The rest stay saved with the player.
fn return_retained_inputs(guest: &mut Guest, items: &Items) {
    guest.retained_inputs.retain(|stack| {
        !crate::game::place_whole_in_empty(&mut guest.inventory, stack.max_stack_size(items), stack)
    });
}

/// Inventory.placeItemBackInInventory for each stack: what doesn't fit is
/// left for Player.drop (creative players keep it too).
fn place_back(menu: &mut Menu, env: &Env, stacks: Vec<ItemStack>) {
    menu.creative = false;
    for mut stack in stacks {
        menu.give(env, &mut stack);
        if stack.count > 0 {
            menu.dropped.push(stack);
        }
    }
}

impl Game<'_> {
    /// `LocalPlayer.doLimitedCrafting`: whether limited crafting is active.
    pub fn limited_crafting(&self) -> bool {
        self.remote.as_ref().map_or_else(
            || {
                self.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::LIMITED_CRAFTING)
            },
            |r| r.do_limited_crafting,
        )
    }

    /// The station tables this game's menus list by: in single player the
    /// window lists those of the server it runs, whose world's packs it never
    /// loads itself (the server takes the owner's buttons by them).
    fn menu_stations(&self) -> &horizon_client::stations::StationData {
        self.recipe_ui
            .integrated_stations
            .as_deref()
            .unwrap_or_else(|| self.stations())
    }
    pub(super) fn menu_env(&self) -> Env<'_> {
        Env {
            crafting_remainder: Some(self),
            player: self
                .lan_acting_uuid
                .or_else(|| self.remote.as_ref().map(|r| r.profile())),
            player_entity_id: Some(self.own_entity_id()),
            loop_context: &self.loop_context,
            items: self.items(),
            recipes: self.recipes(),
            brewing: &self.stations().brewing,
            banners: self.active_banners(),
            station_recipes: &self.menu_stations().recipes,
            stonecutting: self.recipe_ui.server_properties.stonecutting.as_ref(),
            enchantments: &self.stations().enchantments,
            names: &self.pack.names,
            trade: None,
            maps: None,
            limited_crafting: self.limited_crafting(),
            can_equip: None,
            // A remote session predicts from the server's confirmed book,
            // not the local settings book (which never learns server
            // recipes): with limited crafting on, the empty local set
            // claimed every result slot empty (#21435).
            known_recipes: match (&self.remote, &self.recipe_ui.book) {
                (Some(_), Some(book)) => Some(book as &dyn crate::menu::KnownRecipes),
                (Some(_), None) => {
                    static EMPTY: std::collections::BTreeSet<String> =
                        std::collections::BTreeSet::new();
                    Some(&EMPTY as &dyn crate::menu::KnownRecipes)
                }
                (None, _) => Some(&self.level.recipe_book as &dyn crate::menu::KnownRecipes),
            },
            slot_rules: Some(self),
            item_names: Some(self),
        }
    }

    /// Runs `op` on the guest's menu with their inventory copied in and back.
    pub(super) fn guest_menu_op<R>(
        &mut self,
        gi: usize,
        menu: &mut Menu,
        op: impl FnOnce(&mut Menu, &Env) -> R,
    ) -> Option<R> {
        self.lan.as_ref()?;
        // Crafting and cartography read and derive this level's saved maps.
        let maps = matches!(
            menu.kind(),
            Kind::Cartography | Kind::Crafting | Kind::Inventory
        )
        .then(|| {
            let g = &self.lan.as_ref().unwrap().hub.guests[gi];
            (0..menu.slot_count())
                .filter_map(|s| menu.slot(s).cloned())
                .chain(g.inventory.iter().flatten().cloned())
                .chain(g.carried.clone())
                .collect::<Vec<_>>()
        })
        .filter(|held| {
            menu.kind() == Kind::Cartography
                || held
                    .iter()
                    .filter_map(super::maps::map_id)
                    .any(|id| self.map(id).is_some())
        })
        .map(|held| self.level_maps(&held));
        let host = self.lan.as_ref()?;
        // `ArmorSlot.mayPlace` asks the parts with the game as `Host`: the menu is the guest's own.
        let parts = self.menu_can_equip();
        let env = Env {
            crafting_remainder: Some(self),
            player: Some(host.hub.guests[gi].uuid),
            player_entity_id: Some(host.hub.guests[gi].entity_id),
            loop_context: &self.loop_context,
            maps: maps.as_ref().map(|m| m as &dyn horizon_client::menu::Maps),
            limited_crafting: host.hub.limited_crafting,
            can_equip: Some(&parts),
            known_recipes: Some(&host.hub.guests[gi].recipe_book),
            // A remote guest's client lists the packet's stonecutter
            // choices; the integrated server's owner, the window's own.
            stonecutting: host.hub.stonecutter_table(host.hub.guests[gi].uuid),
            ..self.menu_env()
        };
        let limits = host.hub.guests[gi]
            .menu
            .as_ref()
            .map(|opened| opened.slots.stack_limits(&self.world, opened.size))
            .unwrap_or_default();
        menu.set_container_limits(limits);
        menu.set_block_pos(
            host.hub.guests[gi]
                .menu
                .as_ref()
                .and_then(|opened| opened.pos)
                .map(|(x, y, z)| [x, y, z]),
        );
        load_player(menu, &host.hub.guests[gi]);
        menu.brewed_potion_hook = !mod_api::__private::mods().is_empty();
        menu.item_smelted_hook = menu.brewed_potion_hook;
        menu.prepare_result_hook = match menu.kind() {
            Kind::Smithing => mod_api::__private::listened(mod_api::HookId::PrepareSmithingResult),
            Kind::Inventory | Kind::Crafting | Kind::Mod(_) => {
                mod_api::__private::listened(mod_api::HookId::PrepareItemCraftResult)
            }
            _ => false,
        };
        let result = op(menu, &env);
        drop(parts);
        self.guest_bundle_sounds(gi, std::mem::take(&mut menu.player_sounds));
        if let Some(maps) = maps {
            self.register_made_maps(maps);
        }
        // A taken anvil result waits for AnvilCraftEvent.Pre: what the click
        // dropped waits with it (lan_station_op throws it or refuses the take).
        let dropped = if menu.anvil_craft.is_some() {
            Vec::new()
        } else {
            std::mem::take(&mut menu.dropped)
        };
        let equipped = std::mem::take(&mut menu.equipped);
        let brewed = std::mem::take(&mut menu.brewed);
        let brewed_potion_takes = std::mem::take(&mut menu.brewed_potion_takes);
        let crafted = std::mem::take(&mut menu.crafted);
        let item_crafted = std::mem::take(&mut menu.item_crafted);
        let crafted_counts = std::mem::take(&mut menu.crafted_counts);
        menu.drops.clear();
        let host = self.lan.as_mut()?;
        host.hub
            .guests
            .update(gi, |guest| store_player(menu, guest));
        let guest = &host.hub.guests[gi];
        let (conn, uuid, entity_id) = (guest.conn, guest.uuid, guest.entity_id);
        // `ItemStack.onCraftedBy`'s `Stats.ITEM_CRAFTED` count, before the
        // recipe the take used.
        if !crafted_counts.is_empty() {
            self.as_guest(conn, |g| {
                for (item, count) in crafted_counts {
                    g.award_stat("crafted", &item, count);
                }
            });
        }
        if !brewed.is_empty() || !brewed_potion_takes.is_empty() {
            self.as_guest(conn, |g| {
                for stack in &brewed_potion_takes {
                    g.native_player_brewed_potion(uuid, entity_id, stack);
                }
                for stack in &brewed {
                    g.trigger_brewed_potion(stack);
                }
            });
        }
        if !crafted.is_empty() {
            self.as_guest(conn, |g| {
                for (recipe, ingredients) in &crafted {
                    g.trigger_recipe_crafted(recipe, ingredients);
                }
            });
        }
        if !item_crafted.is_empty() {
            self.as_guest(conn, |g| {
                let player = g.native_acting_id();
                for (recipe, stack, inputs) in &item_crafted {
                    // ItemStack.onCraftedBy awards Stats.ITEM_CRAFTED.
                    g.award_stat("crafted", &stack.item, stack.count as i32);
                    g.native_item_crafted(player, recipe, stack, inputs);
                }
            });
        }
        if !equipped.is_empty() {
            self.as_guest(conn, |g| {
                for (slot, stack) in equipped {
                    g.player_equipped(slot, stack.as_ref());
                }
            });
        }
        self.drop_guest_items_thrown(gi, dropped);
        Some(result)
    }

    /// First let a replace hook supply a missing result. Listeners can then
    /// change or clear either that answer or the result of a matching recipe.
    pub(in crate::game) fn prepare_menu_craft(
        &mut self,
        uuid: u128,
        name: &str,
        pos: Option<[i32; 3]>,
        menu: &mut Menu,
    ) -> bool {
        let mut result = menu.crafting_recipe_result().cloned();
        self.native_prepare_item_craft(uuid, name, pos, &mut result);
        self.native_prepare_item_craft_result(uuid, name, pos, menu.crafting_inputs(), &mut result);
        let changed = menu.slot(menu.mod_crafting().map_or(0, |c| c.result)) != result.as_ref();
        menu.set_prepared_craft(result);
        changed
    }

    fn prepare_guest_craft(
        &mut self,
        gi: usize,
        pos: Option<[i32; 3]>,
        menu: &mut Menu,
    ) -> Option<bool> {
        let guest = self.lan.as_ref()?.hub.guests.get(gi)?;
        let (uuid, name) = (guest.uuid, guest.name.clone());
        Some(self.prepare_menu_craft(uuid, &name, pos, menu))
    }

    /// `InventoryMenu.slotsChanged` for guest `uuid`'s crafting grid written outside a click
    /// (a mod's menu slot write, at the root commit): the result made again from the grid, with
    /// `native_prepare_item_craft` as a click has it, kept by the guest and their menu. The
    /// client hears it with the tick's inventory sync.
    pub(super) fn guest_craft_result(&mut self, conn: u32) {
        let Some(g) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn).filter(|g| g.placed))
        else {
            return;
        };
        let uuid = g.uuid;
        let (recipe, recipe_result) = self
            .recipes()
            .find_for(
                &self.loop_context,
                horizon_client::crafting::Crafter::player(Some(uuid)),
                &g.craft_grid,
                2,
                &|_| None,
            )
            .filter(|(id, _)| {
                !self
                    .lan
                    .as_ref()
                    .is_some_and(|host| host.hub.limited_crafting)
                    || g.recipe_book.knows(id)
                    || self.recipes().recipe(id).is_some_and(|r| r.is_special())
            })
            .map(|(id, stack)| (id.to_owned(), stack))
            .unzip();
        let mut result = recipe_result.clone();
        if mod_api::__private::listened(mod_api::HookId::PrepareItemCraft)
            || mod_api::__private::listened(mod_api::HookId::PrepareItemCraftResult)
        {
            let name = g.name.clone();
            let inputs = g.craft_grid.clone();
            self.native_prepare_item_craft(uuid, &name, None, &mut result);
            self.native_prepare_item_craft_result(uuid, &name, None, &inputs, &mut result);
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if host
            .hub
            .update_guest(conn, |g| g.craft_result.clone_from(&result))
            .is_none()
        {
            return;
        }
        let menu = host
            .menus
            .get_mut(&conn)
            .and_then(|p| p.crafting.inventory.take());
        if let Some(mut menu) = menu {
            menu.restore_prepared_craft(recipe, recipe_result, result);
            if let Some(play) = self.lan.as_mut().and_then(|host| host.menus.get_mut(&conn)) {
                *play.crafting.inventory = Some(menu);
            }
        }
    }

    /// `BundleItem.playInsertSound` and the others on the server: the guest's
    /// `Player.playSound`, at them in the players' source, for everyone near
    /// but them (their client played its own prediction). The pitch draws on
    /// the level's random as the click plays each one.
    pub(super) fn guest_bundle_sounds(&mut self, gi: usize, sounds: Vec<&'static str>) {
        if sounds.is_empty() {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let g = &host.hub.guests[gi];
        let players = horizon_client::settings::SOUND_SOURCES
            .iter()
            .position(|s| *s == "player")
            .unwrap_or(0) as i32;
        for name in sounds {
            let (volume, pitch) = horizon_client::bundle::sound_volume_pitch(name, || {
                horizon_core::random::RandomSource::next_float(&mut self.world.random)
            });
            host.hub
                .sound(name, g.position, volume, pitch, players, Some(g.conn));
        }
    }

    /// A click on the guest's inventory menu (window 0): `InventoryMenu`,
    /// crafting grid included. False for other windows.
    pub(super) fn lan_inventory_click(&mut self, conn: u32, p: &play::ContainerClick) -> bool {
        if p.container != 0 {
            return false;
        }
        // handleContainerClick: window 0 is the current menu only while no other
        // window is open; a click on it behind a chest or a trade changes nothing.
        if self.guest_window_open(conn) {
            return true;
        }
        let Some(host) = self.lan.as_mut() else {
            return true;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return true;
        };
        if host.hub.guests[gi].spectator() {
            return true;
        }
        if p.slot == 0
            && host.hub.provenance_host().is_some_and(|standing| {
                host.hub.guests[gi]
                    .craft_grid
                    .iter()
                    .flatten()
                    .any(|stack| standing.holds(stack))
            })
        {
            host.hub.send_inventory(gi);
            return true;
        }
        let crafting = host.menus.entry(conn).or_default();
        let mut menu = crafting
            .crafting
            .inventory
            .take()
            .unwrap_or_else(|| Box::new(Menu::new(Kind::Inventory)));
        let grid = host.hub.guests[gi].craft_grid.clone();
        let shown = host.hub.guests[gi].craft_result.clone();
        let mut observation = self.provenance_click_before(conn, p);
        let mut transformed = false;
        let Some(mut changed) = self.guest_menu_op(gi, &mut menu, |menu, env| {
            load_craft_grid(menu, env, grid);
            // Loading a changed grid recomputes slot zero. Take only the
            // server result the guest was offered, including an empty slot.
            if menu.slot(0) != shown.as_ref() {
                menu.set_prepared_craft(shown);
            }
            let before: Vec<_> = (0..menu.slot_count())
                .map(|s| menu.slot(s).cloned())
                .collect();
            let _ = menu.click(env, i32::from(p.slot), i32::from(p.button), input(p.input));
            transformed = !menu.crafted_counts.is_empty()
                || !menu.item_crafted.is_empty()
                || !menu.crafted.is_empty();
            (0..menu.slot_count())
                .filter(|&s| menu.slot(s) != before[s].as_ref())
                .collect::<Vec<_>>()
        }) else {
            return true;
        };
        if self.prepare_guest_craft(gi, None, &mut menu) == Some(true) && !changed.contains(&0) {
            changed.push(0);
        }
        let Some(host) = self.lan.as_mut() else {
            return true;
        };
        host.hub.guests.update(gi, |g| {
            for k in 0..4 {
                g.craft_grid[k] = menu.slot(1 + k).cloned();
            }
            g.craft_result = menu.slot(0).cloned();
        });
        *host.menus.entry(conn).or_default().crafting.inventory = Some(menu);
        host.hub.inventory_clicked(conn, p, &self.world, &changed);
        if let Some(observation) = &mut observation {
            observation.closed = !transformed;
            if transformed {
                observation.mint = horizon_core::provenance::MintSource::Craft;
                observation.provenance_consumed_crafting_grid();
            }
        }
        self.provenance_click_after(observation, p);
        true
    }

    /// A click on the guest's open furnace, blast furnace, smoker or brewing stand:
    /// the host's `AbstractFurnaceMenu` (fuel slot, take-only result, quick moves by
    /// recipe and fuel), `BrewingStandMenu` (one bottle per slot, ingredient and
    /// blaze powder slots) or a content mod's menu type (`Kind::Mod`) over the
    /// block entity's slots. False for other windows.
    pub(super) fn lan_machine_click(&mut self, conn: u32, p: &play::ContainerClick) -> bool {
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return false;
        };
        let Some((pos, mod_type, hidden, menu_id)) = host.hub.guests[gi]
            .menu
            .as_ref()
            .filter(|m| p.container != 0 && m.window == p.container)
            .and_then(|m| match m.slots {
                Slots::Block(pos) => Some((
                    pos,
                    m.mod_type,
                    m.hidden.clone(),
                    host.hub.registry_name("minecraft:menu", m.kind)?.to_owned(),
                )),
                _ => None,
            })
        else {
            return false;
        };
        // A mod menu type's linked slots show their containers' slots
        // (`native_menu_links`); those with nothing behind them are left out
        // of the click, as a hidden slot is.
        let linked = mod_type.and_then(|t| t.links).map(|l| {
            let links = host.hub.guests[gi]
                .menu
                .as_ref()
                .map(|m| m.links.clone())
                .unwrap_or_default();
            (l, links)
        });
        let mut hidden = hidden;
        if let Some((l, links)) = &linked {
            let bound = linked_slot_count(&self.world, links);
            hidden.extend(l.slots().skip(bound));
        }
        let Some((kind, mut items)) = self
            .world
            .block_entities
            .get(&pos)
            .and_then(|entity| machine_menu(entity, mod_type))
        else {
            return false;
        };
        if let Some((l, links)) = &linked {
            for (k, stack) in l.slots().zip(
                read_links(&self.world, links, l.count)
                    .into_iter()
                    .chain(std::iter::repeat(None)),
            ) {
                items[k] = stack;
            }
        };
        let furnace = matches!(kind, Kind::Furnace(_));
        // CrafterBlockEntity.containerData: the disabled slots, then triggered.
        let crafter_data = match self.world.block_entities.get(&pos) {
            Some(BlockEntity::Crafter(c)) => Some((c.disabled, c.is_triggered())),
            _ => None,
        };
        if host.hub.guests[gi].spectator() {
            // handleContainerClick: nothing changes, and sendAllDataToRemote
            // takes back what the client predicted.
            host.hub.resend_menu(conn, p.container, &self.world);
            return true;
        }
        let mut menu = host
            .menus
            .entry(conn)
            .or_default()
            .crafting
            .machine
            .take()
            .filter(|(window, m)| *window == p.container && m.kind() == kind)
            .map_or_else(|| Box::new(Menu::new(kind)), |(_, m)| m);
        menu.set_registry_id(Some(&menu_id));
        for &slot in &hidden {
            menu.hide_slot(slot);
        }
        // A crafting grid's result is what the guest was shown, the mods' say
        // included, while the grid is as it was then.
        let shown = Self::lan_mod_craft_shown(self.lan.as_ref().unwrap(), gi, &items);
        let mut observation = self.provenance_click_before(conn, p);
        let mut transformed = false;
        let Some(mut changed) = self.guest_menu_op(gi, &mut menu, |menu, env| {
            if matches!(kind, Kind::Mod(_)) {
                menu.load_container(env, &items);
                if let Some(craft) = shown {
                    menu.restore_prepared_craft(craft.recipe, craft.recipe_result, craft.result);
                } else if menu.mod_crafting().is_some() && menu.prepare_result_hook {
                    // A hopper or another player changed the grid. No output
                    // has been approved for it yet. Settle it after this click.
                    menu.set_prepared_craft(None);
                }
            } else {
                for (k, s) in items.iter().enumerate() {
                    menu.set_slot(env, k, s.clone());
                }
            }
            // After the slots: setting a disabled slot (CrafterBlockEntity.setItem) enables it.
            if let Some((disabled, triggered)) = crafter_data {
                for (k, d) in disabled.iter().enumerate() {
                    menu.data[k] = i32::from(*d);
                }
                menu.data[9] = i32::from(triggered);
            }
            let before: Vec<_> = (0..menu.slot_count())
                .map(|s| menu.slot(s).cloned())
                .collect();
            let _ = menu.click(env, i32::from(p.slot), i32::from(p.button), input(p.input));
            transformed = matches!(kind, Kind::Mod(_))
                && (!menu.crafted_counts.is_empty()
                    || !menu.item_crafted.is_empty()
                    || !menu.crafted.is_empty());
            (0..menu.slot_count())
                .filter(|&s| menu.slot(s) != before[s].as_ref())
                .collect::<Vec<_>>()
        }) else {
            return true;
        };
        let mut linked_after = Vec::new();
        match self.world.block_entities.get_mut(&pos) {
            Some(BlockEntity::Furnace(f)) => {
                for k in 0..3 {
                    f.items[k] = menu.slot(k).cloned();
                }
                // AbstractFurnaceBlockEntity.setItem: only a new input restarts cooking.
                f.input_clicked(
                    &self.loop_context,
                    world_recipes!(self),
                    world_items!(self),
                    items[0].clone(),
                );
            }
            // BrewingStandBlockEntity.serverTick notices a new ingredient itself.
            Some(BlockEntity::Brewing(b)) => {
                for k in 0..5 {
                    b.items[k] = menu.slot(k).cloned();
                }
            }
            // The mod's items past its menu's slots stay as they were.
            Some(BlockEntity::Mod(m)) => {
                let n = items.len();
                if m.items.len() < n {
                    m.items.resize(n, None);
                }
                let mut after = menu.container_items();
                // Linked slots go back to their containers, never into the
                // block entity.
                if let Some((l, _)) = &linked {
                    linked_after = l
                        .slots()
                        .filter_map(|k| after.get_mut(k).map(Option::take))
                        .collect();
                }
                for (slot, stack) in m.items.iter_mut().zip(after) {
                    *slot = stack;
                }
            }
            // CrafterBlockEntity.setItem: filling a disabled slot enables it.
            Some(BlockEntity::Crafter(c)) => {
                for k in 0..9 {
                    c.items[k] = menu.slot(k).cloned();
                    c.disabled[k] = menu.data[k] == 1;
                }
            }
            _ => {}
        }
        // FurnaceResultSlot.checkTakeAchievements, each as the click made it.
        let Some(guest) = self.lan.as_ref().map(|host| &host.hub.guests[gi]) else {
            return true;
        };
        let (uuid, entity_id, at) = (guest.uuid, guest.entity_id, guest.position);
        for (stack, removed) in std::mem::take(&mut menu.item_smelted) {
            self.native_item_smelted(uuid, entity_id, stack.as_ref(), removed);
        }
        // The guest took from the output.
        let count = |s: Option<&ItemStack>| s.map_or(0, |s| s.count);
        if furnace && count(menu.slot(2)) < count(items[2].as_ref()) {
            let output = items[2].as_ref();
            if let Some(output) = output
                && mod_api::__private::listened(mod_api::HookId::FurnaceExtract)
                && let Some(name) = self
                    .lan
                    .as_ref()
                    .map(|host| host.hub.guests[gi].name.clone())
            {
                let taken = output.count - count(menu.slot(2));
                self.native_furnace_extract(
                    uuid,
                    &name,
                    [pos.0, pos.1, pos.2],
                    &output.item,
                    taken,
                );
            }
            let recipes = self.award_furnace_recipes(pos, at);
            if !recipes.is_empty() {
                self.as_guest(conn, |g| g.award_furnace_used_recipes(pos, &recipes));
            }
        }
        // Slot.setChanged on a changed container slot: BlockEntity.setChanged,
        // so the chunk is saved and comparators read the block again.
        if changed.iter().any(|&s| s < items.len()) {
            self.container_changed(pos);
        }
        if let Some((l, links)) = &linked {
            let bound = linked_slot_count(&self.world, links).min(l.count);
            linked_after.truncate(bound);
            for at in write_links(&mut self.world, links, linked_after) {
                self.container_changed(at);
            }
        }
        if let Some(slot) = self.lan_mod_craft_settle(gi, pos, &mut menu)
            && !changed.contains(&slot)
        {
            changed.push(slot);
        }
        if let Some(host) = self.lan.as_mut() {
            *host.menus.entry(conn).or_default().crafting.machine = Some((p.container, menu));
            host.hub.inventory_clicked(conn, p, &self.world, &changed);
        }
        if let Some(observation) = &mut observation {
            observation.closed = !transformed;
            if furnace && p.slot == 2 {
                observation.mint = horizon_core::provenance::MintSource::Smelt;
            }
            if transformed {
                observation.mint = horizon_core::provenance::MintSource::Craft;
                observation.provenance_consumed_block_inputs();
            }
        }
        self.provenance_click_after(observation, p);
        true
    }

    /// `ServerGamePacketListenerImpl.handleContainerSlotStateChanged`: a
    /// guest's crafter slot toggle (`CrafterBlockEntity.setSlotState`) in
    /// their open crafter window.
    pub(super) fn lan_crafter_slot_state(
        &mut self,
        conn: u32,
        window: i32,
        slot: i32,
        enabled: bool,
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(pos) = host
            .hub
            .guest(conn)
            .filter(|g| !g.spectator())
            .and_then(|g| g.menu.as_ref())
            .filter(|m| window != 0 && m.window == window)
            .and_then(|m| match m.slots {
                Slots::Block(pos) => Some(pos),
                _ => None,
            })
        else {
            return;
        };
        if let (Some(BlockEntity::Crafter(c)), Ok(slot)) = (
            self.world.block_entities.get_mut(&pos),
            usize::try_from(slot),
        ) {
            c.set_slot_state(slot, enabled);
            self.world.mark_dirty((pos.0 >> 4, pos.2 >> 4));
        }
    }

    fn quarantine_recipe_inputs(&self, guest: &Guest, recipe: &str) -> bool {
        let Some(standing) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.provenance_host())
            .filter(|host| host.held_items())
        else {
            return false;
        };
        world_recipes!(self)
            .placement(recipe)
            .is_some_and(|placement| {
                guest.inventory.iter().flatten().any(|stack| {
                    standing.holds(stack)
                        && placement
                            .ingredients
                            .iter()
                            .any(|ingredient| ingredient.items.contains(stack.item.as_ref()))
                })
            })
    }

    /// Quarantine refuses a placement that would move a held stack out of the grid or the
    /// furnace of window `container`, as it refuses a click on that stack.
    fn quarantine_recipe_grid(&self, guest: &Guest, container: i32) -> bool {
        let table = self.table_grid(guest.conn, container);
        let block = (guest.menu.as_ref())
            .filter(|menu| container != 0 && menu.window == container)
            .and_then(|menu| match menu.slots {
                Slots::Block(pos) => self.world.block_entities.get(&pos),
                _ => None,
            });
        let grid = if container == 0 {
            &guest.craft_grid[..]
        } else {
            &[]
        };
        (grid.iter().flatten())
            .chain(table.iter().flatten().flatten())
            .chain(
                block
                    .into_iter()
                    .flat_map(|block| block.slots().iter().flatten()),
            )
            .any(|stack| self.quarantine_holds(stack))
    }

    /// The grid of the crafting table guest `conn` has open as window `container`.
    fn table_grid(&self, conn: u32, container: i32) -> Option<[Option<ItemStack>; 9]> {
        let table = self.lan.as_ref()?.menus.get(&conn)?.crafting.table.as_ref();
        let (_, _, menu, _) = table.filter(|(window, ..)| *window == container)?;
        Some(std::array::from_fn(|n| menu.slot(n + 1).cloned()))
    }

    /// `place`, which moves a recipe's ingredients into guest `conn`'s window `container`,
    /// as the ledger sees a click there: a stack it splits between the inventory and the
    /// grid or the furnace keeps its ID in one place only.
    fn provenance_placement<R>(
        &mut self,
        conn: u32,
        container: i32,
        place: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let mut observation = self.provenance_window_before(conn, container);
        if let Some(observation) = &mut observation
            && let Some(mut grid) = self.table_grid(conn, container)
        {
            self.provenance_menu_input_before(observation, &mut grid);
        }
        let result = place(self);
        if let Some(observation) = observation {
            let mut grid = self.table_grid(conn, container).unwrap_or_default();
            // The recipe book moves the stacks as shift-clicks would.
            let cause = horizon_core::provenance::Cause::Click {
                menu: container,
                mode: 1,
            };
            self.provenance_menu_input_after_as(observation, cause, &mut grid);
            let menus = self.lan.as_mut().and_then(|host| host.menus.get_mut(&conn));
            if let Some((_, _, menu, _)) = menus
                .and_then(|menus| menus.crafting.table.as_mut())
                .filter(|(window, ..)| *window == container)
            {
                for (n, stack) in grid.into_iter().enumerate() {
                    menu.load_slot(n + 1, stack);
                }
            }
        }
        result
    }

    /// ServerGamePacketListenerImpl.handlePlaceRecipe: the guest's recipe
    /// book places a known recipe in their inventory grid, crafting table or furnace
    /// (`ServerPlaceRecipe`), and answers with a ghost recipe when the items
    /// are missing.
    pub(super) fn lan_place_recipe(
        &mut self,
        conn: u32,
        p: &horizon_protocol::packets::recipes::PlaceRecipe,
    ) {
        self.provenance_placement(conn, p.container, |game| game.guest_place_recipe(conn, p));
    }

    fn guest_place_recipe(
        &mut self,
        conn: u32,
        p: &horizon_protocol::packets::recipes::PlaceRecipe,
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let g = &host.hub.guests[gi];
        // handlePlaceRecipe acts on the current menu only: the 2x2 grid of window 0
        // is not it while another window is open, and any other id that is not the
        // open window's is ignored too, before the mods hear of the click.
        if g.spectator() || !self.guest_window_is_current(conn, p.container) {
            return;
        }
        // The server menu uses the world's active data-pack tables, the same
        // tables used by the guest menu below. The base resources can have a
        // different display registry or placement for an overridden recipe.
        let Some(id) = world_stations!(self)
            .recipe_index
            .recipe_of_display(p.recipe)
            .map(str::to_owned)
        else {
            return;
        };
        // An unknown or impossible recipe is refused outright.
        if !g.recipe_book.knows(&id)
            || self.quarantine_recipe_inputs(g, &id)
            || self.quarantine_recipe_grid(g, p.container)
            || world_recipes!(self)
                .placement(&id)
                .is_none_or(|placement| placement.impossible())
        {
            return;
        }
        let (player, name, creative) = (g.uuid, g.name.clone(), g.creative());
        self.native_player_recipe_book_click(player, &name, &id, p.use_max);
        // A mod menu type's crafting grid places as a crafting table's.
        if self.lan_mod_crafting_window(gi, p.container).is_some() {
            let placed = self.lan_mod_craft_apply(gi, p.container, |menu, env| {
                menu.place_recipe(env, &id, p.use_max, creative, None)
            });
            if placed == Some(PostPlace::Ghost) {
                self.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .send_ghost_recipe(conn, p.container, &id);
            }
            return;
        }
        // AbstractFurnaceMenu.handlePlacement: the current furnace's slots,
        // rather than the separate crafting-table menu, own cooking inputs.
        let furnace = self.lan.as_ref().unwrap().hub.guests[gi]
            .menu
            .as_ref()
            .filter(|m| p.container != 0 && m.window == p.container)
            .and_then(|m| match m.slots {
                Slots::Block(pos) => Some(pos),
                _ => None,
            })
            .and_then(|pos| match self.world.block_entities.get(&pos) {
                Some(BlockEntity::Furnace(f)) => {
                    let recipe = match f.kind.recipe_type() {
                        "minecraft:blasting" => "blasting",
                        "minecraft:smoking" => "smoking",
                        _ => "smelting",
                    };
                    Some((pos, Kind::Furnace(recipe), f.items.clone()))
                }
                _ => None,
            });
        let placed = if let Some((pos, kind, items)) = furnace {
            // Opening need not have created the click/drag cache yet.
            let mut menu = self
                .lan
                .as_mut()
                .unwrap()
                .menus
                .entry(conn)
                .or_default()
                .crafting
                .machine
                .take()
                .filter(|(window, m)| *window == p.container && m.kind() == kind)
                .map_or_else(|| Box::new(Menu::new(kind)), |(_, m)| m);
            let placed = self.guest_menu_op(gi, &mut menu, |menu, env| {
                for (k, item) in items.iter().enumerate() {
                    menu.set_slot(env, k, item.clone());
                }
                menu.place_recipe(env, &id, p.use_max, creative, None)
            });
            let changed = (0..3).any(|k| menu.slot(k) != items[k].as_ref());
            if let Some(BlockEntity::Furnace(f)) = self.world.block_entities.get_mut(&pos) {
                for k in 0..3 {
                    f.items[k] = menu.slot(k).cloned();
                }
                f.input_clicked(
                    &self.loop_context,
                    world_recipes!(self),
                    world_items!(self),
                    items[0].clone(),
                );
            }
            if changed {
                self.container_changed(pos);
            }
            *self
                .lan
                .as_mut()
                .unwrap()
                .menus
                .entry(conn)
                .or_default()
                .crafting
                .machine = Some((p.container, menu));
            // Hub::sync_containers broadcasts the actual changed slots.
            placed
        } else {
            self.lan_apply_recipe(gi, p.container, |menu, env| {
                menu.place_recipe(env, &id, p.use_max, creative, None)
            })
        };
        if placed == Some(PostPlace::Ghost)
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.send_ghost_recipe(conn, p.container, &id);
        }
    }

    /// `menu_transfer` for the guest's open mod menu in window `container`: the part of its
    /// type moves `recipe`'s ingredients itself (or, with `dry_run`, only says what that would
    /// do). None when no part answers, the window isn't the guest's mod menu, or no mod listens.
    fn guest_menu_transfer(
        &mut self,
        gi: usize,
        container: i32,
        recipe: &str,
        max: bool,
        dry_run: bool,
    ) -> Option<mod_api::RecipeTransferResult> {
        if !mod_api::__private::has_part_hook(mod_api::HookId::MenuTransfer) {
            return None;
        }
        let g = &self.lan.as_ref()?.hub.guests[gi];
        let menu = g
            .menu
            .as_ref()
            .filter(|menu| menu.window == container && menu.mod_type.is_some())?;
        if !mod_api::__private::menu_listens(mod_api::HookId::MenuTransfer, &menu.registry_id) {
            return None;
        }
        let (player, menu_id) = (g.uuid, menu.registry_id.to_string());
        let pos = menu.pos.map(|(x, y, z)| [x, y, z]);
        let mut result = None;
        self.native_menu_transfer(mod_api::__private::MenuTransferCall {
            player,
            menu: &menu_id,
            pos,
            recipe,
            max,
            dry_run,
            result: &mut result,
        });
        result
    }

    pub(super) fn guest_recipe_transfer(&mut self, conn: u32, data: &[u8]) {
        use horizon_protocol::buf::Writer;
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let g = &host.hub.guests[gi];
        if g.brand != "horizon" || g.spectator() {
            return;
        }
        let Ok((container, id, all)) = horizon_client::lan::recipes::decode_transfer_request(data)
        else {
            return;
        };
        if self.quarantine_recipe_inputs(g, &id) || self.quarantine_recipe_grid(g, container) {
            return;
        }
        // A transfer moves items in a menu, so it asks `stillValid` first, as
        // Horizon's handling of the vanilla menu packets does (`guest_validate_menu`):
        // a table walked away from or broken closes on the spot, and the transfer
        // finds no window to fill. Vanilla's handlers only ignore such a packet and
        // leave the close to `ServerPlayer.tick`, which Horizon runs for `Guest::menu`
        // only, not for a crafting table. What the client sees is vanilla's: the
        // window's close (sent by the validation, before the reply) and nothing
        // placed; the `NotIntoMenu` reply names a window the client has closed by
        // then, and its viewer drops it. Vanilla compares the window id with the
        // current menu before `stillValid`, so a request for the 2x2 grid made while
        // another window was open is refused even when that window is the one
        // validation closes.
        let window_open = self.guest_window_open(conn);
        self.guest_validate_menu(conn);
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let g = &host.hub.guests[gi];
        // The 2x2 grid is the current menu only while no other window is open.
        let blocked = container == 0 && (window_open || g.creative());
        // A mod menu's part moves the ingredients itself; without one the grid transfer runs.
        let answered = self.guest_menu_transfer(gi, container, &id, all, false);
        let result = if let Some(answer) = answered {
            recipes::transfer_outcome(answer)
        } else if blocked {
            Err(TransferError::Unavailable)
        } else {
            self.provenance_placement(conn, container, |game| {
                game.lan_apply_recipe(gi, container, |menu, env| {
                    menu.transfer_recipe(env, &id, all)
                })
            })
            .unwrap_or(Err(TransferError::Unavailable))
        };
        let mut reply = Writer::new();
        reply.varint(container);
        reply.u8(recipes::result_byte(recipes::transfer_result(result)));
        if let Some(host) = self.lan.as_ref() {
            host.hub.guests[gi].send(&C::CustomPayload(
                horizon_protocol::packets::configuration::CustomPayload {
                    channel: recipes::TRANSFER_CHANNEL.into(),
                    data: reply.data,
                },
            ));
        }
    }

    /// A viewer's check of a transfer (`horizon:recipe_check`): the matching
    /// and placement `guest_recipe_transfer` makes, the mods' recipe sources
    /// counted, on a copy of the guest's menu (`lan_check_recipe`). Nothing is
    /// written back: no slot, block entity or `container_changed`, and no
    /// packet but the reply. 40 at once, then four a second
    /// (`GuestPlay::recipe_checks`); more go unanswered.
    pub(super) fn guest_recipe_check(&mut self, conn: u32, data: &[u8]) {
        use horizon_protocol::buf::{Reader, Writer};
        // Unlike a transfer, a check doesn't ask `stillValid`: it is a dry run that
        // writes nothing, a menu's close included. A stale table closes on the
        // guest's next menu packet or transfer, and that transfer's answer is the
        // one that moves items.
        let window_open = self.guest_window_open(conn);
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let g = &host.hub.guests[gi];
        if g.brand != "horizon" || g.spectator() {
            return;
        }
        let unavailable = g.creative() || window_open;
        let mut reader = Reader::new(data);
        let (Ok(container), Ok(tag), Ok(id)) =
            (reader.varint(), reader.varint(), reader.string(512))
        else {
            return;
        };
        if reader.remaining() != 0 {
            return;
        }
        let play = host.play.entry(conn).or_default();
        if play.recipe_checks >= RECIPE_CHECK_LIMIT {
            return;
        }
        play.recipe_checks += RECIPE_CHECK_COST;
        let answered = self.guest_menu_transfer(gi, container, &id, false, true);
        let check = if let Some(answer) = answered {
            Some(TransferCheck {
                result: recipes::transfer_outcome(answer),
                missing: Vec::new(),
            })
        } else if container == 0 && unavailable {
            None
        } else {
            self.lan_check_recipe(gi, container, &id)
        }
        .unwrap_or(TransferCheck {
            result: Err(TransferError::Unavailable),
            missing: Vec::new(),
        });
        let mut reply = Writer::new();
        reply.varint(container);
        reply.varint(tag);
        reply.u8(recipes::result_byte(recipes::transfer_result(check.result)));
        if check.result == Err(TransferError::Missing) {
            let cells: Vec<u8> = (check.missing.iter())
                .filter_map(|&c| u8::try_from(c).ok())
                .collect();
            reply.varint(cells.len() as i32);
            for c in cells {
                reply.u8(c);
            }
        }
        if let Some(host) = self.lan.as_ref() {
            host.hub.guests[gi].send(&C::CustomPayload(
                horizon_protocol::packets::configuration::CustomPayload {
                    channel: recipes::CHECK_CHANNEL.into(),
                    data: reply.data,
                },
            ));
        }
    }

    /// `Menu::check_transfer` of recipe `id` on a copy of guest `gi`'s window
    /// `container`, built as `lan_apply_recipe` builds it: the inventory's
    /// grid, a crafting table's, or a mod crafting menu's over its block
    /// entity with its recipe sources. None when that window is none of them
    /// (the window must be the one the guest has open, as for a transfer).
    fn lan_check_recipe(&mut self, gi: usize, container: i32, id: &str) -> Option<TransferCheck> {
        let conn = self.lan.as_ref()?.hub.guests[gi].conn;
        let menu = if let Some((pos, t)) = self.lan_mod_crafting_window(gi, container) {
            let Some(BlockEntity::Mod(m)) = self.world.block_entities.get(&pos) else {
                return None;
            };
            let mut items = m.items.clone();
            items.resize(t.slots, None);
            let sources = self.lan_recipe_sources(gi, t, pos);
            let host = self.lan.as_ref()?;
            let shown = Self::lan_mod_craft_shown(host, gi, &items);
            let limits = (host.hub.guests[gi].menu.as_ref())
                .map(|opened| opened.slots.stack_limits(&self.world, opened.size))
                .unwrap_or_default();
            let env = self.menu_env();
            let mut menu = Menu::new(Kind::Mod(t));
            menu.set_container_limits(limits);
            menu.sources = sources.into_iter().map(|(_, items)| items).collect();
            load_player(&mut menu, &host.hub.guests[gi]);
            menu.load_container(&env, &items);
            if let Some(craft) = shown {
                menu.restore_prepared_craft(craft.recipe, craft.recipe_result, craft.result);
            }
            menu
        } else if container == 0 {
            let host = self.lan.as_ref()?;
            let env = self.menu_env();
            let mut menu = Menu::new(Kind::Inventory);
            load_player(&mut menu, &host.hub.guests[gi]);
            for (k, s) in host.hub.guests[gi].craft_grid.iter().enumerate() {
                menu.set_slot(&env, 1 + k, s.clone());
            }
            menu
        } else {
            let host = self.lan.as_ref()?;
            let (_, _, table, _) = (host.menus.get(&conn)?.crafting.table.as_ref())
                .filter(|(window, ..)| *window == container)?;
            let mut menu = Menu::clone(table);
            load_player(&mut menu, &host.hub.guests[gi]);
            menu
        };
        let host = self.lan.as_ref()?;
        let env = Env {
            player: Some(host.hub.guests[gi].uuid),
            player_entity_id: Some(host.hub.guests[gi].entity_id),
            loop_context: &self.loop_context,
            limited_crafting: host.hub.limited_crafting,
            can_equip: None,
            known_recipes: Some(&host.hub.guests[gi].recipe_book),
            ..self.menu_env()
        };
        Some(menu.check_transfer(&env, id))
    }

    fn lan_apply_recipe<R>(
        &mut self,
        gi: usize,
        container: i32,
        apply: impl FnOnce(&mut Menu, &Env) -> R,
    ) -> Option<R> {
        if self.lan_mod_crafting_window(gi, container).is_some() {
            return self.lan_mod_craft_apply(gi, container, apply);
        }
        let conn = self.lan.as_ref()?.hub.guests[gi].conn;
        let host = self.lan.as_mut()?;
        let placed = if container == 0 {
            let crafting = host.menus.entry(conn).or_default();
            let mut menu = crafting
                .crafting
                .inventory
                .take()
                .unwrap_or_else(|| Box::new(Menu::new(Kind::Inventory)));
            let grid = host.hub.guests[gi].craft_grid.clone();
            let placed = self.guest_menu_op(gi, &mut menu, |menu, env| {
                load_craft_grid(menu, env, grid);
                apply(menu, env)
            })?;
            self.with_station_busy(conn, |game| game.prepare_guest_craft(gi, None, &mut menu))?;
            let host = self.lan.as_mut()?;
            host.hub.guests.update(gi, |g| {
                for k in 0..4 {
                    g.craft_grid[k] = menu.slot(1 + k).cloned();
                }
                g.craft_result = menu.slot(0).cloned();
            });
            *host.menus.entry(conn).or_default().crafting.inventory = Some(menu);
            host.hub.send_inventory(gi);
            placed
        } else {
            let (window, state, mut menu, pos) = host
                .menus
                .get_mut(&conn)
                .and_then(|play| play.crafting.table.take_if(|(w, ..)| *w == container))?;
            let placed = self.guest_menu_op(gi, &mut menu, apply)?;
            self.with_station_busy(conn, |game| {
                game.prepare_guest_craft(gi, Some(pos), &mut menu)
            })?;
            let host = self.lan.as_mut()?;
            *host.menus.entry(conn).or_default().crafting.table = Some((window, state, menu, pos));
            self.lan_send_table_content(conn);
            placed
        };
        Some(placed)
    }

    /// The guest opened a crafting table (`CraftingTableBlock.getMenuProvider`).
    pub(super) fn lan_open_crafting(&mut self, conn: u32, pos: [i32; 3]) {
        let _ = self.lan_open_crafting_with(conn, pos, Vec::new());
    }

    /// `lan_open_crafting` with the grid starting as `grid` (row by row; a mod's table with no
    /// block, game/modding/native_stations.rs): its window, None when a mod stopped it or no
    /// window opened.
    pub(super) fn lan_open_crafting_with(
        &mut self,
        conn: u32,
        pos: [i32; 3],
        grid: Vec<Option<ItemStack>>,
    ) -> Option<i32> {
        if !self.guest_may_open(conn, "minecraft:crafting", Some(pos), false) {
            return None;
        }
        // ServerPlayer.openMenu closes the menu that was open.
        self.guest_close_all(conn);
        let host = self.lan.as_mut()?;
        let title = horizon_protocol::text::translatable("container.crafting", &[]);
        let window = host.hub.open_window(conn, "minecraft:crafting", title)?;
        let mut menu = Box::new(Menu::new(Kind::Crafting));
        menu.set_registry_id(Some("minecraft:crafting"));
        if !grid.is_empty()
            && let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn)
        {
            self.guest_menu_op(gi, &mut menu, |menu, env| {
                for (slot, stack) in (1..10).zip(grid) {
                    menu.set_slot(env, slot, stack);
                }
            });
            // The mods have their say on the restored grid's result, as after a click.
            self.prepare_guest_craft(gi, Some(pos), &mut menu)?;
        }
        let host = self.lan.as_mut()?;
        *host.menus.entry(conn).or_default().crafting.table = Some((window, 0, menu, pos));
        self.lan_send_table_content(conn);
        self.player_menu_opening(conn);
        Some(window)
    }

    /// A click on the guest's crafting table window; false for other windows. The table is out
    /// of the guest's menus while the mods are asked about its result, so it is busy: a hook
    /// can't open a station in its place.
    pub(super) fn lan_crafting_click(&mut self, conn: u32, p: &play::ContainerClick) -> bool {
        self.with_station_busy(conn, |game| game.lan_crafting_click_busy(conn, p))
    }

    fn lan_crafting_click_busy(&mut self, conn: u32, p: &play::ContainerClick) -> bool {
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        let Some(play) = host.menus.get_mut(&conn) else {
            return false;
        };
        let Some((window, state, mut menu, pos)) = play
            .crafting
            .table
            .take_if(|(window, ..)| *window == p.container)
        else {
            return false;
        };
        if p.slot == 0
            && host.hub.provenance_host().is_some_and(|standing| {
                (1..10)
                    .filter_map(|slot| menu.slot(slot))
                    .any(|stack| standing.holds(stack))
            })
        {
            *host.menus.entry(conn).or_default().crafting.table = Some((window, state, menu, pos));
            self.lan_send_table_content(conn);
            return true;
        }
        // handleContainerClick: broadcastFullState only for a click on an old
        // state, else only what the client got wrong. The whole menu after every
        // click would undo the clicks it has predicted since.
        let mut agreed = false;
        // A table that is no longer valid takes no clicks (handleContainerClick).
        let gi = host.hub.guests.iter().position(|g| g.conn == conn);
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        if let Some(gi) = gi
            && !host.hub.guests[gi].spectator()
            && self
                .portable_station_valid(&host.hub.guests[gi], window)
                .unwrap_or_else(|| self.lan_table_valid(&host.hub.guests[gi], pos))
        {
            let mut observation = self.provenance_click_before(conn, p);
            if let Some(observation) = &mut observation {
                let mut inputs: [_; 9] = std::array::from_fn(|n| menu.slot(n + 1).cloned());
                self.provenance_menu_input_before(observation, &mut inputs);
            }
            let mut transformed = false;
            let Some(mut changed) = self.guest_menu_op(gi, &mut menu, |menu, env| {
                let before: Vec<_> = (0..menu.slot_count())
                    .map(|s| menu.slot(s).cloned())
                    .collect();
                let _ = menu.click(env, i32::from(p.slot), i32::from(p.button), input(p.input));
                transformed = !menu.crafted_counts.is_empty()
                    || !menu.item_crafted.is_empty()
                    || !menu.crafted.is_empty();
                (0..menu.slot_count())
                    .filter(|&s| menu.slot(s) != before[s].as_ref())
                    .collect::<Vec<_>>()
            }) else {
                return true;
            };
            if self.prepare_guest_craft(gi, Some(pos), &mut menu) == Some(true)
                && !changed.contains(&0)
            {
                changed.push(0);
            }
            let Some(host) = self.lan.as_mut() else {
                return true;
            };
            agreed = p.state == state
                && host.hub.click_agreed(
                    gi,
                    p,
                    menu.slot_count(),
                    &|s| menu.slot(s).cloned(),
                    &changed,
                );
            if agreed {
                // The inventory menu's sync isn't to send what the click settled.
                host.hub.guests.update(gi, |g| {
                    for &s in changed.iter().filter(|&&s| s >= 10) {
                        g.menu_sent[s - 1] = menu.slot(s).cloned();
                    }
                    // The client agreed to this carried stack too, as
                    // `answer_click` records: it is the last sent one, so
                    // the next broadcast's carried sync stays silent
                    // instead of putting the stale cursor back.
                    g.sent_carried = Some(g.carried.clone());
                });
            }
            if let Some(mut observation) = observation {
                observation.closed = !transformed;
                observation.consumed_inputs = transformed;
                if transformed {
                    observation.mint = horizon_core::provenance::MintSource::Craft;
                }
                let mut inputs: [_; 9] = std::array::from_fn(|n| menu.slot(n + 1).cloned());
                self.provenance_menu_input_after(observation, p, &mut inputs);
                for (n, stack) in inputs.into_iter().enumerate() {
                    menu.load_slot(n + 1, stack);
                }
            }
        }
        let Some(host) = self.lan.as_mut() else {
            return true;
        };
        *host.menus.entry(conn).or_default().crafting.table = Some((window, state, menu, pos));
        if !agreed {
            self.lan_send_table_content(conn);
        }
        true
    }

    /// `CraftingMenu.stillValid`: the block is still a crafting table and the
    /// guest is within reach of it.
    pub(super) fn lan_table_valid(&self, g: &Guest, pos: [i32; 3]) -> bool {
        let name = &self
            .res
            .facts()
            .get(self.world.block(pos[0], pos[1], pos[2]))
            .name;
        &**name == "minecraft:crafting_table"
            && g.within_interaction_range(&self.loop_context, pos, 4.0)
    }

    /// Guest `gi`'s open window `container` when it is a mod menu type with a
    /// crafting grid: its block and its type.
    fn lan_mod_crafting_window(
        &self,
        gi: usize,
        container: i32,
    ) -> Option<((i32, i32, i32), &'static ModMenuType)> {
        let host = self.lan.as_ref()?;
        let m = host.hub.guests[gi]
            .menu
            .as_ref()
            .filter(|m| container != 0 && m.window == container)?;
        let Slots::Block(pos) = m.slots else {
            return None;
        };
        let t = m.mod_type.filter(|t| t.crafting.is_some())?;
        matches!(self.world.block_entities.get(&pos), Some(BlockEntity::Mod(e)) if !e.id().is_empty())
            .then_some((pos, t))
    }

    /// `apply` (a recipe book placement or a viewer's transfer) on guest
    /// `gi`'s open mod crafting menu `container`, over its block entity's
    /// slots as a click is; None when that window is no such menu. Changes
    /// reach the guest with the tick's container sync.
    fn lan_mod_craft_apply<R>(
        &mut self,
        gi: usize,
        container: i32,
        apply: impl FnOnce(&mut Menu, &Env) -> R,
    ) -> Option<R> {
        let (pos, t) = self.lan_mod_crafting_window(gi, container)?;
        let Some(BlockEntity::Mod(m)) = self.world.block_entities.get(&pos) else {
            return None;
        };
        let mut items = m.items.clone();
        items.resize(t.slots, None);
        let host = self.lan.as_mut()?;
        let conn = host.hub.guests[gi].conn;
        let kind = Kind::Mod(t);
        let mut menu = host
            .menus
            .entry(conn)
            .or_default()
            .crafting
            .machine
            .take()
            .filter(|(window, m)| *window == container && m.kind() == kind)
            .map_or_else(|| Box::new(Menu::new(kind)), |(_, m)| m);
        let shown = Self::lan_mod_craft_shown(self.lan.as_ref()?, gi, &items);
        let sources = self.lan_recipe_sources(gi, t, pos);
        menu.sources = sources.iter().map(|(_, items)| items.clone()).collect();
        let out = self.guest_menu_op(gi, &mut menu, |menu, env| {
            menu.load_container(env, &items);
            if let Some(craft) = shown {
                menu.restore_prepared_craft(craft.recipe, craft.recipe_result, craft.result);
            }
            apply(menu, env)
        })?;
        for ((at, before), after) in sources.into_iter().zip(std::mem::take(&mut menu.sources)) {
            if after == before {
                continue;
            }
            match self.world.block_entities.get_mut(&at) {
                Some(BlockEntity::Chest(items)) => *items = after,
                Some(BlockEntity::Mod(m)) => {
                    for (slot, stack) in m.items.iter_mut().zip(after) {
                        *slot = stack;
                    }
                }
                _ => {}
            }
            self.container_changed(at);
        }
        let after = menu.container_items();
        if after != items {
            if let Some(BlockEntity::Mod(m)) = self.world.block_entities.get_mut(&pos) {
                if m.items.len() < after.len() {
                    m.items.resize(after.len(), None);
                }
                for (slot, stack) in m.items.iter_mut().zip(after) {
                    *slot = stack;
                }
            }
            self.container_changed(pos);
        }
        self.lan_mod_craft_settle(gi, pos, &mut menu);
        *self
            .lan
            .as_mut()?
            .menus
            .entry(conn)
            .or_default()
            .crafting
            .machine = Some((container, menu));
        Some(out)
    }

    /// The containers recipe placement into guest `gi`'s mod crafting menu
    /// `t` at `pos` may also take from (`native_recipe_sources`): each block
    /// and its slots, chest-like or a mod's container, none twice, not `pos`.
    pub(super) fn lan_recipe_sources(
        &mut self,
        gi: usize,
        t: &ModMenuType,
        pos: (i32, i32, i32),
    ) -> Vec<((i32, i32, i32), Vec<Option<ItemStack>>)> {
        let mut asked = Vec::new();
        let Some(uuid) = self.lan.as_ref().map(|host| host.hub.guests[gi].uuid) else {
            return Vec::new();
        };
        self.native_recipe_sources(uuid, t.id, [pos.0, pos.1, pos.2], &mut asked);
        let mut sources: Vec<((i32, i32, i32), Vec<Option<ItemStack>>)> = Vec::new();
        for at in asked {
            let at = (at[0], at[1], at[2]);
            if at == pos || sources.len() >= MAX_RECIPE_SOURCES || sources.iter().any(|s| s.0 == at)
            {
                continue;
            }
            let Some(items) = self.linkable_container(at) else {
                continue;
            };
            sources.push((at, items));
        }
        sources
    }

    /// The slots of the block container at `at` that a mod may lend a menu
    /// (`native_recipe_sources`, `native_menu_links`): a chest-like block
    /// entity's (chests, barrels, shulker boxes, hoppers, dispensers,
    /// droppers) or a mod container's, while it is in the world (not
    /// ticking). None for anything else.
    fn linkable_container(&self, at: (i32, i32, i32)) -> Option<Vec<Option<ItemStack>>> {
        let state = self.world.block(at.0, at.1, at.2).0;
        match self.world.block_entities.get(&at)? {
            BlockEntity::Chest(items) => Some(items.clone()),
            BlockEntity::Mod(m) if !m.id().is_empty() => {
                let c = self.world.block_entities.mod_container(state)?;
                Some(m.items.iter().take(c.slots).cloned().collect())
            }
            _ => None,
        }
    }

    /// The guests' open mod menus with linked slots (`links`): the mods name
    /// the containers behind them again (`native_menu_links`), before the
    /// hub sends the tick's slot changes, so a tab the player picked or a
    /// chest placed or broken shows in the same tick.
    pub(super) fn lan_menu_links_tick(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::MenuLinks) {
            return;
        }
        let Some(count) = self.lan.as_ref().map(|host| host.hub.guests.len()) else {
            return;
        };
        for gi in 0..count {
            let host = self.lan.as_ref().unwrap();
            let g = &host.hub.guests[gi];
            let Some((t, pos)) = g
                .menu
                .as_ref()
                .filter(|_| host.hub.here(g) && !self.player_tick_canceled(g.conn))
                .and_then(|m| match (m.mod_type, m.slots) {
                    (Some(t), Slots::Block(pos)) if t.links.is_some() => Some((t, pos)),
                    _ => None,
                })
            else {
                continue;
            };
            let mut asked = Vec::new();
            self.native_menu_links(g.uuid, t.id, [pos.0, pos.1, pos.2], &mut asked);
            let mut links: Vec<(i32, i32, i32)> = Vec::new();
            for at in asked {
                let at = (at[0], at[1], at[2]);
                if at == pos || links.len() >= MAX_MENU_LINKS || links.contains(&at) {
                    continue;
                }
                if self.linkable_container(at).is_some() {
                    links.push(at);
                }
            }
            self.lan.as_mut().unwrap().hub.guests.update(gi, |g| {
                if let Some(m) = g.menu.as_mut() {
                    m.links = links;
                }
            });
        }
    }

    /// The result guest `gi`'s mod crafting menu shows, with its slot and
    /// its `recipeUsed`, while the block entity's grid (`items`) is the one
    /// it was made from.
    fn lan_mod_craft_shown(
        host: &super::lan::LanHost,
        gi: usize,
        items: &[Option<ItemStack>],
    ) -> Option<ModCraft> {
        let menu = host.hub.guests[gi].menu.as_ref()?;
        let c = menu.mod_type?.crafting?;
        let craft = menu.craft.as_ref()?;
        (items.get(c.grid_slots()) == Some(&craft.grid[..])).then(|| craft.clone())
    }

    /// After the menu engine ran on guest `gi`'s mod crafting menu at `pos`:
    /// the mods have their say on the result (`native_prepare_item_craft`,
    /// as on a crafting table's), which goes into `menu` and is what the guest
    /// is shown from now on. The result's slot when the mods changed it.
    fn lan_mod_craft_settle(
        &mut self,
        gi: usize,
        pos: (i32, i32, i32),
        menu: &mut Menu,
    ) -> Option<usize> {
        let c = menu.mod_crafting()?;
        let changed = self.prepare_guest_craft(gi, Some([pos.0, pos.1, pos.2]), menu)?;
        let result = menu.slot(c.result).cloned();
        let grid = menu.crafting_inputs().to_vec();
        let recipe = menu.recipe_used().map(str::to_owned);
        let recipe_result = menu.crafting_recipe_result().cloned();
        self.lan.as_mut()?.hub.guests.update(gi, |guest| {
            if let Some(m) = guest.menu.as_mut() {
                m.craft = Some(ModCraft {
                    grid,
                    result,
                    recipe_result,
                    recipe,
                });
            }
        });
        changed.then_some(c.result)
    }

    /// `CraftingMenu.slotsChanged` for the guests' mod crafting menus: the
    /// result each is shown follows its block entity's grid, which another
    /// player, a hopper or the mod may have changed, made again only when
    /// the grid changed.
    pub(super) fn lan_mod_crafting_tick(&mut self) {
        let Some(count) = self.lan.as_ref().map(|host| host.hub.guests.len()) else {
            return;
        };
        for gi in 0..count {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let g = &host.hub.guests[gi];
            let Some((t, pos)) = g
                .menu
                .as_ref()
                .filter(|_| host.hub.here(g) && !self.player_tick_canceled(g.conn))
                .and_then(|m| match (m.mod_type, m.slots) {
                    (Some(t), Slots::Block(pos)) if t.crafting.is_some() => Some((t, pos)),
                    _ => None,
                })
            else {
                continue;
            };
            let Some(BlockEntity::Mod(m)) = self.world.block_entities.get(&pos) else {
                continue;
            };
            let mut items = m.items.clone();
            items.resize(t.slots, None);
            if Self::lan_mod_craft_shown(host, gi, &items).is_some() {
                continue;
            }
            let mut menu = Menu::new(Kind::Mod(t));
            self.guest_menu_op(gi, &mut menu, |menu, env| {
                menu.load_container(env, &items);
            });
            self.lan_mod_craft_settle(gi, pos, &mut menu);
        }
    }

    /// `ServerPlayer.tick`'s `stillValid`: a guest's crafting table closes
    /// once it is gone or out of reach, giving its grid back.
    pub(super) fn lan_tables_tick(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let invalid: Vec<(u32, i32)> = host
            .menus
            .iter()
            .filter_map(|(c, p)| p.crafting.table.as_ref().map(|t| (*c, t.0, t.3)))
            .filter(|&(c, window, pos)| {
                host.hub
                    .guests
                    .iter()
                    .find(|g| g.conn == c)
                    .is_some_and(|g| {
                        host.hub.here(g)
                            && !self.player_tick_canceled(c)
                            && !self
                                .portable_station_valid(g, window)
                                .unwrap_or_else(|| self.lan_table_valid(g, pos))
                    })
            })
            .map(|(c, window, _)| (c, window))
            .collect();
        for (conn, window) in invalid {
            self.lan_crafting_closed(conn, Some(window));
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            host.hub.send_to(
                conn,
                &C::ContainerClose(play::ContainerClose { container: window }),
            );
        }
    }

    /// `CraftingMenu.slotsChanged` of guest `conn`'s open crafting table with its grid unchanged
    /// (a mod's `player_crafting_changed`): the grid set again makes the result again, the mods
    /// have their say as after a click, and the whole menu is sent. False when no table is open.
    pub(super) fn lan_table_slots_changed(&mut self, conn: u32) -> bool {
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return false;
        };
        let Some((window, state, mut menu, pos)) = host
            .menus
            .get_mut(&conn)
            .and_then(|play| play.crafting.table.take())
        else {
            return false;
        };
        let grid: Vec<Option<ItemStack>> = (1..10).map(|s| menu.slot(s).cloned()).collect();
        // The table is out of `host.menus` until it is written back below: as on a click, a mod
        // opening a station meanwhile is refused, so the write back can't drop the new one.
        self.with_station_busy(conn, |game| {
            let _ = game.guest_menu_op(gi, &mut menu, |menu, env| {
                for (k, stack) in grid.into_iter().enumerate() {
                    menu.set_slot(env, 1 + k, stack);
                }
            });
            game.prepare_guest_craft(gi, Some(pos), &mut menu);
        });
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        *host.menus.entry(conn).or_default().crafting.table = Some((window, state, menu, pos));
        self.lan_send_table_content(conn);
        true
    }

    /// The whole crafting table menu for the client (`sendAllDataToRemote`).
    pub(super) fn lan_send_table_content(&mut self, conn: u32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let Some((window, state, menu, _)) = host
            .menus
            .get_mut(&conn)
            .and_then(|p| p.crafting.table.as_mut())
        else {
            return;
        };
        *state = (*state + 1) & 0x7FFF;
        let (window, state) = (*window, *state);
        let mut items: Vec<Option<ItemStack>> = (0..10).map(|s| menu.slot(s).cloned()).collect();
        let g = &host.hub.guests[gi];
        items.extend((9..36).chain(0..9).map(|i| g.inventory[i].clone()));
        let carried = g.carried.clone();
        let items = items.iter().map(|s| host.hub.stack(s)).collect();
        let carried_net = host.hub.stack(&carried);
        host.hub.send_to(
            conn,
            &C::ContainerSetContent(play::ContainerSetContent {
                container: window,
                state,
                items,
                carried: carried_net,
            }),
        );
        host.hub.guests.update(gi, |g| {
            g.inventory_told();
            g.sent_carried = Some(carried.clone());
        });
    }

    /// The open crafting table's own slots (result and grid) before the
    /// player's inventory, if the guest has one open.
    pub(super) fn lan_crafting_table_own_slots(&self, conn: u32) -> Option<usize> {
        let (_, _, menu, _) = self
            .lan
            .as_ref()?
            .menus
            .get(&conn)?
            .crafting
            .table
            .as_ref()?;
        Some(menu.slot_count() - 36)
    }

    /// `AbstractContainerMenu.removed` of a crafting menu: the closed window
    /// (`window`; None closes the table whichever it is, and 0 the inventory
    /// menu) gives the cursor stack, then its grid, back to the inventory;
    /// what doesn't fit is dropped. False when no such window is open.
    pub(super) fn lan_crafting_closed(&mut self, conn: u32, window: Option<i32>) -> bool {
        let closed = self.lan_crafting_removed(conn, window, MenuRemoval::Live);
        if closed && window != Some(0) {
            self.player_menu_closing(conn);
        }
        closed
    }

    /// `InventoryMenu.removed` / `CraftingMenu.removed`: `super.removed` puts the
    /// cursor stack back first, then `clearContainer` the grid, so the cursor
    /// stack takes the earlier free slot. Disconnected players drop their ordinary
    /// inputs (their cursor stack is dropped before this); quarantine-held inputs
    /// stay in the player's custody.
    pub(super) fn lan_crafting_removed(
        &mut self,
        conn: u32,
        window: Option<i32>,
        removal: MenuRemoval,
    ) -> bool {
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return false;
        };
        let crafting = &mut host.menus.entry(conn).or_default().crafting;
        let mut grid: Vec<Option<ItemStack>> = if window == Some(0) {
            *crafting.inventory = None;
            host.hub.guests.update(gi, |g| {
                g.craft_result = None;
                g.craft_grid.iter_mut().map(Option::take).collect()
            })
        } else {
            match crafting
                .table
                .take_if(|(w, ..)| window.is_none_or(|window| *w == window))
            {
                Some((table, _, menu, _)) => {
                    let mut grid: Vec<Option<ItemStack>> =
                        (1..10).map(|s| menu.slot(s).cloned()).collect();
                    self.retain_held_menu_inputs(gi, &mut grid);
                    // A mod's table with no block may keep ordinary inputs, unless the player left.
                    if matches!(removal, MenuRemoval::Live) {
                        self.portable_station_closing(conn, table, "minecraft:crafting", &mut grid);
                    } else {
                        self.portable_station_closed(conn, table);
                    }
                    grid
                }
                None => return false,
            }
        };
        if removal == MenuRemoval::Live {
            self.guest_carried_back(gi);
        }
        if window == Some(0) {
            self.retain_held_menu_inputs(gi, &mut grid);
        }
        let grid: Vec<_> = grid.into_iter().flatten().collect();
        if !grid.is_empty() {
            match removal {
                MenuRemoval::Live => self.lan_place_back(gi, grid),
                MenuRemoval::Disconnected => self.drop_guest_items(gi, grid),
            }
        }
        true
    }

    fn take_held_menu_inputs(&self, inputs: &mut [Option<ItemStack>]) -> Vec<ItemStack> {
        inputs
            .iter_mut()
            .filter_map(|slot| slot.take_if(|stack| self.quarantine_holds(stack)))
            .collect()
    }

    /// Save held inputs in the player's custody before any ordinary close returns or drops.
    pub(super) fn retain_held_menu_inputs(&mut self, gi: usize, inputs: &mut [Option<ItemStack>]) {
        let held = self.take_held_menu_inputs(inputs);
        if held.is_empty() {
            return;
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub
                .guests
                .update(gi, |guest| guest.retained_inputs.extend(held));
        }
    }

    pub(super) fn guest_return_retained_inputs(&mut self, gi: usize) {
        let Some(guest) = self.lan.as_ref().map(|host| &host.hub.guests[gi]) else {
            return;
        };
        if guest.retained_inputs.is_empty() || guest.inventory.iter().all(Option::is_some) {
            return;
        }
        let items = self.res.items();
        let host = self.lan.as_mut().unwrap();
        host.hub
            .guests
            .update(gi, |guest| return_retained_inputs(guest, items));
    }

    /// `AbstractContainerMenu.dropOrPlaceInInventory` of `stacks` for guest `gi`:
    /// `Inventory.placeItemBackInInventory`, what doesn't fit dropped (`clearContainer`).
    /// A dead guest's menus close as its body is removed (`Player.remove`), and a removed
    /// player's stacks drop where it is: its inventory was dropped or kept at its death,
    /// and nothing comes back into it through a menu.
    pub(super) fn lan_place_back(&mut self, gi: usize, stacks: Vec<ItemStack>) {
        if self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.guests[gi].dead)
        {
            self.drop_guest_items(gi, stacks);
            return;
        }
        let mut menu = Menu::new(Kind::Inventory);
        self.guest_menu_op(gi, &mut menu, |menu, env| place_back(menu, env, stacks));
    }

    /// A guest left: what their crafting grids and workstation held goes back into their
    /// inventory before it is saved (dropped where they stood if full).
    pub(super) fn lan_crafting_left(&mut self, g: &mut Guest) {
        // The guest's play state stays: their statistics are awarded and saved
        // after this (`HostEvent::Left`), which removes it.
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let play = host.menus.get_mut(&g.conn);
        let mut grid: Vec<_> = g.craft_grid.iter_mut().map(Option::take).collect();
        g.craft_result = None;
        if let Some(play) = play {
            if let Some((_, _, menu, _)) = play.crafting.table.take() {
                grid.extend((1..10).map(|s| menu.slot(s).cloned()));
            }
            // A workstation's inputs too.
            if let Some(station) = play.station.take() {
                grid.extend(super::lan_stations::station_inputs(&station));
            }
        }
        g.retained_inputs
            .extend(self.take_held_menu_inputs(&mut grid));
        let grid: Vec<_> = grid.into_iter().flatten().collect();
        if !grid.is_empty() {
            let mut menu = Menu::new(Kind::Inventory);
            load_player(&mut menu, g);
            place_back(&mut menu, &self.menu_env(), grid);
            let dropped = std::mem::take(&mut menu.dropped);
            store_player(&mut menu, g);
            for stack in dropped {
                self.spawn_item(stack, g.position, [0.0, 0.1, 0.0], 40);
            }
        }
        return_retained_inputs(g, self.items());
    }
}

#[cfg(test)]
mod machine_recipe_placement_tests {
    use super::*;
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_core::position::ChunkPos;
    use horizon_protocol::packets::{
        configuration::ClientInformation,
        play::{Serverbound, UseItemOn},
        recipes::PlaceRecipe,
    };
    use std::sync::{Arc, atomic::AtomicI32, mpsc};

    #[test]
    #[ignore = "daily"]
    fn h234_registered_place_recipe_reaches_actual_furnace_and_preserves_controls() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            assert!(game.world.loaded(8, 8));
            game.lan_host(
                crate::game::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "machine-place-test".into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: true,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    dimension: "minecraft:overworld".into(),
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let (tx, _rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: 2,
                    uuid: 234,
                    name: "RecipeGuest".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                2,
                [8.5, 200.0, 8.5],
                2,
            );
            guest.dimension = "minecraft:overworld".into();
            guest.placed = true;
            guest.loaded = true;
            guest.selected = 1;
            guest.permission = 2;
            game.lan.as_mut().unwrap().hub.guests.push(guest);
            let clock = game.world.game_time;
            let planks = game
                .stations()
                .recipe_index
                .first_display("minecraft:oak_planks")
                .unwrap();
            let charcoal = game
                .stations()
                .recipe_index
                .first_display("minecraft:charcoal")
                .unwrap();
            let command = |game: &mut Game<'_>, text: &str| {
                assert!(game.as_guest(2, |g| g.run_command(text)).unwrap(), "{text}");
            };
            let place = |game: &mut Game<'_>, container, recipe| {
                game.lan_guest_packet(
                    2,
                    Serverbound::PlaceRecipe(PlaceRecipe {
                        container,
                        recipe,
                        use_max: false,
                    }),
                );
            };
            let open = |game: &mut Game<'_>, pos| {
                game.lan_guest_packet(
                    2,
                    Serverbound::UseItemOn(UseItemOn {
                        hand: 0,
                        pos,
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border: false,
                        sequence: 234,
                    }),
                );
                assert!(
                    game.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(2)
                        .unwrap()
                        .ack_up_to
                        .get()
                        >= 234
                );
                game.lan
                    .as_ref()
                    .unwrap()
                    .menus
                    .get(&2)
                    .and_then(|p| p.crafting.table.as_ref())
                    .map(|(window, ..)| *window)
                    .or_else(|| {
                        game.lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .guest(2)
                            .unwrap()
                            .menu
                            .as_ref()
                            .map(|m| m.window)
                    })
                    .expect("actual table or machine window opened")
            };
            command(game, "recipe give @s minecraft:oak_planks");
            command(game, "recipe give @s minecraft:charcoal");
            assert!(
                game.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(2)
                    .unwrap()
                    .recipe_book
                    .knows("minecraft:charcoal")
            );
            command(game, "item replace entity @s hotbar.0 with oak_log 3");
            place(game, 0, planks);
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guest(2).unwrap().craft_grid[0],
                Some(ItemStack::new("minecraft:oak_log", 1))
            );
            assert_eq!(
                game.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(2)
                    .unwrap()
                    .craft_result,
                Some(ItemStack::new("minecraft:oak_planks", 4))
            );
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guest(2).unwrap().inventory[0]
                    .as_ref()
                    .unwrap()
                    .count,
                2
            );
            game.lan_crafting_closed(2, Some(0));
            assert!(game.run_command("setblock 10 200 8 crafting_table"));
            let window = open(game, [10, 200, 8]);
            place(game, window, planks);
            let (_, _, table, _) = game.lan.as_ref().unwrap().menus[&2]
                .crafting
                .table
                .as_ref()
                .unwrap();
            assert_eq!(
                table.slot(0),
                Some(&ItemStack::new("minecraft:oak_planks", 4))
            );
            game.guest_close_all(2);
            let mut failures = Vec::new();
            for (label, count, known) in [
                ("place", 3, true),
                ("ghost", 0, true),
                ("forgotten", 3, false),
            ] {
                game.as_guest(2, |g| {
                    g.run_command("clear @s");
                })
                .unwrap();
                if count > 0 {
                    command(game, "item replace entity @s hotbar.0 with oak_log 3");
                }
                command(
                    game,
                    "item replace entity @s hotbar.8 with stick[minecraft:custom_data={h234:1}] 7",
                );
                assert!(game.run_command("setblock 10 200 8 air"));
                assert!(game.run_command("setblock 10 200 8 furnace"));
                assert!(game.run_command("item replace block 10 200 8 container.1 with coal[minecraft:custom_data={h234:2}] 2"));
                let window = open(game, [10, 200, 8]);
                if !known {
                    command(game, "recipe take @s minecraft:charcoal");
                }
                assert_eq!(
                    game.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(2)
                        .unwrap()
                        .recipe_book
                        .knows("minecraft:charcoal"),
                    known
                );
                let before = game
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(2)
                    .unwrap()
                    .inventory
                    .clone();
                let pos = (10, 200, 8);
                let Some(BlockEntity::Furnace(f)) = game.world.block_entities.get(&pos) else {
                    panic!("actual furnace missing")
                };
                assert!(f.items[0].is_none() && f.items[2].is_none());
                let fuel = f.items[1].clone();
                assert_eq!(fuel.as_ref().unwrap().count, 2);
                place(game, window, charcoal);
                let Some(BlockEntity::Furnace(f)) = game.world.block_entities.get(&pos) else {
                    panic!("furnace removed")
                };
                assert_eq!(f.items[1], fuel);
                assert!(f.items[2].is_none());
                let mut expected = before.clone();
                let input = if label == "place" {
                    expected[0].as_mut().unwrap().count = 2;
                    Some(ItemStack::new("minecraft:oak_log", 1))
                } else {
                    None
                };
                if f.items[0] != input
                    || game.lan.as_ref().unwrap().hub.guest(2).unwrap().inventory != expected
                {
                    failures.push((
                        label,
                        f.items.clone(),
                        game.lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .guest(2)
                            .unwrap()
                            .inventory
                            .clone(),
                    ));
                }
                assert_eq!(game.lan.as_ref().unwrap().hub.guest(2).unwrap().uuid, 234);
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guest(2).unwrap().health,
                    20.0
                );
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guest(2).unwrap().position,
                    [8.5, 200.0, 8.5]
                );
                assert_eq!(game.world.game_time, clock);
                game.guest_close_all(2);
            }
            assert!(
                failures.is_empty(),
                "actual registered PlaceRecipe furnace failures: {failures:?}"
            );
        });
    }
}

#[cfg(test)]
mod recipe_check_tests {
    use super::*;
    use horizon_client::{
        containers::{ModBlockEntity, ModBlockEntityFields, ModCrafting},
        lan::{
            Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig,
            menu::Menu as HubMenu,
        },
    };
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{Arc, atomic::AtomicI32, mpsc};

    const STATION: (i32, i32, i32) = (4, 200, 4);
    const WINDOW: i32 = 7;

    /// What a check must leave alone: the station's block entity, the guest's
    /// inventory, grid and cursor, its menus' slots, and the station's chunk
    /// unmarked as changed (`container_changed` marks it; this takes the mark).
    fn state(game: &mut Game<'_>) -> String {
        let changed = game
            .world
            .modified
            .remove(&(STATION.0 >> 4, STATION.2 >> 4));
        let host = game.lan.as_ref().unwrap();
        let g = &host.hub.guests[0];
        format!(
            "{:?} {:?} {:?} {:?} {:?} {:?} {:?}",
            game.world.block_entities.get(&STATION),
            g.inventory,
            g.craft_grid,
            g.carried,
            g.menu.as_ref().map(|m| (&m.sent, m.state, &m.craft)),
            host.menus
                .get(&2)
                .is_some_and(|p| p.crafting.machine.is_some()),
            changed,
        )
    }

    /// The packets sent to the guest since the last call.
    fn sent(rx: &mpsc::Receiver<Out>) -> Vec<C> {
        let mut bodies = Vec::new();
        for out in rx.try_iter() {
            match out {
                Out::Packet(body) => bodies.push(body),
                Out::Packets(more) => bodies.extend(more),
                Out::Disconnect(_) => panic!("unexpected disconnect"),
            }
        }
        bodies
            .iter()
            .map(|body| {
                let mut r = horizon_protocol::buf::Reader::new(body);
                let id = r.varint().unwrap();
                C::decode(id, r.rest()).unwrap()
            })
            .collect()
    }

    /// A check's reply: the window, the tag, the result byte and the missing cells.
    fn reply(packets: &[C]) -> (i32, i32, u8, Vec<u8>) {
        let [C::CustomPayload(p)] = packets else {
            panic!("expected only the reply, got {packets:?}");
        };
        assert_eq!(p.channel, recipes::CHECK_CHANNEL);
        let mut r = horizon_protocol::buf::Reader::new(&p.data);
        let (window, tag, result) = (r.varint().unwrap(), r.varint().unwrap(), r.u8().unwrap());
        let mut cells = Vec::new();
        if result == 1 {
            for _ in 0..r.varint().unwrap() {
                cells.push(r.u8().unwrap());
            }
        }
        assert_eq!(r.remaining(), 0);
        (window, tag, result, cells)
    }

    fn request(window: i32, tag: i32, id: &str) -> Vec<u8> {
        let mut w = horizon_protocol::buf::Writer::new();
        w.varint(window);
        w.varint(tag);
        w.string(id);
        w.data
    }

    /// A check on a guest's mod crafting station answers as the transfer
    /// would and changes nothing: no slot, no block entity, no chunk marked
    /// changed, no packet but its reply. The transfer after it does move.
    #[test]
    #[ignore = "daily"]
    fn a_check_answers_and_leaves_the_world_and_the_guest_alone() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.lan_host(
                crate::game::lan::LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "recipe-check-test".into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    dimension: "minecraft:overworld".into(),
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let station: &'static ModMenuType = Box::leak(Box::new(ModMenuType {
                id: "test:station",
                slots: 10,
                data_slots: 0,
                results: vec![],
                inputs: vec![],
                links: None,
                crafting: Some(ModCrafting {
                    grid: 1,
                    size: 3,
                    result: 0,
                }),
                player_equipment: false,
            }));
            let mut items = vec![None; 10];
            items[5] = Some(ItemStack::new("minecraft:cobblestone", 1));
            game.world.block_entities.insert(
                STATION,
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    "test:station".into(),
                    ModBlockEntityFields {
                        items,
                        ..Default::default()
                    },
                ))),
            );
            let (tx, rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: 2,
                    uuid: 2640,
                    name: "CheckGuest".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "horizon".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                2,
                [4.5, 201.0, 4.5],
                2,
            );
            guest.placed = true;
            guest.loaded = true;
            guest.inventory[0] = Some(ItemStack::new("minecraft:oak_planks", 2));
            guest.menu = Some(HubMenu {
                window: WINDOW,
                kind: 0,
                registry_id: "test:station".into(),
                pos: Some(STATION),
                slots: Slots::Block(STATION),
                size: 10,
                state: 0,
                sent: vec![None; 46],
                drag: None,
                sent_data: Vec::new(),
                hidden: Vec::new(),
                mod_type: Some(station),
                craft: None,
                links: Vec::new(),
                asks_still_valid: false,
                block_entity_generation: None,
            });
            game.lan.as_mut().unwrap().hub.guests.push(guest);
            sent(&rx);
            game.world.modified.clear();
            let before = state(game);
            let check = |game: &mut Game<'_>, window, tag, id| {
                game.guest_recipe_check(2, &request(window, tag, id));
                assert_eq!(state(game), before, "a check of {id} changed something");
                reply(&sent(&rx))
            };
            // Two planks make a stick; the grid's cobblestone has room to go.
            assert_eq!(
                check(game, WINDOW, 1, "minecraft:stick"),
                (WINDOW, 1, 0, vec![])
            );
            // A crafting table's last two planks lack.
            assert_eq!(
                check(game, WINDOW, 2, "minecraft:crafting_table"),
                (WINDOW, 2, 1, vec![2, 3])
            );
            // An unknown recipe, and a window the guest doesn't have open:
            // not into this menu.
            assert_eq!(
                check(game, WINDOW, 3, "minecraft:no_such_recipe"),
                (WINDOW, 3, 3, vec![])
            );
            assert_eq!(
                check(game, WINDOW + 1, 4, "minecraft:stick"),
                (WINDOW + 1, 4, 3, vec![])
            );
            // The transfer the first check answered for does move them.
            game.guest_recipe_transfer(2, &{
                let mut w = horizon_protocol::buf::Writer::new();
                w.varint(WINDOW);
                w.string("minecraft:stick");
                w.data
            });
            assert_ne!(state(game), before, "the transfer moved nothing");
        });
    }

    /// A burst up to the limit is answered, the next is dropped, and one more
    /// goes through once the throttle has drained.
    #[test]
    #[ignore = "daily"]
    fn checks_past_the_limit_go_unanswered() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let (tx, rx) = mpsc::channel();
            let host = game.lan.as_mut().unwrap();
            host.hub.guests.update(0, |g| {
                g.brand = "horizon".into();
                g.sender = PlayerSender::new(tx, Arc::default());
            });
            let conn = host.hub.guests[0].conn;
            let burst = (RECIPE_CHECK_LIMIT / RECIPE_CHECK_COST) as i32;
            for tag in 0..=burst {
                game.guest_recipe_check(conn, &request(0, tag, "minecraft:stick"));
            }
            let replies = sent(&rx);
            assert_eq!(replies.len(), burst as usize);
            for _ in 0..RECIPE_CHECK_COST {
                let play = game.lan.as_mut().unwrap().play.entry(conn).or_default();
                play.recipe_checks = play.recipe_checks.saturating_sub(1);
            }
            let next_tag = burst + 1;
            game.guest_recipe_check(conn, &request(0, next_tag, "minecraft:stick"));
            assert_eq!(reply(&sent(&rx)).1, next_tag);
        });
    }
}

#[cfg(test)]
#[path = "lan_crafting/lending_tests.rs"]
mod lending_tests;

#[cfg(test)]
#[path = "lan_crafting/stonecutter_stat_tests.rs"]
mod stonecutter_stat_tests;

#[cfg(test)]
#[path = "lan_crafting/recipe_hint_tests.rs"]
mod recipe_hint_tests;

#[cfg(test)]
#[path = "lan_crafting/furnace_take_tests.rs"]
mod furnace_take_tests;

#[cfg(test)]
mod empty_ingredient_placement_tests {
    struct Predicate;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Predicate {
        fn ingredient(
            &self,
            _: &dyn mod_api::DataLoadContext,
            event: &mut mod_api::IngredientEvent<'_>,
        ) {
            assert_eq!(event.kind, "empty_fixture:predicate");
        }
    }

    use super::*;
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_protocol::packets::{configuration::ClientInformation, recipes::PlaceRecipe};
    use std::sync::{Arc, atomic::AtomicI32, mpsc};

    #[test]
    #[ignore = "daily"]
    fn server_packet_refuses_retained_empty_ingredient_recipes() {
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("empty_fixture", Box::new(Predicate))].into(),
            || {
                crate::game::native_entity_refs::tests::with_game(|game| {
                    let dir = std::env::temp_dir()
                        .join(format!("horizon-empty-ingredients-{}", std::process::id()));
                    let pack = dir.join("datapacks/empty");
                    std::fs::create_dir_all(pack.join("data/empty_fixture/recipe")).unwrap();
                    std::fs::create_dir_all(pack.join("data/empty_fixture/tags/item")).unwrap();
                    std::fs::write(
                        pack.join("pack.mcmeta"),
                        r#"{"pack":{"description":"fixture"}}"#,
                    )
                    .unwrap();
                    std::fs::write(
                        pack.join("data/empty_fixture/tags/item/empty.json"),
                        r#"{"values":[]}"#,
                    )
                    .unwrap();
                    std::fs::write(
                        dir.join("datapacks.json"),
                        r#"{"enabled":["file/empty"],"disabled":[]}"#,
                    )
                    .unwrap();
                    for (id, ingredient) in [
                        ("direct", serde_json::json!([])),
                        ("missing", serde_json::json!("#empty_fixture:missing")),
                        ("tag", serde_json::json!("#empty_fixture:empty")),
                        (
                            "custom",
                            serde_json::json!({"type":"empty_fixture:predicate"}),
                        ),
                    ] {
                        std::fs::write(
                            pack.join(format!("data/empty_fixture/recipe/{id}.json")),
                            serde_json::json!({"type":"minecraft:crafting_shaped","pattern":["A"],
                        "key":{"A":ingredient},"result":{"id":"minecraft:stick"}})
                            .to_string(),
                        )
                        .unwrap();
                    }
                    std::fs::write(
                        pack.join("data/empty_fixture/recipe/a_invalid.json"),
                        serde_json::json!({"type":"minecraft:crafting_transmute",
                    "input":"minecraft:stone","material":"#empty_fixture:missing",
                    "result":{"id":"minecraft:stick"}})
                        .to_string(),
                    )
                    .unwrap();
                    std::fs::write(
                        pack.join("data/empty_fixture/recipe/b_neighbor.json"),
                        serde_json::json!({"type":"minecraft:crafting_shaped","pattern":["A"],
                    "key":{"A":"minecraft:stone"},"result":{"id":"minecraft:stick"}})
                        .to_string(),
                    )
                    .unwrap();
                    game.world_root = dir.clone();
                    let resources = game.options.resources.clone();
                    let stack = crate::game::functions::pack_stack(
                        &dir,
                        &resources,
                        &horizon_assets::resource_source::ResourceSource::directory(
                            resources.clone(),
                        ),
                        &Default::default(),
                        false,
                        &[],
                        &[],
                    );
                    game.world_tables = game
                        .stage_world_tables(&stack, false, &resources)
                        .unwrap()
                        .0;
                    game.build_registries();
                    {
                        // The generated Host entrypoint serves native and wasm callers;
                        // roundtrip its real answer, not a hand-constructed ingredient.
                        use mod_api::wire::{Reader, Wire, Writer};
                        let host: &dyn mod_api::Host = game;
                        let empty = host
                            .recipe_ingredient(r##""#empty_fixture:empty""##)
                            .unwrap()
                            .unwrap();
                        assert!(empty.items.is_empty());
                        assert!(empty.order.is_empty());
                        assert!(
                            host.recipe_ingredient(r##""#empty_fixture:missing""##)
                                .unwrap()
                                .is_none()
                        );
                        assert!(host.recipe_ingredient("[]").unwrap().is_none());
                        let mut writer = Writer::default();
                        empty.put(&mut writer);
                        let decoded: mod_api::Ingredient =
                            Reader::decode(&writer.into_bytes()).unwrap();
                        assert_eq!(decoded, empty);
                        let stone = mod_api::ItemStack::of(
                            mod_api::__private::item_key("minecraft:stone").unwrap(),
                        );
                        assert!(!decoded.test(host, &stone));
                    }
                    game.lan_host(
                        crate::game::lan::LanSettings {
                            port: 0,
                            guest_commands: true,
                            force_game_mode: false,
                        },
                        NetConfig {
                            announce: false,
                            ..NetConfig::loopback(0, "empty-ingredient-test".into(), 2)
                        },
                        HubConfig {
                            default_game_mode: 0,
                            guest_commands: true,
                            force_game_mode: false,
                            hardcore: false,
                            view_distance: 2,
                            simulation_distance: 2,
                            dimension: "minecraft:overworld".into(),
                            allow_flight: false,
                            seed: 0,
                            max_players: 2,
                            integrated: false,
                            levels: Default::default(),
                            level_seeds: Default::default(),
                        },
                    )
                    .unwrap();
                    let (tx, _rx) = mpsc::channel();
                    let mut guest = Guest::new(
                        Joined {
                            conn: 2,
                            uuid: 3739,
                            name: "EmptyIngredientGuest".into(),
                            properties: vec![],
                            info: ClientInformation::new(2),
                            brand: "test".into(),
                            sender: PlayerSender::new(tx, Arc::default()),
                            latency: Arc::new(AtomicI32::new(0)),
                            address: "127.0.0.1:25565".parse().unwrap(),
                            expected: false,
                        },
                        2,
                        [8.5, 200.0, 8.5],
                        2,
                    );
                    guest.dimension = "minecraft:overworld".into();
                    guest.placed = true;
                    guest.loaded = true;
                    guest.inventory[0] = Some(ItemStack::new("minecraft:stone", 16));
                    guest.craft_grid[0] = Some(ItemStack::new("minecraft:dirt", 3));
                    let ids = ["empty_fixture:tag", "empty_fixture:custom"].map(str::to_owned);
                    let index = &world_stations!(game).recipe_index;
                    for id in [
                        "empty_fixture:direct",
                        "empty_fixture:missing",
                        "empty_fixture:a_invalid",
                        "empty_fixture:tag",
                        "empty_fixture:custom",
                    ] {
                        assert!(index.first_display(id).is_none(), "{id}");
                    }
                    assert_eq!(guest.recipe_book.add_recipes(index, &ids), (0, vec![]));
                    guest
                        .recipe_book
                        .add_recipes(index, &["empty_fixture:b_neighbor".to_owned()]);
                    let sync = game.lan.as_ref().unwrap().hub.sync_data();
                    assert!(sync.advancements.recipes_added(&ids, sync).is_none());
                    let display = index.first_display("empty_fixture:b_neighbor").unwrap();
                    assert_eq!(
                        sync.advancements.recipe_of_display(display),
                        Some("empty_fixture:b_neighbor")
                    );
                    {
                        use horizon_protocol::{
                            buf::{Codec, Reader},
                            packets::recipes::RecipeBookAdd,
                        };
                        let requested = [
                            ids[0].clone(),
                            ids[1].clone(),
                            "empty_fixture:b_neighbor".to_owned(),
                        ];
                        let bytes = sync.advancements.recipes_added(&requested, sync).unwrap();
                        let packet = RecipeBookAdd::read(&mut Reader::new(&bytes)).unwrap();
                        assert_eq!(packet.entries.len(), 1);
                        assert_eq!(packet.entries[0].id, display);
                    }
                    for id in &ids {
                        assert!(!guest.recipe_book.knows(id), "{id}");
                        assert!(world_recipes!(game).placement(id).unwrap().impossible());
                        assert!(
                            world_recipes!(game).by_type["minecraft:crafting"]
                                .iter()
                                .any(|recipe| &recipe.id == id)
                        );
                    }
                    game.lan.as_mut().unwrap().hub.guests.push(guest);
                    for display in [-1, i32::MAX] {
                        game.lan_guest_packet(
                            2,
                            play::Serverbound::PlaceRecipe(PlaceRecipe {
                                container: 0,
                                recipe: display,
                                use_max: true,
                            }),
                        );
                        let guest = game.lan.as_ref().unwrap().hub.guest(2).unwrap();
                        assert_eq!(
                            guest.inventory[0],
                            Some(ItemStack::new("minecraft:stone", 16))
                        );
                        assert_eq!(
                            guest.craft_grid[0],
                            Some(ItemStack::new("minecraft:dirt", 3))
                        );
                        assert!(guest.craft_grid[1..].iter().all(Option::is_none));
                        assert!(guest.craft_result.is_none());
                    }
                    let display = world_stations!(game)
                        .recipe_index
                        .first_display("empty_fixture:b_neighbor")
                        .unwrap();
                    game.lan_guest_packet(
                        2,
                        play::Serverbound::PlaceRecipe(PlaceRecipe {
                            container: 0,
                            recipe: display,
                            use_max: false,
                        }),
                    );
                    let guest = game.lan.as_ref().unwrap().hub.guest(2).unwrap();
                    assert_eq!(guest.inventory[0].as_ref().unwrap().count, 15);
                    assert_eq!(
                        guest.craft_grid[0],
                        Some(ItemStack::new("minecraft:stone", 1))
                    );
                    assert_eq!(
                        guest.craft_result,
                        Some(ItemStack::new("minecraft:stick", 1))
                    );
                    std::fs::remove_dir_all(dir).unwrap();
                });
            },
        );
    }
}

#[cfg(test)]
mod placement_provenance_tests {
    use super::*;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{Actor, Cause, Loaded, Query, Sink, StackId};
    use horizon_protocol::packets::recipes::PlaceRecipe;
    use std::sync::Arc;

    const FURNACE: (i32, i32, i32) = (4, 64, 5);

    /// Guest 12 beside a furnace and a crafting table, with every recipe, and a ledger in
    /// quarantine mode that tracks every stack.
    fn with_stations(test: impl FnOnce(&mut Game<'_>, &dyn Sink)) {
        let dir = tempfile::tempdir().unwrap();
        with_guests(|game| {
            game.build_registries();
            game.set_allow_commands(true);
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
            assert!(game.run_command("setblock 4 64 5 furnace"));
            assert!(game.run_command("setblock 2 64 5 crafting_table"));
            assert!(game.run_command("recipe give @a *"));
            test(game, &*sink);
            no_alert(&*sink);
        });
    }

    fn no_alert(sink: &dyn Sink) {
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");
    }

    /// Guest 12's stacks of `item`: the count and the ID of each.
    fn carried(game: &Game<'_>, item: &str) -> Vec<(u32, u64)> {
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        let stacks = guest.inventory.iter().flatten();
        stacks
            .filter(|stack| &*stack.item == item)
            .map(|stack| (stack.count, stack.stack_id.raw()))
            .collect()
    }

    /// `count` of `item` as guest 12's only stack, with the ID the ledger gives it.
    fn carry(game: &mut Game<'_>, item: &str, count: u32) -> u64 {
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |guest| {
            guest.inventory.fill(None);
            guest.inventory[0] = Some(ItemStack::new(item, count));
        })
        .unwrap();
        game.provenance_player_action(12, Cause::Command, |_| ());
        let id = carried(game, item)[0].1;
        assert_ne!(id, 0);
        id
    }

    fn place(game: &mut Game<'_>, container: i32, recipe: &str) {
        let recipe = game.stations().recipe_index.first_display(recipe);
        game.lan_guest_packet(
            12,
            play::Serverbound::PlaceRecipe(PlaceRecipe {
                container,
                recipe: recipe.unwrap(),
                use_max: false,
            }),
        );
    }

    fn open_furnace(game: &mut Game<'_>) -> i32 {
        assert!(game.lan_open_container(12, FURNACE));
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        guest.menu.as_ref().unwrap().window
    }

    /// The furnace's input: its item, its count and its ID.
    fn smelting(game: &Game<'_>) -> Option<(String, u32, u64)> {
        let input = game.world.block_entities[&FURNACE].slots()[0].as_ref();
        input.map(|stack| (stack.item.to_string(), stack.count, stack.stack_id.raw()))
    }

    fn open_table(game: &mut Game<'_>) -> i32 {
        game.lan_open_crafting(12, [2, 64, 5]);
        let table = game.lan.as_ref().unwrap().menus[&12]
            .crafting
            .table
            .as_ref();
        table.unwrap().0
    }

    /// The crafting table's grid: the item, the count and the ID of each stack.
    fn table(game: &Game<'_>) -> Vec<(String, u32, u64)> {
        let table = game.lan.as_ref().unwrap().menus[&12]
            .crafting
            .table
            .as_ref();
        let menu = &table.unwrap().2;
        let grid = (1..10).filter_map(|slot| menu.slot(slot));
        grid.map(|stack| (stack.item.to_string(), stack.count, stack.stack_id.raw()))
            .collect()
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_recipe_placement_splits_a_stack_without_copying_its_identity() {
        with_stations(|game, _| {
            // One of five into the furnace: the inventory keeps the ID.
            let furnace = open_furnace(game);
            let iron = carry(game, "minecraft:raw_iron", 5);
            place(game, furnace, "minecraft:iron_ingot_from_smelting_raw_iron");
            assert_eq!(carried(game, "minecraft:raw_iron"), [(4, iron)]);
            let (item, count, smelted) = smelting(game).unwrap();
            assert_eq!((&*item, count), ("minecraft:raw_iron", 1));
            assert_ne!(smelted, iron);

            // Nine of twenty onto the crafting table: nine IDs, none of them the inventory's.
            let window = open_table(game);
            let coal = carry(game, "minecraft:coal", 20);
            place(game, window, "minecraft:coal_block");
            assert_eq!(carried(game, "minecraft:coal"), [(11, coal)]);
            let grid = table(game);
            assert_eq!(grid.len(), 9);
            let mut ids: Vec<u64> = grid.iter().map(|(_, _, id)| *id).collect();
            ids.push(coal);
            ids.retain(|id| *id != 0);
            ids.sort_unstable();
            let all = ids.len();
            ids.dedup();
            assert_eq!(ids.len(), all, "{grid:?}");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_keeps_a_held_stack_where_a_recipe_placement_would_clear_it() {
        fn hold(game: &mut Game<'_>, sink: &dyn Sink, id: u64) {
            assert_ne!(id, 0);
            let query = Query::Quarantine(StackId::from_raw(id));
            let report = sink.query_as(0, &query, 1, Actor::Server);
            assert!(report.lines[0].ends_with("held."), "{:?}", report.lines);
            no_alert(sink);
            game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
        }
        with_stations(|game, sink| {
            // The inventory's own grid has a plank; a recipe for stone buttons would take it out.
            let own = |game: &Game<'_>| -> Vec<u64> {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                let grid = guest.craft_grid.iter().flatten();
                grid.map(|stack| stack.stack_id.raw()).collect()
            };
            let plank = carry(game, "minecraft:oak_planks", 1);
            place(game, 0, "minecraft:oak_button");
            assert_eq!(own(game), [plank]);
            hold(game, sink, plank);
            let stone = carry(game, "minecraft:stone", 1);
            place(game, 0, "minecraft:stone_button");
            assert_eq!(own(game), [plank]);
            assert_eq!(carried(game, "minecraft:stone"), [(1, stone)]);

            // The furnace smelts raw iron; a recipe for cobblestone would take it out.
            let furnace = open_furnace(game);
            carry(game, "minecraft:raw_iron", 1);
            place(game, furnace, "minecraft:iron_ingot_from_smelting_raw_iron");
            let smelted = smelting(game).unwrap();
            assert_eq!(smelted.0, "minecraft:raw_iron");
            hold(game, sink, smelted.2);
            let cobblestone = carry(game, "minecraft:cobblestone", 3);
            place(game, furnace, "minecraft:stone");
            assert_eq!(carried(game, "minecraft:cobblestone"), [(3, cobblestone)]);
            assert_eq!(smelting(game), Some(smelted));

            // The crafting table has coal; a recipe for diamonds would take it out.
            let window = open_table(game);
            carry(game, "minecraft:coal", 9);
            place(game, window, "minecraft:coal_block");
            let grid = table(game);
            assert_eq!(grid.len(), 9);
            hold(game, sink, grid[4].2);
            let diamonds = carry(game, "minecraft:diamond", 9);
            place(game, window, "minecraft:diamond_block");
            assert_eq!(carried(game, "minecraft:diamond"), [(9, diamonds)]);
            assert_eq!(table(game), grid);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_station_result_follows_its_input_to_a_new_identity() {
        with_stations(|game, _| {
            assert!(game.run_command("setblock 3 64 6 anvil"));
            assert!(game.run_command("experience add guest12 30 levels"));
            game.lan_guest_packet(
                12,
                play::Serverbound::UseItemOn(play::UseItemOn {
                    hand: 0,
                    pos: [3, 64, 6],
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border: false,
                    sequence: 1,
                }),
            );
            let station = |game: &Game<'_>, slot| {
                let station = game.lan.as_ref().unwrap().menus[&12].station.as_ref();
                let stack = station.unwrap().menu.slot(slot);
                stack.map(|stack| (stack.count, stack.stack_id.raw()))
            };
            let container = game.lan.as_ref().unwrap().menus[&12].station.as_ref();
            let container = container.unwrap().window;
            let diamonds = carry(game, "minecraft:diamond", 8);
            let name = "a name".to_string();
            game.lan_guest_packet(12, play::Serverbound::RenameItem(play::RenameItem { name }));
            let click = |game: &mut Game<'_>, slot, button| {
                game.lan_guest_packet(
                    12,
                    play::Serverbound::ContainerClick(play::ContainerClick {
                        container,
                        state: 0,
                        slot,
                        button,
                        input: 0,
                        changed: Vec::new(),
                        carried: None,
                    }),
                );
            };
            // One of the eight on the cursor goes into the anvil with an ID of its own, and
            // the renamed one the anvil offers is that one.
            click(game, 30, 0);
            click(game, 0, 1);
            let (_, one) = station(game, 0).unwrap();
            assert_ne!(one, diamonds);
            assert_eq!(station(game, 2), Some((1, one)));
            click(game, 30, 0);
            click(game, 2, 0);
            assert_eq!(carried(game, "minecraft:diamond"), [(7, diamonds)]);
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            let taken = guest.carried.as_ref().unwrap();
            assert_eq!((taken.count, taken.stack_id.raw()), (1, one));
        });
    }
}
