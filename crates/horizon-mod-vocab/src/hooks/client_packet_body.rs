//! The `client_packet_body` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The bytes of a play packet from the server, right after `client_packet` heard the
    /// same packet: `packet` is the same read-only view and `body` its bytes after the
    /// packet id, in the wire format of the protocol version the client speaks.
    /// `#[listener(packets = ["ping", "minecraft:player_position"])]` selects packet
    /// type ids. By default the listener hears every packet `client_packet` hears,
    /// including chunk and forget packets, in the order the server sent them.
    /// `body` is the game's re-encoding of the decoded
    /// packet: equal in meaning to what the server wrote, not always byte for byte (a
    /// boolean sent as 2 reads back as 1). Read-only: the game handles the packet as it
    /// would without the mod, and a change to `body` is not handled. Client-side, on any
    /// server, single player's own included. Heard only when a mod listens to it.
    #[notes = r#"## Client packet bodies

`Hooks::client_packet_body` receives `&mut dyn ClientHost` and a `ClientPacketBodyEvent` with the
same `packet` view `client_packet` gets and `body`, its bytes after the packet id, in the wire
format of the protocol version the client speaks. It runs right after `client_packet` for the same
packet. Both hooks skip packets the connection handles itself.

A native or wasm mod can select packet type ids with `#[listener(packets = "ping")]` or
`#[listener(packets = ["minecraft:ping", "player_position"])]`. A bare name uses the
`minecraft` namespace. An empty list selects nothing. Omitting `packets` selects every packet.
Each listener receives only its selection, in the original order. The game encodes a body
once when at least one listener needs it. Selection leaves `client_packet` independent.

The bytes are the game's re-encoding of the decoded packet, not the server's original buffer:
equal in meaning, not always byte for byte (a boolean sent as 2 reads back as 1). The hook is a
listener: the game handles the packet as it was, and changing `body` changes nothing. A mod that
must stop what the client sends listens to `client_packet_send`, whose `Flow::Cancel` drops it."#]
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (NeoForge has no raw play-packet receive event)",
        cancellable = false
    )]
    fn client_packet_body();
}
