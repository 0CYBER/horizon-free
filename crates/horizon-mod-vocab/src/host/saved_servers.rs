//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;

/// The client host's methods of the `saved_servers` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait SavedServersClientHost {
    /// Side: client.
    /// The servers on the player's Multiplayer list, in its order. Servers the list does not show (those joined by
    /// Direct Connection) and LAN games are not in it.
    ///
    /// Needs `[native] saved_servers = true` in the calling mod's own manifest (default off, native mods only), as
    /// the addresses are private player data: do not log them or send them anywhere. Each call reads the list's
    /// file, so ask when a screen opens, not every frame.
    ///
    /// Refused with `NotPermitted` without the declaration, and `File` when the list can't be read in full.
    #[access(ClientSetup)]
    fn saved_servers(&self) -> Result<Vec<SavedServer>, SavedServersError>;

    /// Side: client.
    /// Saves `server` at the end of the player's Multiplayer list, as the Add Server screen's Done does: spaces
    /// around the name and address are dropped, and a server the player joined by Direct Connection before keeps
    /// its resource pack answer. A Multiplayer list that is open shows it at once.
    ///
    /// Needs `[native] saved_servers = true` in the calling mod's own manifest. The player is not asked, so add a
    /// server when the player chose to, or once for a pack's own server: one the player deleted should stay deleted.
    ///
    /// Refused, with nothing saved, with `NotPermitted`, `InvalidName`, `InvalidAddress`, `AlreadySaved` (the list
    /// shows this name and address), `Busy` (the player is editing, deleting or dragging a saved server) or `File`
    /// (a list that can't be read in full is never overwritten).
    #[access(ClientSetup)]
    fn add_saved_server(&mut self, server: &SavedServer) -> Result<(), SavedServersError>;

    /// Side: client.
    /// Takes `server` off the player's Multiplayer list: the first one shown with exactly this name and address, as
    /// `saved_servers` gave them. It is named rather than numbered so that a list that changed since it was read
    /// never loses another server. A Multiplayer list that is open drops it at once.
    ///
    /// Needs `[native] saved_servers = true` in the calling mod's own manifest. The player is not asked.
    ///
    /// Refused, with nothing removed, with `NotPermitted`, `NotFound`, `Busy` (the player is editing, deleting or
    /// dragging a saved server) or `File`.
    #[access(ClientSetup)]
    fn remove_saved_server(&mut self, server: &SavedServer) -> Result<(), SavedServersError>;
}
