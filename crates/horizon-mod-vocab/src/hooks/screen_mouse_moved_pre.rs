//! The `screen_mouse_moved_pre` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Before pointer motion with no button held reaches screen handlers.
    /// `screen.mouse` is the current GUI position; `delta` is its GUI-space movement.
    /// Cancel keeps the new cursor position but skips all screen motion handlers.
    #[notes = r#"## Screen pointer motion

- `screen_mouse_moved_pre(screen, delta, modifiers, canceled)` is the hover counterpart to `screen_mouse_dragged_pre`: nonzero pointer movement with no button held, same screens and GLFW modifier encoding. Cancel keeps the new cursor position but skips screen motion handlers.
- `screen_pointer_motion(screen, delta, modifiers)` notifies observers of motion that was not cancelled, hover and drag alike, including synthetic movement on the screens the dragged hook receives it. Motion a listener cancelled (including a container drag cancelled by `container_mouse_input_pre`) does not reach the listen hook."#]
    #[hook(
        side = "client",
        contract = "cancel",
        out = "canceled",
        cancellable = true
    )]
    fn screen_mouse_moved_pre();
}
