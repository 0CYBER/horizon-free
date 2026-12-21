//! Workstation menus for LAN guests: the screen a guest's use opens runs on
//! the host's menu engine (`horizon_client::menu`), the one single player
//! uses, with vanilla's packets: OpenScreen with the station's `MenuType`,
//! container clicks, `ServerboundContainerButtonClickPacket`, the changed slots
//! and data slots after each (`broadcastChanges`), and the inputs back into
//! the inventory when the menu closes (`AbstractContainerMenu.clearContainer`).
use super::{
    Game,
    lan_crafting::input,
    stations::{Kind as StationKind, Station},
};
use horizon_client::{
    containers::BlockEntity,
    items::ItemStack,
    menu::{AnvilCraft, Kind, Menu},
    sound_engine::BLOCKS,
};
use horizon_core::random::RandomSource;
use horizon_protocol::packets::play::{self, Clientbound as C};

/// A guest's open workstation menu.
#[derive(Clone)]
pub(super) struct GuestStation {
    pub(super) window: i32,
    state: i32,
    pub(super) kind: StationKind,
    pub(super) pos: [i32; 3],
    pub(super) menu: Box<Menu>,
    /// The menu's own slots as the client was last sent them (`remoteSlots`). The player's
    /// inventory below them is the guest's `menu_sent`.
    sent: Vec<Option<ItemStack>>,
    /// The stack on the client's cursor as it was last sent or claimed (`remoteCarried`).
    sent_carried: Option<ItemStack>,
    /// The data slots the client was last sent. `None` is not sent yet,
    /// which is not a cost: an anvil's signed cost may be `i32::MIN`.
    sent_data: Vec<Option<i32>>,
    /// The game time of the menu's last sound (`lastSoundTime`).
    last_sound: u64,
}

/// How a station op's outcome reaches the client.
#[derive(Clone, Copy)]
enum Answer<'a> {
    /// The whole menu and the data slots that changed.
    Whole,
    /// The whole menu and every data slot (`sendAllDataToRemote`, `broadcastFullState`).
    Resync,
    /// `broadcastChanges` after `handleContainerButtonClick`: the slots that differ from what
    /// the client holds.
    Changes,
    /// `broadcastChanges` after `handleContainerClick`: what the client holds in the slots the
    /// click's packet lists (`changedSlots`) and on its cursor is what it predicted, so a right
    /// prediction is not sent back. A click made on an older state than the menu's is answered
    /// by a `Resync` (`fullResyncNeeded`).
    Click(&'a play::ContainerClick),
}

/// `AbstractContainerMenu.incrementStateId`.
fn next_state(state: i32) -> i32 {
    (state + 1) & 0x7FFF
}

impl GuestStation {
    /// Whether a stonecutter's input, as it is now, is one a client on `older` (`None`: 26.3) is
    /// shown as a stand-in. Such a client lists the recipes of the item it is shown, the game
    /// those of the item that is there, so its button would pick another recipe than the one it
    /// shows. `item_id` gives an item's pinned id.
    fn stonecutter_input_is_stand_in(
        &self,
        older: Option<horizon_protocol::adapter::ServerVersion>,
        item_id: impl FnOnce(&std::sync::Arc<str>) -> i32,
    ) -> bool {
        let Some(version) = older else {
            return false;
        };
        self.kind == StationKind::Stonecutter
            && self
                .menu
                .slot(0)
                .is_some_and(|s| !version.shows_item(item_id(&s.item)))
    }
}

#[cfg(test)]
impl GuestStation {
    /// A loom's menu open in `window`, for tests that only ask which windows are open.
    pub(super) fn open_for_test(window: i32) -> Self {
        Self {
            window,
            state: 0,
            kind: StationKind::Loom,
            pos: [0, 64, 0],
            menu: Box::new(Menu::new(Kind::Loom)),
            sent: Vec::new(),
            sent_carried: None,
            sent_data: Vec::new(),
            last_sound: 0,
        }
    }
}

/// A guest's open lectern: `LecternMenu` over the block entity, made on the
/// menu engine for each click (`Game::lectern_menu`).
pub(super) struct GuestLectern {
    pub(super) window: i32,
    state: i32,
    pub(super) key: (i32, i32, i32),
    /// The book and page the client was last sent (`broadcastChanges`).
    sent: Option<(Option<ItemStack>, i32)>,
}

#[cfg(test)]
impl GuestLectern {
    /// A lectern open in `window`, for tests that only ask which windows are open.
    pub(super) fn open_for_test(window: i32) -> Self {
        Self {
            window,
            state: 0,
            key: (0, 64, 0),
            sent: None,
        }
    }
}

/// The `MenuType`, the engine's menu and the input slots
/// (`clearContainer`'s container) of a station a guest can use.
pub(super) fn menu_of(kind: StationKind) -> Option<(&'static str, Kind, std::ops::Range<usize>)> {
    Some(match kind {
        StationKind::Loom => ("minecraft:loom", Kind::Loom, 0..3),
        StationKind::Stonecutter => ("minecraft:stonecutter", Kind::Stonecutter, 0..1),
        StationKind::Grindstone => ("minecraft:grindstone", Kind::Grindstone, 0..2),
        StationKind::Anvil => ("minecraft:anvil", Kind::Anvil, 0..2),
        StationKind::Smithing => ("minecraft:smithing", Kind::Smithing, 0..3),
        StationKind::Enchanting => ("minecraft:enchantment", Kind::Enchanting, 0..2),
        StationKind::Beacon => ("minecraft:beacon", Kind::Beacon, 0..1),
        StationKind::Cartography => ("minecraft:cartography_table", Kind::Cartography, 0..2),
        _ => return None,
    })
}

impl Game<'_> {
    /// A workstation a guest's use opened (`ServerPlayer.openMenu`); false
    /// when guests can't use that one yet.
    pub(super) fn lan_open_station(&mut self, conn: u32, station: &Station) -> bool {
        self.lan_open_station_at(conn, station.kind, station.pos, Vec::new())
            .is_some()
    }

    /// `lan_open_station` of a station `kind` at `pos`, its input slots starting with `inputs`
    /// (a mod's station with no block, game/modding/native_stations.rs): None when guests can't
    /// use that kind, Some(None) when a mod stopped it or no window opened, else its window.
    pub(super) fn lan_open_station_at(
        &mut self,
        conn: u32,
        kind: StationKind,
        pos: [i32; 3],
        inputs: Vec<Option<ItemStack>>,
    ) -> Option<Option<i32>> {
        let station_kind = kind;
        let (menu_type, kind, input_slots) = menu_of(station_kind)?;
        // The mods may stop the menu; the click is spent.
        if !self.guest_may_open(conn, menu_type, Some(pos), false) {
            return Some(None);
        }
        // ServerPlayer.openMenu closes the menu that was open.
        self.guest_close_all(conn);
        let title = horizon_protocol::text::translatable(station_kind.title_key(), &[]);
        let Some(window) = self
            .lan
            .as_mut()
            .and_then(|host| host.hub.open_window(conn, menu_type, title))
        else {
            return Some(None);
        };
        let mut menu = Box::new(Menu::new(kind));
        menu.set_registry_id(Some(menu_type));
        // Without a mod the take runs AnvilMenu.onTake's order in the click itself.
        let hooked = !mod_api::__private::mods().is_empty();
        menu.anvil_hook = kind == Kind::Anvil && hooked;
        // Likewise GrindstoneMenu's result onTake.
        menu.grind_hook = kind == Kind::Grindstone && hooked;
        menu.item_smithed_hook = kind == Kind::Smithing && hooked;
        if kind == Kind::Enchanting
            && let Some(seed) = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .map(|g| g.xp_seed)
        {
            menu.data[3] = seed;
        }
        if kind == Kind::Beacon {
            menu.data = self.beacon_data(pos).to_vec();
        }
        if !inputs.is_empty()
            && let Some(gi) = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
        {
            self.guest_menu_op(gi, &mut menu, |menu, env| {
                for (slot, stack) in input_slots.zip(inputs) {
                    menu.set_slot(env, slot, stack);
                }
            });
            self.lan_station_created(gi, station_kind, pos, &mut menu, true, false);
        }
        if let Some(host) = self.lan.as_mut() {
            *host.menus.entry(conn).or_default().station = Some(GuestStation {
                window,
                state: 0,
                kind: station_kind,
                pos,
                menu,
                sent: Vec::new(),
                sent_carried: None,
                sent_data: Vec::new(),
                last_sound: 0,
            });
        }
        self.lan_send_station_as(conn, Answer::Whole);
        self.player_menu_opening(conn);
        Some(Some(window))
    }

    /// The mods' say on a station's result once createResult ran on guest `gi`'s `menu`:
    /// `AnvilUpdateEvent`, `GrindstoneEvent.OnPlaceItem` and `PrepareSmithing`. After a
    /// click that changed the inputs (`recomputed`) and not after a cancelled take, and on a
    /// station a mod opened with inputs.
    fn lan_station_created(
        &mut self,
        gi: usize,
        kind: StationKind,
        pos: [i32; 3],
        menu: &mut Menu,
        recomputed: bool,
        cancelled: bool,
    ) {
        // AnvilUpdateEvent after createResult; a cancelled take's undo
        // is no createResult.
        let anvil_created = kind == StationKind::Anvil && menu.anvil_created() && !cancelled;
        if anvil_created
            && mod_api::__private::listened(mod_api::HookId::AnvilUpdate)
            && let Some(mut update) = menu.anvil_update()
        {
            let (uuid, entity_id) = self
                .lan
                .as_ref()
                .map(|host| (host.hub.guests[gi].uuid, host.hub.guests[gi].entity_id))
                .unwrap_or((0, 0));
            let mut cancel = false;
            self.api_anvil_update(uuid, entity_id, pos, &mut update, &mut cancel);
            menu.anvil_updated(update, cancel);
        }
        if recomputed && kind == StationKind::Grindstone && menu.grind_hook {
            let (uuid, entity_id) = self
                .lan
                .as_ref()
                .map(|host| (host.hub.guests[gi].uuid, host.hub.guests[gi].entity_id))
                .unwrap_or((0, 0));
            let mut place = menu.grindstone_place();
            let mut cancel = false;
            self.api_grindstone_place(uuid, entity_id, pos, &mut place, &mut cancel);
            menu.grindstone_placed(place, cancel);
        }
        if recomputed && kind == StationKind::Smithing {
            let (uuid, name) = self
                .lan
                .as_ref()
                .map(|host| {
                    let guest = &host.hub.guests[gi];
                    (guest.uuid, guest.name.clone())
                })
                .unwrap_or((0, String::new()));
            let mut result = menu.slot(3).cloned();
            self.native_prepare_smithing(uuid, &name, pos, &mut result);
            if mod_api::__private::listened(mod_api::HookId::PrepareSmithingResult) {
                let inputs = [0, 1, 2].map(|slot| menu.slot(slot).cloned());
                self.native_prepare_smithing_result(uuid, &name, pos, &inputs, &mut result);
            }
            let env = self.menu_env();
            menu.set_slot(&env, 3, result);
        }
    }

    /// Runs `op` on the guest's open station (window `window`, any when
    /// None) with their inventory in it, then sends its outcome as `answer` says. False when
    /// no such window is open. The station is out of the guest's menus while the mods are asked
    /// (`anvil_update`, `anvil_craft_pre`...), so it is busy: a hook can't open another in its
    /// place.
    fn lan_station_op(
        &mut self,
        conn: u32,
        window: Option<i32>,
        answer: Answer<'_>,
        op: impl FnOnce(&mut Menu, &horizon_client::menu::Env),
    ) -> bool {
        self.with_station_busy(conn, |game| {
            game.lan_station_op_busy(conn, window, answer, op)
        })
    }

    fn lan_station_op_busy(
        &mut self,
        conn: u32,
        window: Option<i32>,
        answer: Answer<'_>,
        op: impl FnOnce(&mut Menu, &horizon_client::menu::Env),
    ) -> bool {
        let Some(mut gs) = self
            .lan
            .as_mut()
            .and_then(|host| host.menus.get_mut(&conn))
            .and_then(|p| p.station.take_if(|s| window.is_none_or(|w| s.window == w)))
        else {
            return false;
        };
        // A mod's station with no block works where the player stands now.
        if let Some(pos) = self.portable_station_pos(conn, gs.window) {
            gs.pos = pos;
        }
        let guest = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
            .filter(|&gi| {
                !self
                    .lan
                    .as_ref()
                    .is_some_and(|h| h.hub.guests[gi].spectator())
            });
        if let Some(gi) = guest {
            // createResult runs when the inputs change (or a rename): a click
            // elsewhere must not hand the hooks their own result again.
            let result_slot = match gs.kind {
                StationKind::Anvil | StationKind::Grindstone => Some(2),
                StationKind::Smithing => Some(3),
                _ => None,
            };
            let before = result_slot.map(|r| {
                let slots: Vec<_> = (0..=r).map(|s| gs.menu.slot(s).cloned()).collect();
                // Only the anvil has a data slot (its cost) and a name; grindstone and
                // smithing menus have neither. A rename runs createResult even when the
                // result comes out the same (AnvilMenu.setItemName).
                (
                    slots,
                    gs.menu.data.first().copied(),
                    gs.menu.anvil.name.clone(),
                )
            });
            let mut undo = None;
            let hook = gs.menu.anvil_hook;
            self.guest_menu_op(gi, &mut gs.menu, |menu, env| {
                undo = hook.then(|| menu.anvil_undo());
                op(menu, env);
            });
            // AnvilCraftEvent.Pre: the taken result's onTake waits for the mods.
            let mut anvil_craft = gs.menu.anvil_craft.take();
            let mut cancelled = false;
            if let Some(craft) = &anvil_craft {
                let (uuid, name) = self
                    .lan
                    .as_ref()
                    .map(|host| {
                        let guest = &host.hub.guests[gi];
                        (guest.uuid, guest.name.clone())
                    })
                    .unwrap_or((0, String::new()));
                let mut cancel = false;
                self.api_anvil_craft_pre(uuid, &name, gs.pos, craft, &mut cancel);
                if cancel && let Some(undo) = undo {
                    // The take is refused: the result, inputs, cost, inventory
                    // and cursor are as before the click (the resync below
                    // tells the client).
                    anvil_craft = None;
                    cancelled = true;
                    self.guest_menu_op(gi, &mut gs.menu, |menu, _| menu.anvil_cancel(undo));
                } else {
                    gs.menu.anvil_take(&self.menu_env());
                    let dropped = std::mem::take(&mut gs.menu.dropped);
                    self.drop_guest_items_thrown(gi, dropped);
                }
            }
            // GrindstoneEvent.OnTakeItem: the taken result's onTake waits for the mods.
            let mut ground_xp = None;
            if let Some(mut take) = gs.menu.grind_take.take() {
                let (uuid, entity_id) = self
                    .lan
                    .as_ref()
                    .map(|host| (host.hub.guests[gi].uuid, host.hub.guests[gi].entity_id))
                    .unwrap_or((0, 0));
                let mut cancel = false;
                self.api_grindstone_take(uuid, entity_id, gs.pos, &mut take, &mut cancel);
                cancelled |= cancel;
                let env = self.menu_env();
                ground_xp = gs.menu.grindstone_taken(&env, take, cancel);
            }
            // A cancelled take runs no createResult: the inputs are untouched.
            let recomputed = !cancelled
                && before.is_some_and(|(slots, cost, item_name)| {
                    cost != gs.menu.data.first().copied()
                        || item_name != gs.menu.anvil.name
                        || slots
                            .iter()
                            .enumerate()
                            .any(|(s, b)| gs.menu.slot(s) != b.as_ref())
                });
            self.lan_station_created(gi, gs.kind, gs.pos, &mut gs.menu, recomputed, cancelled);
            self.lan_station_sounds(&mut gs);
            if let Some(amount) = gs.menu.ground.take() {
                self.grindstone_taken(gs.pos, amount);
            }
            if let Some(xp) = ground_xp {
                self.grindstone_award(gs.pos, xp.unsigned_abs());
            }
            // ItemSmithedEvent comes before the rest of SmithingMenu.onTake.
            let smithed = std::mem::take(&mut gs.menu.item_smithed);
            if let Some((uuid, entity_id)) = self
                .lan
                .as_ref()
                .map(|host| (host.hub.guests[gi].uuid, host.hub.guests[gi].entity_id))
            {
                for (inputs, result) in &smithed {
                    self.native_player_item_smithed(uuid, entity_id, inputs, result);
                }
            }
            self.lan_station_combined(conn, &mut gs, anvil_craft.as_ref());
            if let Some(button) = gs.menu.enchant_button.take() {
                self.lan_enchant(gi, &mut gs, button);
            }
            if std::mem::take(&mut gs.menu.enchant_changed) {
                self.lan_enchant_offers(gi, &mut gs);
            }
        }
        if let Some(host) = self.lan.as_mut() {
            *host.menus.entry(conn).or_default().station = Some(gs);
        }
        // A spectator's click changes nothing: `sendAllDataToRemote`.
        let answer = if guest.is_some() {
            answer
        } else {
            Answer::Resync
        };
        self.lan_send_station_as(conn, answer);
        true
    }

    /// How many slots of its own the guest's open station menu has before the
    /// player's inventory (`slot_count - 36`), if one is open.
    pub(super) fn lan_station_own_slots(&self, conn: u32) -> Option<usize> {
        let gs = self.lan.as_ref()?.menus.get(&conn)?.station.as_ref()?;
        Some(gs.menu.slot_count() - 36)
    }

    /// `LecternBlock.openScreen` for a guest: `minecraft:lectern` over the
    /// block entity, with its book and page.
    pub(super) fn lan_open_lectern(&mut self, conn: u32, key: (i32, i32, i32)) {
        if !self.guest_may_open(
            conn,
            "minecraft:lectern",
            Some([key.0, key.1, key.2]),
            false,
        ) {
            return;
        }
        // ServerPlayer.openMenu closes the menu that was open.
        self.guest_close_all(conn);
        let title = horizon_protocol::text::translatable("container.lectern", &[]);
        let Some(window) = self
            .lan
            .as_mut()
            .and_then(|host| host.hub.open_window(conn, "minecraft:lectern", title))
        else {
            return;
        };
        if let Some(host) = self.lan.as_mut() {
            host.play.entry(conn).or_default().lectern = Some(GuestLectern {
                window,
                state: 0,
                key,
                sent: None,
            });
        }
        self.lan_send_lectern(conn, true);
        self.player_menu_opening(conn);
    }

    /// The lectern's book and page for the client: everything (`all`), or
    /// what changed since it was last sent.
    pub(super) fn lan_send_lectern(&mut self, conn: u32, all: bool) {
        let Some((key, window, sent)) = self
            .lan
            .as_ref()
            .and_then(|host| host.play.get(&conn))
            .and_then(|p| p.lectern.as_ref())
            .map(|gl| (gl.key, gl.window, &gl.sent))
        else {
            return;
        };
        let (book, page) = match self.world.block_entities.get(&key) {
            Some(BlockEntity::Lectern(l)) => (&l.book, l.page),
            _ => (&None, 0),
        };
        if !all
            && sent
                .as_ref()
                .is_some_and(|(old, p)| old == book && *p == page)
        {
            return;
        }
        let page_changed = sent.as_ref().is_none_or(|(_, p)| *p != page);
        let book = book.clone();
        let now = Some((book.clone(), page));
        if let Some(host) = self.lan.as_mut() {
            if let Some(gl) = host.play.get_mut(&conn).and_then(|p| p.lectern.as_mut()) {
                gl.sent = now;
                gl.state = (gl.state + 1) & 0x7FFF;
            }
            let state = host
                .play
                .get(&conn)
                .and_then(|p| p.lectern.as_ref())
                .map_or(0, |gl| gl.state);
            let carried = host
                .hub
                .guests
                .iter()
                .find(|g| g.conn == conn)
                .and_then(|g| g.carried.clone());
            let content = C::ContainerSetContent(play::ContainerSetContent {
                container: window,
                state,
                items: vec![host.hub.stack(&book)],
                carried: host.hub.stack(&carried),
            });
            host.hub.send_to(conn, &content);
            host.hub.note_carried_sent(conn, &carried);
            if all || page_changed {
                host.hub.send_to(
                    conn,
                    &C::ContainerSetData(play::ContainerSetData {
                        container: window,
                        id: 0,
                        value: page as i16,
                    }),
                );
            }
        }
    }

    /// Runs `op` on the guest's lectern menu (window `window`) with their
    /// inventory, the block entity takes the book and page back, and the
    /// client gets what changed. False when no such window is open.
    fn lan_lectern_op(
        &mut self,
        conn: u32,
        window: i32,
        op: impl FnOnce(&mut Menu, &horizon_client::menu::Env),
    ) -> bool {
        let Some(key) = self
            .lan
            .as_ref()
            .and_then(|host| host.play.get(&conn))
            .and_then(|p| p.lectern.as_ref())
            .filter(|l| l.window == window)
            .map(|l| l.key)
        else {
            return false;
        };
        let guest = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
            .filter(|&gi| {
                !self
                    .lan
                    .as_ref()
                    .is_some_and(|h| h.hub.guests[gi].spectator())
            });
        if let Some(gi) = guest
            && let Some(mut menu) = self.lectern_menu(key)
        {
            // Player.mayBuild: survival and creative.
            let may_build = self
                .lan
                .as_ref()
                .is_some_and(|host| matches!(host.hub.guests[gi].game_mode, 0 | 1));
            self.guest_menu_op(gi, &mut menu, |menu, env| {
                menu.may_build = may_build;
                op(menu, env);
            });
            self.lectern_menu_done(key, &menu);
        }
        self.lan_send_lectern(conn, true);
        true
    }

    /// Whether quarantine holds the book on the lectern the guest reads in `window`.
    fn quarantine_holds_lectern_book(&self, conn: u32, window: i32) -> bool {
        let play = self.lan.as_ref().and_then(|host| host.play.get(&conn));
        let lectern = play.and_then(|play| play.lectern.as_ref());
        lectern.is_some_and(|lectern| {
            let (x, y, z) = lectern.key;
            lectern.window == window && self.quarantine_holds_in_block([x, y, z])
        })
    }

    /// A click on the guest's lectern window; false for other windows.
    pub(super) fn lan_lectern_click(&mut self, conn: u32, p: &play::ContainerClick) -> bool {
        let observation = if self
            .lan
            .as_ref()
            .and_then(|host| host.play.get(&conn))
            .and_then(|play| play.lectern.as_ref())
            .is_some_and(|menu| menu.window == p.container)
        {
            self.provenance_click_before(conn, p)
        } else {
            None
        };
        // Quarantine keeps a held book on the lectern: the click only corrects the client.
        let held = self.quarantine_holds_lectern_book(conn, p.container);
        let handled = self.lan_lectern_op(conn, p.container, |menu, env| {
            if !held {
                let _ = menu.click(env, i32::from(p.slot), i32::from(p.button), input(p.input));
            }
        });
        if handled {
            self.provenance_click_after(observation, p);
        }
        handled
    }

    /// The rest of a taken anvil or smithing result's `onTake`: the guest
    /// pays the levels, the anvil wears (level event 1030 or 1029), the
    /// smithing table sounds (1044). An anvil's `craft` is then reported to
    /// the mods (`AnvilCraftEvent.Post`).
    fn lan_station_combined(
        &mut self,
        conn: u32,
        gs: &mut GuestStation,
        craft: Option<&AnvilCraft>,
    ) {
        let change = std::mem::take(&mut gs.menu.level_change);
        if change != 0 {
            self.as_guest(conn, |g| g.give_levels(change));
        }
        if !std::mem::take(&mut gs.menu.combined) {
            return;
        }
        if gs.kind == StationKind::Smithing {
            self.level_event_at(1044, gs.pos, 0);
        } else {
            let creative = gs.menu.creative;
            // A broken anvil closes the menu on the next stillValid check. An anvil a mod
            // opened with no block wears none: its mod wears its item after the post hook.
            if !self.is_portable_station(conn, gs.window) {
                self.anvil_used(gs.pos, creative);
            }
            if let Some(craft) = craft
                && let Some((uuid, name)) = self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guests.iter().find(|g| g.conn == conn))
                    .map(|guest| (guest.uuid, guest.name.clone()))
            {
                self.api_anvil_craft_post(uuid, &name, gs.pos, craft);
            }
        }
    }

    /// `EnchantmentMenu.slotsChanged` with a level: the costs and clues for
    /// the guest's seed and the bookshelves around the table.
    fn lan_enchant_offers(&mut self, gi: usize, gs: &mut GuestStation) {
        let (seed, guest_uuid, guest_entity_id, guest_name) = self
            .lan
            .as_ref()
            .map(|host| {
                let guest = &host.hub.guests[gi];
                (
                    guest.xp_seed,
                    guest.uuid,
                    guest.entity_id,
                    guest.name.clone(),
                )
            })
            .unwrap_or((0, 0, 0, String::new()));
        let bookcases = self.count_bookshelves(gs.pos);
        let offers = if mod_api::__private::mods().is_empty() {
            horizon_client::stations::enchant_offers(
                &self.stations().enchantments,
                self.items(),
                seed,
                bookcases,
                gs.menu.slot(0),
            )
        } else {
            // EnchantmentLevelSetEvent for each row as getEnchantmentCost drew
            // it; the offers are then made with the levels the mods left.
            let mut drawn = [None; 3];
            horizon_client::stations::enchant_offers_leveled(
                &self.stations().enchantments,
                self.items(),
                seed,
                bookcases,
                gs.menu.slot(0),
                |row, cost| *drawn[row].insert(cost),
            );
            let mut levels = drawn.map(|cost| cost.unwrap_or(0));
            if let Some(item) = gs
                .menu
                .slot(0)
                .and_then(|item| super::api_values::TryIntoApi::try_into_api(item).ok())
            {
                for (row, original) in drawn.iter().enumerate() {
                    if let Some(original_level) = *original {
                        let offer = mod_api::item::stations::EnchantmentRow {
                            player: guest_uuid,
                            player_entity_id: guest_entity_id,
                            row: row as i32,
                            power: bookcases,
                            item: &item,
                            original_level,
                        };
                        self.native_enchantment_level_set(gs.pos, &offer, &mut levels[row]);
                    }
                }
            }
            horizon_client::stations::enchant_offers_leveled(
                &self.stations().enchantments,
                self.items(),
                seed,
                bookcases,
                gs.menu.slot(0),
                |row, _| levels[row],
            )
        };
        let mut costs = offers.costs;
        self.native_prepare_item_enchant(guest_uuid, &guest_name, gs.pos, &mut costs);
        let mut clues = offers.clues;
        for i in 0..3 {
            // A cost a mod changed shows the clue of the list it will give.
            if costs[i] != offers.costs[i]
                && let Some(stack) = gs.menu.slot(0)
            {
                clues[i] = horizon_client::stations::enchant_clue(
                    &self.stations().enchantments,
                    self.items(),
                    seed,
                    i,
                    costs[i],
                    stack,
                );
            }
        }
        for i in 0..3 {
            gs.menu.data[i] = costs[i];
            let clue = clues[i].as_ref();
            gs.menu.data[4 + i] = clue
                .and_then(|(e, _)| {
                    self.lan
                        .as_ref()
                        .and_then(|host| host.hub.registry_id("minecraft:enchantment", e))
                })
                .unwrap_or(-1);
            gs.menu.data[7 + i] = clue.map_or(-1, |(_, l)| *l as i32);
        }
        gs.menu.data[3] = seed;
    }

    /// `EnchantmentMenu.clickMenuButton`'s `access.execute`: the item gets
    /// the offer's enchantments, the guest pays its levels and lapis and
    /// gets a new seed, the table sounds, and the offers are made again.
    fn lan_enchant(&mut self, gi: usize, gs: &mut GuestStation, button: usize) {
        let Some(item) = gs.menu.slot(0).cloned() else {
            return;
        };
        let Some((seed, creative, conn, uuid, entity_id, name)) = self.lan.as_ref().map(|host| {
            let g = &host.hub.guests[gi];
            (
                g.xp_seed,
                g.creative(),
                g.conn,
                g.uuid,
                g.entity_id,
                g.name.clone(),
            )
        }) else {
            return;
        };
        let Some(enchanted) = self.table_enchant(seed, button, gs.menu.data[button], &item) else {
            return;
        };
        let enchanted_for_hook = enchanted.clone();
        let need = button as i32 + 1;
        // The enchantments the item got, for PlayerEnchantItemEvent.
        let given = mod_api::__private::listened(mod_api::HookId::PlayerEnchantItem).then(|| {
            horizon_client::stations::enchantment_list(
                &self.stations().enchantments,
                self.items(),
                seed,
                button,
                gs.menu.data[button],
                &item,
            )
        });
        // Player.onEnchantmentPerformed, and EnchantmentMenu's awardStat(ENCHANT_ITEM).
        // A refused turn (the guest is gone, or already active in a nested one)
        // rolls the enchant back entirely: nothing above has mutated the menu,
        // the guest's seed, or the items, so return before the seed draw, the
        // lapis debit, the item replacement, and the offer refresh below.
        let Some(new_seed) = self.as_guest(conn, |game| {
            game.enchantment_performed(need);
            let seed = game.next_enchantment_seed();
            game.award_custom_stat("enchant_item", 1);
            if let Some(given) = &given {
                game.native_player_enchant_item(uuid, entity_id, &enchanted, given);
            }
            // CriteriaTriggers.ENCHANTED_ITEM, with the levels it cost.
            game.trigger_enchanted_item(&enchanted, need);
            seed
        }) else {
            return;
        };
        if let Some(host) = self.lan.as_mut() {
            host.hub.guests.update(gi, |guest| guest.xp_seed = new_seed);
        }
        let env = self.menu_env();
        let lapis = gs.menu.slot(1).cloned().filter(|_| !creative).map(|mut l| {
            l.count = l.count.saturating_sub(need as u32);
            l
        });
        gs.menu.set_slot(&env, 0, Some(enchanted));
        if !creative {
            gs.menu.set_slot(&env, 1, lapis.filter(|l| l.count > 0));
        }
        gs.menu.enchant_changed = false;
        self.lan_enchant_offers(gi, gs);
        let pitch = self.world.random.next_float() * 0.1 + 0.9;
        let at = gs.pos.map(|v| f64::from(v) + 0.5);
        self.audio.play(
            "minecraft:block.enchantment_table.use",
            Some(at),
            1.0,
            pitch,
        );
        self.native_enchant_item(uuid, &name, gs.pos, &enchanted_for_hook, need);
    }

    /// `ServerGamePacketListenerImpl.handleRenameItem`: the guest's anvil
    /// takes the name (`AnvilMenu.setItemName`).
    pub(super) fn lan_station_rename(&mut self, conn: u32, name: &str) {
        let anvil = self
            .lan
            .as_ref()
            .and_then(|host| host.menus.get(&conn))
            .and_then(|p| p.station.as_ref())
            .is_some_and(|s| s.kind == StationKind::Anvil);
        if anvil {
            self.lan_station_op(conn, None, Answer::Whole, |menu, env| {
                menu.rename(env, name);
            });
        }
    }

    /// The sounds the menu played, at the station (heard by everyone around,
    /// as `level.playSound(null, pos, ...)`), once per tick. The result
    /// slots' `onTake` (`LoomMenu`, `StonecutterMenu`,
    /// `CartographyTableMenu`) play their `ui.*.take_result` on
    /// `SoundSource.BLOCKS`, not on the UI source their names suggest.
    fn lan_station_sounds(&mut self, gs: &mut GuestStation) {
        let sounds = std::mem::take(&mut gs.menu.sounds);
        if sounds.is_empty() || gs.last_sound == self.ticks {
            return;
        }
        gs.last_sound = self.ticks;
        let at = gs.pos.map(|v| f64::from(v) + 0.5);
        // The menu's `lastSoundTime` lets one sound through per tick, however
        // many results a shift-click took.
        self.audio.play_on(BLOCKS, sounds[0], Some(at), 1.0, 1.0);
    }

    /// A click on the guest's station window; false for other windows.
    pub(super) fn lan_station_click(&mut self, conn: u32, p: &play::ContainerClick) -> bool {
        if self
            .lan
            .as_ref()
            .and_then(|host| host.menus.get(&conn))
            .and_then(|play| play.station.as_ref())
            .filter(|station| station.window == p.container)
            .and_then(|station| menu_of(station.kind).map(|(_, _, inputs)| (station, inputs)))
            .is_some_and(|(station, inputs)| {
                p.slot as usize == inputs.end
                    && inputs
                        .filter_map(|slot| station.menu.slot(slot))
                        .any(|stack| self.quarantine_holds(stack))
            })
        {
            self.lan_send_station(conn);
            return true;
        }
        let mut observation = None;
        let mut input_count = 0;
        if let Some((kind, window)) = self
            .lan
            .as_ref()
            .and_then(|host| host.menus.get(&conn))
            .and_then(|play| play.station.as_ref())
            .map(|station| (station.kind, station.window))
            && window == p.container
            && let Some((_, _, inputs)) = menu_of(kind)
            && let Some(mut before) = self.provenance_click_before(conn, p)
        {
            input_count = inputs.len();
            let station = self.lan.as_ref().unwrap().menus[&conn]
                .station
                .as_ref()
                .unwrap();
            let mut slots: Vec<_> = inputs
                .map(|index| station.menu.slot(index).cloned())
                .collect();
            self.provenance_menu_input_before(&mut before, &mut slots);
            observation = Some(before);
        }
        let mut clicked_result = false;
        let mut before_inputs = Vec::new();
        let transforms = self
            .lan
            .as_ref()
            .and_then(|host| host.menus.get(&conn))
            .and_then(|play| play.station.as_ref())
            .is_some_and(|station| {
                !matches!(station.kind, StationKind::Enchanting | StationKind::Beacon)
            });
        let handled =
            self.lan_station_op(conn, Some(p.container), Answer::Click(p), |menu, env| {
                clicked_result = observation.is_some()
                    && transforms
                    && p.slot as usize == input_count
                    && menu.slot(input_count).is_some();
                if clicked_result {
                    before_inputs = (0..input_count).map(|i| menu.slot(i).cloned()).collect();
                }
                let _ = menu.click(env, i32::from(p.slot), i32::from(p.button), input(p.input));
            });
        if handled && let Some(mut observation) = observation {
            let Some(station) = self
                .lan
                .as_ref()
                .and_then(|host| host.menus.get(&conn))
                .and_then(|play| play.station.as_ref())
            else {
                return true;
            };
            let mut slots: Vec<_> = (0..input_count)
                .map(|i| station.menu.slot(i).cloned())
                .collect();
            // Evaluate after `lan_station_op` finishes so deferred `anvil_take` and
            // `grindstone_taken` hooks have already updated the input slots.
            let took_result = clicked_result && before_inputs != slots;
            observation.closed = !took_result;
            observation.consumed_inputs = took_result;
            if took_result {
                observation.mint = horizon_core::provenance::MintSource::Craft;
            }
            let shown: Vec<_> = (slots.iter())
                .map(|stack| stack.as_ref().map(|stack| stack.stack_id))
                .collect();
            self.provenance_menu_input_after(observation, p, &mut slots);
            if let Some(station) = self
                .lan
                .as_mut()
                .and_then(|host| host.menus.get_mut(&conn))
                .and_then(|play| play.station.as_mut())
            {
                for (index, stack) in slots.into_iter().enumerate() {
                    // A result that carries the ID of the input it is made of follows that
                    // input to its new ID.
                    let ids = shown[index].zip(stack.as_ref().map(|stack| stack.stack_id));
                    if let Some((old, new)) = ids
                        && old.is_tracked()
                        && !old.same_id(new)
                        && let Some(result) = station.menu.slot(input_count)
                        && result.stack_id.same_id(old)
                    {
                        let mut result = result.clone();
                        result.stack_id = new;
                        station.menu.load_slot(input_count, Some(result));
                    }
                    station.menu.load_slot(index, stack);
                }
            }
        }
        handled
    }

    /// `ServerGamePacketListenerImpl.handleContainerButtonClick`:
    /// `clickMenuButton`, then `broadcastChanges` when the menu took it.
    pub(super) fn lan_station_button(&mut self, conn: u32, window: i32, id: i32) {
        // A mod menu (block-backed or blockless): its `MenuPart::menu_button_click`,
        // as handleContainerButtonClick checks them: the open menu, alive, not
        // a spectator, still valid.
        let mod_menu = self.lan.as_ref().and_then(|host| {
            let g = host.hub.guest(conn)?;
            let menu = g.menu.as_ref().filter(|m| m.window == window)?;
            let mod_type = menu.mod_type?;
            let block_pos = match menu.slots {
                horizon_client::lan::menu::Slots::Block(pos) => {
                    if self.mod_menu_at(pos) != Some(mod_type.id) {
                        return None;
                    }
                    Some(pos)
                }
                horizon_client::lan::menu::Slots::Native => None,
                _ => return None,
            };
            let context_pos = block_pos.or(menu.pos).map(|p| [p.0, p.1, p.2]);
            let valid = g.placed
                && host.hub.here(g)
                && g.health > 0.0
                && !g.spectator()
                && menu.still_valid(&host.hub.loop_context, &self.world, g);
            Some((
                mod_type.id,
                block_pos,
                context_pos,
                valid,
                g.carried.clone(),
                g.uuid,
                g.entity_id,
                g.placed_at,
                g.menu_generation,
            ))
        });
        if let Some((
            menu_id,
            block_pos,
            context_pos,
            valid,
            original_carried,
            uuid,
            entity_id,
            placed_at,
            menu_generation,
        )) = mod_menu
        {
            if valid {
                // The clicking player's cursor stack (`clickMenuButton`'s
                // other half). Single player's own player is a guest of
                // its own host too (`lan.rs:165`), so this one path covers
                // both single player and a LAN guest.
                let mut carried = original_carried.clone();
                let context = mod_api::item::menu::MenuButtonClickContext::new(
                    uuid,
                    entity_id,
                    context_pos,
                    id,
                );
                // As that player: `native_acting_player` and `native_acting_id`
                // answer for the one who pressed.
                self.as_guest(conn, |game| {
                    // During the turn the player's actual cursor is on Game, not Guest.
                    game.mod_menu_button(menu_id, block_pos, context, &mut carried, |game| {
                        game.carried == original_carried
                            && game
                                .lan
                                .as_ref()
                                .and_then(|host| host.hub.guest(conn))
                                .is_some_and(|g| {
                                    g.placed
                                        && g.uuid == uuid
                                        && g.placed_at == placed_at
                                        && g.menu_generation == menu_generation
                                        && g.menu.as_ref().is_some_and(|m| m.window == window)
                                })
                    });
                    if carried != original_carried
                        && let Some(host) = game.lan.as_mut()
                    {
                        game.carried = carried;
                        let item = host.hub.stack(&game.carried);
                        host.hub
                            .send_to(conn, &C::SetCursorItem(play::SetCursorItem { item }));
                        host.hub.note_carried_sent(conn, &game.carried);
                    }
                });
            }
            return;
        }
        // LecternMenu's page buttons and Take Book (3), which quarantine refuses for a held book.
        let held = id == 3 && self.quarantine_holds_lectern_book(conn, window);
        if self.lan_lectern_op(conn, window, |menu, env| {
            if !held {
                menu.button(env, id);
            }
        }) {
            return;
        }
        let identity = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()));
        let mut selected = false;
        let kind = self
            .lan
            .as_ref()
            .and_then(|host| host.menus.get(&conn))
            .and_then(|p| p.station.as_ref())
            .filter(|s| s.window == window)
            .map(|s| s.kind);
        // An older client's choice for a stand-in input is refused (until the index is translated),
        // judged by the input in the slot now: a swap it sent before this click is already in it,
        // whatever contents it was last sent.
        if let Some(host) = self.lan.as_mut() {
            let older = host.hub.guest(conn).and_then(|g| g.sender.older_client);
            let hub = &mut host.hub;
            let stand_in = host
                .menus
                .get(&conn)
                .and_then(|p| p.station.as_ref())
                .filter(|s| s.window == window)
                .is_some_and(|s| s.stonecutter_input_is_stand_in(older, |item| hub.item_id(item)));
            if stand_in {
                return;
            }
        }
        if kind == Some(StationKind::Enchanting)
            && self
                .lan
                .as_ref()
                .and_then(|host| host.menus.get(&conn))
                .and_then(|p| p.station.as_ref())
                .is_some_and(|station| {
                    (0..2)
                        .filter_map(|slot| station.menu.slot(slot))
                        .any(|stack| self.quarantine_holds(stack))
                })
        {
            self.lan_send_station(conn);
            return;
        }
        self.lan_station_op(conn, Some(window), Answer::Changes, |menu, env| {
            selected = menu.button(env, id);
        });
        if selected && let Some((player, name)) = identity {
            match kind {
                Some(StationKind::Loom) => {
                    self.native_player_loom_pattern_select(player, &name, id);
                }
                Some(StationKind::Stonecutter) => {
                    self.native_player_stonecutter_recipe_select(player, &name, id);
                }
                _ => {}
            }
        }
    }

    /// The whole station menu and its changed data slots for the client (`sendAllDataToRemote`).
    pub(super) fn lan_send_station(&mut self, conn: u32) {
        self.lan_send_station_as(conn, Answer::Whole);
    }

    /// The station menu's slots for the client, the whole menu (`sendAllDataToRemote`) or what
    /// `answer` leaves of it (`broadcastChanges`), then its changed data slots. A slot the
    /// client already holds is not sent again after a click or a button: the client's
    /// `Slot.set` runs its screen's listener, and `StonecutterScreen.containerChanged` puts the
    /// recipe list back at the top whenever the input slot is set.
    fn lan_send_station_as(&mut self, conn: u32, answer: Answer<'_>) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let Some(gs) = host.menus.get_mut(&conn).and_then(|p| p.station.as_mut()) else {
            return;
        };
        let own = gs.menu.slot_count() - 36;
        let mut items: Vec<Option<ItemStack>> =
            (0..own).map(|s| gs.menu.slot(s).cloned()).collect();
        let g = &host.hub.guests[gi];
        items.extend((9..36).chain(0..9).map(|i| g.inventory[i].clone()));
        let carried = g.carried.clone();
        let answer = match answer {
            Answer::Click(p) if p.state != gs.state => Answer::Resync,
            answer => answer,
        };
        // `synchronizeSlotToRemote`: the slots that differ from what the client holds, the
        // inventory's by the inventory menu's numbers (its main rows start at 9).
        let mut resend: Option<Vec<usize>> = match answer {
            Answer::Whole | Answer::Resync => None,
            Answer::Changes | Answer::Click(_) => Some(
                (0..items.len())
                    .filter(|&slot| {
                        let held = if slot < own {
                            gs.sent.get(slot)
                        } else {
                            g.menu_sent.get(slot - own + 9)
                        };
                        held != Some(&items[slot])
                    })
                    .collect(),
            ),
        };
        // `setRemoteSlotUnsafe`: a slot the click lists holds what the client predicted there.
        if let (Some(slots), Answer::Click(p)) = (resend.as_mut(), answer) {
            for (slot, claimed) in &p.changed {
                let Some((slot, item)) = usize::try_from(*slot)
                    .ok()
                    .and_then(|slot| Some((slot, items.get(slot)?)))
                else {
                    continue;
                };
                slots.retain(|&s| s != slot);
                if !host.hub.claim_matches(claimed, item) {
                    slots.push(slot);
                }
            }
            slots.sort_unstable();
        }
        // The client works a result out of an input it is sent (`slotsChanged`), and that may
        // not be the server's (a mod's hook decided it): the result follows its inputs.
        if let Some(slots) = resend.as_mut()
            && let Some((_, _, inputs)) = menu_of(gs.kind)
            && inputs.end < own
            && slots.iter().any(|slot| inputs.contains(slot))
            && !slots.contains(&inputs.end)
        {
            let after_inputs = slots.partition_point(|&slot| slot < inputs.end);
            slots.insert(after_inputs, inputs.end);
        }
        let mut packets = Vec::new();
        match resend {
            None => {
                gs.state = next_state(gs.state);
                packets.push(C::ContainerSetContent(play::ContainerSetContent {
                    container: gs.window,
                    state: gs.state,
                    items: items.iter().map(|s| host.hub.stack(s)).collect(),
                    carried: host.hub.stack(&carried),
                }));
            }
            Some(slots) => {
                for slot in slots {
                    gs.state = next_state(gs.state);
                    packets.push(C::ContainerSetSlot(play::ContainerSetSlot {
                        container: gs.window,
                        state: gs.state,
                        slot: slot as i16,
                        item: host.hub.stack(&items[slot]),
                    }));
                }
                // `synchronizeCarriedToRemote`: a click's claim is what the client holds; a
                // button's answer goes by what it was last sent (an enchant listener may have
                // changed the cursor).
                let held = match answer {
                    Answer::Click(p) => host.hub.claim_matches(&p.carried, &carried),
                    _ => gs.sent_carried == carried,
                };
                if !held {
                    packets.push(C::SetCursorItem(play::SetCursorItem {
                        item: host.hub.stack(&carried),
                    }));
                }
            }
        }
        items.truncate(own);
        gs.sent = items;
        gs.sent_carried = carried.clone();
        // ContainerSetData's value is a short. An anvil cost outside it
        // would change sign (`-65535` as `+1`), so the signed cost follows
        // on `horizon:anvil_cost` after that short.
        if matches!(answer, Answer::Resync) {
            gs.sent_data.clear();
        }
        gs.sent_data.resize(gs.menu.data.len(), None);
        let mut data = Vec::new();
        let mut wide_cost = None;
        let anvil = gs.kind == StationKind::Anvil;
        let window = gs.window;
        for (k, &v) in gs.menu.data.iter().enumerate() {
            if gs.sent_data[k] == Some(v) {
                continue;
            }
            gs.sent_data[k] = Some(v);
            let mut value = v as i16;
            if anvil && k == 0 {
                let synced = horizon_protocol::anvil_cost::sync(v);
                value = synced.short;
                wide_cost = synced.wide;
            }
            data.push(C::ContainerSetData(play::ContainerSetData {
                container: window,
                id: k as i16,
                value,
            }));
        }
        for packet in packets {
            host.hub.send_to(conn, &packet);
        }
        host.hub.guests.update(gi, |g| {
            g.inventory_told();
            g.sent_carried = Some(carried.clone());
        });
        for packet in data {
            host.hub.send_to(conn, &packet);
        }
        if let Some(cost) = wide_cost {
            host.hub.send_to(
                conn,
                &C::CustomPayload(horizon_protocol::packets::configuration::CustomPayload {
                    channel: horizon_protocol::anvil_cost::CHANNEL.into(),
                    data: horizon_protocol::anvil_cost::encode(
                        horizon_protocol::anvil_cost::Cost { window, cost },
                    ),
                }),
            );
        }
    }

    /// `AbstractContainerMenu.removed` of the guest's station (`window`;
    /// None closes it whichever it is): the carried stack and the inputs go
    /// back to the inventory, what doesn't fit is dropped. False when no such
    /// window is open.
    pub(super) fn lan_station_closed(&mut self, conn: u32, window: Option<i32>) -> bool {
        // A lectern's menu keeps nothing of its own (the book is the block entity's).
        let lectern = self
            .lan
            .as_mut()
            .and_then(|host| host.play.get_mut(&conn))
            .and_then(|p| p.lectern.take_if(|l| window.is_none_or(|w| l.window == w)))
            .is_some();
        if lectern {
            // AbstractContainerMenu.removed: the carried stack goes back.
            if let Some(gi) = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
                && !self.guest_return_held_cursor(gi)
            {
                let carried = self
                    .lan
                    .as_mut()
                    .and_then(|host| host.hub.guests.update(gi, |g| g.carried.take()));
                if let Some(carried) = carried {
                    self.lan_place_back(gi, vec![carried]);
                }
            }
            if window.is_some() {
                self.player_menu_closing(conn);
                return true;
            }
        }
        let Some(gs) = self
            .lan
            .as_mut()
            .and_then(|host| host.menus.get_mut(&conn))
            .and_then(|p| p.station.take_if(|s| window.is_none_or(|w| s.window == w)))
        else {
            return false;
        };
        let Some(gi) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
        else {
            self.portable_station_closed(conn, gs.window);
            return true;
        };
        let mut inputs = station_inputs(&gs);
        self.retain_held_menu_inputs(gi, &mut inputs);
        if let Some((menu_type, _, _)) = menu_of(gs.kind) {
            self.portable_station_closing(conn, gs.window, menu_type, &mut inputs);
        }
        // AbstractContainerMenu.removed: the carried stack first, then the inputs.
        let mut back: Vec<ItemStack> = if self.guest_return_held_cursor(gi) {
            Vec::new()
        } else {
            self.lan
                .as_mut()
                .and_then(|host| host.hub.guests.update(gi, |g| g.carried.take()))
                .into_iter()
                .collect()
        };
        let inputs = inputs.into_iter().flatten();
        if gs.kind == StationKind::Beacon {
            // BeaconMenu.removed drops the payment (player.drop).
            if !back.is_empty() {
                self.lan_place_back(gi, std::mem::take(&mut back));
            }
            self.drop_guest_items(gi, inputs.collect());
        } else {
            back.extend(inputs);
        }
        if !back.is_empty() {
            self.lan_place_back(gi, back);
        }
        self.guest_return_retained_inputs(gi);
        if window.is_some() {
            self.player_menu_closing(conn);
        }
        true
    }

    /// `BeaconBlockEntity.dataAccess`: the pyramid's levels and the powers
    /// (`BeaconMenu.encodeEffect`: the `mob_effect` id + 1, 0 for none).
    fn beacon_data(&self, pos: [i32; 3]) -> [i32; 3] {
        let Some(BlockEntity::Beacon(b)) = self.world.block_entities.get(&(pos[0], pos[1], pos[2]))
        else {
            return [0; 3];
        };
        let encode = |e: &Option<String>| {
            e.as_deref()
                .and_then(|n| {
                    self.lan
                        .as_ref()
                        .and_then(|host| host.hub.registry_id("minecraft:mob_effect", n))
                })
                .map_or(0, |id| id + 1)
        };
        [b.levels, encode(&b.primary), encode(&b.secondary)]
    }

    /// `ServerGamePacketListenerImpl.handleSetBeaconPacket`: the guest's
    /// beacon menu takes the powers (`BeaconMenu.updateEffects`), and they
    /// become the block entity's (`dataAccess.set`: the power_select sound
    /// while the beam is up).
    pub(super) fn lan_station_beacon(
        &mut self,
        conn: u32,
        primary: Option<i32>,
        secondary: Option<i32>,
    ) {
        let Some(pos) = self
            .lan
            .as_ref()
            .and_then(|host| host.menus.get(&conn))
            .and_then(|p| p.station.as_ref())
            .filter(|s| s.kind == StationKind::Beacon)
            .map(|s| s.pos)
        else {
            return;
        };
        let Some((player, name)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.conn == conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        // An id the registry doesn't have fails the packet's codec.
        let mut powers: [Option<(i32, String)>; 2] = [None, None];
        for (k, id) in [primary, secondary].into_iter().enumerate() {
            if let Some(id) = id {
                let Some(name) = self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.registry_name("minecraft:mob_effect", id))
                else {
                    return;
                };
                powers[k] = Some((id, name.to_owned()));
            }
        }
        if self
            .lan
            .as_ref()
            .and_then(|host| host.menus.get(&conn))
            .and_then(|p| p.station.as_ref())
            .and_then(|s| s.menu.slot(0))
            .is_some_and(|stack| self.quarantine_holds(stack))
        {
            self.lan_send_station(conn);
            return;
        }
        let data = self.beacon_data(pos);
        let mut updated = None;
        self.lan_station_op(conn, None, Answer::Whole, |menu, env| {
            menu.data.copy_from_slice(&data);
            let power = |k: usize| powers[k].as_ref().map(|(id, n)| (*id, n.as_str()));
            updated = Some(menu.beacon_update(env, power(0), power(1)));
        });
        // handleSetBeaconPacket: effects the beacon can't give, or no payment, disconnect.
        if updated == Some(false)
            && let Some(host) = self.lan.as_mut()
        {
            let name = host
                .hub
                .guests
                .iter()
                .find(|g| g.conn == conn)
                .map(|g| g.name.clone());
            eprintln!(
                "Player {} tried to set invalid beacon effects",
                name.unwrap_or_default()
            );
            host.hub.kick(
                conn,
                horizon_protocol::text::translatable("multiplayer.disconnect.generic", &[]),
            );
        }
        if updated != Some(true) {
            return;
        }
        // Menu validation accepted these registry ids; convert once at the packet boundary.
        let [primary_key, secondary_key] = powers.each_ref().map(|power| {
            power.as_ref().map(|(_, id)| {
                let def = horizon_client::brewing::effect(id).expect("validated beacon effect");
                mod_api::__private::effect_key_by_index(def.index)
                    .expect("effects resolved at load")
            })
        });
        let [primary, secondary] = powers.map(|p| p.map(|(_, n)| n));
        let mut select_sound = false;
        if let Some(BlockEntity::Beacon(b)) =
            self.world.block_entities.get_mut(&(pos[0], pos[1], pos[2]))
        {
            b.primary = primary.clone();
            b.secondary = secondary.clone();
            select_sound = !b.sections.is_empty();
        }
        self.native_player_change_beacon_effect(player, &name, pos, primary_key, secondary_key);
        if select_sound {
            self.beacon_sound(pos, "minecraft:block.beacon.power_select");
        }
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
    }

    /// `ServerPlayer.tick`'s `stillValid`: a guest's station closes once its
    /// block is gone or the guest is out of reach (`isWithinBlockInteractionRange(pos, 4)`).
    pub(super) fn lan_stations_tick(&mut self) {
        self.lan_lecterns_tick();
        let conns: Vec<u32> = self
            .lan
            .as_ref()
            .map(|host| {
                host.menus
                    .iter()
                    .filter(|(c, p)| p.station.is_some() && !self.player_tick_canceled(**c))
                    .map(|(c, _)| *c)
                    .collect()
            })
            .unwrap_or_default();
        for conn in conns {
            let Some(host) = self.lan.as_ref() else {
                continue;
            };
            let Some(g) = host
                .hub
                .guests
                .iter()
                .find(|g| g.conn == conn && host.hub.here(g))
            else {
                continue;
            };
            let Some(gs) = host.menus.get(&conn).and_then(|p| p.station.as_ref()) else {
                continue;
            };
            let (window, beacon, pos) = (gs.window, gs.kind == StationKind::Beacon, gs.pos);
            let invalid = !self
                .portable_station_valid(g, window)
                .unwrap_or_else(|| self.lan_station_valid(g, gs));
            if invalid {
                self.lan_station_closed(conn, Some(window));
                if let Some(host) = self.lan.as_mut() {
                    host.hub.send_to(
                        conn,
                        &C::ContainerClose(play::ContainerClose { container: window }),
                    );
                }
            } else if beacon {
                // The beacon's data slots follow its block entity.
                let data = self.beacon_data(pos);
                if let Some(gs) = self
                    .lan
                    .as_mut()
                    .and_then(|host| host.menus.get_mut(&conn))
                    .and_then(|p| p.station.as_mut())
                    && gs.kind == StationKind::Beacon
                    && gs.menu.data[..] != data[..]
                {
                    gs.menu.data.copy_from_slice(&data);
                    self.lan_send_station_as(conn, Answer::Whole);
                }
            }
        }
    }
}

impl Game<'_> {
    /// A station menu's `stillValid`: its block is still that station and the
    /// guest is within `isWithinBlockInteractionRange(pos, 4)`.
    pub(super) fn lan_station_valid(
        &self,
        g: &horizon_client::lan::guest::Guest,
        gs: &GuestStation,
    ) -> bool {
        let [x, y, z] = gs.pos;
        let name = &self.res.facts().get(self.world.block(x, y, z)).name;
        StationKind::from_block(name) == Some(gs.kind)
            && g.within_interaction_range(&self.loop_context, gs.pos, 4.0)
    }

    /// `LecternMenu.stillValid` (`Container.stillValidBlockEntity`): the block
    /// entity still holds a book and the guest is within the interaction
    /// range and its buffer.
    pub(super) fn lan_lectern_valid(
        &self,
        g: &horizon_client::lan::guest::Guest,
        key: (i32, i32, i32),
    ) -> bool {
        matches!(
            self.world.block_entities.get(&key),
            Some(BlockEntity::Lectern(l)) if l.book.is_some()
        ) && g.within_interaction_range(&self.loop_context, [key.0, key.1, key.2], 4.0)
    }

    /// The guests' lecterns each tick: `stillValid` (the block entity, its
    /// book, the reach) closes them, and `broadcastChanges` sends a book or
    /// page another player changed.
    fn lan_lecterns_tick(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let open: Vec<(u32, i32, (i32, i32, i32))> = host
            .play
            .iter()
            .filter(|(c, _)| !self.player_tick_canceled(**c))
            .filter_map(|(c, p)| p.lectern.as_ref().map(|l| (*c, l.window, l.key)))
            .collect();
        for (conn, window, key) in open {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let Some(g) = host.hub.guests.iter().find(|g| g.conn == conn) else {
                continue;
            };
            if !host.hub.here(g) {
                continue;
            }
            if self.lan_lectern_valid(g, key) {
                self.lan_send_lectern(conn, false);
            } else {
                self.lan_station_closed(conn, Some(window));
                if let Some(host) = self.lan.as_mut() {
                    host.hub.send_to(
                        conn,
                        &C::ContainerClose(play::ContainerClose { container: window }),
                    );
                }
            }
        }
    }
}

/// What `clearContainer` gives back from a station's menu.
pub(super) fn station_inputs(gs: &GuestStation) -> Vec<Option<ItemStack>> {
    menu_of(gs.kind)
        .map(|(_, _, inputs)| inputs.map(|s| gs.menu.slot(s).cloned()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "lan_stations/answer_tests.rs"]
mod answer_tests;
#[cfg(test)]
mod quarantine_tests {
    use super::*;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_client::lan::playerdata;
    use horizon_core::provenance::{Actor, Loaded, Location, MintSource, Minted, Query, StackId};

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_full_inventory_keeps_closed_station_and_beacon_inputs() {
        with_guests(|game| {
            game.build_registries();
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            let held = |item, count| {
                let mut stack = ItemStack::new(item, count);
                stack.stack_id = StackId::from_raw(sink.reserve(1).start);
                sink.minted(&Minted {
                    tick: 0,
                    id: stack.stack_id,
                    item: stack.item.clone(),
                    count,
                    actor: Actor::Server,
                    source: MintSource::Command,
                    at: Location::PlayerSlot {
                        player: 12,
                        slot: 0,
                    },
                });
                assert!(
                    sink.query_as(0, &Query::Quarantine(stack.stack_id), 1, Actor::Server)
                        .lines[0]
                        .ends_with("held.")
                );
                stack
            };
            let first = held("minecraft:diamond", 4);
            let second = held("minecraft:iron_ingot", 1);
            let third = held("minecraft:oak_log", 1);
            let host = &mut game.lan.as_mut().unwrap().hub;
            host.set_provenance(Some(sink.clone()));
            host.update_guest(12, |g| {
                g.inventory
                    .fill(Some(ItemStack::new("minecraft:stone", 64)));
                g.inventory[0] = Some(ItemStack::new("minecraft:diamond", 60));
                g.inventory[1] = Some(ItemStack::new("minecraft:iron_ingot", 63));
            });
            let close = |game: &mut Game<'_>, window| {
                let cursor = ItemStack::new("minecraft:paper", 1);
                game.lan.as_mut().unwrap().hub.update_guest(12, |guest| {
                    guest.inventory[2] = None;
                    guest.carried = Some(cursor.clone());
                });
                game.lan_guest_packet(
                    12,
                    play::Serverbound::ContainerClose(play::ContainerClose { container: window }),
                );
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                assert_eq!(guest.inventory[2].as_ref(), Some(&cursor));
                assert!(guest.carried.is_none());
                assert!(game.dropped.is_empty());
            };
            for (kind, stack) in [
                (StationKind::Grindstone, first.clone()),
                (StationKind::Beacon, second.clone()),
            ] {
                let window = game
                    .lan_open_station_at(12, kind, [4, 64, 5], vec![Some(stack)])
                    .flatten()
                    .unwrap();
                close(game, window);
                assert!(game.dropped.is_empty());
            }
            let window = game
                .lan_open_crafting_with(12, [4, 64, 5], vec![Some(third.clone())])
                .unwrap();
            close(game, window);
            let ids = [
                first.stack_id.raw(),
                second.stack_id.raw(),
                third.stack_id.raw(),
            ];
            let check = |guest: &horizon_client::lan::guest::Guest| {
                assert_eq!(
                    guest
                        .retained_inputs
                        .iter()
                        .map(|stack| stack.stack_id.raw())
                        .collect::<Vec<_>>(),
                    ids
                );
                assert_eq!(
                    guest
                        .retained_inputs
                        .iter()
                        .map(|stack| stack.count)
                        .collect::<Vec<_>>(),
                    [4, 1, 1]
                );
                assert_eq!(guest.inventory[0].as_ref().unwrap().count, 60);
                assert_eq!(guest.inventory[1].as_ref().unwrap().count, 63);
                assert!(guest.carried.is_none());
            };
            assert!(game.dropped.is_empty());
            let host = &mut game.lan.as_mut().unwrap().hub;
            let guest = host.guest(12).unwrap();
            check(guest);
            playerdata::directory(dir.path());
            assert!(playerdata::save_disk(guest, dir.path(), true));
            host.update_guest(12, |guest| {
                guest.retained_inputs.clear();
                assert!(playerdata::load_disk(
                    guest,
                    dir.path(),
                    &Default::default(),
                    true
                ));
                check(guest);
                guest.inventory[2..5].fill(None);
            });
            game.guest_return_retained_inputs(0);
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert!(guest.retained_inputs.is_empty());
            assert_eq!(
                guest.inventory[2..5]
                    .iter()
                    .flatten()
                    .map(|stack| stack.stack_id.raw())
                    .collect::<Vec<_>>(),
                ids
            );
            assert!(game.dropped.is_empty());
        });
    }
}

#[cfg(test)]
#[path = "lan_stations/portable_anvil_tests.rs"]
mod portable_anvil_tests;
#[cfg(test)]
#[path = "lan_stations/refused_enchant_tests.rs"]
mod refused_enchant_tests;
#[cfg(test)]
#[path = "lan_stations/stonecutter_stand_in_tests.rs"]
mod stonecutter_stand_in_tests;
#[cfg(test)]
#[path = "lan_stations/take_sound_tests.rs"]
mod take_sound_tests;
