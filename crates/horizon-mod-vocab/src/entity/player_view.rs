//! Refusals when a mod changes what one player's client shows without changing the server.

/// Why `player.set_camera_entity`, `player.set_profile_name`, `player.set_display_score_text` or
/// `player.show_block_entity` sent nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ViewerPresentationRefusal {
    /// The call was made on a client; these are the server's.
    Client,
    /// The player handle no longer identifies a player in the server's list.
    Stale,
    /// The player has no connection to send to (a fake player).
    NoConnection,
    /// The entity handle no longer names an entity in the world.
    StaleEntity,
    /// `set_profile_name` with a name that is empty, longer than 16 characters or has a
    /// character outside the printable ASCII range 33..=126 (vanilla's `isValidPlayerName`).
    InvalidName,
    /// `set_display_score_text` for a name that is no display slot, or a slot no objective is
    /// shown in.
    NoObjective,
    /// `set_display_score_text` with an empty holder name.
    EmptyTarget,
    /// `show_block_entity` at a position the block update packet cannot carry: y outside
    /// -2048..=2047, x or z outside -33554432..33554432.
    PositionNotSendable {
        /// The position given.
        pos: [i32; 3],
    },
    /// The block state is not in the world's registry.
    UnknownState,
    /// `show_block_entity` for a state whose block has no block entity.
    NoBlockEntity,
    /// The data or the text would not encode within the network limits; nothing is sent.
    TooLarge,
}

impl crate::NoBackend for ViewerPresentationRefusal {
    fn no_backend() -> Self {
        Self::Stale
    }
}

impl From<crate::TextFormError> for ViewerPresentationRefusal {
    fn from(_: crate::TextFormError) -> Self {
        Self::TooLarge
    }
}

impl From<crate::BlockStateError> for ViewerPresentationRefusal {
    fn from(error: crate::BlockStateError) -> Self {
        match error {
            crate::BlockStateError::Unavailable => Self::Stale,
            _ => Self::UnknownState,
        }
    }
}
