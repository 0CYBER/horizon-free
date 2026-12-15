//! Reusable clientbound play payload bundles sent atomically inside one vanilla
//! `BundleDelimiter` pair.
use super::{
    PAYLOAD_BUNDLE_LIMIT, PayloadAccepted, PayloadBytes, PayloadDirection, PayloadId,
    PayloadSendError, PayloadToken, ToClient,
};
use crate::{ChunkRef, EntityRef, LevelRef, PayloadCodec, PlayerRef, ServerHost};

/// A reusable ordered queue of clientbound play payloads sent together inside one atomic vanilla
/// bundle (`BundleDelimiter` ... `BundleDelimiter`).
///
/// Vanilla caps a bundle at [`PAYLOAD_BUNDLE_LIMIT`] (4,096) packets
/// (`BundlerInfo.BUNDLE_SIZE_LIMIT`). A bundle can be sent to one player or broadcast to multiple
/// targets and reused across sends. Every target receives either the whole bundle in order or
/// nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// exhaustive: fields are private; constructed through PayloadBundle::new or with_capacity.
// no wire: local reusable builder; sends pass its slice of `(PayloadId, PayloadBytes)` over the host boundary.
pub struct PayloadBundle {
    entries: Vec<(PayloadId, PayloadBytes)>,
    tokens: Vec<PayloadToken>,
}

impl PayloadBundle {
    /// Creates an empty payload bundle.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty payload bundle pre-allocated for `capacity` entries.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            tokens: Vec::new(),
        }
    }

    /// Number of queued payloads in this bundle.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether this bundle has no queued payloads.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Encodes `value` for the typed clientbound `token` and appends it to the bundle.
    ///
    /// Returns `StaleToken` if `token` does not claim `ToClient` for `T`'s schema, or
    /// `EncodeFailed` if encoding fails. Token registration against the active load is checked on
    /// every send.
    pub fn push<T: PayloadCodec>(
        &mut self,
        token: &ToClient<T>,
        value: &T,
    ) -> Result<&mut Self, PayloadSendError> {
        let claim = token.token();
        claim.claims(token.value_schema(), PayloadDirection::ToClient)?;
        let body = claim.body(value)?;
        self.tokens.push(claim.clone());
        self.entries.push((claim.id.clone(), body));
        Ok(self)
    }

    /// Appends raw application bytes for `id` to the bundle.
    pub fn push_raw(&mut self, id: PayloadId, bytes: PayloadBytes) -> &mut Self {
        self.entries.push((id, bytes));
        self
    }

    fn check_ready(&self, host: &dyn ServerHost) -> Result<(), PayloadSendError> {
        if self.entries.len() > PAYLOAD_BUNDLE_LIMIT {
            return Err(PayloadSendError::BundleTooLarge {
                count: self.entries.len() as u64,
                limit: PAYLOAD_BUNDLE_LIMIT as u64,
            });
        }
        for token in &self.tokens {
            host.check_payload_token(token)?;
        }
        Ok(())
    }

    fn send_group(
        &self,
        host: &mut dyn ServerHost,
        players: Vec<PlayerRef>,
    ) -> Vec<(PlayerRef, Result<PayloadAccepted, PayloadSendError>)> {
        if players.is_empty() {
            return Vec::new();
        }
        let outcomes = host.players_send_bundled_payloads(&players, &self.entries);
        players.into_iter().zip(outcomes).collect()
    }

    /// Queue this bundle atomically to `player` through [`PlayerRef::send_bundled_payloads`].
    pub fn send(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        self.check_ready(host)?;
        player.send_bundled_payloads(host, &self.entries)
    }

    /// Queue this bundle atomically to every online player on the server in one host call.
    pub fn send_to_all(
        &self,
        host: &mut dyn ServerHost,
    ) -> Result<Vec<(PlayerRef, Result<PayloadAccepted, PayloadSendError>)>, PayloadSendError> {
        self.check_ready(host)?;
        let players = host.players().server_players();
        Ok(self.send_group(host, players))
    }

    /// Queue this bundle atomically to every online player in `level` in one host call.
    pub fn send_in_level(
        &self,
        host: &mut dyn ServerHost,
        level: LevelRef,
    ) -> Result<Vec<(PlayerRef, Result<PayloadAccepted, PayloadSendError>)>, PayloadSendError> {
        self.check_ready(host)?;
        let players = level
            .online_players(host)
            .ok_or(PayloadSendError::StaleEpoch)?;
        Ok(self.send_group(host, players))
    }

    /// Queue this bundle atomically to every online player in `level` within `radius` blocks of
    /// `center` (excluding `exclude` when given), in one host call.
    pub fn send_near(
        &self,
        host: &mut dyn ServerHost,
        level: LevelRef,
        center: [f64; 3],
        radius: f64,
        exclude: Option<PlayerRef>,
    ) -> Result<Vec<(PlayerRef, Result<PayloadAccepted, PayloadSendError>)>, PayloadSendError> {
        self.check_ready(host)?;
        let online = level
            .online_players(host)
            .ok_or(PayloadSendError::StaleEpoch)?;
        if !radius.is_finite() || radius < 0.0 || !center.iter().all(|c| c.is_finite()) {
            return Ok(Vec::new());
        }
        let max_sq = radius * radius;
        let players = online
            .into_iter()
            .filter(|&p| exclude != Some(p))
            .filter(|&p| {
                p.entity().position(host).is_some_and(|pos| {
                    let dx = pos[0] - center[0];
                    let dy = pos[1] - center[1];
                    let dz = pos[2] - center[2];
                    dx * dx + dy * dy + dz * dz < max_sq
                })
            })
            .collect();
        Ok(self.send_group(host, players))
    }

    /// Queue this bundle atomically to every online player watching `chunk` in one host call.
    pub fn send_tracking_chunk(
        &self,
        host: &mut dyn ServerHost,
        chunk: ChunkRef,
    ) -> Result<Vec<(PlayerRef, Result<PayloadAccepted, PayloadSendError>)>, PayloadSendError> {
        self.check_ready(host)?;
        let players = chunk.watchers(host).ok_or(PayloadSendError::StaleEpoch)?;
        Ok(self.send_group(host, players))
    }

    /// Queue this bundle atomically to every online player tracking `entity` in one host call.
    pub fn send_tracking_entity(
        &self,
        host: &mut dyn ServerHost,
        entity: EntityRef,
    ) -> Result<Vec<(PlayerRef, Result<PayloadAccepted, PayloadSendError>)>, PayloadSendError> {
        self.check_ready(host)?;
        let players = entity.trackers(host).ok_or(PayloadSendError::StaleEpoch)?;
        Ok(self.send_group(host, players))
    }
}
