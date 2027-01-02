//! The mouse in play: the look it turns, the pointer grab (`MouseHandler.grabMouse` /
//! `releaseMouse`), the cursor icon, and pausing a world whose window loses focus.
use super::*;
#[cfg(target_os = "linux")]
use winit::platform::wayland::WindowExtWayland;

impl Game<'_> {
    /// The options `MouseHandler.turnPlayer` reads.
    pub(super) fn look_options(&self) -> LookOptions {
        LookOptions {
            sensitivity: f64::from(self.settings.sensitivity),
            smooth_camera: self.smooth_camera,
            scoping: self.camera_type.is_first_person() && self.scoping(),
            invert_x: self.settings.invert_x,
            invert_y: self.settings.invert_y,
            // Horizon's polar spyglass look: the option's own policy lives in
            // `spyglass_polar_look`, its own module of the Horizon layer, and is read here, at
            // the call, so the engine's mouse only gets the plain scale. `cfg!` is the house
            // gate for Horizon code (`docs/forking.md`), read beside the option it wraps.
            yaw_scale: crate::spyglass_polar_look::yaw_scale(
                self.pitch,
                cfg!(feature = "horizon-extras") && self.settings.extras.spyglass_polar_look,
            ),
        }
    }
    /// `MouseHandler.handleAccumulatedMovement` and `Entity.turn`, once per frame.
    /// An agent moving the mouse (`mouse-move`) counts as a grabbed pointer in
    /// an active window, as it cannot grab the real one.
    pub(super) fn apply_mouse_look(&mut self) {
        let mut look = self.look_options();
        let time = self.started.elapsed().as_secs_f64();
        let pointer = self.captured || self.agent_pointer;
        let grabbed = pointer && self.screen == Screen::Playing && self.player.is_some();
        let active = self.focused || self.agent_pointer;
        if active
            && grabbed
            && mod_api::__private::listened(mod_api::HookId::CalculatePlayerTurn)
            && let Some(remote) = &self.remote
        {
            self.native_calculate_player_turn(
                self.own_entity_id(),
                remote.profile,
                &mut look.sensitivity,
                &mut look.smooth_camera,
            );
        }
        if let Some((xo, yo)) = self
            .mouse
            .handle_accumulated_movement(time, active, grabbed, look)
        {
            self.look_turn(xo, yo);
            self.agent.mouse_look_applied();
        }
    }
    /// A look from any device, in `Entity.turn` units: the tutorial's "look
    /// around" step hears it and Horizon's zoom slows it, for the mouse and a
    /// controller alike.
    pub(super) fn look_turn(&mut self, x: f64, y: f64) {
        self.tutorial.mouse(x, y);
        let zoom = self.zoom_turn_scale();
        self.turn_player(x * zoom, y * zoom);
    }
    /// `Minecraft.pause`: a single-player game with a pausing screen open, or
    /// with the reload's `LoadingOverlay` up (`LoadingOverlay.isPauseScreen`).
    pub(super) fn pauses_game(&self) -> bool {
        self.has_singleplayer_server()
            && !self.is_published()
            && !self.has_split_players()
            && self.title.is_none()
            && (self.reload_overlay_shown()
                || top_screen_pauses(
                    // A dialog (and its warning or waiting screen) is the
                    // screen Minecraft set, over whatever was open.
                    self.dialog_open().then(|| self.dialogs.pauses_world()),
                    self.book.as_ref().map(|book| book.pauses_world()),
                    if self.screen == Screen::Mod {
                        self.native_replaced_screen
                            .map(|s| s.is_pause_screen())
                            .unwrap_or(false)
                    } else {
                        self.screen.is_pause_screen()
                    },
                    self.win_screen_pauses(),
                ))
    }
    /// A screen open over gameplay while `screen` stays `Playing`: a book or
    /// lectern, a sign, a server dialog, the code of conduct, a link or
    /// server pack prompt (vanilla's `Minecraft.screen` is set for each).
    pub(super) fn screen_over_playing(&self) -> bool {
        self.book.is_some() || self.sign_edit.is_some() || self.prompt_open()
    }
    /// A connection's screen is over the world (`remote_screen_up`) with no
    /// screen of the player's own: vanilla's `screen` is the `ConnectScreen`
    /// or `LevelLoadingScreen` then, not null, though `screen` reads `Playing`.
    pub(super) fn loading_screen_up(&self) -> bool {
        self.screen == Screen::Playing && self.remote_screen_up()
    }
    /// A prompt is up: over the world or over another open screen, it takes the input and is
    /// answered first, in the order of `handle_window_event`'s arms and of what draws on top.
    pub(super) fn prompt_open(&self) -> bool {
        self.dialog_open()
            || self.code_of_conduct.is_some()
            || self.link_prompt.is_some()
            || self.session_joins.asking()
            || self.command_prompt.is_some()
            || self.server_packs.prompt.is_some()
    }
    /// `Minecraft.pauseIfInactive`: a window without focus for more than 500 ms
    /// pauses the game. An open screen (books, signs, the pack prompt, a server
    /// dialog) stays instead of pausing (`Gui.setPauseScreen`). So does the
    /// level loading screen, drawn over `Screen::Playing` while a world's
    /// terrain comes in: vanilla's `screen` is the `LevelLoadingScreen` then,
    /// not null (#19952).
    pub(super) fn pause_if_inactive(&mut self) {
        if self
            .focus_lost
            .is_some_and(|t| t.elapsed() > Duration::from_millis(500))
        {
            self.open_focus_pause();
        }
    }

    fn open_focus_pause(&mut self) {
        if self.control.is_some()
            // A replay plays on whatever the window's focus.
            || self.replay.playing()
            || self.options.no_pause
            || !self.settings.file.bool("pauseOnLostFocus")
            || self.pad_keeps_playing_unfocused()
        {
            return;
        }
        if self.screen == Screen::Playing
            && !self.remote_screen_up()
            && self.player.is_some()
            && self.book.is_none()
            && self.sign_edit.is_none()
            && self.server_packs.prompt.is_none()
            && !self.session_joins.asking()
            && !self.dialog_open()
        {
            self.pause_focus = None;
            self.set_screen(Screen::Paused);
        }
        // Minecraft.pauseGame cancels the use behind a screen that stayed too.
        self.cancel_use_for_pause();
    }
    /// Apply the screen's pause policy and let native hooks observe the change.
    pub(super) fn update_pause_state(&mut self) {
        let paused = self.pauses_game();
        if paused != self.pause {
            let mut cancel = false;
            self.native_client_pause_change_pre(paused, &mut cancel);
            if !cancel {
                self.pause = paused;
                self.native_client_pause_change_post(paused);
            }
        }
    }

    /// The app may stop receiving events immediately after suspension.
    #[cfg(any(target_os = "android", test))]
    pub(super) fn pause_for_android_suspend(&mut self) {
        if self.title.is_none()
            && self.has_singleplayer_server()
            && !self.is_published()
            && !self.has_split_players()
        {
            self.open_focus_pause();
        }
        self.update_pause_state();
        if let Some(server) = &self.integrated {
            server.set_paused(self.pause);
        }
    }

    /// `KeyMapping.setAll`: every key physically held is held again, as the
    /// mapping it is bound to, so a key pressed or kept down behind a screen
    /// counts once the game has the keyboard back. A sneak or sprint that
    /// toggles keeps its toggle state (`shouldSetOnIngameFocus`).
    pub(in crate::game) fn restore_held_keys(&mut self) {
        let held: Vec<KeyCode> = self.physical_keys.iter().copied().collect();
        let toggles = [self.settings.toggle_crouch, self.settings.toggle_sprint];
        for key in held {
            for mapped in self.settings.keys.translate_all(key) {
                match mapped {
                    Ok(slot_key @ (KeyCode::ShiftLeft | KeyCode::ControlLeft)) => {
                        let slot = usize::from(slot_key == KeyCode::ControlLeft);
                        if !toggles[slot] {
                            self.toggles.0[slot].set_down(true, false);
                            self.sync_toggle(slot);
                        }
                    }
                    Ok(other) => {
                        self.keys.insert(other);
                    }
                    Err(_) => {}
                }
            }
        }
    }
    /// How much of winit's `DeviceEvent::MouseMotion` is the person's motion:
    /// on X11 a confined pointer grab delivers every raw device event twice,
    /// once as the grab owner and once as the root-window selection
    /// (rust-windowing/winit#2846, #3773), so half of the doubled stream is
    /// the motion. One with no grab, a locked one, or off X11.
    pub(super) fn device_motion_scale(&self) -> f64 {
        #[cfg(target_os = "linux")]
        let x11 = self
            .window
            .as_ref()
            .is_some_and(|window| window.xdg_toplevel().is_none());
        #[cfg(not(target_os = "linux"))]
        let x11 = false;
        confined_grab_motion_scale(self.capture_mode, x11)
    }
    /// `MouseHandler.grabMouse` / `releaseMouse`. Both put the pointer at
    /// the window's centre, so a screen opened from gameplay (inventory,
    /// chest, pause, chat, sign, book, death) starts with the cursor in the
    /// middle instead of wherever the system last left it. Releasing when
    /// already released does nothing, so moving from screen to screen keeps
    /// the cursor where it is. Like GLFW's `glfwSetCursorPos`, nothing warps
    /// while the window is unfocused (losing focus releases the pointer).
    pub(super) fn capture(&mut self, capture: bool) {
        self.capture_inner(capture, false);
    }
    fn capture_inner(&mut self, capture: bool, vanilla_grab: bool) {
        // A guest's action (`as_guest`) opens and closes screens on the
        // guest's own client: the window's pointer stays the host's (#687).
        if self.lan_acting.is_some() {
            return;
        }
        // MouseHandler.grabMouse never captures an inactive window, and vanilla
        // grabs only on `setScreen(null)`: the pack prompt and server dialogs
        // are screens over the world that keep the pointer. The title screen is
        // a screen too. `focused` starts true and only follows Focused events,
        // so a window that opened in the background (never focused, so never
        // told it lost the focus) is asked itself (`Minecraft.isWindowActive`).
        let guards = self.grab_guards(capture);
        if grab_refused(guards) {
            return;
        }
        // `mouse_grab_pre`: a mod keeps the pointer free when the game is
        // about to grab it, and a cancelled grab does nothing at all.
        if grab_hook_fires(
            capture,
            self.captured,
            self.keyboard_mouse,
            self.mouse_grab_hook_active,
        ) && (self.window.is_some() || self.options.agent_session.is_some())
        {
            self.mouse_grab_hook_active = true;
            let mut canceled = false;
            self.native_mouse_grab_pre(&mut canceled);
            self.mouse_grab_hook_active = false;
            if canceled {
                return;
            }
        }
        // A veto cancels the whole grab. Once accepted, vanilla sets
        // missTime even if the OS later refuses to lock the pointer.
        if vanilla_grab
            && grab_sets_miss_time(
                guards,
                self.captured,
                self.keyboard_mouse,
                self.lan_acting.is_some(),
            )
        {
            self.hand_input.clicks.miss_time = 10000;
        }
        // The container screen's press state belongs to the screen: a screen
        // that takes the pointer over starts with its own state, as
        // `AbstractContainerScreen` does, so a press whose release never
        // arrived (the pointer left the window) cannot wedge the next
        // screen's quick move and clicks.
        self.reset_inventory_clicks();
        if !capture {
            self.stop_mining();
        }
        // The real pointer takes over from an agent's.
        self.agent_pointer = false;
        // Splitscreen: another player has the pointer; this one's menus leave it alone.
        if !self.keyboard_mouse {
            self.captured = false;
            self.capture_mode = None;
            return;
        }
        // A mod screen that grabs the pointer keeps the world's keys up.
        if capture && !self.captured && !cfg!(target_os = "macos") && self.screen != Screen::Mod {
            // MouseHandler.grabMouse: KeyMapping.setAll unless
            // InputQuirks.RESTORE_KEY_STATE_AFTER_MOUSE_GRAB is off (macOS).
            self.restore_held_keys();
        }
        // A session owns a logical pointer, including focus, grab hooks and
        // the return to centre when a menu opens. It has no desktop cursor.
        if self.options.agent_session.is_some() {
            let was_grabbed = std::mem::replace(&mut self.captured, capture);
            if let Some(metrics) = self.pointer_metrics()
                && let Some(pos) = horizon_client::mouse::mouse_position_after_grab_change(
                    capture,
                    was_grabbed,
                    metrics.screen,
                )
            {
                self.cursor = metrics.project(pos.into());
            }
            return;
        }
        let Some(window) = &self.window else { return };
        let size = self.renderer.as_ref().map_or_else(
            || window.inner_size().into(),
            |r| [r.config.width, r.config.height],
        );
        let [vx, vy] = self.view_at.map(f64::from);
        let centre = winit::dpi::PhysicalPosition::new(
            vx + f64::from(size[0]) / 2.0,
            vy + f64::from(size[1]) / 2.0,
        );
        let warp = |window: &Window| {
            let _ = window.set_cursor_position(centre);
        };
        let was_grabbed = self.captured;
        if self.internal_grab() {
            // Its grab is internal (an agent turns the view with `mouse-move`). A grab the
            // window already held when a scripted run began stays the system's until the
            // run ends (`settle_after_run`).
            if capture {
                self.mouse.set_ignore_first_move();
            }
            self.captured = capture;
        } else if capture {
            self.mouse.set_ignore_first_move();
            // macOS warps by re-associating the mouse with the pointer,
            // which undoes a Locked grab and leaves the pointer free: warp
            // first there. Wayland moves a pointer only while it is locked,
            // so everywhere else warp after grabbing (Windows does both).
            #[cfg(target_os = "macos")]
            warp(window);
            // Windows clips a Locked pointer to a 1x1 rectangle where it is, and `SetCursorPos`
            // stays inside that clip: warp first, or the pointer stays frozen wherever it was
            // (over another window, on another monitor) instead of the window's centre (#6076).
            #[cfg(windows)]
            if self.focused {
                warp(window);
            }
            self.capture_mode = if window.set_cursor_grab(CursorGrabMode::Locked).is_ok() {
                Some(CursorGrabMode::Locked)
            } else if window.set_cursor_grab(CursorGrabMode::Confined).is_ok() {
                Some(CursorGrabMode::Confined)
            } else {
                None
            };
            self.captured = self.capture_mode.is_some();
            // Windows already warped above, inside the clip's own position.
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            if self.captured && self.focused {
                warp(window);
            }
        } else {
            if self.captured {
                // Wayland moves a pointer only as the locked pointer's
                // position hint, which the compositor applies as the lock
                // goes (sway and Hyprland do): set it before ungrabbing.
                // X11, Windows and macOS warp, so warp again once free
                // (Wayland refuses that one).
                if self.focused {
                    warp(window);
                }
                let _ = window.set_cursor_grab(CursorGrabMode::None);
                if self.focused {
                    warp(window);
                }
            } else {
                let _ = window.set_cursor_grab(CursorGrabMode::None);
            }
            self.captured = false;
            self.capture_mode = None;
        }
        // MouseHandler.grabMouse and releaseMouse: the mouse position is
        // the window's centre whenever the pointer's grab state changes, so
        // a screen opened from gameplay starts with the cursor in the middle
        // and the game starts with it away from the screen's last spot.
        if let Some(pos) =
            horizon_client::mouse::mouse_position_after_grab_change(capture, was_grabbed, size)
        {
            let metrics = Self::gui_metrics(size, self.settings.gui_scale_inputs());
            self.cursor = metrics.project(pos.into());
        }
        if !self.internal_grab() {
            self.apply_native_cursor(window);
            window.set_cursor_visible(!self.captured);
        }
    }
    /// `GLFW.glfwSetCursorPos` from a mod's screen (`ClientHost::set_pointer`; Create's
    /// `ValueSettingsScreen.setCursor`): queues the pointer's move to `at`, in GUI pixels, for
    /// `apply_pointer_request` once the running hook returns. False, with nothing queued, for a
    /// coordinate that is not finite or when the pointer isn't free over a screen.
    pub(in crate::game) fn set_pointer(&self, at: [f32; 2]) -> bool {
        if !at.iter().all(|v| v.is_finite()) || !self.pointer_free_over_screen() {
            return false;
        }
        self.pointer_request.set(Some((at[0], at[1])));
        true
    }

    /// The screen hooks' screen is open, and this player's pointer is free over it: not grabbed
    /// by the world or a mod's screen, and not another splitscreen player's.
    fn pointer_free_over_screen(&self) -> bool {
        self.keyboard_mouse && !self.captured && self.screen_view_now().is_some()
    }

    /// A move `set_pointer` queued while this frame was being made (from `screen_init_post`,
    /// say) is drawn by it: the pointer is put there for the drawing, and answered where it
    /// was, so `apply_pointer_request` still makes the move, with its events, afterwards.
    /// Returns what to hand `end_pointer_for_frame`.
    pub(in crate::game) fn pointer_for_frame(&mut self) -> Option<[super::GuiPointer; 2]> {
        let (x, y) = self.pointer_request.get()?;
        if !self.pointer_free_over_screen() {
            return None;
        }
        let metrics = self.pointer_metrics()?;
        let scale = metrics.scale;
        let position =
            winit::dpi::PhysicalPosition::new(f64::from(x * scale), f64::from(y * scale));
        let was = self.cursor;
        self.cursor = metrics.project(position);
        self.warp_window_pointer(position);
        Some([was, self.cursor])
    }
    /// The frame is made: the pointer is back where the events had it, unless it moved since.
    pub(in crate::game) fn end_pointer_for_frame(&mut self, moved: Option<[super::GuiPointer; 2]>) {
        if let Some([was, shown]) = moved
            && self.cursor.position == shown.position
            && self.pointer_request.get().is_some()
        {
            self.cursor = was;
        }
    }
    /// The window's own pointer to `position` in it, as `glfwSetCursorPos`: only while the
    /// window has the focus, and never in an agent's run.
    fn warp_window_pointer(&self, position: winit::dpi::PhysicalPosition<f64>) {
        if let Some(window) = &self.window
            && self.focused
            && !self.internal_grab()
        {
            let [vx, vy] = self.view_at.map(f64::from);
            let at = winit::dpi::PhysicalPosition::new(vx + position.x, vy + position.y);
            let _ = window.set_cursor_position(at);
        }
    }
    /// The move `set_pointer` queued, as GLFW makes it: the window's pointer goes to the GUI
    /// position times the GUI scale (while the window has the focus, and never in an agent's
    /// run, `internal_grab`), and `MouseHandler.onMove` hears of it, here a `CursorMoved` of the
    /// game's own (`InputOrigin::Game`) through the window's handler, so the cursor, the screen's
    /// drag and the input log follow as for the mouse's own motion, without taking the menu from
    /// a controller. Dropped when the screen closed or the pointer was grabbed since.
    pub(in crate::game) fn apply_pointer_request(&mut self, event_loop: &dyn EventLoopCtl) {
        let Some((x, y)) = self.pointer_request.take() else {
            return;
        };
        if !self.pointer_free_over_screen() {
            return;
        }
        let Some(scale) = self.gui_batch().map(|batch| batch.scale) else {
            return;
        };
        let position =
            winit::dpi::PhysicalPosition::new(f64::from(x * scale), f64::from(y * scale));
        self.warp_window_pointer(position);
        let id = self
            .window
            .as_ref()
            .map_or_else(winit::window::WindowId::dummy, |w| w.id());
        self.pointer_moved_by_game(position);
        // Without the pad's place, this move is not taken for the window telling again where the
        // mouse already was (`key_focus_mouse`): the screen hears of it.
        let pad_pointer = self.pad.menu.pos.take().is_some();
        self.handle_window_event(
            event_loop,
            id,
            WindowEvent::CursorMoved {
                device_id: winit::event::DeviceId::dummy(),
                position,
            },
            super::input_trace::InputOrigin::Game,
        );
        // A controller's pointer goes on from there.
        if pad_pointer {
            self.pad.menu.pos = Some(self.cursor.input());
        }
    }

    /// Whether the mouse pointer is grabbed (`MouseHandler.mouseGrabbed`):
    /// held and hidden in the window, turning the player in the world or read
    /// by a grabbing mod screen, as opposed to free over a screen or after
    /// `set_mouse_grabbed(false)`.
    pub(super) fn mouse_grabbed(&self) -> bool {
        self.captured
    }
    /// Grabs or releases the pointer in the world, as vanilla's
    /// `MouseHandler.grabMouse` and `releaseMouse` do when a screen closes
    /// or opens. Grabbing needs no screen open (a mod's own screen keeps
    /// `mod_screen_grab_pointer`), a player, and the window's focus here and
    /// now, and it asks the `mouse_grab_pre` hook first: a grab the window
    /// cannot take now or the hook keeps free is asked again when the focus
    /// returns. Releasing also ends a grabbing mod screen's grab and cancels
    /// the regrab owed on the focus's return. True when the pointer is
    /// grabbed after the call.
    pub(super) fn set_mouse_grabbed(&mut self, grabbed: bool) -> bool {
        // A guest's action runs on the host's window: its pointer is the
        // host's, as in `capture`.
        if self.lan_acting.is_some() {
            return grabbed && self.captured;
        }
        if !grabbed {
            self.native_screen_pointer.grab = false;
            self.regrab_on_refocus = false;
            if self.captured {
                self.capture(false);
            }
            return false;
        }
        if self.captured {
            return true;
        }
        if self.title.is_some()
            || self.screen != Screen::Playing
            || self.screen_over_playing()
            || self.remote_screen_up()
            || !self.keyboard_mouse
            || self.player.is_none()
        {
            return false;
        }
        self.capture(true);
        if !self.captured {
            // Refused, unfocused or kept free by the hook: the wish is kept
            // for the focus's return, as `mod_screen_grab_pointer` keeps it.
            self.regrab_on_refocus = true;
        }
        self.captured
    }
    /// What `MouseHandler.grabMouse` looks at before it takes the pointer,
    /// for `capture` and for `capture_vanilla_grab`'s `missTime` alike.
    fn grab_guards(&self, capture: bool) -> Grab {
        Grab {
            capture,
            title_open: self.title.is_some(),
            game_focused: self.focused,
            window_focused: self.window.as_ref().is_none_or(|window| window.has_focus()),
            internal_grab: self.internal_grab(),
            unclaimed_window: self.unclaimed_window,
            scripted_run: self.scripted_run(),
            keeps_pointer: self.server_packs.prompt.is_some()
                || self.dialog_open()
                || self.command_prompt.is_some()
                || self.session_joins.asking()
                || screen_keeps_pointer(self.screen, self.native_screen_pointer.grab),
        }
    }
    /// Whether `capture(true)` would be refused from the state this game is
    /// in now: windowless fixtures cannot grab, so their `captured` alone
    /// cannot tell a screen guard from no window.
    #[cfg(test)]
    pub(crate) fn capture_would_be_refused(&self) -> bool {
        grab_refused(self.grab_guards(true))
    }
    /// `MouseHandler.grabMouse` for vanilla's own callers that grab with no
    /// screen behind them: `LevelLoadingScreen.onClose` (through
    /// `Gui.setScreen(null)`, `capture_loaded_world`) and
    /// `MouseHandler.onButton`'s press-to-grab. Vanilla sets
    /// `missTime = 10000` inside `grabMouse`, after the window-active and
    /// already-grabbed guards, so `startAttack` stays blocked until
    /// `continueAttack` sees the button released. Horizon's simulated grabs
    /// (`internal_grab`: offscreen, unclaimed, scripted) and its
    /// refocus/settle regrabs have no vanilla grab behind them and keep
    /// plain `capture`, which never sets it.
    pub(super) fn capture_vanilla_grab(&mut self) {
        self.capture_inner(true, true);
    }
    /// The game's pointer grab leaves the system pointer where the person at the computer has
    /// it: a genuinely hidden `--offscreen` run, an agent's window no one has clicked yet, or a
    /// scripted run, which plays the game while the person may be using the computer.
    pub(super) fn internal_grab(&self) -> bool {
        (self.options.offscreen && !self.split_window)
            || self.unclaimed_window
            || self.scripted_run()
    }
    /// A person pressed a mouse button inside the agent's window (`at_unclaimed`): from now on
    /// it is a window like any other, and that press takes the pointer
    /// (`MouseHandler.onPress`) instead of attacking. The focus changes it didn't hear while
    /// unclaimed, or an agent's `pad focus`, may have left the game's idea of the focus apart
    /// from the window's: it catches up first, as a `Focused` would have told it. So do the
    /// modifiers the person holds (`held_modifiers`).
    pub(super) fn claim_window(&mut self, event_loop: &dyn EventLoopCtl) {
        self.unclaimed_window = false;
        self.captured = false;
        // A regrab owed since an agent's `pad focus false` would take the pointer as the focus
        // catches up, and the press would then attack.
        self.regrab_on_refocus = false;
        let Some(window) = &self.window else { return };
        let (id, focused) = (window.id(), window.has_focus());
        if focused != self.focused {
            self.handle_window_event(
                event_loop,
                id,
                WindowEvent::Focused(focused),
                input_trace::InputOrigin::User,
            );
        }
        if let Some(modifiers) = self.unclaimed_modifiers.take() {
            self.handle_window_event(
                event_loop,
                id,
                WindowEvent::ModifiersChanged(modifiers),
                input_trace::InputOrigin::User,
            );
        }
    }
    /// Once a scripted run is over, the person's last click into the window or away from it
    /// applies (`held_focus`), and the system pointer follows the grab the run left inside the
    /// game, as if the window had taken or released it now.
    pub(super) fn settle_after_run(&mut self, event_loop: &dyn EventLoopCtl) {
        if self.scripted_run() {
            return;
        }
        if let Some(focused) = self.focus_after_run.take() {
            let id = self
                .window
                .as_ref()
                .map_or_else(WindowId::dummy, |w| w.id());
            self.handle_window_event(
                event_loop,
                id,
                WindowEvent::Focused(focused),
                input_trace::InputOrigin::User,
            );
        }
        // Outside a run, a window whose grab is the system's holds it exactly while the game
        // has it grabbed; only a run leaves the two apart.
        if !self.internal_grab() && self.captured != self.capture_mode.is_some() {
            let grab = self.captured;
            self.captured = self.capture_mode.is_some();
            self.capture(grab);
        }
    }
    /// A Linux window manager can release the native pointer grab while the
    /// window remains focused. Reapply the recorded mode on the next gameplay
    /// click or wheel event, without warping the pointer or consuming input.
    pub(super) fn reassert_pointer_capture(&mut self) {
        #[cfg(target_os = "linux")]
        if self.screen == Screen::Playing
            && self.focused
            && self.captured
            && !self.options.offscreen
            && !self.internal_grab()
            && let (Some(window), Some(mode)) = (&self.window, self.capture_mode)
        {
            // The forced release/regrab workaround is specific to X11. Keep
            // Wayland's pointer constraints on the existing path until that
            // backend has equivalent validation.
            if window.xdg_toplevel().is_some() {
                return;
            }
            let other = match mode {
                CursorGrabMode::Locked => CursorGrabMode::Confined,
                CursorGrabMode::Confined => CursorGrabMode::Locked,
                CursorGrabMode::None => return,
            };
            // winit skips an identical grab request on X11. Clear its recorded mode first so a
            // compositor-released grab is actually requested again.
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            self.capture_mode = if window.set_cursor_grab(mode).is_ok() {
                Some(mode)
            } else if window.set_cursor_grab(other).is_ok() {
                Some(other)
            } else {
                None
            };
            self.captured = self.capture_mode.is_some();
            self.apply_native_cursor(window);
            window.set_cursor_visible(!self.captured);
        }
    }
    /// `GuiGraphicsExtractor.applyCursor` -> `Window.selectCursor` at the end
    /// of a frame: the cursor the frame's widgets asked for, set on the window
    /// only when it changes.
    pub(super) fn apply_cursor_icon(&mut self) {
        use horizon_client::widgets::Cursor;
        let wanted = horizon_client::widgets::take_cursor();
        #[cfg(target_os = "ios")]
        self.touch_cursor(wanted);
        // The widgets under the keyboard's hidden pointer aren't under the
        // mouse (`handleCursor` asks only for a hovered widget).
        let effective = if self.settings.allow_cursor_changes && !self.key_focus_driving() {
            wanted
        } else {
            Cursor::Arrow
        };
        if !self.keyboard_mouse || effective == self.cursor_icon {
            return;
        }
        self.cursor_icon = effective;
        if !self.internal_grab()
            && !self.captured
            && let Some(window) = self.window.clone()
        {
            self.apply_native_cursor(&window);
        }
    }

    pub(super) fn apply_native_cursor(&self, window: &Window) {
        match native_cursor(self.captured, self.cursor_icon) {
            NativeCursor::Hidden => {
                if let Some(cursor) = &self.hidden_cursor {
                    window.set_cursor(cursor.clone());
                }
            }
            NativeCursor::Screen(cursor) => {
                window.set_cursor(cursor_icon(cursor));
            }
        }
    }
    /// LevelLoadingScreen.onClose -> Gui.setScreen(null) -> grabMouse.
    pub(super) fn capture_loaded_world(&mut self) {
        // Loading may finish after focus was lost or another screen opened.
        if self.title.is_none() && self.screen == Screen::Playing {
            self.capture_vanilla_grab();
        }
    }
    /// The window came back into focus after holding the pointer: the system
    /// dropped the grab with the focus, and vanilla's grab outlives it
    /// (`MouseHandler.mouseGrabbed` stays true while GLFW keeps the cursor
    /// mode), so the game takes the pointer again without waiting for a
    /// click. A screen that is open keeps it free, as releasing the pointer
    /// for that screen did: it is the screen, not the focus, that shows it.
    pub(super) fn regrab_on_refocus(&mut self) {
        if self.replay.playing() {
            self.regrab_on_refocus = false;
            self.capture(false);
            return;
        }
        let held = std::mem::take(&mut self.regrab_on_refocus);
        if native_hooks::refocus_regrabs(held, self.screen, self.native_screen_pointer.grab) {
            self.capture(true);
        }
    }
}

/// Which of the things over gameplay decides `Minecraft.pause`: a dialog is
/// its own `DialogScreen` (Minecraft set it over whatever was open) and
/// comes first, then a book, else `Gui.screen`; the win screen's poem rides
/// with its screen. `None` means that kind of screen is not open.
fn top_screen_pauses(dialog: Option<bool>, book: Option<bool>, screen: bool, win: bool) -> bool {
    dialog.or(book).unwrap_or(screen || win)
}

/// What `MouseHandler.grabMouse` looks at before it takes the pointer.
#[derive(Clone, Copy)]
struct Grab {
    capture: bool,
    /// The title screen is up. `Gui.setScreen` grabs only for a null screen.
    title_open: bool,
    game_focused: bool,
    /// `Minecraft.isWindowActive`: `window.isFocused`.
    window_focused: bool,
    /// Offscreen, unclaimed or scripted: nobody at the computer holds this pointer.
    internal_grab: bool,
    unclaimed_window: bool,
    scripted_run: bool,
    /// A pack prompt, a server dialog or the command prompt is a screen over the world.
    keeps_pointer: bool,
}

/// Whether `MouseHandler.grabMouse` sets `missTime` for this grab: the grab
/// is taken (not refused, not already held) by this window's own keyboard
/// and mouse, not a guest action on the host's window and not one of
/// Horizon's simulated grabs, which have no vanilla grab behind them.
fn grab_sets_miss_time(
    grab: Grab,
    already_grabbed: bool,
    keyboard_mouse: bool,
    guest_action: bool,
) -> bool {
    grab.capture
        && !already_grabbed
        && keyboard_mouse
        && !guest_action
        && !grab.internal_grab
        && !grab_refused(grab)
}

fn screen_keeps_pointer(screen: Screen, mod_grab: bool) -> bool {
    screen != Screen::Playing && !(screen == Screen::Mod && mod_grab)
}

/// Whether `MouseHandler.grabMouse` leaves the pointer free.
fn grab_refused(grab: Grab) -> bool {
    if !grab.capture {
        return false;
    }
    if grab.title_open && !grab.internal_grab {
        return true;
    }
    let focused = grab.game_focused && (grab.internal_grab || grab.window_focused);
    (!focused && !grab.unclaimed_window && !grab.scripted_run) || grab.keeps_pointer
}

/// Whether `MouseHandler.grabMouse` is about to take a free pointer, so the
/// `mouse_grab_pre` hook fires: a grab that changes the state, for the
/// keyboard and mouse player, outside the hook itself. The caller has
/// already asked that the window can grab now (`grab_refused`) and has one.
fn grab_hook_fires(capture: bool, was_grabbed: bool, keyboard_mouse: bool, in_hook: bool) -> bool {
    capture && !was_grabbed && keyboard_mouse && !in_hook
}

/// The factor from winit's device motion to the person's motion for a grab
/// `mode`: X11's confined grab is the only one that reports every device event
/// twice (rust-windowing/winit#2846, #3773).
fn confined_grab_motion_scale(mode: Option<CursorGrabMode>, x11: bool) -> f64 {
    if x11 && matches!(mode, Some(CursorGrabMode::Confined)) {
        0.5
    } else {
        1.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NativeCursor {
    Hidden,
    Screen(horizon_client::widgets::Cursor),
}

fn native_cursor(captured: bool, screen_cursor: horizon_client::widgets::Cursor) -> NativeCursor {
    if captured {
        NativeCursor::Hidden
    } else {
        NativeCursor::Screen(screen_cursor)
    }
}

fn cursor_icon(cursor: horizon_client::widgets::Cursor) -> winit::window::CursorIcon {
    use horizon_client::widgets::Cursor;

    match cursor {
        Cursor::Arrow => winit::window::CursorIcon::Default,
        Cursor::PointingHand => winit::window::CursorIcon::Pointer,
        Cursor::Ibeam => winit::window::CursorIcon::Text,
        Cursor::NotAllowed => winit::window::CursorIcon::NotAllowed,
        Cursor::ResizeNs => winit::window::CursorIcon::NsResize,
        Cursor::ResizeEw => winit::window::CursorIcon::EwResize,
        Cursor::ResizeAll => winit::window::CursorIcon::Move,
        Cursor::Crosshair => winit::window::CursorIcon::Crosshair,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Grab, NativeCursor, confined_grab_motion_scale, grab_hook_fires, grab_refused,
        grab_sets_miss_time, native_cursor, top_screen_pauses,
    };

    #[test]
    #[ignore = "daily"]
    fn android_suspend_pauses_an_eligible_world_without_waiting_for_a_frame() {
        use super::{PlayerMotion, Screen, Vec3};
        use std::time::Instant;

        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.title = None;
            game.screen = Screen::Playing;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.focus_lost = Some(Instant::now());

            game.options.no_pause = true;
            game.pause_for_android_suspend();
            assert_eq!(game.screen, Screen::Playing);
            assert!(!game.pause);

            game.options.no_pause = false;
            game.pause_for_android_suspend();
            assert_eq!(game.screen, Screen::Paused);
            assert!(game.pause);
        });
    }

    fn grab(
        capture: bool,
        title_open: bool,
        game_focused: bool,
        window_focused: bool,
        internal_grab: bool,
        keeps_pointer: bool,
    ) -> Grab {
        Grab {
            capture,
            title_open,
            game_focused,
            window_focused,
            internal_grab,
            unclaimed_window: false,
            scripted_run: false,
            keeps_pointer,
        }
    }

    #[test]
    fn inventory_keeps_the_pointer_even_when_gameplay_would_grab_it() {
        use super::{Screen, screen_keeps_pointer};
        let refused = |screen, mod_grab| {
            grab_refused(grab(
                true,
                false,
                true,
                true,
                false,
                screen_keeps_pointer(screen, mod_grab),
            ))
        };
        assert!(!refused(Screen::Playing, false));
        assert!(refused(Screen::Inventory, false));
        assert!(refused(Screen::Mod, false));
        assert!(!refused(Screen::Mod, true));
    }

    /// Closing options over the title screen, and a window that never had the
    /// focus, must not hide the cursor. An in-game focused window still grabs.
    #[test]
    fn the_pointer_stays_free_on_the_title_screen_and_in_a_background_window() {
        assert!(grab_refused(grab(true, true, true, true, false, false)));
        assert!(grab_refused(grab(true, false, true, false, false, false)));
        assert!(!grab_refused(grab(true, false, true, true, false, false)));
        assert!(!grab_refused(grab(true, false, true, false, true, false)));
        assert!(!grab_refused(grab(false, true, true, false, false, false)));
        assert!(grab_refused(grab(true, false, true, true, false, true)));
    }

    /// `mouse_grab_pre` fires only when a grab would take a free pointer:
    /// once per free to grabbed change, for the keyboard and mouse player,
    /// and never from inside the hook itself.
    #[test]
    fn the_grab_hook_fires_only_for_a_grab_that_takes_a_free_pointer() {
        assert!(grab_hook_fires(true, false, true, false));
        assert!(!grab_hook_fires(false, false, true, false));
        assert!(!grab_hook_fires(true, true, true, false));
        assert!(!grab_hook_fires(true, false, false, false));
        assert!(!grab_hook_fires(true, false, true, true));
    }

    #[test]
    fn a_captured_pointer_uses_the_transparent_cursor_and_release_uses_the_screen_cursor() {
        use horizon_client::widgets::Cursor;

        assert_eq!(
            native_cursor(true, Cursor::PointingHand),
            NativeCursor::Hidden
        );
        assert_eq!(
            native_cursor(false, Cursor::PointingHand),
            NativeCursor::Screen(Cursor::PointingHand)
        );
    }

    /// `MouseHandler.grabMouse` sets `missTime` only when it takes the
    /// pointer: a fresh grab in a focused window sets it, an already-held
    /// grab, a refused grab, a splitscreen secondary player, a guest action
    /// and a simulated grab do not.
    #[test]
    fn a_vanilla_grab_sets_miss_time_only_when_it_takes_the_pointer() {
        let fresh = grab(true, false, true, true, false, false);
        assert!(grab_sets_miss_time(fresh, false, true, false));
        assert!(!grab_sets_miss_time(fresh, true, true, false));
        assert!(!grab_sets_miss_time(
            grab(true, false, true, true, true, false),
            false,
            true,
            false
        ));
        assert!(!grab_sets_miss_time(
            grab(true, true, true, true, false, false),
            false,
            true,
            false
        ));
        assert!(!grab_sets_miss_time(
            grab(true, false, true, false, false, false),
            false,
            true,
            false
        ));
        assert!(!grab_sets_miss_time(
            grab(true, false, true, true, false, true),
            false,
            true,
            false
        ));
        assert!(!grab_sets_miss_time(fresh, false, false, false));
        assert!(!grab_sets_miss_time(fresh, false, true, true));
        assert!(!grab_sets_miss_time(
            grab(false, false, true, true, false, false),
            false,
            true,
            false
        ));
    }

    /// winit's X11 confined grab doubles every device event
    /// (rust-windowing/winit#2846, #3773): half of that stream is the person's
    /// motion, and no other grab is halved.
    #[test]
    fn only_x11s_confined_grab_halves_device_motion() {
        use winit::window::CursorGrabMode;
        assert_eq!(
            confined_grab_motion_scale(Some(CursorGrabMode::Confined), true),
            0.5
        );
        for (mode, x11) in [
            (Some(CursorGrabMode::Confined), false),
            (Some(CursorGrabMode::Locked), true),
            (Some(CursorGrabMode::Locked), false),
            (Some(CursorGrabMode::None), true),
            (None, true),
            (None, false),
        ] {
            assert_eq!(confined_grab_motion_scale(mode, x11), 1.0, "{mode:?} {x11}");
        }
    }

    /// `Minecraft.pause` asks the screen Minecraft set, and each of a dialog,
    /// a book and the win screen is a screen of its own that replaces what
    /// was open: the dialog's `pause`, the book's `BookViewScreen`/
    /// `LecternScreen`, and `WinScreen`'s `!poem` decide, not the screen
    /// underneath.
    #[test]
    fn the_screen_on_top_decides_whether_the_world_pauses() {
        // Nothing replaces the screen: its own isPauseScreen answer, with
        // the win screen's poem rule when it is the win screen.
        assert!(top_screen_pauses(None, None, true, false));
        assert!(top_screen_pauses(None, None, false, true));
        assert!(!top_screen_pauses(None, None, false, false));
        // A dialog over a pause screen: its own pause answers.
        assert!(!top_screen_pauses(Some(false), None, true, false));
        assert!(top_screen_pauses(Some(true), None, false, false));
        // A lectern's book over a pause screen does not pause; a book in
        // hand does.
        assert!(!top_screen_pauses(None, Some(false), true, false));
        assert!(top_screen_pauses(None, Some(true), false, false));
        // A dialog opens over the book.
        assert!(!top_screen_pauses(Some(false), Some(true), false, false));
    }
}

#[cfg(test)]
#[path = "tests/scoping_look_tests.rs"]
mod scoping_look_tests;
