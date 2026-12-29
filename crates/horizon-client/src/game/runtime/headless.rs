//! A display-free client loop. Agent sessions can render into a texture or run logic only.
//!
//! winit's event loop needs a display server even when no window is shown, so a headless game
//! runs this loop instead. Each step is what winit's `about_to_wait` does (`Game::idle`: stop
//! requests, the closing save, world entry, the control socket), and `idle` runs the frame
//! (the client tick and optional virtual frame) through the same `RedrawRequested` path a window's game
//! takes. Input comes only from the control socket (`horizon-ctl`), as synthetic window events.

use super::event_loop::EventLoopCtl;
use super::{ClientQuit, Game, Result};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};
use winit::event_loop::ControlFlow;
use winit::window::WindowId;

/// Time between headless frames. The client ticks at 20 Hz whatever the frame rate (a frame
/// runs the ticks its elapsed time owes), so one frame per tick does all the work there is
/// without spending a core on frames nobody sees.
const FRAME: Duration = Duration::from_millis(50);

/// The loop's side of `EventLoopCtl`: what the game asked for during a step.
struct HeadlessLoop {
    exit: Cell<bool>,
    flow: Cell<ControlFlow>,
    frame: Duration,
}

impl EventLoopCtl for HeadlessLoop {
    fn exit(&self) {
        self.exit.set(true);
    }
    fn set_control_flow(&self, flow: ControlFlow) {
        self.flow.set(flow);
    }
}

impl HeadlessLoop {
    /// When the step that started at `started` wants the next one: at the time the game asked
    /// for (`WaitUntil`, as the closing save's polls do), else one frame later.
    fn next_step(&self, started: Instant) -> Instant {
        match self.flow.get() {
            ControlFlow::WaitUntil(at) => at,
            ControlFlow::Poll | ControlFlow::Wait => started + self.frame,
        }
    }
}

/// Only the long-lived supervisor owns this pipe. Individual commands use
/// short-lived socket connections whose EOF must never stop the game.
fn owner_pipe() -> Result<Option<std::sync::mpsc::Receiver<()>>> {
    if std::env::var_os("HORIZON_AGENT_OWNER_STDIN").is_none() {
        return Ok(None);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("Agent owner".into())
        .spawn(move || {
            let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
            let _ = tx.send(());
        })?;
    Ok(Some(rx))
}

impl Game<'_> {
    pub(super) fn virtual_window_id(&self) -> Option<WindowId> {
        self.window
            .as_ref()
            .map(|w| w.id())
            .or_else(|| self.options.windowless().then(WindowId::dummy))
    }

    fn start_virtual_renderer(&mut self) -> Result<()> {
        let target = self.render_target().ok_or("no virtual viewport")?;
        let renderer = self.new_renderer(target)?;
        self.dynamic_textures
            .set_max_side(renderer.max_texture_side());
        self.renderer = Some(renderer);
        self.world_renderer_ready = true;
        self.apply_first_launch_preset();
        self.resize_state = Some(self.resize_state_of(self.options.window_size.into()));
        self.apply_settings();
        Ok(())
    }

    /// Runs the game until it asks to stop (`horizon-ctl quit`, a signal, an error), then
    /// saves as a window's game does when its loop ends.
    pub(super) fn run_headless(&mut self) -> Result<()> {
        let mut owner = None;
        let mut opt_out = None;
        let mut check_at = Instant::now();
        if self.options.agent_session.is_some() {
            owner = owner_pipe()?;
            opt_out = std::env::var_os("HORIZON_AGENT_NO_AI_HOME").map(std::path::PathBuf::from);
            if self.control.is_none() || opt_out.as_deref().is_some_and(horizon_core::no_ai::is_on)
            {
                return Err(horizon_core::no_ai::REFUSAL.into());
            }
        }
        let frame = if self.options.agent_rendered() {
            self.start_virtual_renderer()?;
            Duration::from_secs_f64(1. / f64::from(self.options.agent_fps))
        } else {
            FRAME
        };
        let ctl = HeadlessLoop {
            exit: Cell::new(false),
            flow: Cell::new(ControlFlow::Poll),
            frame,
        };
        self.previous = Instant::now();
        while !ctl.exit.get() {
            let started = Instant::now();
            if self.options.agent_session.is_some() && self.client_quit.get() == ClientQuit::Running
            {
                let revoked = if started >= check_at {
                    check_at = started + Duration::from_millis(500);
                    opt_out.as_deref().is_some_and(horizon_core::no_ai::is_on)
                } else {
                    false
                };
                if revoked
                    || self.control.is_none()
                    || owner.as_ref().is_some_and(|rx| {
                        !matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty))
                    })
                {
                    self.agent_cancel("session owner disconnected or control was disabled");
                    self.release_control_input();
                    self.control = None;
                    self.client_quit.set(ClientQuit::Queued);
                }
            }
            ctl.flow.set(ControlFlow::Poll);
            self.idle(&ctl);
            if let Some(wait) = ctl
                .next_step(started)
                .checked_duration_since(Instant::now())
            {
                std::thread::sleep(wait);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctl(flow: ControlFlow) -> HeadlessLoop {
        HeadlessLoop {
            exit: Cell::new(false),
            flow: Cell::new(flow),
            frame: FRAME,
        }
    }

    #[test]
    fn steps_come_a_frame_apart_unless_the_game_asks_for_sooner() {
        let started = Instant::now();
        assert_eq!(ctl(ControlFlow::Poll).next_step(started), started + FRAME);
        let soon = started + Duration::from_millis(4);
        assert_eq!(ctl(ControlFlow::WaitUntil(soon)).next_step(started), soon);
    }

    #[test]
    fn exit_is_remembered_for_the_loop() {
        let c = ctl(ControlFlow::Poll);
        assert!(!c.exit.get());
        EventLoopCtl::exit(&c);
        assert!(c.exit.get());
    }
}
