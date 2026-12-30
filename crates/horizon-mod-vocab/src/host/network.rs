//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The server host's methods of the `network` area, implemented by the game and reached through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait NetworkServerHost {
    /// Side: server.
    /// The body of a `ClientboundSetPlayerTeamPacket` for `team`, ready for
    /// `player_send_packet` with the packet name `minecraft:set_player_team`: a mod that shows
    /// one viewer a team colour (a glow outline only teammates see) builds it here instead of
    /// encoding the packet's text components and layout itself. Nothing is sent and nothing on the
    /// server changes. Refuses with `TeamPacketError`: `Client`, `InvalidName` (a name or entry over
    /// 32 767 characters) and `InvalidText` (a text the boundary refuses).
    #[access(WorldOnly)]
    fn team_packet_body(&mut self, team: TeamPacketSpec) -> Result<Vec<u8>, TeamPacketError>;
    /// Side: server.
    /// Sends `packet` to that player's client as it is (`ServerPlayer.connection.send`), as a
    /// Paper plugin sends a packet through ProtocolLib or PacketEvents: a team, an objective, a
    /// score, a Tab-list entry the server doesn't keep. Only that player gets it, at once, or
    /// after the hook for the acting player. Nothing on the server changes, so the game may
    /// later send its own state over it. Errors: `NotConnected` for a stale, offline or fake
    /// player and on a client, `UnknownPacket` for a name that is not a clientbound play
    /// packet, `InvalidBody` for a body that does not decode whole (or a custom payload on an
    /// engine `horizon:` channel), and `PayloadTooLarge` for a custom payload past
    /// `ClientboundCustomPayloadPacket.MAX_PAYLOAD_SIZE`. A packet the client reads but
    /// cannot apply is the mod's to get right.
    #[access(WorldOnly)]
    fn player_send_packet(
        &mut self,
        player: PlayerRef,
        packet: ClientboundPlayPacket,
    ) -> Result<(), SendPacketError>;
    /// Side: server.
    /// Sends `packets` to that player's client in order, validating the whole list before
    /// anything is sent: if any packet is refused, none is sent. Only presentation packets
    /// are allowed: entities, sounds, particles, text and titles, Tab-list, teams,
    /// objectives and scores, boss bars, time, maps, waypoints, and block updates/events.
    /// Disconnect, keep-alive, respawn, start-configuration, bundle-delimiter and
    /// custom-payload packets, and any other unlisted packet, are refused as
    /// `Packet { error: UnknownPacket }`. When `bundle` is true, a list of two or more
    /// packets is wrapped in bundle delimiters (empty and single lists need none), and a
    /// list over 4096 packets is refused as `BundleTooLong` before per-packet validation.
    /// There is no same-frame delivery promise; how the client handles the delimiters is the
    /// client's. Nothing on the server changes. `NotConnected` for a stale, offline or fake
    /// player and on a client.
    #[access(WorldOnly)]
    fn player_send_packets(
        &mut self,
        player: PlayerRef,
        packets: Vec<ClientboundPlayPacket>,
        bundle: bool,
    ) -> Result<(), SendPacketsError>;
}
/// The client host's methods of the `network` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait NetworkClientHost {
    /// Side: client.
    /// Opens the chat screen with `text` typed in for the player to finish and
    /// send, as T and / open it; nothing is sent. Returns an error with no
    /// player in a world or while another screen is open.
    #[access(WorldOnly)]
    fn open_chat(&mut self, text: &str) -> Result<(), String>;
    /// Side: client.
    /// Scrolls the chat to `lines` wrapped lines above the newest, as the wheel does: more
    /// than the chat holds stops at its oldest page, and 0 is the bottom. It stays until
    /// the chat screen closes or something else scrolls.
    #[access(WorldOnly)]
    fn set_chat_scroll(&mut self, lines: u32) -> Result<(), ChatViewError>;
    /// Side: client.
    /// Lays the chat out as the open chat screen does, full height and unfaded, while the
    /// player keeps playing, for as long as `peek` stays on. Off to start with. Each mod
    /// has its own switch and the chat is peeked while any is on; a disabled mod's doesn't
    /// count, and leaving the world turns them all off. Turning the last one off returns
    /// the chat to the bottom.
    #[access(WorldOnly)]
    fn set_chat_peek(&mut self, peek: bool) -> Result<(), ChatViewError>;
    /// Side: client.
    /// Adds `line` to this client's chat HUD and history (vanilla's
    /// `ChatComponent.addClientSystemMessage`): it shows here only, so
    /// nothing is sent to the server. The Chat option's server-message filter
    /// doesn't hide it (`GuiMessageSource.SYSTEM_CLIENT`), and
    /// `client_chat_received` is not told: vanilla fires that event from
    /// `ChatListener` for lines the server sent, not for lines the client adds
    /// itself. Returns an error if the text exceeds the boundary's size or
    /// nesting limits; rejected text is not added.
    #[access(WorldOnly)]
    fn chat_line(&mut self, line: Text) -> Result<(), TextFormError>;
    /// Side: client.
    /// Adds `line` to this client's chat HUD and history under `tag`, scoped to
    /// the calling mod. If this mod already has a line under `tag` in chat, its
    /// text is replaced in place (keeping its position, refreshing its fade tick,
    /// and rewrapping). Otherwise it is added as `chat_line` adds it. Outside a
    /// mod call it falls back to `chat_line`. Returns an error if the text
    /// exceeds the boundary's size or nesting limits; rejected text is not added
    /// or applied.
    #[access(WorldOnly)]
    fn chat_line_tagged(&mut self, tag: &str, line: Text) -> Result<(), TextFormError>;
    /// Side: client.
    /// Removes the calling mod's lines under `tag` from the HUD and its scrollback,
    /// returning the number removed (0 if none or outside a mod call). Lines added
    /// with `chat_line` and other mods' lines are never removed. Replacement and
    /// removal do not erase earlier receipts from logs or control events.
    #[access(WorldOnly)]
    fn chat_remove_tagged(&mut self, tag: &str) -> usize;
    /// Side: client.
    /// Clears this client's chat HUD (vanilla's `ChatComponent.clearMessages`),
    /// every mod's lines included. `clear_sent` also clears the list of sent
    /// messages the up arrow walks; commands stay in it. Nothing is sent to
    /// the server, and `client_chat_clear` is not asked.
    #[access(WorldOnly)]
    fn clear_chat(&mut self, clear_sent: bool);
    /// Side: client.
    /// Asks `client_chat_display` about every retained message again, before the chat is next
    /// drawn: call it when what the mod hides or restyles changes. Nothing is sent.
    #[access(WorldOnly)]
    fn refresh_chat_display(&mut self);
    /// Side: client.
    /// A mod's chat line or command (`/` first), sent as `send_chat` sends
    /// it (ClientPacketListener.sendChat / sendCommand), to any server: no
    /// chat history, and no client chat event (vanilla's `ClientChatEvent`
    /// comes only from ChatScreen). An error when the player isn't in a
    /// server's play state or the Chat option blocks the message. API
    /// 404.
    #[access(WorldOnly)]
    fn send_chat(&mut self, message: &str) -> Result<(), String>;
    /// Side: client.
    /// Submits a vanilla play packet to any server, including unrelated plugin
    /// payloads. The body is validated once and outgoing credit is reserved before
    /// acceptance. Publication waits for the current root transaction to commit;
    /// rollback, disconnect, or a protocol incarnation change cancels it.
    /// Registered and engine-reserved channels are refused: use their payload or
    /// service API. Unrelated plugin bodies retain vanilla's discard-codec limit.
    /// No effects are applied locally. Sequence numbers, signatures, and client
    /// state required by a packet remain the mod's responsibility. API 409.
    #[access(WorldOnly)]
    fn send_packet(&mut self, packet: ServerboundPlayPacket) -> Result<(), SendPacketError>;
    /// Side: client.
    /// Leaves the server or the single-player world (NeoForge's
    /// `IClientCommonPacketListenerExtension.disconnect(Component)`), at the end of this frame,
    /// not inside the calling hook. With a reason, the disconnect screen shows it (a
    /// single-player world is saved first); with none, it leaves as the pause menu's Disconnect
    /// does. The request belongs to the world it was made in: one made while that world closes
    /// is dropped, never carried into the next. A second call in the same frame replaces the
    /// reason. The retained reason renders in the active language at draw and narration time;
    /// literal text stays unchanged. `DisconnectError::Unavailable` when no server or world is joined.
    #[access(WorldOnly)]
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn disconnect(&mut self, reason: Option<Text>) -> Result<(), DisconnectError>;
    /// Side: client.
    /// Opens a UDP datagram socket bound to an ephemeral local port, for a voice-chat style
    /// transport beside the game connection. Needs the calling mod's own `[native] udp_socket`
    /// declaration; another mod's declaration does not count. The returned handle sends
    /// datagrams of at most `MAX_UDP_DATAGRAM` bytes to a `host:port` destination and polls
    /// waiting datagrams with their source addresses without blocking, at most
    /// `MAX_UDP_POLL` per call. At most `MAX_UDP_SOCKETS_PER_MOD` sockets per mod. Sockets
    /// close when the mod unloads, when the client disconnects, and when the last handle is
    /// dropped. Refused with `UdpRefusal` without the declaration, at the socket limit, when
    /// the bind fails, or outside a calling mod.
    #[access(ClientSetup)]
    fn open_udp_socket(&self) -> Result<std::sync::Arc<dyn UdpDatagramSocket>, UdpRefusal>;
    /// Side: client.
    /// Asks the server at `address` for its status, as the Multiplayer screen does for its rows
    /// (`ServerStatusPinger`), and returns at once: read the answer later with
    /// [`Self::server_ping`]. Works on the title screen too.
    ///
    /// Only a server in the player's own list, by the address the list has, or the one they are
    /// on, by `ClientSession::client_server`'s address; not a friend's world. A server is asked
    /// at most once every `SERVER_PING_SECONDS` and `MAX_SERVER_PINGS` at once, all mods
    /// together. Refused with `ServerPingRefusal` and nothing sent otherwise. The server sees
    /// the player's IP address, as it does when the Multiplayer screen opens.
    #[access(ClientSetup)]
    fn ping_server(&mut self, address: &str) -> Result<(), ServerPingRefusal>;
    /// Side: client.
    /// How the last [`Self::ping_server`] of `address` stands, `None` before the first. An
    /// answer stays until the server is asked again, whichever mod asked.
    #[access(ClientSetup)]
    fn server_ping(&self, address: &str) -> Option<ServerPing>;
}
