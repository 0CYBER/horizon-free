"""Run the actual raw mouse dispatch with a fake mod and window events."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from test_world_input_capture import method

ROOT = Path(__file__).resolve().parents[1]


class MouseButtonEventsTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_order_cancellation_release_and_synthetic_input(self):
        source = "".join((ROOT / "crates/horizon-client/src" / path).read_text(encoding="utf-8")
                          for path in ("game/runtime/window_handler.rs", "game.rs"))
        outer = method(source.replace("pub(super) fn", "fn"), "handle_window_event_as")
        # Exercise dispatch after Ctrl-click emulation, not the earlier raw input capture.
        dispatch = outer[outer.rindex("        if let WindowEvent::MouseInput { state, button, .. } = &event {"):]
        fixture = r"""
use std::collections::HashSet;
#[derive(Clone, Copy, PartialEq)] enum ElementState { Pressed, Released }
#[derive(Clone, Copy, Debug, PartialEq)] enum InputOrigin { User, Agent, Game }
mod input_trace { pub(super) use super::InputOrigin; }
enum WindowEvent { MouseInput { state: ElementState, button: i32 }, Resized(()), Other }
fn glfw_button(button: i32) -> i32 { button }
fn glfw_modifiers(modifiers: u32) -> u32 { modifiers }
struct Game { physical_buttons: HashSet<i32>, modifiers: u32, synthetic: bool, cancel: bool,
              early: bool, calls: Vec<&'static str>, routed: Option<InputOrigin> }
impl Game {
    fn pad_synthetic_input(&self) -> bool { self.synthetic }
    fn pad_mod_screen_input(&self) -> bool { false }
    fn native_mouse_button_pre(&mut self, button: i32, pressed: bool, modifiers: u32, canceled: &mut bool) {
        assert_eq!((button, modifiers), (2, 5));
        assert_eq!(self.physical_buttons.contains(&button), pressed);
        self.calls.push("pre"); *canceled = self.cancel;
    }
    fn native_mouse_button_post(&mut self, button: i32, pressed: bool, modifiers: u32) {
        assert_eq!((button, modifiers), (2, 5));
        assert_eq!(self.physical_buttons.contains(&button), pressed);
        self.calls.push("post");
    }
    fn mod_mappings_button(&mut self, button: i32, pressed: bool) {
        assert_eq!(button, 2);
        assert_eq!(self.physical_buttons.contains(&button), pressed);
        self.calls.push("mappings");
    }
    fn settle_title_mode(&mut self) {}
    fn notify_window_resize(&mut self) {}
    fn note_button_cancel(&mut self, origin: InputOrigin, hook: &str, button: i32, _pressed: bool) {
        assert_eq!((hook, button), ("mouse_button_pre", 2));
        // A canceled press cannot suppress a later controller mapping.
        // The separate raw input set, captured before this fixture, stays physical.
        assert!(!self.physical_buttons.contains(&button));
        assert!(self.routed.replace(origin).is_none());
    }
    fn handle_window_event_inner(&mut self, event_loop: (), event: WindowEvent) {
        self.dispatch_window_event(event_loop, event, InputOrigin::User);
    }
    fn dispatch_window_event(&mut self, _: (), _: WindowEvent, origin: InputOrigin) {
        assert!(self.routed.replace(origin).is_none());
        self.calls.push("handle");
        if self.early { return; }
        self.calls.push("finish");
    }
    fn dispatch(&mut self, event: WindowEvent, origin: InputOrigin) {
        let event_loop = ();
DISPATCH
}
#[test]
fn dispatch_order_and_bookkeeping() {
    for state in [ElementState::Pressed, ElementState::Released] {
        for (cancel, origin, early, expected) in [
            (false, InputOrigin::User, false, vec!["pre", "mappings", "handle", "finish", "post"]),
            (false, InputOrigin::Agent, false, vec!["pre", "mappings", "handle", "finish", "post"]),
            (true, InputOrigin::User, false, vec!["pre"]),
            (true, InputOrigin::Agent, false, vec!["pre"]),
            (false, InputOrigin::User, true, vec!["pre", "mappings", "handle", "post"]),
            (true, InputOrigin::Game, false, vec!["handle", "finish"])] {
            let held = if state == ElementState::Released { HashSet::from([2]) } else { HashSet::new() };
            let mut game = Game { physical_buttons: held, modifiers: 5,
                synthetic: origin == InputOrigin::Game, cancel, early, calls: vec![], routed: None };
            game.dispatch(WindowEvent::MouseInput { state, button: 2 }, origin);
            assert_eq!(game.routed, Some(origin));
            assert_eq!(game.calls, expected);
            let accepted = !cancel || game.synthetic;
            assert_eq!(game.physical_buttons.contains(&2), state == ElementState::Pressed && accepted);
        }
    }
    let mut game = Game { physical_buttons: HashSet::new(), modifiers: 5, synthetic: false,
        cancel: true, early: false, calls: vec![], routed: None };
    game.dispatch(WindowEvent::Other, InputOrigin::User);
    assert_eq!(game.calls, ["handle", "finish"]);
}
""".replace("DISPATCH", dispatch)
        with tempfile.TemporaryDirectory() as folder:
            src, exe = Path(folder) / "mouse.rs", Path(folder) / "mouse.exe"
            src.write_text(fixture, encoding="utf-8")
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
