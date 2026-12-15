//! The `player_air_right_click` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A guest's raw `UseItem` packet reached the server, before the server uses the item.
    /// Vanilla (and Horizon) clients send it only for a hand holding an item on this path, so a
    /// right click with an empty hand sends no `UseItem` and is not heard; a `UseItem` can also
    /// follow a `UseItemOn` for the same click, so it does not by itself mean nothing was targeted.
    /// `item` is the held item's id (`minecraft:air` only if a client sends `UseItem` holding
    /// nothing). `hand` is `mainhand` or `offhand`; `player` and `name` identify the guest, whose
    /// state is swapped in. A notice only: it cannot cancel the click. Mods that answer a held
    /// item's use still do it with `use_item` or `right_click_item`. Server-side.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (NeoForge's PlayerInteractEvent.RightClickEmpty is client-only; Bukkit's PlayerInteractEvent RIGHT_CLICK_AIR)"
    )]
    fn player_air_right_click(player: u128, name: &str, hand: &str, item: &str);
}
