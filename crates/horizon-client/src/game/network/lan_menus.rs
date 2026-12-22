//! The menus a LAN guest has open that the game runs for them, kept outside the guest's
//! `GuestPlay`. A guest's turn (`as_guest`) lifts the whole `GuestPlay` out of the host while it
//! runs, so a menu owner kept there is out of reach of anything that runs inside the turn: another
//! nested turn, a hook, an action that needs to find the menu to admit or undo. These owners stay
//! in the host, by connection, for as long as the guest is here.
use super::{
    lan::LanHost, lan_crafting::GuestCrafting, lan_stations::GuestStation,
    transactions::decision::MenuOwner,
};

/// One guest's menu owners: the inventory menu, the crafting table and the furnace or brewing
/// stand (`GuestCrafting`), and the workstation. Each owner counts every access, so an action can
/// tell that its menu was touched.
#[derive(Default)]
pub(in crate::game) struct GuestMenus {
    /// The inventory menu, the crafting table and the machine menu.
    pub(in crate::game) crafting: GuestCrafting,
    /// The workstation menu the guest has open (game/network/lan_stations.rs).
    pub(in crate::game) station: MenuOwner<Option<GuestStation>>,
    /// The successful open already announced to mods, retained through a loan of `GuestPlay`.
    pub(in crate::game) menu_heard: Option<super::native_menus::HeardMenu>,
    /// Menu and block entity generations that own a `startOpen`. Taken before
    /// `stopOpen` so neither a nested close nor a replacement can consume it.
    pub(in crate::game) opener: Option<(u64, Option<u64>)>,
    /// A blockless ender chest requested by the acting player. The turn returns their
    /// inventory, cursor and old menu owners before the new screen is sent.
    pub(in crate::game) ender_request: Option<super::native_player_ender_chest::EnderRequest>,
    /// The storage a mod backed its open menu's slots with (`player_back_mod_menu_slots`);
    /// None for every menu no mod backed.
    pub(in crate::game) slot_places: Option<super::native_menu_places::MenuSlotPlaces>,
    /// The crafting table or workstation a mod opened with no block
    /// (game/modding/native_stations.rs); None for every other menu.
    pub(in crate::game) portable: Option<super::native_stations::PortableStation>,
    /// Last `horizon:menu_extra` inventory mod-slot snapshot sent to this guest.
    pub(in crate::game) inventory_extra_slots:
        Option<Vec<horizon_protocol::menu_extra_inventory::Slot>>,
    /// Bindings in the last advertised snapshot and its generation.
    pub(in crate::game) inventory_extra_bindings:
        Option<Vec<(String, &'static str, u64, Option<mod_api::ItemPlace>)>>,
    pub(in crate::game) inventory_extra_generation: i64,
    /// The guest's crafting table or workstation is asking the mods, while a mod opens one with
    /// no block or it takes a click: those hooks (`prepare_item_craft`...) can't open another,
    /// which would take this one's place and lose its inputs.
    pub(in crate::game) station_busy: bool,
}

impl GuestMenus {
    pub(super) fn quick_craft_slots(&self, window: i32) -> &[usize] {
        if window == 0 {
            return self
                .crafting
                .inventory
                .as_deref()
                .map_or(&[], |menu| menu.quick_craft_slots());
        }
        if let Some((_, menu)) = self.crafting.machine.as_ref().filter(|m| m.0 == window) {
            return menu.quick_craft_slots();
        }
        if let Some((_, _, menu, _)) = self.crafting.table.as_ref().filter(|m| m.0 == window) {
            return menu.quick_craft_slots();
        }
        self.station
            .as_ref()
            .filter(|m| m.window == window)
            .map_or(&[], |station| station.menu.quick_craft_slots())
    }

    pub(super) fn reset_quick_craft(&mut self, window: i32) {
        if window == 0 {
            if let Some(menu) = self.crafting.inventory.as_mut() {
                menu.reset_quick_craft();
            }
        } else if self
            .crafting
            .machine
            .as_ref()
            .is_some_and(|m| m.0 == window)
        {
            self.crafting
                .machine
                .as_mut()
                .unwrap()
                .1
                .reset_quick_craft();
        } else if self.crafting.table.as_ref().is_some_and(|m| m.0 == window) {
            self.crafting.table.as_mut().unwrap().2.reset_quick_craft();
        } else if self.station.as_ref().is_some_and(|m| m.window == window) {
            self.station.as_mut().unwrap().menu.reset_quick_craft();
        }
    }
}

impl LanHost {
    /// Forget `conn`'s menu owners: the guest left or was removed, so nothing can name them again.
    pub(in crate::game) fn forget_menus(&mut self, conn: u32) -> Option<GuestMenus> {
        self.menus.remove(&conn)
    }
}
