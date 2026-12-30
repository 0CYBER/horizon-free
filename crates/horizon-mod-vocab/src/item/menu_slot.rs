//! A player's open menu's slots as item places (arismoko/horizon#41 §7), a fork addition beside
//! NeoForge 26.3's `ItemAccess.forPlayerSlot`. A slot is the storage it shows, so a write through
//! [`ItemPlace::MenuSlot`] is a write to that storage, journaled once, through its own handler,
//! under the slot's own rules.
use crate::{EntityRef, ItemPlace, LevelRef, MenuRef, MenuSlotPlace};

/// What a menu slot shows: where [`MenuRef::slot_backing`] says its stack lives.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum MenuSlotBacking {
    /// Index `.0` of the menu's player's [`ENTITY_ITEMS`](crate::ENTITY_ITEMS): the inventory
    /// 0..36, the armour 36..40 from feet to head, the off hand 40.
    Player(usize),
    /// Slot `slot` of the block entity at `pos`: the same `(level, pos, slot)` identity as
    /// [`StorageSlot`](crate::StorageSlot). `slot` is not always the index in the
    /// [`ITEMS`](crate::ITEMS) handler at `pos`: a double chest's handler covers both halves
    /// (54 slots) from either position. Write the menu slot through
    /// [`ItemPlace::MenuSlot`](crate::ItemPlace::MenuSlot), or find the handler index whose
    /// [`backing`](crate::ResourceHandler::backing) is this identity.
    BlockEntity {
        /// The level the block entity is in.
        level: LevelRef,
        /// The block entity's position.
        pos: [i32; 3],
        /// The slot's index in the block entity's own storage.
        slot: usize,
    },
    /// Slot `slot` of `entity`'s [`ENTITY_ITEMS`](crate::ENTITY_ITEMS): a chest minecart's, a
    /// chest boat's or a chested mount's.
    Entity {
        /// The entity holding the inventory.
        entity: EntityRef,
        /// The slot's index in the handler.
        slot: usize,
    },
    /// Slot `.0` of the player's ender chest.
    Ender(usize),
    /// Slot `.0` of the player's inventory crafting grid, 0..4.
    CraftGrid(usize),
    /// The inventory crafting grid's result, which nothing writes: a craft is a click.
    CraftResult,
    /// Slot `.0` of a mod's chest menu (`open_menu`).
    Native(usize),
    /// A container slot of a mod menu type opened with no block, backed by storage that is not a
    /// block entity ([`PlayerRef::back_mod_menu_slots`](crate::PlayerRef::back_mod_menu_slots)):
    /// a held item's contents or an entity's item handler. Only such a slot has this backing.
    Place(MenuSlotPlace),
}

impl MenuRef {
    /// The stack on this menu's cursor, as a place (`ItemAccess.forPlayerCursor`): nothing once
    /// the menu is gone.
    pub fn cursor(self) -> ItemPlace {
        ItemPlace::PlayerCursor { menu: self }
    }
}

/// A slot's role in the client's layout, not its server backing or acceptance rules.
/// Player indices are hotbar 0..=8, main 9..=35, armour 36..=39 (feet to head),
/// and off hand 40. Equipment belongs to the open container, never the player.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum MenuSlotKind {
    /// The player inventory index, independent of menu order.
    Player(u32),
    /// Storage declared by the layout, including linked storage.
    Storage,
    /// A crafting input grid.
    CraftingGrid,
    /// An output slot.
    Result,
    /// Equipment of the open container, such as a horse saddle.
    Equipment,
    /// A role the client layout cannot classify.
    #[default]
    Other,
    /// A machine feed slot, including fuel and brewing stand slots, or a content
    /// menu slot declared in `inputs`.
    #[wire(since = 3, absent = Self::Other)]
    Input,
}
