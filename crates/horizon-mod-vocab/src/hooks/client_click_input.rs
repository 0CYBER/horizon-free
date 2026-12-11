//! The `client_click_input` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The local player's attack/use input for one client tick, before the
    /// engine consumes it (`Minecraft.handleKeybinds`): `vanilla` carries the
    /// engine's current values — the delays (`miss_time`, `right_click_delay`,
    /// `use_delay`), the clicks queued this tick (`attack_clicks`, `use_clicks`)
    /// and the held buttons (`attack_down`, `use_down`).
    ///
    /// `held_repeat = false` is the queued-click phase: `attack_clicks` and
    /// `use_clicks` (clamped to the queue bounds) are consumed there, and the
    /// held attack button (`attack_down`) is consumed there on the local
    /// path. `held_repeat = true` is the held-repeat phase later in the same
    /// client tick (the click counts are reported as 0): `use_down` and the
    /// delays are consumed there, and `attack_down` is consumed there on the
    /// connected-client path, where it drives the continued attack.
    /// `right_click_delay` and `use_delay` are kept synchronized: changing
    /// either one updates both (with `use_delay` taking precedence if both
    /// differ from `vanilla`). Return `Some` to replace the whole input or
    /// `None` to keep vanilla.
    #[hook(side = "client", contract = "replace", out = "input")]
    fn client_click_input(held_repeat: bool, vanilla: ClickInput, input: &mut Option<ClickInput>);
}
