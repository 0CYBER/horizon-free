//! The `serverbound_packet_body` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0600

pub trait Hooks {
    /// A play packet a player's client sent, heard right after `serverbound_packet` for the same
    /// packet and only when a mod listens to this hook, with its bytes: `player` is the sender's
    /// UUID, `packet` the same read-only `ClientPacket` view `serverbound_packet` gets (the protocol type id, and for a custom payload its channel and bytes) and `body` its bytes after the id, as the server
    /// re-encodes the decoded packet (equal in meaning to what the client wrote, not always byte for byte: a boolean sent as 2 reads back as 1), in the wire format of the protocol version the server speaks. Edit `body` and
    /// the server handles the changed packet under the same id; a body that does not decode as that
    /// packet type drops it, as a cancel does. Set `canceled` and the packet is dropped. A packet
    /// `serverbound_packet` cancelled is not offered. Server-side, for every player of the world
    /// (`host.players().acting_player()` says who).
    #[notes = r#"## Serverbound packet bodies

`Hooks::serverbound_packet_body` receives `&mut dyn ServerHost` and a `ServerboundPacketBodyEvent` with the
sender's `player` (UUID), the same `packet` view `serverbound_packet` gets and `body`, the packet's bytes after its id. Return `Flow::Cancel` to
drop the packet before the server handles it, or edit `body` in place to have the server handle a changed packet
(same id; a body that does not decode drops it). It is the rewrite half of what ProtocolLib and PacketEvents give
a Paper plugin; `serverbound_packet` stays the read-only view. It is heard for the packets `serverbound_packet`
lets through, in the same tick, and each packet costs one copy of its body, so listen only when you need to."#]
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (NeoForge has no raw play-packet receive event)",
        paper = "none (Paper has no public packet API; ProtocolLib and PacketEvents are plugins)",
        cancellable = false
    )]
    fn serverbound_packet_body();
}
