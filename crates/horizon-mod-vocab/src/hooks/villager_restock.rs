//! The `villager_restock` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A villager at its job site is about to restock (`Villager.restock`): its offers' uses go to
    /// 0 and their demand follows the uses. Return `Flow::Cancel` and none of that happens and the
    /// restock isn't counted, so the villager asks again the next time it works. `restocks_today`
    /// is how many it has had since the day's count began, 0 or 1 in vanilla.
    ///
    /// The catch-up of a new day (`Villager.catchUpDemand`) comes before and isn't asked: when a
    /// new day begins, or half a day after the last restock, a villager that missed a restock gets
    /// its uses back whatever this hook answered. Server-side.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        cancellable = true,
        neoforge = "none (mods mixin into Villager.restock)",
        fabric = "none (mods mixin into Villager.restock)",
        paper = "VillagerReplenishTradeEvent"
    )]
    fn villager_restock();
}
