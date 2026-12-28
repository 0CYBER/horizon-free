//! Keys and mouse buttons over an open container screen: hotbar and pick keys, modifier keys,
//! drags, throws and the press/release of a slot click.
use super::*;

/// Q throws the whole stack with Control down: the same modifier word the
/// screens read (`has_control_down`), never a latched sprint toggle.
pub(super) fn drop_whole_stack(modifiers: winit::keyboard::ModifiersState) -> bool {
    modifiers.control_key()
}

impl Game<'_> {
    /// `CreativeModeInventoryScreen.keyPressed` on the search tab: a hotbar
    /// key over a slot swaps before the search box sees it.
    pub(super) fn search_tab_hotbar_key(&mut self, code: KeyCode) -> bool {
        use horizon_client::creative::{Hover, search_key_swaps};
        let numeric = HOTBAR_DIGITS.contains(&code) || NUMERIC_KEYS.contains(&code);
        if !numeric {
            return false;
        }
        let Some(key) = self.settings.keys.container_hotbar_key(code) else {
            return false;
        };
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return false;
        };
        let batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        let hover = match self.slot_at(&batch, self.cursor.input().0, self.cursor.input().1) {
            None => Hover::Nothing,
            Some(slot) if slot >= Creative::DISPLAY => Hover::Display {
                filled: self
                    .creative_screen
                    .display_window(&self.pack.names)
                    .stack(slot)
                    .is_some(),
            },
            Some(_) => Hover::Slot,
        };
        search_key_swaps(numeric, true, hover, self.carried.is_some()) && self.inventory_hotkey(key)
    }
    /// Number keys, F and Q over a slot of the open menu: SWAP with a hotbar
    /// slot or the off hand, THROW one or the whole stack.
    pub(super) fn inventory_hotkey(&mut self, key: KeyCode) -> bool {
        use horizon_client::container_screen::{HotbarKey, hotbar_swap};
        use horizon_client::menu::Input;
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return false;
        };
        let batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        let Some(slot) = self.slot_at(&batch, self.cursor.input().0, self.cursor.input().1) else {
            return false;
        };
        let hotbar = HOTBAR_DIGITS
            .iter()
            .position(|k| *k == key)
            .map(HotbarKey::Slot)
            .or((key == KeyCode::KeyF).then_some(HotbarKey::Offhand));
        // checkHotbarKeyPressed refuses the swap while the cursor carries a
        // stack; the drop below is the next arm of keyPressed, which the menu
        // itself leaves to an empty hand.
        let done = if let Some(button) = hotbar_swap(hotbar, self.carried.is_none()) {
            self.click_open_inventory(Some(slot), button, Input::Swap)
        } else if key == KeyCode::KeyQ {
            let all = drop_whole_stack(self.modifiers);
            self.click_open_inventory(Some(slot), i32::from(all), Input::Throw)
        } else {
            false
        };
        if done && let Some(key) = self.container {
            self.container_changed(key);
        }
        done
    }
    /// The pick block key bound to a keyboard key, over a slot of the open
    /// menu (`AbstractContainerScreen.keyPressed`): `CLONE` with button 0. The
    /// search tab's box takes the key instead.
    pub(super) fn inventory_pick_key(&mut self) {
        let menu = (self.screen == Screen::Inventory
            || (self.screen == Screen::Creative && !self.creative_screen.tab().search))
            && !self.dialog_open();
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return;
        };
        let batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        let Some(slot) = self
            .slot_at(&batch, self.cursor.input().0, self.cursor.input().1)
            .filter(|_| menu)
        else {
            return;
        };
        if self.click_open_inventory(Some(slot), 0, horizon_client::menu::Input::Clone)
            && let Some(key) = self.container
        {
            self.container_changed(key);
        }
    }
    /// Which mod slot `slot` names now, as the server's snapshot knows it.
    fn extra_slot_identity(&self, slot: Option<usize>) -> Option<(String, i64)> {
        let extra = self.inventory_extra_slot(slot?)?;
        Some((
            extra.id.clone(),
            self.remote.as_ref()?.inventory_extra_generation,
        ))
    }
    /// Remembers the mod slot a press landed on, for its release.
    pub(in crate::game) fn note_extra_press(&mut self, slot: Option<usize>) {
        if self.inv_clicks.quick_crafting().is_some() {
            return;
        }
        let pressed = self.extra_slot_identity(slot);
        if let Some(remote) = self.remote.as_mut() {
            remote.inventory_extra_press = pressed;
        }
    }
    /// Whether a release over `slot` must click nothing: the mod slot under the pointer, or
    /// the one the press landed on, is not the same one. `dragged` is a quick craft drag that
    /// collected slots.
    pub(in crate::game) fn extra_release_refused(
        &mut self,
        slot: Option<usize>,
        dragged: bool,
    ) -> bool {
        let released = self.extra_slot_identity(slot);
        let pressed = self
            .remote
            .as_mut()
            .and_then(|remote| remote.inventory_extra_press.take());
        !dragged && pressed != released
    }
    /// The plain inventory mouse press: starts a quick craft drag when a
    /// stack is held, else the normal click. A double click gathers on the
    /// release (`mouseReleased`).
    pub(super) fn inventory_press(&mut self, right: bool) {
        use horizon_client::container_screen::Target;
        use horizon_client::menu::Input;
        self.direct_craft_stop();
        // A new press is a new physical click: the mods may be asked again (the guard only
        // stops the fallbacks of one press from asking twice).
        self.mod_quick_move_declined = None;
        if self.mod_browser_press(right) {
            return;
        }
        // AbstractRecipeBookScreen lets the book handle its buttons before
        // AbstractContainerScreen starts a drag or chooses an outside slot.
        // Toggling it can move the inventory under the pointer before release.
        if self.recipe_book_click(right) {
            self.inv_clicks.skip_release();
            return;
        }
        if self.native_screen_press(right) {
            self.inv_clicks.skip_release();
            return;
        }
        let (slot, outside) = self.inventory_target();
        self.note_extra_press(slot);
        // mouseClicked: `lastClickSlot = slot` for every press that reaches
        // the container, and the double click is the same slot and button
        // within 250 ms. A click outside records no slot, ending the chain.
        let double = horizon_client::container_screen::double_click(
            &mut self.last_inv_click,
            slot,
            right,
            std::time::Instant::now(),
        );
        // mouseClicked: `doubleclick` is the same slot and button again; it
        // sticks until the release decides what the chain does.
        self.inv_double_click = double
            && !slot.is_some_and(|slot| {
                self.shows_inventory_extra_slots() && Self::is_inventory_extra_slot(slot)
            });
        let shift = self.has_shift_down();
        let target = Target::of(slot, outside);
        let input = self.inv_clicks.press(
            &target,
            Self::screen_button(right),
            self.carried.is_none(),
            shift,
            false,
        );
        if outside {
            // slotId -999: an empty hand throws nothing; a carried stack
            // starts a drag whose release drops it.
            match input {
                Some(input) => self.throw_click(right, input),
                None if self.inv_clicks.quick_crafting().is_some() => {
                    self.inv_drag = Some((i32::from(right), Vec::new()));
                }
                None => {}
            }
            return;
        }
        if let Some(slot) = slot
            && shift
            && slot != 200
        {
            // mouseClicked's QUICK_MOVE (and Horizon's at-press QUICK_MOVE
            // of a carried stack, mouseReleased's in vanilla) remember the
            // stack it moves. The hotkeyless sequence's second press has no
            // Shift and leaves `lastQuickMoved` for the release.
            if input == Some(Input::QuickMove) || (self.carried.is_some() && !double) {
                self.last_quick_moved = self.slot_view(slot);
            }
        }
        if slot.is_some_and(|slot| slot != 200) && self.carried.is_some() {
            // `mouseClicked` starts a quick craft drag whenever the hand holds a stack,
            // Shift or not: `mouseDragged` fills the slots the cursor crosses, so a
            // Shift held over the drag spreads the same way (#4166). The drag starts
            // empty (`setupQuickCrafting`): a release with nothing spread is `mouseReleased`'s
            // click on the hovered slot (Pickup, or QuickMove under Shift).
            self.inv_drag = Some((i32::from(right), Vec::new()));
            return;
        }
        if self.creative_tab_open() {
            // CreativeModeInventoryScreen goes through the same mouseClicked:
            // a click now, or a drag that its release ends.
            match input {
                Some(input) => {
                    self.click_open_inventory(slot, i32::from(right), input);
                }
                None if self.inv_clicks.quick_crafting().is_some() => {
                    self.inv_drag = Some((i32::from(right), Vec::new()));
                }
                None => {}
            }
            return;
        }
        // mouseClicked: an empty hand's PICKUP is the menu's click at once
        // (a right click on a bundle takes its first stack out).
        if let (Some(input), Some(_)) = (input, slot)
            && self.remote.is_none()
            && self.click_open_inventory(slot, i32::from(right), input)
        {
            if let Some(key) = self.container {
                self.container_changed(key);
            }
            return;
        }
        // The book already saw this press above; a second dispatch could
        // place the recipe under a just-refused overlay click.
        self.click_inventory_after_book(right);
    }
    /// Mouse movement while a quick craft drag is running.
    pub(super) fn inventory_drag_move(&mut self) {
        let Some((ty, slots)) = self.inv_drag.clone() else {
            return;
        };
        let Some(batch) = self.batch_for_size() else {
            return;
        };
        if let Some(slot) = self.slot_at(&batch, self.cursor.input().0, self.cursor.input().1)
            && slot != 200
            && slot < Creative::DISPLAY
            && !slots.contains(&slot)
            && self.quick_craft_accepts(slot, ty, slots.len())
            && let Some((_, slots)) = self.inv_drag.as_mut()
        {
            slots.push(slot);
        }
    }
    /// `AbstractContainerMenu.canTakeItemForPickAll` for Horizon slot `slot`
    /// of the open menu: false for a crafting result (a mod menu type's too),
    /// whose quick second click is another craft, not a PICKUP_ALL. True for a
    /// screen the menu engine doesn't model.
    fn pick_all_allowed(&mut self, slot: usize) -> bool {
        let mut allowed = true;
        self.menu_session(|menu, _, to_menu| {
            allowed = to_menu(slot).is_none_or(|i| menu.can_take_for_pick_all(i));
            Some(false)
        });
        allowed
    }
    /// The hovered slot and whether the cursor is outside the window. A slot a
    /// mod moved (`set_screen_slot`) is never outside, as a Java screen that
    /// places slots outside its image widens `hasClickedOutside` over them.
    pub(super) fn inventory_target(&self) -> (Option<usize>, bool) {
        let Some(batch) = self.batch_for_size() else {
            return (None, false);
        };
        let cursor = self.cursor.input();
        let slot = self.slot_at(&batch, cursor.0, cursor.1);
        let moved = slot.is_some_and(|slot| self.moved_slot(slot).is_some());
        (slot, !moved && self.clicked_outside(&batch))
    }
    pub(super) fn screen_button(right: bool) -> horizon_client::container_screen::Button {
        use horizon_client::container_screen::Button;
        if right { Button::Right } else { Button::Left }
    }
    /// `Screen.hasShiftDown` / `InputWithModifiers.hasShiftDown`: 26.3 keeps
    /// no key cache — every event answers with its own modifiers bit
    /// (`InputWithModifiers.java:54-56`, `keys = 3`), and the pointer and
    /// keyboard events carry the OS's live word, refreshed at the focus. The
    /// window's `ModifiersChanged` is that word here; key releases can die
    /// on the way from the OS (a stuck Shift then kept every screen's Shift
    /// and a sneak the key no longer held: #4166's in-game report), so a
    /// cached key set is not vanilla's answer.
    pub(super) fn has_shift_down(&self) -> bool {
        self.modifiers.shift_key()
    }
    /// The same live word for Control (`InputWithModifiers.hasControlDown`).
    pub(super) fn has_control_down(&self) -> bool {
        self.modifiers.control_key()
    }

    /// Real events word the modifiers by their own `ModifiersChanged`; a
    /// control socket's `key` is synthesized, so it words the bit directly
    /// and every reader can ask the one live state.
    pub(super) fn press_modifier_key(&mut self, key: KeyCode, down: bool) {
        horizon_client_input::modifiers::set_key(
            &mut self.modifiers,
            &mut self.physical_keys,
            key,
            down,
        );
    }
    /// `hasClickedOutside` of the open screen at the cursor.
    pub(super) fn clicked_outside(&self, batch: &HudBatch) -> bool {
        use horizon_client::container_screen::{Book, clicked_outside};
        if self.shows_inventory_extra_slots()
            && self
                .slot_at(batch, self.cursor.input().0, self.cursor.input().1)
                .is_some_and(Self::is_inventory_extra_slot)
        {
            return false;
        }
        let image = self.container_image(batch);
        let book = self
            .recipe_book_area(batch)
            .map(|(visible, tab_hovered)| Book {
                visible,
                selected_tab_hovered: tab_hovered,
            });
        clicked_outside(self.cursor.position.0, self.cursor.position.1, image, book)
    }
    /// The open container screen's window: its place and size.
    pub(super) fn container_image(
        &self,
        batch: &HudBatch,
    ) -> horizon_client::container_screen::Image {
        match self.built_container(batch) {
            Some(layout) => Self::image_of(layout.image),
            None => Self::image_of(self.container_image_parts(batch)),
        }
    }
    /// `leftPos`, `topPos`, `imageWidth`, `imageHeight` from the game's state
    /// alone: the container build's own arithmetic, and the fallback when no
    /// build holds this size.
    pub(super) fn container_image_parts(&self, batch: &HudBatch) -> [f32; 4] {
        let (ox, oy) = self.inventory_origin_unbuilt(batch);
        let (shift, width, height) = if self.screen == Screen::Creative {
            (0.0, Creative::WIDTH, Creative::HEIGHT)
        } else {
            let width = match self.station.as_ref().map(|s| s.kind) {
                Some(stations::Kind::Merchant) => 276.0,
                Some(stations::Kind::Beacon) => 230.0,
                _ => self.native_screen_width().unwrap_or(176.0),
            };
            (self.left_pos_shift(), width, self.screen_height())
        };
        [ox + shift, oy, width, height]
    }
    /// How far the window's `leftPos` is right of the origin `slot_position`
    /// measures from: the merchant's and the beacon's wider windows start left
    /// of it.
    pub(super) fn left_pos_shift(&self) -> f32 {
        match self.station.as_ref().map(|s| s.kind) {
            Some(stations::Kind::Merchant) => -50.0,
            Some(stations::Kind::Beacon) => beacon::SHIFT,
            _ => 0.0,
        }
    }
    /// The build's panel as `AbstractContainerScreen`'s `leftPos`/`topPos`/
    /// `imageWidth`/`imageHeight`, the shape `hasClickedOutside` reads.
    fn image_of([left, top, width, height]: [f32; 4]) -> horizon_client::container_screen::Image {
        horizon_client::container_screen::Image {
            left: left as i32,
            top: top as i32,
            width: width as i32,
            height: height as i32,
        }
    }
    /// A click outside the window (slot id -999): `THROW` does nothing; a
    /// `PICKUP` drops the carried stack (left) or one of it (right), thrown
    /// from the hand (`AbstractContainerMenu.doClick`, `LivingEntity.drop`).
    pub(super) fn throw_click(&mut self, right: bool, input: horizon_client::menu::Input) {
        use horizon_client::menu::Input;
        let button = i32::from(right);
        if self.remote.is_some() {
            if self.screen == Screen::Creative {
                self.remote_creative_drop(right);
            } else {
                self.remote_throw(right, input);
            }
            return;
        }
        let before = self.carried.clone();
        if !self.click_open_inventory(None, button, input) && input == Input::Pickup {
            // A screen the menu engine doesn't model: the same doClick.
            if let Some(c) = self.carried.as_mut() {
                let thrown = if right {
                    let one = ItemStack {
                        count: 1,
                        ..c.clone()
                    };
                    c.count -= 1;
                    if c.count == 0 {
                        self.carried = None;
                    }
                    one
                } else {
                    self.carried.take().expect("some")
                };
                self.player_drop(thrown);
            }
        }
        if self.carried != before {
            self.swing_arm();
        }
        if let Some(key) = self.container {
            self.container_changed(key);
        }
    }
    /// Mouse release over an inventory screen: `mouseReleased` ends or
    /// cancels the drag, drops a stack released outside, or clicks.
    pub(super) fn inventory_mouse_release(&mut self, right: bool) {
        use horizon_client::container_screen::{Release, Target};
        use horizon_client::menu::Input;
        let (slot, outside) = self.inventory_target();
        let dragged = self.inv_drag.as_ref().is_some_and(|(_, s)| !s.is_empty());
        if self.extra_release_refused(slot, dragged) {
            self.inv_drag = None;
            self.inv_double_click = false;
            self.inv_clicks.skip_release();
            return;
        }
        // mouseReleased's double click: on the release ending the chain, a
        // Shift still held quick-moves every stack of `lastQuickMoved`'s
        // item in this container (the hotkeyless sequence's second press
        // has no Shift and left `lastQuickMoved`), without Shift the click
        // gathers the hovered stack (#20651).
        if self.inv_double_click
            && !right
            && !outside
            && let Some(slot) = slot
            && !(self.shows_inventory_extra_slots() && Self::is_inventory_extra_slot(slot))
            && self.pick_all_allowed(slot)
        {
            self.inv_double_click = false;
            self.inv_drag = None;
            self.inv_clicks.skip_release();
            if self.has_shift_down() {
                if let Some(moved) = self.last_quick_moved.clone() {
                    // The creative screen clicks its own menu, on a server too.
                    if self.remote.is_some() && self.screen != Screen::Creative {
                        self.remote_quick_move_all(slot, &moved);
                    } else {
                        self.menu_session(|menu, env, to_menu| {
                            Some(menu.quick_move_all(env, to_menu(slot)?, &moved).is_ok())
                        });
                        if self.remote.is_some() {
                            self.send_creative_slots();
                        }
                    }
                }
            } else if !self.click_open_inventory(Some(slot), 0, Input::PickupAll) {
                // A screen the menu engine doesn't model: its own click.
                self.click_inventory(right);
            }
            return;
        }
        let release = self.inv_clicks.release(
            &Target::of(slot, outside),
            Self::screen_button(right),
            self.carried.is_none(),
            dragged,
            self.has_shift_down(),
            false,
        );
        match (release, Target::of(slot, outside)) {
            (Release::QuickCraft, _) => self.inventory_release(),
            (Release::Click(input), Target::Outside) => {
                self.inv_drag = None;
                self.throw_click(right, input);
            }
            (Release::Click(input), Target::Slot(slot)) if self.inv_drag.is_some() => {
                // The drag never reached a slot: a plain click where it ends.
                self.inv_drag = None;
                if !self.click_open_inventory(Some(slot), i32::from(right), input) {
                    self.click_inventory(right);
                }
                if let Some(key) = self.container {
                    self.container_changed(key);
                }
            }
            _ => self.inv_drag = None,
        }
    }
    /// A press of the pick block button (`keyPickItem`, the middle button by
    /// default) over an inventory screen: `mouseClicked` with `cloning`
    /// (infinite materials). An empty hand clones the hovered stack at its
    /// full size (`CLONE`), a carried stack starts a quick craft drag of type
    /// 2 that fills every slot it crosses; without infinite materials the
    /// press does nothing.
    pub(super) fn inventory_pick_press(&mut self) {
        use horizon_client::container_screen::{Button, Target};
        let (slot, outside) = self.inventory_target();
        let was_crafting = self.inv_clicks.quick_crafting().is_some();
        let input = self.inv_clicks.press(
            &Target::of(slot, outside),
            Button::Middle,
            self.carried.is_none(),
            self.has_shift_down(),
            self.creative,
        );
        match (input, slot) {
            // Slot -999 (outside the window) clones nothing.
            (Some(input), Some(slot)) if !outside => {
                self.click_open_inventory(Some(slot), 2, input);
            }
            (None, _) if !was_crafting && self.inv_clicks.quick_crafting().is_some() => {
                self.inv_drag = Some((2, Vec::new()));
            }
            _ => {}
        }
    }
    /// The pick block button's release (`mouseReleased`): ends its quick
    /// craft drag, cancels another button's, or clones onto the slot under a
    /// carried stack (`CLONE`, which only an item tab's display slot takes).
    pub(super) fn inventory_pick_release(&mut self) {
        use horizon_client::container_screen::{Button, Release, Target};
        let (slot, outside) = self.inventory_target();
        let dragged = self.inv_drag.as_ref().is_some_and(|(_, s)| !s.is_empty());
        let release = self.inv_clicks.release(
            &Target::of(slot, outside),
            Button::Middle,
            self.carried.is_none(),
            dragged,
            self.has_shift_down(),
            true,
        );
        match (release, slot) {
            (Release::QuickCraft, _) => self.inventory_release(),
            (Release::Click(input), Some(slot)) if !outside => {
                self.inv_drag = None;
                self.click_open_inventory(Some(slot), 2, input);
            }
            _ => self.inv_drag = None,
        }
    }
    /// Mouse release: finishes a quick craft drag (one slot is a plain click).
    pub(super) fn inventory_release(&mut self) {
        use horizon_client::menu::Input;
        let Some((ty, slots)) = self.inv_drag.take() else {
            return;
        };
        if slots.len() == 1 {
            if !self.click_open_inventory(Some(slots[0]), ty, Input::Pickup) {
                self.click_inventory(ty == 1);
            }
        } else {
            let mask = |header: i32| header | (ty << 2);
            let mut ops = vec![(None, mask(0), Input::QuickCraft)];
            ops.extend(
                slots
                    .into_iter()
                    .map(|slot| (Some(slot), mask(1), Input::QuickCraft)),
            );
            ops.push((None, mask(2), Input::QuickCraft));
            if !self.menu_ops(&ops) {
                // Not a menu the engine models: the drag is a plain click.
                self.click_inventory(ty == 1);
            }
        }
        if let Some(key) = self.container {
            self.container_changed(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;

    #[test]
    #[ignore = "daily"]
    fn a_press_with_a_held_stack_drags_nothing_until_the_mouse_moves() {
        with_client_game(|game| {
            let stone = |count| Some(ItemStack::new("minecraft:stone", count));
            game.screen = Screen::Inventory;
            game.recipe_ui.test_viewport = Some([640, 480]);
            let point_at = |game: &mut Game<'_>, slot| {
                let batch = game.batch_for_size().unwrap();
                let ((ox, oy), (x, y)) = (game.inventory_origin(&batch), game.slot_position(slot));
                game.cursor = (ox + x + 8.0, oy + y + 8.0).into();
            };

            // Shift comes after the press: the slot's stack moves, the held one stays in hand.
            (game.inventory[9], game.carried) = (stone(3), stone(5));
            point_at(game, 9);
            game.inventory_press(false);
            game.press_modifier_key(KeyCode::ShiftLeft, true);
            game.inventory_mouse_release(false);
            game.press_modifier_key(KeyCode::ShiftLeft, false);
            assert_eq!((&game.inventory[9], &game.carried), (&None, &stone(5)));
            assert_eq!(game.inventory[0], stone(3));

            // A drag inside one slot leaves its stack drawn as it is; a second slot shows both shares.
            game.inventory[10] = stone(3);
            point_at(game, 10);
            game.inventory_press(false);
            game.inventory_drag_move();
            assert!(game.drag_view().is_none());
            point_at(game, 11);
            game.inventory_drag_move();
            let DragView { slots, left } = game.drag_view().unwrap();
            assert_eq!((slots[&10], slots[&11], left), ((5, false), (2, false), 1));
            game.inventory_mouse_release(false);
            assert_eq!(
                (&game.inventory[10], &game.inventory[11]),
                (&stone(5), &stone(2))
            );
            assert_eq!(game.carried, stone(1));
        });
    }
}
