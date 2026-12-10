//! Which mod registered each command usage, and which one a taken vanilla root runs in: the game
//! reads the first after `register_commands`, and sets the second around `run_mod_command`, so a
//! root two mods claim (`replace_vanilla_commands`) runs only in the mod that won it.

use std::cell::{Cell, RefCell};

thread_local! {
    /// The `[mod] id` of each entry of the `register_commands` output being collected, by index.
    static USAGE_OWNERS: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    /// The one mod `run_mod_command` is dispatched to, while the game runs a taken root.
    static RUN_OWNER: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// `register_commands`' and `register_node_commands`' per-listener validator: the entries a
/// listener added belong to it. A listener only appends in practice; one that edits earlier
/// entries keeps their owners, and the list is cut to the output's length. The game takes the
/// owners after each of the two dispatches.
pub(crate) fn own_usages<T>(owner: &'static str, previous: &[T], commands: &[T]) {
    USAGE_OWNERS.with(|owners| {
        let mut owners = owners.borrow_mut();
        owners.truncate(previous.len().min(commands.len()));
        owners.resize(commands.len(), owner);
    });
}

/// The owners [`own_usages`] recorded for the last command dispatch, by index, and
/// cleared. Shorter than the output when an entry was added outside any listener.
pub(crate) fn take_usage_owners() -> Vec<&'static str> {
    USAGE_OWNERS.with(|owners| std::mem::take(&mut *owners.borrow_mut()))
}

/// Runs `f` with `run_mod_command` dispatched only to `owner` (all mods with `None`).
pub(crate) fn with_run_owner<T>(owner: Option<&'static str>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<&'static str>);
    impl Drop for Restore {
        fn drop(&mut self) {
            RUN_OWNER.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(RUN_OWNER.with(|cell| cell.replace(owner)));
    f()
}

/// The mod `run_mod_command` is limited to, if any (read by its generated dispatch).
pub(crate) fn command_owner() -> Option<&'static str> {
    RUN_OWNER.with(Cell::get)
}
