//! Tracker tests for mod-declared general entities (`EntityState::general` and
//! `horizon:general_entity` pairing).
use super::*;
use horizon_protocol::{
    buf::Reader,
    general_entity,
    packets::play::{self, Clientbound as C},
};
use mod_api::{
    GeneralEntityCategory, GeneralSavePolicy, Hooks, ModEntry, Mods, Registrar, RegistrationContext,
};

fn decode_packets(out: &[crate::lan::Body]) -> Vec<C> {
    out.iter()
        .flat_map(crate::lan::Body::packets)
        .map(|body| {
            let mut r = Reader::new(body);
            let id = r.varint().expect("packet id");
            C::decode(id, r.rest()).expect("tracker emitted invalid packet")
        })
        .collect()
}

fn spawn_payloads(out: &[crate::lan::Body]) -> Vec<general_entity::Spawn> {
    decode_packets(out)
        .into_iter()
        .filter_map(|p| match p {
            C::CustomPayload(c) if c.channel == general_entity::CHANNEL => {
                match general_entity::decode(&c.data).expect("valid general_entity payload") {
                    general_entity::Message::Spawn(s) => Some(s),
                }
            }
            _ => None,
        })
        .collect()
}

fn general_state(id: i32, kind: &str, position: [f64; 3]) -> EntityState {
    EntityState {
        id,
        uuid: id as u128,
        kind: kind.into(),
        position,
        general: true,
        ..Default::default()
    }
}

fn viewer<'a>(
    entity_id: i32,
    position: [f64; 3],
    general_entity: bool,
    chunks: &'a crate::fast_hash::FxHashSet<(i32, i32)>,
    tracker: &'a mut Tracker,
    out: &'a mut Vec<crate::lan::Body>,
) -> Viewer<'a> {
    Viewer {
        entity_id,
        spectator: false,
        permission: 0,
        horizon: general_entity,
        head_sync: false,
        general_entity,
        moved: true,
        position,
        view_distance: 64,
        chunks,
        sources: None,
        tracker,
        out,
        gone: None,
    }
}

struct DeclareTypes(Vec<(&'static str, i32, i32)>);

#[mod_api::__subscriptions]
impl Hooks for DeclareTypes {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for &(path, tracking_chunks, update_interval) in &self.0 {
            r.declare_general_entity(
                path,
                GeneralEntityCategory::Misc,
                0.8,
                1.2,
                GeneralSavePolicy::Save,
                true,
                tracking_chunks,
                update_interval,
                1,
                &[],
            )
            .unwrap();
        }
    }
}

fn with_declared<R>(types: &[(&'static str, i32, i32)], f: impl FnOnce() -> R) -> R {
    mod_platform::__private::initialize().expect("test registration requires mod API runtime");
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
    let mods: Mods = vec![ModEntry::new(
        "testmod",
        Box::new(DeclareTypes(types.to_vec())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        let schema = mod_api::__private::RuleSchema {
            category: &|_| false,
            position: &|_| None,
            rule_count: 0,
        };
        mod_platform::__private::install_parts(mod_api::__private::mods(), &schema, |_| true)
            .expect("install test general entity declarations");
        f()
    })
}

#[test]
fn horizon_client_gets_spawn_and_vanilla_client_gets_nothing() {
    with_declared(&[("widget", 4, 2)], || {
        let chunks = (-8..=8)
            .flat_map(|x| (-8..=8).map(move |z| (x, z)))
            .collect();
        let mut level = Entities::default();
        let (mut t_horizon, mut t_horizon_no_channel, mut t_vanilla) =
            (Tracker::default(), Tracker::default(), Tracker::default());
        let (mut out_horizon, mut out_horizon_no_channel, mut out_vanilla) =
            (Vec::new(), Vec::new(), Vec::new());

        let mut row = general_state(10, "testmod:widget", [8.0, 64.0, 8.0]);
        row.yaw = 45.0;
        row.pitch = -10.0;
        row.velocity = [0.25, 0.0, -0.5];

        let mut horizon_no_channel = viewer(
            3,
            [0.0, 64.0, 0.0],
            false,
            &chunks,
            &mut t_horizon_no_channel,
            &mut out_horizon_no_channel,
        );
        // Horizon client that did not negotiate `horizon:general_entity`.
        horizon_no_channel.horizon = true;

        let mut viewers = [
            viewer(
                1,
                [0.0, 64.0, 0.0],
                true,
                &chunks,
                &mut t_horizon,
                &mut out_horizon,
            ),
            horizon_no_channel,
            viewer(
                2,
                [0.0, 64.0, 0.0],
                false,
                &chunks,
                &mut t_vanilla,
                &mut out_vanilla,
            ),
        ];
        level.tick(&[&row], &Riding::default(), &mut viewers, |_| None);

        assert!(t_horizon.is_tracking(10));
        assert!(!t_horizon_no_channel.is_tracking(10));
        assert!(out_horizon_no_channel.is_empty());
        assert!(!t_vanilla.is_tracking(10));
        assert!(out_vanilla.is_empty());

        let spawns = spawn_payloads(&out_horizon);
        assert_eq!(spawns.len(), 1);
        assert_eq!(spawns[0].id, 10);
        assert_eq!(spawns[0].uuid, 10);
        assert_eq!(spawns[0].kind, "testmod:widget");
        assert_eq!(spawns[0].position, [8.0, 64.0, 8.0]);
        assert_eq!(spawns[0].yaw, 45.0);
        assert_eq!(spawns[0].pitch, -10.0);
        assert_eq!(spawns[0].velocity, [0.25, 0.0, -0.5]);
    });
}

#[test]
fn declared_range_interval_and_reentry_drive_tracking() {
    with_declared(&[("mover", 2, 3)], || {
        let chunks = (-8..=8)
            .flat_map(|x| (-8..=8).map(move |z| (x, z)))
            .collect();
        let mut level = Entities::default();
        let mut t = Tracker::default();
        let mut out = Vec::new();
        let mut row = general_state(11, "testmod:mover", [20.0, 64.0, 0.0]);

        // Tick 1: within 2 chunks (32 blocks) -> paired.
        let mut v = [viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t, &mut out)];
        level.tick(&[&row], &Riding::default(), &mut v, |_| None);
        assert_eq!(spawn_payloads(&out).len(), 1);
        assert!(t.is_tracking(11));

        // Tick 2: move slightly; interval is 3 so first update happens on tick 2 (tick 0 % 3 == 0).
        out.clear();
        row.position[0] = 21.0;
        let mut v = [viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t, &mut out)];
        level.tick(&[&row], &Riding::default(), &mut v, |_| None);
        assert!(decode_packets(&out).iter().any(|p| matches!(
            p,
            C::MoveEntityPos(_) | C::MoveEntityPosRot(_) | C::EntityPositionSync(_)
        )));

        // Tick 3: move again; tick 1 % 3 != 0 so no move packet yet.
        out.clear();
        row.position[0] = 22.0;
        let mut v = [viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t, &mut out)];
        level.tick(&[&row], &Riding::default(), &mut v, |_| None);
        assert!(out.is_empty());

        // Move out of 32-block range -> RemoveEntities.
        out.clear();
        row.position[0] = 40.0;
        let mut v = [viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t, &mut out)];
        level.tick(&[&row], &Riding::default(), &mut v, |_| None);
        assert!(!t.is_tracking(11));
        assert!(
            decode_packets(&out)
                .iter()
                .any(|p| matches!(p, C::RemoveEntities(r) if r.ids == vec![11]))
        );

        // Re-enter range -> spawned afresh.
        out.clear();
        row.position[0] = 16.0;
        let mut v = [viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t, &mut out)];
        level.tick(&[&row], &Riding::default(), &mut v, |_| None);
        assert!(t.is_tracking(11));
        assert_eq!(spawn_payloads(&out).len(), 1);
    });
}

#[test]
fn a_quarantined_record_with_a_declared_key_is_never_paired() {
    with_declared(&[("widget", 4, 2)], || {
        let chunks = (-4..=4)
            .flat_map(|x| (-4..=4).map(move |z| (x, z)))
            .collect();
        let mut level = Entities::default();
        let mut t = Tracker::default();
        let mut out = Vec::new();

        // `general: false`: e.g. an unsimulated / quarantined entity keeping the key.
        let mut quarantined = general_state(12, "testmod:widget", [4.0, 64.0, 4.0]);
        quarantined.general = false;

        let mut v = [viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t, &mut out)];
        level.tick(&[&quarantined], &Riding::default(), &mut v, |_| None);

        assert!(!t.is_tracking(12));
        assert!(out.is_empty());
    });
}

#[test]
fn a_row_whose_spawn_cannot_be_written_is_tracked_by_nobody() {
    with_declared(&[("widget", 4, 2)], || {
        let chunks = (-4..=4)
            .flat_map(|x| (-4..=4).map(move |z| (x, z)))
            .collect();
        let mut level = Entities::default();
        let mut t = Tracker::default();
        let mut out = Vec::new();

        let mut bad = general_state(13, "testmod:widget", [0.0, f64::NAN, 0.0]);
        bad.velocity = [0.0; 3];

        let mut v = [viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t, &mut out)];
        level.tick(&[&bad], &Riding::default(), &mut v, |_| None);

        assert!(!t.is_tracking(13));
        assert!(!t.has_events());
        assert!(out.is_empty());
    });
}

#[test]
fn a_client_paired_between_updates_decodes_the_next_move_as_the_others_do() {
    with_declared(&[("mover", 4, 3)], || {
        let chunks = (-8..=8)
            .flat_map(|x| (-8..=8).map(move |z| (x, z)))
            .collect();
        let mut level = Entities::default();
        let (mut t1, mut t2) = (Tracker::default(), Tracker::default());
        let (mut out1, mut out2) = (Vec::new(), Vec::new());

        let mut row = general_state(14, "testmod:mover", [0.0, 64.0, 0.0]);

        // Tick 1: client 1 is in range, client 2 is far away.
        let mut v = [
            viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t1, &mut out1),
            viewer(2, [200.0, 64.0, 0.0], true, &chunks, &mut t2, &mut out2),
        ];
        level.tick(&[&row], &Riding::default(), &mut v, |_| None);
        let mut base1 = spawn_payloads(&out1)[0].position;

        // Tick 2 (tick 0 % 3 == 0): sends move to x=1.0, updating tracker's base to 1.0.
        out1.clear();
        out2.clear();
        row.position[0] = 1.0;
        let mut v = [
            viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t1, &mut out1),
            viewer(2, [200.0, 64.0, 0.0], true, &chunks, &mut t2, &mut out2),
        ];
        level.tick(&[&row], &Riding::default(), &mut v, |_| None);
        for p in decode_packets(&out1) {
            if let C::MoveEntityPos(play::MoveEntityPos(m))
            | C::MoveEntityPosRot(play::MoveEntityPosRot(m)) = p
                && let Some(d) = m.delta
            {
                base1 = d.end(base1);
            }
        }

        // Tick 3 (tick 1 % 3 != 0, between updates): entity moves to x=1.5, client 2 enters range.
        out1.clear();
        out2.clear();
        row.position[0] = 1.5;
        let mut v = [
            viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t1, &mut out1),
            viewer(2, [0.0, 64.0, 0.0], true, &chunks, &mut t2, &mut out2),
        ];
        level.tick(&[&row], &Riding::default(), &mut v, |_| None);
        let mut base2 = spawn_payloads(&out2)[0].position;
        // Client 2's spawn carries the tracker's codec base (1.0), not the unsent 1.5.
        assert_eq!(base2, base1);

        // Tick 4 (tick 2 % 3 != 0), Tick 5 (tick 3 % 3 == 0): next move to x=2.0.
        for x in [1.75, 2.0] {
            out1.clear();
            out2.clear();
            row.position[0] = x;
            let mut v = [
                viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t1, &mut out1),
                viewer(2, [0.0, 64.0, 0.0], true, &chunks, &mut t2, &mut out2),
            ];
            level.tick(&[&row], &Riding::default(), &mut v, |_| None);
            for (out, base) in [(&out1, &mut base1), (&out2, &mut base2)] {
                for p in decode_packets(out) {
                    if let C::MoveEntityPos(play::MoveEntityPos(m))
                    | C::MoveEntityPosRot(play::MoveEntityPosRot(m)) = p
                        && let Some(d) = m.delta
                    {
                        *base = d.end(*base);
                    }
                }
            }
        }
        assert_eq!(base1, base2);
        assert!((base2[0] - 2.0).abs() < 1e-3);
    });
}

#[test]
fn the_broadcast_percentage_scales_a_wide_declared_range() {
    // 320 chunks * 16 = 5120 blocks; at 10% -> 512 blocks.
    with_declared(&[("far", 320, 3)], || {
        let mut chunks = crate::fast_hash::FxHashSet::default();
        chunks.insert((500 >> 4, 0));
        chunks.insert((520 >> 4, 0));
        let mut level = Entities {
            range_percent: Some(10),
            ..Default::default()
        };
        let mut t = Tracker::default();
        let mut out = Vec::new();
        let near = general_state(20, "testmod:far", [500.0, 64.0, 0.0]);
        let far = general_state(21, "testmod:far", [520.0, 64.0, 0.0]);

        let mut v = [viewer(1, [0.0, 64.0, 0.0], true, &chunks, &mut t, &mut out)];
        level.tick(&[&near, &far], &Riding::default(), &mut v, |_| None);

        assert!(t.is_tracking(20));
        assert!(!t.is_tracking(21));
    });
}

#[test]
fn general_rows_take_no_start_under_a_viewed_levels_cap() {
    with_declared(&[("widget", 8, 3)], || {
        let chunks = (-4..=4)
            .flat_map(|x| (-4..=4).map(move |z| (x, z)))
            .collect();
        let mut level = Entities::default();
        let mut t = Tracker::default();
        let mut out = Vec::new();

        let gen_row = general_state(30, "testmod:widget", [8.0, 64.0, 8.0]);
        let zombie = EntityState {
            id: 31,
            uuid: 31,
            kind: "minecraft:zombie".into(),
            position: [8.0, 64.0, 8.0],
            ..Default::default()
        };

        let mut v = [Viewer {
            entity_id: -1,
            spectator: false,
            permission: 0,
            horizon: true,
            head_sync: false,
            general_entity: true,
            moved: true,
            position: [1.0e6, 64.0, 1.0e6],
            view_distance: 2,
            chunks: &chunks,
            sources: Some(&[((0, 0), 4)]),
            tracker: &mut t,
            out: &mut out,
            gone: None,
        }];
        level.tick(&[&gen_row, &zombie], &Riding::default(), &mut v, |k| {
            (k == "minecraft:zombie").then_some(1)
        });

        assert!(!t.is_tracking(30));
        assert!(t.is_tracking(31));
        assert_eq!(t.len(), 1);
    });
}
