//! `SocialInteractionsScreen` and `PlayerSocialManager` on the game side: the players Horizon
//! knows (the tab list's), the ones whose chat the player hid or the account has blocked
//! outside the game (`UserApiService`'s block list), the screen's page, search and
//! scroll, and what hiding does to chat (`Minecraft.isBlocked`). The screen is
//! `social_screen`. Each row's report button is the disabled one vanilla shows when
//! reporting is off; the reporting screens are a later part.
use super::{Game, Screen};
use horizon_client::{
    clipboard::EditShortcut,
    social,
    social_screen::{self, Action, Entry, Page, SocialView},
    tab_list::TabPlayer,
    text::Text,
    ui::EditBox,
};
use std::collections::{HashMap, HashSet};
use winit::{
    event::{ElementState, KeyEvent},
    keyboard::{KeyCode, PhysicalKey},
};

/// The names a server can make the social screen remember.
const MOST_SOCIAL_NAMES: usize = 16_384;

/// `PlayerSocialManager.hiddenPlayers` and the screen's state.
pub(super) struct Social {
    pub hidden: HashSet<u128>,
    /// `discoveredNamesToUUID`, the other way: the names of the players seen, so a hidden player
    /// who left is still listed by name.
    pub names: HashMap<u128, String>,
    /// `PlayerSocialManager.discoveredNamesToUUID`: every player name the tab list has carried,
    /// kept after they leave, so `guessChatUUID` can match a `<Name>` system line.
    discovered: HashMap<String, u128>,
    page: Page,
    pub(super) search: EditBox,
    /// `PlayerEntry.TOOLTIP_DELAY`: the row buttons' tooltips wait 500 ms.
    tooltip: social_screen::TooltipDelay,
    pub(super) scroll: f32,
    /// Opened from the pause menu: Done goes back there.
    from_pause: bool,
}

impl Default for Social {
    fn default() -> Self {
        let mut search = EditBox::new(0.0, 0.0, 200.0, 15.0);
        search.max_length = 16;
        Self {
            hidden: HashSet::new(),
            names: HashMap::new(),
            discovered: HashMap::new(),
            page: Page::All,
            search,
            tooltip: Default::default(),
            scroll: 0.0,
            from_pause: false,
        }
    }
}

impl Game<'_> {
    /// The players of the level, as the tab list shows them, and the local player's id.
    fn social_players(&mut self) -> (Vec<TabPlayer>, u128) {
        match self.remote_tab_players() {
            Some((players, _, _)) => {
                let me = self.remote.as_ref().map_or(0, |r| r.profile());
                (players, me)
            }
            None => {
                let uuid = self.level.player_uuid.map_or(0, |u| {
                    u.iter()
                        .fold(0u128, |a, &w| (a << 32) | u128::from(w as u32))
                });
                let mut me = TabPlayer::new(uuid, super::chat::PLAYER_NAME);
                me.skin = "entity/player/wide/steve".into();
                let guests = self.lan.as_ref().map_or(&[][..], |h| &h.hub.guests);
                (super::scoreboard::local_tab_players(me, guests), uuid)
            }
        }
    }
    /// `PlayerSocialManager.addPlayer`: the name a new player-list entry carries joins
    /// `discoveredNamesToUUID`, and stays after the entry is removed.
    pub(super) fn social_add_player(&mut self, id: u128, name: &str) {
        // Names a server made up and took away again stay here, so their number has an end.
        if self.social.discovered.len() < MOST_SOCIAL_NAMES
            || self.social.discovered.contains_key(name)
        {
            self.social.discovered.insert(name.to_owned(), id);
        }
    }
    /// `ChatListener.guessChatUUID`: the plain text between the first `<` and the next `>`,
    /// looked up in `discoveredNamesToUUID`; 0 is `Util.NIL_UUID`.
    fn guess_chat_uuid(&self, message: &Text) -> u128 {
        let plain = message.plain();
        let Some(open) = plain.find('<') else {
            return 0;
        };
        let after = &plain[open + '<'.len_utf8()..];
        let Some(close) = after.find('>') else {
            return 0;
        };
        let name = &after[..close];
        let listed = || {
            // A player still listed when `discovered` had no room for the name.
            let players = &self.remote.as_ref()?.tab_players;
            players.values().find(|p| p.name == name).map(|p| p.uuid)
        };
        self.social
            .discovered
            .get(name)
            .copied()
            .or_else(listed)
            .unwrap_or(0)
    }
    /// `ChatListener.handleSystemMessage`'s first check: with Hide Matched Names on (its
    /// default), a system line whose `<Name>` is a hidden or blocked player is dropped.
    pub(super) fn hides_matched_name(&mut self, message: &Text) -> bool {
        if !self.settings.file.bool("hideMatchedNames") {
            return false;
        }
        let id = self.guess_chat_uuid(message);
        id != 0 && self.social_hides(id)
    }
    /// The local player's id the sender checks compare against: the remote
    /// profile on a connection, else the level's player uuid. Reading it
    /// directly (instead of through `social_players`) keeps a chat line from
    /// rebuilding the tab list just to discard it.
    fn social_me(&self) -> u128 {
        if self.remote.is_some() {
            self.remote.as_ref().map_or(0, |r| r.profile())
        } else {
            self.level.player_uuid.map_or(0, |u| {
                u.iter()
                    .fold(0u128, |a, &w| (a << 32) | u128::from(w as u32))
            })
        }
    }
    pub(super) fn social_hides(&mut self, id: u128) -> bool {
        self.social_hides_with(id, social::is_blocked_player)
    }
    /// `Minecraft.isBlocked` uses `PlayerSocialManager.shouldHideMessageFrom`
    /// for other players. Chat delivery can refresh the block list, while a
    /// session read uses the cache alone.
    pub(super) fn social_hides_with(&self, id: u128, blocked: impl FnOnce(u128) -> bool) -> bool {
        (self.social.hidden.contains(&id) || blocked(id)) && id != self.social_me()
    }
    /// `Minecraft.isFriendOnlyRestricted`: with chat limited to friends
    /// (`UserFlag.CHAT_FRIENDS_ONLY`), a sender who is not the local player
    /// is restricted unless the friend list is enabled and holds them.
    pub(super) fn friend_only_restricted(&mut self, id: u128) -> bool {
        if !social::chat_friends_only() {
            return false;
        }
        id != self.social_me() && (!social::is_friend_list_enabled() || !social::is_friend(id))
    }
    /// `new SocialInteractionsScreen(lastScreen)`: it opens on All, with an empty search.
    pub(super) fn open_social(&mut self, from_pause: bool) {
        self.hide_social_tutorial();
        self.social.page = Page::All;
        self.social.search.set_value("");
        self.social.tooltip = Default::default();
        self.social.scroll = 0.0;
        self.social.from_pause = from_pause;
        self.set_screen(Screen::Social);
        self.capture(false);
    }
    pub(super) fn close_social(&mut self) {
        if self.social.from_pause {
            self.set_screen(Screen::Paused);
        } else {
            self.set_screen(Screen::Playing);
            self.capture(true);
        }
    }
    /// `SocialInteractionsScreen.showPage`: the current tab and its search results.
    pub(super) fn social_view(&mut self) -> SocialView {
        let (mut players, me) = self.social_players();
        // `ClientPacketListener.getOnlinePlayerIds` has the players the tab list leaves out,
        // and `getSeenPlayers` those who left.
        let mut left = Vec::new();
        if let Some(r) = &self.remote {
            let unlisted = r
                .tab_players
                .values()
                .filter(|p| !r.listed.contains(&p.uuid));
            players.extend(unlisted.cloned().map(|mut p| {
                if let Some(skin) = r.skins.get(&p.uuid) {
                    p.skin = skin.clone();
                }
                p
            }));
            let seen = r.seen_players.values();
            left.extend(
                seen.filter(|p| !r.tab_players.contains_key(&p.uuid))
                    .cloned(),
            );
        }
        // `SocialInteractionsPlayerList.addOnlinePlayers` and `countAllPlayersExceptMe`
        // leave out the local player, even before anyone else has joined.
        players.retain(|p| p.uuid != me);
        left.retain(|p| p.uuid != me);
        for TabPlayer { uuid, name, .. } in players.iter().chain(&left) {
            let id = *uuid;
            // Kept after a player leaves, for the hidden ones: their number has an end.
            if self.social.names.len() < MOST_SOCIAL_NAMES
                || self.social.names.contains_key(&id)
                || self.social.hidden.contains(&id)
            {
                self.social.names.insert(id, name.clone());
            }
        }
        let hidden = self.social.hidden.clone();
        let search = self.social.search.value.to_lowercase();
        let mut entries: Vec<Entry> = Vec::new();
        let online = |id: u128| players.iter().find(|p| p.uuid == id);
        let page = self.social.page;
        let ids: Vec<u128> = match page {
            Page::All => players.iter().chain(&left).map(|p| p.uuid).collect(),
            Page::Hidden => hidden.iter().copied().collect(),
            // `SocialInteractionsScreen.showPage`'s BLOCKED tab: the online
            // players the account has blocked outside the game
            // (`UserApiService.isBlockedPlayer`).
            Page::Blocked => players
                .iter()
                .filter(|p| social::is_blocked_player(p.uuid))
                .map(|p| p.uuid)
                .collect(),
        };
        for id in ids {
            let gone = || left.iter().find(|p| p.uuid == id);
            let (name, skin, removed) = match online(id).or_else(gone) {
                Some(p) => (p.name.clone(), p.skin.clone(), online(id).is_none()),
                None => (
                    self.social.names.get(&id).cloned().unwrap_or_default(),
                    horizon_client::tab_list::default_skin(id).to_owned(),
                    true,
                ),
            };
            if !search.is_empty() && !name.to_lowercase().contains(&search) {
                continue;
            }
            let skin = self.face_skin(id, &skin);
            entries.push(Entry {
                id,
                name,
                skin,
                hidden: hidden.contains(&id),
                removed,
                local: id == me,
            });
        }
        social_screen::sort_entries(&mut entries);
        let max = social_screen::max_scroll(self.gui_size().1, entries.len());
        self.social.scroll = self.social.scroll.clamp(0.0, max);
        SocialView {
            page,
            search: self.social.search.value.clone(),
            entries,
            server_name: self.social_server_name(),
            other_players: players.len() + left.len(),
            scroll: self.social.scroll,
        }
    }
    /// The server's name: a local world's name, a server's entry in the list.
    fn social_server_name(&self) -> String {
        match (&self.integrated, self.last_server.address()) {
            (Some(server), _) => server.world_name.clone(),
            (None, Some(address)) if self.remote.is_some() => address.to_owned(),
            _ => self.level.name.clone(),
        }
    }
    pub(super) fn draw_social_screen(&mut self, batch: &mut horizon_client::hud::HudBatch) {
        let cursor = self.cursor.pixel();
        let view = self.social_view();
        horizon_client::widgets::begin_screen(|| {
            horizon_client::widgets::ScreenInfo::new("social", view.title().plain())
        });
        social_screen::draw_background(batch, &self.gui.atlas, true);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let tooltip = social_screen::draw_contents(
            batch,
            &self.gui.atlas,
            cursor,
            &view,
            &mut self.social.search,
            &mut self.social.tooltip,
        );
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        if let Some(tooltip) = tooltip {
            horizon_client::ui::tooltip(batch, &self.gui.atlas, &[tooltip], cursor);
        }
    }
    pub(super) fn social_click(&mut self) {
        let size = self.gui_size();
        let cursor = self.cursor.input();
        let view = self.social_view();
        let Some(kind) = social_screen::click_kind(size, cursor, &view) else {
            return;
        };
        // The widget first: the search box's `onClick` puts the caret under the
        // pointer, before any list button is considered.
        if let social_screen::Click::Search = kind {
            let shift = self.has_shift_down();
            self.social
                .search
                .click(&self.gui.atlas, cursor.0, shift, false);
            return;
        }
        let social_screen::Click::Action(action) = kind else {
            return;
        };
        self.audio.play_button_click();
        match action {
            Action::Page(page) => {
                self.social.page = page;
                self.social.scroll = 0.0;
            }
            Action::Hide(id) | Action::Show(id) => {
                let hiding = matches!(action, Action::Hide(_));
                let name = self.social.names.get(&id).cloned().unwrap_or_default();
                if hiding {
                    self.social.hidden.insert(id);
                } else {
                    self.social.hidden.remove(&id);
                }
                // `PlayerOptionsScreen.muteOrUnmute`: a line in the chat, and the narrator says it.
                let key = if hiding {
                    "gui.player_options.mute.feedback"
                } else {
                    "gui.player_options.unmute.feedback"
                };
                let line = Text::translate(key, &[Text::literal(name)]);
                self.say_system_now(&line);
                self.system_message(line);
            }
            Action::Done => self.close_social(),
        }
    }
    /// `AbstractSelectionList.mouseScrolled`: a row's height and a bit a notch.
    pub(super) fn social_scroll(&mut self, delta: f32) {
        self.social.scroll -= delta * 18.0;
        // `social_view` clamps it to the list.
        let _ = self.social_view();
    }
    /// The search box has the focus from the start (`setInitialFocus`): typing fills it.
    pub(super) fn social_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let PhysicalKey::Code(key) = event.physical_key else {
            return;
        };
        let shortcut = self.edit_shortcut(event);
        self.social_key_code(key, shortcut, event.text.as_deref());
    }
    /// `social_key`'s press on `key` (`shortcut`: the edit shortcut it makes;
    /// `text`: what it types).
    fn social_key_code(
        &mut self,
        key: KeyCode,
        shortcut: Option<EditShortcut>,
        text: Option<&str>,
    ) {
        match key {
            KeyCode::Escape => self.close_social(),
            _ => {
                if let Some(shortcut) = shortcut {
                    self.social.search.shortcut(shortcut, &mut self.clipboard);
                    self.social.scroll = 0.0;
                    return;
                }
                // `EditBox.keyPressed`: Backspace, Delete, the arrows, Home and End;
                // the word modifier is `hasControlDownWithQuirk`.
                let (ctrl, shift) = (self.has_control_down_with_quirk(), self.has_shift_down());
                if !self.social.search.key(key, ctrl, shift)
                    && self.types_text()
                    && let Some(text) = text
                {
                    self.social_type(text);
                }
                self.social.scroll = 0.0;
            }
        }
    }
    pub(super) fn social_backspace(&mut self) {
        self.social.search.key(KeyCode::Backspace, false, false);
        self.social.scroll = 0.0;
    }
    /// Characters into the search box (`searchBox.setMaxLength(16)`).
    pub(super) fn social_type(&mut self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        self.social.search.insert_text(&text);
        self.social.scroll = 0.0;
    }
}

#[cfg(test)]
mod quirk_tests {
    use crate::game::editbox_quirk_tests::{hold_edit_modifier, test_game};
    use horizon_client::clipboard::EditShortcut;
    use winit::keyboard::KeyCode;

    /// `EditBox.keyPressed` word-steps on `hasControlDownWithQuirk`, so a
    /// physically held edit modifier (no modifiers word bit) deletes the
    /// word from the social search box, where plain Ctrl would delete one
    /// character.
    #[test]
    fn a_word_modifier_backspace_deletes_the_word_on_the_social_search() {
        let mut resources = None;
        let Some(mut game) = test_game(&mut resources) else {
            return;
        };
        game.social.search.set_value("hello world");
        hold_edit_modifier(&mut game);
        game.social_key_code(KeyCode::Backspace, None, None);
        assert_eq!(game.social.search.value, "hello ");
    }

    /// The search takes the layout's Ctrl+A, and leaves its text alone for
    /// the key in the US place of A (Ctrl+Q on French AZERTY).
    #[test]
    fn the_social_search_selects_all_by_the_layouts_letter() {
        let mut resources = None;
        let Some(mut game) = test_game(&mut resources) else {
            return;
        };
        game.social.search.set_value("alex");
        hold_edit_modifier(&mut game);
        game.social_key_code(KeyCode::KeyA, None, Some("q"));
        assert_eq!(game.social.search.value, "alex");
        assert_eq!(game.social.search.selected_text(), "");
        game.social_key_code(KeyCode::KeyQ, Some(EditShortcut::SelectAll), Some("a"));
        assert_eq!(game.social.search.selected_text(), "alex");
    }
}
