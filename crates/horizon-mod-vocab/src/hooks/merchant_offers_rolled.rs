//! The `merchant_offers_rolled` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A villager or wandering trader got new offers (`AbstractVillager.updateTrades`): on the
    /// first use of its offers, and each time a trade raises a villager's level. The first use is
    /// a player opening it, a villager showing its wares or restocking, or a mod's
    /// `merchant.add_offer`. `offers` holds only the new ones, before any player sees or buys
    /// them; change, add or remove them and `merchant` gets what is left. An offer of air is left
    /// out. With one that no stack can be (an item that doesn't exist, more than its largest
    /// stack) the whole list is refused and the game's own offers stay, whichever mod added it. The
    /// list is empty when the trader's trade set gave nothing, as
    /// for a villager without a profession, and offers can still be added.
    ///
    /// `level` is the villager level they were rolled for, 1 for a wandering trader. Change
    /// `offers` here, not `merchant`'s own list: this batch joins it after the hook. Giving the
    /// villager another profession drops the batch, and the next use rolls again. A villager
    /// that forgets its offers with its profession is told again when it rolls new ones, and one
    /// loaded with its offers isn't. Not told for offers a mod or a command gives a merchant, nor
    /// for a villager that turns into a zombie villager before it ever had offers.
    ///
    /// At a level-up the trade that raised it is done, and `merchant.trading_player` is `None` for
    /// the length of the call. Nothing more is sold until the hook returns, so while a mod listens a
    /// shift-click stops at that trade. Server-side.
    #[notes = r##"## New offers and restocks

`merchant_offers_rolled` hears a villager's or wandering trader's new offers before a player does,
once per level, so a mod can add or swap one without looking at every trader each tick:

```rust
fn merchant_offers_rolled(
    &self,
    _host: &mut dyn ServerHost,
    event: &mut MerchantOffersRolledEvent<'_>,
) {
    for offer in event.offers.iter_mut() {
        offer.max_uses *= 2;
    }
}
```

`event.level` is 1 for a wandering trader.

`villager_restock` is asked before a villager at its job site makes its offers usable again.
Return `Flow::Cancel` and its offers, their demand and its count of the day's restocks stay as they
are, and it asks again the next time it works. Vanilla allows two restocks a day, and
`restocks_today` is how many it has had. The catch-up isn't asked: when a new day begins, or half a
day after the last restock, vanilla resets the uses if the villager missed a restock. To take an
offer away for good, remove it with the merchant's own methods: uses a mod set are reset by the
catch-up too."##]
    #[hook(
        side = "server",
        contract = "collect",
        out = "offers",
        cancellable = false,
        neoforge = "none (mods mixin into AbstractVillager.updateTrades)",
        fabric = "none (mods mixin into AbstractVillager.updateTrades)",
        paper = "VillagerAcquireTradeEvent"
    )]
    fn merchant_offers_rolled();
}
