//! Container menus on a server: clicks, quick moves, opening and closing screens.

use super::*;
use crate::game::ReplacedScreen;

const DROP_COST: u32 = 20;
const LOCAL_DROP_THRESHOLD: u32 = 1280;

impl Remote {
    /// Invalidate the cached slot geometry when the server stops supplying it.
    pub(super) fn clear_extra_inventory(&mut self) {
        self.inventory_extra_slots.clear();
        self.inventory_extra_geometry_rev = self.inventory_extra_geometry_rev.wrapping_add(1);
    }

    fn replace_extra_inventory(
        &mut self,
        slots: Vec<crate::game::native_inventory_slots::ClientInventoryExtraSlot>,
        generation: i64,
    ) {
        let geometry_changed = self.inventory_extra_slots.len() != slots.len()
            || self
                .inventory_extra_slots
                .iter()
                .zip(&slots)
                .any(|(a, b)| a.id != b.id || a.x != b.x || a.y != b.y);
        self.inventory_extra_slots = slots;
        self.inventory_extra_generation = generation;
        if geometry_changed {
            self.inventory_extra_geometry_rev = self.inventory_extra_geometry_rev.wrapping_add(1);
        }
    }
}

impl Game<'_> {
    /// `LocalPlayer.canDropItems`: check before each take, not after charging it.
    /// Only creative screen drops cost anything. An ordinary menu still checks
    /// the player's throttle, but sends ContainerClick even if prediction stops.
    pub(in crate::game) fn local_throw_limit(&self) -> Option<u32> {
        let count = self.remote.as_ref()?.creative_drops;
        if count >= LOCAL_DROP_THRESHOLD {
            Some(0)
        } else if self.creative && self.screen == Screen::Creative {
            Some((LOCAL_DROP_THRESHOLD - count).div_ceil(DROP_COST))
        } else {
            None
        }
    }

    /// Receive an inventory mod-slot snapshot over `horizon:menu_extra` (revision 2).
    pub(in crate::game) fn receive_inventory_extra_snapshot(&mut self, data: &[u8]) {
        let snapshot = match horizon_protocol::menu_extra_inventory::decode_snapshot(data) {
            Ok(snapshot) => snapshot,
            Err(e) => {
                log::debug!("Horizon: bad inventory extra snapshot: {e}");
                return;
            }
        };
        let generation = snapshot.generation;
        let converted: Vec<_> = snapshot
            .slots
            .into_iter()
            .map(|slot| {
                let stack = self.to_stack(&slot.stack);
                crate::game::native_inventory_slots::ClientInventoryExtraSlot {
                    id: slot.id,
                    x: slot.x,
                    y: slot.y,
                    empty_sprite: slot.empty_sprite,
                    stack,
                }
            })
            .collect();
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        r.replace_extra_inventory(converted, generation);
    }

    /// Send a pickup click on a mod inventory slot over `horizon:menu_extra` (never a window-0 index).
    pub(in crate::game) fn send_inventory_extra_pickup(&mut self, id: &str, right: bool) {
        if !self.shows_inventory_extra_slots() {
            return;
        }
        let Ok(data) = horizon_protocol::menu_extra_inventory::encode_pickup(
            &horizon_protocol::menu_extra_inventory::Pickup {
                id: id.to_owned(),
                generation: self
                    .remote
                    .as_ref()
                    .map_or(0, |remote| remote.inventory_extra_generation),
                right,
            },
        ) else {
            return;
        };
        self.send(S::CustomPayload(
            horizon_protocol::packets::custom_payload::CustomPayload {
                channel: horizon_protocol::menu_extra::CHANNEL.into(),
                data,
            },
        ));
    }

    /// Send a shift-click quick move on a mod inventory slot. Revision 3 only.
    pub(in crate::game) fn send_inventory_extra_quick_move(&mut self, id: &str) {
        if !self.shows_inventory_extra_slots()
            || self
                .remote
                .as_ref()
                .is_none_or(|r| r.registries.menu_extra_revision < 3)
        {
            return;
        }
        let Ok(data) = horizon_protocol::menu_extra_inventory::encode_quick_move(
            &horizon_protocol::menu_extra_inventory::QuickMove {
                id: id.to_owned(),
                generation: self
                    .remote
                    .as_ref()
                    .map_or(0, |remote| remote.inventory_extra_generation),
            },
        ) else {
            return;
        };
        self.send(S::CustomPayload(
            horizon_protocol::packets::custom_payload::CustomPayload {
                channel: horizon_protocol::menu_extra::CHANNEL.into(),
                data,
            },
        ));
    }

    /// The server's open menu: its window id and menu type (0, "inventory"
    /// when none is open).
    pub(in crate::game) fn remote_menu_body(&self) -> (i32, String) {
        match self.remote.as_ref().and_then(|r| r.menu.as_ref().cloned()) {
            Some((id, name)) => (id, name),
            None => (0, "inventory".to_owned()),
        }
    }
    /// `MultiPlayerGameMode.handleContainerInput` for each click of `ops` on
    /// the server's open menu (a quick craft drag is several): the verified
    /// menu engine predicts them on this client's copy, then each goes out as
    /// a `ContainerClick` with the slots it changed and the carried stack
    /// after it; the server corrects anything it sees differently. A menu the
    /// engine doesn't model sends the clicks unpredicted. False when a click's
    /// slot isn't one of the menu's.
    pub(super) fn remote_menu_ops_body(&mut self, ops: &[(Option<usize>, i32, Input)]) -> bool {
        if self.detached_menu().is_some() {
            // The menu the shown mod screen was over is closed: its slot
            // sends are refused, so a kept screen cannot act on it.
            return false;
        }
        if self.shows_inventory_extra_slots() {
            if let [(Some(internal), button, input)] = ops
                && let Some(slot_id) = self
                    .inventory_extra_slot(*internal)
                    .map(|slot| slot.id.clone())
            {
                if *input == Input::Pickup && matches!(*button, 0 | 1) {
                    self.send_inventory_extra_pickup(&slot_id, *button == 1);
                } else if *input == Input::QuickMove {
                    self.send_inventory_extra_quick_move(&slot_id);
                }
                return true;
            }
            if ops
                .iter()
                .any(|(slot, _, _)| slot.is_some_and(Self::is_inventory_extra_slot))
            {
                return false;
            }
        }
        // CrafterScreen.slotClicked: a slot toggle goes out before the click.
        if let [(Some(slot), button, input)] = ops {
            self.crafter_slot_clicked(*slot, *button, *input);
        }
        let (container, menu) = self.remote_menu();
        let mut clicks = Vec::with_capacity(ops.len());
        for &(slot, button, input) in ops {
            let slot = match slot {
                None => -999,
                Some(internal) => match Self::menu_slot_index(&menu, internal) {
                    Some(s) => s as i16,
                    None => return false,
                },
            };
            clicks.push((slot, button, input));
        }
        // After the check: only a slot of the menu is read.
        let split = self.split_click(ops);
        // Unpredicted: nothing changed, the carried stack as it is.
        let mut sent: Vec<Predicted> = clicks
            .iter()
            .map(|&(slot, button, input)| (slot, button, input, Vec::new(), self.carried.clone()))
            .collect();
        let mut threw = false;
        // The engine's slot indices are the menu's own, as on the network.
        self.menu_session(|m, env, _| {
            let Some((predicted, dropped)) = predict_clicks(m, env, &clicks) else {
                // The server throws on it too: nothing is predicted.
                return Some(false);
            };
            sent = predicted;
            threw = dropped;
            Some(true)
        });
        self.send_clicks(container, sent);
        // The pad's own click, and only the pad's: the mouse's split doesn't buzz.
        if self.input_made_pointer_event()
            && let Some(split) = split
            && self.split_done(split)
        {
            self.input_feedback(horizon_client::input_source::Feedback::ItemStackSplit);
        }
        // LivingEntity.drop(.., Prediction.PREDICTED): the client swings its own
        // main hand; the server shows the swing only to the other players.
        if threw {
            self.swing_hand(Hand::Main, SwingAnimation::DEFAULT);
        }
        true
    }
    /// A QUICK_MOVE on the server's open menu with nothing predicted: the
    /// client's slots stay as they are and every slot it moved comes back from
    /// the server (`broadcastChanges`), the answer the next step waits for.
    /// A prediction the server agrees with gets no answer at all.
    pub(super) fn remote_quick_move_unpredicted_body(&mut self, internal: usize) -> bool {
        self.remote_send_unpredicted(internal, 0, Input::QuickMove)
    }
    /// A button-2 clone click without creative's infinite materials, where
    /// `doClick` changes nothing: predicting it would still cut an oversized
    /// stack to its limit, so the slots are left as the server sent them.
    pub(super) fn remote_clone_unpredicted_body(&mut self, internal: usize) -> bool {
        self.remote_send_unpredicted(internal, 2, Input::Clone)
    }
    fn remote_send_unpredicted(&mut self, internal: usize, button: i32, input: Input) -> bool {
        if self.detached_menu().is_some() {
            return false;
        }
        let (container, menu) = self.remote_menu();
        let Some(slot) = Self::menu_slot_index(&menu, internal) else {
            return false;
        };
        let carried = self.carried.clone();
        let click = (slot as i16, button, input, Vec::new(), carried);
        self.send_clicks(container, vec![click]);
        true
    }
    /// A Shift double click on a server (`AbstractContainerScreen.mouseReleased`):
    /// a predicted QUICK_MOVE for every slot the engine moves, each sent.
    pub(super) fn remote_quick_move_all_body(&mut self, slot: usize, moved: &ItemStack) {
        if self.detached_menu().is_some() {
            return;
        }
        let (container, _) = self.remote_menu();
        let mut sent: Vec<Predicted> = Vec::new();
        self.menu_session(|m, env, to_menu| {
            let clicked = to_menu(slot)?;
            let mut before = menu_items(m);
            let mut each = |m: &horizon_client::menu::Menu, t: usize| {
                let changed = changed_slots(&before, m);
                sent.push((t as i16, 0, Input::QuickMove, changed, m.carried.clone()));
                before = menu_items(m);
            };
            Some(
                m.quick_move_all_each(env, clicked, moved, &mut each)
                    .is_ok(),
            )
        });
        self.send_clicks(container, sent);
    }
    pub(super) fn send_clicks_body(&mut self, container: i32, clicks: Vec<Predicted>) {
        if self
            .detached_menu()
            .is_some_and(|detached| container == detached.container)
        {
            return;
        }
        // A result the engine claims to have changed is the one the server
        // agrees to (`click_agreed`), so it sends none: keep it. A result the
        // engine doesn't claim (a recipe it doesn't know) the server sends.
        if matches!(
            self.remote_menu().1.as_str(),
            "inventory" | "minecraft:crafting"
        ) && let Some(r) = self.remote.as_mut()
        {
            for (.., changed, _) in &clicks {
                if let Some((_, result)) = changed.iter().find(|(slot, _)| *slot == 0) {
                    r.craft_result = result.clone();
                }
            }
        }
        let state = self
            .remote
            .as_ref()
            .map_or(0, |r| r.state_id_for(container));
        let hashed = |g: &Self, s: &Option<ItemStack>| g.hashed_stack(s);
        for (slot, button, input, changed, carried) in clicks {
            let changed = changed.iter().map(|(i, s)| (*i, hashed(self, s))).collect();
            let carried = hashed(self, &carried);
            self.send(S::ContainerClick(play::ContainerClick {
                container,
                state,
                slot,
                button: button as i8,
                input: input_ordinal(input),
                changed,
                carried,
            }));
        }
    }
    /// The server's open menu is the inventory or a chest-like container
    /// (chests, barrels, ender chests: `generic_9xN`; a chest on a jukebox;
    /// shulker boxes).
    pub(super) fn remote_storage_open_body(&self) -> bool {
        match self.remote.as_ref().and_then(|r| r.menu.as_ref()) {
            None => true,
            Some((_, name)) => {
                name == "inventory"
                    || horizon_client::containers::chest_menu_rows(name).is_some()
                    || name == "minecraft:shulker_box"
            }
        }
    }
    /// A click outside a server's window (slot -999): predicted like
    /// `MultiPlayerGameMode.handleContainerInput` (the carried stack after
    /// `doClick`; the server drops the stack and swings the hand).
    pub(super) fn remote_throw_body(&mut self, right: bool, input: horizon_client::menu::Input) {
        use horizon_client::menu::Input;
        let container = self
            .remote
            .as_ref()
            .and_then(|r| r.menu.as_ref())
            .map_or(0, |m| m.0);
        if input == Input::Pickup
            && let Some(c) = self.carried.as_mut()
        {
            if right && c.count > 1 {
                c.count -= 1;
            } else {
                self.carried = None;
            }
            self.swing_arm();
        }
        let carried = self.hashed_stack(&self.carried);
        let state = self
            .remote
            .as_ref()
            .map_or(0, |r| r.state_id_for(container));
        self.send(S::ContainerClick(play::ContainerClick {
            container,
            state,
            slot: -999,
            button: i8::from(right),
            input: if input == Input::Throw { 4 } else { 0 },
            changed: Vec::new(),
            carried,
        }));
    }
    /// `CreativeModeInventoryScreen.slotClicked` outside the window: the server knows nothing of
    /// a stack picked from the creative screen, so the carried stack (an item tab's right click:
    /// one of it) is dropped through `handleCreativeModeItemDrop`, a SetCreativeModeSlot to slot
    /// -1, and the hand swings as `Player.drop` predicts.
    pub(super) fn remote_creative_drop_body(&mut self, right: bool) {
        if self.local_throw_limit() == Some(0) {
            return;
        }
        let one = right && !self.creative_inventory_open();
        let Some(carried) = self.carried.as_mut() else {
            return;
        };
        let thrown = if one && carried.count > 1 {
            carried.count -= 1;
            ItemStack {
                count: 1,
                ..carried.clone()
            }
        } else {
            self.carried.take().expect("carried")
        };
        self.remote_creative_throw(thrown);
    }
    /// `MultiPlayerGameMode.handleCreativeModeItemDrop`: a stack thrown out of the creative
    /// screen goes to the server as a SetCreativeModeSlot to slot -1, which drops it from the
    /// player's hand; the client only swings (`Player.drop` on a client).
    pub(super) fn remote_creative_throw_body(&mut self, thrown: ItemStack) {
        if !self.instabuild()
            || self.screen == Screen::Inventory
            || self.local_throw_limit() == Some(0)
            || thrown.count == 0
            || &*thrown.item == "minecraft:air"
        {
            return;
        }
        self.swing_arm();
        if self.send_creative_slot(-1, Some(thrown))
            && let Some(remote) = &mut self.remote
        {
            remote.creative_drops += DROP_COST;
        }
    }
    pub(super) fn remote_close_container_body(&mut self) {
        let id = self
            .remote
            .as_ref()
            .and_then(|r| r.menu.as_ref().map(|m| m.0))
            .unwrap_or(0);
        self.send(S::ContainerClose(play::ContainerClose { container: id }));
        self.remote_close_local();
    }
    /// `ClientPacketListener.handleRespawn`: `if (oldPlayer.hasContainerOpen())
    /// oldPlayer.closeContainer()` — sends `ServerboundContainerClose` once for
    /// an open server container (window != 0) and clears the client menu state.
    pub(in crate::game) fn remote_close_open_container(&mut self) {
        if self
            .remote
            .as_ref()
            .is_some_and(|r| r.menu.as_ref().is_some_and(|(id, _)| *id != 0))
        {
            self.remote_close_container();
        }
    }
    /// `MultiPlayerGameMode.handleInventoryButtonClick`: button `button` of
    /// the menu the server opened goes to it (`ContainerButtonClick`), whose
    /// menu decides what it does (`clickMenuButton`). No sound: that is the
    /// screen's. False while no such menu is open.
    pub(super) fn remote_button_click_body(&self, button: i32) -> bool {
        if self.detached_menu().is_some() {
            // The menu the shown mod screen was over is closed: its button
            // sends are refused, as its slot sends are.
            return false;
        }
        let Some(container) = self
            .remote
            .as_ref()
            .and_then(|r| r.menu.as_ref())
            .map(|(w, _)| *w)
        else {
            return false;
        };
        self.send(S::ContainerButtonClick(play::ContainerButtonClick {
            container,
            button,
        }));
        true
    }
    pub(super) fn remote_reject_container_body(&mut self, container: i32) {
        let was_mod_over_menu = self.mod_screen_menu().is_some();
        self.remote_close_local();
        if self.screen == Screen::Inventory || was_mod_over_menu {
            self.set_screen(Screen::Playing);
            self.capture(true);
        }
        self.send(S::ContainerClose(play::ContainerClose { container }));
    }
    /// Detaches the open menu for a shown mod screen (`Screen::Mod`): a
    /// copy of its window id and type and its title, taken before
    /// `remote_close_local` clears the live menu. The screen's reads and
    /// title are served from it while the screen stays up (a
    /// `screen_opening` veto kept it, or during that vetoed close itself);
    /// gameplay keeps treating the menu as closed, and the snapshot drops
    /// when the screen is removed.
    fn detached_snapshot(&self) -> Option<DetachedMenu> {
        if self.screen != Screen::Mod {
            return None;
        }
        let r = self.remote.as_ref()?;
        let (container, menu) = r.menu.as_ref()?;
        Some(DetachedMenu {
            container: *container,
            menu: menu.clone(),
            title: r.menu_title.clone(),
            title_snapshot: r.menu_title_snapshot.clone(),
        })
    }
    /// The detached menu a shown mod screen reads its identity and title
    /// from: only while `Screen::Mod` is showing and no live menu has
    /// replaced the closed one (a live menu's own reads win, and submits
    /// against it go ahead).
    pub(in crate::game) fn detached_menu(&self) -> Option<&DetachedMenu> {
        if self.screen != Screen::Mod {
            return None;
        }
        // Only against this connection's cleared menu: no connection (left
        // or not yet made) has no menu this snapshot could be served for.
        if !self
            .remote
            .as_ref()
            .is_some_and(|r| r.menu.as_ref().is_none())
        {
            return None;
        }
        self.mod_screen_detached_menu.as_ref()
    }
    /// `LocalPlayer.clientSideCloseContainer`: the menu goes back to the
    /// inventory's (`Player.closeContainer`), then `Gui.setScreen(null)` takes
    /// down whatever screen is open, whichever window the server named. Each
    /// screen goes as its `removed` lets it go, not as its own close (Escape)
    /// would: no packet a close would send, no return to a parent screen. A
    /// sign editor sends its text (`AbstractSignEditScreen.removed`), the chat
    /// keeps its draft (INTERRUPTED), the Advancements screen tells the server
    /// it closed, and a dead player gets a new death screen instead of none.
    /// Horizon's own screens (a mod's, the HUD editor, Studio, the emote wheel)
    /// close as a Java mod's screen would; the HUD editor keeps its layout.
    pub(super) fn remote_client_side_close_container(&mut self) {
        // Before the close clears the menu: if a mod's screen is showing
        // over it, capture its identity and title for that screen, whose
        // reads must outlive the menu while it stays up.
        // `remote_close_local` drops any detached snapshot (a replacement
        // or a non-detaching close must not resurrect it later), so the
        // captured one is stored after it; a repeated close with no live
        // menu left keeps the snapshot already detached.
        let detached = self.detached_snapshot();
        let prior = self.mod_screen_detached_menu.take();
        self.remote_close_local();
        self.mod_screen_detached_menu = detached.or(prior);
        let before = self.screen;
        let overlay = self.screen_over_playing() || self.ui.chat_screen.is_some();
        if before == Screen::Playing && !overlay {
            // No screen is open: `setScreen(null)` has nothing to take down.
            return;
        }
        // The screens kept beside `Screen` are vanilla's `Minecraft.screen`
        // too: a dialog (its waiting and warning screens with it), the
        // prompts (their callbacks don't run), a book or lectern, the sign
        // editor, and the chat a dialog or prompt opened over.
        self.close_dialogs();
        self.link_prompt = None;
        self.command_prompt = None;
        self.server_packs.prompt = None;
        self.book = None;
        if self.sign_edit.is_some() {
            self.close_sign_editor();
        }
        if before == Screen::Dead {
            // `Gui.setScreen(null)` for a dying player: a new DeathScreen,
            // its buttons waiting again (`DeathScreen.init`).
            self.close_chat_interrupted();
            self.ui.death_confirm = None;
            return;
        }
        self.set_screen(Screen::Playing);
        if self.screen == before && before != Screen::Playing {
            // A mod's `screen_opening` kept the screen, and a kept chat its box.
            return;
        }
        self.close_chat_interrupted();
        match before {
            Screen::Inventory | Screen::Creative => self.mod_browser_closed(),
            Screen::Paused => self.pause_focus = None,
            Screen::Options => {
                // OptionsSubScreen.removed: `Options.save`.
                self.settings.save(&Self::options_path());
                self.panel.recipes_settings_return = None;
                self.options_to_world_options = false;
                self.dragging = false;
            }
            Screen::WorldOptions => {
                self.world_options = None;
                self.options_to_world_options = false;
            }
            Screen::Advancements => self.advancements_removed(),
            Screen::Win => {
                // Only `removed`: `onFinished`'s respawn is the screen's own close.
                let _ = self.win_screen_removed();
            }
            Screen::GameModeSwitcher => self.gamemode_switcher = None,
            Screen::CommandBlock => self.command_block_screen = None,
            Screen::BlockEditor => self.block_editor = None,
            Screen::DebugOptions => self.debug_options = None,
            Screen::Mod => {
                self.native_mod_screen = None;
                self.native_replaced_screen = None;
                self.native_mod_screen_menu = None;
                // The screen is actually removed now: its detached menu
                // drops with it. (Kept by a veto, the early return above
                // leaves both up until a later close removes them.)
                self.mod_screen_detached_menu = None;
            }
            Screen::Overlay(id) => self.overlay_dismissed(id),
            Screen::HudEditor => {
                self.pvp.editor = None;
                self.settings.save(&Self::options_path());
            }
            Screen::TouchEditor => {
                if self.touch_editor_state.as_ref().is_some_and(|e| e.edited) {
                    self.save_touch_settings();
                }
                self.touch_editor_state = None;
            }
            Screen::Playing
            | Screen::Chat
            | Screen::Dead
            | Screen::Stats
            | Screen::Friends
            | Screen::Social
            | Screen::ServerLinks
            | Screen::ConfirmLink
            | Screen::DialogWarning
            | Screen::DemoIntro => {}
        }
        if self.screen == Screen::Playing {
            self.capture(true);
        }
    }
    /// An open chat goes with the INTERRUPTED reason: its text stays the draft.
    fn close_chat_interrupted(&mut self) {
        if self.ui.chat_screen.is_some() {
            self.chat_screen_interrupted();
            self.ui.in_bed_chat = false;
        }
    }
    pub(super) fn remote_close_local_body(&mut self) {
        // `Gui.setScreen` clears the focus of the screen it takes down: the
        // container's keyboard focus must not outlive it (a Tab bound to the
        // inventory moves the focus and closes the container in one press).
        self.pad_clear_focus();
        self.recipe_ui.reset_screen();
        // Any menu detached for a shown mod screen is stale now: the
        // server-close path stores its fresh capture after this, every
        // other close or replacement leaves it dropped.
        self.native_mod_screen_menu = None;
        if self.native_replaced_screen == Some(ReplacedScreen::Stock(Screen::Inventory)) {
            self.native_replaced_screen = None;
        }
        self.mod_screen_detached_menu = None;
        if let Some(r) = self.remote.as_mut() {
            r.menu.set(None);
            r.menu_state_id = 0;
            r.set_menu_title(None);
            r.craft_result = None;
        }
        self.mount_menu_reset();
        // The client's menu has no level access: what it holds is the server's.
        self.station = None;
        // AbstractContainerMenu.removed: the server gives the grid and the
        // carried stack back to the inventory and syncs it; the copies here
        // are stale the moment the window closes.
        self.craft_grid.fill(None);
        self.carried = None;
        self.craft_size = 2;
        if let Some(key) = self.container.take() {
            // Server containers stay renderable but lose their copied slots.
            if let Some(entity) = self.world.block_entities.get_mut(&key) {
                for s in entity.slots_mut() {
                    *s = None;
                }
            }
        }
    }
    /// A server's trading window (MerchantScreen over a ClientSideMerchant).
    pub(super) fn remote_open_merchant_body(
        &mut self,
        container: i32,
        title: String,
        text: horizon_client::text::Text,
    ) {
        self.remote_close_local();
        self.book = None;
        self.mod_screen = None;
        if let Some(r) = self.remote.as_mut() {
            r.menu
                .set(Some((container, "minecraft:merchant".to_owned())));
            r.menu_state_id = 0;
            r.set_menu_title(Some(text.clone()));
        }
        let mut session = horizon_client::merchant::Session::new(Vec::new(), true);
        session.client_side = true;
        self.open_remote_merchant(session, (!title.is_empty()).then_some(text));
        self.note_server_menu();
    }
    /// The server opened a menu: a new screen, unless a mod kept or opened another instead.
    pub(in crate::game) fn note_server_menu(&mut self) {
        let redirected = std::mem::take(&mut self.screen_state.inventory_redirected);
        self.screen_state.menu_opened |= self.screen == Screen::Inventory && !redirected;
    }
    /// ClientboundMerchantOffersPacket.
    pub(super) fn remote_merchant_offers_body(&mut self, p: play::MerchantOffers) {
        if self.open_menu_name(p.container) != "minecraft:merchant" {
            return;
        }
        let cost = |g: &Self, c: &play::NetCost| {
            g.to_stack(&Some(c.clone().into()))
                .map(|stack| horizon_client::merchant::ItemCost { stack })
        };
        let offers: Vec<_> = p
            .offers
            .iter()
            .filter_map(|o| {
                let mut offer = horizon_client::merchant::MerchantOffer {
                    base_cost_a: cost(self, &o.cost_a)?,
                    cost_b: match &o.cost_b {
                        Some(b) => Some(cost(self, b)?),
                        None => None,
                    },
                    result: self.to_stack(&Some(o.result.clone()))?,
                    uses: o.uses,
                    max_uses: o.max_uses,
                    reward_exp: true,
                    special_price_diff: o.special_price,
                    demand: o.demand,
                    price_multiplier: o.price_multiplier,
                    xp: o.xp,
                };
                // setToOutOfStock.
                if o.out_of_stock {
                    offer.uses = offer.max_uses;
                }
                Some(offer)
            })
            .collect();
        if let Some(m) = self.station.as_mut().and_then(|s| s.merchant.as_mut()) {
            m.session.offers = offers;
            m.session.level = p.level;
            m.session.xp = p.xp;
            m.session.villager = p.show_progress;
        }
    }
    /// ClientboundOpenScreenPacket for the menus Horizon draws.
    pub(super) fn remote_open_screen_body(&mut self, p: play::OpenScreen) {
        // A new RecipeBookComponent owns fresh ghost slots and an overlay,
        // even when the server replaces a menu without a close packet.
        self.recipe_ui.reset_screen();
        let menu = self
            .remote
            .as_ref()
            .and_then(|r| {
                r.builtin
                    .get("minecraft:menu")?
                    .name(p.menu)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let target = self
            .remote
            .as_mut()
            .and_then(|r| r.use_target.take())
            .map(|t| (t[0], t[1], t[2]));
        // The server names a mod menu's block itself: it, not the last
        // clicked block, is the one the menu is of. Only for this window:
        // any other's is stale.
        let extra = self
            .remote
            .as_mut()
            .and_then(|r| r.menu_extra.take())
            .filter(|e| e.window == p.container);
        let target = extra
            .as_ref()
            .map_or(target, |e| e.pos.map(|p| (p[0], p[1], p[2])));
        if menu == "minecraft:lectern" {
            // LecternScreen: the book and page come in the menu's content and data.
            self.remote_close_local();
            self.book = None;
            self.mod_screen = None;
            if let Some(r) = self.remote.as_mut() {
                r.menu.set(Some((p.container, menu)));
                r.menu_state_id = 0;
                r.set_menu_title(None);
            }
            // A menu whose screen opens replaces a dialog, as below.
            self.close_dialogs();
            self.remote_open_lectern(target.unwrap_or_default());
            return;
        }
        if let Some(kind) = Self::remote_station_kind(&menu) {
            let title = menu_title(&p.title);
            let pos = target.map_or([0, 0, 0], |t| [t.0, t.1, t.2]);
            self.remote_close_local();
            self.book = None;
            self.mod_screen = None;
            self.close_dialogs();
            self.remote_open_station(p.container, menu, kind, title, pos);
            return;
        }
        if menu == "minecraft:merchant" {
            // A trading window: its offers follow in a MerchantOffers packet.
            let title = plain(
                &p.title,
                &self
                    .remote
                    .as_ref()
                    .map(|r| r.lang.clone())
                    .unwrap_or_default(),
            );
            self.close_dialogs();
            self.remote_open_merchant(p.container, title, menu_title(&p.title));
            return;
        }
        let mod_type = horizon_client::containers::mod_menu_type(&menu);
        let chest_rows = horizon_client::containers::chest_menu_rows(&menu);
        let entity = match menu.as_str() {
            _ if let Some(rows) = chest_rows => Some(BlockEntity::Chest(vec![None; rows * 9])),
            "minecraft:crafting" => None,
            "minecraft:furnace" | "minecraft:blast_furnace" | "minecraft:smoker" => {
                let kind = match menu.as_str() {
                    "minecraft:blast_furnace" => FurnaceKind::BlastFurnace,
                    "minecraft:smoker" => FurnaceKind::Smoker,
                    _ => FurnaceKind::Furnace,
                };
                Some(BlockEntity::Furnace(Furnace {
                    kind,
                    items: [None, None, None],
                    lit_remaining: 0,
                    lit_total: 0,
                    cooking_timer: 0,
                    cooking_total: 0,
                    speed: 1.0,
                    recipes_used: std::collections::HashMap::new(),
                }))
            }
            // HopperMenu, and DispenserMenu (MenuType.GENERIC_3x3: dispensers
            // and droppers).
            "minecraft:hopper" => Some(BlockEntity::Chest(vec![None; 5])),
            // BrewingStandMenu: its times come in ContainerSetData.
            "minecraft:brewing_stand" => Some(BlockEntity::Brewing(Box::new(
                horizon_client::brewing::BrewingStand::new(),
            ))),
            "minecraft:generic_3x3" => Some(BlockEntity::Chest(vec![None; 9])),
            // CrafterMenu: the disabled slots and triggered come in ContainerSetData.
            "minecraft:crafter_3x3" => Some(BlockEntity::Crafter(Default::default())),
            "minecraft:shulker_box" => Some(BlockEntity::Chest(vec![None; 27])),
            // A content mod's menu type: its container's slots, which its
            // mod's screen places.
            _ if mod_type.is_some() => Some(BlockEntity::Mod(Box::new(
                horizon_client::containers::ModBlockEntity::new(
                    String::new(),
                    horizon_client::containers::ModBlockEntityFields {
                        items: vec![None; mod_type.map_or(0, |t| t.slots)],
                        ..Default::default()
                    },
                ),
            ))),
            _ => {
                // Unsupported menu: tell the server we closed it.
                self.remote_reject_container(p.container);
                self.add_chat_line(
                    horizon_client::text::Text::literal(format!(
                        "(Horizon cannot show {menu} screens yet)"
                    )),
                    horizon_client::chat::ChatSource::Client,
                );
                return;
            }
        };
        // `MenuScreens.create` ends in `Gui.setScreen`: the menu's screen replaces a dialog
        // (and its waiting or warning screen), it does not open under it.
        self.remote_close_local();
        self.book = None;
        self.mod_screen = None;
        self.close_dialogs();
        let title = menu_title(&p.title);
        if let Some(r) = self.remote.as_mut() {
            r.menu.set(Some((p.container, menu.clone())));
            r.menu_state_id = 0;
            r.set_menu_title(Some(title));
        }
        self.craft_size = if menu == "minecraft:crafting" { 3 } else { 2 };
        self.container = None;
        if let Some(entity) = entity {
            // The clicked block shows the menu when it holds that container;
            // an ender chest's or a double chest's slots are no one block's,
            // so they go under a key no block has.
            let holds = |k: &(i32, i32, i32)| {
                let name = &self.res.facts().get(self.world.block(k.0, k.1, k.2)).name;
                BlockEntity::for_block(name).is_some_and(|e| {
                    e.id() == entity.id() && e.slots().len() == entity.slots().len()
                })
            };
            let key = target.filter(holds).unwrap_or((i32::MIN, 0, 0));
            self.world.block_entities.insert(key, entity);
            self.container = Some(key);
            // A server that negotiated menu-extra sends the block's position
            // when it opens a mod block's screen. Only legacy connections still
            // infer a screen's block from a click when the payload is absent.
            let uses_menu_origins = self
                .remote
                .as_ref()
                .is_some_and(|r| r.registries.menu_extra_revision > 0);
            let layout_target = if uses_menu_origins && extra.is_none() {
                None
            } else {
                target
            };
            let opened = self.open_native_screen(key, layout_target, p.container, &menu, extra);
            // A mod menu type shows through its mod's screen only: without one
            // (`MenuScreens.create` finds no screen) the window closes again.
            if opened.is_err() || (self.mod_screen.is_none() && mod_type.is_some()) {
                self.world.block_entities.remove(&key);
                self.container = None;
                if let Some(r) = self.remote.as_mut() {
                    r.menu.set(None);
                    r.set_menu_title(None);
                }
                self.send(S::ContainerClose(play::ContainerClose {
                    container: p.container,
                }));
                return;
            }
        }
        let was_touch_editor = self.screen == Screen::TouchEditor;
        self.set_screen(Screen::Inventory);
        if was_touch_editor && self.screen != Screen::TouchEditor {
            // The container replaced the editor: save an unfinished drag
            // and drop the editor state (a veto keeps both).
            if self.touch_editor_state.as_ref().is_some_and(|e| e.edited) {
                self.save_touch_settings();
            }
            self.touch_editor_state = None;
        }
        self.capture(false);
        self.note_server_menu();
    }
    /// `ClientPacketListener.handleMountScreenOpen`: a horse's or llama's
    /// inventory, with every chest column the packet supplied. For another
    /// entity (or none) vanilla sets no screen and no menu, leaving the
    /// player's open screen as it was; Horizon answers with a close for
    /// this packet's container only, so the server does not keep a window
    /// the client never showed, and the local menu is not closed.
    pub(super) fn remote_open_mount_body(&mut self, p: play::MountScreenOpen) {
        let columns = super::super::mount_menu::remote_mount_columns(p.columns);
        // Captured before `open_remote_mount_menu`: showing the mount menu
        // already drops `self.container`, but the prior container's copied
        // block-entity slots still need clearing (as `remote_close_local_body` does).
        let prior_container = self.container;
        if !self.open_remote_mount_menu(p.entity as u32, columns) {
            self.send(S::ContainerClose(play::ContainerClose {
                container: p.container,
            }));
            return;
        }
        // Clear any prior screen/container/station state without resetting the new mount menu.
        self.pad_clear_focus();
        self.recipe_ui.reset_screen();
        // This path never calls `remote_close_local`, which drops a
        // detached menu; the mount menu replaces any prior one.
        self.native_mod_screen_menu = None;
        self.mod_screen_detached_menu = None;
        self.station = None;
        self.book = None;
        self.mod_screen = None;
        self.craft_grid.fill(None);
        self.carried = None;
        self.craft_size = 2;
        if let Some(key) = prior_container
            && let Some(entity) = self.world.block_entities.get_mut(&key)
        {
            for s in entity.slots_mut() {
                *s = None;
            }
        }
        // `handleMountScreenOpen` sets the mount's inventory screen, over a dialog too.
        self.close_dialogs();
        if let Some(r) = self.remote.as_mut() {
            r.menu
                .set(Some((p.container, format!("{MOUNT_MENU}{columns}"))));
            r.menu_state_id = 0;
            r.craft_result = None;
            r.set_menu_title(None);
        }
        self.note_server_menu();
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{connect_menu_test, spawn_menu_test};
    use crate::game::{Game, Screen, native_entity_refs::tests::with_game};
    use horizon_client::{items::ItemStack, menu::Input};
    use horizon_protocol::{
        connection::ConnReader,
        packets::{
            Empty,
            play::{self, Clientbound as C, Serverbound as S},
        },
    };

    // End the batch with an ordered packet, so absence never depends on a timeout.
    fn creative_edits(game: &Game<'_>, reader: &mut ConnReader) -> Vec<(i16, i32)> {
        game.send(S::ClientTickEnd(Empty));
        let mut edits = Vec::new();
        loop {
            let (id, body) = reader.recv().unwrap();
            match S::decode(id, &body).unwrap() {
                S::ClientTickEnd(_) => return edits,
                S::SetCreativeModeSlot(p) => edits.push((p.slot, p.item.map_or(0, |s| s.count))),
                _ => {}
            }
        }
    }

    fn creative_player(game: &mut Game<'_>) -> play::SpawnInfo {
        let spawn = spawn_menu_test(game);
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [0.5, 65.0, 0.5],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
        }))
        .unwrap();
        game.set_mode_id(1);
        game.screen = Screen::Creative;
        game.remote.as_mut().unwrap().loaded_sent = true;
        game.remote_synced();
        spawn
    }

    #[test]
    #[ignore = "daily"]
    fn creative_drop_limit_preserves_the_cursor_and_slot_until_a_player_tick() {
        with_game(|game| {
            let (mut reader, _writer) = connect_menu_test(game);
            let mut spawn = creative_player(game);
            game.inventory[0] = Some(ItemStack::new("minecraft:stone", 5));
            game.remote_synced();
            game.carried = Some(ItemStack::new("minecraft:dirt", 64));
            for _ in 0..63 {
                game.throw_click(true, Input::Pickup);
            }
            assert!(game.click_open_inventory(Some(0), 0, Input::Throw));
            let mut expected = vec![(-1, 1); 64];
            expected.push((36, 4));
            assert_eq!(creative_edits(game, &mut reader), expected);

            game.throw_click(false, Input::Pickup);
            assert!(game.click_open_inventory(Some(0), 1, Input::Throw));
            assert_eq!(game.carried, Some(ItemStack::new("minecraft:dirt", 1)));
            game.carried = None;
            assert!(game.click_open_inventory(Some(0), 0, Input::Throw));
            assert_eq!(
                game.inventory[0],
                Some(ItemStack::new("minecraft:stone", 4))
            );
            assert!(creative_edits(game, &mut reader).is_empty());

            // Outside the creative screen only the prediction is gated.
            game.screen = Screen::Inventory;
            assert!(game.click_open_inventory(Some(0), 0, Input::Throw));
            let (id, body) = reader.recv().unwrap();
            let S::ContainerClick(click) = S::decode(id, &body).unwrap() else {
                panic!("expected an ordinary container click");
            };
            assert_eq!((click.slot, click.input), (36, 4));
            assert!(click.changed.is_empty());
            game.screen = Screen::Creative;

            // 1280 -> 1279 permits one more, then 1299 needs twenty more ticks.
            game.tick_remote_player(true, false).unwrap();
            for _ in 0..2 {
                assert!(game.click_open_inventory(Some(0), 0, Input::Throw));
            }
            assert_eq!(creative_edits(game, &mut reader), [(-1, 1), (36, 3)]);
            for _ in 0..19 {
                game.tick_remote_player(true, false).unwrap();
            }
            assert!(game.click_open_inventory(Some(0), 0, Input::Throw));
            assert!(creative_edits(game, &mut reader).is_empty());
            game.tick_remote_player(true, false).unwrap();
            assert!(game.click_open_inventory(Some(0), 1, Input::Throw));
            assert_eq!(creative_edits(game, &mut reader), [(-1, 3), (36, 0)]);

            spawn.game_type = 1;
            game.handle_packet(C::Respawn(play::Respawn { spawn, keep: 3 }))
                .unwrap();
            game.screen = Screen::Creative;
            game.carried = Some(ItemStack::new("minecraft:stone", 5));
            game.throw_click(false, Input::Pickup);
            assert_eq!(creative_edits(game, &mut reader), [(-1, 5)]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn creative_drop_and_slot_edits_follow_connection_features() {
        use std::sync::Arc;

        with_game(|game| {
            let (mut reader, _writer) = connect_menu_test(game);
            creative_player(game);
            let mut items = game.items().clone();
            Arc::make_mut(&mut items.items)
                .get_mut("minecraft:stone")
                .unwrap()
                .required_features = vec!["minecraft:redstone_experiments".into()];
            game.server_items = Some(Arc::new(items));
            game.level.enabled_features = [
                "minecraft:vanilla".to_string(),
                "minecraft:redstone_experiments".to_string(),
            ]
            .into();
            let stone = ItemStack::new("minecraft:stone", 2);
            game.inventory[0] = Some(stone.clone());
            game.send_creative_slots();
            game.inventory[1] = Some(stone.clone());
            game.remote_send_state(0);
            game.carried = Some(stone.clone());
            game.throw_click(true, Input::Pickup);
            assert!(creative_edits(game, &mut reader).is_empty());

            game.remote.as_mut().unwrap().features = game.level.enabled_features.clone();
            game.inventory[2] = Some(stone);
            game.send_creative_slots();
            game.throw_click(false, Input::Pickup);
            assert_eq!(creative_edits(game, &mut reader), [(38, 2), (-1, 1)]);
            game.carried = Some(ItemStack::new("minecraft:dirt", 63));
            for _ in 0..63 {
                game.throw_click(true, Input::Pickup);
            }
            assert_eq!(creative_edits(game, &mut reader), vec![(-1, 1); 63]);
        });
    }

    /// `ClientPacketListener.handlePlayerCombatKill` opens the death screen without
    /// closing an open container menu, and `handleRespawn` closes it once for its
    /// window id before building the replacement player.
    #[test]
    #[ignore = "daily"]
    fn death_leaves_open_container_and_respawn_closes_it_once() {
        use horizon_core::nbt::Tag;

        with_game(|game| {
            let (mut reader, _writer) = connect_menu_test(game);
            let spawn = spawn_menu_test(game);
            reader
                .set_read_timeout(Some(std::time::Duration::from_millis(50)))
                .unwrap();
            let closed_windows = |reader: &mut horizon_protocol::connection::ConnReader| {
                let mut windows = Vec::new();
                while let Ok((id, body)) = reader.recv() {
                    if let Ok(S::ContainerClose(close)) = S::decode(id, &body) {
                        windows.push(close.container);
                    }
                }
                windows
            };
            let chest = game
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:menu")
                .unwrap()
                .id("minecraft:generic_9x3")
                .unwrap();
            closed_windows(&mut reader);

            for with_chat in [false, true] {
                // After a respawn the replacement body needs its position
                // too, before it can open chat or receive a death screen.
                game.handle_packet(C::PlayerPosition(play::PlayerPosition {
                    teleport: 1,
                    position: [0.5, 65.0, 0.5],
                    delta: [0.0; 3],
                    yaw: 0.0,
                    pitch: 0.0,
                    relatives: 0,
                }))
                .unwrap();
                assert!(game.player.is_some());
                game.handle_packet(C::OpenScreen(play::OpenScreen {
                    container: 12,
                    menu: chest,
                    title: Tag::String("Chest".into()),
                }))
                .unwrap();
                assert_eq!(game.screen, Screen::Inventory);
                assert_eq!(
                    game.remote
                        .as_ref()
                        .and_then(|r| r.menu.as_ref().map(|(id, _)| *id)),
                    Some(12)
                );
                if with_chat {
                    game.begin_chat_screen("draft", false);
                    assert_eq!(game.screen, Screen::Chat);
                }
                // Death opens the death screen without closing the open chest.
                game.handle_packet(C::PlayerCombatKill(play::PlayerCombatKill {
                    id: 7,
                    message: Tag::String("died".into()),
                }))
                .unwrap();
                assert_eq!(game.screen, Screen::Dead);
                assert!(
                    closed_windows(&mut reader).is_empty(),
                    "death sends no ContainerClose (with_chat={with_chat})"
                );
                // Respawn closes the open chest once for its window id.
                game.handle_packet(C::Respawn(play::Respawn {
                    spawn: spawn.clone(),
                    keep: 0,
                }))
                .unwrap();
                assert_eq!(
                    closed_windows(&mut reader),
                    vec![12],
                    "respawn closes the chest once (with_chat={with_chat})"
                );
                assert!(game.remote.as_ref().unwrap().menu.as_ref().is_none());
                assert_eq!(game.screen, Screen::Playing);
            }

            // Respawning with no container open sends no ContainerClose.
            game.handle_packet(C::Respawn(play::Respawn { spawn, keep: 0 }))
                .unwrap();
            assert!(closed_windows(&mut reader).is_empty());
        });
    }
}
