//! Registered raw payload sends; compatibility and pressure are connection-owned.
#![allow(unused_variables)]
use crate::*;

/// Player-targeted payload reads, exposed naturally through [`PlayerRef::connection_type`].
#[horizon_mod_api_macros::host_area]
pub trait PayloadsBackend {
    /// Side: server.
    /// The negotiated connection type for this player's live connection: `Some(Horizon)` only
    /// when `horizon:payloads` negotiation actually ran and matched, `Some(Other)` for a peer
    /// that did not negotiate, and `None` on a client, for a stale/offline player, or for a
    /// connectionless fake player. Never inferred from `minecraft:brand`.
    #[access(WorldOnly)]
    fn player_connection_type(&self, player: PlayerRef) -> Option<ConnectionType>;
}

/// Player-targeted sends, exposed naturally through [`PlayerRef::send_payload`] and
/// [`PlayerRef::send_bundled_payloads`].
#[horizon_mod_api_macros::host_area]
pub trait PayloadsBackendMut {
    /// Side: server.
    /// Queue exact application bytes for this live player's connection. The channel
    /// must be declared locally and negotiated for the current phase and direction.
    /// Publication waits for root commit; abort publishes nothing. Queued is not a
    /// delivery acknowledgement. No generic registered-body or per-tick count cap applies.
    #[access(WorldOnly)]
    fn player_send_payload(
        &mut self,
        player: PlayerRef,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError>;
    /// Side: server.
    /// Queue a bundle of clientbound play payloads for this live player's connection in one
    /// atomic vanilla bundle (`BundleDelimiter` ... `BundleDelimiter`). Every entry is validated
    /// before any budget is reserved; a bundle is never sent in part. Publication waits for root
    /// commit; abort publishes nothing.
    #[access(WorldOnly)]
    fn player_send_bundled_payloads(
        &mut self,
        player: PlayerRef,
        payloads: &[(PayloadId, PayloadBytes)],
    ) -> Result<PayloadAccepted, PayloadSendError>;
}

/// Server group payload sends, used by [`ToClient`] and [`PayloadBundle`]'s group-send helpers
/// and available directly for raw payloads.
#[horizon_mod_api_macros::host_area]
pub trait PayloadsServerHost {
    /// Side: server.
    /// Queue exact application bytes to every live player in `players` in one host call,
    /// returning each player's send outcome in the same order. Publication waits for root
    /// commit; abort publishes nothing.
    #[access(WorldOnly)]
    fn send_payload_to_players(
        &mut self,
        players: &[PlayerRef],
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Vec<Result<PayloadAccepted, PayloadSendError>>;
    /// Side: server.
    /// Queue a bundle of clientbound play payloads to every live player in `players` in one host
    /// call, returning each player's send outcome in the same order. Each player receives either
    /// the whole bundle atomically or nothing. Publication waits for root commit; abort publishes
    /// nothing.
    #[access(WorldOnly)]
    fn players_send_bundled_payloads(
        &mut self,
        players: &[PlayerRef],
        payloads: &[(PayloadId, PayloadBytes)],
    ) -> Vec<Result<PayloadAccepted, PayloadSendError>>;
}

/// Client connection sends, available during configuration as well as play.
#[horizon_mod_api_macros::host_area]
pub trait PayloadsClientHost {
    /// Side: client.
    /// Queue exact application bytes to the connected server, using the frozen
    /// declaration for its current protocol. Optional absent channels return
    /// UnsupportedPeer. Frame refusal and Backpressure write no application bytes.
    /// The root transaction owns publication and cancellation on both native and wasm.
    #[access(ClientSetup)]
    fn send_payload_to_server(
        &mut self,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError>;
    /// Side: client.
    /// The same send from a **shared** host: a screen hook receives `&dyn ClientHost`,
    /// which cannot call `send_payload_to_server`. The bytes are validated against the
    /// connection's frozen declaration now and staged in queue order; they are published
    /// on a later client tick, in the same root commit the mutable helper uses. Called inside
    /// a transaction, the send belongs to it: an abort drops it. `Queued`
    /// means staged, not delivered. A disconnected or unnegotiated client returns an error;
    /// frame refusal and Backpressure write no application bytes.
    #[access(ClientSetup)]
    fn queue_payload_to_server(
        &self,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError>;
    /// Side: client.
    /// Whether this client connection can send on channel `id` now
    /// (NeoForge's `ICommonPacketListener.hasChannel`): true when `id` is
    /// declared locally for the current protocol phase and outgoing direction
    /// and was negotiated with the connected server, so
    /// [`Self::send_payload_to_server`] will not refuse it as
    /// `UnsupportedPeer` (byte-size limits and backpressure still apply).
    /// False with no connection or before negotiation completes.
    #[access(ClientSetup)]
    fn has_channel(&self, id: &PayloadId) -> bool;
    /// The negotiated connection type of the connected server: `None` when disconnected or
    /// before configuration negotiation finishes. Never inferred from `minecraft:brand`.
    #[access(ClientSetup)]
    fn server_connection_type(&self) -> Option<ConnectionType>;
}
