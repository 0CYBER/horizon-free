//! Entities crossing between regions (region_entities.rs): the hand-off, far references and pearls.
use super::Game;
use super::region_map::{Claim, Kind};
use super::regions::tests::{guest_conns, mob_ids, region_of_two_far_players};
use super::regions::{ResidentSet, SetShared};
use horizon_client::mobs::leash::{Holder, Pending};
use horizon_client::mobs::{Mob, Who};
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;
use std::sync::Arc;

/// How far apart the test's two regions stand (`region_of_two_far_players`).
const FAR: f64 = 4800.0;

/// Every entity of the kinds the test makes, by kind: ids sorted.
fn census(game: &Game<'_>) -> [Vec<u32>; 6] {
    let sorted = |mut v: Vec<u32>| {
        v.sort_unstable();
        v
    };
    [
        mob_ids(game),
        sorted(game.dropped.iter().map(|d| d.id).collect()),
        sorted(game.orbs.iter().map(|o| o.id).collect()),
        sorted(game.creatures.projectiles.iter().map(|p| p.id).collect()),
        sorted(game.boats.iter().map(|b| b.id).collect()),
        sorted(game.armor_stands.iter().map(|s| s.id).collect()),
    ]
}

fn region_save_fixture(test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        for key in [(0, 0), (4, 0)] {
            game.world.chunks.insert(
                key,
                Arc::new(horizon_client::chunk::Chunk::empty(key.0, key.1)),
            );
        }
        let shared = Arc::new(SetShared::default());
        assert_eq!(shared.map.claim(1, (1, 0), Kind::Ticking), Claim::Held);
        game.regions.resident.insert(
            game.dim,
            ResidentSet {
                games: Vec::new(),
                lent: Default::default(),
                shared,
            },
        );
        test(game);
    });
}

fn region_save_entity_tag(kind: &str, uuid: [i32; 4], at: [f64; 3]) -> Tag {
    Tag::compound([
        ("id", Tag::String(kind.into())),
        ("UUID", Tag::IntArray(uuid.to_vec())),
        (
            "Pos",
            Tag::List(
                at.into_iter()
                    .map(|value| Tag::Double(value.to_bits()))
                    .collect(),
            ),
        ),
    ])
}

fn add_region_save_entities(game: &mut Game<'_>) -> [([i32; 4], [i32; 4]); 3] {
    let kinds = ["minecraft:armor_stand", "minecraft:item", "minecraft:pig"];
    let mut uuids = [([0; 4], [0; 4]); 3];
    for (index, kind) in kinds.into_iter().enumerate() {
        let local = [9, 8, 0, index as i32];
        let foreign = [9, 8, 1, index as i32];
        uuids[index] = (local, foreign);
        for (key, uuid, at) in [
            ((0, 0), local, [4.5, 64.0, 4.5]),
            ((4, 0), foreign, [68.5, 64.0, 4.5]),
        ] {
            let mut fields = vec![];
            if kind == "minecraft:item" {
                fields.push((
                    "Item",
                    Tag::compound([
                        ("id", Tag::String("minecraft:stone".into())),
                        ("count", Tag::Int(1)),
                    ]),
                ));
            }
            if kind == "minecraft:pig" {
                fields.push(("NoAI", Tag::Byte(1)));
                fields.push(("NoGravity", Tag::Byte(1)));
            }
            let mut tag = region_save_entity_tag(kind, uuid, at);
            if let Tag::Compound(compound) = &mut tag {
                compound.extend(fields.into_iter().map(|(key, value)| (key.into(), value)));
            }
            game.spawn_loaded_entity(key, tag, None);
        }
    }
    uuids
}

fn live_uuid(game: &Game<'_>, uuid: [i32; 4]) -> bool {
    let live = game.live_entity_ids();
    game.persist
        .uuids
        .iter()
        .any(|(&id, &value)| value == uuid && live.contains(&id))
}

fn saved_uuids(chunks: &[((i32, i32), Vec<Tag>)]) -> Vec<[i32; 4]> {
    chunks
        .iter()
        .flat_map(|(_, tags)| tags)
        .filter_map(|tag| match tag.get("UUID") {
            Some(Tag::IntArray(uuid)) => uuid.as_slice().try_into().ok(),
            _ => None,
        })
        .collect()
}

#[test]
#[ignore = "daily"]
fn entity_unload_filters_foreign_chunks_before_writing_and_removing() {
    region_save_fixture(|game| {
        let uuids = add_region_save_entities(game);
        let keys = [(0, 0), (4, 0)].into_iter().collect();
        let chunks = game.entity_chunks(&keys, true);

        assert_eq!(chunks.iter().map(|(_, tags)| tags.len()).sum::<usize>(), 3);
        let mut saved = saved_uuids(&chunks);
        let mut expected = uuids.iter().map(|(local, _)| *local).collect::<Vec<_>>();
        saved.sort_unstable();
        expected.sort_unstable();
        assert_eq!(saved, expected);
        for &(local, foreign) in &uuids {
            assert!(
                !live_uuid(game, local),
                "local entity {local:?} stayed resident"
            );
            assert!(
                live_uuid(game, foreign),
                "foreign entity {foreign:?} was removed"
            );
        }
        assert!(chunks.iter().all(|(key, _)| *key != (4, 0)));
    });
}

#[test]
#[ignore = "daily"]
fn entity_unload_keeps_all_entities_when_every_chunk_is_foreign() {
    region_save_fixture(|game| {
        let uuids = add_region_save_entities(game);
        let keys = [(4, 0)].into_iter().collect();
        let chunks = game.entity_chunks(&keys, true);

        assert!(chunks.is_empty());
        for &(local, foreign) in &uuids {
            assert!(live_uuid(game, local), "local entity {local:?} was removed");
            assert!(
                live_uuid(game, foreign),
                "foreign entity {foreign:?} was removed"
            );
        }
    });
}

/// Moves the entities `ids` of `game` by `dx` blocks along x.
fn shift(game: &mut Game<'_>, dx: f64, ids: &[u32]) {
    let moved = |id: u32| ids.contains(&id);
    for m in game.mobs.iter_mut().filter(|m| moved(m.id)) {
        m.position.x += dx;
    }
    for d in game.dropped.iter_mut().filter(|d| moved(d.id)) {
        d.position.x += dx;
    }
    for o in game.orbs.iter_mut().filter(|o| moved(o.id)) {
        o.position.x += dx;
    }
    game.creatures.projectiles.for_each_mut(|p| {
        if moved(p.id) {
            p.position.x += dx;
            p.previous.x += dx;
        }
    });
    game.boats.for_each_mut(|b| {
        if moved(b.id) {
            b.position.x += dx;
        }
    });
    for s in game.armor_stands.iter_mut().filter(|s| moved(s.id)) {
        s.position.x += dx;
    }
}

/// The entities `ids` of `from` move `dx` along x into the other region's ground: `from` hands them over at
/// the end of its tick, `to` takes them in at the start of its next.
fn cross(from: &mut Game<'_>, to: &mut Game<'_>, dx: f64, ids: &[u32]) {
    shift(from, dx, ids);
    from.hand_off_strays(None);
    to.run_region_tasks();
}

#[test]
#[ignore = "daily"]
fn standing_pets_follow_a_remote_owner_only_to_safe_ground() {
    use horizon_client::mobs::WhoLookup;
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            // An owner watching the End credits is out of every level.
            for credits in [true, false] {
                let hub = &mut a.lan.as_mut().unwrap().hub;
                hub.update_guest(13, |g| (g.won_game, g.loaded) = (credits, true))
                    .unwrap();
                assert_eq!(a.player_in_level([0, 0, 0, 13]), !credits);
                let seen = a.lan_guest_views().iter().any(|(conn, _)| *conn == 13);
                assert_eq!(seen, !credits, "credits: {credits}");
            }
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.lan.as_ref().unwrap().hub.publish_roster();
            let start = Vec3::new(4.5, 64.0, 5.5);
            for (id, kind) in [
                (611, "minecraft:wolf"),
                (612, "minecraft:cat"),
                (613, "minecraft:cat"),
            ] {
                let mut pet =
                    Mob::new(id, a.res.mob_types().get(kind).unwrap().clone(), start, 0.0);
                pet.extra.tame = true;
                pet.extra.owner = Some([0, 0, 0, 13]);
                a.mobs.push(pet);
            }
            // The owner's region has only air. No pet should be sent into the void.
            a.hand_off_strays(None);
            b.run_region_tasks();
            a.hand_off_strays(None);
            b.run_region_tasks();
            assert_eq!(mob_ids(a), [101, 611, 612, 613]);
            // The owner is in this level all the same, so the pets do not sit
            // down as they do for one who is offline.
            assert!(a.player_in_level([0, 0, 0, 13]));
            assert!(!a.player_in_level([0, 0, 0, 99]));

            let stone = b
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            for x in 4797..=4803 {
                for z in 2..=8 {
                    b.world.set(x, 63, z, stone).unwrap();
                }
            }
            a.hand_off_strays(None);
            b.run_region_tasks();
            // A sit order while a landing check is in flight cancels the move.
            a.mobs
                .iter_mut()
                .find(|m| m.id == 613)
                .unwrap()
                .extra
                .sitting = true;
            a.hand_off_strays(None);
            b.run_region_tasks();
            assert_eq!(mob_ids(a), [101, 613]);
            assert_eq!(mob_ids(&b), [202, 611, 612]);
            for pet in b.mobs.iter().filter(|m| m.id != 202) {
                assert_eq!(pet.extra.owner, Some([0, 0, 0, 13]));
                assert_eq!(pet.position.y, 64.0);
                assert!((pet.position.x - FAR).abs() <= 3.5);
                assert!((pet.position.z - 5.0).abs() <= 3.5);
            }
        });
    });
}

/// `Projectile.getOwner` finds the thrower anywhere on the server, and `isUnderSpawnProtection` asks about the
/// projectile's level: a player in another dimension or region still lights and breaks nothing at the protected
/// spawn. One who has left is a null owner, whom `Projectile.mayInteract` lets through.
#[test]
#[ignore = "daily"]
fn a_projectile_keeps_the_limits_of_a_thrower_in_another_dimension_or_region() {
    use horizon_client::lan::playerdata::uuid_ints;
    use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};
    const SPAWN: [i32; 3] = [8, 64, 8];
    fn check(game: &mut Game<'_>, limited: bool, case: &str) {
        for radius in [16, 0] {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.spawn_protection = radius;
            hub.ops.insert(900, 4);
            let shot = |kind| {
                let at = Vec3::new(8.5, 66.5, 8.5);
                let mut p = Projectile::new(kind, at, Some(Who::Player));
                (p.guest, p.owner_uuid) = (Some(13), Some(uuid_ints(13)));
                (p.velocity, p.no_gravity) = (Vec3::new(0.0, -2.0, 0.0), true);
                p
            };
            let mut hits = |name: &str, block: &str, hit: &mut dyn FnMut(&mut Game<'_>)| {
                let state = game.pack.assets.registry.default_state(block).unwrap();
                game.world.set(SPAWN[0], SPAWN[1], SPAWN[2], state).unwrap();
                hit(game);
                let left = game.world.block(SPAWN[0], SPAWN[1], SPAWN[2]);
                let through = !limited || radius == 0;
                assert_eq!(left != state, through, "{case}, radius {radius}: {name}");
                game.tnts.clear();
                game.creatures.projectiles.clear();
            };
            let land = |game: &mut Game<'_>, mut p: Projectile| {
                let hit = Hit::Block {
                    pos: SPAWN,
                    at: Vec3::new(8.5, 65.0, 8.5),
                    face: [0, 1, 0],
                };
                game.guest_projectile_hit(13, &mut p, hit).unwrap();
            };
            hits("a flaming arrow", "minecraft:tnt", &mut |game| {
                let mut arrow = shot(ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                });
                arrow.arrow.as_mut().unwrap().fire_ticks = 100;
                game.add_projectile(arrow);
                game.tick_projectiles().unwrap();
            });
            hits("a fireball", "minecraft:tnt", &mut |game| {
                let mut fireball = shot(ProjectileKind::SmallFireball);
                fireball.fire_ticks = 20;
                land(game, fireball);
            });
            hits("a flaming arrow", "minecraft:water_cauldron", &mut |game| {
                let mut arrow = shot(ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                });
                arrow.arrow.as_mut().unwrap().fire_ticks = 100;
                game.add_projectile(arrow);
                game.tick_projectiles().unwrap();
            });
            hits("a fireball", "minecraft:powder_snow", &mut |game| {
                let mut fireball = shot(ProjectileKind::SmallFireball);
                fireball.fire_ticks = 20;
                game.add_projectile(fireball);
                game.tick_projectiles().unwrap();
            });
            hits("a snowball", "minecraft:decorated_pot", &mut |game| {
                land(game, shot(ProjectileKind::Snowball));
            });
        }
    }
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            a.options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
            a.level.world_spawn = Some(SPAWN);
            let level = |game: &mut Game<'_>, name: &str| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                let _ = hub.update_guest(13, |g| g.dimension = name.into());
                hub.publish_places();
            };
            level(a, "minecraft:the_nether");
            check(a, true, "another dimension");
            level(a, "minecraft:overworld");

            spares.give(spare);
            let b = a.region_topology().born.into_iter().next().unwrap().game;
            b.lan.as_ref().unwrap().hub.publish_roster();
            assert!(a.lan.as_ref().unwrap().hub.guest(13).is_none());
            check(a, true, "another region");
            a.lan.as_ref().unwrap().hub.lan.shared.roster_remove(13);
            check(a, false, "left the server");
        });
    });
}

/// `ThrownTrident.playerTouch` and its Loyalty: a trident whose thrower stands elsewhere on the server is still
/// theirs and flies after them. Anybody may take it, and nothing pulls it, while `getOwner()` finds nobody: the
/// thrower watches the End credits or has left the server.
#[test]
#[ignore = "daily"]
fn a_trident_stays_its_throwers_while_another_region_holds_them() {
    use horizon_client::lan::playerdata::uuid_ints;
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            let [x, y, z] = a.lan.as_ref().unwrap().hub.guest(12).unwrap().position;
            let mut id = 700;
            // One trident at player 12's feet, one with Loyalty out of their reach, both thrown by player 13.
            let mut check = |a: &mut Game<'_>, owned: bool, case: &str| {
                a.tridents.retain(|_| false);
                for (dx, loyalty) in [(0.0, 0), (4.0, 3)] {
                    id += 1;
                    let at = Vec3::new(x + dx, y + 0.5, z);
                    let mut t = super::trident::ThrownTrident::remote(id, at, 0.0, 0.0);
                    t.stack = horizon_client::items::ItemStack::new("minecraft:trident", 1);
                    (t.owner_uuid, t.guest) = (Some(uuid_ints(13)), Some(13));
                    (t.no_physics, t.dealt_damage, t.loyalty) = (true, true, loyalty);
                    t.pickup = horizon_client::arrows::Pickup::Allowed;
                    a.tridents.push(t);
                }
                a.tick_tridents();
                let left = if owned { 2 } else { 1 };
                assert_eq!(a.tridents.len(), left, "{case}: player 12 takes it");
                let loyal = &a.tridents[left - 1];
                assert_eq!(loyal.loyalty, 3, "{case}");
                assert_eq!(loyal.velocity.x > 0.0, owned, "{case}: Loyalty pulls");
            };
            let credits = |game: &mut Game<'_>, on| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(13, |g| g.won_game = on).unwrap();
                hub.publish_places();
            };
            check(a, true, "same region");
            credits(a, true);
            check(a, false, "same region, credits");
            credits(a, false);
            check(a, true, "same region, respawned");

            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.lan.as_ref().unwrap().hub.publish_roster();
            let hub = &a.lan.as_ref().unwrap().hub;
            assert!(
                hub.guest(13).is_none(),
                "the thrower is in the other region"
            );
            check(a, true, "other region");
            // It aims at their eyes (`getEyePosition`), 0.4 up when they glide: the pull lifts it by
            // 0.015 of the way to that height, per Loyalty level.
            let standing = a.tridents[1].position.y;
            let hub = &mut b.lan.as_mut().unwrap().hub;
            hub.update_guest(13, |g| g.fall_flying = true).unwrap();
            hub.publish_places();
            check(a, true, "other region, gliding");
            let lower = standing - a.tridents[1].position.y;
            assert!((lower - (1.62 - 0.4) * 0.015 * 3.0).abs() < 1e-4, "{lower}");
            credits(&mut b, true);
            check(a, false, "other region, credits");
            credits(&mut b, false);
            check(a, true, "other region, respawned");
            a.lan.as_ref().unwrap().hub.lan.shared.roster_remove(13);
            check(a, false, "left the server");
        });
    });
}

#[test]
#[ignore = "daily"]
fn entities_crossing_between_regions_a_thousand_times_are_neither_lost_nor_doubled() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            // A cow in a boat, and a cow on a lead another cow holds: each pair goes together.
            let boat = 610;
            a.boats.push(super::boats::Boat::new(
                boat,
                "oak".into(),
                Vec3::new(6.5, 64.0, 6.5),
                0.0,
            ));
            let mut rider = Mob::new(611, cow.clone(), Vec3::new(6.5, 64.4, 6.5), 0.0);
            rider.extra.mount = Some(boat);
            a.mobs.push(rider);
            let mut led = Mob::new(612, cow.clone(), Vec3::new(9.5, 64.0, 5.5), 0.0);
            led.extra.leash = Some(Holder::Mob(101));
            a.mobs.push(led);
            a.spawn_item_own(
                horizon_client::items::ItemStack::new("minecraft:stone", 3),
                [4.5, 64.0, 4.5],
                10,
            );
            a.orbs.push(horizon_client::entities::ExperienceOrb::new(
                613,
                Vec3::new(5.5, 64.0, 7.5),
                Vec3::default(),
                7,
            ));
            let mut pearl = horizon_client::projectiles::Projectile::new(
                horizon_client::projectiles::ProjectileKind::EnderPearl,
                Vec3::new(7.5, 70.0, 7.5),
                None,
            );
            pearl.id = 614;
            a.creatures.projectiles.push(pearl);
            a.armor_stands
                .push(horizon_client::entities::ArmorStand::new(
                    615,
                    Vec3::new(8.5, 64.0, 3.5),
                    0.0,
                ));
            a.persist.uuids.insert(611, [6, 1, 1, 1]);
            let whole = |a: &Game<'_>, b: &Game<'_>| {
                let (x, y) = (census(a), census(b));
                let mut all: [Vec<u32>; 6] = Default::default();
                for k in 0..6 {
                    all[k] = x[k].iter().chain(&y[k]).copied().collect();
                    all[k].sort_unstable();
                }
                all
            };
            let before = whole(a, &b);
            let on_a = census(a);
            let travellers: Vec<u32> = on_a.iter().flatten().copied().collect();
            for crossing in 0..1000 {
                // Everything A holds goes to B's ground, and back on the next crossing.
                if crossing % 2 == 0 {
                    cross(a, &mut b, FAR, &travellers);
                } else {
                    cross(&mut b, a, -FAR, &travellers);
                }
                assert_eq!(
                    whole(a, &b),
                    before,
                    "crossing {crossing}: nothing lost or doubled"
                );
            }
            // After an even number of crossings A holds what it held, with what is kept for it.
            assert_eq!(census(a), on_a);
            let rider = a.mobs.iter().find(|m| m.id == 611).unwrap();
            assert_eq!(rider.extra.mount, Some(boat));
            assert_eq!(a.persist.uuids.get(&611), Some(&[6, 1, 1, 1]));
            let led = a.mobs.iter().find(|m| m.id == 612).unwrap();
            assert_eq!(led.extra.leash, Some(Holder::Mob(101)));
            assert_eq!(mob_ids(&b), [202]);
            assert_eq!(
                a.regions
                    .crossing
                    .handed
                    .load(std::sync::atomic::Ordering::Relaxed),
                500 * on_a.iter().map(Vec::len).sum::<usize>() as u64
            );
            // The players stayed where they were: a tree with no player in it is all that moves.
            assert_eq!(guest_conns(a), [12]);
            assert_eq!(guest_conns(&b), [13]);
        });
    });
}

/// A player's mount and all it rides wait for the player, with the others aboard.
#[test]
#[ignore = "daily"]
fn what_a_players_mount_rides_stays_until_the_player_goes() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let _b = a.region_topology().born.into_iter().next().unwrap().game;
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            let at = Vec3::new(FAR + 2.5, 64.0, 5.5);
            a.spawn_primed_tnt(
                horizon_core::position::BlockPos::new(at.x as i32, 64, 5),
                false,
                None,
                None,
            );
            let tnt = a.tnts.iter().last().unwrap().id;
            let boat = 710;
            (a.boats).push(super::boats::Boat::new(boat, "oak".into(), at, 0.0));
            for (id, vehicle) in [(701, tnt), (702, boat), (703, boat)] {
                let mut m = Mob::new(id, cow.clone(), at, 0.0);
                m.extra.mount = Some(vehicle);
                a.mobs.push(m);
            }
            let ride = |a: &mut Game<'_>, conn, mount| {
                let hub = &mut a.lan.as_mut().unwrap().hub;
                hub.update_guest(conn, |g| g.vehicle = mount).unwrap();
            };
            ride(a, 12, Some(701));
            a.hand_off_strays(None);
            assert_eq!(mob_ids(a), [101, 701]);
            assert_eq!((a.tnts.len(), a.boats.len()), (1, 0));
            ride(a, 12, None);
            a.hand_off_strays(None);
            assert_eq!(mob_ids(a), [101]);
            assert_eq!(a.tnts.len(), 0);

            (a.boats).push(super::boats::Boat::new(boat, "oak".into(), at, 0.0));
            for id in [704, 705] {
                let mut m = Mob::new(id, cow.clone(), at, 0.0);
                m.extra.mount = Some(boat);
                a.mobs.push(m);
            }
            ride(a, 12, Some(704));
            a.hand_off_strays(None);
            assert_eq!(mob_ids(a), [101, 704, 705]);
            assert_eq!(a.boats.len(), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mob_handed_away_from_its_target_and_lead_holder_asks_for_them_and_lets_go_out_of_reach() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        use horizon_client::lan::playerdata::uuid_ints;
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            // A cow in a boat that drifted into B's ground: the boat takes it, away from the cow it targets and
            // from player 12, who holds its lead, both in A.
            let boat = 710;
            a.boats.push(super::boats::Boat::new(
                boat,
                "oak".into(),
                Vec3::new(FAR + 2.5, 64.0, 5.5),
                0.0,
            ));
            let mut m = Mob::new(701, cow, Vec3::new(FAR + 2.5, 64.4, 5.5), 0.0);
            m.extra.mount = Some(boat);
            m.ai.target = Some(Who::Mob(101));
            m.extra.leash = Some(Holder::Player);
            m.extra.leash_player = Some(uuid_ints(12));
            a.mobs.push(m);
            a.hand_off_strays(None);
            b.run_region_tasks();
            let m = b
                .mobs
                .iter()
                .find(|m| m.id == 701)
                .expect("handed to B with its boat");
            assert_eq!(m.extra.mount, Some(boat));
            // What stayed in A is a UUID now: its region is asked where it is.
            assert_eq!(m.ai.target, None);
            assert_eq!(m.extra.leash, None);
            assert_eq!(m.extra.leash_pending, Some(Pending::Uuid(uuid_ints(12))));
            assert!(
                b.far_leash_waits(701),
                "the lead is not dropped while A answers"
            );
            // A answers at its next tick; B reads the answer at its own: 4800 blocks is past the lead's reach and
            // the cow's follow range.
            a.run_region_tasks();
            b.resolve_far_refs();
            let m = b.mobs.iter().find(|m| m.id == 701).unwrap();
            assert_eq!(m.extra.leash_pending, None, "the lead broke");
            assert_eq!(m.ai.target, None);
            assert!(!b.far_leash_waits(701));
            assert!(
                b.dropped.iter().any(|d| &*d.stack.item == "minecraft:lead"),
                "a broken lead drops as an item"
            );
            assert!(b.regions.crossing.leashes_and_targets_are_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_pearl_that_lands_in_another_region_takes_its_thrower_there() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            // Player 12, in A, threw a pearl that landed in B's ground.
            let to = Vec3::new(FAR + 3.5, 66.0, 4.5);
            use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};
            a.lan.as_ref().unwrap().hub.publish_roster();
            let mut pearl = Projectile::new(ProjectileKind::EnderPearl, to, Some(Who::Player));
            pearl.id = 711;
            pearl.previous = to;
            let arrival = horizon_core::nbt::parse_snbt("{PortalCooldown:2}")
                .unwrap()
                .0;
            b.restore_portal_cooldown(pearl.id, &arrival);
            b.guest_projectile_hit(
                12,
                &mut pearl,
                Hit::Block {
                    pos: [4803, 66, 4],
                    at: to,
                    face: [0, 1, 0],
                },
            )
            .unwrap();
            a.run_region_tasks();
            // A handed the player to B, which owns the place (the fixture's players take no damage).
            assert_eq!(guest_conns(a), Vec::<u32>::new());
            b.run_region_tasks();
            assert_eq!(guest_conns(&b), [12, 13]);
            let g = b.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert_eq!(g.position, [to.x, to.y, to.z]);
            assert_eq!(b.lan.as_ref().unwrap().play[&12].portal.cooldown, 10);
        });
    });
}

/// A pearl that waits at a gateway's exit goes to the new region with its UUID, which names it on the scoreboard.
#[test]
#[ignore = "daily"]
fn a_pearl_waiting_at_a_gateway_keeps_its_uuid_in_a_new_region() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            use horizon_client::projectiles::{Projectile, ProjectileKind};
            let uuids = [(711, 4.5, [1, 2, 3, 4]), (712, FAR + 4.5, [5, 6, 7, 8])];
            for (id, x, uuid) in uuids {
                let at = Vec3::new(x, 66.0, 4.5);
                let mut pearl = Projectile::new(ProjectileKind::EnderPearl, at, None);
                pearl.id = id;
                a.persist.uuids.insert(id, uuid);
                a.end
                    .travel
                    .arrivals
                    .push(crate::game::end::GatewayArrival::pearl_for_test(
                        pearl,
                        [90_000, 70, 5],
                    ));
            }

            let b = a.region_topology().born.into_iter().next().unwrap().game;

            assert_eq!(a.waiting_pearl_ids().collect::<Vec<_>>(), [711]);
            assert_eq!(a.persist.uuids.get(&711), Some(&[1, 2, 3, 4]));
            assert_eq!(b.waiting_pearl_ids().collect::<Vec<_>>(), [712]);
            assert_eq!(b.persist.uuids.get(&712), Some(&[5, 6, 7, 8]));
        });
    });
}

/// A pearl linked to a connection its thrower has left since (they logged in again, in another region) takes them
/// by their UUID.
#[test]
#[ignore = "daily"]
fn a_pearl_takes_a_thrower_who_reconnected_in_another_region() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            a.lan.as_ref().unwrap().hub.publish_roster();
            let stone = b.pack.assets.registry.default_state("minecraft:stone");
            b.world.set(4803, 63, 4, stone.unwrap()).unwrap();
            // Player 12, in A, threw it on connection 99.
            hanging_pearl(&mut b, FAR + 3.5);
            b.creatures.projectiles.update(0, |p| {
                p.position = Vec3::new(FAR + 3.5, 64.2, 4.5);
                p.velocity = Vec3::new(0.0, -0.5, 0.0);
                (p.owner, p.guest) = (Some(Who::Player), Some(99));
            });

            b.tick_projectiles_now().unwrap();
            a.run_region_tasks();
            b.run_region_tasks();

            assert!(b.creatures.projectiles.is_empty(), "the pearl is spent");
            assert_eq!(guest_conns(&b), [12, 13]);
            let at = b.lan.as_ref().unwrap().hub.guest(12).unwrap().position;
            assert!((at[0] - FAR - 3.5).abs() < 1.0, "taken to {at:?}");
        });
    });
}

fn split_worker(a: &mut Game<'_>) -> Box<Game<'static>> {
    let mut b = a.region_topology().born.into_iter().next().unwrap().game;
    // As the server makes its spares (`collect_region_games`): a region game on the level's folder.
    b.regions.worker = true;
    b.save = Arc::clone(&a.save);
    b.world_root = a.world_root.clone();
    b
}

include!("region_entities_tests/save_rounds.rs");
include!("region_entities_tests/terminal_handoff.rs");
