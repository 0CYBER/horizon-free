//! Screens and HUD while connected: menu titles, respawn, loading, the connect screen, status.

use super::*;

impl Game<'_> {
    /// The type of the menu a server opened (`MenuType`'s id).
    pub(super) fn remote_menu_type_body(&self) -> Option<&str> {
        if let Some(menu) = self.remote.as_ref().and_then(|r| r.menu.as_ref()) {
            return Some(menu.1.as_str());
        }
        // A shown mod screen whose menu the server closed reads the
        // detached menu's type; gameplay's live menu stays cleared.
        self.detached_menu().map(|detached| detached.menu.as_str())
    }
    /// The title the server gave the menu it opened.
    pub(super) fn remote_menu_title_body(&self) -> Option<horizon_client::text::Text> {
        if let Some(title) = self.remote.as_ref().and_then(|r| r.menu_title.clone()) {
            return Some(title);
        }
        self.detached_menu()
            .and_then(|detached| detached.title.clone())
    }
    /// A language change reaches the server-sent components too: their titles
    /// are resolved when the packet arrives, with the session's language.
    pub(super) fn refresh_remote_language_body(&mut self) {
        if let Some(lang) = horizon_client::lang::current()
            && let Some(r) = self.remote.as_mut()
        {
            r.lang = Arc::new(lang.map().clone());
        }
    }
    /// A server's chest-like menu (`MenuType.GENERIC_9xN`, `JUKEBOX`): its rows and title.
    pub(super) fn remote_chest_menu_body(&self) -> Option<(usize, horizon_client::text::Text)> {
        let r = self.remote.as_ref()?;
        let rows = horizon_client::containers::chest_menu_rows(&r.menu.as_ref()?.1)?;
        Some((
            rows,
            r.menu_title
                .clone()
                .unwrap_or_else(horizon_client::text::Text::empty),
        ))
    }
    /// ServerboundPlayerCommandPacket STOP_SLEEPING.
    pub(super) fn remote_stop_sleeping_body(&mut self) {
        let id = self.remote.as_ref().map_or(0, |r| r.entity_id);
        self.send(S::PlayerCommand(play::PlayerCommand {
            id,
            action: 0,
            data: 0,
        }));
    }
    pub(super) fn remote_respawn_body(&mut self) {
        self.send(S::ClientCommand(play::ClientCommand { action: 0 }));
    }
    /// The death screen opens over the world (`DeathScreen`).
    pub(super) fn open_remote_death_screen_body(&mut self) {
        self.close_dialogs();
        self.set_screen(Screen::Dead);
        self.ui.death_confirm = None;
        self.capture(false);
    }
    /// `Gui.tick`: a dead local player with no screen open gets
    /// `Gui.setScreen(null)`, which opens the death screen, or asks for the
    /// respawn at once (`LocalPlayer.respawn`) when the server hides it. A
    /// player who joins dead, killed while away, hears its health but no death
    /// packet. The level loading screen, a dialog, a book, the sign editor and
    /// the prompts are screens too: the death screen waits for them to close.
    pub(super) fn tick_remote_dead_player_body(&mut self) -> Result<()> {
        let dead = self
            .player
            .as_ref()
            .is_some_and(|p| p.health.dead_or_dying());
        let screen_open = self.screen != Screen::Playing
            || self.remote_screen_up()
            || self.dialog_open()
            || self.book.is_some()
            || self.sign_edit.is_some()
            || self.command_prompt.is_some()
            || self.link_prompt.is_some()
            || self.session_joins.asking()
            || self.code_of_conduct.is_some()
            || self.server_packs.prompt.is_some();
        if !dead || screen_open || self.replay.playing() {
            return Ok(());
        }
        if self.remote.as_ref().is_none_or(|r| r.show_death_screen) {
            self.open_remote_death_screen();
            Ok(())
        } else {
            self.respawn_player()
        }
    }

    /// A connection's screen is over the world: connecting, reconfiguring, or
    /// the level loading screen, a portal's included (`remote_overlay`).
    pub(super) fn remote_screen_up_body(&self) -> bool {
        !self.replay.playing()
            && self
                .remote
                .as_ref()
                .is_some_and(|r| self.player.is_none() || r.level_load.is_active())
    }
    /// Connecting / loading screens; true when it covered the frame.
    pub(super) fn remote_overlay_body(&mut self, batch: &mut HudBatch) -> bool {
        if !self.remote_screen_up() {
            return false;
        }
        let Some(r) = &self.remote else { return false };
        let loading = r.level_load.is_active();
        if self.player.is_some() && !loading {
            return false;
        }
        let (w, h) = (batch.width, batch.height);
        // `level_loading_screen`: the load's screen is narrated but not drawn.
        if loading && r.reconfiguring.is_none() && r.level_load.screen_hidden() {
            let progress = self
                .integrated
                .as_ref()
                .map(|i| i.load_view())
                .filter(|v| v.has_progress())
                .map(|v| v.server_progress());
            horizon_client::widgets::begin_screen(|| {
                super::super::screen_info::level_loading(progress, &super::super::screen_info::tr)
            });
            return false;
        }
        if let Some(since) = r.reconfiguring {
            // ServerReconfigScreen narrates its title.
            horizon_client::widgets::begin_screen(|| {
                horizon_client::widgets::ScreenInfo::new(
                    "reconfiguring",
                    super::super::screen_info::tr("connect.reconfiguring", &[]),
                )
            });
            self.draw_reconfiguring(batch, since);
            return true;
        }
        if r.joined || loading {
            // LevelLoadingScreen: the world's terrain comes in. A server's
            // chunk status view and progress are the integrated server's alone
            // (`LevelLoadTracker.statusView`, `hasProgress`), and so is what
            // the narrator says of it.
            let progress = self
                .integrated
                .as_ref()
                .map(|i| i.load_view())
                .filter(|v| v.has_progress())
                .map(|v| v.server_progress());
            horizon_client::widgets::begin_screen(|| {
                super::super::screen_info::level_loading(progress, &super::super::screen_info::tr)
            });
            if self.draw_dimension_transition_screen(
                batch,
                &r.level_load,
                progress.map(|_| self.loading_progress),
            ) {
                return true;
            }
            self.draw_level_loading_background(batch, r.level_load.reason);
            let atlas = &self.gui.atlas;
            let view = self.integrated.as_ref().map(|i| i.load_view());
            let progress = view
                .filter(|v| v.has_progress())
                .map(|_| self.loading_progress);
            let mut style = mod_api::LevelLoadingStyle::new();
            self.native_level_loading_style(
                Self::dimension_transition_reason(r.level_load.reason),
                progress,
                &mut style,
            );
            match view {
                Some(view) => {
                    let status = |x: i32, z: i32| view.status(x, z);
                    horizon_client::level_loading::draw(
                        batch,
                        atlas,
                        Some(&status),
                        progress,
                        &style,
                    );
                }
                None => horizon_client::level_loading::draw(batch, atlas, None, None, &style),
            }
            return true;
        }
        let cancel = self.connect_cancel((w, h)).is_some();
        // ConnectScreen.extractRenderState: "Joining the world" every 2 s (a
        // server's: single player's isn't joined through ConnectScreen).
        if self.integrated.is_none()
            && let Some(r) = self.remote.as_mut()
            && r.joining_narrated
                .is_none_or(|t| t.elapsed() > Duration::from_millis(2000))
        {
            r.joining_narrated = Some(Instant::now());
            self.say_system_now(&horizon_client::text::Text::translate(
                "narrator.joining",
                &[],
            ));
        }
        let Some(r) = &self.remote else { return false };
        // ConnectScreen: `GameNarrator.NO_TITLE`, then its Cancel; single
        // player's server is joined under its LevelLoadingScreen.
        let single_player = self.integrated.is_some();
        horizon_client::widgets::begin_screen(|| {
            if single_player {
                super::super::screen_info::level_loading(None, &super::super::screen_info::tr)
            } else {
                horizon_client::widgets::ScreenInfo::new("connect", "")
            }
        });
        let atlas = &self.gui.atlas;
        let status = horizon_client::text::Text::untrusted(r.status.as_str());
        horizon_client::level_loading::draw_connecting(
            batch,
            atlas,
            &status,
            self.cursor.pixel(),
            cancel,
        );
        true
    }
    /// Connected or connecting with no player yet: `ConnectScreen`, then
    /// `LevelLoadingScreen`, over the panorama with its blur.
    pub(super) fn remote_loading_body(&self) -> bool {
        if self.replay.playing() {
            return false;
        }
        use horizon_client::level_loading::Reason;
        self.remote.as_ref().is_some_and(|r| {
            if r.level_load.is_active() {
                // The portal screens have no panorama, so no blur.
                r.level_load.reason == Reason::Other
            } else {
                self.player.is_none()
            }
        })
    }
    /// `remote_loading`, with a screen to draw: false while `level_loading_screen` hides it.
    pub(in crate::game) fn remote_loading_drawn(&self) -> bool {
        self.remote_loading()
            && !self
                .remote
                .as_ref()
                .is_some_and(|r| r.level_load.screen_hidden() && r.reconfiguring.is_none())
    }
    /// `ServerReconfigScreen`: a vertical layout of cells padded by 10, the
    /// title (9 high) over Disconnect (150 x 20), centred. The title's and the
    /// button's top left corners.
    pub(super) fn reconfigure_layout_body(&self, (w, h): (f32, f32)) -> ((f32, f32), (f32, f32)) {
        let title = horizon_client::text::Text::translate("connect.reconfiguring", &[]);
        let title_w = self.gui.atlas.font.width_text(&title).ceil() as i32;
        let width = (title_w + 20).max(170);
        let left = ((w as i32 - width) as f32 * 0.5) as i32;
        let top = ((h as i32 - 69) as f32 * 0.5) as i32;
        let across = |child: i32| (10.0 + ((width - child - 10) as f32 - 10.0) * 0.5) as i32;
        (
            ((left + across(title_w)) as f32, (top + 10) as f32),
            ((left + across(150)) as f32, (top + 39) as f32),
        )
    }
    /// `ServerReconfigScreen` over the panorama; Disconnect wakes up after
    /// `DISCONNECT_TIME` (600 ticks).
    pub(super) fn draw_reconfiguring_body(&self, batch: &mut HudBatch, since: u64) {
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        horizon_client::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
        let title = horizon_client::text::Text::translate("connect.reconfiguring", &[]);
        let ((tx, ty), (bx, by)) = self.reconfigure_layout((w, h));
        batch.text_styled(atlas, &title, tx, ty, u32::MAX, true);
        // CommonComponents.GUI_DISCONNECT
        let label = horizon_client::text::Text::translate("menu.disconnect", &[]);
        let active = self.ticks.saturating_sub(since) >= 600;
        let hover = horizon_client::ui::hovered(self.cursor.pixel(), bx, by, 150.0, 20.0);
        horizon_client::ui::button(batch, atlas, bx, by, 150.0, 20.0, &label, active, hover);
    }
    /// `ConnectScreen`'s Cancel: a server's (single player's server isn't
    /// joined through `ConnectScreen`), until the login is done.
    pub(super) fn connect_cancel_body(&self, (w, h): (f32, f32)) -> Option<(f32, f32)> {
        let r = self.remote.as_ref()?;
        (self.player.is_none() && !r.joined && self.integrated.is_none())
            .then(|| horizon_client::level_loading::connect_cancel(w, h))
    }
    /// A click on `ConnectScreen`: Cancel aborts the connection
    /// (`connect.aborted`) and goes back. Escape does nothing there
    /// (`shouldCloseOnEsc` is false).
    pub(super) fn connect_screen_click_body(&mut self) -> Result<()> {
        let cursor = self.cursor.input();
        // ServerReconfigScreen's Disconnect, once it is active.
        if let Some(since) = self.remote.as_ref().and_then(|r| r.reconfiguring) {
            let (_, (x, y)) = self.reconfigure_layout(self.gui_size());
            if self.ticks.saturating_sub(since) >= 600
                && horizon_client::ui::hovered(cursor, x, y, 150.0, 20.0)
            {
                self.audio.play_button_click();
                self.leave_server(None)?;
            }
            return Ok(());
        }
        let Some((x, y)) = self.connect_cancel(self.gui_size()) else {
            return Ok(());
        };
        if horizon_client::ui::hovered(cursor, x, y, 200.0, 20.0) {
            self.audio.play_button_click();
            self.leave_server(None)?;
        }
        Ok(())
    }
    /// The server's death message; chat uses the shared ChatComponent.
    pub(super) fn remote_hud_body(&self, batch: &mut HudBatch) {
        let Some(r) = &self.remote else { return };
        let atlas = &self.gui.atlas;
        let w = batch.width;
        // DeathScreen draws the styled cause component; the TitleConfirmScreen
        // replaces the death screen and keeps only its background
        // (`DeathScreen.handleExitToTitleScreen`).
        if self.screen == Screen::Dead
            && self.ui.death_confirm.is_none()
            && let Some(message) = &r.death_message
        {
            // DeathScreen draws the styled cause component.
            let tw = atlas.font.width_text(message);
            batch.text_styled(
                atlas,
                message,
                ((w - tw) / 2.0).floor(),
                85.0,
                u32::MAX,
                true,
            );
        }
    }
    /// Shared flag 6 of an entity on a server's client (`None` without a server).
    pub(super) fn remote_glowing_body(&self, id: u32) -> Option<bool> {
        let r = self.remote.as_ref()?;
        Some(r.glowing.contains(&(id as i32)))
    }
    /// The profile name of another player the server sent, by entity id.
    pub(super) fn remote_player_name_body(&self, id: u32) -> Option<&str> {
        let r = self.remote.as_ref()?;
        r.level_player_name(id as i32, &r.player_uuid(id)?)
    }
    pub(super) fn remote_player_uuid_body(&self, id: u32) -> Option<u128> {
        let remote = self.remote.as_ref()?;
        if self.player_model.as_ref().is_some_and(|m| m.id == id) {
            Some(remote.profile)
        } else {
            remote.level_players.get(&(id as i32)).copied()
        }
    }
    /// Status for `horizon-ctl status`.
    /// The other players' entities in the level and their names (their
    /// profiles', which outlive the player list's entries).
    pub(super) fn remote_player_names_body(&self) -> Vec<(u32, &str)> {
        let Some(r) = self.remote.as_ref() else {
            return Vec::new();
        };
        r.level_players
            .iter()
            .filter(|(_, uuid)| **uuid != r.profile)
            .filter_map(|(id, uuid)| Some((*id as u32, r.level_player_name(*id, uuid)?)))
            .collect()
    }
    /// `ClientClockManager.tick`: the clock moves on by the game time that
    /// passed since its last tick, at its rate. A game time the server sets
    /// forward (its sync every second) moves the clock with it.
    pub(super) fn remote_clock_tick_body(&mut self) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        self.sky_darken_memo.set(None);
        let delta = self.world.game_time - r.clock_game_time;
        r.clock_game_time = self.world.game_time;
        for clock in r.clocks.values_mut() {
            let _ = client_level_tick::advance_clock(clock, delta);
        }
        self.world.day_time = r.clock_time(r.default_clock);
    }
    pub(super) fn remote_status_body(&self) -> Option<serde_json::Value> {
        let r = self.remote.as_ref()?;
        Some(serde_json::json!({
            "address": horizon_client::net::shown_address(&r.session.address),
            "name": r.session.name,
            "joined": r.joined,
            // ServerboundPlayerLoadedPacket sent: the level around the
            // player is ready, and the client ticks and sends its moves.
            "loaded": r.loaded_sent,
            // The connection text is progress, not the state of an already loaded level.
            "status": remote_status_text(r.loaded_sent, &r.status),
            "entity_id": r.entity_id,
            "dimension": r.dimension.name,
            "game_mode": r.game_mode,
            "chunks": self.world.chunks.len(),
            "entities": r.entities.values().fold(std::collections::BTreeMap::<&str, u32>::new(), |mut m, t| {
                *m.entry(t.kind.as_str()).or_default() += 1;
                m
            }),
            "players": r.players.values().collect::<Vec<_>>(),
            // Where the other players' entities are (harnesses check movement).
            // What the other players hold and wear, as this client draws them.
            "player_equipment": self
                .mobs
                .iter()
                .filter(|m| r.level_players.contains_key(&(m.id as i32)))
                .map(|m| {
                    let e = &m.extra;
                    let armor = horizon_items::equipment::ARMOR.map(|slot| e.slot_id(slot));
                    serde_json::json!({
                        "id": m.id,
                        "swinging": m.ai.swinging,
                        "using": m.extra.using_item,
                        "armor": armor,
                        "main_hand": e.main_hand_id(),
                        "off_hand": e.off_hand_id(),
                    })
                })
                .collect::<Vec<_>>(),
            "player_positions": r
                .entities
                .values()
                .filter(|t| t.kind == "minecraft:player")
                .map(|t| t.position)
                .collect::<Vec<_>>(),
            // The other players this client draws dead (lying down, after EntityEvent DEATH).
            "dead_players": self
                .mobs
                .iter()
                .filter(|m| r.level_players.contains_key(&(m.id as i32)) && !m.alive())
                .map(|m| m.id)
                .collect::<Vec<_>>(),
            // The other players this client draws lying in a bed (SLEEPING_POS).
            "lying_players": self
                .mobs
                .iter()
                .filter(|m| r.level_players.contains_key(&(m.id as i32)) && m.extra.ints[1] != 0)
                .map(|m| m.id)
                .collect::<Vec<_>>(),
            // The player's own model exists (third person and the inventory draw it).
            "player_model": self.player_model.is_some(),
            // The world view draws its body now (third person, or lying in a bed;
            // not while invisible).
            "own_body": self.player_model_shown() && self.own_body_visible(),
            "text_display_vertices": self.text_display_vertices,
            "text_displays": self.text_displays.len(),
            "health": r.health.0,
            "food": r.health.1,
            "decode_errors": r.decode_errors,
            "chat": r.chat.iter().rev().take(10).rev().map(|(t, _)| t.clone()).collect::<Vec<_>>(),
        }))
    }
}

/// Connection or terrain-loading progress reported in `server.status`: empty once the client has
/// sent `ServerboundPlayerLoadedPacket`.
fn remote_status_text(loaded_sent: bool, status: &str) -> &str {
    if loaded_sent { "" } else { status }
}

#[cfg(test)]
mod status_tests {
    use super::remote_status_text;

    #[test]
    fn remote_status_text_is_empty_once_loaded_and_kept_before() {
        assert_eq!(
            remote_status_text(false, "Loading terrain..."),
            "Loading terrain..."
        );
        assert_eq!(remote_status_text(true, "Loading terrain..."), "");
        assert_eq!(remote_status_text(false, ""), "");
    }
}
