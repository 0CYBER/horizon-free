"""Run actual drag tracking, dispatch and cursor update with a fake mod."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from native_hook_sources import native_hook_sources

from test_world_input_capture import gui_pointer_source, method

ROOT = Path(__file__).resolve().parents[1]


class ScreenMouseDraggedHookTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_drag_lifecycle_delta_and_cancelled_cursor(self):
        source = "".join(
            (ROOT / "crates/horizon-client/src/game/loop_split" / path).read_text(encoding="utf-8")
            for path in ("game_window_events.rs", "game_window_input.rs")
        )
        hooks = native_hook_sources()
        track = method(hooks, "track_drag_button")
        dispatch = method(hooks, "screen_mouse_dragged")
        start = source.index("let previous = self.cursor;", source.index("fn dispatch_cursor_motion("))
        cursor_end = source.index("if self.dialog_open()", start)
        cursor = source[start:cursor_end]
        start = source.index("        if let WindowEvent::Focused(false)")
        focus = source[start:source.index("        if let WindowEvent::ModifiersChanged", start)]
        fixture = r"""
use std::{cell::RefCell, collections::HashSet};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] enum MouseButton { Left, Right }
pub mod keyboard {
    #[derive(Clone, Copy)]
    pub struct ModifiersState(pub u32);
    impl ModifiersState {
        pub fn empty() -> Self { Self(0) }
    }
}
use winit::keyboard::ModifiersState;
mod native_hooks {
    use super::{Game, MouseButton};
    impl Game {
        pub(super) DISPATCH
    }
    pub enum ScreenMousePost { Drag { button: i32, delta: [f32; 2] } }
    pub enum ScreenMousePre { NotFired, Canceled, Passed(ScreenMousePost) }
}
use native_hooks::{ScreenMousePost, ScreenMousePre};
fn glfw_button(button: MouseButton) -> i32 { match button { MouseButton::Left => 0, MouseButton::Right => 1 } }
fn glfw_modifiers(state: ModifiersState) -> u32 { state.0 }
struct View { mouse: (f32, f32) }
type Point = winit::dpi::PhysicalPosition<f64>;
enum WindowEvent { Focused(bool) }
#[derive(Default)]
struct Title { releases: usize }
impl Title {
    fn release(&mut self) { self.releases += 1; }
}
struct Pad { menu: PadMenu }
struct PadMenu { held: [bool; 2] }
struct Game { title: Option<Title>, drag_button: Option<MouseButton>, physical_buttons: HashSet<MouseButton>, physical_keys: HashSet<i32>,
    raw_physical_buttons: HashSet<MouseButton>, pad: Pad,
    cursor: GuiPointer, modifiers: ModifiersState, synthetic: bool, open: bool, cancel: bool, handled: usize, posts: usize,
    calls: RefCell<Vec<(i32, [f32; 2], (f32, f32))>> }
impl Game {
    fn pad_synthetic_input(&self) -> bool { self.synthetic }
    fn touch_editor_release(&mut self, _cancelled: bool) {}
    fn active_editor_overlay(&self) -> Option<()> { None }
    fn screen_mouse_hooks_input(&self) -> bool { !self.pad_synthetic_input() }
    fn container_mouse_input_pre(&mut self, _: &ScreenMousePost) -> bool { false }
    fn screen_pointer_motion_drag(&self, _: &ScreenMousePost) {}
    fn screen_mouse_moved_canceled(&self, _: GuiPointer, _: GuiMetrics) -> bool { false }
    fn screen_view_now(&self) -> Option<View> { self.open.then_some(View { mouse: self.cursor.input() }) }
    fn native_screen_mouse_dragged_pre(&self, view: &View, button: i32, delta: [f32; 2], modifiers: u32, canceled: &mut bool) {
        assert_eq!(modifiers, 5);
        self.calls.borrow_mut().push((button, delta, view.mouse)); *canceled = self.cancel;
    }
    TRACK
    fn pointer(&mut self, position: Point) -> Result<(), ()> {
        let b = Self::gui_metrics([1280, 720], GuiScale { requested: 2, unicode: false });
        let mouse_post = &mut None;
        CURSOR
        self.posts += usize::from(mouse_post.is_some());
        self.handled += 1; Ok(())
    }
    fn focus(&mut self, event: WindowEvent) { FOCUS }
}
#[test]
fn lifecycle_and_cancellation() {
    use MouseButton::{Left, Right};
    for cancel in [false, true] {
        let mut game = Game { title: Some(Title::default()), drag_button: None, physical_buttons: HashSet::from([Left, Right]),
            raw_physical_buttons: HashSet::from([Left]),
            pad: Pad { menu: PadMenu { held: [false, false] } },
            physical_keys: HashSet::from([10]), cursor: (10.0, 10.0).into(), modifiers: ModifiersState(5), synthetic: false,
            open: true, cancel, handled: 0, posts: 0, calls: RefCell::new(vec![]) };
        game.track_drag_button(Left, true);
        game.track_drag_button(Right, true);
        game.track_drag_button(Left, false);
        // Any release ends the drag (vanilla clears activeButton): right is still held, no drag.
        assert_eq!(game.drag_button, None);
        game.track_drag_button(Right, true);
        game.pointer(Point { x: 50.0, y: 30.0 }).unwrap();
        game.pointer(Point { x: 54.0, y: 34.0 }).unwrap();
        assert_eq!(game.cursor.position, (27.0, 17.0));
        assert_eq!(game.handled, if cancel { 0 } else { 2 });
        assert_eq!(game.posts, if cancel { 0 } else { 2 });
        assert_eq!(*game.calls.borrow(), [(1, [15.0, 5.0], (25.0, 15.0)), (1, [2.0, 2.0], (27.0, 17.0))]);
        // Both positions round to the same f32 hook point. The drag still carries its motion.
        game.calls.borrow_mut().clear();
        game.pointer(Point { x: 54.0 + 1.0 / 1048576.0, y: 34.0 }).unwrap();
        assert_eq!(*game.calls.borrow(), [(1, [1.0 / 2097152.0, 0.0], (27.0, 17.0))]);
        game.pointer(Point { x: 54.0, y: 34.0 }).unwrap();
        game.calls.borrow_mut().clear();
        game.pointer(Point { x: 54.0, y: 34.0 }).unwrap();
        game.synthetic = true;
        game.pointer(Point { x: 56.0, y: 36.0 }).unwrap();
        game.synthetic = false; game.open = false;
        game.pointer(Point { x: 58.0, y: 38.0 }).unwrap();
        game.open = true; game.physical_buttons.clear();
        game.pointer(Point { x: 60.0, y: 40.0 }).unwrap();
        assert!(game.calls.borrow().is_empty());
        game.track_drag_button(Right, false);
        assert_eq!(game.drag_button, None);
        game.track_drag_button(Left, true);
        game.physical_buttons.insert(Left);
        game.focus(WindowEvent::Focused(true));
        assert_eq!(game.title.as_ref().unwrap().releases, 0);
        game.focus(WindowEvent::Focused(false));
        assert_eq!(game.title.as_ref().unwrap().releases, 1);
        assert_eq!(game.modifiers.0, 0);
        assert_eq!(game.drag_button, None);
        assert!(game.physical_buttons.is_empty() && game.physical_keys.is_empty());
        assert!(game.raw_physical_buttons.is_empty());
        game.title = None;
        game.focus(WindowEvent::Focused(false));
        game.pointer(Point { x: 62.0, y: 42.0 }).unwrap();
        assert!(game.calls.borrow().is_empty());
    }
}
""".replace("TRACK", track).replace("DISPATCH", dispatch).replace("CURSOR", cursor).replace("FOCUS", focus)
        with tempfile.TemporaryDirectory() as folder:
            src, exe = Path(folder) / "drag.rs", Path(folder) / "drag.exe"
            src.write_text(fixture + gui_pointer_source(), encoding="utf-8")
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)

    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_hover_motion_cancel_held_buttons_and_observer(self):
        source = "".join(
            (ROOT / "crates/horizon-client/src/game/loop_split" / path).read_text(encoding="utf-8")
            for path in ("game_window_events.rs", "game_window_input.rs")
        )
        hooks = native_hook_sources()
        track = method(hooks, "track_drag_button")
        drag = method(hooks, "screen_mouse_dragged")
        moved = method(hooks, "screen_mouse_moved_canceled")
        observe_drag = method(hooks, "screen_pointer_motion_drag")
        start = source.index("let previous = self.cursor;", source.index("fn dispatch_cursor_motion("))
        cursor_end = source.index("if self.dialog_open()", start)
        cursor = source[start:cursor_end]
        fixture = r"""
use std::{cell::RefCell, collections::HashSet};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] enum MouseButton { Left, Right }
pub mod keyboard {
    #[derive(Clone, Copy)]
    pub struct ModifiersState(pub u32);
}
use winit::keyboard::ModifiersState;
mod native_hooks {
    use super::{Game, MouseButton};
    impl Game {
        pub(super) DRAG
        pub(super) MOVED
        pub(super) OBSERVE
    }
    pub enum ScreenMousePost { Drag { button: i32, delta: [f32; 2] } }
    pub enum ScreenMousePre { NotFired, Canceled, Passed(ScreenMousePost) }
}
use native_hooks::{ScreenMousePost, ScreenMousePre};
fn glfw_button(button: MouseButton) -> i32 { match button { MouseButton::Left => 0, MouseButton::Right => 1 } }
fn glfw_modifiers(state: ModifiersState) -> u32 { state.0 }
struct View { mouse: (f32, f32) }
type Point = winit::dpi::PhysicalPosition<f64>;
struct Pad { menu: PadMenu }
struct PadMenu { held: [bool; 2] }
struct Game {
    drag_button: Option<MouseButton>,
    physical_buttons: HashSet<MouseButton>,
    pad: Pad,
    cursor: GuiPointer,
    modifiers: ModifiersState,
    synthetic: bool,
    editor: bool,
    open: bool,
    cancel_drag: bool,
    cancel_container: bool,
    cancel_hover: bool,
    handled: usize,
    drags: RefCell<Vec<(i32, [f32; 2], (f32, f32))>>,
    hovers: RefCell<Vec<([f32; 2], (f32, f32))>>,
    observed: RefCell<Vec<([f32; 2], (f32, f32))>>,
}
impl Game {
    fn pad_synthetic_input(&self) -> bool { self.synthetic }
    fn active_editor_overlay(&self) -> Option<()> { self.editor.then_some(()) }
    fn screen_mouse_hooks_input(&self) -> bool { !self.pad_synthetic_input() || self.active_editor_overlay().is_some() }
    fn container_mouse_input_pre(&mut self, _: &ScreenMousePost) -> bool { self.cancel_container }
    fn screen_view_now(&self) -> Option<View> { (self.open || self.editor).then_some(View { mouse: self.cursor.input() }) }
    fn native_screen_mouse_dragged_pre(&self, view: &View, button: i32, delta: [f32; 2], modifiers: u32, canceled: &mut bool) {
        assert_eq!(modifiers, 5);
        self.drags.borrow_mut().push((button, delta, view.mouse));
        *canceled = self.cancel_drag;
    }
    fn native_screen_mouse_moved_pre(&self, view: &View, delta: [f32; 2], modifiers: u32, canceled: &mut bool) {
        assert_eq!(modifiers, 5);
        self.hovers.borrow_mut().push((delta, view.mouse));
        *canceled = self.cancel_hover;
    }
    fn native_screen_pointer_motion(&self, view: &View, delta: [f32; 2], modifiers: u32) {
        assert_eq!(modifiers, 5);
        self.observed.borrow_mut().push((delta, view.mouse));
    }
    TRACK
    fn pointer(&mut self, position: Point) -> Result<(), ()> {
        let b = Self::gui_metrics([1280, 720], GuiScale { requested: 2, unicode: false });
        let mouse_post = &mut None;
        CURSOR
        let _ = mouse_post;
        self.handled += 1;
        Ok(())
    }
}
fn new_game() -> Game {
    Game {
        drag_button: None,
        physical_buttons: HashSet::new(),
        pad: Pad { menu: PadMenu { held: [false, false] } },
        cursor: (10.0, 10.0).into(),
        modifiers: ModifiersState(5),
        synthetic: false,
        editor: false,
        open: true,
        cancel_drag: false,
        cancel_container: false,
        cancel_hover: false,
        handled: 0,
        drags: RefCell::new(vec![]),
        hovers: RefCell::new(vec![]),
        observed: RefCell::new(vec![]),
    }
}
#[test]
fn hover_cancel_world_and_synthetic() {
    let mut game = new_game();
    // Uncancelled hover reaches pre, observer and screen handlers.
    game.pointer(Point { x: 50.0, y: 30.0 }).unwrap();
    assert_eq!(game.cursor.position, (25.0, 15.0));
    assert_eq!(game.handled, 1);
    assert_eq!(*game.hovers.borrow(), [([15.0, 5.0], (25.0, 15.0))]);
    assert_eq!(*game.observed.borrow(), [([15.0, 5.0], (25.0, 15.0))]);

    // Cancelled hover keeps cursor, skips handlers and observer.
    game.cancel_hover = true;
    game.pointer(Point { x: 60.0, y: 40.0 }).unwrap();
    assert_eq!(game.cursor.position, (30.0, 20.0));
    assert_eq!(game.handled, 1);
    assert_eq!(game.hovers.borrow().len(), 2);
    assert_eq!(game.observed.borrow().len(), 1);

    // Motion over the world reports nothing.
    game.cancel_hover = false;
    game.open = false;
    game.pointer(Point { x: 70.0, y: 50.0 }).unwrap();
    assert_eq!(game.hovers.borrow().len(), 2);
    assert_eq!(game.observed.borrow().len(), 1);

    // Synthetic movement over an editor overlay reaches hover and observer.
    game.synthetic = true;
    game.editor = true;
    game.pointer(Point { x: 80.0, y: 60.0 }).unwrap();
    assert_eq!(game.hovers.borrow().last(), Some(&([5.0, 5.0], (40.0, 30.0))));
    assert_eq!(game.observed.borrow().last(), Some(&([5.0, 5.0], (40.0, 30.0))));
}
#[test]
fn held_button_blocks_hover_and_container_cancel_blocks_drag_observer() {
    use MouseButton::{Left, Right};
    let mut game = new_game();
    // Press Left, press Right, release Left: drag_button is None, Right still held.
    game.physical_buttons.insert(Left);
    game.track_drag_button(Left, true);
    game.physical_buttons.insert(Right);
    game.track_drag_button(Right, true);
    game.physical_buttons.remove(&Left);
    game.track_drag_button(Left, false);
    assert_eq!(game.drag_button, None);
    game.pointer(Point { x: 30.0, y: 30.0 }).unwrap();
    assert!(game.hovers.borrow().is_empty());
    assert!(game.drags.borrow().is_empty());
    assert!(game.observed.borrow().is_empty());

    // Release Right: movement is now hover.
    game.physical_buttons.remove(&Right);
    game.track_drag_button(Right, false);
    game.pointer(Point { x: 40.0, y: 40.0 }).unwrap();
    assert_eq!(*game.hovers.borrow(), [([5.0, 5.0], (20.0, 20.0))]);
    assert_eq!(*game.observed.borrow(), [([5.0, 5.0], (20.0, 20.0))]);

    // Drag cancelled by container gate does not notify observer.
    game.observed.borrow_mut().clear();
    game.physical_buttons.insert(Left);
    game.track_drag_button(Left, true);
    game.cancel_container = true;
    game.pointer(Point { x: 50.0, y: 50.0 }).unwrap();
    assert_eq!(game.drags.borrow().len(), 1);
    assert!(game.observed.borrow().is_empty());

    // Accepted drag notifies observer once.
    game.cancel_container = false;
    game.pointer(Point { x: 60.0, y: 60.0 }).unwrap();
    assert_eq!(game.drags.borrow().len(), 2);
    assert_eq!(*game.observed.borrow(), [([5.0, 5.0], (30.0, 30.0))]);
}
""".replace("TRACK", track).replace("DRAG", drag).replace("MOVED", moved).replace("OBSERVE", observe_drag).replace("CURSOR", cursor)
        with tempfile.TemporaryDirectory() as folder:
            src, exe = Path(folder) / "motion.rs", Path(folder) / "motion.exe"
            src.write_text(fixture + gui_pointer_source(), encoding="utf-8")
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
