//! The `armor_stand_manipulated` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A player's click moved items between their hand and an armor stand
    /// (`ArmorStand.swapItem`, done): what `armor_stand_manipulate` let through.
    /// `stand_id` is the stand's `Entity.getId`, `slot` the stand's slot (`mainhand`,
    /// `offhand`, `feet`, `legs`, `chest` or `head`) and `hand` the player's (`main_hand` or
    /// `off_hand`). `placed` went onto the stand (one item of the stack in hand) and `taken` came
    /// off it into the hand; None where nothing moved that way. A player with infinite materials
    /// puts a copy on an empty slot and keeps their stack. The player's state is swapped in;
    /// `player` is the UUID the helpers take. Server-side, for the players who joined the server;
    /// the host's own player in single player or a LAN world isn't told, as `armor_stand_manipulate` isn't.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (NeoForge has no armor stand event)",
        paper = "PlayerArmorStandManipulateEvent"
    )]
    fn armor_stand_manipulated();
}
