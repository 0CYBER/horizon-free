//! Moved here from the game so mods can name it.
#[allow(unused_imports)]
use crate::*;
/// One click on the local player's open menu, submitted with `MenuRef::click`.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum MenuClick {
    /// Pick up, place or drop the carried stack; `None` means outside.
    Pickup {
        slot: Option<usize>,
        button: MouseButton,
    },
    /// Shift-click a menu-order slot into the opposite inventory.
    QuickMove { slot: usize },
    /// Exchange a menu-order slot with a hotbar slot or the offhand.
    Swap { slot: usize, with: SwapWith },
    /// Clone a menu-order slot in creative mode.
    Clone { slot: usize },
    /// Drop one item or the whole stack from a menu-order slot.
    Throw { slot: usize, whole_stack: bool },
    /// Distribute the carried stack across menu-order slots as one complete gesture.
    Drag { kind: DragKind, slots: Vec<usize> },
    /// Collect matching stacks into the carried stack.
    PickupAll { slot: usize },
}

/// Why `MenuRef::middle_click` sent nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MenuMiddleClickError {
    /// The host is not a client connected to a world.
    NotClient,
    /// The menu is closed or stale, or it is not shown: only the inventory menu takes
    /// clicks while playing.
    NotOpen,
    /// A spectator clicks nothing.
    Spectator,
    /// The creative inventory screen's clicks don't go to the server as menu clicks.
    CreativeScreen,
    /// The menu has no such slot, or it is a mod's extra inventory slot.
    NoSuchSlot,
}

impl crate::NoBackend for MenuMiddleClickError {
    /// No game: no client world.
    fn no_backend() -> Self {
        Self::NotClient
    }
}

/// The mouse button used to pick up or place a stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: the two vanilla pickup buttons
#[derive(horizon_mod_api_macros::Wire)]
pub enum MouseButton {
    Left,
    Right,
}

/// The inventory location exchanged with a menu slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: vanilla swaps target the hotbar or the offhand
#[derive(horizon_mod_api_macros::Wire)]
pub enum SwapWith {
    /// A hotbar index in 0..=8; other indices refuse the entire batch.
    Hotbar(u8),
    Offhand,
}

/// Whether `open_menu` or `PlayerRef::open_mod_menu` first sends the client a close for the menu
/// it replaces, as a Java `MenuProvider` chooses (`shouldTriggerClientSideContainerClosingOnOpen`).
/// Either way the old menu closes on the server, its cursor stack going back to the player's
/// inventory and `player_container_close` firing once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: vanilla's choice is a boolean
#[derive(horizon_mod_api_macros::Wire)]
pub enum MenuReplace {
    /// `ServerPlayer.closeContainer`, vanilla's default: the client closes the old screen first,
    /// which centres the mouse again.
    CloseFirst,
    /// `ServerPlayer.doCloseContainer`: the new screen takes the old one's place, title and rows
    /// included, and the mouse stays where it is.
    InPlace,
}

/// How a complete drag distributes the carried stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: vanilla has split, one-per-slot and creative-fill drags
#[derive(horizon_mod_api_macros::Wire)]
pub enum DragKind {
    Split,
    One,
    /// Fill each slot in creative mode only.
    Clone,
}

/// Identity and location of a player pressing a mod container button.
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct MenuButtonContext {
    pub player: u128,
    pub player_entity_id: i32,
    pub pos: [i32; 3],
    pub id: i32,
}
/// Identity and optional location of a player pressing a mod menu button.
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct MenuButtonClickContext {
    pub player: u128,
    pub player_entity_id: i32,
    pub pos: Option<[i32; 3]>,
    pub id: i32,
}
impl MenuButtonClickContext {
    /// Record the pressing player, optional menu location and button id.
    pub fn new(player: u128, player_entity_id: i32, pos: Option<[i32; 3]>, id: i32) -> Self {
        Self {
            player,
            player_entity_id,
            pos,
            id,
        }
    }
}
/// The logical side on which a menu click runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum LogicalSide {
    Client,
    Server,
}
/// Operations on the clicked slot, including its placement and take rules.
pub trait SlotView {
    /// The phase of the pickup click that lent this slot.
    fn stacking_direction(&self) -> StackedOnOtherDirection;
    fn item(&self) -> Option<ItemStack>;
    /// Test placement without imposing resident stack count or damage maxima.
    /// Unknown item identities or unrepresentable component payloads still refuse.
    fn may_place(&self, stack: &ItemStack) -> bool;
    fn may_pickup(&self) -> bool;
    fn allow_modification(&self) -> bool;
    /// Replace the slot's stack directly (`Slot.set`), without running take side effects
    /// such as crafting ingredient consumption or merchant trade accounting. Handing
    /// out a new filled map with `minecraft:map_post_processing` finishes the map
    /// on the server. Crafting, cartography and declared mod results keep the
    /// directive as a preview until taken. Setting a pending map on any other
    /// output rejects the listener's slot and cursor edits together.
    fn set(&mut self, stack: Option<ItemStack>);
    /// Insert up to `count` under this slot's rules. Only the part accepted can
    /// finish a crafted map. The remainder keeps its original map and directive.
    fn safe_insert(&mut self, stack: Option<ItemStack>, count: u32) -> Option<ItemStack>;
    fn safe_take(&mut self, count: u32, max: u32) -> Option<ItemStack>;
}
// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// Access to the carried stack, as `createCarriedSlotAccess`.
// exhaustive: the game builds it with a literal; mods only read it
pub struct CarriedAccess<'a>(#[doc(hidden)] pub &'a mut Option<ItemStack>);
impl CarriedAccess<'_> {
    pub fn get(&self) -> Option<&ItemStack> {
        self.0.as_ref()
    }
    /// Replace the carried stack. On an accepted click the server processes a new
    /// filled map's `minecraft:map_post_processing` (`scale` or `lock`) and credits
    /// its crafted count. Moving an already finished map does neither. A rejected
    /// click commits neither the map nor the statistic.
    pub fn set(&mut self, stack: Option<ItemStack>) {
        *self.0 = stack;
    }
}
/// Which phase of menu click-stacking dispatch is running (`tryItemClickBehaviourOverride`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
// exhaustive: the three vanilla click-stacking phases
pub enum StackedOnOtherDirection {
    /// The global `Hooks::item_stacked_on_other` event, before either item override.
    #[default]
    Event,
    /// The carried item's `ItemPart::item_stacked_on_other` (`Item.overrideStackedOnOther`).
    CarriedOnOther,
    /// The clicked slot item's `ItemPart::item_stacked_on_other` (`Item.overrideOtherStackedOnMe`).
    OtherStackedOnMe,
}
// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// A pickup click's slot and cursor, including empty stacks.
// exhaustive: the game builds it with a literal; mods only read it
pub struct StackedOnOther<'a> {
    pub player: Option<u128>,
    pub player_entity_id: Option<i32>,
    pub slot: usize,
    pub container: usize,
    pub container_slot: usize,
    pub primary: bool,
    pub carried: CarriedAccess<'a>,
    pub clicked: &'a mut dyn SlotView,
    pub cancellation_result: bool,
}
impl StackedOnOther<'_> {
    /// Read the phase through the borrowed slot, keeping the global event's wire layout unchanged.
    pub fn direction(&self) -> StackedOnOtherDirection {
        self.clicked.stacking_direction()
    }
}
/// What `AnvilUpdateEvent` asks about once `createResult` made vanilla's
/// result with a left input, and what the mods may change: the `output`,
/// its level `cost` and `material_cost`, the units of `right` used (0 or
/// more than it holds: all of it), each starting at vanilla's.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct AnvilUpdate {
    pub left: ItemStack,
    pub right: Option<ItemStack>,
    /// The rename box's text, `None` when the client sent none.
    pub name: Option<String>,
    /// Vanilla's result for these inputs (`getVanillaResult`), whatever
    /// the mods set.
    pub vanilla: AnvilVanilla,
    pub output: Option<ItemStack>,
    /// Signed level cost, preserved as set by `AnvilUpdateEvent.setXpCost`.
    /// A negative cost prevents taking the result (as does zero), not a level refund.
    pub xp_cost: i32,
    pub material_cost: i32,
}
/// `AnvilUpdateEvent.VanillaResult`: the output, level cost and material
/// cost `createResult` made.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct AnvilVanilla {
    pub output: Option<ItemStack>,
    pub xp_cost: i32,
    pub material_cost: i32,
}
impl AnvilUpdate {
    /// The question about `vanilla`, the result `createResult` made from
    /// these inputs and name: the output, level cost and material cost
    /// start at its own.
    pub fn new(
        left: ItemStack,
        right: Option<ItemStack>,
        name: Option<String>,
        vanilla: &crate::item::stations::AnvilResult,
    ) -> Self {
        let vanilla = AnvilVanilla {
            output: vanilla.result.clone(),
            xp_cost: vanilla.cost,
            material_cost: i32::try_from(vanilla.repair_item_count_cost).unwrap_or(i32::MAX),
        };
        Self {
            left,
            right,
            name,
            output: vanilla.output.clone(),
            xp_cost: vanilla.xp_cost,
            material_cost: vanilla.material_cost,
            vanilla,
        }
    }

    /// The mods' answer, in place of `result`: a cancel leaves no result at
    /// cost 0; otherwise their output, signed level cost and nonnegative
    /// material cost. A changed output is no longer only a rename.
    pub fn answer(self, cancel: bool, result: &mut crate::item::stations::AnvilResult) {
        if cancel {
            *result = crate::item::stations::AnvilResult::default();
            return;
        }
        result.only_renaming &= self.output == self.vanilla.output;
        result.cost = self.xp_cost;
        result.repair_item_count_cost = self.material_cost.max(0) as u32;
        result.result = self.output;
    }
}
/// Inputs and baseline result for [`PlayerRef::anvil_update`](crate::PlayerRef::anvil_update),
/// mirroring what the vanilla anvil menu supplies to `anvil_update` listeners
/// (`CommonHooks.onAnvilUpdate`).
#[derive(Clone, Debug, PartialEq)]
// exhaustive: mods build this literal to call `PlayerRef::anvil_update`
#[derive(horizon_mod_api_macros::Wire)]
pub struct AnvilUpdateInputs {
    /// Left anvil input slot.
    pub left: ItemStack,
    /// Optional right anvil input slot (`None` for a rename).
    pub right: Option<ItemStack>,
    /// The rename box's text (`None` when none was sent).
    pub name: Option<String>,
    /// Baseline output stack before listeners run.
    pub output: Option<ItemStack>,
    /// Baseline level cost before listeners run.
    pub xp_cost: i32,
    /// Baseline material cost (units of `right` consumed) before listeners run.
    pub material_cost: i32,
}
impl AnvilUpdateInputs {
    /// Builds an inputs record from the anvil slots, rename text and baseline result.
    pub fn new(
        left: ItemStack,
        right: Option<ItemStack>,
        name: Option<String>,
        output: Option<ItemStack>,
        xp_cost: i32,
        material_cost: i32,
    ) -> Self {
        Self {
            left,
            right,
            name,
            output,
            xp_cost,
            material_cost,
        }
    }
}
/// Edits left by `anvil_update` listeners after
/// [`PlayerRef::anvil_update`](crate::PlayerRef::anvil_update) ran without cancellation.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct AnvilUpdateEdits {
    /// Resulting output stack, or `None` for no output.
    pub output: Option<ItemStack>,
    /// Signed level cost preserved from the listeners; zero or less prevents taking the output.
    pub xp_cost: i32,
    /// Material units of `right` consumed; negative values clamp to zero when applied.
    pub material_cost: i32,
}
impl AnvilUpdateEdits {
    /// Builds an edits record from the resulting output and costs.
    pub fn new(output: Option<ItemStack>, xp_cost: i32, material_cost: i32) -> Self {
        Self {
            output,
            xp_cost,
            material_cost,
        }
    }
}
/// What `GrindstoneEvent.OnPlaceItem` asks about once the inputs changed,
/// and what the mods may set: an `output` (none until a mod sets one) and,
/// with it, `xp` (-1 for vanilla's experience). `vanilla_output` is the
/// vanilla's result, to read; set `output` to replace it.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct GrindstonePlace {
    pub top: Option<ItemStack>,
    pub bottom: Option<ItemStack>,
    pub vanilla_output: Option<ItemStack>,
    pub output: Option<ItemStack>,
    pub xp: i32,
}
/// A grindstone result taken, as `GrindstoneEvent.OnTakeItem` reports it:
/// the inputs, the experience (-1 for vanilla's, or what OnPlaceItem set)
/// and what the inputs hold afterwards (empty, as vanilla's).
#[derive(Clone, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct GrindstoneTake {
    pub top: Option<ItemStack>,
    pub bottom: Option<ItemStack>,
    pub xp: i32,
    pub new_top: Option<ItemStack>,
    pub new_bottom: Option<ItemStack>,
}
/// An anvil craft as `AnvilCraftEvent` reports it: the inputs, the result
/// taken, and the menu's experience level cost (`xp_cost`), captured before
/// the take changes anything and shared identically by `anvil_craft_pre` and
/// `anvil_craft_post`.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct AnvilCraft {
    pub left: Option<ItemStack>,
    pub right: Option<ItemStack>,
    pub output: ItemStack,
    /// The anvil menu's experience level cost (`AnvilMenu.getCost()`) captured
    /// before the take clears it.
    #[wire(since = 3, absent = 0)]
    pub xp_cost: i32,
}

/// One of a menu's own (non-player) containers: the key a `menu_slot_rules` ask names its slot's
/// container by (`event.container`, with `event.slot` indexing inside it) and
/// [`MenuSlotContext::slot`] reads by. A plain menu has `Main` only; a mod menu type with a
/// crafting grid keeps its grid slots in `Grid` and its crafted result in `Result` (slot 0);
/// a slot of the player's inventory is `Player`'s.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MenuContainer {
    /// The menu's own slots (a chest's, a machine's).
    #[default]
    Main,
    /// A crafting grid's slots, row by row.
    Grid,
    /// A crafting grid's result slot.
    Result,
    /// The player's inventory, which an ask can be about but the context does not copy
    /// ([`MenuSlotContext::slot`] reads nothing there).
    Player,
}
/// Who and where a `menu_slot_rules` ask is about: the menu's player, its block entity and
/// its own containers' slots. The game fills it the same way on the server and on the client's
/// prediction, once per click plan; mods read it.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct MenuSlotContext {
    /// The UUID of the player whose menu it is; None where no player is known.
    pub player: Option<u128>,
    /// The block entity the menu belongs to; None when the menu is not a block's
    /// (opened by a mod with no block, a vehicle's, the player's own inventory).
    pub pos: Option<[i32; 3]>,
    /// The menu's own containers' slots as they stand when the click plans, read only (not
    /// the player's inventory): one entry per [`MenuContainer`] in its order (`Main`, `Grid`,
    /// `Result`), each in that container's slot order. Read one with [`Self::slot`].
    pub slots: Vec<Vec<Option<ItemStack>>>,
}
impl MenuSlotContext {
    /// A context of `player`, the block entity at `pos` and the containers' `slots`, one entry
    /// per [`MenuContainer`] in its order.
    pub fn new(
        player: Option<u128>,
        pos: Option<[i32; 3]>,
        slots: Vec<Vec<Option<ItemStack>>>,
    ) -> Self {
        Self { player, pos, slots }
    }
    /// What slot `index` of `container` holds, keyed as the ask names its own slot; None when
    /// it is empty or the menu has no such slot.
    pub fn slot(&self, container: MenuContainer, index: usize) -> Option<&ItemStack> {
        self.slots.get(container as usize)?.get(index)?.as_ref()
    }
}

/// One non-result input slot whose stack changed in a backed blockless mod menu, reported in a
/// batched [`MenuPart::menu_slot_changed`](crate::MenuPart::menu_slot_changed) call.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct MenuSlotChange {
    /// The menu container slot index that changed.
    pub slot: usize,
    /// The stack in the slot before the change, or `None` if it was empty.
    pub before: Option<ItemStack>,
    /// The stack in the slot after the change, or `None` if it is now empty.
    pub after: Option<ItemStack>,
}

impl MenuSlotChange {
    /// Creates a slot-change record for `slot` from `before` to `after`.
    pub fn new(slot: usize, before: Option<ItemStack>, after: Option<ItemStack>) -> Self {
        Self {
            slot,
            before,
            after,
        }
    }
}

/// One slot write requested by a [`MenuPart::menu_slot_changed`](crate::MenuPart::menu_slot_changed)
/// listener to update a backed menu slot (for example, computing or clearing a take-only result
/// slot).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct MenuSlotWrite {
    /// The menu container slot index to write.
    pub slot: usize,
    /// The stack to place in the slot, or `None` to clear it. A declared
    /// result holds a pending filled map as a preview. `menu_slot_take`
    /// reports the finished map, with distinct map IDs reported separately.
    pub stack: Option<ItemStack>,
}

impl MenuSlotWrite {
    /// Creates a write setting `slot` to `stack` (or clearing it when `None`).
    pub fn new(slot: usize, stack: Option<ItemStack>) -> Self {
        Self { slot, stack }
    }
}
