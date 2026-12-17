use crate::{
    ChunkRef, ConnectionType, DimensionKey, EntityRef, Host, IPayloadContext, LevelRef,
    PAYLOAD_BUNDLE_LIMIT, PayloadAccepted, PayloadBundle, PayloadBytes, PayloadCodec, PayloadId,
    PayloadSendError, PayloadToken, PlayerRef, Players, Registrar, ServerHost, VarInt, WorldEpoch,
    parts::PartRegistrar,
    prelude::{
        EntitiesBackend, LevelsBackend, PayloadTokensHost, PayloadsBackend, PayloadsBackendMut,
        PayloadsServerHost, ServicesServerHost,
    },
};
use std::collections::HashMap;

#[derive(PayloadCodec, Debug, PartialEq, Eq)]
struct Ping {
    n: VarInt,
}

fn ignore<T>(_: T, _: &mut dyn IPayloadContext) -> Result<(), String> {
    Ok(())
}

fn frozen(registrar: &PartRegistrar) -> mod_vocab::__private::game::Payloads {
    registrar
        .parts
        .payloads
        .as_ref()
        .unwrap()
        .as_ref()
        .clone()
        .into()
}

fn player(id: u32) -> PlayerRef {
    crate::__private::game::player_ref(EntityRef::new(WorldEpoch::new(1), id), id as u128)
}

struct AllPlayers(Vec<PlayerRef>);
impl Players for AllPlayers {
    fn server_players(&self) -> Vec<PlayerRef> {
        self.0.clone()
    }
}

struct BundleHost {
    payloads: mod_vocab::__private::game::Payloads,
    all_players: AllPlayers,
    level_players: Vec<PlayerRef>,
    chunk_watchers: Vec<PlayerRef>,
    entity_trackers: Vec<PlayerRef>,
    positions: HashMap<u32, [f64; 3]>,
    connection_types: HashMap<u32, ConnectionType>,
    sent: Vec<(Vec<PlayerRef>, Vec<(PayloadId, PayloadBytes)>)>,
}

impl mod_vocab::Backend for BundleHost {}
crate::impl_backend_areas!(BundleHost, except(payloads, levels, entities));
impl mod_vocab::prelude::LevelsClientBackend for BundleHost {}
impl mod_vocab::BackendMut for BundleHost {}
crate::impl_backend_mut_areas!(BundleHost, except(payloads));

impl Host for BundleHost {
    fn backend(&self) -> Option<crate::BackendRef<'_>> {
        Some(mod_vocab::__private::parts_installation::backend_ref(self))
    }
}
crate::impl_host_areas!(BundleHost, except(payload_tokens));
impl ServerHost for BundleHost {
    fn backend_mut(&mut self) -> Option<crate::BackendMutRef<'_>> {
        Some(mod_vocab::__private::parts_installation::backend_mut_ref(
            self,
        ))
    }
}
crate::impl_server_host_areas!(BundleHost, except(payloads, services));

impl PayloadTokensHost for BundleHost {
    fn check_payload_token(&self, token: &PayloadToken) -> Result<(), PayloadSendError> {
        self.payloads.check_token(token)
    }
}

impl PayloadsBackend for BundleHost {
    fn player_connection_type(&self, player: PlayerRef) -> Option<ConnectionType> {
        self.connection_types.get(&player.entity().id()).copied()
    }
}

impl PayloadsBackendMut for BundleHost {
    fn player_send_payload(
        &mut self,
        _: PlayerRef,
        _: &PayloadId,
        _: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        Ok(PayloadAccepted::Queued)
    }
    fn player_send_bundled_payloads(
        &mut self,
        player: PlayerRef,
        payloads: &[(PayloadId, PayloadBytes)],
    ) -> Result<PayloadAccepted, PayloadSendError> {
        self.sent.push((vec![player], payloads.to_vec()));
        Ok(PayloadAccepted::Queued)
    }
}

impl PayloadsServerHost for BundleHost {
    fn send_payload_to_players(
        &mut self,
        players: &[PlayerRef],
        _: &PayloadId,
        _: PayloadBytes,
    ) -> Vec<Result<PayloadAccepted, PayloadSendError>> {
        vec![Ok(PayloadAccepted::Queued); players.len()]
    }
    fn players_send_bundled_payloads(
        &mut self,
        players: &[PlayerRef],
        payloads: &[(PayloadId, PayloadBytes)],
    ) -> Vec<Result<PayloadAccepted, PayloadSendError>> {
        self.sent.push((players.to_vec(), payloads.to_vec()));
        vec![Ok(PayloadAccepted::Queued); players.len()]
    }
}

impl ServicesServerHost for BundleHost {
    fn players(&self) -> &dyn Players {
        &self.all_players
    }
}

impl LevelsBackend for BundleHost {
    fn level_online_players(&self, _: LevelRef) -> Option<Vec<PlayerRef>> {
        Some(self.level_players.clone())
    }
    fn chunk_watchers(&self, _: ChunkRef) -> Option<Vec<PlayerRef>> {
        Some(self.chunk_watchers.clone())
    }
}

impl EntitiesBackend for BundleHost {
    fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        self.positions.get(&entity.id()).copied()
    }
    fn entity_trackers(&self, _: EntityRef) -> Option<Vec<PlayerRef>> {
        Some(self.entity_trackers.clone())
    }
}

#[test]
fn payload_bundle_reuses_across_all_targets_and_checks_limits_and_tokens() {
    let mut registrar = PartRegistrar::new("bundle_test");
    let token = (&mut registrar as &mut dyn Registrar)
        .payload_handlers()
        .registrar("1")
        .play_to_client_typed::<Ping>(PayloadId("bundle_test:ping".into()), ignore);
    let table = frozen(&registrar);

    let p1 = player(1);
    let p2 = player(2);
    let p3 = player(3);
    let level = LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD);
    let chunk = ChunkRef::new(level, [0, 0]);
    let entity = EntityRef::new(WorldEpoch::new(1), 99);

    let mut host = BundleHost {
        payloads: table,
        all_players: AllPlayers(vec![p1, p2, p3]),
        level_players: vec![p1, p2],
        chunk_watchers: vec![p2],
        entity_trackers: vec![p3],
        positions: HashMap::from([(1, [0.0, 0.0, 0.0]), (2, [100.0, 0.0, 0.0])]),
        connection_types: HashMap::from([(1, ConnectionType::Horizon), (2, ConnectionType::Other)]),
        sent: Vec::new(),
    };

    // ConnectionType query through PlayerRef::connection_type.
    assert_eq!(p1.connection_type(&host), Some(ConnectionType::Horizon));
    assert_eq!(p2.connection_type(&host), Some(ConnectionType::Other));
    assert_eq!(p3.connection_type(&host), None);

    // Build a mixed typed + raw bundle and reuse it across all 6 targets.
    let mut bundle = PayloadBundle::with_capacity(2);
    assert!(bundle.is_empty());
    bundle
        .push(&token, &Ping { n: VarInt(7) })
        .unwrap()
        .push_raw(PayloadId("bundle_test:raw".into()), PayloadBytes(vec![42]));
    assert_eq!(bundle.len(), 2);
    assert!(!bundle.is_empty());

    assert_eq!(bundle.send(&mut host, p1), Ok(PayloadAccepted::Queued));
    assert_eq!(bundle.send_to_all(&mut host).unwrap().len(), 3);
    assert_eq!(bundle.send_in_level(&mut host, level).unwrap().len(), 2);
    let near = bundle
        .send_near(&mut host, level, [0.0, 0.0, 0.0], 10.0, None)
        .unwrap();
    assert_eq!(near, vec![(p1, Ok(PayloadAccepted::Queued))]);
    assert_eq!(
        bundle.send_tracking_chunk(&mut host, chunk).unwrap(),
        vec![(p2, Ok(PayloadAccepted::Queued))]
    );
    assert_eq!(
        bundle.send_tracking_entity(&mut host, entity).unwrap(),
        vec![(p3, Ok(PayloadAccepted::Queued))]
    );
    assert_eq!(host.sent.len(), 6);
    assert!(host.sent.iter().all(|(_, entries)| entries.len() == 2));

    // Empty bundles are allowed.
    let empty = PayloadBundle::new();
    assert_eq!(empty.send(&mut host, p1), Ok(PayloadAccepted::Queued));
    assert_eq!(host.sent.last().unwrap().1.len(), 0);

    // Bundles over PAYLOAD_BUNDLE_LIMIT fail with BundleTooLarge before calling the host.
    let mut huge = PayloadBundle::with_capacity(PAYLOAD_BUNDLE_LIMIT + 1);
    for _ in 0..=PAYLOAD_BUNDLE_LIMIT {
        huge.push_raw(
            PayloadId("bundle_test:raw".into()),
            PayloadBytes(Vec::new()),
        );
    }
    assert_eq!(
        huge.send(&mut host, p1),
        Err(PayloadSendError::BundleTooLarge {
            count: (PAYLOAD_BUNDLE_LIMIT + 1) as u64,
            limit: PAYLOAD_BUNDLE_LIMIT as u64,
        })
    );

    // Stale token from another load fails with StaleToken before calling the host.
    let mut other = PartRegistrar::new("bundle_test");
    let stale = (&mut other as &mut dyn Registrar)
        .payload_handlers()
        .registrar("1")
        .play_to_client_typed::<Ping>(PayloadId("bundle_test:ping".into()), ignore);
    let mut stale_bundle = PayloadBundle::new();
    stale_bundle.push(&stale, &Ping { n: VarInt(1) }).unwrap();
    assert_eq!(
        stale_bundle.send(&mut host, p1),
        Err(PayloadSendError::StaleToken(PayloadId(
            "bundle_test:ping".into()
        )))
    );
}
