//! The `item_stacked_on_other` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// NeoForge's `ItemStackedOnOtherEvent` and vanilla's `Item.overrideStackedOnOther` / `Item.overrideOtherStackedOnMe`. Runs inside a pickup click in vanilla order: first global `Hooks::item_stacked_on_other` (`StackedOnOtherDirection::Event`), then the carried item's `ItemPart::item_stacked_on_other` (`CarriedOnOther`), then vanilla's carried-bundle check, then the clicked item's `ItemPart::item_stacked_on_other` (`OtherStackedOnMe`), then vanilla's clicked-bundle check. Answer from the arguments and `context` alone, and fast: `context` holds the side, the registries and the settings of the resource generation, and a `/reload` builds the next one.
    #[hook(
        side = "both",
        contract = "cancel",
        out = "canceled",
        part = "item",
        context = "loop",
        neoforge = "ItemStackedOnOtherEvent",
        cancellable = true,
        version = 3,
        target = "horizon_client_lib::menu::native_item_stacked_on_other"
    )]
    fn item_stacked_on_other();
}
