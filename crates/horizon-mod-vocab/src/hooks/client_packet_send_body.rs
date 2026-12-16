//! The `client_packet_send_body` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The bytes of a play packet the window's game is about to send to the server, right
    /// after `client_packet_send` heard the same packet: `packet` is the same read-only
    /// view and `body` its bytes after the packet id, in the wire format of the protocol
    /// version the client speaks. Every packet `client_packet_send` hears is offered,
    /// unless a mod cancelled it there, in the order the game sends them. `body` is the
    /// game's encoding of the packet it sends. Read-only: the packet is sent as it was, and
    /// a change to `body` is not sent. Client-side, on any server, single player's own
    /// included. Heard only when a mod listens to it.
    #[notes = r#"## Client packet send bodies

`Hooks::client_packet_send_body` receives `&dyn ClientHost` and a
`ClientPacketSendBodyEvent` with the same `packet` view `client_packet_send` gets and `body`, its
bytes after the packet id, in the wire format of the protocol version the client speaks. It is
heard right after `client_packet_send` for the same packet, and only when a mod listens to it:
each packet then costs one encode and one copy of its body, so listen only when you need the
bytes, as a replay recorder writing `.mcpr` files does. A packet `client_packet_send` cancelled is
not offered, and neither is one that hook never hears (keep-alives the network thread sends
itself, the configuration phase, the connection's phase-dependent answers).

The hook is a listener: the packet is sent as it was, and changing `body` changes nothing. To
drop or replace what goes to the server, use `client_packet_send` (its `Flow::Cancel` drops the
packet) or `horizon_protocol`'s own sending paths."#]
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (NeoForge has no raw play-packet send event)",
        cancellable = false
    )]
    fn client_packet_send_body();
}
