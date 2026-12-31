impl Game<'_> {
    fn modal_screen_id(&self) -> Option<&'static str> {
        observed_overlay_id(&[
            (self.session_joins.asking(), "session_join_prompt"),
            (self.command_prompt.is_some(), "command_prompt"),
            (self.link_prompt.is_some(), "link_prompt"),
            (self.code_of_conduct.is_some(), "code_of_conduct"),
            (self.server_packs.prompt.is_some(), "server_pack_prompt"),
            (self.dialog_open(), "dialog"),
        ])
    }

    fn observed_prefix_screen_id(&self) -> Option<&'static str> {
        self.modal_screen_id().or_else(|| {
            let book = self.book.as_ref().map(super::books::BookScreen::id);
            observed_overlay_id(&[
                (book.is_some(), book.unwrap_or("book_view")),
                (self.sign_edit.is_some(), "sign_editor"),
            ])
        })
    }

    /// Classify the live screen without constructing a render/input view.
    pub(super) fn current_screen_parts(&self) -> Option<(&'static str, Option<&str>)> {
        if let Some(id) = self.observed_prefix_screen_id() {
            return Some((id, None));
        }
        if self.remote_screen_up() {
            return None;
        }
        let screen = self.screen;
        if screen != Screen::Playing {
            return Some((screen.id(), self.screen_menu_name(screen)));
        }
        self.title.as_ref().map(|title| (title.mode.id(), None))
    }

    pub(super) fn observed_screen_view(&self) -> Option<ScreenView<'_>> {
        match self.modal_screen_id() {
            Some(id) => self.observed_overlay_view(id),
            None => self.screen_view_now(),
        }
    }

    fn observed_overlay_view(&self, id: &'static str) -> Option<ScreenView<'static>> {
        let batch = self.gui_batch()?;
        Some(ScreenView::from(mod_api::__private::built::ScreenView {
            id,
            menu: None,
            title: None,
            rect: [0.0, 0.0, batch.width, batch.height],
            slots: 0,
            mouse: self.screen_mouse(),
            partial_tick: self.clock.fraction() as f32,
        }))
    }

    /// Opens `screen` (`Gui.setScreen`; `Screen::Playing` is vanilla's null):
    /// the one place the game's screen changes. A different screen runs
    /// `screen_opening` first (`ScreenEvent.Opening`: a mod may keep the
    /// current screen or open its own), then `screen_closing` for the screen
    /// it replaces. The same screen
    /// again, a game with no mod listening to either, and a server's or a guest's `Game`
    /// are a plain assignment.
    pub(super) fn set_screen(&mut self, screen: Screen) {
        self.set_screen_with_menu(screen, |_| true);
    }

    /// Prepare a menu only after Opening admits its screen, before building
    /// the widgets. A mod replacing this screen still uses the menu. A veto or
    /// a redirect to a different vanilla screen leaves it unopened.
    pub(super) fn set_screen_with_menu(
        &mut self,
        screen: Screen,
        prepare: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        if self.screen == screen {
            return prepare(self);
        }
        let requested = screen;
        let mut screen = screen;
        let mut owner = None;
        let mut replaced = None;
        if self.screen_hooks_heard() {
            let decision = {
                let current = self.screen_change_view_for_set(self.screen);
                let new = self.screen_change_view_for_set(screen);
                let closes = self.screen != Screen::Playing || self.title.is_some();
                self.decide_screen(&current, &new, closes)
            };
            // Closing a title replacement returns to the stock title mode:
            // a `ModScreen` answer to that close must not cover it again and
            // trap Escape. `Cancel` still keeps the replacement open.
            let closing_title_replacement =
                screen == Screen::Playing && self.title_replacement_up();
            match decision {
                ScreenDecision::Keep => return false,
                ScreenDecision::ModScreen(mod_id) if !closing_title_replacement => {
                    replaced = if screen != Screen::Playing && screen != Screen::Mod {
                        Some(ReplacedScreen::Stock(screen))
                    } else if screen == Screen::Playing {
                        // Returning to the title: the covered mode is the
                        // replacement identity.
                        self.title
                            .as_ref()
                            .map(|title| ReplacedScreen::Title(title.mode.id()))
                    } else {
                        None
                    };
                    screen = Screen::Mod;
                    owner = Some(mod_id);
                }
                ScreenDecision::Vanilla(target, mod_id) => {
                    if self.apply_vanilla_target(target, mod_id) {
                        return false;
                    }
                }
                // Closing a title replacement: fall through to the stock mode.
                ScreenDecision::ModScreen(_) => {}
                ScreenDecision::Open => {}
            }
            // The title is observed as an overlay. Its Closing just fired;
            // leave the new screen's Init.Post to the frame observer.
            if self.screen == Screen::Playing
                && let Some(title) = &self.title
                && self
                    .screen_state
                    .observed
                    .as_ref()
                    .is_some_and(|old| old.overlay && old.id == title.mode.id())
            {
                self.screen_state.observed = None;
            }
        }
        if !prepare(self) {
            return false;
        }
        if self.screen == screen && owner.is_none() {
            return true;
        }
        if self.screen == Screen::Options {
            self.ui.options.discard_draw();
        }
        if self.screen == Screen::Mod
            && self.native_replaced_screen == Some(ReplacedScreen::Stock(Screen::Inventory))
            && requested != Screen::Inventory
        {
            // Leaving an inventory replacement (Escape, `mod_screen_close`, or
            // another screen): close the menu it covers like stock Escape.
            self.close_container();
        }
        self.apply_screen_with_mod_book(screen, owner);
        if owner.is_some() {
            self.native_replaced_screen = replaced;
        }
        // Returning to the title already ran Opening too. Announce its init
        // without letting the overlay observer repeat the transition.
        if screen == Screen::Playing && self.title.is_some() && self.screen_hooks_heard() {
            self.screen_state.observed = self.observed_now();
            if let Some(title) = self.observed_now() {
                self.run_screen_init_post(&title.view());
            }
        }
        true
    }

    /// Whether a change of screen asks the screen hooks: a mod listens to
    /// `screen_opening` or `screen_closing`, on a client's own `Game` (not a
    /// server's, not on a guest's behalf). Otherwise it is a plain assignment.
    fn screen_hooks_heard(&self) -> bool {
        (mod_api::__private::listened(mod_api::HookId::ScreenOpening)
            || mod_api::__private::listened(mod_api::HookId::ScreenClosing)
            || mod_api::__private::listened(mod_api::HookId::ScreenInitPre)
            || mod_api::__private::listened(mod_api::HookId::ScreenInitPost)
            || mod_api::__private::listened(mod_api::HookId::ScreenInitPostV2)
            || mod_api::__private::listened(mod_api::HookId::ScreenControls))
            && self.options.execution_role.is_client()
            && self.lan_acting.is_none()
    }
    /// The hooks' answer to a change from `current` to `new`, for every path
    /// that changes the screen: `screen_change` (Opening, then Closing for
    /// `current` when `closes`), and a `ModScreen` answer only where a mod's
    /// screen can open (`mod_screen_blocked`), else the change goes ahead.
    fn decide_screen(
        &self,
        current: &ScreenView<'_>,
        new: &ScreenView<'_>,
        closes: bool,
    ) -> ScreenDecision {
        // Protected title modes (onboarding, the account ban notice) are
        // never covered, cancelled, or diverted: they preempt a replacement
        // and show as asked, whatever a listener answers.
        let protected = [current.id, new.id]
            .iter()
            .any(|id| matches!(*id, "onboarding" | "ban_notice"));
        match self.screen_change(current, new, true, closes) {
            Some(Answered {
                answer: ScreenOpening::Cancel,
                ..
            }) if !protected => ScreenDecision::Keep,
            Some(Answered {
                answer: ScreenOpening::ModScreen,
                mod_id,
                ..
            }) if !protected
                && !self.mod_screen_blocked()
                && self.settings.file.bool("horizonAllowModScreenReplacement") =>
            {
                ScreenDecision::ModScreen(mod_id)
            }
            Some(Answered {
                answer: ScreenOpening::Vanilla(target),
                mod_id,
                ..
            }) if !protected => ScreenDecision::Vanilla(target, mod_id),
            _ => ScreenDecision::Open,
        }
    }
    /// `screen_change_view`, resolving `Screen::Playing` to the active title
    /// mode when the title is up (for `set_screen` transitions over the title).
    fn screen_change_view_for_set(&self, screen: Screen) -> ScreenView<'_> {
        let view = self.screen_change_view(screen);
        if screen == Screen::Playing
            && let Some(title) = &self.title
        {
            return screen_view_with_id(&view, title.mode.id());
        }
        view
    }
    /// Applies a `ScreenOpening::Vanilla(target)` replacement without firing
    /// `screen_opening` or `screen_closing` again. Fires `screen_init_post`
    /// once for the screen that opened and releases the pointer. Returns
    /// `false` (and logs a warning naming `mod_id`) if `target` cannot open in
    /// the current context, leaving the caller to open the screen asked for.
    pub(super) fn apply_vanilla_target(
        &mut self,
        target: mod_api::ScreenTarget,
        mod_id: &str,
    ) -> bool {
        use mod_api::ScreenTarget;
        // A book, editor or prompt still owns input even if `screen` changes.
        let available = !self.mod_screen_blocked();
        let in_world = available && self.title.is_none();
        let on_title = available && self.title.is_some();
        let can_open = match target {
            ScreenTarget::Pause
            | ScreenTarget::Advancements
            | ScreenTarget::Stats
            | ScreenTarget::Chat => in_world,
            ScreenTarget::Inventory => {
                in_world && !self.spectator() && !self.in_portal_transition()
            }
            ScreenTarget::Options => in_world || on_title,
            ScreenTarget::Title
            | ScreenTarget::WorldSelect
            | ScreenTarget::WorldCreate
            | ScreenTarget::Multiplayer
            | ScreenTarget::AddServer
            | ScreenTarget::DirectConnect => on_title,
            _ => false,
        };
        if !can_open {
            log::warn!(
                "Mod `{mod_id}` asked screen_opening for ScreenTarget::{target:?}, which cannot open here"
            );
            return false;
        }
        if self.screen == Screen::Options {
            self.ui.options.discard_draw();
        }
        let title_id = match target {
            ScreenTarget::Title => Some("title"),
            ScreenTarget::WorldSelect => Some("world_select"),
            ScreenTarget::WorldCreate => Some("world_create"),
            ScreenTarget::Multiplayer => Some("multiplayer"),
            ScreenTarget::AddServer => Some("add_server"),
            ScreenTarget::DirectConnect => Some("direct_connect"),
            _ => None,
        };
        if let Some(id) = title_id {
            if self.screen != Screen::Playing {
                self.apply_screen_with_mod_book(Screen::Playing, None);
            }
            let opened = self.title.as_mut().is_some_and(|t| t.open_by_id(id));
            if !opened {
                log::warn!(
                    "Mod `{mod_id}` asked screen_opening for ScreenTarget::{target:?}, which could not open"
                );
                return false;
            }
            if let Some(title) = self.title.as_mut() {
                title.clear_removed_children();
            }
            self.capture(false);
            self.build_screen();
            self.screen_state.observed = self.observed_now();
            self.run_screen_init_post_id(id);
            return true;
        }
        match target {
            ScreenTarget::Pause => {
                self.pause_focus = None;
                self.pause_menu = true;
                self.apply_screen_with_mod_book(Screen::Paused, None);
                self.capture(false);
            }
            ScreenTarget::Options => {
                self.open_options_at_direct(
                    self.title.is_some(),
                    horizon_client::options_ui::Page::Main,
                );
            }
            ScreenTarget::Inventory => {
                self.open_player_inventory_direct();
            }
            ScreenTarget::Advancements => {
                self.open_advancements_direct(self.screen == Screen::Paused);
            }
            ScreenTarget::Stats => {
                self.open_stats_direct();
            }
            ScreenTarget::Chat => {
                self.begin_chat_screen_direct("", false);
            }
            _ => return false,
        }
        self.screen_state.removed_children.clear();
        self.screen_state.observed = self.observed_now();
        let observed = self
            .observed_now()
            .unwrap_or_else(|| self.observe_view(self.screen_change_view(self.screen)));
        self.run_screen_init_post(&observed.view());
        self.screen_state.inventory_redirected = target == ScreenTarget::Inventory;
        true
    }
    /// What `set_screen` does once the hooks have answered: `screen` opens,
    /// and the mod `owner`'s own screen when one answered `ModScreen`.
    fn apply_screen(&mut self, screen: Screen, owner: Option<&str>) {
        // Another screen takes the world's place: the question comes back after it.
        if screen != self.screen {
            self.cover_session_join();
        }
        self.screen_state.build.clear_drawn_widgets();
        self.screen_state.build.presentations.get_mut().close();
        let leaving_mod_screen = self.screen == Screen::Mod && screen != Screen::Mod;
        let abandoning_menu =
            leaving_mod_screen && screen != Screen::Inventory && self.mod_screen_menu().is_some();
        // An overlay can close from its own opened hook, before the next touch poll.
        if self.screen == Screen::Playing && screen != Screen::Playing {
            self.touch_cancel_jump();
        }
        if self.options.agent_rendered() && self.screen != screen {
            self.ui_wait.clicked();
        }
        self.screen = screen;
        if leaving_mod_screen {
            self.native_mod_screen = None;
            self.native_mod_screen_menu = None;
            self.native_replaced_screen = None;
        }
        if screen != Screen::Mod && owner.is_none() {
            self.native_replaced_screen = None;
        }
        if leaving_mod_screen || owner.is_some() {
            // The mod screen is removed, or a new mod screen takes
            // ownership (`ModScreen` replacing a shown one): the menu
            // detached for the old screen at a server close drops with
            // it, so the new screen cannot inherit it. The hooks already
            // ran, with the snapshot still serving their views.
            self.mod_screen_detached_menu = None;
        }
        if abandoning_menu {
            self.close_container();
        }
        if screen == Screen::Playing {
            // `Gui.setScreen(null)`: `SoundManager.resume` (the grab below
            // is its other half). A non-null screen never resumes here, so
            // a pausing screen swapped for a non-pausing one stays paused.
            self.audio.resume();
            // `pause` still holds the value the last redraw computed: a
            // screen closed before its first paused sound tick would leave
            // `pause != sound_paused`, and the next tick's rising edge would
            // pause again with no later resume. Vanilla's rising-edge check
            // runs after the close, when the pause has already fallen.
            self.sound_paused = self.pause;
        }
        if let Some(owner) = owner {
            self.native_mod_screen = Some(owner.to_owned());
        }
        let had_grab = self.native_screen_pointer.grab;
        self.native_screen_pointer.screen_changed(screen);
        if screen == Screen::Playing {
            // Back to the world, which grabs the pointer (`MouseHandler.grabMouse`): a move a
            // mod asked for and not yet made is gone, as the grab leaves vanilla's pointer.
            self.pointer_request.set(None);
        }
        if had_grab && !matches!(screen, Screen::Mod | Screen::Playing) {
            // Another screen replaced a grabbing mod screen: it takes a free pointer.
            self.capture(false);
        } else if had_grab
            && screen == Screen::Playing
            && self.captured
            && !cfg!(target_os = "macos")
        {
            // Back to the world with the pointer still grabbed: `capture(true)` sees it held
            // and skips MouseHandler.grabMouse's KeyMapping.setAll, so restore the keys here.
            self.restore_held_keys();
        }
        if screen == Screen::Mod {
            self.keys.clear();
            self.left = false;
            self.right = false;
            self.mining = None;
            self.capture(false);
        }
        self.build_screen();
    }
    /// The events of one change of screen, in order, for
    /// `set_screen` and for the overlays `observe_screen` announces: `opens`
    /// fires `screen_opening` (`ScreenEvent.Opening`) from `current` to `new`
    /// (a screen of `playing` is vanilla's null) and returns a mod's answer;
    /// then, unless it cancelled, `closes` fires `screen_closing` for
    /// `current`.
    fn screen_change(
        &self,
        current: &ScreenView<'_>,
        new: &ScreenView<'_>,
        opens: bool,
        closes: bool,
    ) -> Option<Answered<ScreenOpening>> {
        let mut outcome = None;
        if opens {
            self.native_screen_opening(current, new, &mut outcome);
        }
        if closes
            && outcome
                .as_ref()
                .is_none_or(|a| a.answer != ScreenOpening::Cancel)
        {
            self.native_screen_closing(current);
        }
        outcome
    }
    /// `screen` as the screen hooks see it while it opens or closes: no
    /// renderer (a test, a window not yet up) leaves its rectangle empty.
    fn screen_change_view(&self, screen: Screen) -> ScreenView<'_> {
        let rect = match &self.renderer {
            Some(renderer) => self.screen_rect(
                &HudBatch::new(
                    [renderer.config.width, renderer.config.height],
                    self.settings.gui_scale_inputs(),
                ),
                screen,
            ),
            None => [0.0; 4],
        };
        let none = screen == Screen::Playing;
        ScreenView::from(mod_api::__private::built::ScreenView {
            id: screen.id(),
            menu: self.screen_menu_name(screen),
            title: self
                .remote
                .as_ref()
                .and_then(|r| r.menu_title_snapshot())
                .or_else(|| {
                    self.detached_menu()
                        .and_then(|detached| detached.title_snapshot.as_deref())
                })
                .filter(|_| !none),
            rect,
            slots: if none || screen == Screen::Mod {
                0
            } else {
                self.slot_count()
            },
            mouse: self.screen_mouse(),
            partial_tick: self.clock.fraction() as f32,
        })
    }
    #[cfg(test)]
    pub(super) fn test_observed_title(&self) -> Option<std::sync::Arc<mod_api::Text>> {
        self.observe_view(self.screen_change_view(self.screen))
            .title
    }
    /// A mod screen covers a title mode: while a mod screen is up for it
    /// (`native_replaced_screen` is `Title`) and the title is still there.
    pub(in crate::game) fn title_replacement_up(&self) -> bool {
        self.screen == Screen::Mod
            && matches!(self.native_replaced_screen, Some(ReplacedScreen::Title(_)))
            && self.title.is_some()
    }
    /// A mod's own screen cannot open now: over a book, a sign editor, a
    /// dialog or a prompt, with neither a player nor a title screen, while a
    /// world loads, or on a guest's behalf.
    pub(super) fn mod_screen_blocked(&self) -> bool {
        self.lan_acting.is_some()
            || (self.player.is_none() && self.title.is_none())
            || self.screen_over_playing()
            || self.remote_loading()
    }

    /// Opens an overlay, one of the screens kept beside `Screen` (the sign
    /// editor, a book or lectern, a dialog, the command, link,
    /// code-of-conduct and server-pack prompts), as `Gui.setScreen` opens
    /// a screen: `screen_opening` fires first with `id` as the new screen,
    /// then `screen_closing` for an overlay it replaces. A mod's `Cancel`
    /// keeps what is open and `open` never runs; `ModScreen` opens the
    /// mod's own screen instead, unless one can't open now. Otherwise `open`
    /// sets the overlay and `screen_init_post` follows. Returns whether
    /// `open` ran. With no mod loaded, on a server's `Game` and on a guest's
    /// behalf, `open` just runs.
    pub(super) fn open_screen_overlay(
        &mut self,
        id: &'static str,
        open: impl FnOnce(&mut Self),
    ) -> bool {
        if !self.screen_hooks_heard() {
            self.cover_session_join();
            open(self);
            self.end_chat_drag();
            self.screen_state.build.reopened();
            self.build_screen();
            return true;
        }
        // What changed earlier this frame is told first, so `screen_state`
        // is what shows now.
        self.observe_screen();
        let decision = {
            let none = self.screen_change_view(Screen::Playing);
            let from = self
                .screen_state
                .observed
                .as_ref()
                .filter(|old| old.overlay);
            let from = from.map(ObservedScreen::view);
            let to = screen_view_with_id(&none, id);
            self.decide_screen(from.as_ref().unwrap_or(&none), &to, from.is_some())
        };
        match decision {
            ScreenDecision::Keep => return false,
            ScreenDecision::ModScreen(mod_id) => {
                if self.screen == Screen::Mod
                    && self.native_replaced_screen == Some(ReplacedScreen::Stock(Screen::Inventory))
                {
                    self.close_container();
                }
                self.native_replaced_screen = None;
                self.apply_screen(Screen::Mod, Some(mod_id));
                self.screen_state.observed = self.observed_now();
                return false;
            }
            ScreenDecision::Vanilla(target, mod_id) => {
                if self.apply_vanilla_target(target, mod_id) {
                    return false;
                }
            }
            ScreenDecision::Open => {}
        }
        self.cover_session_join();
        open(self);
        self.end_chat_drag();
        self.screen_state.build.reopened();
        self.build_screen();
        // Told here, so the frame's `observe_screen` sees no change to announce.
        self.screen_state.observed = self.observed_now();
        self.run_screen_init_post_id(id);
        true
    }

    /// A drag that started in the chat input ends when an overlay takes the input.
    fn end_chat_drag(&mut self) {
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            screen.release();
        }
    }

    /// What `observe_screen` compares with the last frame's.
    fn observed_now(&self) -> Option<ObservedScreen> {
        // Opening, Init and Closing already used these overlay identities and
        // whole-window bounds. Only the presentation hooks use the editor IDs.
        let overlay = self
            .modal_screen_id()
            .or_else(|| self.book.as_ref().map(super::books::BookScreen::id))
            .or_else(|| self.sign_edit.is_some().then_some("sign_editor"));
        let view = match overlay {
            Some(id) => self.observed_overlay_view(id),
            None => self.screen_view_now(),
        };
        view.map(|view| self.observe_view(view))
    }

    fn observe_view(&self, view: ScreenView<'_>) -> ObservedScreen {
        ObservedScreen {
            id: view.id,
            overlay: self.screen == Screen::Playing,
            menu: view.menu.map(str::to_owned),
            title: view.title.and_then(|_| {
                self.remote
                    .as_ref()
                    .and_then(|r| r.shared_menu_title_snapshot())
                    .or_else(|| {
                        self.detached_menu()
                            .and_then(|detached| detached.title_snapshot.clone())
                    })
            }),
            rect: view.rect,
            slots: view.slots,
            mouse: view.mouse,
            partial_tick: view.partial_tick,
        }
    }

    /// Opens the title screen `Title::set_mode` asked for, as
    /// `Minecraft.setScreen` opens the title's screens: `screen_opening` fires
    /// from the title screen shown to the new one, then `screen_closing` for
    /// the one it leaves, and the change applies unless a mod answered
    /// `Cancel`. `ModScreen` covers the current title mode rather than
    /// changing it, governed by `horizonAllowModScreenReplacement`, with
    /// `replaced_screen` reporting the covered mode; protected modes
    /// (onboarding, the ban notice) are never covered and preempt a
    /// replacement. Then `screen_init_post` follows and the frame's
    /// observer is told, so it does not announce it again. Each call also
    /// sets the title's gate: when no mod listens to the screen hooks
    /// (`screen_hooks_heard`), `set_mode` applies at once. Run after each
    /// window event and control command, and each frame.
    pub(super) fn settle_title_mode(&mut self) {
        let gated = self.screen_hooks_heard();
        let replacement_up = self.title_replacement_up();
        let Some(title) = self.title.as_mut() else {
            return;
        };
        title.gated = gated;
        let Some((mode, pending)) = title.take_requested() else {
            let changed_title = self.screen == Screen::Playing
                && self
                    .screen_state
                    .build
                    .drawn_widgets
                    .borrow()
                    .as_ref()
                    .is_some_and(|drawn| drawn.id != title.mode.id());
            if changed_title {
                self.screen_state.build.clear_drawn_widgets();
            }
            return;
        };
        let covered = title.mode.id();
        let current = if replacement_up { "mod" } else { covered };
        let id = mode.id();
        // What changed before is told first.
        let now = self.observed_now();
        self.observe_change(now);
        let decision = {
            let none = self.screen_change_view(Screen::Playing);
            let from = screen_view_with_id(&none, current);
            let to = screen_view_with_id(&none, id);
            self.decide_screen(&from, &to, true)
        };
        match decision {
            ScreenDecision::Keep => {
                // Vetoed: the requested screen drops, and so does its pending
                // side effect — a Realms-create request it carried is restored
                // to the form still on screen, nothing is started or removed.
                if let Some(title) = self.title.as_mut() {
                    title.reject_requested(pending);
                }
                return;
            }
            ScreenDecision::ModScreen(mod_id) => {
                if let Some(title) = self.title.as_mut() {
                    title.reject_requested(pending);
                }
                self.apply_screen_with_mod_book(Screen::Mod, Some(mod_id));
                self.native_replaced_screen = Some(ReplacedScreen::Title(covered));
                self.screen_state.observed = self.observed_now();
                let observed = self
                    .observed_now()
                    .unwrap_or_else(|| self.observe_view(self.screen_change_view(Screen::Mod)));
                self.run_screen_init_post(&observed.view());
                return;
            }
            ScreenDecision::Vanilla(target, mod_id) => {
                if self.apply_vanilla_target(target, mod_id) {
                    if matches!(target, mod_api::ScreenTarget::Options)
                        && let Some(title) = self.title.as_mut()
                    {
                        title.reject_requested(pending);
                    }
                    return;
                }
            }
            ScreenDecision::Open => {}
        }
        self.screen_state.build.presentations.get_mut().close();
        if let Some(title) = self.title.as_mut() {
            title.apply_requested(mode, pending);
            title.clear_removed_children();
        }
        if self.title_replacement_up() {
            self.apply_screen(Screen::Playing, None);
        }
        self.build_screen();
        self.screen_state.observed = self.observed_now();
        self.run_screen_init_post_id(id);
    }

    /// Shows `title`, as `Minecraft.setScreen(new TitleScreen())` (or the
    /// screen it opens on: the multiplayer list, a disconnect, an error)
    /// does at startup and when a world closes. `screen_opening` fires to its
    /// screen, then `screen_closing` for an overlay it replaces, before it
    /// shows; `screen_init_post` follows. `Cancel` cannot keep the title
    /// shut with no world open, but a mod can cover it with its own screen
    /// or select another title mode, under the replacement option and never
    /// over a protected mode.
    pub(super) fn show_title(&mut self, mut title: horizon_client::title::Title) {
        title.set_rule_registry(Arc::new(crate::game::api_values::game_rule_registry()));
        self.show_title_with_registry(title);
    }

    /// Takes the title down as a world opens over it (`setScreen` to the
    /// loading screen, then null): `screen_opening` to no screen, then
    /// `screen_closing` for the title's screen, before it goes. The world
    /// is opening, so a `Cancel` doesn't keep it.
    pub(super) fn hide_title(&mut self) {
        if self.title.is_none() {
            return;
        }
        if self.screen_hooks_heard()
            && let Some(Answered {
                answer: ScreenOpening::Vanilla(target),
                mod_id,
                ..
            }) = self.title_change(None)
        {
            log::warn!(
                "Mod `{mod_id}` asked screen_opening for ScreenTarget::{target:?} while a world is opening"
            );
        }
        if self.title_replacement_up() {
            self.apply_screen(Screen::Playing, None);
        }
        self.title = None;
        self.screen_state.build.clear_drawn_widgets();
        self.screen_state.removed_children.clear();
        self.build_screen();
        self.screen_state.observed = self.observed_now();
    }
    /// The hooks of the title appearing (`to` is its screen) or going
    /// (`None`), from what shows now. What changed before is told first.
    pub(super) fn title_change(
        &mut self,
        to: Option<&'static str>,
    ) -> Option<Answered<ScreenOpening>> {
        let now = self.observed_now();
        self.observe_change(now);
        let none = self.screen_change_view(Screen::Playing);
        // The title's screen or an overlay; a `Screen` told its own change.
        let from = self
            .screen_state
            .observed
            .as_ref()
            .filter(|old| old.overlay);
        let from_screen =
            (self.screen != Screen::Playing).then(|| self.screen_change_view(self.screen));
        let from = match (from, self.title.as_ref()) {
            (Some(old), _) => Some(old.view()),
            // No renderer yet (startup, a test): the title is still known.
            // A title replacement is the screen actually closing, so it
            // reports as `mod`, as Escape and `settle_title_mode` report it.
            (None, Some(title)) => Some(screen_view_with_id(
                &none,
                if self.title_replacement_up() {
                    "mod"
                } else {
                    title.mode.id()
                },
            )),
            (None, None) => from_screen,
        };
        let to = to.map(|id| screen_view_with_id(&none, id));
        self.screen_change(
            from.as_ref().unwrap_or(&none),
            to.as_ref().unwrap_or(&none),
            true,
            from.is_some(),
        )
    }

    pub(super) fn observe_screen(&mut self) {
        self.settle_title_mode();
        // Keeps the build on the frame's window size and drops it once nothing
        // shows; an unchanged frame compares and builds nothing.
        self.build_screen();
        // Free with no native mod: the snapshot clones the title and menu.
        if mod_api::__private::mods().is_empty() {
            return;
        }
        let current = self.observed_now();
        self.observe_change(current);
    }
    /// What the frame's screen changed since the last one. The `Screen` list,
    /// the overlays' opening and the title's screens announce their own
    /// changes before they apply (`set_screen`, `open_screen_overlay`,
    /// `settle_title_mode`, `show_title`, `hide_title`); what is left, an
    /// overlay closing, is announced here, through the same `screen_change`
    /// and in the same order, but after the change. `screen_init_post`
    /// follows for every kind, on opening and on a resize.
    fn observe_change(&mut self, current: Option<ObservedScreen>) {
        let reopened = std::mem::take(&mut self.screen_state.menu_opened);
        self.screen_state.inventory_redirected = false;
        let changed = match (&self.screen_state.observed, &current) {
            (Some(old), Some(new)) => {
                (reopened && !new.overlay) || old.id != new.id || old.menu != new.menu
            }
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.screen_state.build.clear_drawn_widgets();
            self.screen_state.build.presentations.get_mut().close();
            let old = self
                .screen_state
                .observed
                .as_ref()
                .filter(|old| old.overlay);
            let opens = current.as_ref().is_some_and(|new| new.overlay)
                || (current.is_none() && old.is_some());
            if old.is_some() || opens {
                let none = self.screen_change_view(Screen::Playing);
                let from = old.map(ObservedScreen::view);
                let to = current.as_ref().map(ObservedScreen::view);
                self.screen_change(
                    from.as_ref().unwrap_or(&none),
                    to.as_ref().unwrap_or(&none),
                    opens,
                    from.is_some(),
                );
            }
            if let Some(new) = &current {
                self.run_screen_init_post(&new.view());
            }
        } else if let (Some(old), Some(new)) = (&self.screen_state.observed, &current)
            && old.rect != new.rect
        {
            self.run_screen_init_post(&new.view());
        }
        self.screen_state.observed = current;
    }

    /// Fires `screen_init_post` for an overlay or title screen `id` using the
    /// full window as its view.
    pub(super) fn run_screen_init_post_id(&mut self, id: &'static str) {
        let observed = {
            let none = self.screen_change_view(Screen::Playing);
            self.observe_view(screen_view_with_id(&none, id))
        };
        self.run_screen_init_post(&observed.view());
    }

    /// Fires `screen_init_pre`, then `screen_init_post` with the screen's
    /// built controls in registration order, applying any removals until
    /// the next re-init.
    pub(super) fn run_screen_init_post(&mut self, screen: &ScreenView<'_>) {
        self.screen_state.build.clear_drawn_widgets();
        self.native_screen_init_pre(screen);
        self.native_screen_init_post(screen);
        if !mod_api::__private::listened(mod_api::HookId::ScreenInitPostV2) {
            return;
        }
        let is_title = self
            .title
            .as_ref()
            .is_some_and(|title| title.mode.id() == screen.id);
        self.screen_state.removed_children.clear();
        let [_, _, rw, rh] = screen.rect;
        let (w, h) = if rw > 0.0 && rh > 0.0 {
            (rw, rh)
        } else {
            self.screen_state.build.size()
        };

        let mut children = if let Some(title) = self.title.as_mut().filter(|_| is_title) {
            title.clear_removed_children();
            title.mods = self.settings.mods.installed.len();
            title.init_children(w, h, &self.gui.atlas)
        } else if screen.id == "paused" {
            self.pause_init_children(w, h)
        } else {
            Vec::new()
        };

        let initial_ids: Vec<String> = children.iter().map(|c| c.id.clone()).collect();
        self.native_screen_init_post_v2(screen, &mut children);

        if initial_ids.is_empty() {
            return;
        }
        let kept: std::collections::HashSet<&str> =
            children.iter().map(|c| c.id.as_str()).collect();
        let removed: std::collections::HashSet<String> = initial_ids
            .into_iter()
            .filter(|id| !kept.contains(id.as_str()))
            .collect();
        if removed.is_empty() {
            return;
        }
        if let Some(title) = self.title.as_mut().filter(|_| is_title) {
            title.set_removed_children(removed);
        } else if screen.id == "paused" {
            self.screen_state.removed_children = removed;
        }
    }
}
