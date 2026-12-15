//! The `can_eat_with_player` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// `Player.canEat` for `player` and `stack`, from `Consumable.canConsume`
    /// when eating starts and block interaction eligibility for cake and candle
    /// cake. The additive sibling of `can_eat` (which is unchanged): `can_eat`
    /// is asked first, and this hook then sees its answer (or vanilla's) as
    /// `vanilla_can_eat` and may replace it. `player` is the eating player on
    /// both sides (the logged-in local player on a client; the acting guest,
    /// fake player, or integrated server player on a server), so listeners can
    /// read the player's food level, abilities, or effects through `host`.
    /// For cake, `stack` is the held stack (`None` for an empty hand), and
    /// `can_always_eat` is false. Answer `Some(false)` to refuse the food,
    /// `Some(true)` to let a full player eat; `can_eat` left `None` keeps
    /// `vanilla_can_eat`. When no resident eating player or open lifecycle
    /// epoch exists (for example, before login completes or while
    /// opening/closing a world), this hook is skipped and the answer so far
    /// stands. Both sides (the client starts eating as the server does), so
    /// answer from `player`, `stack`, and read-only host state alone.
    #[hook(
        side = "both",
        contract = "replace",
        out = "can_eat",
        host = "read",
        neoforge = "none (vanilla Player.canEat; NeoForge adds no event or extension for it)"
    )]
    fn can_eat_with_player();
}
