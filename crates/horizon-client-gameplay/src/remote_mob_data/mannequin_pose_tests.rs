//! A mannequin is drawn in its `pose` (horizon-rust/horizon#21331): crouching
//! bent (Entity.isCrouching is the pose), swimming and fall_flying lying
//! forward (LivingEntity.isVisuallySwimming), sleeping on its back the way its
//! body faces when no bed gives the direction (LivingEntityRenderer.setupRotations).
//! Another player is drawn by the same pose (horizon-rust/horizon#29265).
use super::apply;
use super::entity_meta as lan;
use super::tests::fixture_mob;
use horizon_client::lan::data::SyncData;
use horizon_client::mobs::Mob;
use horizon_client::pose::Pose;
use horizon_protocol::entity_data::{Value, serializer};
use horizon_protocol::registry::Builtin;

const POSES: [(&str, Pose); 5] = [
    ("standing", Pose::Standing),
    ("crouching", Pose::Crouching),
    ("swimming", Pose::Swimming),
    ("fall_flying", Pose::FallFlying),
    ("sleeping", Pose::Sleeping),
];

/// A mannequin as a client spawns it, its body turned to `body` degrees.
fn client(body: f32) -> Mob {
    client_of("minecraft:mannequin", body)
}

fn client_of(kind: &str, body: f32) -> Mob {
    let mut m = fixture_mob(kind);
    super::client_defaults(&mut m);
    (m.body_yaw, m.previous_body_yaw) = (body, body);
    m
}

/// `tick_entities`' per tick avatar step, long enough for a full swim amount.
fn settle(m: &mut Mob) {
    for _ in 0..12 {
        m.tick_avatar_pose(false);
    }
}

/// The axis the drawn model's height runs along (the model space is flipped,
/// so only the axis is compared, not its sign).
fn model_up(m: &Mob) -> glam::Vec3 {
    horizon_client::mobs::render::base_transform_at(m, 1.0, glam::Mat4::IDENTITY)
        .transform_vector3(glam::Vec3::Y)
        .normalize()
}

/// The drawn state a mannequin or another player in `pose` must have.
fn assert_drawn(m: &Mob, pose: Pose, body: f32, case: &str) {
    assert_eq!(m.extra.avatar_pose, pose, "{case}: the pose arrived");
    // A player crouches by its shared flags instead.
    if &*m.kind.id == "minecraft:mannequin" {
        assert_eq!(
            m.extra.crouching,
            pose == Pose::Crouching,
            "{case}: the model crouches with the pose"
        );
    }
    let lying_forward = matches!(pose, Pose::Swimming | Pose::FallFlying);
    let swim = if lying_forward { 1.0 } else { 0.0 };
    assert_eq!(m.extra.swim.amount(1.0), swim, "{case}: swim amount");
    let up = model_up(m);
    match pose {
        Pose::Standing | Pose::Crouching => assert!(up.y.abs() > 0.99, "{case}: upright, {up}"),
        Pose::Sleeping => {
            // No bed: the body yaw takes the place of the bed's angle
            // (`sleep_pose`: north 270, south 90, west 0, east 180). The same
            // mannequin in such a bed must lie the same way round.
            let code = match body as i32 {
                270 => 1,
                90 => 2,
                0 => 3,
                180 => 4,
                _ => panic!("{case}: no bed faces {body}"),
            };
            // The same mannequin in that bed lies the same way round, only
            // `submit` moves it (head - 0.1 = the standing eye height less 0.1,
            // unscaled) back toward the pillow, opposite the bed's step.
            let mut in_bed = m.clone();
            in_bed.extra.ints[1] = code;
            let step = match code {
                1 => glam::Vec3::new(0.0, 0.0, -1.0),
                2 => glam::Vec3::new(0.0, 0.0, 1.0),
                3 => glam::Vec3::new(-1.0, 0.0, 0.0),
                _ => glam::Vec3::new(1.0, 0.0, 0.0),
            };
            let head = m.kind.eye_height as f32 * m.model_scale() - 0.1;
            let draw = |m: &Mob| {
                horizon_client::mobs::render::base_transform_at(m, 1.0, glam::Mat4::IDENTITY)
            };
            let want = glam::Mat4::from_translation(step * head) * draw(&in_bed);
            let got = draw(m);
            // Points of the model (its origin, the head end, a side) land
            // where the bed's would without the pillow move.
            for point in [
                glam::Vec3::ZERO,
                glam::Vec3::new(0.0, 1.5, 0.0),
                glam::Vec3::X,
            ] {
                let (got, want) = (got.transform_point3(point), want.transform_point3(point));
                assert!(
                    (got - want).length() < 1.0e-4,
                    "{case}: {point}: {got} != {want}"
                );
            }
        }
        _ => assert!(up.y.abs() < 1.0e-4, "{case}: lying forward, {up}"),
    }
}

/// Single player: the integrated server loads the pose from NBT and sends it
/// as `DATA_POSE` (`mob_meta`), and the window's client copy draws it.
#[test]
fn a_mannequin_loaded_with_a_pose_is_drawn_in_it() {
    let kind = fixture_mob("minecraft:mannequin").kind.clone();
    let types = [("minecraft:mannequin".to_string(), kind)].into();
    let sync = SyncData::empty();
    for (body, (name, pose)) in [0.0, 90.0, 180.0, 270.0]
        .into_iter()
        .flat_map(|b| POSES.map(|p| (b, p)))
    {
        let tag = horizon_core::nbt::parse_snbt(&format!(
            "{{id:\"minecraft:mannequin\",pose:\"{name}\"}}"
        ))
        .unwrap()
        .0;
        let server = horizon_client::entity_nbt::mob_from_nbt(&tag, &types, 1, None).unwrap();
        let (mut meta, mut defaults) = (Vec::new(), Vec::new());
        lan::mob_meta_sync(
            &server,
            &sync,
            Vec::new(),
            None,
            0,
            &mut meta,
            &mut defaults,
        );
        let mut m = client(body);
        apply(&mut m, &meta, &Builtin::default(), 99);
        settle(&mut m);
        assert_drawn(&m, pose, body, &format!("nbt {name} at {body}"));
    }
}

/// A server's mannequin or other player: `DATA_POSE` alone sets the drawn
/// pose (a dead player some servers lay down has no bed), and the shared
/// flags' fall-flying bit glides a mannequin as it does a player.
#[test]
fn a_servers_avatar_pose_reaches_its_drawn_state() {
    for (kind, (name, pose)) in ["minecraft:mannequin", "minecraft:player"]
        .into_iter()
        .flat_map(|k| POSES.map(|p| (k, p)))
    {
        let mut m = client_of(kind, 90.0);
        let values = [(6, serializer::POSE, Value::Id(pose.id()))];
        apply(&mut m, &values, &Builtin::default(), 99);
        settle(&mut m);
        assert_drawn(&m, pose, 90.0, &format!("server {kind} {name}"));
        // Back to standing: the pose's drawn state goes with it.
        let values = [(6, serializer::POSE, Value::Id(0))];
        apply(&mut m, &values, &Builtin::default(), 99);
        settle(&mut m);
        let case = format!("server {kind} {name} stood up");
        assert_drawn(&m, Pose::Standing, 90.0, &case);
    }
    let mut m = client(0.0);
    let values = [(0, serializer::BYTE, Value::Byte(-128))];
    apply(&mut m, &values, &Builtin::default(), 99);
    assert!(m.extra.fall_flying, "Entity.isFallFlying from flag 7");
}

/// The real mannequin model, as a client spawns it (None without the
/// prepared resources).
fn modelled() -> Option<Mob> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    let types = horizon_client::mobs::MobTypes::load(&root).ok()?;
    let kind = std::sync::Arc::new(types.types.get("minecraft:mannequin")?.clone());
    let mut m = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
    super::client_defaults(&mut m);
    Some(m)
}

/// A crouching mannequin's torso bends: HumanoidModel's crouch tips the body
/// 0.5 radians forward.
#[test]
fn a_crouching_mannequins_torso_bends() {
    use horizon_client::mobs::anim;
    let Some(mut m) = modelled() else {
        return;
    };
    let body_x_rot = |m: &Mob| {
        let mut poses = anim::Poses::new(&m.kind.model);
        anim::setup(m, &anim::state(m, 1.0), &mut poses, &Default::default());
        poses.pose_of("body").expect("a mannequin has a body")[3]
    };
    assert_eq!(body_x_rot(&m), 0.0, "standing");
    let values = [(6, serializer::POSE, Value::Id(Pose::Crouching.id()))];
    apply(&mut m, &values, &Builtin::default(), 99);
    assert_eq!(body_x_rot(&m), 0.5, "crouched");
}

/// A dying sleeping mannequin with no bed only rolls over (the death roll
/// comes before the lay-down), not lying and rolling. `setupRotations` leaves
/// a sleeper's body yaw out, so it rolls as a standing one turned to 180 does.
#[test]
fn a_dying_sleeping_mannequin_only_rolls() {
    let draw = |pose: Pose, body: f32| {
        let mut m = client(body);
        m.extra.avatar_pose = pose;
        m.death_time = 10;
        horizon_client::mobs::render::base_transform_at(&m, 1.0, glam::Mat4::IDENTITY)
    };
    let (got, want) = (draw(Pose::Sleeping, 90.0), draw(Pose::Standing, 180.0));
    assert!(got.abs_diff_eq(want, 1.0e-5), "{got} != {want}");
}

/// A mannequin gliding on the server glides on its clients: the tracker sends
/// shared flag 7, and its end sends the flags back to 0.
#[test]
fn a_mannequins_glide_reaches_its_clients() {
    use horizon_client::lan::entity::{Entities, EntityState, Riding, Tracker, Viewer};
    use horizon_protocol::{buf::Reader, packets::play::Clientbound};
    let mut server = fixture_mob("minecraft:mannequin");
    let mut client = client(0.0);
    let sync = SyncData::empty();
    let mut level = Entities::default();
    let mut tracker = Tracker::default();
    let chunks = [(0, 0)].into_iter().collect();
    let mut state = EntityState {
        id: 1,
        uuid: 1,
        kind: "minecraft:mannequin".into(),
        needs_sync: true,
        ..Default::default()
    };
    for gliding in [true, false, true] {
        server.extra.fall_flying = gliding;
        state.meta.clear();
        state.defaults.clear();
        lan::mob_meta_sync(
            &server,
            &sync,
            Vec::new(),
            None,
            0,
            &mut state.meta,
            &mut state.defaults,
        );
        let mut packets = Vec::new();
        level.tick(
            &[&state],
            &Riding::default(),
            &mut [Viewer {
                entity_id: 99,
                spectator: false,
                permission: 0,
                horizon: true,
                head_sync: false,
                general_entity: false,
                moved: true,
                position: [0.0; 3],
                view_distance: 10,
                chunks: &chunks,
                sources: None,
                tracker: &mut tracker,
                out: &mut packets,
                gone: None,
            }],
            |_| Some(100),
        );
        for body in horizon_client::lan::Body::flatten(&packets) {
            let mut reader = Reader::new(&body);
            let id = reader.varint().unwrap();
            if let Ok(Clientbound::SetEntityData(data)) = Clientbound::decode(id, reader.rest()) {
                apply(&mut client, &data.values, &Builtin::default(), 99);
            }
        }
        assert_eq!(client.extra.fall_flying, gliding, "gliding {gliding}");
    }
}
