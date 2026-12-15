//! The `client_player_destroyed_block` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The local player's predicted break removed the block `state` from `pos` on this
    /// client: the `Block.destroy(level, pos, state)` call
    /// `MultiPlayerGameMode.destroyBlock` makes right after the predicted removal changed
    /// the block, with `state` read before the removal (vanilla's `oldState`) and
    /// `block_entity` always none. Listeners may perform local effects (particles, sounds);
    /// there are no authoritative writes. This is the client counterpart of the server-side
    /// `player_destroyed_block` hook, whose `state` semantics differ (read after
    /// `playerWillDestroy` and `break_block`, with the block entity's saved data). Not heard
    /// for another player's break, nor when the break is refused before prediction
    /// (adventure without `can_break`, spectator, creative-restricted item, outside the
    /// world border, a debug stick, a game-master block the player cannot use, or mining
    /// vetoed by `client_mining_predict`). On a LAN host's own window no client prediction
    /// runs, so only the server hook is heard there; a remote guest and an integrated
    /// single-player window hear this hook on their breaking client.
    #[notes = r#"## Client player destroyed block

- **`client_player_destroyed_block(host, event)`**: the local player's predicted break has removed the block on this client. It fires at the `Block.destroy` call that vanilla's `MultiPlayerGameMode.destroyBlock` makes right after the predicted removal changed the block. `event.pos` and `event.state` are where it stood and what the removal took out (read just before the removal, vanilla's `oldState`), and `event.block_entity` is always none: the client prediction carries no saved block entity data, unlike the server-side `player_destroyed_block` hook, whose `state` is read after `playerWillDestroy` and `break_block`. Listeners may play local effects (particles, sounds) through the `ClientHost`; there are no authoritative writes. Another player's break is not heard, nor is a break refused before prediction (adventure without `can_break`, spectator, creative-restricted item, outside the world border, a debug stick, a game-master block the player cannot use, or mining vetoed by `client_mining_predict`). On a LAN host's own window no client prediction runs, so only the server hook is heard there; a remote guest and an integrated single-player window hear this hook on their breaking client. There is no NeoForge event for this moment: the name and contract are this fork's."#]
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (NeoForge has no event for Block.destroy; BreakEvent fires before the removal)"
    )]
    fn client_player_destroyed_block();
}
