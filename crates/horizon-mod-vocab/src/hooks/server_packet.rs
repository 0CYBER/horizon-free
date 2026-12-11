//! The `server_packet` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A play packet the server is about to send a player's client, already
    /// encoded, before it reaches the connection (`Connection.send` on the
    /// player's `ServerGamePacketListenerImpl`), for the packet ids the mod
    /// named with `watch_outgoing_packets` by any mod (none by default), in the order sent.
    /// `player` is the receiver's UUID, `packet_id` the packet's protocol id and
    /// `packet` its type (`minecraft:set_player_team`, `minecraft:custom_payload`;
    /// a custom payload also exposes its channel and bytes).
    /// `from_mod` is true when a hook of any mod was running on the sending thread when the packet was
    /// sent (a send the mod made, or one the game made for it, like a scoreboard change): a mod that
    /// rewrites a kind of packet skips its own to avoid answering itself. Shared packets (entity
    /// tracking) are never marked; only packets sent to one player are. `body` holds the bytes
    /// after the id, in the wire format of the protocol version the server speaks:
    /// change them and the client is sent the changed packet under the same id,
    /// leave them and it is sent as it was. Set `canceled` and the client never
    /// gets the packet. Server-side, for every player of the world
    /// (`host.players().acting_player()` says who).
    #[notes = r#"## Outgoing server packets

`Hooks::server_packet` receives `&mut dyn ServerHost` and a `ServerPacketEvent` with the receiver's
`player` (UUID), the `packet_id` and `packet` type, and `body`, the packet's bytes after its id.
Return `Flow::Cancel` to drop the packet, or edit `body` in place to send a changed packet (same id).
This is the point ProtocolLib and PacketEvents give a Paper plugin as a packet send event: a plugin
that puts its own scoreboard team, latency or display-name packets back when another sender changes
them, or one that hides an entity's data from some players.

A mod names the packet ids it wants with `ServerHost::watch_outgoing_packets(&ids, true)` and stops
with `false`; the hook hears only ids some mod watches (the watch is server-wide: every mod that
listens to `server_packet` hears the ids any mod watches, so check `packet_id` for yours). A packet of any other id is sent at once, exactly as without
a mod, and a server where nothing is watched pays one flag read per packet. The first watched packet
a player is sent starts holding that player's packets: it and every packet sent to that player after it
in the same tick wait, so nothing overtakes it, and are ruled on, in order, just before the tick hands
packets to the connections. A player is delayed only in a tick in which a watched packet was sent to
them, by at most the rest of that tick. A packet a mod sends to a player while it rules on that
player's packets is not offered to `server_packet`. Not offered: the packets the connection's network
thread sends itself (keep-alives, disconnects, the configuration phase, login) and the disconnect a
kick sends; they leave as they are. Each held packet is copied once into `body`, so watch only the
ids you need."#]
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (NeoForge has no raw play-packet send event)",
        paper = "none (Paper has no public packet API; ProtocolLib and PacketEvents are plugins)",
        cancellable = false
    )]
    fn server_packet();
}
