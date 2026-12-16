//! The `can_eat_v2` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// `Player.canEat` for `stack`, from `Consumable.canConsume` when eating
    /// starts and block interaction eligibility for cake and candle cake.
    /// For food items, `stack` is the eaten food stack; for cake and candle cake
    /// bites, `stack` is `None` (even when holding an item) and `can_always_eat`
    /// is false. `vanilla_can_eat` is vanilla's answer (creative, `can_always_eat`,
    /// or hungry). Answer `Some(false)` to refuse the food, `Some(true)` to let a
    /// full player eat. If no listener answers, the legacy `can_eat` listeners
    /// see the held stack before falling back to vanilla. Both sides
    /// (the client starts eating as the server does), so answer from the stack and
    /// the player alone. Handle `None` for cake bites without consulting the held item.
    #[hook(
        side = "both",
        contract = "replace",
        out = "can_eat",
        host = "read",
        version = 2,
        neoforge = "none (vanilla Player.canEat; NeoForge adds no event or extension for it)"
    )]
    fn can_eat_v2();
}
