"""Check cancelled native screen presses without opening an OS window."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from test_world_input_capture import gui_pointer_source, method

ROOT = Path(__file__).resolve().parents[1]


class ScreenMouseFocusTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_cancel_precedes_widget_focus(self):
        game = (ROOT / "crates/horizon-client/src/game/loop_split/game_window_events.rs").read_text()
        start = game.index("// ScreenEvent.MouseButtonPressed.Pre")
        end = game.index("            match event {", start)
        focus = (next(ROOT.glob('crates/horizon-client/src/game/*/pad_menu/keys.rs'))).read_text()
        focus = focus.replace("pub(in crate::game) fn", "fn")
        fixture = r"""
#![allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
enum InputOrigin { User, Agent, Game }
#[derive(Clone, Copy, PartialEq)]
enum ElementState { Pressed, Released }
#[derive(Clone, Copy, PartialEq)]
enum MouseButton { Left, Right }
enum WindowEvent { MouseInput { state: ElementState, button: MouseButton }, MouseWheel }
mod native_hooks {
    pub enum ScreenMousePost { Button { button: i32, pressed: bool } }
}
fn glfw_button(_: MouseButton) -> i32 { 0 }
fn glfw_modifiers(_: u8) -> i32 { 0 }
#[derive(Clone, Copy)]
struct Target { rect: [f32; 4] }
struct Menu { synthetic: bool, origin: Option<[f32; 4]> }
struct Pad { menu: Menu }
struct Game {
    pad: Pad, cursor: GuiPointer, modifiers: u8,
    cancel_screen: bool, cancel_container: bool, handled: bool,
    cancel_origin: Option<InputOrigin>,
    widget_handles: bool, widget_presses: u8,
}
impl Game {
    fn pad_in_menu(&self) -> bool { true }
    fn key_focus_screen(&self) -> bool { true }
    fn key_targets(&self) -> Vec<Target> { vec![Target { rect: [0., 0., 10., 10.] }] }
    fn screen_mouse_hooks_input(&self) -> bool { !self.pad.menu.synthetic }
    fn screen_view_now(&self) -> Option<()> { Some(()) }
    fn native_screen_mouse_button_pressed_pre(&self, _: &(), _: i32, _: i32, cancel: &mut bool) {
        *cancel = self.cancel_screen;
    }
    fn native_screen_mouse_button_released_pre(&self, _: &(), _: i32, _: i32, cancel: &mut bool) {
        *cancel = self.cancel_screen;
    }
    fn container_mouse_input_pre(&self, _: &native_hooks::ScreenMousePost) -> bool {
        self.cancel_container
    }
    fn press_screen_widget(&mut self) -> bool {
        self.widget_presses += 1;
        self.widget_handles
    }
    FOCUS
    fn note_button_cancel(&mut self, origin: InputOrigin, hook: &str, button: i32, pressed: bool) {
        assert_eq!((hook, button, pressed), ("screen_mouse_button_pre", 0, true));
        assert!(self.cancel_origin.replace(origin).is_none());
    }
    fn press(&mut self, origin: InputOrigin) -> Option<native_hooks::ScreenMousePost> {
        let event = WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left };
        let mut mouse_post = None;
        let _: Result<(), ()> = (|| {
            ROUTING
            self.handled = true;
            Ok(())
        })();
        mouse_post
    }
}
#[test]
fn cancellation_leaves_focus_and_widgets_unchanged() {
    let old = Some([20., 20., 10., 10.]);
    for (cancel_screen, cancel_container) in [(true, false), (false, true), (false, false)] {
        let mut game = Game {
            pad: Pad { menu: Menu { synthetic: false, origin: old } }, cursor: (5., 5.).into(),
            modifiers: 0, cancel_screen, cancel_container, handled: false, cancel_origin: None,
            widget_handles: cancel_screen || cancel_container, widget_presses: 0,
        };
        let post = game.press(InputOrigin::Agent);
        assert_eq!(game.cancel_origin, cancel_screen.then_some(InputOrigin::Agent));
        if cancel_screen || cancel_container {
            assert_eq!(game.pad.menu.origin, old);
            assert!(!game.handled);
            assert!(post.is_none());
            assert_eq!(game.widget_presses, 0);
        } else {
            assert_eq!(game.pad.menu.origin, Some([0., 0., 10., 10.]));
            assert!(game.handled);
            assert!(matches!(post, Some(native_hooks::ScreenMousePost::Button { button: 0, pressed: true })));
        }
    }
}
#[test]
fn a_drawn_widget_can_consume_a_physical_or_synthetic_press() {
    let old = Some([20., 20., 10., 10.]);
    for synthetic in [false, true] {
        let mut game = Game {
            pad: Pad { menu: Menu { synthetic, origin: old } }, cursor: (5., 5.).into(),
            modifiers: 0, cancel_screen: synthetic, cancel_container: synthetic, handled: false,
            widget_handles: true, widget_presses: 0, cancel_origin: None,
        };
        let origin = if synthetic { InputOrigin::Game } else { InputOrigin::User };
        assert!(game.press(origin).is_none(), "the consumed press owes no mouse Post hook");
        assert_eq!(game.cancel_origin, None);
        assert_eq!(game.widget_presses, 1);
        assert_eq!(game.pad.menu.origin, old);
        assert!(!game.handled);
    }
}

""".replace("FOCUS", method(focus, "key_focus_mouse_press")).replace("ROUTING", game[start:end])
        with tempfile.TemporaryDirectory() as folder:
            src = Path(folder) / "cancel.rs"
            exe = Path(folder) / "cancel.exe"
            src.write_text(fixture + gui_pointer_source())
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)

    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_accepted_press_focus(self):
        source = (next(ROOT.glob('crates/horizon-client/src/game/*/pad_menu/keys.rs'))).read_text()
        source = source.replace("pub(in crate::game) fn", "fn")
        fixture = r"""
#[derive(Clone, Copy, PartialEq)]
enum ElementState { Pressed, Released }
#[derive(Clone, Copy, PartialEq)]
enum MouseButton { Left, Right }
enum WindowEvent { MouseInput { state: ElementState, button: MouseButton }, MouseWheel }
#[derive(Clone, Copy)]
struct Target { rect: [f32; 4] }
struct Menu { synthetic: bool, origin: Option<[f32; 4]> }
struct Pad { menu: Menu }
struct Game { pad: Pad, cursor: GuiPointer, in_menu: bool }
impl Game {
    fn pad_in_menu(&self) -> bool { self.in_menu }
    fn key_focus_screen(&self) -> bool { self.in_menu }
    fn key_targets(&self) -> Vec<Target> { vec![Target { rect: [0., 0., 10., 10.] }] }
    METHOD
}
#[test]
fn accepted_and_ignored_presses() {
    let old = Some([20., 20., 10., 10.]);
    let mut game = Game { pad: Pad { menu: Menu { synthetic: false, origin: old } },
                          cursor: (5., 5.).into(), in_menu: true };
    for event in [WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left },
                  WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Right },
                  WindowEvent::MouseWheel] {
        game.key_focus_mouse_press(&event);
        assert_eq!(game.pad.menu.origin, old);
    }
    let press = WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left };
    game.pad.menu.synthetic = true;
    game.key_focus_mouse_press(&press);
    assert_eq!(game.pad.menu.origin, old);
    game.pad.menu.synthetic = false;
    game.in_menu = false;
    game.key_focus_mouse_press(&press);
    assert_eq!(game.pad.menu.origin, old);
    game.in_menu = true;
    game.key_focus_mouse_press(&press);
    assert_eq!(game.pad.menu.origin, Some([0., 0., 10., 10.]));
    game.cursor = (10., 5.).into();
    game.key_focus_mouse_press(&press);
    assert_eq!(game.pad.menu.origin, None);
}
""".replace("METHOD", method(source, "key_focus_mouse_press"))
        with tempfile.TemporaryDirectory() as folder:
            src = Path(folder) / "focus.rs"
            exe = Path(folder) / "focus.exe"
            src.write_text(fixture + gui_pointer_source())
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
