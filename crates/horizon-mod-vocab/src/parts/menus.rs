use super::*;

// no wire: frozen registration storage; each boundary value has its own Wire derive.
#[derive(Clone)]
pub(crate) struct MenuBookDeclaration {
    pub(crate) owner: &'static str,
    pub(crate) book: crate::RecipeBookTypeKey,
    pub(crate) recipe_type: String,
    pub(crate) layout: crate::RecipeBookLayout,
    pub(crate) screen: crate::Screen,
}

/// A server-side survival inventory slot supplied by a native mod (`MenusRegistrar::inventory_slot`).
///
/// The type stays visible across targets; registration is native-only (`#[cfg(not(target_arch = "wasm32"))]`),
/// and backing `PlaceProvider` mutations must be journaled in `Transaction` to support rollback/retry.
pub trait InventorySlot: Send + Sync + 'static {
    /// Returns the registered `PlaceProvider` name and per-player key for `player`, or `None` when
    /// unavailable (hiding the slot). Called during server ticks/syncs, so keep resolution cheap
    /// and player-scoped rather than using a fixed shared key. Change the key whenever its
    /// physical storage changes unless `provenance_place` exposes that change.
    fn place(
        &self,
        host: &mut dyn crate::ServerHost,
        player: crate::PlayerRef,
    ) -> Option<(&'static str, u64)>;
    /// The concrete player-inventory or block-entity place holding this slot's stack.
    /// When provenance tracking is active, clicks are refused unless this resolves to the same
    /// stack as `place`. The block must be in the player's current level; other places are not
    /// yet supported, and combined chests are refused. Return `None` if the storage has no
    /// such concrete place.
    fn provenance_place(
        &self,
        _host: &mut dyn crate::ServerHost,
        _player: crate::PlayerRef,
    ) -> Option<crate::ItemPlace> {
        None
    }
    /// Whether `stack` may be placed into this slot (`count` is `1` for right-click single-item
    /// placement, or the full cursor count for left-click placement/merge/swap).
    fn may_place(
        &self,
        host: &dyn crate::Host,
        player: crate::PlayerRef,
        stack: &crate::ItemStack,
    ) -> bool;
}

// no wire: native-only registration definition carrying an Arc<dyn InventorySlot> callback.
/// Presentation and behavior of a mod's inventory slot. Position is relative to the inventory origin.
#[non_exhaustive]
#[derive(Clone)]
pub struct InventorySlotDefinition {
    /// Coordinates in GUI pixels relative to the inventory origin.
    pub position: [i16; 2],
    /// Namespaced GUI sprite shown when the slot is empty.
    pub empty_sprite: Option<String>,
    /// Resolves storage and checks the insertion rule for each player.
    pub behavior: Arc<dyn InventorySlot>,
}

impl InventorySlotDefinition {
    /// Create an inventory slot definition at `[0, 0]` with no empty-slot sprite.
    pub fn new(behavior: Arc<dyn InventorySlot>) -> Self {
        Self {
            position: [0, 0],
            empty_sprite: None,
            behavior,
        }
    }

    /// Set the GUI pixel position relative to the inventory origin.
    pub fn with_position(mut self, position: [i16; 2]) -> Self {
        self.position = position;
        self
    }

    /// Set the namespaced GUI sprite shown when the slot is empty.
    pub fn with_empty_sprite(mut self, empty_sprite: impl Into<String>) -> Self {
        self.empty_sprite = Some(empty_sprite.into());
        self
    }
}

// no wire: registration contains native behavior and the owning mod index.
#[derive(Clone)]
pub(crate) struct InventorySlotPart {
    pub(crate) id: String,
    pub(crate) mod_index: usize,
    pub(crate) definition: InventorySlotDefinition,
}

// hidden: game-internal reader of registered inventory slots, placed beside Parts.
/// Installed, enabled slot definitions in registration order, for the game.
#[doc(hidden)]
pub fn installed_inventory_slots() -> Vec<(String, InventorySlotDefinition)> {
    installed().map_or_else(Vec::new, |parts| {
        parts
            .keys
            .inventory_slots
            .iter()
            .filter(|slot| crate::mod_index_on(slot.mod_index))
            .map(|slot| (slot.id.clone(), slot.definition.clone()))
            .collect()
    })
}

impl HookParts {
    pub(crate) fn menu<'k>(
        &self,
        id: impl FnOnce() -> Option<&'k str>,
    ) -> &[Attached<dyn MenuPart>] {
        attached(&self.menus, id)
    }
}

/// Whether the Parts attached to the menu type `menu` subscribe to `hook`; the game
/// asks once when a menu opens, so a menu with none skips the hook while it is open.
pub fn menu_listens(hook: HookId, menu: &str) -> bool {
    if crate::runtime::patched(hook) {
        return true;
    }
    if !has_part_hook(hook) {
        return false;
    }
    parts(hook, "menu routing")
        .for_hook(hook)
        .is_some_and(|table| !table.menu(|| Some(menu)).is_empty())
}

impl dyn Registrar + '_ {
    /// Attach `part` to the mod menu type `menu`.
    pub fn menu_part<P: MenuPart>(&mut self, menu: &str, part: P) {
        self.attach_menu_part(menu, type_name::<P>(), Arc::new(part));
    }
}

/// Registrar operations for menus.
pub trait MenusRegistrar {
    /// Not on wasm: register an inventory slot under an ID owned by this mod.
    #[cfg(not(target_arch = "wasm32"))]
    fn inventory_slot(&mut self, id: &str, slot: InventorySlotDefinition) -> Result<(), String>;

    /// Declare this menu's book, authoritative recipe type and destination roles.
    /// The menu remains content-owned; loading checks these roles against its
    /// actual container slots and crafting declaration. `screen` is the existing
    /// typed screen value, frozen here: mapped slots need finite coordinates and
    /// its book must equal `book`. This screen owns client geometry and server
    /// hidden-slot policy; these menus do not call the dynamic screen hook.
    /// This does not turn display candidates into ingredient predicates.
    /// Invalid ownership, unknown books, duplicate menus or malformed screen
    /// geometry refuse installation, even when the caller ignores the error.
    fn menu_recipe_book(
        &mut self,
        menu: &str,
        book: &crate::RecipeBookTypeKey,
        recipe_type: &str,
        layout: crate::RecipeBookLayout,
        screen: crate::Screen,
    ) -> Result<(), String>;
    /// Attach `part`, of kind `kind`, to the mod menu type `menu`.
    fn attach_menu_part(&mut self, menu: &str, kind: &'static str, part: Arc<dyn MenuPart>);
}
