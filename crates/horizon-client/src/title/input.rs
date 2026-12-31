use super::*;

pub(super) const SEARCH: crate::clipboard::FieldId = ("world.search", 0);
pub(super) const EDIT_NAME: crate::clipboard::FieldId = ("world.edit-name", 0);
pub(super) const WORLD_NAME: crate::clipboard::FieldId = ("world.name", 0);
pub(super) const WORLD_SEED: crate::clipboard::FieldId = ("world.seed", 0);
pub(super) const FLAT_SHARE: crate::clipboard::FieldId = ("world.flat-share", 0);
/// The focused field of the world screens and the server screens: the list's
/// search, a world name or seed, or Add Server, Direct Connection and Join a
/// Friend.
pub(super) fn caret_field<'a>(
    mode: &'a mut Mode,
    search_focused: bool,
    search: &'a mut String,
) -> Option<(crate::clipboard::FieldId, &'a mut String, usize)> {
    match mode {
        Mode::Select { .. } if search_focused => Some((SEARCH, search, 50)),
        Mode::Edit {
            name,
            focused: true,
            ..
        } => Some((EDIT_NAME, name, 32)),
        Mode::Create {
            name, seed, focus, ..
        } => match focus {
            0 => Some((WORLD_NAME, name, 32)),
            1 => Some((WORLD_SEED, seed, 32)),
            _ => None,
        },
        Mode::Multiplayer(screen) => screen.focused_text(),
        Mode::Realms(screen) => screen.focused_text(),
        Mode::CreateFlat { flat, .. } if flat.page == flat::Page::Presets && flat.share_focused => {
            Some((FLAT_SHARE, &mut flat.share, 1230))
        }
        // CreateBuffetWorldScreen's search box.
        Mode::CreateBuffet { buffet, .. } if buffet.query_focused => {
            Some((buffet::SEARCH, &mut buffet.query, 50))
        }
        _ => None,
    }
}

impl Title {
    pub(super) fn matches_search(world: &WorldEntry, filter: &str) -> bool {
        filter.is_empty()
            || world.name.to_lowercase().contains(filter)
            || world.folder.to_lowercase().contains(filter)
    }
    pub(super) fn visible_worlds<'a>(
        &self,
        worlds: &'a [WorldEntry],
    ) -> impl Iterator<Item = (usize, &'a WorldEntry)> {
        let filter = self.search.to_lowercase();
        worlds
            .iter()
            .enumerate()
            .filter(move |(_, w)| Self::matches_search(w, &filter))
    }
    pub(super) fn world_list(
        &self,
        worlds: &[WorldEntry],
        size: (f32, f32),
    ) -> (f32, f32, f32, f32) {
        Self::world_list_layout(self.visible_worlds(worlds).count(), size)
    }
    /// The world list's top, bottom, rows' left edge and content height.
    pub(super) fn world_list_layout(count: usize, (w, h): (f32, f32)) -> (f32, f32, f32, f32) {
        let (w, h) = (w.ceil(), h.ceil());
        let content = count as f32 * ROW_HEIGHT + 4.0;
        let left = (w / 2.0).floor() - ROW_WIDTH / 2.0;
        (LIST_TOP, h - LIST_BOTTOM, left, content)
    }
    /// The visible row under the pointer and the pointer relative to its
    /// content (`AbstractSelectionList.getEntryAtPosition`).
    pub(super) fn world_row_at(
        &self,
        worlds: &[WorldEntry],
        cursor: (f32, f32),
        size: (f32, f32),
    ) -> Option<(usize, (f32, f32))> {
        let count = self.visible_worlds(worlds).count();
        self.world_row_in(count, cursor, Self::world_list_layout(count, size))
    }
    pub(super) fn world_row_in(
        &self,
        count: usize,
        (x, y): (f32, f32),
        (top, bottom, left, _): (f32, f32, f32, f32),
    ) -> Option<(usize, (f32, f32))> {
        if y < top || y >= bottom || x < left || x >= left + ROW_WIDTH {
            return None;
        }
        let offset = self.scroll.get().amount.trunc();
        let row = ((y - top - 2.0 + offset) / ROW_HEIGHT).floor();
        if row < 0.0 || row as usize >= count {
            return None;
        }
        let content_y = top + 4.0 + row * ROW_HEIGHT - offset;
        Some((row as usize, (x - left - 2.0, y - content_y)))
    }
    /// The pointer moved with the button held (`mouseDragged`).
    pub fn drag(&mut self, cursor: (f32, f32), size: (f32, f32)) {
        if let Some(rules) = self.rules.get_mut() {
            return rules.drag(cursor.1, size.1.ceil());
        }
        if let Mode::Realms(screen) = &mut self.mode {
            return screen.drag(cursor, size);
        }
        if let Mode::Multiplayer(screen) = &mut self.mode {
            return screen.drag(cursor.1, size);
        }
        if let Mode::CreateFlat { flat, .. } = &mut self.mode {
            flat::drag(flat, cursor, size);
            return;
        }
        if let Mode::CreateBuffet { buffet, .. } = &mut self.mode {
            buffet::drag(buffet, cursor, size);
            return;
        }
        if let Some(screen) = self.experiments.get_mut().as_mut()
            && screen.drag_scroll(cursor, size)
        {
            return;
        }
        if self.drag_missing_mods(cursor, size) {
            return;
        }
        if let Mode::Select { worlds, .. } = &self.mode {
            let (top, bottom, _, content) = self.world_list(worlds, size);
            let mut scroll = self.scroll.get();
            scroll.drag(cursor.1, top, bottom, content);
            self.scroll.set(scroll);
        }
    }
    /// The button was released (`onRelease`). True when a Realms slider was let
    /// go, so the caller plays its down sound.
    pub fn release(&mut self) -> bool {
        if let Some(rules) = self.rules.get_mut() {
            rules.release();
        }
        if let Some(screen) = self.experiments.get_mut().as_mut() {
            screen.release_scroll();
        }
        let mut slider_released = false;
        if let Mode::Realms(screen) = &mut self.mode {
            slider_released = screen.release();
        }
        if let Mode::Multiplayer(screen) = &mut self.mode {
            screen.release(&self.saves);
        }
        if let Mode::CreateFlat { flat, .. } = &mut self.mode {
            flat::release(flat);
        }
        if let Mode::CreateBuffet { buffet, .. } = &mut self.mode {
            buffet::release(buffet);
        }
        self.scroll.get_mut().release();
        slider_released
    }
    /// Mouse wheel over the classic world and server lists, or cycle buttons. Returns true if a button was cycled.
    pub fn scroll_worlds(&mut self, delta: f32, cursor: (f32, f32), size: (f32, f32)) -> bool {
        if let Some(rules) = self.rules.get_mut() {
            rules.wheel(delta, size.1.ceil());
            return false;
        }
        if let Some(screen) = self.experiments.get_mut().as_mut() {
            screen.wheel(delta, size);
            return false;
        }
        if let Mode::Multiplayer(screen) = &mut self.mode {
            screen.wheel(delta, cursor, size);
            return false;
        }
        if let Mode::Realms(screen) = &mut self.mode {
            screen.wheel(delta, cursor, size);
            return false;
        }
        if let Mode::CreateFlat { flat, .. } = &mut self.mode {
            flat::wheel(flat, delta, cursor, size);
            return false;
        }
        if let Mode::CreateBuffet { buffet, .. } = &mut self.mode {
            buffet::wheel(buffet, delta, cursor, size);
            return false;
        }
        if self.wheel_missing_mods(delta, size) {
            return false;
        }
        // CycleButton.mouseScrolled reads only the vertical wheel. A control
        // removed by a `screen_init_post` listener does not cycle, so the hit
        // test reads the filtered set before the mutable cycle.
        if delta != 0.0 {
            let (w, h) = size;
            let hit = match &self.mode {
                Mode::Create {
                    creative, options, ..
                } => create_world::buttons(w, h, *creative, options, self.preset_data.is_some())
                    .into_iter()
                    .find(|b| {
                        b.enabled
                            && !self.is_child_removed(&self.child_id(b))
                            && cursor.0 >= b.x
                            && cursor.0 < b.x + b.w
                            && cursor.1 >= b.y
                            && cursor.1 < b.y + 20.0
                    })
                    .map(|b| b.id),
                _ => None,
            };
            if let Some(id) = hit
                && let Mode::Create {
                    creative, options, ..
                } = &mut self.mode
            {
                let step = if delta > 0.0 { -1 } else { 1 };
                options.cycle(id, creative, step);
                return true;
            }
        }
        let Mode::Select { worlds, .. } = &self.mode else {
            return false;
        };
        let (top, bottom, _, content) = self.world_list(worlds, size);
        if cursor.1 < top || cursor.1 >= bottom {
            return false;
        }
        let mut scroll = self.scroll.get();
        scroll.wheel(delta, ROW_HEIGHT / 2.0, top, bottom, content);
        self.scroll.set(scroll);
        false
    }

    /// The focused text field, its id and maximum length (copy and paste).
    pub fn focused_field(&mut self) -> Option<(crate::clipboard::FieldId, &mut String, usize)> {
        if self.rules.get_mut().is_some() {
            return None;
        }
        match &mut self.mode {
            Mode::Multiplayer(screen) => screen.focused_text(),
            Mode::Realms(screen) => screen.focused_text(),
            mode => caret_field(mode, self.search_focused, &mut self.search),
        }
    }
    /// Whether the focused field edits at its cursor.
    pub fn has_caret_field(&mut self) -> bool {
        // The game rules' boxes edit themselves (`edit_field`).
        if let Some(rules) = self.rules.get_mut() {
            return rules.typing();
        }
        caret_field(&mut self.mode, self.search_focused, &mut self.search).is_some()
    }
    /// Edit the focused field through its `EditBox`; false when there is none.
    pub(super) fn edit_field(&mut self, f: impl FnOnce(&mut crate::ui::EditBox)) -> bool {
        if let Some(rules) = self.rules.get_mut() {
            rules.edit(f);
            return rules.typing();
        }
        let Some((id, value, max)) =
            caret_field(&mut self.mode, self.search_focused, &mut self.search)
        else {
            return false;
        };
        let before = value.clone();
        self.caret.get_mut().edit(id, value, max, f);
        if *value != before {
            self.search_changed();
        }
        true
    }
    /// Edit the focused field for the character hook; false when there is none. Preparing
    /// screens take no text and the game rules' boxes keep their own validators.
    pub fn edit_focused_text_field(&mut self, f: impl FnOnce(&mut crate::ui::EditBox)) -> bool {
        !self.preparing && self.rules.get_mut().is_none() && self.edit_field(f)
    }
    /// EditBox.charTyped / insertText at the cursor.
    pub fn type_text(&mut self, text: &str) {
        // `GenericMessageScreen`: no field takes input during the read.
        if self.preparing {
            return;
        }
        self.edit_field(|edit| edit.insert_text(text));
    }
    pub fn backspace(&mut self) {
        self.field_key(winit::keyboard::KeyCode::Backspace, false, false);
    }
    /// EditBox.keyPressed: moving and deleting in the focused field.
    pub fn field_key(&mut self, key: winit::keyboard::KeyCode, ctrl: bool, shift: bool) -> bool {
        if self.preparing {
            return false;
        }
        let mut handled = false;
        self.edit_field(|edit| handled = edit.key(key, ctrl, shift));
        handled
    }
    /// Ctrl+A/C/V/X in the focused field.
    pub fn field_shortcut(
        &mut self,
        shortcut: crate::clipboard::EditShortcut,
        board: &mut dyn crate::clipboard::Clipboard,
    ) {
        self.edit_field(|edit| {
            edit.shortcut(shortcut, board);
        });
    }
    /// The focused field's box on screen.
    pub(super) fn focused_rect(&self, (w, h): (f32, f32)) -> Option<[f32; 4]> {
        let x = (w / 2.0).floor() - 100.0;
        match &self.mode {
            Mode::Select { .. } if self.search_focused => Some([x, 21.0, 200.0, 20.0]),
            Mode::Edit { focused: true, .. } => Some([x, edit_top(h) + 39.0, 200.0, 20.0]),
            Mode::Create { focus, options, .. } => create_world::field_rect(w, h, options.tab)
                .filter(|(id, _)| id == focus)
                .map(|(_, rect)| rect),
            Mode::Multiplayer(screen) => screen.focused_box((w, h)),
            Mode::Realms(screen) => screen.focused_box((w, h)),
            Mode::CreateBuffet { buffet, .. } if buffet.query_focused => {
                Some(buffet::search_box(w))
            }
            _ => None,
        }
    }
    /// A left press after `click` focused a field: the cursor goes under the
    /// pointer (`EditBox.onClick`).
    pub fn press_field(
        &mut self,
        atlas: &HudAtlas,
        (x, y): (f32, f32),
        size: (f32, f32),
        shift: bool,
    ) {
        let (w, h) = (size.0.ceil(), size.1.ceil());
        if self.rules.get_mut().is_some() {
            return;
        }
        let Some(rect @ [fx, fy, fw, fh]) = self.focused_rect((w, h)) else {
            return;
        };
        if !crate::ui::hovered((x, y), fx, fy, fw, fh) {
            return;
        }
        if let Some(field) = caret_field(&mut self.mode, self.search_focused, &mut self.search) {
            self.caret.get_mut().press(atlas, field, rect, x, shift);
        }
    }
    /// The pointer moved with the button held (`EditBox.onDrag`).
    pub fn drag_field(&mut self, atlas: &HudAtlas, x: f32) {
        if self.rules.get_mut().is_some() {
            return;
        }
        if let Some(field) = caret_field(&mut self.mode, self.search_focused, &mut self.search) {
            self.caret.get_mut().drag(atlas, field, x);
        }
    }
    /// The button was released: drags stop selecting.
    pub fn release_field(&mut self) {
        self.caret.get_mut().release();
    }
    /// The world list search box's text.
    pub fn search_text(&self) -> &str {
        &self.search
    }
    /// Clipboard replacements also invalidate a selection in the filtered list.
    pub fn search_changed(&mut self) {
        if self.search_focused
            && let Mode::Select { selected, .. } = &mut self.mode
        {
            *selected = None;
            self.scroll.set(crate::ui::Scroll::default());
            // WorldSelectionList.notifyListUpdated: the filtered list is
            // narrated at once.
            crate::widgets::narrate_now();
        }
    }
    /// `CreateWorldScreen.keyPressed`, `DirectJoinServerScreen.keyPressed` and
    /// `WorldListEntry.keyPressed` on Enter (Space too on the list): Create New
    /// World creates, a rename saves, Direct Connection joins, the selected
    /// world joins.
    pub fn confirm_key(&mut self) -> Action {
        self.confirm_key_size((854.0, 480.0)).0
    }
    pub(super) fn realms_outcome(&mut self, outcome: crate::realms::Outcome) -> Action {
        match outcome {
            crate::realms::Outcome::Back => {
                self.set_mode(Mode::Main);
                Action::None
            }
            crate::realms::Outcome::Connect(address) => Action::Connect {
                address,
                lan: false,
                realm: true,
                server_name: None,
            },
            crate::realms::Outcome::OpenUri(uri) => Action::OpenUri(uri),
            crate::realms::Outcome::Copy(text) => Action::CopyText(text),
            crate::realms::Outcome::CreateWorld(request) => {
                // `RealmsCreateWorldFlow.createWorld`: Create New World's settings
                // upload into the Realm's slot instead of a local world. The
                // request is installed only once Create opens, so a vetoed
                // transition cannot retarget a later local creation.
                self.set_mode_with_pending(
                    self.new_world(),
                    Some(PendingRealmsCreate::Install(request)),
                );
                Action::None
            }
            crate::realms::Outcome::None => Action::None,
        }
    }

    /// The Players list owns its keyboard focus; its next control need not
    /// have a rectangle in the last rendered frame.
    pub fn players_owns_keyboard(&self) -> bool {
        matches!(&self.mode, Mode::Realms(screen) if screen.players_tab_ready())
    }

    pub fn player_action_focused(&self) -> bool {
        self.focused_button.is_none()
            && matches!(&self.mode, Mode::Realms(screen) if screen.focused_player_column().is_some())
    }

    pub fn clear_player_action_focus(&mut self) {
        if let Mode::Realms(screen) = &mut self.mode {
            screen.clear_players_focus();
        }
    }

    /// The controller's registry target landed on a Players control. Remember
    /// its UUID/column and give the host its fully revealed rectangle.
    pub fn reveal_player_target(
        &mut self,
        point: (f32, f32),
        size: (f32, f32),
    ) -> Option<[f32; 4]> {
        let Mode::Realms(screen) = &mut self.mode else {
            return None;
        };
        let rect = screen.focus_player_at(point, size)?;
        self.focused_button = None;
        Some(rect)
    }

    pub fn visible_player_target(&self, size: (f32, f32)) -> Option<[f32; 4]> {
        let Mode::Realms(screen) = &self.mode else {
            return None;
        };
        screen.focused_player_rect(size)
    }

    pub fn step_player_target(
        &mut self,
        key: winit::keyboard::KeyCode,
        size: (f32, f32),
    ) -> Option<[f32; 4]> {
        let Mode::Realms(screen) = &mut self.mode else {
            return None;
        };
        screen
            .move_player_focus(key, size)
            .then(|| screen.focused_player_rect(size))
            .flatten()
    }

    /// `confirm_key` with actual viewport size for button geometry lookup.
    /// Returns the triggered action and whether a UI button click sound should play.
    pub fn confirm_key_size(&mut self, size: (f32, f32)) -> (Action, bool) {
        self.remember_direct_address();
        if let Some(answer) = self.confirm_missing_mods() {
            return answer;
        }
        if self.rules.get_mut().is_some() {
            return (Action::None, false);
        }
        if matches!(self.mode, Mode::Edit { .. }) && self.focused_button.is_none() {
            self.confirm_edit();
            return (Action::None, true);
        }
        if self.list_focused() && self.focused_button.is_none() {
            let action = self.join_selected();
            let sound = matches!(action, Action::Play { .. });
            return (action, sound);
        }
        if self.player_action_focused()
            && let Mode::Realms(screen) = &mut self.mode
        {
            return match screen.activate_player_focus() {
                Some(outcome) => (self.realms_outcome(outcome), true),
                None => (Action::None, false),
            };
        }
        // A Realms list has Enter too: `ServerEntry.keyPressed` creates an uninitialized
        // Realm or plays an open one; the product page's rows do nothing.
        if self.focused_button.is_none()
            && let Mode::Realms(screen) = &mut self.mode
            && screen.list_stop()
        {
            return match screen.activate_selected() {
                crate::realms::Outcome::Connect(address) => (
                    Action::Connect {
                        address,
                        lan: false,
                        realm: true,
                        server_name: None,
                    },
                    true,
                ),
                crate::realms::Outcome::OpenUri(uri) => (Action::OpenUri(uri), true),
                crate::realms::Outcome::Copy(text) => (Action::CopyText(text), true),
                _ => (Action::None, false),
            };
        }
        if let Some(id) = self.focused_button {
            let (w, h) = size;
            let buttons = self.buttons(w, h);
            if let Some(b) = buttons.into_iter().find(|b| b.id == id && b.enabled) {
                let action = self.click_action(b.x, b.y, (w, h), Some(id));
                return (action, true);
            }
            return (Action::None, false);
        }
        if matches!(self.mode, Mode::Create { .. }) {
            let upload = self.realms_create.is_some();
            let action = self.confirm_creation();
            // A press on Create is a button click: the local world, or the upload.
            let sound = upload || matches!(action, Action::Create { .. });
            return (action, sound);
        }
        match &self.mode {
            Mode::Multiplayer(screen) => match screen.confirm() {
                crate::multiplayer::Outcome::Connect {
                    address,
                    lan,
                    server_name,
                } => {
                    if matches!(screen, crate::multiplayer::Screen::Direct { .. }) {
                        crate::multiplayer::remember_direct_join(&self.saves, &address);
                    }
                    (
                        Action::Connect {
                            address,
                            lan,
                            realm: false,
                            server_name,
                        },
                        true,
                    )
                }
                _ => (Action::None, false),
            },
            _ => (Action::None, false),
        }
    }
    /// The world list has the keyboard: no search box focus.
    pub fn list_focused(&self) -> bool {
        matches!(self.mode, Mode::Select { .. }) && !self.search_focused
    }
    /// `WorldListEntry.keyPressed`: the selected world joins, as its click does.
    pub(super) fn join_selected(&mut self) -> Action {
        let Mode::Select { worlds, selected } = &self.mode else {
            return Action::None;
        };
        let Some(world) = selected.and_then(|i| worlds.get(i)).cloned() else {
            return Action::None;
        };
        if !world.can_play() {
            return Action::None;
        }
        self.play(world)
    }
    pub fn tab(&mut self) {
        self.tab_dir(false, (854.0, 480.0));
    }
    pub(super) fn tab_players(&mut self, reverse: bool, (w, h): (f32, f32)) -> bool {
        use crate::realms::PlayerColumn;
        let Mode::Realms(screen) = &mut self.mode else {
            return false;
        };
        if !screen.players_tab_ready() {
            return false;
        }
        let buttons = screen.buttons(w.ceil(), h.ceil());
        // The tab's list precedes its Invite row and the configure-screen footer.
        let enabled: Vec<_> = [67, 68, 64, 32]
            .into_iter()
            .filter(|id| buttons.iter().any(|b| b.5 == *id && b.4))
            .collect();
        if let Some(id) = self.focused_button {
            if let Some(i) = enabled.iter().position(|&b| b == id) {
                let next = if reverse {
                    i.checked_sub(1)
                } else {
                    Some(i + 1)
                };
                if let Some(id) = next.and_then(|i| enabled.get(i)) {
                    self.focused_button = Some(*id);
                    return true;
                }
            }
            screen.clear_players_focus();
            self.focused_button = if screen.enter_player_focus(
                reverse,
                if reverse {
                    PlayerColumn::Remove
                } else {
                    PlayerColumn::Operator
                },
                (w, h),
            ) {
                None
            } else if reverse {
                enabled.last().copied()
            } else {
                enabled.first().copied()
            };
        } else if !reverse || screen.players_list_focused() {
            if !screen.tab_player_focus(reverse, (w, h)) {
                screen.clear_players_focus();
                self.focused_button = if reverse {
                    enabled.last().copied()
                } else {
                    enabled.first().copied()
                };
            }
        } else {
            self.focused_button = enabled.last().copied();
        }
        true
    }

    /// Tab navigation through widgets and fields in either forward or reverse order.
    pub fn tab_dir(&mut self, reverse: bool, size: (f32, f32)) {
        if self.tab_players(reverse, size) {
            return;
        }
        if matches!(self.mode, Mode::Realms(_)) {
            // `RealmsScreen`'s buttons take the keyboard like every other screen's: Tab
            // steps through the enabled ones (`MenuTabBar`'s tabs included). A product
            // page's list is a stop too, after its last button, as `ObjectSelectionList`
            // is the screen's contents widget. Candidates come from the filtered
            // controls, as elsewhere: a removal hides the control from drawing and
            // hit-testing, so it must not stay a Tab stop either. Realms buttons export
            // as `button-{id}`, their fallback child id.
            let (w, h) = size;
            let (enabled, list) = match &self.mode {
                Mode::Realms(screen) => (
                    screen
                        .buttons(w, h)
                        .iter()
                        .filter(|b| b.4 && !self.is_child_removed(&format!("button-{}", b.5)))
                        .map(|b| b.5)
                        .collect::<Vec<u8>>(),
                    screen.list_stop(),
                ),
                _ => (Vec::new(), false),
            };
            let focus = &mut self.focused_button;
            *focus = match (*focus, reverse) {
                (Some(cur), false) => match enabled.iter().position(|&id| id == cur) {
                    Some(pos) => enabled
                        .get(pos + 1)
                        .copied()
                        .or_else(|| if list { None } else { enabled.first().copied() }),
                    None => enabled.first().copied(),
                },
                (Some(cur), true) => match enabled.iter().position(|&id| id == cur) {
                    Some(pos) => pos
                        .checked_sub(1)
                        .and_then(|pos| enabled.get(pos))
                        .copied()
                        .or_else(|| if list { None } else { enabled.last().copied() }),
                    None => enabled.last().copied(),
                },
                (None, false) => enabled.first().copied(),
                (None, true) => enabled.last().copied(),
            };
            return;
        }
        if self.rules.get_mut().is_some() {
            return;
        }
        if matches!(self.mode, Mode::Multiplayer(_)) {
            let (w, h) = size;
            let enabled: Vec<u8> = self
                .buttons(w, h)
                .iter()
                .filter(|b| b.enabled)
                .map(|b| b.id)
                .collect();
            if let Mode::Multiplayer(screen) = &mut self.mode {
                screen.tab_dir(reverse, &enabled, &mut self.focused_button);
            }
            return;
        }
        let (w, h) = size;
        let buttons = self.buttons(w, h);
        let enabled: Vec<u8> = buttons.iter().filter(|b| b.enabled).map(|b| b.id).collect();

        match &mut self.mode {
            Mode::Select { .. } => {
                if self.search_focused {
                    // Tab leaves the search box for the world list, where the
                    // arrow keys pick a row and Enter or Space joins it.
                    self.search_focused = false;
                    self.focused_button = None;
                } else if let Some(cur) = self.focused_button {
                    if let Some(pos) = enabled.iter().position(|&id| id == cur) {
                        if !reverse && pos + 1 < enabled.len() {
                            self.focused_button = Some(enabled[pos + 1]);
                        } else if reverse && pos > 0 {
                            self.focused_button = Some(enabled[pos - 1]);
                        } else {
                            self.focused_button = None;
                            self.search_focused = true;
                        }
                    } else {
                        self.focused_button = None;
                        self.search_focused = true;
                    }
                } else if let Some(first) = if reverse {
                    enabled.last().copied()
                } else {
                    enabled.first().copied()
                } {
                    // The list had focus: Tab moves on to the buttons.
                    self.focused_button = Some(first);
                } else {
                    self.search_focused = true;
                }
            }
            Mode::Create { focus, options, .. } => {
                let field_id = if options.tab == 1 { 1 } else { 0 };
                if *focus != 2 {
                    *focus = 2;
                    self.focused_button = if reverse {
                        enabled.last().copied()
                    } else {
                        enabled.first().copied()
                    };
                } else if let Some(cur) = self.focused_button {
                    if let Some(pos) = enabled.iter().position(|&id| id == cur) {
                        if !reverse && pos + 1 < enabled.len() {
                            self.focused_button = Some(enabled[pos + 1]);
                        } else if reverse && pos > 0 {
                            self.focused_button = Some(enabled[pos - 1]);
                        } else {
                            self.focused_button = None;
                            *focus = field_id;
                        }
                    } else {
                        self.focused_button = None;
                        *focus = field_id;
                    }
                } else {
                    *focus = field_id;
                }
            }
            Mode::Edit { focused, .. } => {
                if *focused {
                    *focused = false;
                    self.focused_button = if reverse {
                        enabled.last().copied()
                    } else {
                        enabled.first().copied()
                    };
                } else if let Some(cur) = self.focused_button {
                    if let Some(pos) = enabled.iter().position(|&id| id == cur) {
                        if !reverse && pos + 1 < enabled.len() {
                            self.focused_button = Some(enabled[pos + 1]);
                        } else if reverse && pos > 0 {
                            self.focused_button = Some(enabled[pos - 1]);
                        } else {
                            self.focused_button = None;
                            *focused = true;
                        }
                    } else {
                        self.focused_button = None;
                        *focused = true;
                    }
                } else {
                    *focused = true;
                }
            }
            _ => {
                if enabled.is_empty() {
                    return;
                }
                let next = match self.focused_button {
                    Some(cur) => {
                        if let Some(pos) = enabled.iter().position(|&id| id == cur) {
                            if reverse {
                                if pos == 0 {
                                    enabled.last().copied()
                                } else {
                                    Some(enabled[pos - 1])
                                }
                            } else {
                                if pos + 1 >= enabled.len() {
                                    enabled.first().copied()
                                } else {
                                    Some(enabled[pos + 1])
                                }
                            }
                        } else {
                            if reverse {
                                enabled.last().copied()
                            } else {
                                enabled.first().copied()
                            }
                        }
                    }
                    None => {
                        if reverse {
                            enabled.last().copied()
                        } else {
                            enabled.first().copied()
                        }
                    }
                };
                self.focused_button = next;
            }
        }
    }
    /// 2D spatial arrow key navigation across enabled buttons.
    pub fn arrow_key(&mut self, key: winit::keyboard::KeyCode, size: (f32, f32), shift: bool) {
        use winit::keyboard::KeyCode;
        if self.rules.get_mut().is_some() {
            return;
        }
        if self.has_caret_field() {
            return;
        }
        if self.focused_button.is_none()
            && let Mode::Multiplayer(screen) = &mut self.mode
            && matches!(key, KeyCode::ArrowUp | KeyCode::ArrowDown)
            && screen.arrow(key == KeyCode::ArrowUp, shift, size, &self.saves)
        {
            return;
        }
        if let Mode::Realms(screen) = &mut self.mode
            && screen.players_tab_ready()
        {
            use crate::realms::PlayerColumn;
            if self.focused_button.is_none() && screen.players_list_focused() {
                let column = screen
                    .focused_player_column()
                    .unwrap_or(PlayerColumn::Operator);
                if !screen.move_player_focus(key, size) && key == KeyCode::ArrowDown {
                    self.focused_button = Some(match column {
                        PlayerColumn::Operator => 67,
                        PlayerColumn::Remove => 68,
                    });
                    screen.clear_players_focus();
                }
                return;
            }
            if self.focused_button.is_none()
                || (key == KeyCode::ArrowUp && matches!(self.focused_button, Some(67 | 68)))
            {
                let column = if self.focused_button == Some(68) || key == KeyCode::ArrowLeft {
                    PlayerColumn::Remove
                } else {
                    PlayerColumn::Operator
                };
                if screen.enter_player_focus(key == KeyCode::ArrowUp, column, size) {
                    self.focused_button = None;
                    return;
                }
            }
        }
        // `RealmsPdpScreen.PdpList` and `RealmsMainScreen`'s server list: the arrows move
        // through the rows while the list has the focus (`ObjectSelectionList.nextFocusPath`);
        // the first one takes the near end.
        if self.focused_button.is_none()
            && let Mode::Realms(screen) = &mut self.mode
            && matches!(key, KeyCode::ArrowUp | KeyCode::ArrowDown)
            && (screen.pdp_arrow(key == KeyCode::ArrowUp)
                || screen.main_arrow(key == KeyCode::ArrowUp))
        {
            return;
        }
        if self.list_focused()
            && self.focused_button.is_none()
            && let Mode::Select { worlds, selected } = &mut self.mode
        {
            let len = worlds.len();
            if len > 0 {
                match key {
                    KeyCode::ArrowUp => {
                        *selected = Some(selected.map_or(0, |i| i.saturating_sub(1)));
                        return;
                    }
                    KeyCode::ArrowDown => {
                        *selected = Some(selected.map_or(0, |i| (i + 1).min(len - 1)));
                        return;
                    }
                    _ => {}
                }
            }
        }
        let (w, h) = size;
        let buttons = self.buttons(w, h);
        let enabled: Vec<&Button> = buttons.iter().filter(|b| b.enabled).collect();
        if enabled.is_empty() {
            return;
        }
        let Some(cur_id) = self.focused_button else {
            self.focused_button = Some(enabled[0].id);
            return;
        };
        let Some(cur_b) = enabled.iter().find(|b| b.id == cur_id) else {
            self.focused_button = Some(enabled[0].id);
            return;
        };
        let (cx, cy) = (cur_b.x + cur_b.w / 2.0, cur_b.y + 10.0);
        let mut best: Option<(u8, f32)> = None;
        for b in &enabled {
            if b.id == cur_id {
                continue;
            }
            let (bx, by) = (b.x + b.w / 2.0, b.y + 10.0);
            let (dx, dy) = (bx - cx, by - cy);
            let valid = match key {
                KeyCode::ArrowUp => dy < -4.0,
                KeyCode::ArrowDown => dy > 4.0,
                KeyCode::ArrowLeft => dx < -4.0,
                KeyCode::ArrowRight => dx > 4.0,
                _ => false,
            };
            if !valid {
                continue;
            }
            let dist = match key {
                KeyCode::ArrowUp | KeyCode::ArrowDown => dy.abs() + dx.abs() * 2.0,
                KeyCode::ArrowLeft | KeyCode::ArrowRight => dx.abs() + dy.abs() * 2.0,
                _ => f32::MAX,
            };
            if best.as_ref().is_none_or(|(_, d)| dist < *d) {
                best = Some((b.id, dist));
            }
        }
        if let Some((next_id, _)) = best {
            self.focused_button = Some(next_id);
        }
    }
    /// The focus moves the selection on this list, the controller's as well as the keyboard's:
    /// the superflat and single-biome ones, where a selected row only sits there. On the world
    /// list the controller leaves it to A.
    pub fn focus_selects_row(&self) -> bool {
        matches!(
            self.mode,
            Mode::CreateFlat { .. } | Mode::CreateBuffet { .. }
        )
    }
    /// The focus landed on the list row at `point`
    /// (`AbstractSelectionList.setFocused`): it is selected, never joined,
    /// and the search box no longer has the keys. Whether a row was there.
    pub fn focus_world_row(&mut self, point: (f32, f32), size: (f32, f32)) -> bool {
        if self.rules.get_mut().is_some() {
            return false;
        }
        match &mut self.mode {
            Mode::CreateFlat { flat, .. } => return flat::focus_row(flat, point, size),
            Mode::CreateBuffet { buffet, .. } => return buffet::focus_row(buffet, point, size),
            _ => {}
        }
        let Mode::Select { worlds, .. } = &self.mode else {
            return false;
        };
        let size = (size.0.ceil(), size.1.ceil());
        let Some(index) = self
            .world_row_at(worlds, point, size)
            .and_then(|(row, _)| self.visible_worlds(worlds).nth(row).map(|(i, _)| i))
        else {
            return false;
        };
        self.search_focused = false;
        if let Mode::Select { selected, .. } = &mut self.mode {
            *selected = Some(index);
        }
        true
    }
    /// Which screen the title shows (a new one starts the keyboard's focus
    /// again, `Screen.setInitialFocus`).
    pub fn screen_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(&self.mode).hash(&mut hasher);
        if let Mode::Multiplayer(screen) = &self.mode {
            std::mem::discriminant(screen).hash(&mut hasher);
        }
        self.rules.borrow().is_some().hash(&mut hasher);
        hasher.finish()
    }
    /// The keyboard's focus left a text field for another widget: the field
    /// loses the keys (`EditBox.setFocused(false)`).
    pub fn blur_field(&mut self) {
        match &mut self.mode {
            Mode::Select { .. } => self.search_focused = false,
            Mode::Edit { focused, .. } => *focused = false,
            Mode::Create { focus, .. } => *focus = 2,
            _ => {}
        }
    }
}
