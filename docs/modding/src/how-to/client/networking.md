# Client networking

Call `host.disconnect(reason)` through `ClientHost` to leave the joined server or world at the end of the frame, outside hooks. Pass `Some(Text)` to show a disconnect reason or `None` for the normal leave flow. The disconnect screen renders the reason in the player's language, like other translatable text: a translatable component shows its translated text and a plain-text reason is unchanged. The call returns `Result<(), DisconnectError>`: `Unavailable` means no world is joined, it is closing, or a save is pending, and `Text` reports an invalid reason (a malformed or too-deep component is refused by that name and nothing changes). A pending request belongs to its current world epoch and cannot leave a later world. Server code continues to use the separate player disconnect operation.

## Before joining a server

`client_connect_pre` runs once before the client attempts a multiplayer connection.
It covers saved servers, Direct Connection, LAN games, quick play, retries and
server transfers. A server-list ping or a single-player memory connection skips it.
You can cancel a join even if the address would fail to resolve.

```rust,ignore
fn client_connect_pre(
    &self,
    _host: &dyn ClientHost,
    event: &mut ClientConnectPreEvent<'_>,
) -> Flow {
    if event.name == Some("Retired test server") && event.address == "localhost:25570" {
        return Flow::Cancel;
    }
    Flow::Continue
}
```

Each listener receives the original address with friend-invite secrets redacted.
`name` is the display name of the selected saved row. It is absent for invites
and joins without a saved row. Only the cancellation decision affects the
connection. Cancelling leaves the current menu open. On transfer the previous
connection has ended, so the client leaves that server. Use
`client_connection_init` for initialization after successful configuration.

## Typed payloads

A typed payload sends a value of your own type on a registered channel. Its body is the value's
`PayloadCodec` encoding (vanilla's network encoding), with nothing around it, so a peer reads it
as an ordinary registered payload.

Derive `PayloadCodec` for the value, register it in `Hooks::register`, and keep the token the
registrar returns:

```rust,ignore
use mod_api::*;
use std::sync::OnceLock;

#[derive(PayloadCodec)]
struct Counter {
    counter: VarInt,
}

static REPLY: OnceLock<ToClient<Counter>> = OnceLock::new();

fn register(r: &mut dyn Registrar) {
    let mut payloads = r.payload_handlers();
    let mut view = payloads.registrar("1");
    // The server answers each counter with the next one.
    view.play_to_server_typed::<Counter>(PayloadId("example:count".into()), |value, cx| {
        let counter = value.counter.0.checked_add(1).ok_or("counter is too large")?;
        let next = Counter { counter: VarInt(counter) };
        REPLY.get().unwrap().reply(cx, &next).map(drop).map_err(|e| format!("{e:?}"))
    });
    let reply = view.play_to_client_typed::<Counter>(
        PayloadId("example:count_reply".into()),
        |value, _| Ok(log::info!("server counted {}", value.counter.0)),
    );
    let _ = REPLY.set(reply);
}
```

- **Registration.** `play_to_server_typed`, `play_to_client_typed` and `play_bidirectional_typed`,
  and their `configuration_*` and `common_*` forms, sit beside the raw methods on the same
  registrar and take its version, `optional()` and `executes_on(...)`. The handler receives the
  decoded value and the connection's `IPayloadContext`. A typed id has one declaration: the same
  id in another protocol refuses load.
- **Tokens.** Registration returns a `ToServer<T>` (client to server) or `ToClient<T>` (server to
  client), both for a bidirectional one. Keep it and send with it; it has a Wire form, so a wasm
  mod keeps it the same way. A token grants nothing on its own: each send checks it.
- **Sending and replying.** `ToServer::send(host, &value)` sends from the client
  (`ClientHost::send_payload_to_server`), `ToClient::send(host, player, &value)` from the server
  (`PlayerRef::send_payload`), and `reply(cx, &value)` on either answers on the connection a
  handler received on. They return the raw sends' results: `Queued` means accepted locally.
  Sending the wrong direction does not compile.
- **From a shared host.** Screen hooks are given `&dyn ClientHost`, which cannot call the
  `&mut` `send_payload_to_server`. `ClientHost::queue_payload_to_server(&self, id, bytes)`
  validates the bytes now and stages them in order; the game publishes them on a later client
  tick through the same root commit. Staged inside a transaction, it goes with that
  transaction: if the handler fails and rolls back, nothing is sent. `Queued` means staged, not delivered. A typed token's
  `ToServer::send` still needs `&mut dyn ClientHost`, so stage the raw bytes from a screen hook
  only for a declaration whose encoding you control.
- **Schema negotiation.** The derive gives the value type a schema fingerprint (field types in
  order, variant positions; not names), and it is part of the negotiated version. A peer whose
  type has another shape is refused at join when the payload is required; when both sides
  declared it `optional()`, it is absent and a send returns `UnsupportedPeer`.
- **Named errors.** `PayloadSendError::StaleToken` for a token the registrar did not hand out
  as it claims (forged, from another load, read as another type, or its mod off);
  `EncodeFailed` for a value the peer could not decode (a bound or the allocation budget),
  before anything is queued; `WrongProtocol` for a send in a phase the id is not declared in. A
  received body that is not one value of the type closes the session, naming the mod, and the
  handler does not run. A handler that panics is disabled: its transaction rolls back, nothing it
  staged is sent, the session closes, and it is not called again.

## Negotiated connection type (`ConnectionType`)

Query whether a peer actually negotiated Horizon's `horizon:payloads` protocol rather than
inferring capabilities from the self-declared `minecraft:brand` string (`PlayerRef::client_brand`):

- **`PlayerRef::connection_type(host) -> Option<ConnectionType>`** (server): `Some(ConnectionType::Horizon)` only when `horizon:payloads` negotiation ran and matched, `Some(ConnectionType::Other)` when the peer did not negotiate, and `None` on a client, for a stale/offline player, or for a connectionless fake player. Available in `player_leaving`, but not in `player_logged_out` after removal from the online list; cleared while reconfiguring.
- **`ClientHost::server_connection_type() -> Option<ConnectionType>`** (client): `None` when disconnected or before configuration negotiation finishes; `Some(ConnectionType::Horizon)` or `Some(ConnectionType::Other)` once negotiation completes.
- **`IPayloadContext::connection_type() -> ConnectionType`** (both sides, main and network threads, configuration and play): the negotiated connection type for the receiving connection.

## Bundled clientbound play payloads (`PayloadBundle`)

Use `PayloadBundle` to queue multiple clientbound play payloads (typed via `push(&token, &value)`
or raw via `push_raw(id, bytes)`) and send them atomically inside one vanilla `BundleDelimiter`
pair so the client handles them in order without interleaving:

- **Single and group sends:** `send(host, player)`, `send_to_all(host)`, `send_in_level(host, level)`,
  `send_near(host, level, center, radius, exclude)`, `send_tracking_chunk(host, chunk)`, and
  `send_tracking_entity(host, entity)`. A `PayloadBundle` is reusable across targets and sends.
- **Direct raw host calls:** `PlayerRef::send_bundled_payloads(host, &entries)` and
  `ServerHost::players_send_bundled_payloads(&players, &entries)`.
- **Limits and atomicity:** If the target protocol would drop a packet, the whole bundle is refused with `DroppableInBundle`. Empty bundles are allowed and emit an empty vanilla bundle. Bundles
  with more than `PAYLOAD_BUNDLE_LIMIT` (4,096) entries fail with `PayloadSendError::BundleTooLarge`.
  Every entry's token, declaration, negotiation, direction, size, and framing checks run before any
  budget is reserved; a bundle is never sent in part, and aborting the root transaction publishes
  nothing.

## Raw play packets

On the client, `Hooks::client_packet` gives you a decoded play packet's type and any custom
payload. Use `Hooks::client_packet_body` when you also need the re-encoded bytes after the
packet id. A native or wasm mod that needs pings and player positions can select just those
bodies on its listener.

```rust,ignore
#[listener(packets = ["minecraft:ping", "player_position"])]
fn client_packet_body(&self, _: &mut dyn ClientHost, event: &mut ClientPacketBodyEvent<'_>) {
    // Read event.packet.id and event.body here.
}
```

A single string works too. Bare names use the `minecraft` namespace. An empty list selects
nothing. Omitting `packets` selects everything, as a replay recorder usually needs. Other
listeners keep their own selections and priorities, and `client_packet` still hears each
packet. Horizon skips the encode and copy when no body listener selects that type.

The wasm build stores the selection in the member's `horizon.client_packet_body` custom
section. Keep that section when repackaging a mod. Hosts that predate this option send
every packet body. A current host accepts up to 64 KiB of selection metadata per member.

On the server, `host.player_send_packet(player, ClientboundPlayPacket::new(id, body))` sends one clientbound play packet to one player as it is: `body` is the vanilla packet body, without the packet id, length prefix or compression framing. The body must decode whole as the named packet, or the call returns `Result<(), SendPacketError>` with `InvalidBody` and nothing is sent. `UnknownPacket` names a packet that is not clientbound play, `PayloadTooLarge` a custom payload past vanilla's limit, and `NotConnected` a stale, offline or fake player and any call from a client. Nothing on the server changes; a custom payload on a `horizon:` channel is refused. `host.player_send_packets(player, packets, bundle)` sends a list in order after validating the whole list, so a refused packet sends none of it; only presentation packets are allowed (entities, sounds, particles, text and titles, Tab-list, teams, objectives and scores, boss bars, time, maps, waypoints, block updates and events), and connection or gameplay transitions and custom payloads stay behind their existing APIs. With `bundle`, two or more packets go between bundle delimiters, up to vanilla's 4096-packet bundle limit; the delimiters carry no same-frame promise.

`Hooks::serverbound_packet` is the other direction on the server: a `ServerboundPacketEvent` with the sender's `player` (UUID) and the same read-only `ClientPacket` view `client_packet_send` gives a client mod, the packet's protocol type id and, for a custom payload, its channel and bytes. It is heard for each play packet a player's client sent, in order, before the server handles it (movement, digging, placing, the end of the client tick, pongs). Return `Flow::Cancel` and the packet is dropped as if it had never arrived; nothing is rewritten and no decoded field is exposed, so a mod reads state through the host and uses the id for what it counts or filters. The packet is held at the head of the player's queue while the mods rule on it, in the same tick, and the player's later packets wait behind it. With no listener nothing is held; with one, every packet of every player costs one view and one pause of that player's turn. Not heard: a custom payload on a channel a mod registered (it goes to its handler) and the acknowledgements read while a player is frozen in a handover.

`Hooks::serverbound_packet_body` is heard right after it, for the same packet, and only when a mod listens: a `ServerboundPacketBodyEvent` with the sender's `player` (UUID), the same `packet` view `serverbound_packet` gets and `body`, the packet's bytes after its id in the wire format of the version the server speaks. Return `Flow::Cancel` to drop the packet, or edit `body` and the server handles the changed packet under the same id (bytes that no longer decode as that packet drop it). A packet `serverbound_packet` cancelled never reaches it. A native listener can select packet type ids with `#[listener(packets = ["minecraft:sign_update"])]` (a single string or an array; a missing namespace means `minecraft`); without it the listener hears every packet, and only selected packets are copied and held for this hook. Selection does not change listener order, edits or cancellation, and `serverbound_packet` listeners still hear every packet.

`Hooks::server_packet` is the same moment for what the server sends: a `ServerPacketEvent` with the receiver's `player` (UUID), the `packet_id`, the `packet` view and `body`, the bytes after the id, for each play packet sent to a player, in order. `Flow::Cancel` drops the packet; editing `body` sends the changed packet under the same id. A mod names the ids it wants with `watch_outgoing_packets`; other packets are sent at once. The first watched packet a player is sent holds that player's packets until the end of the tick, so order is kept, and they are ruled on then. With nothing watched a packet costs one flag read. Not heard: the connection's own packets (keep-alives, the configuration phase, disconnects), packets a mod sends to the player while it rules, and outbound packets captured directly by the dedicated server's console-only virtual operator (`[virtual_operator]`).

## UDP beside the connection

`client.open_udp_socket()` opens a non-blocking UDP socket, for a voice chat or a tracker that talks
to a side channel of the server; the manifest declares `[native] udp_socket`. `poll()` gives the waiting
`UdpDatagram`s, each with its `source`, and
`send_to("203.0.113.7:24454", &bytes)` sends one. A host name in place of the IP address is looked up
again on every send and blocks the calling thread until the name server answers, so look it up once,
on a thread of a native mod's own, or send to the address the server gave the mod. Tests build the
datagram a mod would receive with `UdpDatagram::new`.

## A server's status

`client.ping_server(address)` asks a server for the status the Multiplayer screen shows: description,
players, version and ping. It returns at once and `client.server_ping(address)` reads the answer
later, on the title screen as well as in a world:

```rust
fn client_tick_post(&self, host: &mut dyn ClientHost, _: &mut ClientTickPostEvent) {
    match host.server_ping("play.example.org") {
        Some(ServerPing::Answered(status)) => self.show(status.players),
        Some(ServerPing::Failed(_)) => self.show_offline(),
        _ => {}
    }
    if self.minute_passed() {
        let _ = host.ping_server("play.example.org");
    }
}
```

Only servers in the player's own list, by the address it has there, and the one they are on can be
asked, each at most once every five seconds and eight at a time for all mods together; anything else
gives a `ServerPingRefusal` and sends nothing. No permission is needed. The numbers are what the
server says about itself.

## Confirm a player's account

A web service of your mod can check that a player owns their Minecraft account the way a server does, with
Mojang's `hasJoined`, without your mod ever holding the access token. Declare `session_join = true` in
`[native]`.

1. Your service sends the mod a fresh random nonce.
2. The mod calls `host.session_join(&nonce, token)`. The first time, the game asks the player, naming your mod.
3. `client_session_joined` answers `Joined { name, server_id }`, `Declined` or `Failed`. The mod sends `name`
   and the nonce to the service.
4. The service derives the server ID itself (never trusting the client's) and calls
   `GET https://sessionserver.mojang.com/session/minecraft/hasJoined?username=<name>&serverId=<server id>`.

The server ID is SHA-1 over `horizon-mod-session-join/v1`, a zero byte, your mod ID, a zero byte and the input,
printed as Minecraft prints a server hash (the digest as a signed big-endian number in hexadecimal):

```python
digest = hashlib.sha1(b"horizon-mod-session-join/v1\0" + mod_id + b"\0" + nonce).digest()
server_id = format(int.from_bytes(digest, "big", signed=True), "x")
```

A service that picks the server ID itself and expects it joined as is does not work with this call, on purpose:
a mod that could choose it could log in to a Minecraft server as the player.

The account has one join record: a server login or another of the account's joins replaces yours. Have your
service ask `hasJoined` as soon as the mod reports `Joined`, and start again if it says no. If the world closes or
your mod is turned off while a join is on its way, you hear nothing, although Mojang may have recorded it.

The call is refused offline, with no world open and after the player answered No (until the game closes). A mod
may send one join every 30 seconds, all mods together one every 10 (counted from when a join is sent, not from
the question), and one is pending at a time. It is native
only: a WebAssembly mod has no `[native]` section.
