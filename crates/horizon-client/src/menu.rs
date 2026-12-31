//! `AbstractContainerMenu.clicked` over vanilla's slot layouts: every
//! `ContainerInput` (pickup, quick move, swap, clone, throw, the three quick
//! craft drags, pickup all) for the player inventory, the crafting table, the
//! chest family, hoppers, dispensers, shulker boxes, the furnaces, the brewing
//! stand, the crafter (its client menu and the block entity's server menu with
//! `setSlotState`), the loom (`clickMenuButton`, `slotsChanged`), the
//! stonecutter (its recipe buttons and result) and the merchant (`MerchantMenu` over a `merchant::Session`: payment slots, the
//! result slot's trade, `tryMoveItems`).
//! `tools/test_menu_click_parity.py` compares every click with vanilla's menu
//! classes.
#[path = "menu/crafting_take.rs"]
mod crafting_take;
use crate::{
    banner::{self, Banners},
    brewing::Brewing,
    crafting::Recipes,
    items::{ItemStack, Items},
};
use horizon_world::native_load_context::{LoopContext, LoopSide};
pub use mod_api::item::menu::{LogicalSide, MenuButtonContext};
mod models;
pub use models::{
    AnvilCraft, AnvilUpdate, AnvilVanilla, CarriedAccess, GrindstonePlace, GrindstoneTake,
    SlotContext, SlotRules, SlotView, StackedOnOther,
};
mod slot_context;
pub use slot_context::{
    SlotSnapshot, apply_menu_slot_pickup, apply_menu_slot_rules, lan_container,
};
use std::sync::Arc;

mod bundle;
pub mod container_items;
pub mod max_stack;
pub use container_items::fits_inside_container_items;
mod click;
mod storage;
pub use storage::{MutationStamp, Snapshot};
mod equip_movement;
mod equippable;
pub mod place;
mod remainder;

mod helpers;
mod layout;
mod merchant;
mod quick_move;
mod slots;
mod stations;
/// `ServerPlayer.getRecipeBook`: whether the player knows a recipe.
pub trait KnownRecipes {
    fn knows(&self, recipe_id: &str) -> bool;
}

impl KnownRecipes for crate::recipe_book::Settings {
    fn knows(&self, recipe_id: &str) -> bool {
        let q = crate::crafting::qualified(recipe_id);
        self.recipes.contains(&q) || self.recipes.contains(recipe_id)
    }
}

impl KnownRecipes for std::collections::BTreeSet<String> {
    fn knows(&self, recipe_id: &str) -> bool {
        let q = crate::crafting::qualified(recipe_id);
        self.contains(&q) || self.contains(recipe_id)
    }
}

impl KnownRecipes for std::collections::HashSet<String> {
    fn knows(&self, recipe_id: &str) -> bool {
        let q = crate::crafting::qualified(recipe_id);
        self.contains(&q) || self.contains(recipe_id)
    }
}

impl KnownRecipes for [String] {
    fn knows(&self, recipe_id: &str) -> bool {
        let q = crate::crafting::qualified(recipe_id);
        self.iter().any(|r| r == &q || r == recipe_id)
    }
}

impl KnownRecipes for Vec<String> {
    fn knows(&self, recipe_id: &str) -> bool {
        self.as_slice().knows(recipe_id)
    }
}

impl<const N: usize> KnownRecipes for [&str; N] {
    fn knows(&self, recipe_id: &str) -> bool {
        let q = crate::crafting::qualified(recipe_id);
        self.iter().any(|r| *r == q.as_str() || *r == recipe_id)
    }
}

impl KnownRecipes for &[&str] {
    fn knows(&self, recipe_id: &str) -> bool {
        let q = crate::crafting::qualified(recipe_id);
        self.iter().any(|r| *r == q.as_str() || *r == recipe_id)
    }
}

/// What a menu needs to know about items and recipes.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    /// Authoritative stack query; absent for data-only consumers.
    pub crafting_remainder: Option<&'a dyn crate::crafting::CraftingRemainder>,
    /// UUID of the player operating this menu, when a player is available.
    pub player: Option<u128>,
    pub player_entity_id: Option<i32>,
    /// The side and settings of the resource generation this menu runs in: the
    /// one source of its side, and what a hook inside a menu loop is given.
    pub loop_context: &'a LoopContext,
    /// `IItemExtension.canEquip` for the armour slots, lent by the game (none keeps the data's).
    pub can_equip: Option<&'a dyn crate::mobs::equip::CanEquip>,
    pub items: &'a Items,
    pub recipes: &'a Recipes,
    pub brewing: &'a Brewing,
    pub banners: &'a Banners,
    /// The stonecutter's recipes.
    pub station_recipes: &'a crate::stations::StationRecipes,
    /// A remote server's stonecutter list, which replaces
    /// `station_recipes.stonecutting`: its order is the button ids the server
    /// expects. None lists this game's own recipes.
    pub stonecutting: Option<&'a Arc<[crate::stations::Stonecutting]>>,
    /// The grindstone's and the anvil's enchantment rules.
    pub enchantments: &'a crate::enchant::Enchantments,
    /// Item display names: the anvil compares the rename box with the
    /// input's hover name.
    pub names: &'a crate::creative::Names,
    /// What a merchant menu needs for offers made while it is open (level-ups).
    pub trade: Option<&'a crate::merchant::TradeEnv<'a>>,
    /// The level's maps (`ContainerLevelAccess`): the cartography table reads
    /// and makes them. None is a client's menu (`ContainerLevelAccess.NULL`):
    /// it makes no result, and a taken result keeps its map id.
    pub maps: Option<&'a dyn Maps>,
    /// `GameRules.LIMITED_CRAFTING`: when true, only known or special recipes craft.
    pub limited_crafting: bool,
    /// The recipes the player knows (`ServerPlayer.getRecipeBook().contains(id)`).
    pub known_recipes: Option<&'a dyn KnownRecipes>,
    /// The mods' `menu_slot_rules`, lent by the game with the read-only `Host` behind it (none
    /// keeps every slot's own answer: a data-only consumer, or a click made without the game).
    pub slot_rules: Option<&'a dyn SlotRules>,
    /// `ItemPart::item_name`, lent by the game with the read-only `Host` behind it so
    /// `AnvilMenu.createResult` compares the rename box against the same hover name the client
    /// and commands show (none keeps the data-only hover name).
    pub item_names: Option<&'a dyn ItemNames>,
}

/// `ItemPart::item_name` inside a menu, which cannot reach the game: the game lends the menu
/// itself as [`Env::item_names`], with the read-only `Host` behind it.
pub trait ItemNames {
    /// `ItemStack.getHoverName` as plain text, consulting `ItemPart::item_name`.
    fn hover_name(&self, stack: &ItemStack) -> String;
}

impl<'a> Env<'a> {
    /// The stonecutter's table: the server's list, else this game's recipes.
    pub fn stonecutting(&self) -> &'a [crate::stations::Stonecutting] {
        self.stonecutting
            .map_or(&self.station_recipes.stonecutting, |table| table)
    }
    /// `ItemStack.getHoverName` as plain text: the game's (with `ItemPart::item_name`), else
    /// the data-only hover name.
    pub fn hover_name(&self, stack: &ItemStack) -> String {
        self.item_names.map_or_else(
            || crate::stations::hover_name(self.names, stack),
            |names| names.hover_name(stack),
        )
    }
}

/// The maps of the level a menu is in.
pub trait Maps {
    /// Stage derived maps and id reservations with a menu edit.
    fn with_staged(&self, edit: &mut dyn FnMut(&dyn Maps) -> bool) -> bool;
    /// `MapItem.getSavedData`: whether map `id` is locked, and its scale;
    /// None when the level has no such map.
    fn state(&self, id: i32) -> Option<(bool, u8)>;
    /// `MapItem.scaleMap` (`scale`) or `lockMap`: the copy of map `id` the
    /// level makes under a new id (`getFreeMapId`), None without the map.
    fn derive(&self, id: i32, scale: bool) -> Option<i32>;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Input {
    Pickup,
    QuickMove,
    Swap,
    Clone,
    Throw,
    QuickCraft,
    PickupAll,
}

impl Input {
    /// The `ClickType` name (`ClickType.name()` in a crash report).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Pickup => "PICKUP",
            Self::QuickMove => "QUICK_MOVE",
            Self::Swap => "SWAP",
            Self::Clone => "CLONE",
            Self::Throw => "THROW",
            Self::QuickCraft => "QUICK_CRAFT",
            Self::PickupAll => "PICKUP_ALL",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "PICKUP" => Self::Pickup,
            "QUICK_MOVE" => Self::QuickMove,
            "SWAP" => Self::Swap,
            "CLONE" => Self::Clone,
            "THROW" => Self::Throw,
            "QUICK_CRAFT" => Self::QuickCraft,
            "PICKUP_ALL" => Self::PickupAll,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Inventory,
    Crafting,
    Chest(usize),
    Hopper,
    Dispenser,
    Shulker,
    /// The cooking recipe type: smelting, blasting or smoking.
    Furnace(&'static str),
    Brewing,
    /// `CrafterMenu` over a plain crafting container (the client's menu).
    Crafter,
    /// `CrafterMenu` over the `CrafterBlockEntity` (the server's menu): the
    /// result follows the grid, and filling a disabled slot enables it.
    CrafterBlock,
    Loom,
    /// `StonecutterMenu`: the input, the result, then the inventory.
    Stonecutter,
    /// `GrindstoneMenu`: two inputs, the result, then the inventory.
    Grindstone,
    /// `AnvilMenu`: two inputs, the result, then the inventory.
    Anvil,
    /// `SmithingMenu`: template, base, addition, the result, then the inventory.
    Smithing,
    /// `EnchantmentMenu`: the item, the lapis, then the inventory; its data
    /// slots are the three costs, the seed and the clues.
    Enchanting,
    /// `BeaconMenu`: the payment slot, then the inventory; its data slots are
    /// the pyramid's levels and the two powers (`encodeEffect`: id + 1).
    Beacon,
    /// `CartographyTableMenu`: the map, the paper / map / glass pane, the
    /// result, then the inventory.
    Cartography,
    /// `LecternMenu` over the `LecternBlockEntity`: the book's one slot (no
    /// inventory slots); its data slot is the open page.
    Lectern,
    /// `MerchantMenu`: two payment slots, the result, then the inventory.
    Merchant,
    /// `HorseInventoryMenu`: the saddle and body armour slots (`ArmorSlot`s
    /// of the mount, whose entity type is `Menu::mount`), a chest of three
    /// rows of this many columns (`getInventoryColumns`), then the inventory.
    Mount(usize),
    /// `CreativeModeInventoryScreen.ItemPickerMenu`: an item tab's 45
    /// display slots, then the hotbar.
    ItemPicker,
    /// A content mod's menu type: its slots, then the inventory.
    Mod(&'static crate::containers::ModMenuType),
}

impl Kind {
    pub fn parse(name: &str) -> Option<Self> {
        helpers::kind_parse(name)
    }
}

/// `Slot` subclasses that change the rules.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Plain,
    /// `ArmorSlot` for the equipment slot with this `EquipmentSlot.getIndex`.
    Armor(usize),
    Shulker,
    Fuel,
    /// `FurnaceResultSlot`.
    Output,
    /// `ResultSlot` of a crafting grid.
    CraftResult,
    /// `CrafterSlot`: refuses items while its disabled flag (data slot) is set.
    CrafterIn,
    /// `NonInteractiveResultSlot`.
    Inert,
    /// `BrewingStandMenu.PotionSlot`.
    Potion,
    /// `BrewingStandMenu.IngredientsSlot`.
    Ingredient,
    /// `BrewingStandMenu.FuelSlot`.
    BrewFuel,
    /// The loom's banner, dye and pattern slots.
    LoomBanner,
    LoomDye,
    LoomPattern,
    /// The loom's result slot (a plain slot whose `onTake` uses the inputs).
    LoomResult,
    /// `MerchantResultSlot`.
    MerchantResult,
    /// The stonecutter's result slot (`onTake` uses up one input).
    StoneResult,
    /// The grindstone's inputs: damageable or enchanted items.
    GrindInput,
    /// The grindstone's result slot (`onTake` clears both inputs).
    GrindResult,
    /// A smithing table input: its recipe property set (template, base, addition).
    SmithInput(usize),
    /// `ItemCombinerMenu`'s result slot (the anvil's and the smithing table's).
    CombineResult,
    /// The enchanting table's item slot (one item).
    EnchantItem,
    /// The enchanting table's lapis slot.
    Lapis,
    /// `BeaconMenu.PaymentSlot`: one beacon payment item.
    BeaconPay,
    /// The cartography table's map slot (anything with a map id).
    CartoMap,
    /// Its paper, empty map or glass pane slot.
    CartoExtra,
    /// Its result (`onTake`: one of each input, the map post-processed).
    CartoResult,
    /// `CustomCreativeSlot`: a creative tab's display slot, which the
    /// screen clicks itself; drags and PICKUP_ALL pass it by.
    CreativeDisplay,
    /// An `ArmorSlot` of a mount for this `EquipmentSlot` ("saddle" or
    /// "body"): `isEquippableInSlot` for `Menu::mount`, one item.
    MountEquip(&'static str),
    /// A mod menu type's slot.
    Mod,
    /// A mod menu type's result (`results`): players only take from it.
    ModResult,
    /// A slot the mod's screen leaves out: no click reaches it.
    Hidden,
}

#[derive(Clone, Copy)]
struct Slot {
    container: usize,
    index: usize,
    role: Role,
}

impl Slot {
    fn is_output(self) -> bool {
        self.container == RESULT || matches!(self.role, Role::Output | Role::ModResult)
    }

    fn processes_map_on_take(self) -> bool {
        matches!(
            self.role,
            Role::CraftResult | Role::CartoResult | Role::ModResult
        )
    }
}

struct MenuSlotView<'a, 'e> {
    menu: &'a mut Menu,
    env: &'a Env<'e>,
    slot: usize,
}

impl SlotView for MenuSlotView<'_, '_> {
    fn with_staged(&mut self, edit: &mut dyn FnMut(&mut dyn SlotView) -> bool) -> bool {
        helpers::slot_view_with_staged(self, edit)
    }
    fn accepts_pending_map(&self) -> bool {
        let slot = self.menu.state.slots[self.slot];
        !slot.is_output() || slot.processes_map_on_take()
    }
    fn handout_maps(&self, cursor: bool) -> Option<&dyn Maps> {
        if !cursor && self.menu.state.slots[self.slot].is_output() {
            return None;
        }
        self.env.maps
    }
    fn record_handout(&mut self, stack: &ItemStack, count: u32) {
        self.menu.crafted_by(stack, count as i32);
        self.menu.state.handout_entries += 1;
    }
    fn items(&self) -> &crate::items::Items {
        self.env.items
    }

    fn item(&self) -> Option<ItemStack> {
        self.menu.slot(self.slot).cloned()
    }
    fn may_place(&self, stack: &ItemStack) -> bool {
        self.menu.may_place(self.env, self.slot, stack)
    }
    fn may_pickup(&self) -> bool {
        self.menu.may_pickup(self.env, self.slot)
    }
    fn allow_modification(&self) -> bool {
        if self.menu.slot(self.slot).is_some() {
            self.menu.allow_modification(self.env, self.slot)
        } else {
            let empty = ItemStack::new("minecraft:air", 0);
            self.may_pickup() && self.may_place(&empty)
        }
    }
    fn set(&mut self, stack: Option<ItemStack>) {
        self.menu.put(self.env, self.slot, stack);
    }
    fn safe_insert(&mut self, mut stack: Option<ItemStack>, count: u32) -> Option<ItemStack> {
        self.menu
            .safe_insert(self.env, self.slot, &mut stack, count);
        stack
    }
    fn safe_take(&mut self, count: u32, max: u32) -> Option<ItemStack> {
        self.menu.safe_take(self.env, self.slot, count, max)
    }
}

/// NeoForge's `ItemStackedOnOtherEvent` or one item's click override, by direction.
#[inline(never)]
pub fn native_item_stacked_on_other(
    context: &LoopContext,
    event: &mut StackedOnOther<'_>,
    canceled: &mut bool,
) {
    crate::native_client_hooks::item_stacked_on_other(context, event, canceled);
}

/// `BeaconBlockEntity.BEACON_EFFECTS`: the powers of each pyramid level.
pub const BEACON_EFFECTS: [&[&str]; 4] = [
    &["minecraft:speed", "minecraft:haste"],
    &["minecraft:resistance", "minecraft:jump_boost"],
    &["minecraft:strength"],
    &["minecraft:regeneration"],
];

/// `BeaconBlockEntity.getRequiredLevelsFor`: 0 for no power, `i32::MAX`
/// for one no level gives.
pub fn beacon_required_levels(effect: Option<&str>) -> i32 {
    let Some(effect) = effect else {
        return 0;
    };
    BEACON_EFFECTS
        .iter()
        .position(|tier| tier.contains(&effect))
        .map_or(i32::MAX, |i| i as i32 + 1)
}

/// The containers a menu spans.
pub(crate) const PLAYER: usize = 0;
pub(crate) const MAIN: usize = 1;
const GRID: usize = 2;
const RESULT: usize = 3;
/// `Container.getMaxStackSize`.
const CONTAINER_MAX: u32 = 99;
const OFFHAND: usize = 40;
/// `menu_slot_pickup`'s key for the player's own inventory menu (`Kind::Inventory`) only.
pub const PLAYER_INVENTORY_MENU: &str = "horizon:player_inventory";

pub struct Menu {
    state: storage::State,
    stamp: storage::MutationStamp,
}

/// `AnvilMenu`'s state besides its slots and `cost`.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Anvil {
    /// `itemName`: the rename box's text (`ServerboundRenameItemPacket`).
    pub name: Option<String>,
    /// `repairItemCountCost`.
    pub repair_count: u32,
    /// `onlyRenaming`.
    pub only_renaming: bool,
}

/// An anvil menu before a click, for `Menu::anvil_cancel`: the anvil's three
/// slots and cost, the player's slots and the cursor.
#[derive(Clone, Debug, PartialEq)]
pub struct AnvilUndo {
    inputs: Vec<Option<ItemStack>>,
    result: Option<ItemStack>,
    cost: i32,
    player: Vec<Option<ItemStack>>,
    carried: Option<ItemStack>,
}

/// `StonecutterMenu`'s state besides its slots and `selectedRecipeIndex`.
#[derive(Clone, Default, Debug)]
pub struct Stonecutter {
    /// `recipesForInput`, one per button: the recipes as they were when the
    /// input was put in. The menu keeps them until the input changes, as a
    /// server's menu keeps its list across a `/reload`, so a button means
    /// the same recipe on both sides while the menu is open.
    pub recipes: Arc<[crate::stations::Stonecutting]>,
    /// The item the list was made for (`input`; None for nothing).
    pub input: Option<Arc<str>>,
    /// `ResultContainer.recipeUsed`: the button.
    pub used: Option<usize>,
    /// Whether the list came from a server's table (`Env::stonecutting`).
    pub from_server: bool,
    /// Whether that table had a choice waiting for the server's item tags.
    pub waiting: bool,
}
impl Stonecutter {
    /// `setupRecipeList`: `input`'s recipes from `env`'s table, none used.
    pub fn listed(env: &Env, input: Option<&ItemStack>) -> Self {
        helpers::stonecutter_listed(env, input)
    }
    /// A list made before the server's table came lists again from it, and
    /// one made while a choice waited for the item tags lists again once none
    /// does; any other list stays until its input changes.
    pub fn relists(&self, env: &Env) -> bool {
        env.stonecutting
            .is_some_and(|t| !self.from_server || (self.waiting && !waits(t)))
    }
}
impl PartialEq for Stonecutter {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.recipes, &other.recipes)
            && (&self.input, self.used, self.from_server, self.waiting)
                == (&other.input, other.used, other.from_server, other.waiting)
    }
}

fn waits(table: &[crate::stations::Stonecutting]) -> bool {
    table.iter().any(|r| r.waiting)
}

fn same_item(a: &ItemStack, b: &ItemStack) -> bool {
    a.item == b.item
}

fn split(stack: &mut ItemStack, amount: u32) -> ItemStack {
    let real = amount.min(stack.count);
    let mut out = stack.clone();
    out.count = real;
    stack.count -= real;
    out
}

/// `LecternBlockEntity.getPageCount`: a written book's pages, else a
/// writable book's.
pub fn book_pages(stack: &ItemStack) -> usize {
    stack.data().map_or(0, |d| match &d.written {
        Some(w) => w.pages.len(),
        None => d.writable_pages.len(),
    })
}

fn tidy(slot: &mut Option<ItemStack>) {
    if slot.as_ref().is_some_and(|s| s.count == 0) {
        *slot = None;
    }
}

/// Vanilla quick-craft count for one slot, based on the original carried stack.
pub(crate) fn quick_craft_count(
    kind: u8,
    source: u32,
    slots: usize,
    have: u32,
    max: u32,
    item_max: u32,
) -> u32 {
    let each = match kind {
        0 => (source as f32 / slots as f32).floor() as u32,
        1 => 1,
        2 => item_max,
        _ => source,
    };
    (each + have).min(max)
}

/// An index outside the slot list: vanilla's `IndexOutOfBoundsException`.
pub const OUT_OF_BOUNDS: &str = "IndexOutOfBoundsException";

impl Menu {
    pub fn new(kind: Kind) -> Self {
        layout::new(kind)
    }

    /// Data slots that do not start at 0: the enchanting table's clues are -1.
    fn with_initial_data(mut self) -> Self {
        if self.state.kind == Kind::Enchanting {
            self.state.data[4..].fill(-1);
        }
        self
    }

    pub fn kind(&self) -> Kind {
        self.state.kind
    }

    /// Registry identity of this menu, or the mount sentinel for a mount menu.
    /// Player inventory and the creative picker have no registered menu type.
    pub fn registry_id(&self) -> Option<&str> {
        self.state.registry_id.as_deref()
    }

    /// Set the identity obtained from the open window's menu registry.
    pub fn set_registry_id(&mut self, id: Option<&str>) {
        self.touch();
        self.state.registry_id = id.map(Into::into);
    }

    /// The block whose menu this is (`ContainerLevelAccess`), told to `menu_slot_rules`;
    /// None for a menu with no block behind it.
    pub fn set_block_pos(&mut self, pos: Option<[i32; 3]>) {
        self.touch();
        self.state.block_pos = pos;
    }

    /// `clickMenuButton`: the loom's pattern buttons and the stonecutter's
    /// recipes. False when refused.
    pub fn button(&mut self, env: &Env, id: i32) -> bool {
        stations::button(self, env, id)
    }

    /// `LecternMenu.clickMenuButton`: the page buttons (1 back, 2 forward,
    /// 100 + n to page n) and Take Book (3), which puts the book in the
    /// inventory or drops it.
    fn lectern_button(&mut self, env: &Env, id: i32) -> bool {
        stations::lectern_button(self, env, id)
    }

    /// `AbstractContainerMenu.setData`: the lectern's is
    /// `LecternBlockEntity.setPage`, kept within the book's pages.
    pub fn set_data(&mut self, id: usize, value: i32) {
        stations::set_data(self, id, value)
    }

    /// Container slot `slot` of a mod menu type is left out by its screen.
    pub fn hide_slot(&mut self, slot: usize) {
        stations::hide_slot(self, slot)
    }

    /// `CrafterBlockEntity.setSlotState` (the slot state packet): only an
    /// empty slot can be disabled or enabled.
    pub fn set_slot_state(&mut self, slot: usize, enabled: bool) {
        stations::set_slot_state(self, slot, enabled)
    }

    /// The menu after a fixture set its slots: the block crafter's slot
    /// listener has refreshed the result (`broadcastChanges`).
    pub fn settle(&mut self, env: &Env) {
        self.touch();
        if self.state.kind == Kind::CrafterBlock {
            self.crafter_result(env);
        }
    }

    /// `CrafterMenu.refreshRecipeResult`.
    fn crafter_result(&mut self, env: &Env) {
        stations::crafter_result(self, env)
    }

    /// `LoomMenu.setupResultSlot`.
    fn loom_setup_result(&mut self, env: &Env, pattern: &str) {
        stations::loom_setup_result(self, env, pattern)
    }

    /// `LoomMenu.slotsChanged`.
    fn loom_changed(&mut self, env: &Env) {
        stations::loom_changed(self, env)
    }

    /// `StonecutterMenu.slotsChanged`: a new input item lists its recipes
    /// (`setupRecipeList`), with none selected and no result.
    fn stone_changed(&mut self, env: &Env) {
        stations::stone_changed(self, env)
    }

    /// `StonecutterMenu.setupResultSlot`.
    fn stone_setup_result(&mut self, env: &Env, index: i32) {
        stations::stone_setup_result(self, env, index)
    }

    /// The stonecutter's list between clicks (`selected`, `state`), put
    /// back over what copying the slots in just listed. A list made before a
    /// server's table arrived is not kept once it has: the input lists again
    /// from it, with none selected.
    pub fn stone_restore(&mut self, env: &Env, selected: i32, state: Stonecutter) {
        stations::stone_restore(self, env, selected, state)
    }

    /// `Slot.setChanged` on slot `s`: the loom recomputes from its inputs,
    /// the stonecutter lists its recipes, the block crafter refreshes its
    /// result.
    fn slot_changed(&mut self, env: &Env, s: usize) {
        stations::slot_changed(self, env, s)
    }

    /// `slotsChanged(player.getInventory())`, which a bundle click calls
    /// (`BundleItem.broadcastChangesOnContainerMenu`): the menus that don't
    /// check which container changed recompute from their inputs.
    fn inventory_slots_changed(&mut self, env: &Env) {
        stations::inventory_slots_changed(self, env)
    }

    /// `EnchantmentMenu.clickMenuButton`'s checks: the lapis, the cost and
    /// the levels (creative pays nothing). The enchanting itself needs a
    /// level and is the caller's (`enchant_button`).
    fn enchant_click(&mut self, id: i32) -> bool {
        stations::enchant_click(self, id)
    }

    /// `EnchantmentMenu.slotsChanged`: no costs or clues without an
    /// enchantable item; with one, a level fills them (`enchant_changed`).
    fn enchant_changed(&mut self, env: &Env) {
        stations::enchant_changed(self, env)
    }

    /// `AnvilMenu.createResult`.
    fn anvil_result(&mut self, env: &Env) {
        stations::anvil_result(self, env)
    }

    /// The anvil's result, cost and state as `createResult` left them.
    fn anvil_state(&self) -> crate::stations::AnvilResult {
        stations::anvil_state(self)
    }

    /// Whether `createResult` ran since the last call (an input or the name
    /// changed, even back to what it was, or to no visible change).
    pub fn anvil_created(&mut self) -> bool {
        self.touch();
        std::mem::take(&mut self.state.anvil_made)
    }

    /// `AnvilUpdateEvent`'s question about the result `createResult` made,
    /// or `None` with no left input, where vanilla has no result.
    pub fn anvil_update(&self) -> Option<AnvilUpdate> {
        stations::anvil_update(self)
    }

    /// The mods' answer to [`Self::anvil_update`] (see [`AnvilUpdate::answer`]).
    pub fn anvil_updated(&mut self, update: AnvilUpdate, cancel: bool) {
        stations::anvil_updated(self, update, cancel)
    }

    /// `GrindstoneEvent.OnPlaceItem`'s question about the result
    /// `createResult` just made.
    pub fn grindstone_place(&self) -> GrindstonePlace {
        stations::grindstone_place(self)
    }

    /// The mods' answer to [`Self::grindstone_place`]: a cancel leaves no
    /// result; an output replaces vanilla's, and its `xp` (when 0 or more)
    /// is what taking it gives; otherwise vanilla's result and experience stay.
    pub fn grindstone_placed(&mut self, place: GrindstonePlace, cancel: bool) {
        stations::grindstone_placed(self, place, cancel)
    }

    /// The rest of a taken grindstone result's `onTake` once the mods
    /// answered `grind_take`: cancelled, the inputs stay and nothing is
    /// given. Otherwise the inputs become `new_top` and `new_bottom`, and
    /// the experience is the mods' `xp` when 0 or more (returned, given as
    /// is) or vanilla's (`ground`, rolled by the caller).
    pub fn grindstone_taken(
        &mut self,
        env: &Env,
        take: GrindstoneTake,
        cancel: bool,
    ) -> Option<i32> {
        stations::grindstone_taken(self, env, take, cancel)
    }

    /// `AnvilMenu.setItemName` (`ServerboundRenameItemPacket`): false when
    /// the name is refused or unchanged.
    /// `BeaconMenu.updateEffects` (`ServerboundSetBeaconPacket`): with a
    /// payment, powers `BeaconBlockEntity.validateEffects` allows for the
    /// pyramid's levels (data 0) become data 1 and 2 and the payment is used.
    /// Each power is its `mob_effect` id and name. False when refused.
    pub fn beacon_update(
        &mut self,
        env: &Env,
        primary: Option<(i32, &str)>,
        secondary: Option<(i32, &str)>,
    ) -> bool {
        stations::beacon_update(self, env, primary, secondary)
    }

    pub fn rename(&mut self, env: &Env, name: &str) -> bool {
        stations::rename(self, env, name)
    }

    /// `SmithingMenu.createResult`.
    fn smith_result(&mut self, env: &Env) {
        stations::smith_result(self, env)
    }

    /// `SmithingMenu.slotsChanged`'s `hasRecipeError`: every input filled and no result.
    fn smith_error(&mut self, env: &Env) {
        stations::smith_error(self, env)
    }

    /// `CartographyTableMenu.slotsChanged` and `setupResultSlot`: a result
    /// only where the level has the map (`access.execute`), with the post
    /// processing its take runs (`MAP_POST_PROCESSING`: 0 lock, 1 scale).
    fn carto_changed(&mut self, env: &Env) {
        stations::carto_changed(self, env)
    }

    /// `MapItem.onCraftedPostProcess`, shared by menu takes and system crafting:
    /// remove the directive and name the level's scaled or locked saved copy.
    /// Without an authoritative copy, leave the original instruction intact.
    pub fn map_crafted(maps: Option<&dyn Maps>, stack: &mut ItemStack) -> bool {
        stations::map_crafted(maps, stack)
    }

    /// Provenance can account for consumed inputs only on an actual result take.
    pub fn took_result(&self) -> bool {
        self.state.crafted_counts.len() > self.state.handout_entries
    }

    pub fn take_crafted_counts(&mut self) -> Vec<(Arc<str>, i32)> {
        self.state.handout_entries = 0;
        std::mem::take(&mut self.state.crafted_counts)
    }

    pub fn slot_count(&self) -> usize {
        self.state.slots.len()
    }

    pub fn slot(&self, i: usize) -> Option<&ItemStack> {
        let s = self.state.slots[i];
        self.state.containers[s.container][s.index].as_ref()
    }

    /// Load an existing container slot without applying insertion limits.
    pub fn load_slot(&mut self, i: usize, stack: Option<ItemStack>) {
        self.touch();
        let slot = self.state.slots[i];
        self.state.containers[slot.container][slot.index] = stack;
    }

    /// Sets a slot as a test fixture does (`Slot.set`).
    pub fn set_slot(&mut self, env: &Env, i: usize, stack: Option<ItemStack>) {
        self.touch();
        if self.state.kind == Kind::Lectern {
            // LecternBlockEntity.setBook: the book its slot can't set.
            self.state.containers[MAIN][0] = stack;
            return;
        }
        self.put(env, i, stack);
    }

    /// A mod menu type's crafting grid, if it has one.
    pub fn mod_crafting(&self) -> Option<crate::containers::ModCrafting> {
        slots::mod_crafting(self)
    }

    /// A mod menu's container slots from its block entity, in slot order. A
    /// crafting grid's result is the menu's (`ResultContainer`), never the
    /// block entity's: its slot there is passed by and the result follows the
    /// grid.
    /// How many of this menu's slots are the mod container's own slots (the
    /// declared `Kind::Mod` count), excluding the player's appended inventory,
    /// armour and off-hand slots.
    fn container_slot_count(&self) -> usize {
        match self.state.kind {
            Kind::Mod(t) => t.slots,
            _ => self.state.slots.len() - 36,
        }
    }

    pub fn load_container(&mut self, env: &Env, items: &[Option<ItemStack>]) {
        slots::load_container(self, env, items)
    }

    /// `load_container` back: the container slots the block entity keeps, a
    /// crafting result's left empty.
    pub fn container_items(&self) -> Vec<Option<ItemStack>> {
        let result = self.mod_crafting().map(|c| c.result);
        (0..self.container_slot_count())
            .map(|k| (Some(k) != result).then(|| self.slot(k).cloned()).flatten())
            .collect()
    }

    pub fn player_item(&self, i: usize) -> Option<&ItemStack> {
        self.state.containers[PLAYER][i].as_ref()
    }

    pub fn set_player_item(&mut self, i: usize, stack: Option<ItemStack>) {
        self.touch();
        self.state.containers[PLAYER][i] = stack;
    }

    /// `Inventory.add`: the leftover stays in `stack`.
    pub fn give(&mut self, env: &Env, stack: &mut ItemStack) -> bool {
        self.touch();
        self.inventory_add(env, stack)
    }

    /// `Inventory.contains(stack)`.
    pub fn player_contains(&self, stack: &ItemStack) -> bool {
        self.state.containers[PLAYER]
            .iter()
            .flatten()
            .any(|have| have.same_item_same_components(stack))
    }

    // ---- item helpers ----

    fn max_stack(env: &Env, stack: &ItemStack) -> u32 {
        item_max_stack(Some(env.loop_context), env.items, stack)
    }

    fn damaged(env: &Env, stack: &ItemStack) -> bool {
        crate::stations::is_damaged(env.items, stack)
    }

    /// `ItemStack.isStackable`.
    fn stackable(env: &Env, stack: &ItemStack) -> bool {
        stackable(Some(env.loop_context), env.items, stack)
    }

    fn is_bucket(stack: &ItemStack) -> bool {
        &*stack.item == "minecraft:bucket"
    }

    fn is_fuel(env: &Env, stack: &ItemStack) -> bool {
        crate::providers::cooking_fuel(env.items, stack).is_some()
    }

    // ---- Slot ----

    fn may_place(&self, env: &Env, s: usize, stack: &ItemStack) -> bool {
        slots::may_place(self, env, s, stack)
    }

    fn vanilla_may_place(&self, env: &Env, s: usize, stack: &ItemStack) -> bool {
        slots::vanilla_may_place(self, env, s, stack)
    }

    /// What the cartography table's second slot takes.
    fn is_carto_extra(stack: &ItemStack) -> bool {
        matches!(
            &*stack.item,
            "minecraft:paper" | "minecraft:map" | "minecraft:glass_pane"
        )
    }

    /// `BannerItem`.
    fn is_banner(stack: &ItemStack) -> bool {
        stack.item.ends_with("_banner")
    }

    fn may_pickup(&self, env: &Env, s: usize) -> bool {
        slots::may_pickup(self, env, s)
    }

    /// The parts' `menu_slot_pickup` for the stack slot `s` holds. The player's own inventory
    /// menu is asked as `PLAYER_INVENTORY_MENU`; an empty slot, and any other menu with no
    /// registered type (the creative picker), are not asked.
    fn parts_may_pickup(&self, env: &Env, s: usize) -> bool {
        slots::parts_may_pickup(self, env, s)
    }

    fn vanilla_may_pickup(&self, env: &Env, s: usize) -> bool {
        slots::vanilla_may_pickup(self, env, s)
    }

    /// A result slot (`FurnaceResultSlot`, `ResultSlot`): nothing goes in, and
    /// what's taken from it can't be put back.
    pub fn is_result(&self, s: usize) -> bool {
        matches!(self.state.slots[s].role, Role::Output | Role::CraftResult)
    }

    /// How many of `stack` slot `s` holds: `Slot.getMaxStackSize(stack)` where `Slot.mayPlace`
    /// takes it, else none.
    pub fn slot_holds(&self, env: &Env, s: usize, stack: &ItemStack) -> u32 {
        slots::slot_holds(self, env, s, stack)
    }

    /// `Slot.mayPickup`: whether slot `s` gives up what it holds.
    pub fn slot_gives(&self, env: &Env, s: usize) -> bool {
        self.may_pickup(env, s)
    }

    /// Slot `s` takes one more item of `stack` (`Slot.mayPlace`, and room).
    pub fn takes_one(&self, env: &Env, s: usize, stack: &ItemStack) -> bool {
        slots::takes_one(self, env, s, stack)
    }

    /// The slots `quickMoveStack` would put slot `index`'s items in: one item
    /// of a plain slot, the whole of a result slot, partial stacks first. Empty
    /// when pickup is refused or the items don't all fit. This runs the move,
    /// so call it on a menu that is thrown away afterwards.
    pub fn quick_move_landing(&mut self, env: &Env, index: usize) -> Vec<usize> {
        slots::quick_move_landing(self, env, index)
    }

    fn slot_rules(
        &self,
        env: &Env,
        s: usize,
        stack: &ItemStack,
        own: bool,
        max: u32,
    ) -> (bool, u32) {
        slots::slot_rules(self, env, s, stack, own, max)
    }

    /// Capacity overrides for the backing container slots, refreshed before each server edit.
    pub fn set_container_limits(&mut self, limits: Vec<Option<u32>>) {
        self.touch();
        self.state.container_limits = limits;
    }

    /// `Slot.getMaxStackSize(stack)`.
    fn slot_max(&self, env: &Env, s: usize, stack: &ItemStack) -> u32 {
        slots::slot_max(self, env, s, stack)
    }

    fn vanilla_slot_max(&self, s: usize, stack: &ItemStack) -> u32 {
        slots::vanilla_slot_max(self, s, stack)
    }

    /// `Container.setItem` (a grid change recomputes the result).
    fn put(&mut self, env: &Env, s: usize, stack: Option<ItemStack>) {
        slots::put(self, env, s, stack)
    }

    /// `Slot.setByPlayer(stack)`: the slot's item is the previous one.
    fn set_by_player(&mut self, env: &Env, s: usize, stack: Option<ItemStack>) {
        slots::set_by_player(self, env, s, stack)
    }

    /// `Slot.setByPlayer(stack, previous)`: `ArmorSlot` and the inventory
    /// menu's off-hand slot first call the owner's `onEquipItem`, which acts
    /// only when the item changes (`isSameItemSameComponents`).
    fn set_by_player_from(
        &mut self,
        env: &Env,
        s: usize,
        stack: Option<ItemStack>,
        previous: Option<&ItemStack>,
    ) {
        slots::set_by_player_from(self, env, s, stack, previous)
    }

    /// The `EquipmentSlot` of an `ArmorSlot` or of `InventoryMenu`'s off-hand
    /// slot (the only menu slot over inventory slot 40).
    fn equipment_slot(&self, s: usize) -> Option<&'static str> {
        slots::equipment_slot(self, s)
    }

    /// `Slot.remove`: the container's `removeItem`.
    fn remove(&mut self, env: &Env, s: usize, amount: u32) -> Option<ItemStack> {
        slots::remove(self, env, s, amount)
    }

    /// The anvil menu as it is before a click that may take its result.
    pub fn anvil_undo(&self) -> AnvilUndo {
        stations::anvil_undo(self)
    }

    /// Refuses a take that `anvil_hook` deferred (a cancelled
    /// `AnvilCraftEvent.Pre`): the result goes back in its slot and the
    /// inputs, cost, inventory and cursor are as `undo` held them, so nothing
    /// the click did (cursor, shift-click, swap, drop) is left.
    pub fn anvil_cancel(&mut self, undo: AnvilUndo) {
        stations::anvil_cancel(self, undo)
    }

    /// `AnvilMenu.onTake`: the levels, the material used up, then the input.
    pub fn anvil_take(&mut self, env: &Env) {
        stations::anvil_take(self, env)
    }

    /// `CraftingMenu.slotChangedCraftingGrid`, with `recipe_hint` as its
    /// `recipeHint` (`RecipeManager.getRecipeFor`): after a recipe-book
    /// placement the placed recipe makes the result when it matches the
    /// grid, even where an earlier recipe matches too.
    #[horizon_mod_api_macros::replaceable]
    fn recompute(&mut self, env: &Env) {
        self.touch();
        if self.state.grid_size == 0 {
            return;
        }
        let found = env.recipes.find_hinted(
            env.loop_context,
            crate::crafting::Crafter::player(env.player),
            &self.state.containers[GRID],
            self.state.grid_size,
            self.state.recipe_hint.as_deref(),
            &|id| {
                env.maps
                    .and_then(|maps| maps.state(id))
                    .map(|(_, scale)| scale)
            },
        );
        let result = found.and_then(|(id, stack)| {
            if env.limited_crafting {
                // `RecipeCraftingHolder.setRecipeUsed`: special recipes or known recipes craft.
                let is_special = env.recipes.recipe(id).is_some_and(|r| r.is_special());
                let known = env.known_recipes.is_some_and(|book| book.knows(id));
                if !is_special && !known {
                    return None;
                }
            }
            Some((id.to_owned(), stack))
        });
        let (used, result) = result.unzip();
        self.state.prepared_craft = None;
        self.state.recipe_used = used;
        self.state.containers[RESULT][0] = result;
    }

    /// The recipe a crafting result's take awards and checks against:
    /// `ResultContainer.recipeUsed` while it still matches the grid,
    /// otherwise the grid's first match.
    pub(super) fn result_recipe<'r>(&self, env: &Env<'r>) -> Option<(&'r str, ItemStack)> {
        stations::result_recipe(self, env)
    }

    /// `ResultContainer.recipeUsed`: the recipe the last `recompute` made
    /// the result with.
    pub fn recipe_used(&self) -> Option<&str> {
        self.state.recipe_used.as_deref()
    }

    /// Restore `recipeUsed` a kept menu was serving before it was rebuilt
    /// over an unchanged grid (`load_container` recomputes with no hint):
    /// the result it shows and the recipe its take awards stay the same.
    pub fn restore_recipe_used(&mut self, recipe: Option<String>) {
        self.touch();
        self.state.recipe_used = recipe;
    }

    /// `FurnaceResultSlot.checkTakeAchievements`: `carried.onCraftedBy(player, removeCount)`
    /// (`Stats.ITEM_CRAFTED`), then what `carried` and `removeCount` were, kept for
    /// `ItemSmeltedEvent` when a server caller listens; the count starts again. The caller
    /// awards the furnace's used recipes after the click.
    fn furnace_take(&mut self, env: &Env, carried: &ItemStack) {
        stations::furnace_take(self, env, carried)
    }

    /// A station's take sound, gated by its menu's `lastSoundTime`: once per
    /// tick, so a shift-click that takes many results plays it once.
    fn take_sound(&mut self, sound: &'static str) {
        self.touch();
        if !self.state.sounds.contains(&sound) {
            self.state.sounds.push(sound);
        }
    }

    fn drop_stack(&mut self, stack: &ItemStack) {
        self.touch();
        if stack.count > 0 {
            self.state
                .drops
                .push(crate::item_data::canon_stack(Some(stack)));
            self.state.dropped.push(stack.clone());
        }
    }

    /// `Slot.tryRemove`.
    fn try_remove(
        &mut self,
        env: &Env,
        s: usize,
        amount: u32,
        max_amount: u32,
    ) -> Option<ItemStack> {
        slots::try_remove(self, env, s, amount, max_amount)
    }

    fn allow_modification(&self, env: &Env, s: usize) -> bool {
        self.may_pickup(env, s)
            && match self.slot(s) {
                Some(stack) => self.may_place(env, s, stack),
                None => true,
            }
    }

    fn safe_take(
        &mut self,
        env: &Env,
        s: usize,
        amount: u32,
        max_amount: u32,
    ) -> Option<ItemStack> {
        slots::safe_take(self, env, s, amount, max_amount)
    }

    /// `Slot.safeInsert`: puts up to `amount` of `input` into the slot.
    fn safe_insert(&mut self, env: &Env, s: usize, input: &mut Option<ItemStack>, amount: u32) {
        self.insert_equip_source(env, s, input, amount);
    }

    // ---- Inventory ----

    /// `Inventory.getSlotWithRemainingSpace` (selected slot 0, offhand, rest).
    fn slot_with_space(&self, env: &Env, stack: &ItemStack) -> Option<usize> {
        slots::slot_with_space(self, env, stack)
    }

    /// `Inventory.add(stack)`: the leftover stays in `stack`.
    fn inventory_add(&mut self, env: &Env, stack: &mut ItemStack) -> bool {
        slots::inventory_add(self, env, stack)
    }
}

/// `ItemStack.getMaxStackSize`: the stack's component, else the item's; a removed
/// component (`!minecraft:max_stack_size`) uses vanilla's fallback of one.
/// `context` is the loop context a native mod's `item_stack_max_stack_size` hook
/// runs with; `None` (the server side, or a caller with no menu) keeps vanilla's
/// answer. Every path that merges or fits stacks asks here, so one hook call covers
/// them all.
pub fn item_max_stack(context: Option<&LoopContext>, items: &Items, stack: &ItemStack) -> u32 {
    stack_limit(context, items.get(&stack.item), stack)
}

/// `ItemInstance.getMaxStackSize`: [`item_max_stack`] for a caller that has the item's facts.
pub fn stack_limit(
    context: Option<&LoopContext>,
    info: Option<&crate::items::ItemInfo>,
    stack: &ItemStack,
) -> u32 {
    helpers::stack_limit_impl(context, info, stack)
}

/// Whether a stack can merge in the player's inventory: `ItemStack.isStackable`
/// (`getMaxStackSize > 1 && !isDamaged`), read from the stack's own components,
/// so a patched `minecraft:max_damage`/`minecraft:unbreakable` — not the item's
/// default durability — decides.
fn stackable(context: Option<&LoopContext>, items: &Items, stack: &ItemStack) -> bool {
    item_max_stack(context, items, stack) > 1 && !crate::stations::is_damaged(items, stack)
}

/// `Inventory.getSlotWithRemainingSpace`, preferring selected and offhand slots.
fn slot_with_space(
    inventory: &[Option<ItemStack>],
    selected: usize,
    context: Option<&LoopContext>,
    items: &Items,
    stack: &ItemStack,
) -> Option<usize> {
    [selected, OFFHAND].into_iter().chain(0..36).find(|&i| {
        inventory[i].as_ref().is_some_and(|have| {
            have.same_item_same_components(stack)
                && stackable(context, items, have)
                && have.count < item_max_stack(context, items, have)
        })
    })
}

/// `Inventory.add`; leaves any remainder in `stack`.
pub(crate) fn inventory_add(
    inventory: &mut [Option<ItemStack>],
    selected: usize,
    creative: bool,
    context: Option<&LoopContext>,
    items: &Items,
    stack: &mut ItemStack,
) -> bool {
    helpers::inventory_add_impl(inventory, selected, creative, context, items, stack)
}

/// `EquipmentSlot` of an item as the inventory menu's quick move sees it.
enum Equip {
    Armor(usize),
    Offhand,
    Other,
}

impl Menu {
    fn equip(env: &Env, stack: &ItemStack) -> Equip {
        quick_move::equip(env, stack)
    }

    fn has_item(&self, s: usize) -> bool {
        self.slot(s).is_some()
    }

    /// `AbstractContainerMenu.moveItemStackTo`, with an owned equip source when subscribed.
    fn move_to(
        &mut self,
        env: &Env,
        stack: &mut ItemStack,
        start: usize,
        end: usize,
        backwards: bool,
    ) -> bool {
        quick_move::move_to(self, env, stack, start, end, backwards)
    }

    /// `quickMoveStack` of the menu's kind; the moved stack's original copy
    /// (None when nothing moved).
    fn quick_move(&mut self, env: &Env, index: usize) -> Option<ItemStack> {
        quick_move::quick_move(self, env, index, false)
    }

    fn quick_move_stack(&mut self, env: &Env, index: usize, stack: ItemStack) -> Option<ItemStack> {
        quick_move::quick_move_stack(self, env, index, stack, false)
    }
}

/// `MerchantMenu` and `MerchantContainer` over the menu's `merchant` session.
impl Menu {
    /// `MerchantContainer.updateSellItem`.
    pub fn merchant_update(&mut self, env: &Env) {
        merchant::merchant_update(self, env)
    }
    /// `MerchantResultSlot.checkTakeAchievements`: award the tallied count, then reset it.
    fn merchant_check_take_achievements(&mut self, stack: &ItemStack) {
        merchant::merchant_check_take_achievements(self, stack)
    }

    /// `MerchantResultSlot.onTake`: the payment is taken and the merchant
    /// told (`notifyTrade`).
    fn merchant_take(&mut self, env: &Env) {
        merchant::merchant_take(self, env)
    }
    /// `MerchantMenu.tryMoveItems` (the select trade packet, with the
    /// selection hint set first).
    pub fn merchant_select(&mut self, env: &Env, index: usize) {
        merchant::merchant_select(self, env, index)
    }
    /// `MerchantMenu.moveFromInventoryToPaymentSlot`.
    fn merchant_fill(&mut self, env: &Env, payment: usize, cost: &crate::merchant::ItemCost) {
        merchant::merchant_fill(self, env, payment, cost)
    }
    /// `MerchantMenu.removed` for a living player: the payment goes back to
    /// the inventory (`placeItemBackInInventory`), or is dropped.
    pub fn merchant_close(&mut self, env: &Env) {
        merchant::merchant_close(self, env)
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod storage_tests;
