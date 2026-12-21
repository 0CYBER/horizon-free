//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;

/// The client host's methods of the `title_request` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait TitleRequestClientHost {
    /// Side: client.
    /// Asks the title for what its main page's buttons do, for a mod that draws its own page there (it cancels
    /// `screen_render_pre` on the `title` screen and takes the clicks in the screen input hooks): `WorldList`
    /// (Singleplayer), `CreateWorld`, `ServerList` (Multiplayer), `Connect(address)`, `Options`, `Mods`, `Quit` or `MainPage`. The
    /// request is queued, and the title's next frame runs it through the same path as the button, so a world list,
    /// a create screen or the server list opens over the title as usual and their Cancel or Back comes back to
    /// the main page. Only on the title's main page with no world open, except `MainPage`, which goes from any
    /// title screen (the server list, a disconnect screen), and `Connect`, which also goes from the
    /// disconnected screen.
    ///
    /// `Connect` joins as Direct Connection's Join does and keeps the address as the last direct one. From the
    /// disconnected screen it is the reconnect route for a mod that read
    /// `ClientSession::client_last_disconnect`. Only the calling mod's own bundle's `[native] world_control`
    /// grants it (default off), even if another enabled mod
    /// declares it, and a caller that is unidentified is refused with `NotPermitted`. The other requests are what
    /// any player can click on the title and need no permission.
    ///
    /// Answers `Queued` (accepted: the title's next frame does it), `NotTitle`, `NotPermitted`, `InvalidRequest`
    /// (a `Connect` address Direct Connection would not join) or `Busy` (another request is queued for the next
    /// title frame, or a world entry is already waiting for its resources).
    #[access(ClientSetup)]
    fn request_title(&mut self, request: TitleRequest) -> NativeTitleResult;

    /// Side: client.
    /// Queues a built-in Options page from the title's main page for the next title frame.
    /// Use a page name from `options_page()`, such as `"main"`, `"controls"` or `"key_binds"`.
    /// An unknown page returns `InvalidRequest`. Another queued title request or a pending world
    /// entry returns `Busy`. Outside the title's main page this returns `NotTitle`.
    #[access(ClientSetup)]
    fn request_title_options_page(&mut self, page: String) -> NativeTitleResult;
}
