//! `EntityRef::attachment_point` against the points vanilla's classes hold.
use super::interactions::RemoteInteraction;
use super::minecarts::{CartKind, Minecart};
use super::native_client_session::tests::logged_client;
use super::native_entity_refs::tests::{with_client_game, with_game};
use horizon_client::{chunk::Chunk, mobs::Mob, motion::PlayerMotion, pose::Pose};
use horizon_core::geometry::Vec3;
use horizon_core::nbt::{Compound, Tag};
use mod_api::EntityAttachment::{NameTag, Passenger, Vehicle, WardenChest};
use std::sync::Arc;

/// Every mob size with a point off its fallback, as `EntityType.getDimensions()` and each class's
/// `BABY_DIMENSIONS` hold it in 26.4.1: the type, whether a baby, its seats, and the heights of its
/// vehicle, name tag and chest points. The baby donkey, mule and sniffer build theirs from the
/// type's.
type Row = (&'static str, bool, &'static [[f64; 3]], [f64; 3]);
#[rustfmt::skip]
const LISTED: &[Row] = &[
    ("allay", false, &[[0.0, 0.6, 0.0]], [-0.04, 0.6, 0.3]),
    ("bogged", false, &[[0.0, 1.99, 0.0]], [0.7, 1.99, 0.995]),
    ("cat", false, &[[0.0, 0.5125, 0.0]], [0.0, 0.7, 0.35]),
    ("chicken", false, &[[0.0, 0.7, -0.1]], [0.0, 0.7, 0.35]),
    ("cow", false, &[[0.0, 1.36875, 0.0]], [0.0, 1.4, 0.7]),
    ("donkey", false, &[[0.0, 1.1125, 0.0]], [0.0, 1.5, 0.75]),
    ("drowned", false, &[[0.0, 2.0125, 0.0]], [0.7, 1.95, 0.975]),
    ("elder_guardian", false, &[[0.0, 2.350625, 0.0]], [0.0, 1.9975, 0.99875]),
    ("enderman", false, &[[0.0, 2.80625, 0.0]], [0.0, 2.9, 1.45]),
    ("endermite", false, &[[0.0, 0.2375, 0.0]], [0.0, 0.3, 0.15]),
    ("evoker", false, &[[0.0, 2.0, 0.0]], [0.6, 1.95, 0.975]),
    ("fox", false, &[[0.0, 0.6375, -0.25]], [0.0, 0.7, 0.35]),
    ("frog", false, &[[0.0, 0.375, -0.25]], [0.0, 0.5, 0.25]),
    ("frostbite", false, &[[0.0, 2.0125, 0.0]], [0.7, 1.95, 0.975]),
    ("ghast", false, &[[0.0, 4.0625, 0.0]], [-0.5, 4.0, 2.0]),
    ("giant", false, &[[0.0, 12.0, 0.0]], [3.75, 12.0, 6.0]),
    ("goat", false, &[[0.0, 1.1125, 0.0]], [0.0, 1.3, 0.65]),
    ("guardian", false, &[[0.0, 0.975, 0.0]], [0.0, 0.85, 0.425]),
    ("happy_ghast", false, &[[0.0, 4.0, 1.7], [-1.7, 4.0, 0.0], [0.0, 4.0, -1.7], [1.7, 4.0, 0.0]], [-0.5, 4.0, 2.0]),
    ("hoglin", false, &[[0.0, 1.49375, 0.0]], [0.0, 1.4, 0.7]),
    ("horse", false, &[[0.0, 1.44375, 0.0]], [0.0, 1.6, 0.8]),
    ("husk", false, &[[0.0, 2.075, 0.0]], [0.7, 1.95, 0.975]),
    ("illusioner", false, &[[0.0, 2.0, 0.0]], [0.6, 1.95, 0.975]),
    ("llama", false, &[[0.0, 1.37, -0.3]], [0.0, 1.87, 0.935]),
    ("mannequin", false, &[[0.0, 1.8, 0.0]], [0.6, 1.8, 0.9]),
    ("mooshroom", false, &[[0.0, 1.36875, 0.0]], [0.0, 1.4, 0.7]),
    ("mule", false, &[[0.0, 1.2125, 0.0]], [0.0, 1.6, 0.8]),
    ("nautilus", false, &[[0.0, 1.1375, 0.0]], [0.0, 0.95, 0.475]),
    ("ocelot", false, &[[0.0, 0.6375, 0.0]], [0.0, 0.7, 0.35]),
    ("parched", false, &[[0.0, 1.99, 0.0]], [0.7, 1.99, 0.995]),
    ("parrot", false, &[[0.0, 0.4625, 0.0]], [0.0, 0.9, 0.45]),
    ("phantom", false, &[[0.0, 0.3375, 0.0]], [0.125, 0.5, 0.25]),
    ("pig", false, &[[0.0, 0.86875, 0.0]], [0.0, 0.9, 0.45]),
    ("piglin", false, &[[0.0, 2.0125, 0.0]], [0.7, 1.95, 0.975]),
    ("piglin_brute", false, &[[0.0, 2.0125, 0.0]], [0.7, 1.95, 0.975]),
    ("pillager", false, &[[0.0, 2.0, 0.0]], [0.6, 1.95, 0.975]),
    ("ravager", false, &[[0.0, 2.2625, -0.0625]], [0.0, 2.2, 1.1]),
    ("sheep", false, &[[0.0, 1.2375, 0.0]], [0.0, 1.3, 0.65]),
    ("silverfish", false, &[[0.0, 0.2375, 0.0]], [0.0, 0.3, 0.15]),
    ("skeleton", false, &[[0.0, 1.99, 0.0]], [0.7, 1.99, 0.995]),
    ("skeleton_horse", false, &[[0.0, 1.31875, 0.0]], [0.0, 1.6, 0.8]),
    ("sniffer", false, &[[0.0, 2.09375, 0.0]], [0.0, 2.05, 0.875]),
    ("spider", false, &[[0.0, 0.765, 0.0]], [0.0, 0.9, 0.45]),
    ("stray", false, &[[0.0, 1.99, 0.0]], [0.7, 1.99, 0.995]),
    ("trader_llama", false, &[[0.0, 1.37, -0.3]], [0.0, 1.87, 0.935]),
    ("turtle", false, &[[0.0, 0.55625, -0.25]], [0.0, 0.4, 0.2]),
    ("vex", false, &[[0.0, 0.7375, 0.0]], [-0.04, 0.8, 0.4]),
    ("vindicator", false, &[[0.0, 2.0, 0.0]], [0.6, 1.95, 0.975]),
    ("warden", false, &[[0.0, 3.15, 0.0]], [0.0, 2.9, 1.6]),
    ("witch", false, &[[0.0, 2.2625, 0.0]], [0.0, 1.95, 0.975]),
    ("wither_skeleton", false, &[[0.0, 2.4, 0.0]], [0.875, 2.4, 1.2]),
    ("wolf", false, &[[0.0, 0.81875, -0.0625]], [0.0, 0.85, 0.425]),
    ("zoglin", false, &[[0.0, 1.49375, 0.0]], [0.0, 1.4, 0.7]),
    ("zombie", false, &[[0.0, 2.0125, 0.0]], [0.7, 1.95, 0.975]),
    ("zombie_horse", false, &[[0.0, 1.31875, 0.0]], [0.0, 1.6, 0.8]),
    ("zombie_nautilus", false, &[[0.0, 1.1375, 0.0]], [0.0, 0.95, 0.475]),
    ("zombie_villager", false, &[[0.0, 2.125, 0.0]], [0.7, 1.95, 0.975]),
    ("zombified_piglin", false, &[[0.0, 2.0, 0.0]], [0.7, 1.95, 0.975]),
    ("axolotl", true, &[[0.0, 0.1875, 0.0]], [0.0, 0.21, 0.105]),
    ("chicken", true, &[[0.0, 0.375, 0.0]], [0.0, 0.4, 0.2]),
    ("cow", true, &[[0.0, 0.75, 0.0]], [0.0, 0.7, 0.35]),
    ("mooshroom", true, &[[0.0, 0.75, 0.0]], [0.0, 0.7, 0.35]),
    ("dolphin", true, &[[0.0, 0.3125, 0.0]], [0.0, 0.39, 0.195]),
    ("horse", true, &[[0.0, 1.0325, 0.0]], [0.0, 1.12, 0.56]),
    ("llama", true, &[[0.0, 0.81, -0.15]], [0.0, 0.935, 0.4675]),
    ("trader_llama", true, &[[0.0, 0.81, -0.15]], [0.0, 0.935, 0.4675]),
    ("skeleton_horse", true, &[[0.0, 0.945, 0.0]], [0.0, 1.12, 0.56]),
    ("zombie_horse", true, &[[0.0, 0.945, 0.0]], [0.0, 1.12, 0.56]),
    ("cat", true, &[[0.0, 0.3125, 0.0]], [0.0, 0.35, 0.175]),
    ("ocelot", true, &[[0.0, 0.3125, 0.0]], [0.0, 0.35, 0.175]),
    ("fox", true, &[[0.0, 0.375, 0.0]], [0.0, 0.42, 0.21]),
    ("goat", true, &[[0.0, 0.53125, 0.0]], [0.0, 0.65, 0.325]),
    ("happy_ghast", true, &[[0.0, 0.95, 0.40375], [-0.40375, 0.95, 0.0], [0.0, 0.95, -0.40375], [0.40375, 0.95, 0.0]], [-0.11875, 0.95, 0.475]),
    ("nautilus", true, &[[0.0, 0.5, 0.0]], [0.0, 0.475, 0.2375]),
    ("panda", true, &[[0.0, 0.5625, 0.0]], [0.0, 0.625, 0.3125]),
    ("pig", true, &[[0.0, 0.5, 0.0]], [0.0, 0.45, 0.225]),
    ("polar_bear", true, &[[0.0, 0.625, 0.0]], [0.0, 0.7, 0.35]),
    ("sheep", true, &[[0.0, 0.5625, 0.0]], [0.0, 0.65, 0.325]),
    ("turtle", true, &[[0.0, 0.12, -0.075]], [0.0, 0.12, 0.06]),
    ("wolf", true, &[[0.0, 0.4375, 0.0]], [0.0, 0.425, 0.2125]),
    ("strider", true, &[[0.0, 0.65625, 0.0]], [0.0, 0.85, 0.425]),
    ("zoglin", true, &[[0.0, 0.875, 0.0]], [0.0, 0.85, 0.425]),
    ("hoglin", true, &[[0.0, 0.875, 0.0]], [0.0, 0.85, 0.425]),
    ("piglin", true, &[[0.0, 0.98, 0.0]], [0.1875, 0.98, 0.49]),
    ("drowned", true, &[[0.0, 0.98, 0.0]], [0.1875, 0.98, 0.49]),
    ("husk", true, &[[0.0, 0.98, 0.0]], [0.1875, 0.98, 0.49]),
    ("frostbite", true, &[[0.0, 0.98, 0.0]], [0.1875, 0.98, 0.49]),
    ("zombie", true, &[[0.0, 0.98, 0.0]], [0.1875, 0.98, 0.49]),
    ("zombie_villager", true, &[[0.0, 0.98, 0.0]], [0.125, 0.98, 0.49]),
    ("zombified_piglin", true, &[[0.0, 0.98, 0.0]], [0.1875, 0.98, 0.49]),
    ("donkey", true, &[[0.0, 0.765625, -0.15625]], [0.0, 0.75, 0.375]),
    ("mule", true, &[[0.0, 0.815625, -0.15625]], [0.0, 0.8, 0.4]),
    ("sniffer", true, &[[0.0, 1.046875, 0.0]], [0.0, 1.025, 0.4375]),
];

fn near(got: Option<[f64; 3]>, want: [f64; 3], what: &str) {
    let got = got.unwrap_or_else(|| panic!("{what}: no point"));
    for (g, w) in got.iter().zip(want) {
        assert!((g - w).abs() < 2.0e-6, "{what}: {got:?} is not {want:?}");
    }
}

/// Each type's own points in the order its riders take them, at its scale and turned with it, and
/// `None` past the last. Every other mob has the fallbacks: the top, the feet and the middle
/// of its box.
#[test]
#[ignore = "daily"]
fn every_mob_answers_its_sizes_own_points() {
    with_game(|game| {
        let kinds = game.res.mob_types();
        let mut ids: Vec<String> = kinds
            .keys()
            .filter(|k| !k.ends_with(":player"))
            .cloned()
            .collect();
        ids.sort();
        let kinds: Vec<_> = ids.iter().map(|id| kinds[id].clone()).collect();
        let mut seen = 0;
        for kind in kinds {
            for baby in [false, true] {
                let mut mob = Mob::new(40, kind.clone(), Vec3::new(2.5, 64.0, 3.5), 0.0);
                mob.extra.age = if baby { -24000 } else { 0 };
                if mob.is_baby() != baby {
                    continue;
                }
                game.mobs.clear();
                game.mobs.push(mob);
                let entity = game.entity(40).unwrap();
                for scale in [1.0_f32, 2.0] {
                    game.mobs[0].extra.model_scale = scale;
                    // A type can cap it (`LivingEntity.sanitizeScale`).
                    let by = f64::from(game.mobs[0].model_scale());
                    let [_, height] = game.entity_dimensions(entity).unwrap();
                    let name = kind.id.trim_start_matches("minecraft:");
                    let listed = LISTED.iter().find(|r| r.0 == name && r.1 == baby);
                    let top = [[0.0, height / by, 0.0]];
                    let rest = [0.0, height / by, height / by / 2.0];
                    let (seats, [vehicle, tag, chest]) =
                        listed.map_or((&top[..], rest), |r| (r.2, r.3));
                    seen += usize::from(listed.is_some());
                    let point = |a, i| game.entity_attachment_point(entity, a, i);
                    let what = format!("{name}, baby {baby}, scale {scale}");
                    for (i, seat) in seats.iter().enumerate() {
                        near(point(Passenger, i as u32), seat.map(|c| c * by), &what);
                    }
                    assert_eq!(point(Passenger, seats.len() as u32), None, "{what}");
                    for (a, y) in [(Vehicle, vehicle), (NameTag, tag), (WardenChest, chest)] {
                        near(point(a, 0), [0.0, y * by, 0.0], &what);
                        assert_eq!(point(a, 1), None, "{what}");
                    }
                }
            }
        }
        assert_eq!(seen, LISTED.len() * 2, "every listed size was read");
    });
}

/// The pose and state change the points: `SLEEPING_DIMENSIONS`, a warden underground, a digging
/// sniffer, a leaping goat, a phantom's size. A camel sits its riders itself, so its size's seat is
/// the top of its box. A yaw of 90 degrees turns south to west.
#[test]
#[ignore = "daily"]
fn points_follow_the_pose_and_the_yaw() {
    with_game(|game| {
        let point = |game: &mut super::Game<'_>, kind: &str, a, edit: &dyn Fn(&mut Mob)| {
            let kind = game.res.mob_types()[kind].clone();
            let mut mob = Mob::new(40, kind, Vec3::new(2.5, 64.0, 3.5), 0.0);
            edit(&mut mob);
            game.mobs.clear();
            game.mobs.push(mob);
            let entity = game.entity(40).unwrap();
            game.entity_attachment_point(entity, a, 0)
        };
        let pose = |pose: mod_api::Pose| move |m: &mut Mob| m.extra.pose = pose.id() as u8;
        let sleeps = pose(mod_api::Pose::Sleeping);
        near(
            point(game, "minecraft:zombie", Vehicle, &sleeps),
            [0.0; 3],
            "asleep",
        );
        near(
            point(game, "minecraft:zombie", Passenger, &sleeps),
            [0.0, 0.2, 0.0],
            "asleep",
        );
        near(
            point(game, "minecraft:sniffer", NameTag, &sleeps),
            [0.0, 0.2, 0.0],
            "asleep",
        );
        let leaps = pose(mod_api::Pose::LongJumping);
        near(
            point(game, "minecraft:goat", Passenger, &leaps),
            [0.0, 0.77875, 0.0],
            "leaping",
        );
        near(
            point(game, "minecraft:goat", NameTag, &leaps),
            [0.0, 0.91, 0.0],
            "leaping",
        );
        let big = |m: &mut Mob| m.extra.size = 2;
        near(
            point(game, "minecraft:phantom", Passenger, &big),
            [0.0, 0.43875, 0.0],
            "size 2",
        );
        near(
            point(game, "minecraft:phantom", Vehicle, &big),
            [0.0, 0.1625, 0.0],
            "size 2",
        );
        let as_is = |_: &mut Mob| {};
        near(
            point(game, "minecraft:camel", Passenger, &as_is),
            [0.0, 2.375, 0.0],
            "camel",
        );
        let west = |m: &mut Mob| m.yaw = 90.0;
        near(
            point(game, "minecraft:happy_ghast", Passenger, &west),
            [-1.7, 4.0, 0.0],
            "west",
        );
        near(
            point(game, "minecraft:llama", Passenger, &west),
            [0.3, 1.37, 0.0],
            "west",
        );
    });
}

/// Riders are seated on the same points: a state's size, a baby's and a scale move both.
#[test]
#[ignore = "daily"]
fn riders_sit_on_the_points_a_mod_reads() {
    use horizon_client::mobs::riders;
    with_game(|game| {
        let edits: [(&str, usize, &dyn Fn(&mut Mob)); 7] = [
            ("sniffer", 0, &|m| m.extra.age = -24000),
            ("polar_bear", 0, &|m| m.extra.age = -24000),
            ("phantom", 0, &|m| m.extra.size = 3),
            ("goat", 0, &|m| {
                m.extra.pose = mod_api::Pose::LongJumping.id() as u8;
            }),
            ("happy_ghast", 2, &|m| m.extra.age = -24000),
            ("happy_ghast", 1, &|m| m.extra.model_scale = 0.5),
            ("happy_ghast", 3, &|_| {}),
        ];
        for (name, seat, edit) in edits {
            let kind = game.res.mob_types()[&format!("minecraft:{name}")].clone();
            let mut mob = Mob::new(40, kind, Vec3::new(2.5, 64.0, 3.5), 0.0);
            edit(&mut mob);
            game.mobs.clear();
            game.mobs.push(mob);
            let entity = game.entity(40).unwrap();
            let mob = &game.mobs[0];
            let read = game.entity_attachment_point(entity, Passenger, seat as u32);
            near(read, riders::passenger_attachment_at(mob, seat), name);
            let read = game.entity_attachment_point(entity, Vehicle, 0);
            let hangs = riders::vehicle_attachment(mob, f32::INFINITY);
            near(read, [0.0, hangs, 0.0], name);
        }
    });
}

/// On a client the local player answers by its predicted pose and a tracked mob by this client's
/// copy; on the server so do entities that aren't mobs. A removed entity has no points.
#[test]
#[ignore = "daily"]
fn both_sides_and_every_kind_answer() {
    with_client_game(|game| {
        let _server = logged_client(game);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let me = game.local_player().unwrap().entity();
        for (pose, vehicle, height) in [
            (Pose::Standing, 0.6, 1.8),
            (Pose::Crouching, 0.6, 1.5),
            (Pose::Swimming, 0.0, 0.6),
        ] {
            game.player.as_mut().unwrap().set_pose(pose).unwrap();
            let host = &*game as &dyn mod_api::ClientHost;
            for (a, y) in [
                (Vehicle, vehicle),
                (NameTag, height),
                (WardenChest, height / 2.0),
            ] {
                near(me.attachment_point(host, a, 0), [0.0, y, 0.0], "player");
            }
            assert_eq!(me.attachment_point(host, Passenger, 1), None);
        }
        game.spawn_entity(20, 20, "minecraft:enderman", [4.0, 0.0, 0.0], [0.0; 3]);
        let enderman = game.entity(20).unwrap();
        let host = &*game as &dyn mod_api::ClientHost;
        near(
            enderman.attachment_point(host, Passenger, 0),
            [0.0, 2.80625, 0.0],
            "copy",
        );
        for (id, kind, height) in [
            (21, "minecraft:text_display", 0.0),
            (22, "minecraft:marker", 0.0),
            (23, "minecraft:interaction", 1.0),
            (24, "minecraft:end_crystal", 2.0),
            (25, "minecraft:item_frame", 0.5),
            (26, "minecraft:painting", 0.5),
        ] {
            game.spawn_entity(id, id as u128, kind, [4.0, 0.0, 0.0], [0.0; 3]);
            if kind == "minecraft:interaction" {
                let interaction = RemoteInteraction::new([4.0, 0.0, 0.0]);
                game.interactions.insert(id, interaction);
            }
            at_height(game, id as u32, height, kind);
        }
    });
    with_game(|game| {
        game.carts.push(Minecart::new(
            41,
            CartKind::Rideable,
            Vec3::new(0.5, 64.0, 0.5),
        ));
        let cart = game.entity(41).unwrap();
        for (a, y) in [
            (Passenger, 0.1875),
            (Vehicle, 0.0),
            (NameTag, 0.7),
            (WardenChest, 0.35),
        ] {
            near(
                game.entity_attachment_point(cart, a, 0),
                [0.0, y, 0.0],
                "minecart",
            );
        }
        game.carts.clear();
        assert_eq!(game.entity_attachment_point(cart, NameTag, 0), None);

        let dimension = game.dim.id().to_owned();
        let chunk = Chunk::empty(0, 0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        for (kind, height) in [
            ("minecraft:text_display", 0.0),
            ("minecraft:marker", 0.0),
            ("minecraft:interaction", 3.0),
            ("minecraft:end_crystal", 2.0),
            ("minecraft:evoker_fangs", 0.8),
            ("minecraft:ominous_item_spawner", 0.25),
        ] {
            let mut tag = Compound::new();
            tag.insert("height".into(), Tag::Float(3.0_f32.to_bits()));
            let id = game.summon(&dimension, kind, [1.5, 70.0, 1.5], tag);
            // A kind no command target stands for has the id given out last.
            at_height(game, id.unwrap_or(game.next_entity), height, kind);
        }
        let mut dragon = super::dragon::Dragon::new(Vec3::new(0.0, 80.0, 0.0), 0.0, 0);
        dragon.id = 200;
        game.dragon.replace(dragon);
        let dragon = game.entity(200).unwrap();
        for (a, y) in [
            (Passenger, 3.0),
            (Vehicle, 0.0),
            (NameTag, 8.0),
            (WardenChest, 4.0),
        ] {
            near(
                game.entity_attachment_point(dragon, a, 0),
                [0.0, y, 0.0],
                "dragon",
            );
        }
        // `EnderDragon.head` is `new EnderDragonPart(this, "head", 1.0F, 1.0F)`.
        at_height(game, 201, 1.0, "the dragon's head");
    });
}

/// The entity has the fallback points of a size `height` tall.
fn at_height(game: &super::Game<'_>, id: u32, height: f64, what: &str) {
    let entity = game.entity(id).expect(what);
    for (a, y) in [
        (Passenger, height),
        (Vehicle, 0.0),
        (NameTag, height),
        (WardenChest, height / 2.0),
    ] {
        near(
            game.entity_attachment_point(entity, a, 0),
            [0.0, y, 0.0],
            what,
        );
        assert_eq!(game.entity_attachment_point(entity, a, 1), None, "{what}");
    }
}
