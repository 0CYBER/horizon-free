//! A server player's ender chest (`Player.getEnderChestInventory`) by slot, for mods that copy
//! or edit it whole: player data sync, `/endersee`.
use super::{Game, commands::items::Slot, native_server::PlayerRead};
use horizon_client::{items::ItemStack, lan::menu::Slots};
use mod_api::{MenuReplace, PlayerDataRefusal, PlayerRef};

const MENU: &str = "minecraft:generic_9x3";

/// A request cannot replace itself from a veto, close or open listener.
pub(in crate::game) enum EnderRequest {
    Busy,
    Accepted(PlayerRef),
}

/// `PlayerEnderChestContainer`'s size.
const SLOTS: usize = 27;

fn numbered(items: &[Option<ItemStack>]) -> Vec<(u32, ItemStack)> {
    items
        .iter()
        .take(SLOTS)
        .enumerate()
        .filter_map(|(i, s)| Some((i as u32, s.clone().filter(|s| s.count > 0)?)))
        .collect()
}

impl Game<'_> {
    fn ender_viewer(&self, player: PlayerRef) -> Option<u32> {
        let guest = self.online_player_record(player)?;
        // set_health can kill or revive the actor before leave_guest commits the body.
        let health = if self.lan_acting == Some(guest.conn) {
            self.player.as_ref()?.health.health()
        } else {
            guest.health
        };
        (health > 0.0 && !guest.dead && !guest.disconnect_pending && guest.placed_in(self.dim.id()))
            .then_some(guest.conn)
    }

    /// Ask while the player is in place, but open only after `leave_guest` has returned
    /// everything to their record. In particular a use may still change the held item,
    /// and the previous menu's `removed` must not return its cursor to the outer player.
    pub(super) fn player_open_ender_chest(&mut self, player: PlayerRef) -> bool {
        let Some(conn) = self.ender_viewer(player) else {
            return false;
        };
        let mut accepted = false;
        self.native_as_player_handle(player, |game| {
            let Some(host) = game.lan.as_mut() else {
                return;
            };
            let menus = host.menus.entry(conn).or_default();
            if menus.station_busy || menus.ender_request.is_some() {
                return;
            }
            menus.ender_request = Some(EnderRequest::Busy);
            accepted = game.guest_may_open(conn, MENU, None, true)
                && game.ender_viewer(player) == Some(conn);
            if let Some(menus) = game.lan.as_mut().and_then(|host| host.menus.get_mut(&conn)) {
                menus.ender_request = accepted.then_some(EnderRequest::Accepted(player));
            }
        });
        accepted
    }

    pub(in crate::game) fn finish_ender_request(&mut self, conn: u32) {
        let Some(menus) = self.lan.as_mut().and_then(|host| host.menus.get_mut(&conn)) else {
            return;
        };
        let Some(EnderRequest::Accepted(player)) = menus.ender_request else {
            return;
        };
        menus.ender_request = Some(EnderRequest::Busy);
        if self.ender_viewer(player) == Some(conn) {
            self.open_player_window(conn, MenuReplace::CloseFirst, |host| {
                // The old menu's close hook also runs before the first packet.
                let guest = host.hub.guest(conn).filter(|g| !g.dead && g.health > 0.0)?;
                let items = guest.ender_items.clone();
                host.hub.open_menu_window(
                    conn,
                    MENU,
                    None,
                    horizon_protocol::text::translatable("container.enderchest", &[]),
                    None,
                    Slots::Ender,
                    items,
                    None,
                )
            });
        }
        if let Some(menus) = self.lan.as_mut().and_then(|host| host.menus.get_mut(&conn)) {
            menus.ender_request = None;
        }
    }

    /// `PlayerEnderChestContainer.getItem` for every slot that holds a stack mods can be handed
    /// (`native_player_inventory::convertible_stacks`).
    pub(super) fn player_ender_chest(&self, player: PlayerRef) -> Option<Vec<(u32, ItemStack)>> {
        if self.remote.is_some() {
            return None;
        }
        let slots = match self.player_handle_read(player)? {
            // An open ender chest menu holds the live copy until it closes. A
            // replaced block entity is not that copy: its items belong to the
            // replacement, so the player's own inventory stands.
            PlayerRead::Acting { .. } => match self.ender_open {
                Some((key, expected))
                    if expected.is_none_or(|generation| {
                        self.world.block_entities.generation(&key) == Some(generation)
                    }) =>
                {
                    match self.world.block_entities.get(&key) {
                        Some(horizon_client::containers::BlockEntity::Chest(items)) => {
                            numbered(items)
                        }
                        _ => numbered(&self.ender_items),
                    }
                }
                _ => numbered(&self.ender_items),
            },
            PlayerRead::Guest(g) => numbered(&g.ender_items),
        };
        Some(super::native_player_inventory::convertible_stacks(slots, |(_, stack)| stack))
    }

    /// `PlayerEnderChestContainer.setItem`, in the player's turn.
    pub(super) fn player_set_ender_chest_slot(
        &mut self,
        player: PlayerRef,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> Result<(), PlayerDataRefusal> {
        self.player_write_gate(player)?;
        if slot as usize >= SLOTS {
            return Err(PlayerDataRefusal::SlotOutOfRange {
                slot,
                last: SLOTS as u32 - 1,
            });
        }
        let mut set = false;
        let ran = self.native_as_player_handle(player, |game| {
            game.journal_player(player.uuid());
            if let Some((key, expected)) = game.ender_open
                && expected.is_none_or(|generation| {
                    game.world.block_entities.generation(&key) == Some(generation)
                })
            {
                game.journal_block_entity(key);
            }
            if game.ender_items.len() < SLOTS {
                game.ender_items.resize(SLOTS, None);
            }
            set = game.slot_set(&Slot::Ender(slot as usize), stack.filter(|s| s.count > 0));
            if set {
                game.after_commit(super::transactions::After::ProvenanceModWrite(
                    player.uuid(),
                ));
            }
        });
        if ran && set {
            Ok(())
        } else {
            Err(PlayerDataRefusal::Stale)
        }
    }
}
