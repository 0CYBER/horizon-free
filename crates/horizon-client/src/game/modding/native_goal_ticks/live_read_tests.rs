use super::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_core::geometry::Vec3;

struct OneMob<'a>(&'a Mob);
impl mobs::LiveMobs for OneMob<'_> {
    fn find(&self, id: u32) -> Option<&Mob> {
        (self.0.id == id).then_some(self.0)
    }

    fn for_each(&self, visitor: &mut dyn FnMut(&Mob)) {
        visitor(self.0);
    }
}

#[test]
#[ignore = "daily"]
fn scoped_host_reads_live_other_mob_before_stale_snapshot() {
    with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut actor = Mob::new(9001, kind.clone(), Vec3::ZERO, 0.0);
        let mut other = Mob::new(9002, kind.clone(), Vec3::ZERO, 0.0);
        let stale = Mob::new(9003, kind, Vec3::ZERO, 0.0);
        let snapshot = [
            crate::game::creatures::seen(&other, game.level.player_uuid, game.items()),
            crate::game::creatures::seen(&stale, game.level.player_uuid, game.items()),
        ];
        other.yaw = 37.0;
        other.head_pitch = -12.0;
        other.extra.model_scale = 2.0;
        other.attrs.max_health = 73.0;
        other.last_hurt_mob = Some((actor.id, 23));
        actor.last_hurt_mob = Some((other.id, 29));
        let live = OneMob(&other);
        let mut world = game.mob_world_base(&snapshot);
        world.goal_host = Some(game);
        world.live_mobs = Some(&live);
        let epoch = game.native_lifecycle.epoch().unwrap();
        let entity = EntityRef::new(epoch, other.id);
        let context = GoalCx {
            m: &mut actor,
            w: &world,
            host: game,
            blows: None,
            refused: Default::default(),
        };
        assert_eq!(entity.rotation(&context), Some([37.0, -12.0]));
        assert_eq!(LivingRef::new(entity).max_health(&context), Some(73.0));
        let seat = EntityAttachment::Passenger;
        for (mob, height) in [(entity, 4.025), (context.mob_handle().entity(), 2.0125)] {
            let [_, y, _] = mob.attachment_point(&context, seat, 0).unwrap();
            assert_eq!(y as f32, height);
        }
        let own = context.mob_handle().entity();
        assert_eq!(
            LivingRef::new(own).last_hurt_mob(&context),
            Some((entity, 29))
        );
        assert_eq!(
            LivingRef::new(entity).last_hurt_mob(&context),
            Some((own, 23))
        );
        assert!(context.lookup_entity(other.id).is_some());
        assert!(context.lookup_entity(stale.id).is_none());
        assert!(context.lookup_entity(9999).is_none());
    });
}

/// Inside a goal too, `LivingEntity.isBaby` goes by the type as well as the
/// age: the ticking mob is of a content type with `"baby": true`, the other
/// one a frog, which vanilla never lets be a baby (`Frog.canBeABaby`).
#[test]
#[ignore = "daily"]
fn scoped_host_living_baby_goes_by_the_type_as_well_as_the_age() {
    with_game(|game| {
        let mut always_baby = game.res.mob_types()["minecraft:creeper"].clone();
        std::sync::Arc::make_mut(&mut always_baby).always_baby = true;
        let mut actor = Mob::new(9001, always_baby, Vec3::ZERO, 0.0);
        let frog = game.res.mob_types()["minecraft:frog"].clone();
        let mut other = Mob::new(9002, frog, Vec3::ZERO, 0.0);
        other.extra.age = -24000;
        let live = OneMob(&other);
        let mut world = game.mob_world_base(&[]);
        world.goal_host = Some(game);
        world.live_mobs = Some(&live);
        let context = GoalCx {
            m: &mut actor,
            w: &world,
            host: game,
            blows: None,
            refused: Default::default(),
        };
        let own = context.mob_handle().living();
        let other = LivingRef::new(context.lookup_entity(9002).unwrap());
        assert_eq!(
            (own.baby(&context), other.baby(&context)),
            (Some(true), Some(false))
        );
    });
}

#[test]
#[ignore = "daily"]
fn scoped_host_reads_follow_the_types_that_answer_for_themselves() {
    with_game(|game| {
        let mob = |kind: &str| Mob::new(9001, game.res.mob_types()[kind].clone(), Vec3::ZERO, 0.0);
        let mut other = mob("minecraft:zombie");
        other.id = 9002;
        let live = OneMob(&other);
        let mut world = game.mob_world_base(&[]);
        world.goal_host = Some(game);
        world.live_mobs = Some(&live);
        let reads = |mut actor: Mob| {
            let context = GoalCx {
                m: &mut actor,
                w: &world,
                host: game,
                blows: None,
                refused: Default::default(),
            };
            let own = context.mob_handle().living();
            let target = context.lookup_entity(9002).unwrap();
            [
                own.is_sleeping(&context),
                own.is_climbing(&context),
                own.has_line_of_sight(&context, target),
                own.can_breathe_underwater(&context),
            ]
            .map(Option::unwrap)
        };
        assert_eq!(reads(mob("minecraft:fox")), [false, false, true, false]);
        let mut fox = mob("minecraft:fox");
        fox.extra.ints[0] |= horizon_client::mobs::fox::SLEEPING;
        assert_eq!(reads(fox), [true, false, true, false]);
        let mut spider = mob("minecraft:spider");
        spider.climbing = true;
        assert_eq!(reads(spider), [false, true, true, false]);
        let mut ravager = mob("minecraft:ravager");
        ravager.extra.counter2 = 40;
        assert_eq!(reads(ravager), [false, false, false, false]);
        let mut ghast = mob("minecraft:happy_ghast");
        ghast.extra.age = -24000;
        assert_eq!(reads(ghast), [false, false, true, true]);

        // Without a live view, another ravager answers from its snapshot.
        for (stunned, sees) in [(0, true), (40, false)] {
            let mut ravager = mob("minecraft:ravager");
            (ravager.id, ravager.extra.counter2) = (9003, stunned);
            let snapshot = [crate::game::creatures::seen(&ravager, None, game.items())];
            let mut world = game.mob_world_base(&snapshot);
            world.goal_host = Some(game);
            let mut actor = mob("minecraft:zombie");
            let context = GoalCx {
                m: &mut actor,
                w: &world,
                host: game,
                blows: None,
                refused: Default::default(),
            };
            let other = LivingRef::new(context.lookup_entity(9003).unwrap());
            let own = context.mob_handle().entity();
            assert_eq!(other.has_line_of_sight(&context, own), Some(sees));
        }
    });
}

#[test]
#[ignore = "daily"]
fn scoped_host_known_uuid_reads_none_for_goal_mobs_without_minting() {
    with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut actor = Mob::new(9001, kind.clone(), Vec3::ZERO, 0.0);
        let other = Mob::new(9002, kind, Vec3::ZERO, 0.0);
        let snapshot = [crate::game::creatures::seen(
            &other,
            game.level.player_uuid,
            game.items(),
        )];
        let live = OneMob(&other);
        let mut world = game.mob_world_base(&snapshot);
        world.goal_host = Some(game);
        world.live_mobs = Some(&live);
        let epoch = game.native_lifecycle.epoch().unwrap();
        let own = EntityRef::new(epoch, actor.id);
        let live_other = EntityRef::new(epoch, other.id);
        let context = GoalCx {
            m: &mut actor,
            w: &world,
            host: game,
            blows: None,
            refused: Default::default(),
        };
        // A fresh mob has no UUID: neither mob has been given one.
        assert!(!game.persist.uuids.contains_key(&9001));
        assert!(!game.persist.uuids.contains_key(&9002));
        // Inside a goal a mob with no saved or minted UUID reads None, the
        // ticking mob and a disjoint live mob alike.
        assert_eq!(own.known_uuid(&context), None);
        assert_eq!(live_other.known_uuid(&context), None);
        // The read must not mint one.
        assert!(!game.persist.uuids.contains_key(&9001));
        assert!(!game.persist.uuids.contains_key(&9002));
    });
}

#[test]
#[ignore = "daily"]
fn scoped_host_known_uuid_answers_saved_uuids_for_goal_mobs() {
    with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut actor = Mob::new(9001, kind.clone(), Vec3::ZERO, 0.0);
        let other = Mob::new(9002, kind, Vec3::ZERO, 0.0);
        // Both mobs already have a UUID in the game's table, as a saved or
        // already minted one would be.
        game.persist.uuids.insert(9001, [1, 2, 3, 4]);
        game.persist.uuids.insert(9002, [5, 6, 7, 8]);
        let snapshot = [crate::game::creatures::seen(
            &other,
            game.level.player_uuid,
            game.items(),
        )];
        let live = OneMob(&other);
        let mut world = game.mob_world_base(&snapshot);
        world.goal_host = Some(game);
        world.live_mobs = Some(&live);
        let epoch = game.native_lifecycle.epoch().unwrap();
        let own = EntityRef::new(epoch, actor.id);
        let live_other = EntityRef::new(epoch, other.id);
        let context = GoalCx {
            m: &mut actor,
            w: &world,
            host: game,
            blows: None,
            refused: Default::default(),
        };
        // Inside a goal the ticking mob and a disjoint live mob answer the
        // UUID the game already knows them by (#21548).
        assert_eq!(
            own.known_uuid(&context),
            Some((1u128 << 96) | (2u128 << 64) | (3u128 << 32) | 4)
        );
        assert_eq!(
            live_other.known_uuid(&context),
            Some((5u128 << 96) | (6u128 << 64) | (7u128 << 32) | 8)
        );
    });
}

#[test]
#[ignore = "daily"]
fn scoped_host_known_uuid_answers_snapshot_mobs_and_none_without_one() {
    with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut actor = Mob::new(9001, kind.clone(), Vec3::ZERO, 0.0);
        let mut other = Mob::new(9002, kind.clone(), Vec3::ZERO, 0.0);
        let fresh = Mob::new(9003, kind, Vec3::ZERO, 0.0);
        other.last_hurt_mob = Some((fresh.id, 42));
        game.persist.uuids.insert(9001, [9, 10, 11, 12]);
        game.persist.uuids.insert(9002, [13, 14, 15, 16]);
        let snapshot = [
            crate::game::creatures::seen(&other, game.level.player_uuid, game.items()),
            crate::game::creatures::seen(&fresh, game.level.player_uuid, game.items()),
        ];
        // No live loan: the other mobs resolve through the tick's snapshot.
        let mut world = game.mob_world_base(&snapshot);
        world.goal_host = Some(game);
        let epoch = game.native_lifecycle.epoch().unwrap();
        let own = EntityRef::new(epoch, actor.id);
        let seen_other = EntityRef::new(epoch, other.id);
        let seen_fresh = EntityRef::new(epoch, fresh.id);
        let context = GoalCx {
            m: &mut actor,
            w: &world,
            host: game,
            blows: None,
            refused: Default::default(),
        };
        assert_eq!(
            own.known_uuid(&context),
            Some((9u128 << 96) | (10u128 << 64) | (11u128 << 32) | 12)
        );
        assert_eq!(
            seen_other.known_uuid(&context),
            Some((13u128 << 96) | (14u128 << 64) | (15u128 << 32) | 16)
        );
        // A snapshot mob with no known UUID still reads None, unminted.
        assert_eq!(seen_fresh.known_uuid(&context), None);
        assert!(!game.persist.uuids.contains_key(&9003));
        // Reading another mob's last_hurt_mob on the snapshot-only path (live_mobs = None).
        assert_eq!(
            LivingRef::new(seen_other).last_hurt_mob(&context),
            Some((seen_fresh, 42))
        );
        assert_eq!(LivingRef::new(seen_fresh).last_hurt_mob(&context), None);
    });
}

#[test]
#[ignore = "daily"]
fn scoped_host_known_uuid_still_answers_for_players_in_a_goal() {
    use horizon_client::lan::{Joined, PlayerSender, guest::Guest};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{
        Arc,
        atomic::{AtomicI32, AtomicUsize},
    };

    with_game(|game| {
        crate::game::native_item_places::tests::open_to_lan(game);
        for id in [12, 13] {
            let (tx, _rx) = std::sync::mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: id,
                    uuid: u128::from(id),
                    name: format!("guest{id}"),
                    properties: Vec::new(),
                    info: ClientInformation::new(8),
                    brand: String::new(),
                    sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                id as i32,
                [f64::from(id), 64.0, 5.0],
                10,
            );
            guest.placed = true;
            game.lan.as_mut().unwrap().hub.guests.push(guest);
        }
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut actor = Mob::new(9001, kind, Vec3::ZERO, 0.0);
        let mut world = game.mob_world_base(&[]);
        world.goal_host = Some(game);
        // The tick sees guest 12; guest 13 is another live player.
        world.player_identity = Some(([0, 0, 0, 12], 12));
        let context = GoalCx {
            m: &mut actor,
            w: &world,
            host: game,
            blows: None,
            refused: Default::default(),
        };
        let selected = context.lookup_player(12).expect("selected guest is online");
        let other = context.lookup_player(13).expect("other guest is online");
        assert_eq!(selected.entity().known_uuid(&context), Some(12));
        assert_eq!(other.entity().known_uuid(&context), Some(13));
    });
}

#[test]
#[ignore = "daily"]
fn scoped_host_resolves_other_real_players_from_the_game() {
    use horizon_client::lan::{Joined, PlayerSender, guest::Guest};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{
        Arc,
        atomic::{AtomicI32, AtomicUsize},
    };

    with_game(|game| {
        crate::game::native_item_places::tests::open_to_lan(game);
        for id in [12, 13] {
            let (tx, _rx) = std::sync::mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: id,
                    uuid: u128::from(id),
                    name: format!("guest{id}"),
                    properties: Vec::new(),
                    info: ClientInformation::new(8),
                    brand: String::new(),
                    sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                id as i32,
                [f64::from(id), 64.0, 5.0],
                10,
            );
            guest.placed = true;
            game.lan.as_mut().unwrap().hub.guests.push(guest);
        }
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut actor = Mob::new(9001, kind, Vec3::ZERO, 0.0);
        game.guest_combat.entry(13).or_default().last_hurt_mob = Some((actor.id, 41));
        let mut world = game.mob_world_base(&[]);
        world.goal_host = Some(game);
        // Deliberately select only one guest: the other remains a real live
        // player and must resolve through the underlying game host.
        world.player_identity = Some(([0, 0, 0, 12], 12));
        let context = GoalCx {
            m: &mut actor,
            w: &world,
            host: game,
            blows: None,
            refused: Default::default(),
        };
        let player = context.lookup_player(13).expect("other guest is online");
        assert_eq!(player.entity().id(), 13);
        assert_eq!(context.lookup_entity(13), Some(player.entity()));
        assert!(context.lookup_living(player.entity()).is_some());
        assert_eq!(
            LivingRef::new(player.entity()).last_hurt_mob(&context),
            Some((context.mob_handle().entity(), 41))
        );
        assert_eq!(
            player.entity().position(&context),
            player.entity().position(game)
        );
        assert!(context.lookup_player(999).is_none());
    });
}

#[test]
#[ignore = "daily"]
fn scoped_host_reads_collision_flags_and_fall_distance() {
    use horizon_client::lan::{Joined, PlayerSender, guest::Guest};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{
        Arc,
        atomic::{AtomicI32, AtomicUsize},
    };

    with_game(|game| {
        crate::game::native_item_places::tests::open_to_lan(game);
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 13,
                uuid: 13,
                name: "guest13".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            13,
            [3.0, 64.0, 5.0],
            10,
        );
        guest.placed = true;
        guest.horizontal_collision = true;
        guest.vertical_collision = true;
        guest.vertical_collision_below = false;
        let mut motion =
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0))
                .unwrap();
        motion.fall_distance = 2.75;
        guest.motion = Some(Box::new(motion));
        game.lan.as_mut().unwrap().hub.guests.push(guest);

        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut actor = Mob::new(9001, kind.clone(), Vec3::ZERO, 0.0);
        actor.horizontal_collision = false;
        actor.vertical_collision = true;
        actor.vertical_collision_below = true;
        actor.fall_distance = 1.25;

        let mut peer = Mob::new(9002, kind, Vec3::new(2.0, 64.0, 2.0), 0.0);
        peer.horizontal_collision = true;
        peer.vertical_collision = false;
        peer.vertical_collision_below = false;
        peer.fall_distance = 4.5;

        let snapshot = vec![crate::game::creatures::seen(
            &peer,
            game.level.player_uuid,
            game.items(),
        )];
        let live = OneMob(&peer);
        let mut world = game.mob_world_base(&snapshot);
        world.goal_host = Some(game);
        world.live_mobs = Some(&live);

        let context = GoalCx {
            m: &mut actor,
            w: &world,
            host: game,
            blows: None,
            refused: Default::default(),
        };
        let own = context.mob_handle().entity();
        assert_eq!(own.horizontal_collision(&context), Some(false));
        assert_eq!(own.vertical_collision(&context), Some(true));
        assert_eq!(own.vertical_collision_below(&context), Some(true));
        assert_eq!(own.fall_distance(&context), Some(1.25));

        let seen = context.lookup_entity(9002).unwrap();
        assert_eq!(seen.horizontal_collision(&context), Some(true));
        assert_eq!(seen.vertical_collision(&context), Some(false));
        assert_eq!(seen.vertical_collision_below(&context), Some(false));
        assert_eq!(seen.fall_distance(&context), Some(4.5));

        let player = context.lookup_player(13).unwrap().entity();
        assert_eq!(player.horizontal_collision(&context), Some(true));
        assert_eq!(player.vertical_collision(&context), Some(true));
        assert_eq!(player.vertical_collision_below(&context), Some(false));
        assert_eq!(player.fall_distance(&context), Some(2.75));
    });
}

#[test]
#[ignore = "daily"]
fn scoped_host_crouch_and_anger_follow_the_types_that_answer_for_themselves() {
    with_game(|game| {
        let mob = |kind: &str| Mob::new(9001, game.res.mob_types()[kind].clone(), Vec3::ZERO, 0.0);
        let mut world = game.mob_world_base(&[]);
        world.goal_host = Some(game);
        let reads = |mut actor: Mob| {
            let context = GoalCx {
                m: &mut actor,
                w: &world,
                host: game,
                blows: None,
                refused: Default::default(),
            };
            let own = context.mob_handle();
            let crouching = own.entity().is_crouching(&context).unwrap();
            (crouching, own.is_aggressive(&context).unwrap())
        };
        assert_eq!(reads(mob("minecraft:fox")), (false, false));
        let mut fox = mob("minecraft:fox");
        fox.extra.ints[0] |= horizon_client::mobs::fox::CROUCHING;
        assert_eq!(reads(fox), (true, false));
        let mut panda = mob("minecraft:panda");
        panda.ai.aggressive = true;
        assert_eq!(reads(panda), (false, false));
        let mut panda = mob("minecraft:panda");
        panda.extra.variant = horizon_client::mobs::panda::AGGRESSIVE;
        assert_eq!(reads(panda), (false, true));
    });
}

#[test]
#[ignore = "daily"]
fn goal_can_plan_for_its_own_mob_but_not_for_a_snapshot() {
    with_game(|game| {
        use horizon_client::chunk::Chunk;
        use std::sync::Arc;
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let kind = game.res.mob_types()["minecraft:parrot"].clone();
        let mut actor = Mob::new(9001, kind.clone(), Vec3::new(2.5, 65., 3.5), 0.);
        let other = Mob::new(9002, kind, Vec3::new(2.5, 65., 5.5), 0.);
        let snapshot = [crate::game::creatures::seen(&other, None, game.items())];
        let mut world = game.mob_world_base(&snapshot);
        world.goal_host = Some(game);
        let mut cx = GoalCx {
            m: &mut actor,
            w: &world,
            host: game,
            blows: None,
            refused: Default::default(),
        };
        let own = cx.mob_handle();
        let target = [7, 65, 3];
        let path = own.find_path(&cx, target, 0).unwrap().unwrap();
        assert!(path.can_reach);
        assert_eq!(own.current_path(&cx), Ok(None));
        cx.move_to_path(path.nodes.clone(), 1.).unwrap();
        assert_eq!(own.current_path(&cx), Ok(Some(path)));
        let seen = MobRef::new(cx.lookup_entity(9002).unwrap());
        assert_eq!(
            seen.current_path(&cx),
            Err(mod_api::PathQueryError::Unavailable)
        );
        assert_eq!(
            seen.find_path(&cx, target, 0),
            Err(mod_api::PathQueryError::Unavailable)
        );
    });
}

/// A goal reads how far its own creeper and another one have swollen, as the game does.
#[test]
#[ignore = "daily"]
fn scoped_host_reads_creeper_swelling() {
    with_game(|game| {
        let kind = game.res.mob_types()["minecraft:creeper"].clone();
        let zombie_kind = game.res.mob_types()["minecraft:zombie"].clone();
        let mut actor = Mob::new(9001, kind.clone(), Vec3::ZERO, 0.0);
        let mut other = Mob::new(9002, kind, Vec3::ZERO, 0.0);
        let zombie = Mob::new(9003, zombie_kind, Vec3::ZERO, 0.0);
        (other.max_swell, other.previous_swell, other.swell) = (30, 13, 15);
        let epoch = game.native_lifecycle.epoch().unwrap();
        for (live, expected) in [(&other, Some(0.5)), (&zombie, None)] {
            let found = OneMob(live);
            let mut world = game.mob_world_base(&[]);
            world.goal_host = Some(game);
            world.live_mobs = Some(&found);
            let context = GoalCx {
                m: &mut actor,
                w: &world,
                host: game,
                blows: None,
                refused: Default::default(),
            };
            let own = context.mob_handle().entity();
            assert_eq!(own.creeper_swelling(&context, 1.0), Some(0.0));
            let entity = EntityRef::new(epoch, live.id);
            assert_eq!(entity.creeper_swelling(&context, 0.5), expected);
        }
    });
}
