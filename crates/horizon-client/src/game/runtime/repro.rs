//! Repro recordings: thin forwarding shim over `horizon_gameplay::repro`.
use super::event_loop::EventLoopCtl;
use super::input_trace::{InputOrigin, TraceEvent, TraceKind};
use super::{Game, Screen};
use horizon_client::{Result, gamepad::Button, keybinds, text::Text};
use horizon_core::geometry::Vec3;
use horizon_gameplay::repro::{self as gp, REPLAY_COMMANDS, ReproHost, TextScrubber};
use horizon_system::scrub::Scrubber;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    time::Instant,
};
use winit::{
    dpi::PhysicalPosition,
    event::{DeviceId, ElementState, MouseScrollDelta, TouchPhase, WindowEvent},
    window::WindowId,
};

pub(super) use horizon_gameplay::repro::{HELP, Repro};

fn scrubber_for_terms(terms: Vec<String>) -> Scrubber {
    let mut scrubber = Scrubber::new();
    for term in terms {
        scrubber = scrubber.term(term);
    }
    scrubber
}

impl ReproHost for Game<'_> {
    fn repro(&self) -> &Repro {
        &self.repro
    }
    fn repro_mut(&mut self) -> &mut Repro {
        &mut self.repro
    }
    fn ticks(&self) -> u64 {
        self.ticks
    }
    fn input_trace_events(&self) -> u64 {
        self.input_trace.events()
    }
    fn input_trace_start_file(&mut self, tx: Sender<String>) {
        self.input_trace.start_file(tx);
    }
    fn input_trace_stop_file(&mut self) -> u64 {
        self.input_trace.stop_file()
    }
    fn input_trace_set_suppress(&mut self, suppress: bool) {
        self.input_trace.set_suppress(suppress);
    }
    fn is_playing_world(&self) -> bool {
        self.title.is_none() && self.screen == Screen::Playing
    }
    fn is_on_title(&self) -> bool {
        self.title.is_some()
    }
    fn has_pending_save(&self) -> bool {
        self.pending_save.is_some()
    }
    fn has_pending_entry(&self) -> bool {
        self.pending_entry.is_some()
    }
    fn is_world_loaded(&self) -> bool {
        self.loaded()
    }
    fn recording_mode(&self) -> Result<&'static str> {
        if self.integrated.is_some() {
            Ok("local")
        } else if self.remote.is_some() {
            Ok("remote")
        } else if self.title.is_some() {
            Err("open a world first".into())
        } else {
            Err("recording needs the normal client: the in-frame mode is not supported".into())
        }
    }
    fn local_world_root(&self) -> Option<PathBuf> {
        match self.integrated.as_ref() {
            Some(server) => server.call(|game| game.world_root.clone()),
            None if !self.world_root.as_os_str().is_empty() => Some(self.world_root.clone()),
            None => None,
        }
    }
    fn snapshot_world_to(&mut self, root: &Path, dst: &Path) -> Result<()> {
        if let Some(server) = self.integrated.as_ref() {
            let (saved_tx, saved) = mpsc::channel();
            let (copied, copied_rx) = mpsc::channel::<()>();
            server.post(move |game| {
                let _ = saved_tx.send(game.save_game().map_err(|e| e.to_string()));
                let _ = copied_rx.recv();
            });
            match saved.recv() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    return Err(format!("saving the world for the recording: {e}").into());
                }
                Err(_) => return Err("the integrated server has stopped".into()),
            }
            let result = gp::bundle::copy_tree(root, dst);
            drop(copied);
            result.map_err(|e| format!("copying the world: {e}"))?;
        } else {
            self.save_game_with(true)?;
            gp::bundle::copy_tree(root, dst).map_err(|e| format!("copying the world: {e}"))?;
        }
        Ok(())
    }
    fn state_value(&self) -> Value {
        self.state_value()
    }
    fn entities_value(&self, radius: f64) -> Value {
        self.entities_value(radius, None)
    }
    fn control_status(&self) -> Value {
        self.control_status()
    }
    fn system_message(&mut self, text: Text) {
        self.system_message(text);
    }
    fn note_agent_event(&mut self, tick: u64, event: Value) {
        self.events.note(tick, event);
    }
    fn close_world(&mut self) -> Result<()> {
        self.close_world()
    }
    fn open_replay_world(&mut self, folder: &str) -> Result<()> {
        self.open_world(folder, None, None, false, None)
    }
    fn restore_player_start(
        &mut self,
        position: Option<Vec3>,
        velocity: Option<Vec3>,
        yaw: Option<f32>,
        pitch: Option<f32>,
    ) {
        if let Some(to) = position
            && let Some(player) = self.player.as_mut()
        {
            player.position = to;
            player.fall_distance = 0.0;
            self.previous_position = to;
        }
        if let Some(vel) = velocity
            && let Some(player) = self.player.as_mut()
        {
            player.velocity = vel;
        }
        if let Some(yaw) = yaw {
            self.yaw = yaw;
        }
        if let Some(pitch) = pitch {
            self.pitch = pitch;
        }
    }
    fn release_replay_inputs(&mut self) {
        self.keys.clear();
        self.physical_keys.clear();
        self.physical_buttons.clear();
        self.raw_physical_buttons.clear();
        self.left = false;
        self.right = false;
        self.modifiers = winit::keyboard::ModifiersState::empty();
        self.debug_keys.modifier_down = false;
        self.pad.clear_injected();
    }
    fn build_scrubber(&self, terms: Vec<String>) -> TextScrubber {
        let scrubber = scrubber_for_terms(terms);
        Box::new(move |text| scrubber.scrub(text))
    }
}

impl Game<'_> {
    pub(super) fn repro_command(
        &mut self,
        words: &[&str],
        line: &str,
        reply: &Sender<String>,
    ) -> Result<Option<Option<Value>>> {
        gp::repro_command(self, words, line, reply)
    }
    pub(super) fn poll_repro(&mut self, event_loop: &dyn EventLoopCtl) {
        gp::poll_repro(self, &mut |game, event| {
            game.replay_event(event, event_loop)
        });
    }
    pub(super) fn repro_tick(&mut self) {
        gp::repro_tick(self);
    }
    pub(super) fn repro_on_exit(&mut self) {
        gp::repro_on_exit(self);
    }
    pub(super) fn repro_world_closed(&mut self) {
        gp::repro_world_closed(self);
    }
    pub(super) fn toggle_recording_key(&mut self) {
        gp::toggle_recording_key(self);
    }
    pub(super) fn export_repro_key(&mut self) {
        gp::export_repro_key(self);
    }

    /// One recorded event, fed back. False when it is not replayed.
    fn replay_event(&mut self, event: TraceEvent, event_loop: &dyn EventLoopCtl) -> bool {
        let id = match &self.window {
            Some(window) => window.id(),
            None => WindowId::dummy(),
        };
        let device_id = DeviceId::dummy();
        match event.kind {
            TraceKind::Command { line } => {
                let name = line.split_whitespace().next().unwrap_or("");
                if !REPLAY_COMMANDS.contains(&name) {
                    log::debug!("Horizon: replay skips `{line}`");
                    return false;
                }
                self.replay_line(&line, event_loop);
                true
            }
            TraceKind::Key { key, action } => {
                self.replay_line(&format!("key {key} {action}"), event_loop);
                true
            }
            TraceKind::Mouse { button, action } => {
                let Some(button) = keybinds::mouse_button(&button) else {
                    return false;
                };
                let state = if action == "down" {
                    ElementState::Pressed
                } else {
                    ElementState::Released
                };
                self.handle_window_event(
                    event_loop,
                    id,
                    WindowEvent::MouseInput {
                        device_id,
                        state,
                        button,
                    },
                    InputOrigin::Game,
                );
                true
            }
            TraceKind::Wheel { x, y, lines } => {
                let delta = if lines {
                    MouseScrollDelta::LineDelta(x as f32, y as f32)
                } else {
                    MouseScrollDelta::PixelDelta(PhysicalPosition::new(x, y))
                };
                self.handle_window_event(
                    event_loop,
                    id,
                    WindowEvent::MouseWheel {
                        device_id,
                        delta,
                        phase: TouchPhase::Moved,
                    },
                    InputOrigin::Game,
                );
                true
            }
            TraceKind::Cursor { x, y } => {
                self.handle_window_event(
                    event_loop,
                    id,
                    WindowEvent::CursorMoved {
                        device_id,
                        position: PhysicalPosition::new(x, y),
                    },
                    InputOrigin::Game,
                );
                true
            }
            TraceKind::Motion { x, y } => {
                self.mouse.on_move(0.0, 0.0, x, y, true, true);
                self.last_input = Instant::now();
                true
            }
            TraceKind::Pad { button, action } => {
                let Some(button) = Button::ALL.into_iter().find(|b| b.name() == button) else {
                    return false;
                };
                self.pad.inject_button(button, action == "down");
                true
            }
        }
    }
}

#[cfg(test)]
#[path = "repro/tests.rs"]
mod tests;
