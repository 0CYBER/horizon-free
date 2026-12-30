use super::*;
use crate::mobs::sensor_scan_tests::kind;
use horizon_core::nbt::Tag;
use std::sync::Arc;

use horizon_world::{
    attribute_map::ValueKind,
    attributes::{Modifier, Operation, entity::Catalog},
};

fn catalog() -> Arc<Catalog> {
    let bits = |v: f64| format!("{:016x}", v.to_bits());
    Arc::new(Catalog::from_json(&serde_json::json!({
        "data_version": horizon_world::DATA_VERSION,
        "attributes": [
            {"id":"minecraft:armor", "default":bits(0.0), "min":bits(0.0), "max":bits(30.0), "syncable":true},
            {"id":"minecraft:armor_toughness", "default":bits(0.0), "min":bits(0.0), "max":bits(20.0), "syncable":true}
        ],
        "entities": {"minecraft:shulker":{"minecraft:armor":bits(0.0), "minecraft:armor_toughness":bits(0.0)}}
    })).unwrap())
}

fn armor(m: &Mob, catalog: &Arc<Catalog>) -> f64 {
    m.extra
        .live
        .read(
            catalog,
            &m.kind.id,
            "minecraft:armor",
            ValueKind::Computed,
            Vec::new,
        )
        .unwrap()
}

fn modifiers(m: &Mob, catalog: &Arc<Catalog>) -> Vec<Modifier> {
    m.extra
        .live
        .modifiers(catalog, &m.kind.id, "minecraft:armor", Vec::new)
        .unwrap()
}

#[test]
fn covered_is_a_permanent_map_modifier_only_at_the_peek_transition() {
    let catalog = catalog();
    for operation in [Operation::AddMultipliedTotal, Operation::AddMultipliedBase] {
        let mut m = shulker();
        // Construction defines raw peek 0, not a modifier.
        assert_eq!(armor(&m, &catalog), 0.0);
        assert!(modifiers(&m, &catalog).is_empty());
        m.extra
            .live
            .edit(
                &catalog,
                &m.kind.id,
                "minecraft:armor",
                true,
                Vec::new,
                |value, observer| {
                    value.set_base_value(5.0, observer)?;
                    value.add_permanent(
                        Modifier::new("test:scale", 0.1, operation).unwrap(),
                        observer,
                    )
                },
            )
            .unwrap();
        let mut events = Vec::new();
        set_peek(&mut m, 30, &mut events, &catalog);
        assert_eq!(armor(&m, &catalog), 5.5);
        set_peek(&mut m, 0, &mut events, &catalog);
        // (5 + 20) * 1.1 = 27.5 for either multiplier; damage alone floors.
        assert!((armor(&m, &catalog) - 27.5).abs() < 1e-12);
        assert_eq!(super::super::armor::values(&m), (27.0, 0.0));
        let covered = modifiers(&m, &catalog)
            .into_iter()
            .find(|m| m.id() == "minecraft:covered")
            .unwrap();
        assert_eq!(covered.amount(), 20.0);
        assert_eq!(covered.operation(), Operation::AddValue);
        set_peek(&mut m, 0, &mut events, &catalog);
        assert_eq!(modifiers(&m, &catalog).len(), 2);
        let live = m.extra.live.built().unwrap();
        assert_eq!(
            live.value(live.key("minecraft:armor"), ValueKind::Base)
                .unwrap(),
            5.0
        );
        // Raw Peek loads independently of saved covered, not through the setter.
        m.extra.counter = 30;
        let types = [(m.kind.id.clone(), m.kind.clone())].into_iter().collect();
        let mut tag = crate::entity_nbt::mob_to_nbt(&m, [0; 4], None, None, |_| None);
        let mut loaded = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
        assert_eq!(loaded.extra.counter, 30);
        assert!(loaded.extra.live.built().is_none());
        super::super::armor::prepare(&loaded, &catalog);
        assert_eq!(super::super::armor::values(&loaded), (27.0, 0.0));
        assert_eq!(modifiers(&loaded, &catalog).len(), 2);
        // The modifier must also disappear from the command/save map
        // when the shell opens, even across an unrelated data reload.
        super::super::armor::load(&mut loaded, &catalog, &mut tag);
        set_peek(&mut loaded, 30, &mut events, &catalog);
        let mut updated = crate::entity_nbt::mob_to_nbt(&loaded, [0; 4], None, None, |_| None);
        super::super::armor::load(&mut loaded, &catalog, &mut updated);
        assert_eq!(armor(&loaded, &catalog), 5.5);
        assert_eq!(modifiers(&loaded, &catalog).len(), 1);
        m.extra.live.invalidate();
        assert!((armor(&m, &catalog) - 27.5).abs() < 1e-12);
        set_peek(&mut m, 100, &mut events, &catalog);
        assert_eq!(armor(&m, &catalog), 5.5);
        m.extra.live.invalidate();
        assert_eq!(modifiers(&m, &catalog).len(), 1);
        assert_eq!(armor(&m, &catalog), 5.5);
        set_peek(&mut m, 0, &mut events, &catalog);
        m.extra
            .live
            .edit(
                &catalog,
                &m.kind.id,
                "minecraft:armor",
                true,
                Vec::new,
                |value, observer| value.set_base_value(20.0, observer),
            )
            .unwrap();
        assert_eq!(armor(&m, &catalog), 30.0);
        assert_eq!(super::super::armor::values(&m), (30.0, 0.0));
    }
}

#[test]
#[ignore = "daily"]
fn teleport_closes_raw_peek_without_adding_covered() {
    assert!(super::super::world::with_built_test_world(
        &[],
        |world, registry| {
            for x in -2..=1 {
                for z in -2..=1 {
                    world
                        .chunks
                        .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
                }
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -24..=24 {
                for z in -24..=24 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        },
        |world, _| {
            let mut m = shulker();
            m.position = Vec3::new(0.5, 64.0, 0.5);
            m.random =
                horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(0));
            let mut events = Vec::new();
            set_peek(&mut m, 100, &mut events, world.attributes);
            assert!(modifiers(&m, world.attributes).is_empty());
            assert!((0..100).any(|_| teleport(&mut m, world, &mut events)));
            assert_eq!(m.extra.counter, 0);
            assert!(modifiers(&m, world.attributes).is_empty());
            assert_eq!(super::super::armor::values(&m), (0.0, 0.0));
        }
    ));
}

#[test]
fn loading_a_closed_peek_does_not_add_covered() {
    let m = shulker();
    let types = [(m.kind.id.clone(), m.kind)].into_iter().collect();
    let tag = Tag::compound([
        (
            "id",
            horizon_client_core::nbt_value::string("minecraft:shulker"),
        ),
        ("Pos", Tag::List(vec![Tag::Double(0); 3])),
        ("Peek", Tag::Byte(0)),
    ]);
    let loaded = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
    assert_eq!(armor(&loaded, &catalog()), 0.0);
    assert!(modifiers(&loaded, &catalog()).is_empty());
}

/// The clone baby's colour: `baby.setVariant(this.getVariant())` — the
/// parent's signed colour byte through `DyeColor.byId` (a negative byte
/// takes white, `OutOfBoundsStrategy.ZERO`), undyed from 16 up.
#[test]
fn a_clone_baby_takes_its_parents_colour_as_vanilla_reads_it() {
    for (parent, baby) in [
        (0u8, 0u8),
        (4, 4),
        (15, 15),
        (16, 16),
        (17, 16),
        (127, 16),
        (128, 0),
        (255, 0),
    ] {
        assert_eq!(baby_color(parent), baby, "parent colour byte {parent}");
    }
}

/// A shell's constructor never sets no-gravity: a fresh one saves no
/// `NoGravity`, however it was made (summoned, spawned, or cloned).
#[test]
fn a_fresh_shulker_saves_no_no_gravity() {
    let m = shulker();
    assert!(!m.no_gravity);
    let tag = crate::entity_nbt::mob_to_nbt(&m, [0; 4], None, None, |_| None);
    assert!(tag.get("NoGravity").is_none());
}

/// `AttributeMap.pack` lists the instances construction made in
/// attribute order: the movement_speed a ticked shell made comes before
/// the armor its peek amount made, not after it.
#[test]
fn saved_attributes_list_the_made_movement_speed_before_armor() {
    let mut m = shulker();
    m.age = 1;
    set_peek(&mut m, 100, &mut Vec::new(), &catalog());
    let tag = crate::entity_nbt::mob_to_nbt(&m, [0; 4], None, None, |_| None);
    let ids: Vec<String> = match tag.get("attributes") {
        Some(Tag::List(list)) => list
            .iter()
            .filter_map(|t| match t.get("id") {
                Some(Tag::String(s)) => Some(String::from_utf16_lossy(&s.0)),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let movement = ids
        .iter()
        .position(|id| id == "minecraft:movement_speed")
        .expect("movement_speed saved");
    let armor = ids
        .iter()
        .position(|id| id == "minecraft:armor")
        .expect("armor saved");
    assert!(movement < armor, "{ids:?}");
}

#[test]
fn opening_forgets_a_removed_transient_covered() {
    let catalog = catalog();
    for peek in [100, 0] {
        let mut m = shulker();
        let modifier = Modifier::new("minecraft:covered", 7.0, Operation::AddValue).unwrap();
        m.extra
            .live
            .edit(
                &catalog,
                &m.kind.id,
                "minecraft:armor",
                true,
                Vec::new,
                |value, observer| value.add_transient(modifier.clone(), observer),
            )
            .unwrap();
        m.extra
            .live
            .keep_transient("minecraft:armor", "minecraft:covered", Some(modifier));
        set_peek(&mut m, peek, &mut Vec::new(), &catalog);
        m.extra.live.invalidate();
        assert_eq!(armor(&m, &catalog), if peek == 0 { 20.0 } else { 0.0 });
    }
}

/// `Shulker.setPos`: a piston's push lands on the block centre, the y
/// rounded by `floor(y + 0.5)`, not left at the pushed offset.
#[test]
fn a_pushed_position_snaps_to_the_block_centre() {
    let mut m = shulker();
    m.position = Vec3::new(0.5, 4.0, 0.5);
    client_set_pos(&mut m, 0.5, 3.49, 0.5);
    assert_eq!(m.position, Vec3::new(0.5, 3.0, 0.5));
    client_set_pos(&mut m, 2.9, 3.0, -0.2);
    assert_eq!(m.position, Vec3::new(2.5, 3.0, -0.5));
}

/// A server dismount write (`setPos` off the vehicle) centres a shulker
/// that is no longer riding; a riding shulker and a pig keep the raw point.
#[test]
fn a_dismounted_shulker_is_centred_but_a_riding_one_and_a_pig_are_not() {
    let at = Vec3::new(2.9, 3.49, -0.2);
    let mut m = shulker();
    assert_eq!(server_dismount_pos(&m, at), Vec3::new(2.5, 3.0, -0.5));
    assert_eq!(
        server_dismount_pos(&m, Vec3::new(2.9, 3.5, -0.2)),
        Vec3::new(2.5, 4.0, -0.5)
    );
    m.extra.passenger = true;
    assert_eq!(server_dismount_pos(&m, at), at);
    let mut pig = shulker();
    Arc::make_mut(&mut pig.kind).species = Species::Pig;
    assert_eq!(server_dismount_pos(&pig, at), at);
}

/// `Shulker.updatePeekAmount` approaches even a negative signed byte and
/// holds there. The target can be more than one 0.05 step below zero.
#[test]
fn a_negative_peek_target_does_not_panic() {
    let mut m = shulker();
    m.extra.counter = -1;
    for _ in 0..3 {
        ease_peek(&mut m);
    }
    assert_eq!(m.anim.v[PEEK], -0.01);
    m.extra.counter = -100;
    for _ in 0..65 {
        ease_peek(&mut m);
    }
    assert_eq!(m.anim.v[PEEK], -1.0);
}

/// Shulker.setRawPeekAmount: the lid opening posts CONTAINER_OPEN and shutting
/// CONTAINER_CLOSE, for the sculk sensors and wardens nearby.
#[test]
fn the_lid_posts_container_open_and_close() {
    let posted = |events: &[MobEvent]| -> Vec<&'static str> {
        events
            .iter()
            .filter_map(|e| match e {
                MobEvent::GameEvent { event, .. } => Some(*event),
                _ => None,
            })
            .collect()
    };
    let mut m = shulker();
    let mut events = Vec::new();
    set_peek(&mut m, 30, &mut events, &catalog());
    assert_eq!(posted(&events), ["minecraft:container_open"]);
    let mut events = Vec::new();
    set_peek(&mut m, 0, &mut events, &catalog());
    assert_eq!(posted(&events), ["minecraft:container_close"]);
}

/// `Shulker.setDeltaMovement` is empty: a hit's knockback leaves the shell where it is.
#[test]
fn a_hit_does_not_move_a_shulker() {
    let mut m = shulker();
    m.on_ground = true;
    m.knockback(
        &mut crate::health::TestLevel::new(0).level(),
        0.4,
        3.0,
        -4.0,
        &Damage::of(crate::mobs::DamageKind::Thrown),
        1.0,
    );
    assert_eq!(m.velocity, Vec3::ZERO);
}

/// A shulker fixed to a block face.
pub(super) fn shulker() -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:shulker".into();
    k.species = Species::Shulker;
    k.max_head_y_rot = 180.0;
    k.attributes = Arc::new(
        [
            ("minecraft:armor".into(), 0.0),
            ("minecraft:armor_toughness".into(), 0.0),
        ]
        .into_iter()
        .collect(),
    );
    // EntityTypes.SHULKER: sized(1.0F, 1.0F).eyeHeight(0.5F).
    k.width = 1.0;
    k.height = 1.0;
    k.eye_height = 0.5;
    let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
    m.extra.variant3 = 2;
    m
}

/// A box query over many mobs (a boat's) tests their positions against
/// `BoxReach` first. It has to reach an open lid on every face:
/// `makeBoundingBox` grows the shell a block out from its position,
/// sideways or below it too.
#[test]
fn box_reach_reaches_an_open_lid_on_every_face() {
    for face in 0..6u8 {
        let mut m = shulker();
        m.position = Vec3::new(0.5, 4.0, 0.5);
        m.extra.variant3 = face;
        m.anim.v[PEEK] = 1.0;
        let reach = crate::mobs::BoxReach::of(std::slice::from_ref(&m));
        // A small box near the lid's far end, 1.4 out from the shell's
        // centre, where only the open lid reaches.
        let s = face_step(opposite(face)).map(f64::from);
        let tip = Vec3::new(0.5 + s[0] * 1.4, 4.5 + s[1] * 1.4, 0.5 + s[2] * 1.4);
        let area = Aabb::new(
            Vec3::new(tip.x - 0.05, tip.y - 0.05, tip.z - 0.05),
            Vec3::new(tip.x + 0.05, tip.y + 0.05, tip.z + 0.05),
        );
        assert!(
            m.bounds().intersects(area),
            "face {face}: the lid reaches {tip:?}"
        );
        assert!(
            reach.may_meet(&m, area),
            "face {face}: the reach misses the lid"
        );
    }
}

/// `Shulker.hurtServer` returns false for an `AbstractArrow` while
/// `isClosed` (raw peek 0). A thrown trident is one. An open shell takes
/// the same arrow.
#[test]
fn a_closed_shell_refuses_an_arrow() {
    let mut fixture = crate::health::TestLevel::new(0);
    let attack = crate::health::Attack {
        projectile: Some(2),
        projectile_is_arrow: true,
        ..Default::default()
    };
    let mut level = fixture.level().attacked_by(&attack);
    for kind in [
        super::super::DamageKind::Arrow,
        super::super::DamageKind::Trident,
    ] {
        let source = Damage::of(kind);
        let mut closed = shulker();
        closed.extra.counter = 0;
        let health = closed.health;
        assert!(
            !closed.damage_projectile(&mut level, 2.0, source, None, [0.0, 1.0]),
            "a closed shell rejects {kind:?}"
        );
        assert_eq!(closed.health, health);
        let mut open = shulker();
        open.extra.counter = 30;
        assert!(open.damage_projectile(&mut level, 2.0, source, None, [0.0, 1.0]));
        assert!(open.health < health);
    }
}

#[test]
fn a_move_packet_starts_the_teleport_slide() {
    // Shulker.createInterpolationHandler is NO_OP, so the packet's end
    // position is setPos. The slide is armed there, from the block before
    // the packet, and client_tick only counts it down.
    let mut m = shulker();
    m.age = 10;
    m.position = Vec3::new(0.5, 0.0, 0.5);
    m.previous = m.position;
    client_set_pos(&mut m, 3.2, 1.0, 0.4);
    assert_eq!(m.position, Vec3::new(3.5, 1.0, 0.5));
    assert_eq!(m.previous, m.position);
    assert_eq!(m.extra.scratch[0], 6);
    assert_eq!(render_offset(&m, 0.0), glam::DVec3::new(-3.0, -1.0, 0.0));
    client_tick(&mut m);
    assert_eq!(m.extra.scratch[0], 5);
    // A tick with no new packet does not look at previous and re-arm.
    m.previous = Vec3::new(80.0, 0.0, 0.0);
    client_tick(&mut m);
    assert_eq!(m.extra.scratch[0], 4);
}

#[test]
fn a_riding_shulker_closes_its_lid_but_does_not_slide() {
    // Shulker.setPos on a passenger: the exact position, the peek set to
    // 0 on a block change, and no clientSideTeleportInterpolation.
    let mut m = shulker();
    m.age = 10;
    m.extra.passenger = true;
    m.extra.counter = 30;
    m.position = Vec3::new(0.5, 0.0, 0.5);
    client_set_pos(&mut m, 2.25, 0.4, 0.5);
    assert_eq!(m.position, Vec3::new(2.25, 0.4, 0.5));
    assert_eq!(m.extra.counter, 0);
    assert_eq!(m.extra.scratch[0], 0);
    assert_eq!(render_offset(&m, 0.0), glam::DVec3::ZERO);
}

/// `ShulkerDefenseAttackGoal`: only a shulker on a team takes a monster as its target, never
/// one on its own team (`TargetingConditions.test`: `isAlliedTo`), and only within 4 blocks
/// along its attach axis (`getTargetSearchArea`).
#[test]
#[ignore = "daily"]
fn a_shulker_on_a_team_targets_monsters_off_its_team() {
    let mut board = crate::scoreboard::Scoreboard::default();
    board.add_team("guards");
    board.add_team("raiders");
    let picks = |zombie_at: Vec3, own: Option<&str>, zombies: Option<&str>| {
        let mut zombie = Mob::new(2, kind(), zombie_at, 0.0);
        let k = Arc::make_mut(&mut zombie.kind);
        k.species = Species::Zombie;
        k.category = "monster".into();
        let seen = [zombie.seen(None, &crate::items::Items::empty())];
        let mut found = None;
        assert!(crate::mobs::world::with_test_world(&seen, |world, _| {
            let mut w = world.clone();
            let team =
                |name: Option<&str>| name.and_then(|n| board.teams.iter().find(|t| t.name == n));
            w.teams = Arc::new(crate::mobs::Teams {
                player: None,
                mobs: [(1, team(own)), (2, team(zombies))]
                    .into_iter()
                    .filter_map(|(id, t)| Some((id, t?)))
                    .collect(),
            });
            let mut m = shulker();
            m.position = Vec3::new(0.5, 64.0, 0.5);
            m.attrs.follow_range = 16.0;
            let mut goal = defense_goal();
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            let mut cx = Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            // The goal looks one tick in five (`reducedTickDelay(10)`).
            if (0..200).any(|_| goal.can_use(&mut m, &mut cx)) {
                goal.start(&mut m, &mut cx);
                found = m.ai.target;
            }
        }));
        found
    };
    let beside = Vec3::new(6.5, 64.0, 0.5);
    assert_eq!(picks(beside, Some("guards"), None), Some(Who::Mob(2)));
    assert_eq!(
        picks(beside, Some("guards"), Some("raiders")),
        Some(Who::Mob(2))
    );
    assert_eq!(picks(beside, None, None), None, "no team, no defense");
    assert_eq!(
        picks(beside, Some("guards"), Some("guards")),
        None,
        "an ally"
    );
    // Attached to a north face (`variant3` 2): 4 deep along z, 16 along x and y.
    assert_eq!(picks(Vec3::new(0.5, 64.0, 7.5), Some("guards"), None), None);
    assert_eq!(
        picks(Vec3::new(0.5, 64.0, 4.5), Some("guards"), None),
        Some(Who::Mob(2))
    );
}

#[test]
#[ignore = "daily"]
fn loaded_rotation_survives_a_shulker_tick() {
    assert!(crate::mobs::world::with_test_world(&[], |world, _| {
        let mut m = shulker();
        m.yaw = 73.0;
        m.head_pitch = -24.0;
        register(&mut m);
        tick(&mut m, world, &mut Vec::new());
        assert_eq!([m.yaw, m.head_pitch], [73.0, -24.0]);
    }));
}

#[test]
fn the_body_stays_square_while_the_head_turns() {
    // Shulker.recreateFromPacket sets the body rotation to 0 and
    // Shulker.ShulkerBodyRotationControl.clientTick is empty, so the
    // shulker's body never turns: it stays square to the block it is
    // fixed to and only its head turns (#1661).
    let mut m = shulker();
    m.yaw = 90.0;
    m.head_yaw = 90.0;
    // It moved, so a body that follows the mob would turn with it.
    m.previous = Vec3::new(1.0, 0.0, 0.0);
    m.body_rotation_tick();
    assert_eq!(
        m.body_yaw, 0.0,
        "the shulker's body stays square to the block"
    );
    assert_eq!(m.previous_body_yaw, 0.0);
    // A mob that moves turns its body to where it goes.
    let mut other = Mob::new(2, kind(), Vec3::ZERO, 0.0);
    other.yaw = 90.0;
    other.previous = Vec3::new(1.0, 0.0, 0.0);
    other.body_rotation_tick();
    assert_eq!(other.body_yaw, 90.0);
}

#[test]
fn the_head_turns_to_its_target() {
    // ShulkerLookControl.clampHeadRotationToBody does nothing, so the
    // head is not clamped to the square body: it turns to the target.
    let mut m = shulker();
    m.ai.look.kind = LookKind::Shulker;
    for _ in 0..20 {
        // A goal keeps the look up to date every tick.
        m.ai.look.set_look_at([5.0, 0.0, 0.0], 10.0, 10.0);
        m.look_control_tick();
    }
    assert!(
        m.head_yaw.abs() > 45.0,
        "the head turns to the target, not back to the square body"
    );
    assert_eq!(m.body_yaw, 0.0);
}

#[test]
fn an_open_shell_on_the_floor_stands_taller() {
    // Shulker.getDefaultDimensions: a shell on Direction.DOWN (attach
    // face 0) with currentPeekAmount p is `scale(1, 1 + p)` of its
    // 1 x 1 x 0.5 box — the width is untouched, the height and the eyes
    // grow. A client eases the peek 0.05 a tick towards the synced raw
    // peek, 100 while ShulkerAttackGoal holds the lid open.
    let mut m = shulker();
    m.extra.variant3 = DOWN;
    m.extra.counter = 100;
    for _ in 0..10 {
        client_tick(&mut m);
    }
    assert!((m.anim.v[PEEK] - 0.5).abs() < 1e-6, "{}", m.anim.v[PEEK]);
    let (w, h, e) = m.dims();
    assert!(
        (w - 1.0).abs() < 1e-9 && (h - 1.5).abs() < 1e-5 && (e - 0.75).abs() < 1e-5,
        "a half open shell is 1 x 1.5 with its eyes at 0.75: {w} x {h} x {e}"
    );
    // The culling (and the eye height) use `height`; the collision box
    // is `bounds_at` (`Shulker.makeBoundingBox`), not built from it.
    assert!((f64::from(m.height()) - 1.5).abs() < 1e-5, "{}", m.height());
}

#[test]
fn only_a_shell_on_the_floor_grows() {
    // Every other attach face keeps the plain 1 x 1 x 0.5 box, however
    // far the lid opens.
    for face in [1u8, 2, 3, 4, 5] {
        let mut m = shulker();
        m.extra.variant3 = face;
        m.extra.counter = 100;
        for _ in 0..20 {
            client_tick(&mut m);
        }
        assert_eq!(m.anim.v[PEEK], 1.0);
        let (w, h, e) = m.dims();
        assert!(
            (w - 1.0).abs() < 1e-9 && (h - 1.0).abs() < 1e-9 && (e - 0.5).abs() < 1e-9,
            "a shell on face {face} stays 1 x 1: {w} x {h} x {e}"
        );
    }
    // A closed one on the floor does not grow either.
    let mut m = shulker();
    m.extra.variant3 = DOWN;
    let (_, h, _) = m.dims();
    assert!((h - 1.0).abs() < 1e-9, "{h}");
}
