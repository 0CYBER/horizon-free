//! The `screen_pointer_motion` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Pointer motion over the open screen that was not cancelled, for mods
    /// that only observe. `screen.mouse` is the current GUI position; `delta`
    /// is its GUI-space movement. Synthetic pointer movement reaches this
    /// hook on the same screens the dragged hook receives it.
    #[hook(side = "client", contract = "listen", cancellable = false)]
    fn screen_pointer_motion();
}
