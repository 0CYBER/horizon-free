//! winit's `ApplicationHandler` for the game window: window and device events, shutting down,
//! and the idle step (`about_to_wait`).
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ClientQuit {
    Running,
    Queued,
    ShuttingDown,
}

impl Game<'_> {
    /// Record the request without saving or entering other mod hooks from this hook.
    pub(super) fn request_client_quit(&self) -> bool {
        if !self.options.is_client_start()
            || self.options.headless
            || self.error.is_some()
            || self.client_quit.get() != ClientQuit::Running
        {
            return false;
        }
        self.client_quit.set(ClientQuit::Queued);
        true
    }

    fn loading_overlay_preview_blocks_key(&self, event: &winit::event::KeyEvent) -> bool {
        if self.loading_overlay_preview_blocks_input() {
            return true;
        }
        let keys = &self.loading_overlay_preview_input.keys;
        if keys.is_empty() {
            return false;
        }
        let mut key = event.physical_key;
        follow_named_keymap(&event.logical_key, &mut key);
        matches!(key, PhysicalKey::Code(key) if keys.contains(&key))
    }

    /// Takes input before the raw mod hooks or the screen beneath the overlay can see it.
    fn loading_overlay_preview_takes(&mut self, event: &WindowEvent) -> bool {
        let active = self.loading_overlay_preview_blocks_input();
        if active {
            self.prepare_loading_overlay_preview_input();
        }
        if self.pad_synthetic_input() && matches!(event, WindowEvent::MouseInput { .. }) {
            return active;
        }
        let input = &mut self.loading_overlay_preview_input;
        if !active && input.keys.is_empty() && input.buttons.is_empty() {
            return false;
        }
        match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                let PhysicalKey::Code(key) = event.physical_key else {
                    return active;
                };
                match event.state {
                    ElementState::Pressed if active => {
                        input.keys.insert(key);
                        if key == KeyCode::Escape && !event.repeat && !*is_synthetic {
                            self.dismiss_loading_overlay_preview();
                        }
                        true
                    }
                    ElementState::Pressed => input.keys.contains(&key),
                    ElementState::Released => input.keys.remove(&key) || active,
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match state {
                ElementState::Pressed if active => {
                    input.buttons.insert(*button);
                    true
                }
                ElementState::Pressed => input.buttons.contains(button),
                ElementState::Released => input.buttons.remove(button) || active,
            },
            WindowEvent::Focused(false) => {
                input.keys.clear();
                input.buttons.clear();
                false
            }
            WindowEvent::CursorMoved { position, .. } if active => {
                // Keep the pointer current for the returning screen without moving its widgets.
                if let Some(metrics) = self.pointer_metrics() {
                    self.cursor = metrics.project(*position);
                }
                true
            }
            WindowEvent::MouseWheel { .. } | WindowEvent::Ime(_) | WindowEvent::DroppedFile(_) => {
                active
            }
            _ => false,
        }
    }

    /// A run that a person's stray key, click or mouse move would spoil: a benchmark, a screenshot
    /// sequence, a `HORIZON_TICK_SCRIPT` scenario or a `record-replay`. While one runs, the keyboard,
    /// mouse and pad at this computer don't reach the game (`locks_out`, `poll_pads`), the window's
    /// focus stays as the run found it (`held_focus`) and its pointer grab stays inside the game
    /// (`internal_grab`).
    pub(super) fn scripted_run(&self) -> bool {
        self.options.benchmark.is_some() || self.has_scripted_frames()
    }

    /// These runs ask for their own frames. Benchmarks use the normal redraw loop.
    fn has_scripted_frames(&self) -> bool {
        self.export.is_some()
            || self.screenshot_sequence.is_some()
            || self.tick_script.playing()
            || self.repro.replaying()
    }
}

/// A key, a modifier, a click, the wheel, the pointer or the input method. Resize and close are
/// not, so a person can still close the window. A modifier change counts: `reconcile` would
/// release a Shift or Ctrl the run holds.
fn is_input(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::KeyboardInput { .. }
            | WindowEvent::ModifiersChanged(_)
            | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::CursorMoved { .. }
            | WindowEvent::Touch(_)
            | WindowEvent::Ime(_)
    )
}

fn input_release(event: &WindowEvent) -> bool {
    match event {
        WindowEvent::KeyboardInput { event, .. } => event.state == ElementState::Released,
        WindowEvent::MouseInput { state, .. } => *state == ElementState::Released,
        WindowEvent::Touch(touch) => matches!(
            touch.phase,
            winit::event::TouchPhase::Ended | winit::event::TouchPhase::Cancelled
        ),
        _ => false,
    }
}

/// A person's input during a scripted run is dropped. What the run itself sends (the control
/// socket, a replay, the game's own) still plays.
fn locks_out(origin: input_trace::InputOrigin, scripted: bool, event: &WindowEvent) -> bool {
    scripted && origin == input_trace::InputOrigin::User && is_input(event)
}

/// Linux can drop a confined pointer grab while a touchpad is moving and a
/// movement key is held. Reassert it on the next key press as well as on the
/// pointer events that already did so.
fn should_reassert_key(state: ElementState, repeat: bool) -> bool {
    state == ElementState::Pressed && !repeat
}

pub(super) fn should_reassert_pointer_capture(event: &WindowEvent) -> bool {
    match event {
        WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } => true,
        WindowEvent::KeyboardInput { event, .. } => should_reassert_key(event.state, event.repeat),
        _ => false,
    }
}

/// A person clicking into the window or away from it during a scripted run. A replay's look and
/// clicks act by the focus and the pointer grab, which that would change mid-run: the run keeps
/// the focus it started with, and the last change applies once it ends (`settle_after_run`).
fn held_focus(
    origin: input_trace::InputOrigin,
    scripted: bool,
    event: &WindowEvent,
) -> Option<bool> {
    match event {
        WindowEvent::Focused(focused) if scripted && origin == input_trace::InputOrigin::User => {
            Some(*focused)
        }
        _ => None,
    }
}

/// What a person's event does at an agent's window no one has clicked yet.
#[derive(Debug, PartialEq)]
enum Unclaimed {
    /// A mouse button pressed inside it: the window is theirs from this press on.
    Claims,
    /// Their keys, wheel, input method and button releases, and the focus the system gives the
    /// window or takes from it: the game the agent drives hears none of them.
    Dropped,
    /// Everything else, and whatever the agent or the game sends.
    Passes,
}

/// Only a press claims the window. The focus doesn't: Windows and X11 can hand it to a window
/// nobody clicked, and the person's keys and mouse would then steer the agent's game (#15449).
/// The pointer's position still passes, so the press that claims a menu lands where it points.
fn at_unclaimed(
    origin: input_trace::InputOrigin,
    unclaimed: bool,
    event: &WindowEvent,
) -> Unclaimed {
    if !unclaimed || origin != input_trace::InputOrigin::User {
        return Unclaimed::Passes;
    }
    match event {
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            ..
        } => Unclaimed::Claims,
        WindowEvent::Touch(touch) if touch.phase == winit::event::TouchPhase::Started => {
            Unclaimed::Claims
        }
        WindowEvent::CursorMoved { .. } => Unclaimed::Passes,
        WindowEvent::Focused(_) => Unclaimed::Dropped,
        _ if is_input(event) => Unclaimed::Dropped,
        _ => Unclaimed::Passes,
    }
}

/// The Shift, Ctrl or Alt a person holds at an agent's window no one has clicked yet. The game
/// doesn't hear of them, but winit tells of modifiers only as they change: the last state is
/// kept for the claim, where a Ctrl held since before the click would otherwise read as up.
fn held_modifiers(
    origin: input_trace::InputOrigin,
    unclaimed: bool,
    event: &WindowEvent,
) -> Option<winit::event::Modifiers> {
    match event {
        WindowEvent::ModifiersChanged(modifiers)
            if unclaimed && origin == input_trace::InputOrigin::User =>
        {
            Some(*modifiers)
        }
        _ => None,
    }
}

/// Whether `idle` runs a frame itself before returning to the window loop.
/// Offscreen always does (the window is a prop). A normal window does when its last
/// request drew nothing: an occluded or minimised window's compositor can stop
/// delivering redraws altogether, and waiting would stop the ticks too — vanilla's
/// loop runs a frame every iteration while the window is hidden, throttled by
/// `FramerateLimitTracker`, so its move-packet stream never stops, and returning to
/// the window has no backlog to burst into one frame (#16735). Splitscreen paces
/// frames through the p1 game, and a scripted run counts the frames it asked for,
/// so neither synthesizes one.
fn synthesizes_the_frame(
    offscreen: bool,
    paced_by_split: bool,
    scripted: bool,
    drew: bool,
) -> bool {
    offscreen || (!paced_by_split && !scripted && !drew)
}

/// A successful fallback must put the next paint back in the queue before
/// `redraw_flow` consumes `frame_drawn`. Otherwise every frame depends on
/// reaching idle again, which continuous Windows input can delay indefinitely
/// without a pending paint for the menu redraw handler to service (#30712).
fn requests_window_redraw(synthesized: bool, offscreen: bool, drew: bool) -> bool {
    !offscreen && (!synthesized || drew)
}

impl Game<'_> {
    /// winit's `window_event`. The control socket and the pad menu call it too, with the
    /// input they make up.
    pub(super) fn handle_window_event(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        event: WindowEvent,
        origin: input_trace::InputOrigin,
    ) {
        // Both winit and `idle` can start a frame. Measure the handler once
        // at their common entry, including resizes before the second frame.
        let _startup = match (self.frames, &event) {
            (0, WindowEvent::RedrawRequested) => startup::quiet_step("window.first_redraw"),
            (1, WindowEvent::RedrawRequested) => startup::quiet_step("window.second_redraw"),
            (0 | 1, WindowEvent::Resized(_)) => startup::quiet_step("window.resize"),
            _ => None,
        };
        let redraw = matches!(event, WindowEvent::RedrawRequested);
        if redraw && let Some(timing) = &mut self.profile.perf.redraw {
            timing.redraw(Instant::now(), origin == input_trace::InputOrigin::User);
        }
        // A pointer a mod's screen moved (`set_pointer`) moves before this event is heard.
        self.apply_pointer_request(event_loop);
        let input = matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::Ime(_)
        );
        self.with_user_input(input, |game| {
            game.handle_window_event_as(event_loop, id, event, origin);
        });
        self.forget_stale_native_title_request();
        if redraw && let Some(timing) = &mut self.profile.perf.redraw {
            timing.finish_redraw(Instant::now());
        }
    }

    pub(super) fn handle_window_event_as(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        mut event: WindowEvent,
        origin: input_trace::InputOrigin,
    ) {
        // A headless game has no window: its events (the frame, the control socket's input)
        // carry `WindowId::dummy()`.
        let ours = match &self.window {
            Some(w) => w.id() == id,
            None => self.options.windowless(),
        };
        if !ours
            || (self.options.agent_session.is_some() && origin == input_trace::InputOrigin::User)
        {
            return;
        }
        if let Some(modifiers) = held_modifiers(origin, self.unclaimed_window, &event) {
            self.unclaimed_modifiers = Some(modifiers);
        }
        let locked = locks_out(origin, self.scripted_run(), &event);
        if locked {
            if !input_release(&event) {
                return;
            }
        } else {
            if let Some(focused) = held_focus(origin, self.scripted_run(), &event) {
                self.focus_after_run = Some(focused);
                return;
            }
            match at_unclaimed(origin, self.unclaimed_window, &event) {
                Unclaimed::Claims => self.claim_window(event_loop),
                Unclaimed::Dropped => return,
                Unclaimed::Passes => {}
            }
        }
        follow_keymap(&mut event);
        // The button as reported, before Ctrl-click emulation swaps it: the
        // physical-input queries read this, and it is kept current even for
        // events the loading-overlay preview then takes.
        if let WindowEvent::MouseInput { state, button, .. } = &event {
            if *state == ElementState::Pressed {
                self.raw_physical_buttons.insert(*button);
            } else {
                self.raw_physical_buttons.remove(button);
            }
        }
        // MacosUtil.setCtrlClickEmulatesRightClick: Control + left click is a right click.
        if let WindowEvent::MouseInput { state, button, .. } = &mut event
            && *button == MouseButton::Left
            && self.right_click_emulation.is_right_click(
                *state == ElementState::Pressed,
                self.modifiers.control_key(),
                cfg!(target_os = "macos") && self.settings.ctrl_click_emulates_right_click,
            )
        {
            *button = MouseButton::Right;
        }
        // Who caused it, before the event is handled: the trace wants the
        // window's own keys, never the ones the socket made up.
        if !locked {
            self.trace_window_event(origin, &event);
        }
        if self.loading_overlay_preview_takes(&event) {
            return;
        }
        if !locked
            && let WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } = &event
            && let PhysicalKey::Code(key) = event.physical_key
            && self.trackpad_shortcut(
                key,
                self.focused
                    && !*is_synthetic
                    && !event.repeat
                    && event.state == ElementState::Pressed,
            )
        {
            return;
        }
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && let PhysicalKey::Code(key) = event.physical_key
        {
            if event.state == ElementState::Pressed {
                self.physical_keys.insert(key);
                horizon_client::keybinds::learn_layout(event);
            } else if self.physical_keys.remove(&key)
                && locked
                && let Some(export) = &mut self.export
            {
                export
                    .released_mappings
                    .extend(self.settings.keys.translate_all(key));
            }
        }
        if locked {
            // Only releases reach here. Keep the physical state current without dispatching clicks.
            if let WindowEvent::MouseInput { button, .. } = &event
                && self.physical_buttons.remove(button)
                && let Some(export) = &mut self.export
            {
                export
                    .released_mappings
                    .extend(self.settings.keys.translate_mouse_all(*button));
            }
            return;
        }
        // Last device wins: a real key or mouse press puts the touch
        // controls away. Synthetic pad pointer events are not the mouse.
        if origin == input_trace::InputOrigin::User
            && !self.pad_synthetic_input()
            && matches!(
                &event,
                WindowEvent::KeyboardInput {
                    event: winit::event::KeyEvent {
                        state: ElementState::Pressed,
                        repeat: false,
                        ..
                    },
                    ..
                } | WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    ..
                }
            )
        {
            self.touch_yield();
        }
        // The session join question takes a finger on any platform: a player with a touch screen alone
        // has no other way to answer it.
        if let WindowEvent::Touch(touch) = &event
            && self.route_session_join_touch(touch)
        {
            if !self.scripted_run() {
                self.last_input = Instant::now();
            }
            return;
        }
        // Android only: part 11a promises no desktop change, so a
        // desktop touchscreen does not get the play controls.
        #[cfg(target_os = "android")]
        if let WindowEvent::Touch(touch) = event {
            // Touch is input for the idle frame limit, as the inner
            // handler's timestamp update had it before this branch
            // returned ahead of it; a scripted run's touch does not lift
            // the cap.
            if !self.scripted_run() {
                self.last_input = Instant::now();
            }
            if touch.phase == winit::event::TouchPhase::Started {
                self.touch_seen();
            }
            // The pack reload's overlay takes no input, as the inner
            // handler's gate has it: a new finger or a drag behind it
            // does nothing, while a release still lifts its finger so
            // nothing stays held. The poll clears held touch under the
            // overlay the same way.
            let release = matches!(
                touch.phase,
                winit::event::TouchPhase::Ended | winit::event::TouchPhase::Cancelled
            );
            if self.pad_in_menu() {
                if release || !self.reload_overlay_shown() {
                    let overlay = self.reload_overlay_shown();
                    self.menu_touch(event_loop, touch);
                    // The overlay gate drops the synthetic release, so let
                    // an options slider go here or it stays dragging.
                    if release && overlay && self.screen == Screen::Options {
                        let _ = self.options_mouse(false, false);
                    }
                }
            } else {
                // The menu closed under a finger: lift its press before
                // play touch takes the event.
                self.clear_menu_touch(event_loop);
                if release || !self.reload_overlay_shown() {
                    self.play_touch(touch);
                }
            }
            self.settle_title_mode();
            return;
        }
        if matches!(
            &event,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            }
        ) && !self.input_made_pointer_event()
        {
            self.pad.keyboard_took_over = true;
        }
        if let WindowEvent::MouseInput { state, button, .. } = &event {
            if *state == ElementState::Pressed {
                self.physical_buttons.insert(*button);
            } else {
                self.physical_buttons.remove(button);
            }
        }
        let mouse = if (!self.pad_synthetic_input() || self.pad_mod_screen_input())
            && let WindowEvent::MouseInput { state, button, .. } = &event
        {
            Some((
                glfw_button(*button),
                *state == ElementState::Pressed,
                glfw_modifiers(self.modifiers),
            ))
        } else {
            None
        };
        if let Some((button, pressed, modifiers)) = mouse {
            let mut canceled = false;
            self.native_mouse_button_pre(button, pressed, modifiers, &mut canceled);
            if canceled {
                // Keep the raw button visible to physical queries, but a rejected
                // press cannot share a gameplay mapping with a controller.
                if pressed && let WindowEvent::MouseInput { button, .. } = &event {
                    self.physical_buttons.remove(button);
                }
                self.note_button_cancel(origin, "mouse_button_pre", button, pressed);
                return;
            }
        }
        if mouse.is_some()
            && let WindowEvent::MouseInput { state, button, .. } = &event
        {
            self.mod_mappings_button(*button, *state == ElementState::Pressed);
        }
        let resized = matches!(event, WindowEvent::Resized(_));
        if origin == input_trace::InputOrigin::User {
            self.handle_window_event_inner(event_loop, event);
        } else {
            self.dispatch_window_event(event_loop, event, origin);
        }
        if resized {
            self.notify_window_resize();
        }
        // A title screen the event asked for opens before the next event.
        self.settle_title_mode();
        if let Some((button, pressed, modifiers)) = mouse {
            self.native_mouse_button_post(button, pressed, modifiers);
        }
    }

    /// The loop ended: close the pads' output, save the world.
    pub(super) fn shut_down(&mut self) {
        self.client_quit.set(ClientQuit::ShuttingDown);
        if self.error.is_none()
            && let Some(renderer) = &mut self.renderer
        {
            renderer.drop_hdr_marker();
        }
        if self.error.is_none() && self.safe_start_proof.exit() {
            horizon_client::gfx::safe_start::clear(&Self::options_path());
        }
        self.cancel_export_on_quit();
        self.end_screenshot_sequence(Err("cancelled: the game is closing".into()));
        self.pad_close_output();
        if let Err(e) = self.save_for_exit() {
            log::warn!("Horizon: failed to save the world on exit: {e}");
        }
        self.finish_profile();
        // The client's last moment: its world is left and saved, its options and
        // resources are still held. A dedicated server and a splitscreen guest skip
        // it, as `client_setup` does.
        if self.options.is_client_start() {
            self.native_client_stopping();
        }
    }

    /// Delivers the file paths dropped during this event-loop pass once to the
    /// open screen (`Screen.onFilesDrop`), clearing the batch either way.
    pub(super) fn flush_dropped_files(&mut self) {
        if self.pending_dropped_files.is_empty() {
            return;
        }
        let paths = std::mem::take(&mut self.pending_dropped_files);
        if !mod_api::__private::listened(mod_api::HookId::ScreenFilesDropped) {
            return;
        }
        if let Some(screen) = self.screen_view_now() {
            self.native_screen_files_dropped(&screen, &paths);
        }
    }

    /// ios: the world to disk before the app sits in the background (`touch_input.rs` has the
    /// rest of the iOS layer). The integrated server holds a single-player world, so its thread
    /// saves it; another machine's server keeps its own. iOS gives an app about five seconds
    /// here: a save that needs longer goes on for as long as the app is let run.
    #[cfg(target_os = "ios")]
    fn save_for_background(&mut self) {
        const WAIT: std::time::Duration = std::time::Duration::from_secs(4);
        let Some(server) = &self.integrated else {
            return;
        };
        let started = Instant::now();
        if self
            .pending_save
            .as_ref()
            .is_some_and(|save| save.server_stopping())
        {
            // The world is closing: its server saves it on its own thread, with no frame of this
            // one needed, and takes no other save. Give it the time to end.
            while !server.stopped() && started.elapsed() < WAIT {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if !server.stopped() {
                log::warn!("Horizon: the world is not closed after {WAIT:?}");
            }
            return;
        }
        // A save the server is already running ends before it takes this one.
        let (done, saved) = std::sync::mpsc::sync_channel(1);
        let asked = server.post(move |game| {
            let _ = done.send(game.save_game_with(true).map_err(|e| e.to_string()));
        });
        if !asked {
            return;
        }
        match saved.recv_timeout(WAIT) {
            Ok(Ok(())) => {
                log::info!(
                    "Horizon: saved for the background in {:?}",
                    started.elapsed()
                );
            }
            Ok(Err(e)) => log::warn!("Horizon: background save failed: {e}"),
            Err(_) => log::warn!("Horizon: the background save is not done after {WAIT:?}"),
        }
    }
    /// winit's `about_to_wait`: what happens between frames (stop requests, the closing
    /// save, world entry, the control socket, pads), then the next frame.
    pub(super) fn idle(&mut self, event_loop: &dyn EventLoopCtl) {
        let _startup = if self.frames < 2 {
            startup::quiet_step("window.idle")
        } else {
            None
        };
        // A pointer a mod's screen moved (`set_pointer`) moves before the next frame.
        self.apply_pointer_request(event_loop);
        // This frame's draw has not answered yet; pacing falls back to asking (see
        // `frame_limit_answer`) only for a frame that never draws.
        self.framerate_limit_answer = None;
        self.apply_pending_mod_link();
        // A splitscreen player's game has nothing to save: P1's shuts the process down.
        let client_quit = self.client_quit.get();
        if !self.options.split_guest
            && client_quit != ClientQuit::ShuttingDown
            && (client_quit == ClientQuit::Queued || horizon_threads::stop_requests() > 0)
        {
            // A mod hook or a signal requested the normal closing save.
            if let Err(error) = self.begin_closing_save(true) {
                self.error = Some(error.into());
                event_loop.exit();
                return;
            }
        }
        self.poll_export();
        // Also runs without a redraw, so a hidden window still handles a server crash.
        self.exit_after_server_crash();
        if self.pending_save.is_some() {
            self.pending_dropped_files.clear();
            if self
                .pending_save
                .as_ref()
                .is_some_and(|save| save.disconnecting())
            {
                self.poll_control_requests(event_loop);
            }
            match self.poll_closing_save() {
                Ok(true) => event_loop.exit(),
                Ok(false) => {
                    if let Some(window) = &self.window {
                        if let Some(timing) = &mut self.profile.perf.redraw {
                            timing.request(Instant::now());
                        }
                        window.request_redraw();
                    }
                    // Yield between polls even when disk I/O is slow.
                    event_loop.set_control_flow(ControlFlow::WaitUntil(
                        Instant::now() + Duration::from_millis(4),
                    ));
                }
                Err(error) => {
                    self.error = Some(error.into());
                    self.exit_on_error(event_loop);
                }
            }
            return;
        }
        #[cfg(target_os = "android")]
        if self.window.is_none() && !self.options.windowless() {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        if let Err(error) = horizon_client::spans::time("world_entry", || self.resume_world_entry())
        {
            self.error = Some(error.into());
            self.exit_on_error(event_loop);
            return;
        }
        // The world a backup made before its upgrade opens (EditWorldScreen's callback).
        if let Some(folder) = self.title.as_mut().and_then(|t| t.take_open_request())
            && let Err(error) = self.open_world(&folder, None, None, false, None)
        {
            self.error = Some(error.into());
            event_loop.exit();
            return;
        }
        // A native mod's own title page asked for a button's work (`request_title`).
        if let Err(error) = self.drain_native_title_request(event_loop) {
            self.error = Some(error.into());
            event_loop.exit();
            return;
        }
        // A Realm's address came back (GetServerDetailsTask hands over to ConnectScreen).
        if let Some(action) = self.title.as_mut().and_then(|t| t.take_connect_request())
            && let Err(error) = self.title_action(event_loop, action)
        {
            self.error = Some(error.into());
            event_loop.exit();
            return;
        }
        horizon_client::spans::time("server_packs", || self.tick_server_packs());
        if self.title.is_some()
            && self.options.is_client_start()
            && self.options.benchmark.is_none()
            && !self.options.offscreen
        {
            super::graphics_tuning::ready_at_title(&self.options.resources, &self.settings);
        }
        horizon_client::spans::time("control", || self.poll_control(event_loop));
        if self.pending_save.is_some() {
            self.pending_dropped_files.clear();
            return;
        }
        self.flush_dropped_files();
        self.input_frame();
        horizon_client::spans::time("pads", || self.poll_pads(event_loop));
        self.settle_after_run(event_loop);
        self.pause_if_inactive();
        if let Some(limit) = self.options.time_limit()
            && self.started.elapsed() > limit
        {
            self.error = Some(format!("run timed out after {} s", limit.as_secs()).into());
            event_loop.exit();
            return;
        }
        if self.export_held() {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(16),
            ));
            return;
        }
        if let Some(w) = &self.window {
            let synthesized = synthesizes_the_frame(
                self.options.offscreen,
                self.options.paced_by_split,
                self.has_scripted_frames(),
                self.frame_drawn,
            );
            if synthesized {
                // Offscreen frames don't wait for the window to be drawn: an
                // occluded window (a locked macOS session) gets no redraws.
                // A hidden window's own frames come from here too (`limit_frame`
                // paces them, as vanilla's iconified throttle does).
                let id = w.id();
                self.handle_window_event(
                    event_loop,
                    id,
                    WindowEvent::RedrawRequested,
                    input_trace::InputOrigin::Game,
                );
            }
            if requests_window_redraw(synthesized, self.options.offscreen, self.frame_drawn)
                && let Some(w) = &self.window
            {
                if let Some(timing) = &mut self.profile.perf.redraw {
                    timing.request(Instant::now());
                }
                #[cfg(windows)]
                if !self.captured
                    && self.pad_in_menu()
                    && !self.scripted_run()
                    && let Some(hwnd) = hwnd(w)
                {
                    horizon_threads::system_menu::menu_redraw(hwnd, Instant::now());
                }
                w.request_redraw();
            }
        } else if self.options.windowless() {
            // The headless loop paces the frames itself (`run_headless`).
            self.handle_window_event(
                event_loop,
                WindowId::dummy(),
                WindowEvent::RedrawRequested,
                input_trace::InputOrigin::Game,
            );
            return;
        }
        if self.live_export_waiting() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(1),
            ));
            return;
        }
        // Consume the last frame's result: a hidden compositor may stop sending
        // redraws altogether, leaving a successful result stale indefinitely.
        event_loop.set_control_flow(event_loop::redraw_flow(
            &mut self.frame_drawn,
            self.options.offscreen,
            Instant::now(),
        ));
    }

    /// MouseHandler.onMove with the pointer grabbed, applied once per frame.
    pub(super) fn play_mouse_motion(&mut self, event_loop: &dyn EventLoopCtl, x: f64, y: f64) {
        if x != 0.0 || y != 0.0 {
            self.pad_yield_to_desktop(event_loop);
        }
        self.note_input(
            input_trace::InputOrigin::User,
            input_trace::TraceKind::Motion { x, y },
        );
        self.mouse.on_move(0.0, 0.0, x, y, true, true);
        self.last_input = Instant::now();
    }

    #[cfg(target_os = "android")]
    pub(super) fn reset_android_frame_timing(&mut self) {
        self.previous = Instant::now();
        self.frame_drawn = false;
        self.last_presented
            .on_skipped(Some(horizon_client::gfx::NotDrawn::Suspended));
    }
}

impl ApplicationHandler for Game<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[cfg(target_os = "android")]
        if let Some(renderer) = &mut self.renderer {
            match renderer.resume_android_surface() {
                Ok(window) => {
                    if let Some(timing) = &mut self.profile.perf.redraw {
                        timing.request(Instant::now());
                    }
                    window.request_redraw();
                    self.window = Some(window);
                    self.reset_android_frame_timing();
                    self.notify_window_resize();
                }
                Err(error) => {
                    self.error = Some(error.into());
                    self.exit_on_error(event_loop);
                }
            }
            return;
        }
        debug_keys::warm_debug_cpu();
        self.hidden_cursor = Some(
            event_loop.create_custom_cursor(
                winit::window::CustomCursor::from_rgba(vec![0, 0, 0, 0], 1, 1, 0, 0)
                    .expect("the transparent cursor is a valid one-pixel image"),
            ),
        );
        // The Window constructor: created fullscreen when options.txt or --fullscreen says so.
        let fullscreen = self.settings.fullscreen || self.options.fullscreen;
        let size = self.options.window_size.map(f64::from);
        self.fullscreen = horizon_client::window::FullscreenState::new(fullscreen);
        let attributes = horizon_client::window::with_icon(
            Window::default_attributes().with_title(native_window_icon::window_title()),
        );
        // Wayland names the window by its app id, which the horizon.desktop entry matches.
        #[cfg(target_os = "linux")]
        let attributes = winit::platform::wayland::WindowAttributesExtWayland::with_name(
            attributes, "horizon", "horizon",
        );
        // A game an agent started opens without the focus, as splitscreen's windows do, and
        // the person keeps their keyboard and pointer until they click it (`unclaimed_window`).
        // X11 activates it anyway, and Windows can too: the focus claims nothing.
        let agent_started = self.options.control.is_some();
        self.unclaimed_window = agent_started && !self.options.offscreen;
        // `--offscreen` renders into a texture: its window would only show white.
        let window_step = startup::step("window.create");
        // iOS: the window is the screen; a requested size larger than it (in points) gives a
        // surface whose top-left corner alone shows.
        let attributes = if cfg!(target_os = "ios") {
            attributes
        } else {
            attributes.with_inner_size(winit::dpi::LogicalSize::new(size[0], size[1]))
        };
        let window = match event_loop.create_window(
            attributes
                .with_fullscreen(fullscreen.then_some(winit::window::Fullscreen::Borderless(None)))
                .with_visible(!self.options.offscreen)
                .with_active(!agent_started),
        ) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.error = Some(e.to_string().into());
                event_loop.exit();
                return;
            }
        };
        horizon_client::window::settle_created_fullscreen(&window, fullscreen);
        #[cfg(target_os = "windows")]
        if let Some(hwnd) = hwnd(&window) {
            horizon_threads::system_menu::suppress(hwnd);
        }
        drop(window_step);
        match self.new_renderer(window.clone()) {
            Ok(r) => {
                self.dynamic_textures.set_max_side(r.max_texture_side());
                self.renderer = Some(r);
                self.world_renderer_ready = true;
                self.apply_first_launch_preset();
            }
            Err(e) => {
                self.error = Some(e.into());
                event_loop.exit();
                return;
            }
        }
        self.resize_state = Some(self.resize_state_of(window.inner_size()));
        self.window = Some(window);
        self.ime_allowed = false;
        self.ime_area = None;
        self.apply_settings();
        self.previous = Instant::now();
    }

    #[cfg(target_os = "android")]
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            self.pause_for_android_suspend();
            self.window = None;
            if let Some(renderer) = &mut self.renderer {
                renderer.suspend_android_surface();
            }
        }
        event_loop.set_control_flow(ControlFlow::Wait);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // Splitscreen's own focus events go to `window_input`: it minimizes its windows itself.
        if matches!(event, WindowEvent::Focused(false))
            && let Some(window) = self.window.as_ref().filter(|w| w.id() == id)
        {
            horizon_client::window::minimize_on_focus_lost(window);
        }
        let Some(timing) = &mut self.profile.perf.redraw else {
            return self.window_input(event_loop, id, event);
        };
        let start = Instant::now();
        let kind = match &event {
            WindowEvent::RedrawRequested => return self.window_input(event_loop, id, event),
            WindowEvent::CursorMoved { .. } => ("cursor_moved", true),
            WindowEvent::CursorEntered { .. } => ("cursor_entered", true),
            WindowEvent::CursorLeft { .. } => ("cursor_left", true),
            WindowEvent::MouseInput { .. } => ("mouse_input", true),
            WindowEvent::MouseWheel { .. } => ("mouse_wheel", true),
            WindowEvent::KeyboardInput { .. } => ("keyboard_input", false),
            WindowEvent::ModifiersChanged(_) => ("modifiers", false),
            WindowEvent::Ime(_) => ("ime", false),
            WindowEvent::Focused(_) => ("focused", false),
            WindowEvent::Occluded(_) => ("occluded", false),
            WindowEvent::Resized(_) => ("resized", false),
            WindowEvent::Moved(_) => ("moved", false),
            WindowEvent::ScaleFactorChanged { .. } => ("scale_factor", false),
            WindowEvent::Touch(_) => ("touch", false),
            _ => ("other_window", false),
        };
        timing.enter(start);
        self.window_input(event_loop, id, event);
        if let Some(timing) = &mut self.profile.perf.redraw {
            timing.handler(kind.0, kind.1, start, Instant::now());
        }
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        let Some(timing) = &mut self.profile.perf.redraw else {
            return self.device_input(event_loop, event);
        };
        let start = Instant::now();
        timing.enter(start);
        let (kind, mouse) = match &event {
            DeviceEvent::MouseMotion { .. } => ("raw_mouse_motion", true),
            DeviceEvent::MouseWheel { .. } => ("raw_mouse_wheel", true),
            DeviceEvent::Button { .. } => ("device_button", false),
            DeviceEvent::Motion { .. } => ("device_axis", false),
            _ => ("other_device", false),
        };
        self.device_input(event_loop, event);
        if let Some(timing) = &mut self.profile.perf.redraw {
            timing.handler(kind, mouse, start, Instant::now());
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(timing) = &mut self.profile.perf.redraw {
            timing.begin_idle(Instant::now());
        }
        self.idle(event_loop);
        if let Some(timing) = &mut self.profile.perf.redraw {
            timing.end_idle(Instant::now());
        }
    }
    /// The application is ending. On macOS, Quit (Cmd+Q) ends it through
    /// applicationWillTerminate without a CloseRequested; vanilla's GLFW
    /// window turns it into a window close, so Minecraft.stop saves the world.
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.shut_down();
    }
}

impl Game<'_> {
    pub(super) fn window_input(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        event: WindowEvent,
    ) {
        // ios: fingers drive the touch controls (game/interface/touch_input.rs).
        #[cfg(target_os = "ios")]
        if let WindowEvent::Touch(touch) = event {
            // A scripted run takes no input from a person, and lets go of any finger already down
            // (`touch_frame`).
            if self.scripted_run() {
                return;
            }
            // A window an agent started is a person's from their first touch, as from a click.
            if self.unclaimed_window && touch.phase == winit::event::TouchPhase::Started {
                self.claim_window(event_loop);
            }
            self.touch_event(event_loop, touch);
            return;
        }
        // ios: the app went to the background, where iOS may end it without a word: save now.
        #[cfg(target_os = "ios")]
        if let WindowEvent::Occluded(true) = event {
            self.save_for_background();
        }
        let key = if self.window.as_ref().is_some_and(|w| w.id() == id)
            && !self.scripted_run()
            && !self.unclaimed_window
            && let WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } = &event
            && !self.loading_overlay_preview_blocks_key(event)
        {
            Some((event.clone(), glfw_modifiers(self.modifiers)))
        } else {
            None
        };
        self.handle_window_event(event_loop, id, event, input_trace::InputOrigin::User);
        if let Some((event, modifiers)) = key
            && !self.loading_overlay_preview_blocks_input()
        {
            let name = match event.physical_key {
                PhysicalKey::Code(code) => horizon_client::keybinds::key_name(code),
                PhysicalKey::Unidentified(_) => None,
            };
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let layout_key = {
                use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
                horizon_client::keybinds::layout_key_name(
                    event.physical_key,
                    &event.key_without_modifiers(),
                )
            };
            #[cfg(any(target_os = "android", target_os = "ios"))]
            let layout_key =
                horizon_client::keybinds::layout_key_name(event.physical_key, &event.logical_key);
            let raw_code = horizon_client::keybinds::raw_key_code(event.physical_key);
            let action = match (event.state, event.repeat) {
                (winit::event::ElementState::Released, _) => mod_api::KeyAction::Release,
                (_, false) => mod_api::KeyAction::Press,
                (_, true) => mod_api::KeyAction::Repeat,
            };
            // Still the key's handling: a mod's key hook may reach the clipboard.
            self.with_user_input(true, |game| {
                game.key_input(name, layout_key, raw_code, action, modifiers);
            });
        }
    }
    fn device_input(&mut self, event_loop: &ActiveEventLoop, event: DeviceEvent) {
        #[cfg(target_os = "android")]
        if self.window.is_none() {
            return;
        }
        // A mod's own screen that grabbed the pointer reads its motion itself.
        if !self.scripted_run()
            && self.captured
            && self.focused
            && self.keyboard_mouse
            && self.screen == Screen::Mod
            && self.native_screen_pointer.grab
            && let DeviceEvent::MouseMotion { delta: (x, y) } = event
        {
            self.native_screen_pointer.moved(x, y);
            self.last_input = Instant::now();
            return;
        }
        // A composited view renders offscreen but its keyboard/mouse owner still
        // controls a visible native window. A headless offscreen run never does.
        if self.pending_save.is_none()
            && !self.loading_overlay_preview_blocks_input()
            && !self.scripted_run()
            && !self.unclaimed_window
            && self.captured
            && self.focused
            && self.keyboard_mouse
            && (!self.options.offscreen || self.split_window)
            && self.screen == Screen::Playing
            && let DeviceEvent::MouseMotion { delta: (x, y) } = event
        {
            // winit's X11 confined grab reports every device event twice: the
            // motion is half of what it says (`device_motion_scale`).
            let scale = self.device_motion_scale();
            let (x, y) = (x * scale, y * scale);
            if self.pad_radial_captures() {
                return;
            }
            // A replay's first-person view belongs to the recording, not to the mouse.
            if self.replay.playing() {
                return;
            }
            self.play_mouse_motion(event_loop, x, y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use input_trace::InputOrigin;
    use std::cell::Cell;
    use winit::dpi::{PhysicalPosition, PhysicalSize};
    use winit::event::{Ime, Modifiers, TouchPhase};
    use winit::keyboard::ModifiersState;

    #[derive(Default)]
    struct TestLoop {
        exit_requested: Cell<bool>,
    }
    impl EventLoopCtl for TestLoop {
        fn exit(&self) {
            self.exit_requested.set(true);
        }
        fn set_control_flow(&self, _: ControlFlow) {}
    }

    #[test]
    #[ignore = "daily"]
    fn native_loading_overlay_preview_styles_frames_and_restores_options() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
        use crate::game::native_hooks::particle_count_tests::frame_scene;
        use mod_api::{
            ClientHost, ClientSetupEvent, Hooks, LoadingOverlayLogo, LoadingOverlayPhase,
            LoadingOverlayStyleEvent, ModEntry,
        };
        use std::sync::Mutex;

        let name = concat!(
            module_path!(),
            "::native_loading_overlay_preview_styles_frames_and_restores_options"
        )
        .split_once("::")
        .unwrap()
        .1;
        if run_fresh_cases(name, "HORIZON_LOADING_OVERLAY_PREVIEW_CHILD", &["frames"]) {
            return;
        }
        const PREVIEW_MS: u32 = 60_000;
        // Equal red and blue so ARGB and the HUD vertex's RGBA encoding match.
        const BACKGROUND: u32 = 0xff2c_732c;
        const FILL: u32 = 0xffeb_31eb;

        struct Preview(Arc<Mutex<Vec<(LoadingOverlayPhase, f32)>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Preview {
            fn client_setup(&self, host: &mut dyn ClientHost, _: &mut ClientSetupEvent) {
                assert!(!host.preview_loading_overlay(0));
                assert!(host.preview_loading_overlay(PREVIEW_MS));
                assert!(!host.preview_loading_overlay(PREVIEW_MS));
            }

            fn loading_overlay_style(&self, event: &mut LoadingOverlayStyleEvent<'_>) {
                self.0.lock().unwrap().push((event.phase, event.progress));
                event.style.background = BACKGROUND;
                event.style.bar_fill = FILL;
                event.style.logo = LoadingOverlayLogo::Hidden;
            }
        }

        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("preview", Box::new(Preview(heard.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.options.headless = true;
                assert!(!(game as &dyn ClientHost).preview_loading_overlay(PREVIEW_MS));
                game.options.headless = false;
                game.native_client_setup(); // No renderer yet; the preview must not start.
                assert!(matches!(
                    game.loading_overlay_preview.get(),
                    Some(LoadingOverlayPreview::Queued(_))
                ));
                let _event_loop = frame_scene(game);
                game.title = Some(game.new_title(game.save.root.clone()));
                game.open_options(true);
                let pack = game.pack.assets.clone();
                let save = game.save.clone();
                let position = game.player.as_ref().unwrap().position;

                let preview_frame = |game: &mut Game<'_>| {
                    let mut width = 0.0;
                    assert!(
                        game.render_with(|renderer, frame| {
                            assert_eq!(frame.hud.vertices[0].color, BACKGROUND);
                            let (left, right) =
                                frame.hud.vertices.iter().filter(|v| v.color == FILL).fold(
                                    (f32::INFINITY, f32::NEG_INFINITY),
                                    |(left, right), v| (left.min(v.pos[0]), right.max(v.pos[0])),
                                );
                            width = (right - left).max(0.0);
                            renderer.render(frame)
                        })
                        .unwrap()
                    );
                    width
                };
                // As in the stock bar, sorting the two fill corners leaves two texels at zero.
                assert_eq!(preview_frame(game), 2.0);
                let press = |state| WindowEvent::MouseInput {
                    device_id: DeviceId::dummy(),
                    state,
                    button: MouseButton::Left,
                };
                assert!(game.loading_overlay_preview_takes(&press(ElementState::Pressed)));

                // Move the monotonic start back rather than relying on scheduler sleep.
                let duration = Duration::from_millis(u64::from(PREVIEW_MS));
                let [middle, full] = [duration / 2, duration].map(|elapsed| {
                    game.loading_overlay_preview
                        .set(Some(LoadingOverlayPreview::Showing {
                            start: Instant::now() - elapsed,
                            duration,
                        }));
                    preview_frame(game)
                });
                assert!(0.0 < middle && middle < full);
                {
                    let heard = heard.lock().unwrap();
                    assert_eq!(heard.len(), 3);
                    assert_eq!(heard[0], (LoadingOverlayPhase::Preview, 0.0));
                    assert_eq!(heard[1].0, LoadingOverlayPhase::Preview);
                    assert!((0.5..1.0).contains(&heard[1].1));
                    assert_eq!(heard[2], (LoadingOverlayPhase::Preview, 1.0));
                }
                assert!(
                    game.render_with(|renderer, frame| {
                        assert_ne!(frame.hud.vertices[0].color, BACKGROUND);
                        renderer.render(frame)
                    })
                    .unwrap()
                );
                assert!(game.screen == Screen::Options);
                assert!(game.loading_overlay_preview.get().is_none());
                assert!(game.loading_overlay_preview_takes(&press(ElementState::Released)));
                assert!(!game.loading_overlay_preview_takes(&press(ElementState::Pressed)));
                assert!(game.pack_reload.is_none());
                assert!(Arc::ptr_eq(&game.pack.assets, &pack));
                assert!(Arc::ptr_eq(&game.save, &save));
                assert_eq!(game.player.as_ref().unwrap().position, position);

                // A real pack worker takes priority even over a queued preview.
                assert!((game as &dyn ClientHost).preview_loading_overlay(PREVIEW_MS));
                game.spawn_pack_reload(packs::ReloadKind::Selection)
                    .unwrap();
                assert!(!(game as &dyn ClientHost).preview_loading_overlay(PREVIEW_MS));
                game.render_with(|renderer, frame| {
                    // The reload fades in over Options, unlike the opaque preview.
                    assert_ne!(frame.hud.vertices[0].color, BACKGROUND);
                    assert!(frame.hud.vertices.iter().any(|v| v.color == 0x272c_732c));
                    renderer.render(frame)
                })
                .unwrap();
                assert!(game.loading_overlay_preview.get().is_none());
                assert_eq!(
                    heard.lock().unwrap().last().unwrap().0,
                    LoadingOverlayPhase::Reload
                );
                let started = Instant::now();
                while game.pack_reload.is_some() {
                    assert!(started.elapsed() < Duration::from_secs(300));
                    std::thread::sleep(Duration::from_millis(20));
                    game.drive_pack_reload();
                }
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_mod_quit_waits_for_the_title_hook_and_runs_normal_shutdown() {
        use mod_api::{
            ClientHost, ClientStoppingEvent, Flow, Hooks, ModEntry, ScreenKeyPressedPreEvent,
        };
        use std::sync::Mutex;

        struct QuitMod(Arc<Mutex<Vec<(&'static str, bool)>>>);
        #[mod_api::__subscriptions]
        impl Hooks for QuitMod {
            fn screen_key_pressed_pre(
                &self,
                host: &dyn ClientHost,
                event: &mut ScreenKeyPressedPreEvent<'_>,
            ) -> Flow {
                if event.screen.id != "title" || event.key != "key.keyboard.enter" {
                    return Flow::Continue;
                }
                let accepted = host.request_client_quit();
                let duplicate = host.request_client_quit();
                self.0
                    .lock()
                    .unwrap()
                    .extend([("confirm", accepted), ("duplicate", duplicate)]);
                Flow::Cancel
            }
            fn client_stopping(&self, host: &mut dyn ClientHost, _: &mut ClientStoppingEvent) {
                let accepted = host.request_client_quit();
                self.0.lock().unwrap().push(("stopping", accepted));
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("quit", Box::new(QuitMod(log.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                game.title = Some(game.new_title(game.save.root.join("saves")));
                let batch = HudBatch::scratch([854, 480]);
                let screen = game.title_screen_view(&batch).unwrap();
                let event_loop = TestLoop::default();
                let mut canceled = false;
                game.native_screen_key_pressed_pre(
                    &screen,
                    "key.keyboard.enter",
                    false,
                    0,
                    &mut canceled,
                );
                assert!(canceled, "the mod handled the confirmation");
                assert_eq!(
                    *log.lock().unwrap(),
                    [("confirm", true), ("duplicate", false)]
                );
                assert!(
                    game.pending_save.is_none(),
                    "the hook must not start saving"
                );
                assert!(!event_loop.exit_requested.get());

                game.idle(&event_loop);
                assert!(
                    event_loop.exit_requested.get(),
                    "the idle loop must request exit"
                );
                assert!(game.error.is_none());
                game.shut_down();
                assert_eq!(
                    *log.lock().unwrap(),
                    [("confirm", true), ("duplicate", false), ("stopping", false)]
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_mod_quit_saves_and_unlocks_the_integrated_world_before_exit() {
        use horizon_client::save::{Level, SessionLock, WorldPreset};
        use horizon_client::title::WorldOptions;
        use mod_api::ClientHost;

        mod_platform::testing::with_mods(Vec::new().into(), || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let world = game.save.root.join("quit-test");
                let create = WorldOptions {
                    world_type: WorldPreset::Flat,
                    structures: false,
                    ..WorldOptions::default()
                };
                game.options.player_name = Some("QuitTester".into());
                game.settings.simulation_distance = 2;
                game.settings.render_distance = 2;
                game.open_integrated(
                    world.to_str().unwrap(),
                    Some("Before quit"),
                    Some(42),
                    false,
                    Some(&create),
                )
                .unwrap();
                let server = game.integrated.as_ref().unwrap();
                assert!(SessionLock::is_locked(&world));
                server
                    .call(|server_game| server_game.level.name = "Saved on quit".into())
                    .expect("the active integrated server must take the change");

                assert!((game as &dyn ClientHost).request_client_quit());
                let event_loop = TestLoop::default();
                let deadline = Instant::now() + Duration::from_secs(30);
                while !event_loop.exit_requested.get() {
                    game.idle(&event_loop);
                    assert!(game.error.is_none(), "{:?}", game.error);
                    assert!(
                        Instant::now() < deadline,
                        "the integrated save did not finish"
                    );
                    if !event_loop.exit_requested.get() {
                        std::thread::sleep(Duration::from_millis(4));
                    }
                }

                assert!(game.integrated.is_none());
                assert_eq!(Level::read(&world).unwrap().name, "Saved on quit");
                assert!(!SessionLock::is_locked(&world));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_mod_quit_refuses_inactive_host_contexts() {
        use crate::game::execution_role::ExecutionRole;
        use mod_api::__private::{ModPhase, PhaseOwner};
        use mod_api::ClientHost;

        mod_platform::testing::with_mods(Vec::new().into(), || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                game.options.headless = true;
                assert!(!(game as &dyn ClientHost).request_client_quit());
                game.options.headless = false;
                game.options.split_guest = true;
                assert!(!(game as &dyn ClientHost).request_client_quit());
                game.options.split_guest = false;
                for role in [
                    ExecutionRole::IntegratedServer,
                    ExecutionRole::DedicatedServer,
                ] {
                    game.options.execution_role = role;
                    assert!(!(game as &dyn ClientHost).request_client_quit());
                }
                game.options.execution_role = ExecutionRole::Client;
                {
                    let _reload = PhaseOwner::scope(ModPhase::Reloading);
                    assert!(!(game as &dyn ClientHost).request_client_quit());
                }
                assert!((game as &dyn ClientHost).request_client_quit());
            });
        });
    }

    // A key's `KeyEvent` can't be made outside winit; these are the person's other inputs.
    fn inputs() -> Vec<WindowEvent> {
        let device_id = DeviceId::dummy();
        vec![
            WindowEvent::MouseInput {
                device_id,
                state: ElementState::Pressed,
                button: MouseButton::Left,
            },
            WindowEvent::MouseWheel {
                device_id,
                delta: MouseScrollDelta::LineDelta(0.0, 1.0),
                phase: TouchPhase::Moved,
            },
            WindowEvent::CursorMoved {
                device_id,
                position: PhysicalPosition::new(10.0, 20.0),
            },
            WindowEvent::ModifiersChanged(Modifiers::from(ModifiersState::empty())),
            WindowEvent::Ime(Ime::Commit("a".into())),
        ]
    }

    #[test]
    fn pointer_capture_reasserts_for_pointer_events_but_not_cursor_moves() {
        let events = inputs();
        assert!(should_reassert_pointer_capture(&events[0]));
        assert!(should_reassert_pointer_capture(&events[1]));
        assert!(!should_reassert_pointer_capture(&events[2]));
        assert!(!should_reassert_pointer_capture(&events[3]));
        assert!(!should_reassert_pointer_capture(&events[4]));
    }

    #[test]
    fn pointer_capture_ignores_key_repeats() {
        assert!(should_reassert_key(ElementState::Pressed, false));
        assert!(!should_reassert_key(ElementState::Pressed, true));
        assert!(!should_reassert_key(ElementState::Released, false));
    }

    #[test]
    fn a_person_is_locked_out_of_a_scripted_run_only() {
        for event in inputs() {
            assert!(locks_out(InputOrigin::User, true, &event), "{event:?}");
            assert!(!locks_out(InputOrigin::User, false, &event), "{event:?}");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn benchmark_locks_local_input_without_taking_over_frame_pacing() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.options.benchmark = Some("village".into());
            let locked = game.scripted_run();
            for event in inputs() {
                assert!(locks_out(InputOrigin::User, locked, &event), "{event:?}");
                assert!(!locks_out(InputOrigin::Agent, locked, &event), "{event:?}");
            }
            assert!(!locks_out(
                InputOrigin::User,
                locked,
                &WindowEvent::CloseRequested,
            ));
            assert!(synthesizes_the_frame(
                false,
                false,
                game.has_scripted_frames(),
                false,
            ));
        });
    }

    #[test]
    fn what_the_run_sends_still_plays() {
        for event in inputs() {
            assert!(!locks_out(InputOrigin::Agent, true, &event), "{event:?}");
            assert!(!locks_out(InputOrigin::Game, true, &event), "{event:?}");
        }
    }

    #[test]
    fn a_person_can_still_close_the_window() {
        for event in [
            WindowEvent::CloseRequested,
            WindowEvent::Resized(PhysicalSize::new(854, 480)),
        ] {
            assert!(!locks_out(InputOrigin::User, true, &event), "{event:?}");
            assert_eq!(
                held_focus(InputOrigin::User, true, &event),
                None,
                "{event:?}"
            );
        }
    }

    #[test]
    fn the_loop_frames_a_window_whose_redraws_stopped() {
        // An occluded or minimised window's compositor can stop delivering
        // redraws altogether; vanilla's loop keeps running frames regardless,
        // so the ticks and the move packets never stop (#16735).
        assert!(
            synthesizes_the_frame(false, false, false, false),
            "the last request drew nothing"
        );
        // A window whose frames are coming asks the window, as before.
        assert!(!synthesizes_the_frame(false, false, false, true));
        // Offscreen always frames the loop itself.
        assert!(synthesizes_the_frame(true, false, false, false));
        assert!(synthesizes_the_frame(true, false, false, true));
        // Splitscreen paces through the p1 game; a scripted run counts the
        // frames it asked for.
        assert!(!synthesizes_the_frame(false, true, false, false));
        assert!(!synthesizes_the_frame(false, false, true, false));
    }

    #[test]
    fn a_presented_fallback_requests_the_next_window_frame() {
        // A missed native paint leaves idle driving the next frame. Once it
        // presents, there must be a request before the next batch of input.
        let mut drawn = true;
        let mut idle = |offscreen, presented| {
            let fallback = synthesizes_the_frame(offscreen, false, false, drawn);
            if fallback {
                drawn = presented;
            }
            let request = requests_window_redraw(fallback, offscreen, drawn);
            event_loop::redraw_flow(&mut drawn, offscreen, Instant::now());
            request
        };
        assert!(idle(false, false)); // Request a native paint that never arrives.
        assert!(!idle(false, false)); // Still hidden.
        assert!(idle(false, true)); // The fallback presented.
        assert!(!idle(true, true)); // Offscreen never needs native paints.
    }

    #[test]
    fn only_a_persons_press_claims_an_agents_window() {
        let device_id = DeviceId::dummy();
        let press = WindowEvent::MouseInput {
            device_id,
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        assert_eq!(
            at_unclaimed(InputOrigin::User, true, &press),
            Unclaimed::Claims
        );
        // The focus alone claims nothing, and the game doesn't hear of it.
        for focused in [true, false] {
            let event = WindowEvent::Focused(focused);
            assert_eq!(
                at_unclaimed(InputOrigin::User, true, &event),
                Unclaimed::Dropped
            );
        }
        let release = WindowEvent::MouseInput {
            device_id,
            state: ElementState::Released,
            button: MouseButton::Left,
        };
        for event in inputs().into_iter().skip(1).chain([release]) {
            let want = match event {
                WindowEvent::CursorMoved { .. } => Unclaimed::Passes,
                _ => Unclaimed::Dropped,
            };
            assert_eq!(
                at_unclaimed(InputOrigin::User, true, &event),
                want,
                "{event:?}"
            );
        }
        for event in [
            WindowEvent::CloseRequested,
            WindowEvent::Resized(PhysicalSize::new(854, 480)),
        ] {
            assert_eq!(
                at_unclaimed(InputOrigin::User, true, &event),
                Unclaimed::Passes,
                "{event:?}"
            );
        }
    }

    #[test]
    fn a_persons_modifiers_are_kept_for_the_claim() {
        let shift = Modifiers::from(ModifiersState::SHIFT);
        let event = WindowEvent::ModifiersChanged(shift);
        assert_eq!(held_modifiers(InputOrigin::User, true, &event), Some(shift));
        assert_eq!(held_modifiers(InputOrigin::User, false, &event), None);
        assert_eq!(held_modifiers(InputOrigin::Agent, true, &event), None);
        assert_eq!(
            held_modifiers(InputOrigin::User, true, &WindowEvent::Focused(true)),
            None
        );
    }

    #[test]
    fn the_agent_still_drives_its_unclaimed_window() {
        let events = inputs().into_iter().chain([WindowEvent::Focused(true)]);
        for event in events {
            for origin in [InputOrigin::Agent, InputOrigin::Game] {
                assert_eq!(
                    at_unclaimed(origin, true, &event),
                    Unclaimed::Passes,
                    "{event:?}"
                );
            }
        }
    }

    #[test]
    fn an_ordinary_window_hears_everything() {
        let events = inputs().into_iter().chain([WindowEvent::Focused(true)]);
        for event in events {
            assert_eq!(
                at_unclaimed(InputOrigin::User, false, &event),
                Unclaimed::Passes,
                "{event:?}"
            );
        }
    }

    #[test]
    fn a_persons_focus_change_waits_for_the_run_to_end() {
        for focused in [true, false] {
            let event = WindowEvent::Focused(focused);
            assert_eq!(held_focus(InputOrigin::User, true, &event), Some(focused));
            assert_eq!(held_focus(InputOrigin::User, false, &event), None);
            assert!(!locks_out(InputOrigin::User, true, &event));
        }
    }

    #[test]
    #[ignore = "daily"]
    fn dropped_files_reach_a_mod_screen_whole_and_in_order() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
        use crate::game::native_hooks::particle_count_tests::frame_scene;
        use mod_api::{ClientHost, Hooks, ModEntry, ScreenFilesDroppedEvent};
        use std::sync::Mutex;

        let name = concat!(
            module_path!(),
            "::dropped_files_reach_a_mod_screen_whole_and_in_order"
        )
        .split_once("::")
        .unwrap()
        .1;
        if run_fresh_cases(name, "HORIZON_SCREEN_FILES_DROPPED_CHILD", &["run"]) {
            return;
        }

        const PROBE: &str = "drop_probe";
        struct DropListener(Arc<Mutex<Vec<(String, Vec<PathBuf>)>>>);
        #[mod_api::__subscriptions]
        impl Hooks for DropListener {
            fn screen_files_dropped(
                &self,
                _: &dyn ClientHost,
                event: &mut ScreenFilesDroppedEvent<'_>,
            ) {
                self.0
                    .lock()
                    .unwrap()
                    .push((event.screen.id.to_owned(), event.paths.to_vec()));
            }
        }

        #[cfg(unix)]
        let second_path = {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;
            PathBuf::from(OsString::from_vec(b"/tmp/a\xff.png".to_vec()))
        };
        #[cfg(not(unix))]
        let second_path = PathBuf::from("second.png");
        let first_path = PathBuf::from("/tmp/first.zip");
        let expected = vec![first_path.clone(), second_path.clone()];

        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods =
            vec![ModEntry::new(PROBE, Box::new(DropListener(heard.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                let _event_loop = frame_scene(game);
                game.title = None;
                game.native_mod_screen = Some(PROBE.into());
                game.screen = Screen::Mod;

                let loop_ctl = TestLoop::default();
                game.handle_window_event_inner(
                    &loop_ctl,
                    WindowEvent::DroppedFile(first_path.clone()),
                );
                game.handle_window_event_inner(
                    &loop_ctl,
                    WindowEvent::DroppedFile(second_path.clone()),
                );
                // Nothing delivered until the event-loop pass ends.
                assert!(heard.lock().unwrap().is_empty());

                game.idle(&loop_ctl);
                assert_eq!(game.screen, Screen::Mod);
                assert_eq!(
                    std::mem::take(&mut *heard.lock().unwrap()),
                    vec![("mod".to_owned(), expected.clone())]
                );

                // A second pass with no new drops fires nothing.
                game.idle(&loop_ctl);
                assert!(heard.lock().unwrap().is_empty());

                // With no screen open, drops fire nothing and do not leak to a later screen.
                game.close_mod_screen();
                assert_eq!(game.screen, Screen::Playing);
                game.handle_window_event_inner(
                    &loop_ctl,
                    WindowEvent::DroppedFile(first_path.clone()),
                );
                game.idle(&loop_ctl);
                assert!(heard.lock().unwrap().is_empty());

                game.native_mod_screen = Some(PROBE.into());
                game.screen = Screen::Mod;
                game.idle(&loop_ctl);
                assert!(heard.lock().unwrap().is_empty());
            });
        });
    }
}
