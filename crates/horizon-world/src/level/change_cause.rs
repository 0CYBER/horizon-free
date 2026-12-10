//! Who or what is changing blocks on this thread right now, for the mods' `block_changed_by`.
//!
//! The places that start a change (a player's action, an entity's tick, an explosion, a scheduled
//! or random block tick, a piston's move, a command, a mod's write) run inside a [`scope`] naming
//! the cause; a block write reads the innermost one ([`current`]). The game turns scopes on only
//! while a mod listens ([`set_active`]): otherwise a scope costs one thread-local read and builds
//! nothing.

use std::cell::{Cell, RefCell};

/// What caused a block change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeCause {
    /// A player's action: breaking, placing, using an item or a block, trampling.
    Player(u128),
    /// An entity's tick (an enderman, a ravager, a sheep, a villager, a wither, a silverfish, a
    /// falling block...): its type id and UUID.
    Entity { kind: String, uuid: u128 },
    /// An explosion: the type id and UUID of its source entity, when it has one.
    Explosion {
        kind: Option<String>,
        uuid: Option<u128>,
    },
    /// Fire burning or spreading, lava setting fire.
    Fire,
    /// A fluid flowing, or forming a block (cobblestone, obsidian).
    Fluid,
    /// A piston moving blocks.
    Piston,
    /// The world itself: decay, growth, melting, spreading.
    Natural,
    /// A command (`/setblock`, `/fill`, `/clone`...).
    Command,
    /// A mod's own write, by its id.
    Mod(String),
}

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static STACK: RefCell<Vec<ChangeCause>> = const { RefCell::new(Vec::new()) };
}

/// Whether scopes record their cause: the game sets it while a mod listens.
pub fn set_active(on: bool) {
    ACTIVE.with(|active| active.set(on));
}

/// Whether scopes record their cause now.
pub fn active() -> bool {
    ACTIVE.with(Cell::get)
}

/// Runs `f` with `cause` as the cause of the block changes it makes, unless an inner scope names
/// another. `cause` is built only while scopes are active.
pub fn scope<T>(cause: impl FnOnce() -> ChangeCause, f: impl FnOnce() -> T) -> T {
    if !active() {
        return f();
    }
    struct Pop;
    impl Drop for Pop {
        fn drop(&mut self) {
            STACK.with(|stack| stack.borrow_mut().pop());
        }
    }
    STACK.with(|stack| stack.borrow_mut().push(cause()));
    let _pop = Pop;
    f()
}

/// A scope [`enter`] opened: its cause stays the innermost until this drops.
pub struct Entered(());

impl Drop for Entered {
    fn drop(&mut self) {
        STACK.with(|stack| stack.borrow_mut().pop());
    }
}

/// Opens a scope naming `cause` until the guard drops, for a caller that can't run the changes
/// inside a closure. Call it only while scopes are [`active`].
pub fn enter(cause: ChangeCause) -> Entered {
    STACK.with(|stack| stack.borrow_mut().push(cause));
    Entered(())
}

/// The innermost cause, if a scope names one.
pub fn current() -> Option<ChangeCause> {
    STACK.with(|stack| stack.borrow().last().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_innermost_scope_names_the_cause_and_inactive_scopes_record_nothing() {
        set_active(false);
        scope(
            || unreachable!("built while inactive"),
            || assert_eq!(current(), None),
        );
        set_active(true);
        scope(
            || ChangeCause::Player(7),
            || {
                scope(
                    || ChangeCause::Command,
                    || assert_eq!(current(), Some(ChangeCause::Command)),
                );
                assert_eq!(current(), Some(ChangeCause::Player(7)));
            },
        );
        assert_eq!(current(), None);
        set_active(false);
    }
}
