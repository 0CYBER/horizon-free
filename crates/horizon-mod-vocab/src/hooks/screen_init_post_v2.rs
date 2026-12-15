//! The `screen_init_post_v2` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A screen was observed opening or changing rectangle, at most once per frame
    /// (`ScreenEvent.Init.Post`).
    ///
    /// `children` lists the screen's own built controls in registration order.
    /// On the title screen (`id == "title"`), this follows `TitleScreen.init`:
    /// Singleplayer, Multiplayer, Minecraft Realms, installed title buttons, Friends, Language,
    /// Accessibility Settings, Options..., Quit Game, and the bottom notice
    /// (`not-affiliated-with-mojang-or-microsoft`). On the pause screen
    /// (`id == "paused"`), this follows `PauseScreen.init`'s button order.
    /// Removing a child from `children` keeps that control undrawn and
    /// unclickable until the screen initializes again (mode change, screen
    /// reopen, or resize rebuild).
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "ScreenEvent.Init.Post",
        cancellable = false,
        version = 2
    )]
    fn screen_init_post_v2();
}
