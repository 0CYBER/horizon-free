//! A command's source kept past the command: where a mod answers it later.

/// The source of the mod command being run, kept so a mod can answer it after the command has
/// returned: the console, the player who typed it, a command block or a command-block minecart.
/// Made by `Commands::detach_reply` inside a `run_mod_command` listener and used with
/// `Commands::reply_later`. It is a plain number and `Copy`: keep it from the listener, in a
/// queue of finished jobs for example. Handles are per server session and are not saved; the
/// 64 newest are kept, an older one is [`CommandReplyRefusal::Unknown`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct CommandReplyHandle {
    /// The game's number for the kept source. A number a mod makes up is
    /// [`CommandReplyRefusal::Unknown`].
    pub id: u64,
}

impl CommandReplyHandle {
    /// The handle the game gives out for the kept source `id`. For the game.
    // hidden: a game-side constructor, not part of the mod surface
    #[doc(hidden)]
    pub fn new(id: u64) -> Self {
        Self { id }
    }
}

/// Why `Commands::reply_later` told nobody. The line is then not delivered at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum CommandReplyRefusal {
    /// The handle is not one the game gave out in this session, or it is among the older ones
    /// that were let go (only the 64 newest are kept).
    Unknown,
    /// The player who typed the command is no longer on the server.
    SourceGone,
    /// The text is deeper than 512 component nodes.
    BadText,
}

impl crate::NoBackend for CommandReplyRefusal {
    fn no_backend() -> Self {
        Self::Unknown
    }
}
