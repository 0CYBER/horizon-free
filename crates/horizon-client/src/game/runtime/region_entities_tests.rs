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
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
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

/// The saved copies of the entity with `uuid` in `chunks`, read by a save handle opened afresh
/// on the level's folder: what a reopened world finds.
fn saved_copies_in(game: &Game<'_>, uuid: [i32; 4], chunks: &[(i32, i32)]) -> usize {
    let reopened = horizon_client::save::SaveDir::new(
        game.save.root.clone(),
        horizon_client::save::LevelShape::OVERWORLD,
    );
    use horizon_core::nbt::Tag;
    fn count(t: &Tag, wanted: &Tag) -> usize {
        let riders = match t.get("Passengers") {
            Some(Tag::List(riders)) => riders.iter().map(|r| count(r, wanted)).sum(),
            _ => 0,
        };
        usize::from(t.get("UUID") == Some(wanted)) + riders
    }
    let wanted = Tag::IntArray(uuid.to_vec());
    chunks
        .iter()
        .copied()
        .flat_map(|(x, z)| reopened.load_entities(x, z))
        .map(|t| count(&t, &wanted))
        .sum()
}

/// The saved copies of the entity with `uuid` in the chunks around the test's two regions, read by a save handle
/// opened afresh on the level's folder: what a reopened world finds.
fn saved_copies(game: &Game<'_>, uuid: [i32; 4]) -> usize {
    let far_chunk = (FAR as i32) >> 4;
    let chunks: Vec<(i32, i32)> = [0, far_chunk]
        .into_iter()
        .flat_map(|cx| (cx - 1..=cx + 1).flat_map(move |x| (-1..=1).map(move |z| (x, z))))
        .collect();
    saved_copies_in(game, uuid, &chunks)
}

/// An entity that crosses into another region while a save round runs is in exactly one region's save of that
/// round: one that crosses after its region saved and before the new one did (the new region takes it in once its
/// own save has run), and one that crosses before its region saved, into a region that already had (the new one
/// writes its entities again).
#[test]
#[ignore = "daily"]
fn an_entity_crossing_regions_during_a_save_round_is_saved_exactly_once() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            // As the server makes its spares (`collect_region_games`): a region game on the level's folder.
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            let (early, late) = ([7, 1, 1, 1], [7, 2, 2, 2]);
            a.mobs
                .push(Mob::new(801, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.mobs
                .push(Mob::new(802, cow, Vec3::new(6.5, 64.0, 6.5), 0.0));
            a.persist.uuids.insert(801, early);
            a.persist.uuids.insert(802, late);

            // Round 1: A saves with cow 801, which then crosses; B took the ask and saves at its tick's end.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            b.take_save_ask((1, 1));
            cross(a, &mut b, FAR, &[801]);
            b.save_region_if_due();
            assert_eq!(
                saved_copies(a, early),
                1,
                "round 1: the cow that crossed after A's save"
            );
            assert!(
                mob_ids(&b).contains(&801),
                "B holds it once its save has run"
            );

            // Round 2: B saves first; cow 802 crosses from A before A has taken the ask.
            b.take_save_ask((2, 2));
            b.save_region_if_due();
            cross(a, &mut b, FAR, &[802]);
            a.take_save_ask((2, 2));
            a.save_region_if_due();
            assert_eq!(
                saved_copies(a, late),
                1,
                "round 2: the cow that crossed before A's save"
            );
            assert_eq!(saved_copies(a, early), 1, "round 2: the first cow");
        });
    });
}

/// A cow that crosses after its sender saved, while the destination still owes that routine round,
/// is held out of both live lists. A crash in that window recovers exactly one copy from the
/// sender's last write. The destination then writes without waiting out the stagger, takes the cow
/// in, and the reopened folder still holds exactly one copy.
#[test]
#[ignore = "daily"]
fn crash_before_destination_staggered_save_recovers_crossing_entity_once() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            let uuid = [7, 3, 3, 3];
            a.mobs
                .push(Mob::new(803, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(803, uuid);

            // Round 1: A writes the cow. B takes a staggered routine ask and has not written yet.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            let deferred_until = std::time::Instant::now() + std::time::Duration::from_secs(2);
            b.take_save_ask_at((1, 0), Some(deferred_until));
            b.save_region_if_due();
            assert_eq!(
                b.regions.saves.saved, 0,
                "precondition: B's routine save is still deferred"
            );

            cross(a, &mut b, FAR, &[803]);
            assert!(
                !mob_ids(a).contains(&803),
                "the cow has left A after A's save"
            );
            assert!(
                !mob_ids(&b).contains(&803),
                "B holds the parcel until it writes round 1"
            );
            // Crash window: destination has not written. Recovery reads the sender's copy once.
            assert_eq!(
                saved_copies(a, uuid),
                1,
                "crash before B's deferred save recovers the cow from A's write"
            );

            // A held parcel must not wait out the stagger: B writes, adopts the cow, still unique.
            b.save_region_if_due();
            assert_eq!(b.regions.saves.saved, 1, "held parcel unblocks B's save");
            assert!(
                mob_ids(&b).contains(&803),
                "B holds the cow once its save has run"
            );
            assert_eq!(
                saved_copies(a, uuid),
                1,
                "after B writes, the cow is still saved exactly once"
            );
        });
    });
}

/// B1 + B5: a new entity (never written by its sender) in a held parcel survives the receiver's
/// `stop_region` write, survives `take_region_back` landing + save, prevents `region_is_spent`
/// from recycling the region prematurely, and `Spares::give` resets both `crossing` and `saves`.
#[test]
#[ignore = "daily"]
fn held_parcel_survives_stop_region_landing_and_spent_reuse() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            // Round 1 on A before cow 901 exists: nothing has ever written it to disk.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            // B owes round 1 (saved = 0) and has not run it yet.
            b.take_save_ask((1, 1));
            let uuid_stop = [9, 0, 0, 1];
            a.mobs
                .push(Mob::new(901, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(901, uuid_stop);
            cross(a, &mut b, FAR, &[901]);
            assert!(
                !mob_ids(&b).contains(&901),
                "precondition: parcel is held before B writes round 1"
            );
            // A region with a held parcel is NOT spent even if empty of players/chunks/entities.
            {
                let saved_chunks = std::mem::take(&mut b.world.chunks);
                let saved_mobs = std::mem::take(&mut b.mobs);
                let saved_lan = b.lan.take();
                assert!(
                    !super::regions::region_is_spent(&b),
                    "region holding a held parcel must not be considered spent"
                );
                b.world.chunks = saved_chunks;
                b.mobs = saved_mobs;
                b.lan = saved_lan;
            }
            // Terminal stop write on B adopts the held parcel and writes cow 901 to disk.
            b.stop_region().unwrap();
            assert!(mob_ids(&b).contains(&901), "stop_region adopted cow 901");
            assert_eq!(
                saved_copies(&b, uuid_stop),
                1,
                "held parcel entity reaches disk on stop_region"
            );

            // Landing path (`take_region_back` onto server game) + save + `resave` preservation:
            let uuid_land = [9, 0, 0, 2];
            a.regions.worker = false;
            a.take_save_ask((2, 2));
            // Simulate A having completed round 1 while B is still at saved=0, so the parcel is
            // stamped with round 1 and held in B; then A completes round 2 without it.
            let round = a.ask_regions_to_save(true);
            assert!(round >= 1);
            b.regions.saves.saved = 0;
            // B's stop above left round 1 asked for, and a landing writes what is asked for first.
            b.regions.saves.due = None;
            a.mobs
                .push(Mob::new(902, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(902, uuid_land);
            cross(a, &mut b, FAR, &[902]);
            assert!(
                !mob_ids(&b).contains(&902),
                "precondition: cow 902 is held in B"
            );
            let round2 = a.ask_regions_to_save(true);
            assert!(round2 > round);
            a.regions.saves.resave = false;
            let b_chunks: Vec<_> = b
                .world
                .chunks
                .keys()
                .map(|&(x, z)| horizon_core::position::ChunkPos::new(x, z))
                .collect();
            a.take_region_back(&mut b, &b_chunks);
            assert!(
                mob_ids(a).contains(&902),
                "landing take_region_back force-adopts held parcels into server game"
            );
            assert!(
                a.regions.saves.resave,
                "landing a held parcel with parcel.saved < written must set resave = true"
            );
            a.save_entities(true).unwrap();
            assert_eq!(
                saved_copies(a, uuid_land),
                1,
                "landed held parcel entity reaches disk on save"
            );

            // Spares::give clears crossing and saves so a reused spare starts fresh.
            b.regions.saves.saved = 42;
            b.regions.saves.due = Some((43, true));
            b.regions.saves.resave = true;
            spares.give(b);
            let reused = spares.take().expect("reused spare");
            assert!(!reused.regions.crossing.has_parcels());
            assert_eq!(reused.regions.saves.saved, 0);
            assert_eq!(reused.regions.saves.due, None);
            assert!(!reused.regions.saves.resave);
        });
    });
}

/// B3: a limbo entity standing in an owned-but-unloaded chunk survives a terminal stop save
/// (merged with any existing on-disk entities in that chunk) without clobbering a live chunk
/// owned by another region.
#[test]
#[ignore = "daily"]
fn limbo_entity_in_unheld_chunk_survives_terminal_save_without_clobbering_live_lent_chunk() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            let far_chunk = (FAR as i32) >> 4;
            let b_chunk = (far_chunk, 0);
            let a_chunk = (0, 0);

            // Seed A's live chunk with cow 912 and save A.
            let uuid_a_live = [9, 1, 0, 2];
            a.mobs
                .push(Mob::new(912, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(912, uuid_a_live);
            a.save_entities(true).unwrap();
            assert_eq!(saved_copies(a, uuid_a_live), 1);

            // Seed B's chunk on disk with an existing cow 911, then unload `b_chunk` from B's
            // `world.chunks` while B still owns it in SectionMap.
            let uuid_existing = [9, 1, 0, 1];
            b.mobs.push(Mob::new(
                911,
                cow.clone(),
                Vec3::new(FAR + 2.5, 64.0, 2.5),
                0.0,
            ));
            b.persist.uuids.insert(911, uuid_existing);
            b.save_entities(true).unwrap();
            assert_eq!(saved_copies(&b, uuid_existing), 1);
            b.mobs.retain(|m| m.id != 911);
            b.world.chunks.remove(&b_chunk);
            assert!(!b.world.chunks.contains_key(&b_chunk));

            // Add limbo cow 910 in B's unloaded-but-owned chunk, AND a stray cow 913 standing in
            // A's live chunk (which B does not own).
            let uuid_limbo = [9, 1, 0, 0];
            b.mobs.push(Mob::new(
                910,
                cow.clone(),
                Vec3::new(FAR + 4.5, 64.0, 4.5),
                0.0,
            ));
            b.persist.uuids.insert(910, uuid_limbo);
            let uuid_stray_in_a = [9, 1, 0, 3];
            b.mobs
                .push(Mob::new(913, cow, Vec3::new(6.5, 64.0, 6.5), 0.0));
            b.persist.uuids.insert(913, uuid_stray_in_a);

            // Terminal stop save on B:
            b.stop_region().unwrap();

            assert_eq!(
                saved_copies(&b, uuid_limbo),
                1,
                "limbo entity in B's unloaded-but-owned chunk must reach disk on stop"
            );
            assert_eq!(
                saved_copies(&b, uuid_existing),
                1,
                "existing on-disk entity in B's unloaded chunk must not be clobbered"
            );
            assert_eq!(
                saved_copies(a, uuid_a_live),
                1,
                "A's live lent chunk must not be clobbered by B's stop write"
            );
            assert_eq!(
                saved_copies(a, uuid_stray_in_a),
                0,
                "B must not write into chunk owned by live region A"
            );
            let _ = a_chunk;
        });
    });
}

/// #27355: an entity teleported from a loaded chunk into an unloaded one survives a terminal
/// save even when no region worker is active; a live save still leaves unloaded chunks alone.
#[test]
#[ignore = "daily"]
fn terminal_save_writes_teleported_entity_in_unloaded_chunk_with_no_active_regions() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        assert!(
            !game.regions_active(),
            "precondition: the single-region path is active"
        );
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        let uuid = [9, 7, 0, 0];
        let at = Vec3::new(100000.5, 64.0, 4.5);
        let far_chunk = ((at.x.floor() as i32) >> 4, 0);
        let mut mob = Mob::new(999, cow, at, 0.0);
        mob.previous = at;
        game.mobs.push(mob);
        game.persist.uuids.insert(999, uuid);

        game.save_entities(true).unwrap();
        assert_eq!(
            saved_copies_in(game, uuid, &[far_chunk]),
            0,
            "a live save must not write an entity in an unloaded chunk"
        );
        game.save_entities_with(true, true).unwrap();
        assert_eq!(
            saved_copies_in(game, uuid, &[far_chunk]),
            1,
            "a terminal save must write the entity into its unloaded chunk"
        );
        assert_eq!(
            saved_copies_in(game, uuid, &[(0, 0)]),
            0,
            "the old loaded chunk must not keep the teleported entity"
        );
    });
}

/// B2: server game with 0 local entities + 2 lent entities does NOT trigger false-positive
/// `save lost entities`, while a genuine partial loss IS flagged with per-entity diagnostics.
#[test]
#[ignore = "daily"]
fn entity_save_reconciliation_ignores_lent_regions_and_flags_partial_loss() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            b.regions.worker = true;
            // Make `a` act as the server game holding 0 local entities while region `b` holds 2
            // lent entities in `b`'s sections.
            a.regions.worker = false;
            a.regions.link = None;
            a.mobs.clear();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            b.mobs.push(Mob::new(
                920,
                cow.clone(),
                Vec3::new(FAR + 2.5, 64.0, 2.5),
                0.0,
            ));
            b.mobs.push(Mob::new(
                921,
                cow.clone(),
                Vec3::new(FAR + 4.5, 64.0, 4.5),
                0.0,
            ));
            let mut slot = super::regions::Slot::new(b, born.id);
            slot.entities = 2;
            let lent: std::sync::Arc<horizon_client::fast_hash::FxHashSet<(i32, i32)>> =
                std::sync::Arc::new(
                    slot.game
                        .as_ref()
                        .unwrap()
                        .world
                        .chunks
                        .keys()
                        .copied()
                        .collect(),
                );
            a.streaming.lent = Some(std::sync::Arc::clone(&lent));
            a.regions.resident.insert(
                a.dim,
                super::regions::ResidentSet {
                    games: vec![slot],
                    lent,
                    shared: std::sync::Arc::clone(&shared),
                },
            );
            assert_eq!(
                a.expected_saveable_entity_count(false),
                0,
                "server game with 0 local entities + 2 lent entities expects 0 of its own"
            );
            let held_keys: std::collections::HashSet<_> = a.world.chunks.keys().copied().collect();
            let inv = a.collect_save_entity_inventory();
            let empty_written = horizon_client::fast_hash::FxHashMap::default();
            let audit = a.reconcile_entity_save(&inv, &held_keys, &empty_written, false);
            assert_eq!(audit.expected, 0);
            assert_eq!(audit.missing, 0);
            assert!(
                !audit.has_loss(false),
                "0 local + 2 lent must not trigger false-positive loss"
            );

            // Genuine partial loss: 2 local saveable entities (one listed mob + one off-walk
            // end crystal) in a held, server-owned chunk; only 1 appears in `written_ids`.
            a.regions.resident.clear();
            a.streaming.lent = None;
            a.mobs
                .push(Mob::new(922, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.crystals.push(super::dragon::Crystal {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: 923,
                position: Vec3::new(6.5, 64.0, 6.5),
                show_bottom: true,
                time: 0,
                beam: None,
                invulnerable: false,
                fire_ticks: 0,
                fall: (false, 0.0),
                motion: Vec3::ZERO,
                rotation: [0.0; 2],
            });
            let held_keys: std::collections::HashSet<_> = a.world.chunks.keys().copied().collect();
            let inv = a.collect_save_entity_inventory();
            let mut partial_written = horizon_client::fast_hash::FxHashMap::default();
            partial_written.insert(922, (0, 0));
            let partial = a.reconcile_entity_save(&inv, &held_keys, &partial_written, false);
            assert_eq!(partial.expected, 2);
            assert_eq!(partial.written, 1);
            assert_eq!(partial.missing, 1);
            assert!(
                partial.has_loss(false),
                "partial loss (1 of 2 missing) must be flagged"
            );
            assert!(
                partial
                    .sample
                    .iter()
                    .any(|s| s.contains("missing-from-held-chunk") && s.contains("#923")),
                "diagnostic sample must name missing off-walk entity with reason: {:?}",
                partial.sample
            );
        });
    });
}

/// B6: `let_region_go` rescues a dead region's held parcels back to the server game so never-
/// written entities aren't lost, and an abandoned region's write fence prevents stale commits from
/// overwriting a replacement region's newer files.
#[test]
#[ignore = "daily"]
fn let_region_go_rescues_held_parcels_and_fence_blocks_abandoned_writes() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            // Part 1: B holds a never-written cow 930 in a held parcel, then watchdog lets B go.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            b.take_save_ask((1, 1));
            let uuid_rescued = [9, 3, 0, 0];
            a.mobs
                .push(Mob::new(930, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(930, uuid_rescued);
            cross(a, &mut b, FAR, &[930]);
            assert!(!mob_ids(&b).contains(&930), "cow 930 is held in B");

            // Check abandoned write fence BEFORE forgetting B: write a replacement entity to
            // disk, mark B abandoned, and verify B's save_level_pass and save_entities_with are
            // rejected without touching disk.
            let abandoned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            b.regions.abandoned = Some(std::sync::Arc::clone(&abandoned));
            let far_chunk = (FAR as i32) >> 4;
            let uuid_replacement = [9, 3, 0, 9];
            let replacement_tag = horizon_core::nbt::Tag::compound([
                ("id", horizon_core::nbt::Tag::String("minecraft:cow".into())),
                (
                    "UUID",
                    horizon_core::nbt::Tag::IntArray(uuid_replacement.to_vec()),
                ),
            ]);
            b.save
                .save_entities(vec![((far_chunk, 0), vec![replacement_tag])])
                .unwrap();
            abandoned.store(true, std::sync::atomic::Ordering::Release);
            assert!(
                b.save_level_pass(true, true, true).is_err(),
                "abandoned region save_level_pass must be fenced"
            );
            assert!(
                b.save_entities_with(true, true).is_err(),
                "abandoned region save_entities_with must be fenced"
            );
            assert_eq!(
                saved_copies(&b, uuid_replacement),
                1,
                "replacement region's file must remain intact after fenced abandoned write"
            );

            // Reset `abandoned` and hand B to `let_region_go` (failed-tick path with `Some(b)`).
            abandoned.store(false, std::sync::atomic::Ordering::Release);
            a.regions.worker = false;
            a.regions.link = None;
            let slot = super::regions::Slot::new(b, born.id);
            let mut set = super::regions::ResidentSet {
                games: vec![slot],
                lent: std::sync::Arc::default(),
                shared: std::sync::Arc::clone(&shared),
            };
            a.let_region_go(&mut set, 0, None, "test failed tick");
            assert_eq!(
                a.regions.crossing.waiting_entities_in_dim(a.dim),
                1,
                "let_region_go rescued B's held parcel into server game's waiting queue"
            );
            // Terminal write on server game adopts the rescued parcel and writes cow 930 to disk.
            a.adopt_parcels_for_terminal_write();
            assert!(mob_ids(a).contains(&930), "server adopted rescued cow 930");
            a.save_entities_with(true, true).unwrap();
            assert_eq!(
                saved_copies(a, uuid_rescued),
                1,
                "rescued held parcel entity reached disk"
            );
        });
    });
}

/// What a region hands over and writes at the end of a tick, first by one that is alive (`let_go` false: all of it
/// arrives), then by one the watchdog let go before (true: none of it does): an entity in another region's ground, a
/// player teleported there, the entities of a chunk it unloads, and the file of a player who leaves.
fn hands_over_and_writes(let_go: bool) {
    use super::region_tasks::Arrival;
    use horizon_client::lan::playerdata;
    use std::sync::{Arc, atomic::AtomicBool};
    crate::game::region_teleport_tests::on_server_stack(move || {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let b = a.region_topology().born.into_iter().next().unwrap();
            let conn = guest_conns(a)[0];
            let uuid = a.lan.as_ref().unwrap().hub.guest(conn).unwrap().uuid;
            // Saved before the hang: a cow in the chunk that is unloaded later, and the player's file.
            let (old, new) = ([9, 4, 0, 1], [9, 4, 0, 2]);
            let tag = horizon_core::nbt::Tag::compound([
                ("id", horizon_core::nbt::Tag::String("minecraft:cow".into())),
                ("UUID", horizon_core::nbt::Tag::IntArray(old.to_vec())),
            ]);
            a.save.save_entities(vec![((0, 0), vec![tag])]).unwrap();
            a.world_root = a.save.root.clone();
            let file = playerdata::path(&a.world_root, uuid);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"as the last save left it").unwrap();

            a.regions.abandoned = Some(Arc::new(AtomicBool::new(let_go)));
            a.player_autosaves.abandoned = a.regions.abandoned.clone();

            let mut guest = a.lan.as_mut().unwrap().hub.guests.take_for_save(0);
            a.save_guest(&mut guest);
            a.lan.as_mut().unwrap().hub.guests.insert(0, guest);
            let kept = std::fs::read(&file).unwrap() == b"as the last save left it";
            assert_eq!(kept, let_go, "the leaving player's file");

            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            a.mobs.clear();
            a.mobs
                .push(Mob::new(940, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(940, new);
            let chunk = Arc::clone(&a.world.chunks[&(0, 0)]);
            a.unload_entities(&[chunk]);
            a.save.flush().unwrap();
            assert_eq!(
                [saved_copies(a, old), saved_copies(a, new)],
                if let_go { [1, 0] } else { [0, 1] },
                "the unloaded chunk's entities"
            );

            a.mobs
                .push(Mob::new(941, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            shift(a, FAR, &[941]);
            a.hand_off_strays(None);
            assert_eq!(a.regions.tasks.has_parcels(b.id), !let_go, "the entity");

            a.teleport_player_task(
                uuid,
                Arrival {
                    dim: a.dim,
                    position: [FAR + 3.5, 64.0, 5.5],
                    rotation: None,
                    keep_motion: false,
                },
            );
            assert_eq!(a.regions.tasks.has_transfers(b.id), !let_go, "the player");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_region_hands_over_and_writes_what_it_holds_until_it_is_let_go() {
    hands_over_and_writes(false);
    hands_over_and_writes(true);
}

/// Regression for terminal vs non-shutdown saves: a live `save-all flush` (`drain = true`,
/// `terminal_shutdown = false`) must NOT write a live limbo entity to an unheld chunk on disk or
/// force-adopt round-gated held parcels, while a real `stop_region` shutdown MUST do both.
#[test]
#[ignore = "daily"]
fn non_shutdown_save_all_does_not_write_limbo_entity_while_stop_region_does() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            // Put B at saved=0 while A has saved round 1, then send a held parcel (cow 941) to B.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            b.take_save_ask((1, 1));
            let uuid_held = [9, 4, 0, 1];
            a.mobs
                .push(Mob::new(941, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(941, uuid_held);
            cross(a, &mut b, FAR, &[941]);
            assert!(!mob_ids(&b).contains(&941), "precondition: cow 941 is held");

            // Unload B's far chunk from `world.chunks` while B still owns it in SectionMap, and
            // place live limbo cow 940 inside that unheld chunk.
            let far_chunk = (FAR as i32) >> 4;
            let b_chunk = (far_chunk, 0);
            b.world.chunks.remove(&b_chunk);
            assert!(!b.world.chunks.contains_key(&b_chunk));
            let uuid_limbo = [9, 4, 0, 0];
            b.mobs
                .push(Mob::new(940, cow, Vec3::new(FAR + 4.5, 64.0, 4.5), 0.0));
            b.persist.uuids.insert(940, uuid_limbo);

            // Non-shutdown `drain = true, durable = true` save (`save_level(true)` / `save-all flush`):
            // must NOT write limbo cow 940 to the unheld chunk on disk and must NOT force-adopt
            // round-gated held parcel cow 941.
            b.save_level(true).unwrap();
            assert_eq!(
                saved_copies(&b, uuid_limbo),
                0,
                "non-shutdown save-all flush must not write a live limbo entity to an unheld chunk"
            );
            assert!(
                !mob_ids(&b).contains(&941),
                "non-shutdown save-all flush must not bypass round gating for held parcels"
            );
            assert_eq!(
                saved_copies(&b, uuid_held),
                0,
                "round-gated held parcel must stay off disk during non-shutdown save"
            );

            // Real shutdown (`stop_region`): DOES force-adopt held parcels and write limbo entities.
            b.stop_region().unwrap();
            assert_eq!(
                saved_copies(&b, uuid_limbo),
                1,
                "real stop_region shutdown must write limbo entity to disk"
            );
            assert!(
                mob_ids(&b).contains(&941),
                "real stop_region shutdown must adopt held parcel"
            );
            assert_eq!(
                saved_copies(&b, uuid_held),
                1,
                "real stop_region shutdown must write adopted held parcel to disk"
            );
        });
    });
}

/// Regression for B4 wait-loop hardening: a failed parked region save breaks cleanly out of
/// `wait_for_region_saves` without retrying until `hang_limit()`, and a panicking parked inbox
/// task is caught by `try_parked_save` without crashing the server thread.
#[test]
#[ignore = "daily"]
fn save_all_flush_handles_parked_panic_and_save_failure_without_spinning() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            a.regions.worker = false;
            a.regions.link = None;

            // Sub-case 1: a parked region whose save fails (lifted entity pass on its PassOwner)
            // breaks cleanly out of `wait_for_region_saves` instead of spinning for `hang_limit()`.
            let slot = super::regions::Slot::new(b, born.id);
            a.regions.resident.insert(
                a.dim,
                super::regions::ResidentSet {
                    games: vec![slot],
                    lent: std::sync::Arc::default(),
                    shared: std::sync::Arc::clone(&shared),
                },
            );
            let round = a.ask_regions_to_save(true);
            let began = std::time::Instant::now();
            super::region_cell::HANG_LIMIT.with(|limit| {
                limit.set(Some(std::time::Duration::from_secs(10)));
            });
            {
                let _scope = a.regions.resident.get(&a.dim).unwrap().games[0]
                    .game
                    .as_deref()
                    .unwrap()
                    .regions
                    .pass_owner
                    .scope();
                let _lease = horizon_client::join_seq::visibility::PassLease::enter();
                a.wait_for_region_saves(round);
            }
            super::region_cell::HANG_LIMIT.with(|limit| limit.set(None));
            assert!(
                began.elapsed() < std::time::Duration::from_secs(2),
                "failed parked save must break out immediately without spinning to hang_limit: took {:?}",
                began.elapsed()
            );

            // Sub-case 2: a panicking inbox task on a parked RegionCell is caught by
            // `try_parked_save` without unwinding onto the server thread.
            let mut set = a.regions.resident.remove(&a.dim).unwrap();
            let mut slot = set.games.remove(0);
            let b_game = slot.game.take().unwrap();
            slot.cell.park_for_test(b_game);
            slot.cell.post(|_| panic!("simulated region inbox panic"));
            let wait = slot.cell.try_parked_save((round + 1, round + 1), round + 1);
            assert!(
                matches!(wait, super::region_cell::SaveWait::Gone),
                "panicking parked inbox task must report SaveWait::Gone"
            );
            assert!(
                matches!(
                    slot.cell.watch(),
                    super::region_cell::Watch::Failed(_, Some(_))
                ),
                "panicking parked inbox task must mark cell failed and retain game for watchdog rescue"
            );
        });
    });
}

/// Regression for #24805 follow-up (2A): once a region is abandoned by the watchdog and the server
/// recovers its raids / End dragon fight and saves newer state, a resuming abandoned thread calling
/// `write_shared_raids`, `save_raids`, or `save_fight` must not overwrite the recovered files.
#[test]
#[ignore = "daily"]
fn abandoned_region_cannot_overwrite_recovered_raids_or_dragon_fight() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();

            let abandoned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            b.regions.abandoned = Some(std::sync::Arc::clone(&abandoned));

            // 1. Raids: B holds a stale raid (center x=100), server recovers and writes newer
            // state for it (center x=999). Abandoned B must not overwrite `raids.dat`.
            let raids_path = a.raids_path(a.dim);
            b.load_raids();
            let (id, _) = b.raiding.raids.create_or_extend([100, 64, 0], 2, None, 1);
            b.post_raids_copy();

            abandoned.store(true, std::sync::atomic::Ordering::Release);
            a.recover_level_owned(born.id);
            a.load_raids();
            assert_eq!(
                a.raiding.raids.map.get(&id).map(|r| r.center),
                Some([100, 64, 0]),
                "the server takes the abandoned region's raid back"
            );
            let mut newer_raid = horizon_client::raid::Raid::new([999, 64, 0], 2, 2);
            newer_raid.groups_spawned = 3;
            a.raiding.raids.map.insert(id, newer_raid);
            a.raiding.raids.dirty = true;
            assert!(a.write_shared_raids(&raids_path));

            // Resuming abandoned B tries to commit stale raids directly.
            assert!(
                !b.write_shared_raids(&raids_path),
                "abandoned region write_shared_raids must refuse commit"
            );
            b.save_raids();
            let disk_raids = horizon_client::save::read_saved_dat(&raids_path)
                .and_then(|t| t.get("data").cloned())
                .map(|d| horizon_client::raid::Raids::from_nbt(&d, 0))
                .expect("raids.dat must exist");
            assert_eq!(
                disk_raids
                    .map
                    .get(&id)
                    .map(|r| (r.center, r.groups_spawned)),
                Some(([999, 64, 0], 3)),
                "abandoned region must not overwrite newer recovered raids.dat"
            );

            // 2. Dragon fight: server writes newer `killed = true`; abandoned B holding stale
            // `killed = false` must not overwrite `ender_dragon_fight.dat`.
            let fight_path = a.fight_path();
            a.fight = super::dragon::Fight::default();
            a.fight.loaded = true;
            a.fight.killed = true;
            a.fight.previously_killed = true;
            a.fight.dirty = true;
            a.save_fight();

            b.fight = super::dragon::Fight::default();
            b.fight.loaded = true;
            b.fight.killed = false;
            b.fight.previously_killed = false;
            b.fight.dirty = true;
            b.save_fight();
            assert!(
                b.fight.dirty,
                "abandoned region save_fight must not mark fight clean or write file"
            );
            let disk_fight = horizon_client::save::read_saved_dat(&fight_path)
                .and_then(|t| t.get("data").cloned())
                .expect("ender_dragon_fight.dat must exist");
            assert_eq!(
                disk_fight.get("dragon_killed"),
                Some(&horizon_core::nbt::Tag::Byte(1)),
                "abandoned region must not overwrite newer recovered dragon fight file"
            );
        });
    });
}

/// Regression for #24805 follow-up (2B): a fresh XP orb without a pre-existing UUID in
/// `persist.uuids` must remember the UUID generated on its first save, so repeated terminal saves
/// into an unheld limbo chunk update one record instead of duplicating XP on disk.
#[test]
#[ignore = "daily"]
fn fresh_xp_orb_persists_uuid_without_duplicating_across_terminal_limbo_saves() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);

            let far_chunk = (FAR as i32) >> 4;
            b.world.chunks.remove(&(far_chunk, 0));
            let orb_id = 955;
            b.orbs.push(horizon_client::entities::ExperienceOrb::new(
                orb_id,
                Vec3::new(FAR + 2.5, 64.0, 2.5),
                Vec3::ZERO,
                17,
            ));
            assert!(!b.persist.uuids.contains_key(&orb_id));

            b.save_entities_with(true, true).unwrap();
            let assigned = *b
                .persist
                .uuids
                .get(&orb_id)
                .expect("first save_orb must record the generated UUID in persist.uuids");
            b.save_entities_with(true, true).unwrap();
            assert_eq!(
                b.persist.uuids.get(&orb_id).copied(),
                Some(assigned),
                "second save must reuse the same UUID"
            );

            let on_disk = b.save.load_entities(far_chunk, 0);
            let orbs: Vec<_> = on_disk
                .iter()
                .filter(|t| {
                    t.get("id")
                        == Some(&horizon_core::nbt::Tag::String(
                            "minecraft:experience_orb".into(),
                        ))
                })
                .collect();
            assert_eq!(
                orbs.len(),
                1,
                "repeated terminal limbo saves must not duplicate a fresh XP orb on disk"
            );
        });
    });
}

/// Regression for #24805 follow-up (2C): a terminal limbo merge that hits an on-disk entity record of
/// an unknown compression type must return an error, preserve the file on disk, still save healthy held chunks,
/// and succeed once the chunk becomes readable again.
#[test]
#[ignore = "daily"]
fn terminal_limbo_merge_surfaces_read_failure_without_clobbering_disk() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            let far_chunk = (FAR as i32) >> 4;
            // Put one live cow in held chunk `(far_chunk, 0)` and one limbo cow in unheld,
            // unowned chunk `(limbo_chunk, 0)` in a distinct region file so corrupting the
            // limbo chunk's region file cannot overlap the held chunk's region file.
            let limbo_chunk = far_chunk + 32;
            let uuid_held = [9, 6, 0, 1];
            let uuid_limbo = [9, 6, 0, 2];
            b.mobs.push(Mob::new(
                961,
                cow.clone(),
                Vec3::new(FAR + 2.5, 64.0, 2.5),
                0.0,
            ));
            b.persist.uuids.insert(961, uuid_held);
            b.mobs.push(Mob::new(
                962,
                cow,
                Vec3::new(f64::from(limbo_chunk * 16) + 2.5, 64.0, 2.5),
                0.0,
            ));
            b.persist.uuids.insert(962, uuid_limbo);

            // The record of `(limbo_chunk, 0)` on disk has a compression type nobody knows.
            let rx = limbo_chunk.div_euclid(32);
            let lx = limbo_chunk.rem_euclid(32) as usize;
            let entities_dir = b.save.root.join("entities");
            std::fs::create_dir_all(&entities_dir).unwrap();
            let region_path = entities_dir.join(format!("r.{rx}.0.mca"));
            let mut corrupt = vec![0u8; 3 * 4096];
            corrupt[lx * 4..lx * 4 + 4].copy_from_slice(&((2u32 << 8) | 1u32).to_be_bytes());
            let s2 = 2 * 4096;
            corrupt[s2..s2 + 4].copy_from_slice(&16u32.to_be_bytes());
            corrupt[s2 + 4] = 127;
            corrupt[s2 + 5..s2 + 20].fill(0xFF);
            std::fs::write(&region_path, &corrupt).unwrap();

            assert!(
                b.save_entities_with(true, true).is_err(),
                "terminal limbo merge with unreadable chunk must return Err"
            );
            assert_eq!(
                std::fs::read(&region_path).unwrap(),
                corrupt,
                "corrupt entity file must remain protected on disk"
            );
            assert_eq!(
                saved_copies(&b, uuid_held),
                1,
                "healthy held chunk in the same terminal save must still persist"
            );
            // A terminal shutdown save (`save_game_for_shutdown_if_storage_healthy`) must still
            // write `level.dat` even when a corrupt limbo entity chunk causes an error to be
            // returned at the end.
            let level_dat = b.world_root.join("level.dat");
            let _ = std::fs::remove_file(&level_dat);
            assert!(
                b.save_game_for_shutdown_if_storage_healthy().is_err(),
                "shutdown save must still surface the unreadable limbo chunk error"
            );
            assert!(
                level_dat.exists(),
                "shutdown save must still write level.dat despite a corrupt limbo entity chunk"
            );

            // Once the corrupt file is cleared and the level reopens its save handle, a retry
            // succeeds and writes the limbo cow.
            std::fs::remove_file(&region_path).unwrap();
            b.save = std::sync::Arc::new(horizon_client::save::SaveDir::new(
                b.save.root.clone(),
                horizon_client::chunk::LevelShape::OVERWORLD,
            ));
            b.save_entities_with(true, true).unwrap();
            assert_eq!(
                saved_copies_in(&b, uuid_limbo, &[(limbo_chunk, 0)]),
                1,
                "limbo cow must persist once the entity chunk becomes readable again"
            );
        });
    });
}

/// Regression for `/list` with regions enabled: console `/list` on the global server game lists
/// players held by worker regions even when the global hub holds 0 local players, while a
/// non-privileged player's `/list` excludes cross-region vanished players.
#[test]
#[ignore = "daily"]
fn list_command_includes_worker_region_players_and_respects_cross_region_vanish() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;

            // Make a the global command host. Otherwise it forwards /list to an absent server.
            a.regions.worker = false;
            a.regions.link = None;
            // This fixture skips the ticks that publish the guests to other hubs.
            a.lan.as_ref().unwrap().hub.publish_roster();
            b.lan.as_ref().unwrap().hub.publish_roster();
            let list_ctx = a.ui.dispatcher.0.parse("list", &a.ui.registries).context;

            // Server console `/list` on `a`: `a` holds guest 12 locally, `b` holds guest 13 in a
            // worker region. Both must appear in console `/list`.
            let console_count = a.cmd_list(&list_ctx).unwrap();
            assert_eq!(
                console_count, 2,
                "console /list must count both local and worker-region players"
            );

            // Vanish guest 13 in worker region `b` behind a permission node that guest 12 lacks.
            let node =
                mod_api::PermissionNode::new("staff.see", mod_api::PermissionValueType::Boolean);
            let staff = b.player(13).unwrap();
            assert!(b.player_hide_node(staff, Some(&node)));

            // Console still sees both players.
            assert_eq!(
                a.cmd_list(&list_ctx).unwrap(),
                2,
                "privileged console /list must still see vanished players across regions"
            );

            // Non-privileged guest 12 running `/list` sees only themselves (1), not vanished 13.
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.permission = 0)
                .unwrap();
            let guest_count = a.as_guest(12, |g| g.cmd_list(&list_ctx).unwrap()).unwrap();
            assert_eq!(
                guest_count, 1,
                "non-privileged guest /list must exclude cross-region vanished players"
            );

            // A console command invoked while a guest turn is active (`lan_acting = Some(12)`)
            // must select the console viewer from `command_source` instead of filtering by guest 12.
            let (console_ran, console_lines) = a
                .as_guest(12, |g| g.run_console_command("list", true))
                .unwrap();
            assert!(console_ran);
            assert!(
                console_lines.iter().any(|line| line.plain().contains("2")),
                "console /list during a guest turn must list both players, got: {:?}",
                console_lines.iter().map(|l| l.plain()).collect::<Vec<_>>()
            );

            // Far player 13 (in worker region `b`) must be classified as online by SERVER's
            // permission host so online-only permission handlers evaluate consistently.
            assert!(
                super::native_permissions::PermissionHost::online_level(&*a, staff.uuid())
                    .is_some(),
                "far worker-region player must be online in SERVER's PermissionHost"
            );

            // A non-console acting guest whose connection is absent must fail closed (0),
            // never falling back to the privileged console view.
            let prev_acting = a.lan_acting.replace(999);
            let missing_count = a.cmd_list(&list_ctx).unwrap();
            a.lan_acting = prev_acting;
            assert_eq!(
                missing_count, 0,
                "missing acting guest must fail closed instead of leaking hidden players"
            );
        });
    });
}

/// An ender pearl player 12 threw, hanging in the air at `x` in `game`.
fn hanging_pearl(game: &mut Game<'_>, x: f64) {
    let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
        "{{id:\"minecraft:ender_pearl\",Pos:[{x}d,101.0d,5.5d],Motion:[0d,0d,0d],NoGravity:1b,\
         UUID:[I;7,7,7,1],Owner:[I;0,0,0,12]}}"
    ))
    .unwrap();
    game.load_throwable(tag, Some([7, 7, 7, 1]), None);
}

/// The chunk and remaining ticks of each `ENDER_PEARL` ticket `game` holds.
fn pearl_tickets(game: &Game<'_>) -> Vec<((i32, i32), i64)> {
    game.tickets
        .ender_pearl_tickets()
        .iter()
        .map(|t| (t.chunk, t.ticks_left))
        .collect()
}

/// A tick of `game` as far as its tickets and projectiles go.
fn tick_pearls(game: &mut Game<'_>) {
    game.update_chunk_tickets();
    game.tickets.tick_portal(|_| true);
    game.tick_projectiles_now().unwrap();
}

/// A region that splits: the pearl's ticket goes with the pearl, survives the server's settings the new
/// region gets before its first tick, and stays behind neither in the region it left nor, from the server's
/// own tickets, in the new one.
#[test]
#[ignore = "daily"]
fn a_split_takes_an_ender_pearls_ticket_along_and_leaves_no_copy() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            let mut server = super::regions::tests::spare_game(a);
            hanging_pearl(a, FAR + 5.5);
            a.tickets.add_ender_pearl((300, 0));
            // The first tick renews: 40, then nine ticks run down.
            for _ in 0..10 {
                tick_pearls(a);
            }
            assert_eq!(pearl_tickets(a), [((300, 0), 31)]);

            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            server.tickets.add_ender_pearl((0, 0));
            b.copy_tick_settings_from(&server);
            assert_eq!(pearl_tickets(&b), [((300, 0), 31)]);

            a.hand_off_strays(None);
            assert_eq!(pearl_tickets(a), [], "a stale copy stayed behind");
        });
    });
}

/// A pearl that flies over a border into ground no player is near goes on ticking there and renews its
/// ticket, and its sender keeps none.
#[test]
#[ignore = "daily"]
fn an_ender_pearl_goes_on_ticking_past_a_region_border_with_nobody_near() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            a.lan.as_ref().unwrap().hub.publish_roster();
            b.lan.as_mut().unwrap().hub.guests.remove(0);
            b.update_chunk_tickets();
            assert!(!b.tickets.levels().entity_ticking(300, 0));

            hanging_pearl(a, FAR - 0.3);
            a.creatures.projectiles.for_each_mut(|p| p.velocity.x = 0.5);
            a.tickets.add_ender_pearl((299, 0));
            tick_pearls(a);
            a.hand_off_strays(None);
            assert_eq!(a.creatures.projectiles.iter().count(), 0);
            assert_eq!(pearl_tickets(a), [], "the sender kept a ticket");

            b.run_region_tasks();
            assert_eq!(pearl_tickets(&b), [((300, 0), 40)]);
            b.creatures.projectiles.for_each_mut(|p| p.velocity.x = 0.0);
            // Longer than one ticket lasts.
            for tick in 0..60 {
                tick_pearls(&mut b);
                b.update_chunk_tickets();
                assert!(
                    b.tickets.levels().entity_ticking(300, 0),
                    "the pearl froze after {tick} ticks"
                );
            }
            assert_eq!(b.creatures.projectiles.iter().count(), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_merges_an_unloaded_column_in_another_workers_section() {
    stop_with_unloaded_column((301, 0), true, false);
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_merges_an_unloaded_column_on_server_ground() {
    stop_with_unloaded_column((2000, 0), false, false);
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_merges_a_lent_column_after_its_section_was_released() {
    stop_with_unloaded_column((2000, 0), false, true);
}

fn stop_with_unloaded_column(key: (i32, i32), worker_owned: bool, lent: bool) {
    crate::game::region_teleport_tests::on_server_stack(move || {
        region_of_two_far_players(|server, spare, shared, spares| {
            spares.give(spare);
            let mut b = server
                .region_topology()
                .born
                .into_iter()
                .next()
                .unwrap()
                .game;
            let mut a = super::regions::tests::spare_game(server);
            a.regions.link = server.regions.link.take();
            server.regions.worker = false;
            for w in [&mut a, &mut b] {
                w.regions.worker = true;
                w.save = server.save.clone();
                w.world_root = server.world_root.clone();
            }
            assert_eq!(b.world.chunks.remove(&key).is_some(), worker_owned);
            assert!(!server.world.chunks.contains_key(&key));
            assert!(!a.world.chunks.contains_key(&key));
            assert_eq!(a.chunk_owned_by_other_region(key), worker_owned);
            assert!(!b.chunk_owned_by_other_region(key));
            let old = [9, 3, 0, 0];
            let tag = horizon_core::nbt::Tag::compound([
                ("id", horizon_core::nbt::Tag::String("minecraft:cow".into())),
                ("UUID", horizon_core::nbt::Tag::IntArray(old.to_vec())),
            ]);
            server.save.save_entities(vec![(key, vec![tag])]).unwrap();
            let pos = Vec3::new(f64::from(key.0 * 16) + 2.5, 64., 4.);
            let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
            a.mobs.push(Mob::new(931, cow.clone(), pos, 0.));
            a.persist.uuids.insert(931, [9, 3, 1, 0]);
            server.mobs.push(Mob::new(932, cow, pos, 0.));
            server.persist.uuids.insert(932, [9, 3, 2, 0]);
            if !worker_owned && !lent {
                let home = (-1, 0);
                a.world
                    .chunks
                    .insert(home, server.world.chunks.remove(&home).unwrap());
                let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
                a.mobs
                    .push(Mob::new(933, cow.clone(), Vec3::new(-4., 64., 4.), 0.));
                a.persist.uuids.insert(933, old);
                b.mobs.push(Mob::new(934, cow, pos, 0.));
                b.persist.uuids.insert(934, [9, 3, 4, 0]);
            }
            let games = [a, b]
                .into_iter()
                .map(|w| {
                    let uid = w.queue_id();
                    super::regions::Slot::new(w, uid)
                })
                .collect();
            let on_server_ground = !worker_owned && !lent;
            let lent = std::sync::Arc::new(lent.then_some(key).into_iter().collect());
            server.streaming.lent = Some(std::sync::Arc::clone(&lent));
            server.regions.resident.insert(
                server.dim,
                super::regions::ResidentSet {
                    games,
                    lent,
                    shared,
                },
            );
            server.stop_regions();
            server.save_entities_with(true, true).unwrap();
            if on_server_ground {
                assert_eq!(saved_copies_in(server, [9, 3, 4, 0], &[key]), 1);
                assert_eq!(saved_copies_in(server, old, &[(-1, 0)]), 1);
                assert_eq!(saved_copies_in(server, old, &[key]), 0);
            } else {
                assert_eq!(saved_copies_in(server, old, &[key]), 1);
            }
            for uuid in [[9, 3, 1, 0], [9, 3, 2, 0]] {
                assert_eq!(saved_copies_in(server, uuid, &[key]), 1, "{uuid:?}");
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn parcel_in_a_server_held_chunk_survives_both_terminal_writes() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();
            // The server still has this column when B claims its section.
            let key = (301, 0);
            let column = b.world.chunks.remove(&key).unwrap();
            shared.set_server_held([key].into_iter());
            assert!(shared.server_holds(key));
            assert!(!b.chunk_owned_by_other_region(key));
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            b.take_save_ask((1, 1));
            let uuid = [85, 6, 9, 1];
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            a.mobs
                .push(Mob::new(901, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(901, uuid);
            cross(a, &mut b, FAR + 16., &[901]);
            assert!(!mob_ids(a).contains(&901));
            // Reuse the sender as the server, with the column it held before the claim.
            a.regions.worker = false;
            a.regions.link = None;
            let uid = b.queue_id();
            a.regions.resident.insert(
                a.dim,
                super::regions::ResidentSet {
                    games: vec![super::regions::Slot::new(b, uid)],
                    lent: Default::default(),
                    shared,
                },
            );
            a.world.chunks.insert(key, column);
            assert!(!a.chunk_owned_by_other_region(key));
            a.stop_regions();
            let slot = &a.regions.resident[&a.dim].games[0];
            assert!(slot.stopped);
            assert!(!mob_ids(slot.game.as_deref().unwrap()).contains(&901));
            assert!(mob_ids(a).contains(&901));
            a.save_entities_with(true, true).unwrap();
            assert_eq!(saved_copies_in(a, uuid, &[key]), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn two_parked_regions_save_passengers_with_the_holder_of_the_column() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|server, mut first, _, _| {
            let mut second = super::regions::tests::spare_game(server);
            let mut holder = super::regions::tests::spare_game(server);
            let key = (20, 0);
            let pos = Vec3::new(322.5, 64., 4.);
            let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
            for w in [&mut first, &mut second, &mut holder] {
                w.regions.worker = true;
                w.save = server.save.clone();
                w.world_root = server.world_root.clone();
            }
            holder.world.chunks.insert(
                key,
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(key.0, key.1)),
            );
            holder.mobs.push(Mob::new(920, cow.clone(), pos, 0.));
            holder.persist.uuids.insert(920, [9, 2, 0, 0]);
            first
                .boats
                .push(super::boats::Boat::new(910, "oak".into(), pos, 0.));
            first.persist.uuids.insert(910, [9, 1, 0, 0]);
            let mut rider = Mob::new(911, cow.clone(), pos, 0.);
            rider.extra.mount = Some(910);
            first.mobs.push(rider);
            first.persist.uuids.insert(911, [9, 1, 1, 0]);
            second.mobs.push(Mob::new(921, cow.clone(), pos, 0.));
            second.persist.uuids.insert(921, [9, 2, 1, 0]);
            second.mobs.push(Mob::new(922, cow, pos, 0.));
            second.persist.uuids.insert(922, [9, 2, 0, 0]);
            server.stop_handover(
                &mut [&mut holder, &mut first, &mut second],
                &Default::default(),
            );
            assert!(first.boats.is_empty() && first.mobs.is_empty() && second.mobs.is_empty());
            assert_eq!(mob_ids(&holder), [911, 920, 921]);
            holder.save_entities_with(true, true).unwrap();
            let open = horizon_client::save::SaveDir::new(
                server.save.root.clone(),
                horizon_client::save::LevelShape::OVERWORLD,
            );
            let trees = open.try_load_entities(key.0, key.1).unwrap();
            use horizon_core::nbt::Tag;
            let ids = |t: &Tag| t.get("UUID").cloned();
            assert_eq!(trees.len(), 3);
            let boat = trees
                .iter()
                .find(|t| ids(t) == Some(Tag::IntArray(vec![9, 1, 0, 0])))
                .unwrap();
            let Some(Tag::List(riders)) = boat.get("Passengers") else {
                panic!("missing rider")
            };
            assert_eq!(
                riders.iter().map(ids).collect::<Vec<_>>(),
                [Some(Tag::IntArray(vec![9, 1, 1, 0]))]
            );
            assert_eq!(saved_copies_in(&holder, [9, 2, 0, 0], &[key]), 1);
            assert_eq!(saved_copies_in(&holder, [9, 2, 1, 0], &[key]), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_uses_the_cows_chunk_not_its_leash_anchor() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|server, mut w, _, _| {
            let at = Vec3::new(15.5, 64., 4.);
            let mut cow = Mob::new(
                931,
                server.res.mob_types().get("minecraft:cow").unwrap().clone(),
                at,
                0.,
            );
            cow.extra.leash = Some(Holder::Knot([16, 64, 4]));
            w.mobs.push(cow);
            w.persist.uuids.insert(931, [9, 3, 1, 0]);
            let column = server.world.chunks.remove(&(1, 0)).unwrap();
            w.world.chunks.insert((1, 0), column);
            server.stop_handover(&mut [&mut w], &Default::default());
            server.save_entities_with(true, true).unwrap();
            assert_eq!(saved_copies_in(server, [9, 3, 1, 0], &[(0, 0)]), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_unique_riders_and_skips_discarded_boats() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|server, mut w, _, _| {
            let at = Vec3::new(5.5, 64., 4.);
            let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
            let boat = |id| super::boats::Boat::new(id, "oak".into(), at, 0.);
            server.boats.push(boat(940));
            server.persist.uuids.insert(940, [9, 4, 0, 0]);
            server.mobs.push(Mob::new(943, cow.clone(), at, 0.));
            server.persist.uuids.insert(943, [9, 4, 3, 0]);
            w.save = server.save.clone();
            w.world
                .chunks
                .insert((1, 0), server.world.chunks.remove(&(1, 0)).unwrap());
            for (id, root, rider) in [(950, 0, 1), (952, 2, 3)] {
                w.boats.push(boat(id));
                w.persist.uuids.insert(id, [9, 4, root, 0]);
                let mut m = Mob::new(id + 1, cow.clone(), at, 0.);
                m.extra.mount = Some(id);
                if id == 950 {
                    m.position.x = 16.1;
                }
                w.mobs.push(m);
                w.persist.uuids.insert(id + 1, [9, 4, rider, 0]);
            }
            w.boats.push(boat(954));
            w.persist.uuids.insert(954, [9, 4, 4, 0]);
            w.persist.removals.push(super::commands::Target::Boat(954));
            server.stop_handover(&mut [&mut w], &Default::default());
            let unique = w.mobs.iter().find(|m| m.id == 951).unwrap();
            assert_eq!(unique.extra.mount, None);
            assert!(!server.boats.iter().any(|b| b.id == 954));
            server.save_entities_with(true, true).unwrap();
            w.save_entities_with(true, true).unwrap();
            use horizon_core::nbt::Tag;
            for id in 0..5 {
                assert_eq!(
                    saved_copies_in(server, [9, 4, id, 0], &[(0, 0), (1, 0)]),
                    usize::from(id != 4)
                );
            }
            assert_eq!(saved_copies_in(server, [9, 4, 1, 0], &[(1, 0)]), 1);
            let saved = server.save.load_entities(0, 0);
            let boat = saved
                .iter()
                .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 2, 0])))
                .unwrap();
            assert!(
                boat.get("Passengers")
                    .is_none_or(|p| matches!(p, Tag::List(r) if r.is_empty()))
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_leaves_the_ridden_boat_in_the_player_file() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|game, mut holder, _, _| {
            game.world_root = game.save.root.clone();
            holder.save = game.save.clone();
            let key = (1, 0);
            holder
                .world
                .chunks
                .insert(key, game.world.chunks.remove(&key).unwrap());
            let conn = guest_conns(game)[0];
            let hub = &mut game.lan.as_mut().unwrap().hub;
            let player = hub.guest(conn).unwrap().uuid;
            hub.update_guest(conn, |g| g.vehicle = Some(970)).unwrap();
            let uuid = [9, 7, 0, 0];
            game.boats.push(super::boats::Boat::new(
                970,
                "oak".into(),
                Vec3::new(16.1, 64., 4.),
                0.,
            ));
            game.persist.uuids.insert(970, uuid);
            let mut stray = super::regions::tests::spare_game(game);
            stray.boats.push(super::boats::Boat::new(
                971,
                "oak".into(),
                Vec3::new(16.1, 64., 4.),
                0.,
            ));
            stray.persist.uuids.insert(971, uuid);
            game.stop_handover(&mut [&mut holder, &mut stray], &Default::default());
            game.stop_players.get_or_insert_default();
            game.save_leaving_guests();
            holder.save_entities_with(true, true).unwrap();
            let file = horizon_client::lan::playerdata::path(&game.world_root, player);
            let saved = horizon_client::save::read_dat(&file).unwrap();
            assert_eq!(
                saved
                    .get("RootVehicle")
                    .and_then(|v| v.get("Entity"))
                    .and_then(|e| e.get("UUID")),
                Some(&horizon_core::nbt::Tag::IntArray(uuid.to_vec()))
            );
            assert_eq!(saved_copies_in(game, uuid, &[key]), 0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_leash_uuids_on_both_sides() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|game, mut holder, _, _| {
            holder.save = game.save.clone();
            holder
                .world
                .chunks
                .insert((1, 0), game.world.chunks.remove(&(1, 0)).unwrap());
            let mut boat = super::boats::Boat::new(980, "oak".into(), Vec3::new(16.1, 64., 4.), 0.);
            boat.leash = Some(Holder::Mob(101));
            game.boats.push(boat);
            game.persist.uuids.insert(980, [9, 8, 0, 0]);
            game.persist.uuids.insert(101, [1, 0, 1, 0]);
            let mut cow = Mob::new(
                981,
                game.res.mob_types().get("minecraft:cow").unwrap().clone(),
                Vec3::new(15.9, 64., 4.),
                0.,
            );
            cow.extra.leash = Some(Holder::Boat(980));
            game.mobs.push(cow);
            game.persist.uuids.insert(981, [9, 8, 1, 0]);
            game.stop_handover(&mut [&mut holder], &Default::default());
            holder.save_entities_with(true, true).unwrap();
            game.save_entities_with(true, true).unwrap();
            for (x, id, lead) in [
                (0, [9, 8, 1, 0], [9, 8, 0, 0]),
                (1, [9, 8, 0, 0], [1, 0, 1, 0]),
            ] {
                use horizon_core::nbt::Tag;
                let tags = game.save.try_load_entities(x, 0).unwrap();
                let tag = tags
                    .iter()
                    .find(|t| t.get("UUID") == Some(&Tag::IntArray(id.to_vec())))
                    .unwrap();
                assert_eq!(
                    tag.get("leash").and_then(|l| l.get("UUID")),
                    Some(&Tag::IntArray(lead.to_vec()))
                );
            }
        });
    });
}
/// Stop a server with one worker holding (301, 0), then read both saves afresh.
fn stop_at_border(
    setup: impl FnOnce(&mut Game<'_>, &mut Game<'_>) + Send + 'static,
) -> (Vec<horizon_core::nbt::Tag>, Vec<horizon_core::nbt::Tag>) {
    let (tx, rx) = std::sync::mpsc::channel();
    crate::game::region_teleport_tests::on_server_stack(move || {
        region_of_two_far_players(|server, spare, shared, spares| {
            spares.give(spare);
            let mut worker = server
                .region_topology()
                .born
                .into_iter()
                .next()
                .unwrap()
                .game;
            worker.regions.worker = true;
            worker.save = server.save.clone();
            worker.world_root = server.world_root.clone();
            server.regions.worker = false;
            shared
                .map
                .release_all(server.regions.link.take().unwrap().id);
            setup(server, &mut worker);
            let uid = worker.queue_id();
            server.regions.resident.insert(
                server.dim,
                super::regions::ResidentSet {
                    games: vec![super::regions::Slot::new(worker, uid)],
                    lent: Default::default(),
                    shared,
                },
            );
            server.stop_regions();
            server.save_entities_with(true, true).unwrap();
            let open = horizon_client::save::SaveDir::new(
                server.save.root.clone(),
                horizon_client::save::LevelShape::OVERWORLD,
            );
            tx.send((open.load_entities(0, 0), open.load_entities(301, 0)))
                .unwrap();
        });
    });
    rx.recv().unwrap()
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_carries_a_retained_passenger() {
    use horizon_core::nbt::Tag;
    let (_, saved) = stop_at_border(|server, _| {
        let pos = Vec3::new(FAR + 18., 64., 4.);
        server
            .boats
            .push(super::boats::Boat::new(941, "oak".into(), pos, 0.));
        server.persist.uuids.insert(941, [9, 4, 1, 0]);
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut rider = Mob::new(942, cow, pos, 0.);
        rider.extra.mount = Some(941);
        server
            .persist
            .off_level
            .insert(942, super::persist::OffLevel::Mob(rider));
        server.persist.uuids.insert(942, [9, 4, 2, 0]);
        server
            .persist
            .raw
            .insert(942, Tag::compound([("Kept", Tag::Int(44))]));
    });
    let boat = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 1, 0])))
        .unwrap();
    let Some(Tag::List(riders)) = boat.get("Passengers") else {
        panic!("missing retained passenger")
    };
    assert_eq!(riders.len(), 1);
    assert_eq!(
        riders[0].get("UUID"),
        Some(&Tag::IntArray(vec![9, 4, 2, 0]))
    );
    assert_eq!(riders[0].get("Kept"), Some(&Tag::Int(44)));
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_preserves_the_crystals_loaded_fields() {
    use horizon_core::nbt::{Tag, parse_snbt};
    let (_, saved) = stop_at_border(|server, worker| {
        let (tag, _) = parse_snbt(
            r#"{id:"minecraft:end_crystal",Pos:[4818d,64d,4d],UUID:[I;9,4,3,0],PortalCooldown:77}"#,
        )
        .unwrap();
        server.spawn_loaded_entity((301, 0), tag, None);
        {
            let at = Vec3::new(4820., 64., 4.);
            let key = super::persist::anon_key("minecraft:end_crystal", at);
            worker
                .persist
                .anon
                .insert(key, (at, Tag::compound([("Kept", Tag::Int(60))])));
        }
        let (tag, _) = parse_snbt(
            r#"{id:"minecraft:end_crystal",Pos:[4820d,64d,4d],UUID:[I;9,4,8,0],PortalCooldown:50,Kept:50}"#,
        )
        .unwrap();
        server.spawn_loaded_entity((301, 0), tag, None);
    });
    let crystal = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 3, 0])))
        .unwrap();
    assert_eq!(crystal.get("PortalCooldown"), Some(&Tag::Int(77)));
    let second = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 8, 0])))
        .unwrap();
    assert_eq!(second.get("PortalCooldown"), Some(&Tag::Int(50)));
    assert_eq!(second.get("Kept"), Some(&Tag::Int(60)));
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_reads_a_repaired_destination_before_saving() {
    use horizon_core::nbt::{Tag, parse_snbt};
    let (_, saved) = stop_at_border(|server, worker| {
        let (tag, _) =
            parse_snbt(r#"{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,4,4,0],Health:20f,Passengers:[{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,4,7,0]}]}"#).unwrap();
        let (other, _) =
            parse_snbt(r#"{id:"minecraft:cow",Pos:[4819d,64d,4d],UUID:[I;9,4,5,0]}"#).unwrap();
        server
            .save
            .save_entities(vec![((301, 0), vec![tag, other])])
            .unwrap();
        std::sync::Arc::make_mut(worker.world.chunks.get_mut(&(301, 0)).unwrap()).entity_read =
            horizon_client::chunk::EntityRead::Unreadable;
        let (tag, _) =
            parse_snbt(r#"{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,4,4,0],Health:4f}"#)
                .unwrap();
        server.spawn_loaded_entity((301, 0), tag, None);
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server
            .mobs
            .push(Mob::new(946, cow, Vec3::new(FAR + 20., 64., 4.), 0.));
        server.persist.uuids.insert(946, [9, 4, 6, 0]);
    });
    let live = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 4, 0])))
        .unwrap();
    assert_eq!(live.get("Health"), Some(&Tag::Float(4f32.to_bits())));
    for n in 4..=7 {
        assert_eq!(
            saved
                .iter()
                .filter(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, n, 0])))
                .count(),
            1,
            "cow {n}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_the_shooter_of_a_projectile_that_stays() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    use horizon_core::nbt::Tag;
    let (saved, _) = stop_at_border(|server, _| {
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server
            .mobs
            .push(Mob::new(947, cow, Vec3::new(FAR + 20., 64., 4.), 0.));
        server.persist.uuids.insert(947, [9, 4, 7, 0]);
        let mut shot = Projectile::new(
            ProjectileKind::Snowball,
            Vec3::new(2., 64., 4.),
            Some(Who::Mob(947)),
        );
        shot.id = 948;
        server.creatures.projectiles.push(shot);
        server.persist.uuids.insert(948, [9, 4, 8, 0]);
    });
    let ball = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 8, 0])))
        .unwrap();
    assert_eq!(ball.get("Owner"), Some(&Tag::IntArray(vec![9, 4, 7, 0])));
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_the_primer_of_tnt_that_stays() {
    use horizon_core::{nbt::Tag, position::BlockPos};
    let (saved, _) = stop_at_border(|server, _| {
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server
            .mobs
            .push(Mob::new(947, cow, Vec3::new(FAR + 20., 64., 4.), 0.));
        server.persist.uuids.insert(947, [9, 4, 7, 0]);
        server.add_primed_tnt(BlockPos::new(2, 64, 4), 0., 80, Some(Who::Mob(947)), None);
    });
    let tnt = saved
        .iter()
        .find(|t| t.get("id") == Some(&Tag::String("minecraft:tnt".into())))
        .unwrap();
    assert_eq!(tnt.get("owner"), Some(&Tag::IntArray(vec![9, 4, 7, 0])));
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_the_attacker_of_a_mob_that_stays() {
    use horizon_core::nbt::Tag;
    let (saved, _) = stop_at_border(|server, _| {
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server.mobs.push(Mob::new(
            947,
            cow.clone(),
            Vec3::new(FAR + 20., 64., 4.),
            0.,
        ));
        server.persist.uuids.insert(947, [9, 4, 7, 0]);
        let mut hurt = Mob::new(948, cow, Vec3::new(2., 64., 4.), 0.);
        hurt.ai.last_hurt_by = Some(Who::Mob(947));
        hurt.ai.last_hurt_by_time = hurt.age as i32;
        server.mobs.push(hurt);
        server.persist.uuids.insert(948, [9, 4, 8, 0]);
    });
    let mob = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 8, 0])))
        .unwrap();
    assert_eq!(
        mob.get("last_hurt_by_mob"),
        Some(&Tag::IntArray(vec![9, 4, 7, 0]))
    );
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_anger_at_a_mob_in_another_game() {
    use horizon_core::nbt::Tag;
    let (saved, _) = stop_at_border(|server, _| {
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server
            .mobs
            .push(Mob::new(947, cow, Vec3::new(FAR + 20., 64., 4.), 0.));
        server.persist.uuids.insert(947, [9, 4, 7, 0]);
        let pos = Vec3::new(2., 64., 4.);
        let wolf = server
            .res
            .mob_types()
            .get("minecraft:wolf")
            .unwrap()
            .clone();
        let mut wolf = Mob::new(948, wolf, pos, 0.);
        wolf.extra.anger = 80;
        wolf.extra.angry_at = Some(Who::Mob(947));
        server.mobs.push(wolf);
        let warden = server
            .res
            .mob_types()
            .get("minecraft:warden")
            .unwrap()
            .clone();
        let mut warden = Mob::new(949, warden, pos, 0.);
        warden
            .extra
            .warden
            .get_or_insert_with(Default::default)
            .anger
            .increase(Who::Mob(947), 70);
        server.mobs.push(warden);
    });
    let entity = |kind: &str| {
        saved
            .iter()
            .find(|t| t.get("id") == Some(&Tag::String(kind.into())))
            .unwrap()
    };
    let target = Tag::IntArray(vec![9, 4, 7, 0]);
    assert_eq!(entity("minecraft:wolf").get("angry_at"), Some(&target));
    let Some(Tag::List(suspects)) = entity("minecraft:warden")
        .get("anger")
        .and_then(|a| a.get("suspects"))
    else {
        panic!("missing suspects")
    };
    assert_eq!(suspects[0].get("uuid"), Some(&target));
}

#[test]
#[ignore = "daily"]
fn a_crossed_crystal_keeps_its_progress_when_its_region_absorbs_the_sender() {
    use horizon_core::nbt::{Tag, parse_snbt};
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = a.save.clone();
            let (tag,_) = parse_snbt(r#"{id:"minecraft:end_crystal",Pos:[4818d,64d,4d],UUID:[I;9,4,3,0],PortalCooldown:77}"#).unwrap();
            a.spawn_loaded_entity((301, 0), tag, None);
            a.hand_off_strays(None);
            b.run_region_tasks();
            b.tickets.add_player_spawn((301, 0));
            b.update_chunk_tickets();
            assert!(b.entity_ticking_area()(4818, 4));
            b.tick_crystals();
            b.absorb_region(a);
            b.save_entities(true).unwrap();
            let saved = b.save.load_entities(301, 0);
            let crystal = saved
                .iter()
                .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 3, 0])))
                .unwrap();
            assert_eq!(crystal.get("PortalCooldown"), Some(&Tag::Int(76)));
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_an_unsaved_rider_in_the_vehicle_tree() {
    use horizon_core::nbt::Tag;
    let (_, saved) = stop_at_border(|server, _| {
        let pos = Vec3::new(FAR + 18., 64., 4.);
        server
            .boats
            .push(super::boats::Boat::new(941, "oak".into(), pos, 0.));
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut rider = Mob::new(942, cow, pos, 0.);
        rider.extra.mount = Some(941);
        server.mobs.push(rider);
        server.persist.unsaved.insert(942);
        server.persist.uuids.insert(942, [9, 4, 2, 0]);
    });
    let Some(Tag::List(riders)) = saved.iter().find_map(|tag| tag.get("Passengers")) else {
        panic!("lost rider")
    };
    assert_eq!(
        riders[0].get("UUID"),
        Some(&Tag::IntArray(vec![9, 4, 2, 0]))
    );
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_detaches_a_retained_rider_from_a_rejected_boat() {
    use horizon_core::nbt::Tag;
    let (_, saved) = stop_at_border(|server, worker| {
        let pos = Vec3::new(FAR + 18., 64., 4.);
        let add_boat = |game: &mut Game<'_>, id| {
            game.boats
                .push(super::boats::Boat::new(id, "oak".into(), pos, 0.));
            game.persist.uuids.insert(id, [9, 4, 1, 0]);
        };
        add_boat(server, 941);
        add_boat(worker, 943);
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut rider = Mob::new(942, cow, pos, 0.);
        rider.extra.mount = Some(941);
        server
            .persist
            .off_level
            .insert(942, super::persist::OffLevel::Mob(rider));
        server.persist.uuids.insert(942, [9, 4, 2, 0]);
    });
    assert!(
        saved
            .iter()
            .any(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 2, 0])))
    );
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_anger_at_a_guest_who_stays() {
    use horizon_core::nbt::Tag;
    let (_, saved) = stop_at_border(|server, _| {
        let wolf = server
            .res
            .mob_types()
            .get("minecraft:wolf")
            .unwrap()
            .clone();
        let mut wolf = Mob::new(948, wolf, Vec3::new(FAR + 18., 64., 4.), 0.);
        wolf.extra.anger = 80;
        wolf.extra.angry_at = Some(Who::Player);
        server.mobs.push(wolf);
        let host = server.lan.as_mut().unwrap();
        assert_eq!(host.hub.guest(12).unwrap().uuid, 12);
        host.mob_players.insert(948, 12);
    });
    assert_eq!(
        saved.iter().find_map(|t| t.get("angry_at")),
        Some(&Tag::IntArray(vec![0, 0, 0, 12]))
    );
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_repairs_a_refused_passengers_uuid_before_transfer() {
    use horizon_core::nbt::{Tag, parse_snbt};
    let (_, saved) = stop_at_border(|server, _| {
        for snbt in [
            r#"{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,5,1,0],Health:8f}"#,
            r#"{id:"minecraft:oak_boat",Pos:[4819d,64d,4d],UUID:[I;9,5,2,0],Passengers:[{id:"minecraft:cow",Pos:[4819d,64d,4d],UUID:[I;9,5,1,0],Health:3f}]}"#,
        ] {
            server.spawn_loaded_entity((301, 0), parse_snbt(snbt).unwrap().0, None);
        }
        assert_eq!(server.persist.off_level.len(), 1);
    });
    let cow = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 5, 1, 0])))
        .unwrap();
    assert_eq!(cow.get("Health"), Some(&Tag::Float(8f32.to_bits())));
    let boat = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 5, 2, 0])))
        .unwrap();
    let Some(Tag::List(riders)) = boat.get("Passengers") else {
        panic!("missing retained cow")
    };
    assert_eq!(riders.len(), 1);
    assert_eq!(riders[0].get("Health"), Some(&Tag::Float(3f32.to_bits())));
    assert_ne!(riders[0].get("UUID").unwrap(), cow.get("UUID").unwrap());
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_matches_a_repaired_record_with_its_own_column() {
    use horizon_core::nbt::{Tag, parse_snbt};
    let (_, saved) = stop_at_border(|server, worker| {
        let stored =
            parse_snbt(r#"{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,5,3,0],Health:8f}"#)
                .unwrap()
                .0;
        server
            .save
            .save_entities(vec![((301, 0), vec![stored])])
            .unwrap();
        std::sync::Arc::make_mut(worker.world.chunks.get_mut(&(301, 0)).unwrap()).entity_read =
            horizon_client::chunk::EntityRead::Unreadable;
        worker.world.chunks.insert(
            (400, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(400, 0)),
        );
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        worker
            .mobs
            .push(Mob::new(953, cow.clone(), Vec3::new(6402., 64., 4.), 0.));
        worker.persist.uuids.insert(953, [9, 5, 3, 0]);
        server
            .mobs
            .push(Mob::new(954, cow, Vec3::new(4819., 64., 4.), 0.));
        server.persist.uuids.insert(954, [9, 5, 4, 0]);
    });
    for n in [4, 3] {
        assert!(
            saved
                .iter()
                .any(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 5, n, 0]))),
            "cow {n}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn failed_destination_keeps_the_moved_entity_in_the_unloaded_source() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let source = (0, 0);
        let destination = (32, 0);
        let moved = [9, 7, 0, 1];
        let other = [9, 7, 0, 2];
        game.world.chunks.remove(&source);
        game.world.chunks.insert(
            destination,
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(32, 0)),
        );
        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        for (id, uuid, x) in [(998, moved, 512.5), (999, other, 0.5)] {
            let at = Vec3::new(x, 64.0, 4.5);
            game.mobs.push(Mob::new(id, cow.clone(), at, 0.0));
            game.persist.uuids.insert(id, uuid);
        }
        let old = horizon_core::nbt::Tag::compound([
            ("id", horizon_core::nbt::Tag::String("minecraft:cow".into())),
            ("UUID", horizon_core::nbt::Tag::IntArray(moved.to_vec())),
        ]);
        game.save.save_entities(vec![(source, vec![old])]).unwrap();
        let blocked = game.save.root.join("entities/r.1.0.mca");
        std::fs::create_dir(&blocked).unwrap();
        assert!(game.save_entities_with(true, true).is_err());
        assert_eq!(saved_copies_in(game, other, &[source]), 1);
        assert_eq!(saved_copies_in(game, moved, &[source]), 1);
        assert!(game.save_entities_with(true, true).is_err());
        assert_eq!(saved_copies_in(game, moved, &[source]), 1);
        game.save.write_refused(true).unwrap();
        assert!(game.save.flush().is_err());
        assert_eq!(saved_copies_in(game, moved, &[source]), 1);
        std::fs::remove_dir(blocked).unwrap();
        game.save.write_refused(true).unwrap();
        // The writer remembers the original I/O error even after a successful retry.
        assert!(game.save.flush().is_err());
        assert_eq!(saved_copies_in(game, moved, &[source]), 0);
        assert_eq!(saved_copies_in(game, moved, &[destination]), 1);
        assert_eq!(saved_copies_in(game, other, &[source]), 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_fallback_item_counts_once_when_a_terminal_save_succeeds_after_reopening() {
    use horizon_client::{chunk::LevelShape, items::ItemStack, save::SaveDir};
    use horizon_core::provenance::{
        Alert, Census, Flush, Pass, Place, Policy, Sink, StackId, Transaction, Verdict,
    };
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Saved(Mutex<Vec<(i32, i32)>>);

    impl Sink for Saved {
        fn policy(&self) -> Policy {
            Policy::default()
        }
        fn reserve(&self, count: u32) -> std::ops::Range<u64> {
            100..100 + u64::from(count)
        }
        fn transaction(&self, _: &Transaction<'_>) -> Verdict {
            Verdict::Allow
        }
        fn census(&self, census: &Census<'_>) {
            if let (Pass::Save, Place::EntityChunk { cx, cz, .. }) = (census.pass, census.place) {
                for stack in census.held {
                    if stack.id.same_id(StackId::from_raw(77)) {
                        self.0.lock().unwrap().push((cx, cz));
                    }
                }
            }
        }
        fn alerts(&self, _: &mut Vec<Alert>) {}
        fn flush(&self, _: Flush) {}
    }

    crate::game::native_guest_turn_tests::with_guests(|game| {
        let saved = Arc::new(Saved::default());
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(saved.clone()));
        game.save.set_provenance(true);
        let source = (0, 0);
        let destination = (32, 0);
        game.world.chunks.remove(&source);
        game.world.chunks.insert(
            destination,
            Arc::new(horizon_client::chunk::Chunk::empty(32, 0)),
        );
        let uuid = [9, 7, 0, 3];
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.stack_id = StackId::from_raw(77);
        let at = Vec3::new(0.5, 64.0, 4.5);
        game.dropped.push(crate::game::ItemEntity::new(
            998,
            sword,
            at,
            Vec3::ZERO,
            0.0,
        ));
        game.persist.uuids.insert(998, uuid);
        let initial = game.entity_chunks(&std::collections::HashSet::from([source]), false);
        game.save.save_entities(initial).unwrap();
        assert_eq!(saved_copies_in(game, uuid, &[source]), 1);
        game.dropped.last_mut().unwrap().position.x = 512.5;
        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        game.mobs.push(Mob::new(999, cow, at, 0.0));
        let blocked = game.save.root.join("entities/r.1.0.mca");
        std::fs::create_dir(&blocked).unwrap();
        assert!(game.save_entities_with(false, true).is_err());
        assert_eq!(saved_copies_in(game, uuid, &[source]), 1);
        assert!(saved.0.lock().unwrap().is_empty());

        std::fs::remove_dir(blocked).unwrap();
        game.save = Arc::new(SaveDir::new(game.save.root.clone(), LevelShape::OVERWORLD));
        game.save.set_provenance(true);
        game.save_entities_with(false, true).unwrap();
        assert_eq!(*saved.0.lock().unwrap(), [destination]);
        assert_eq!(saved_copies_in(game, uuid, &[source, destination]), 1);
    });
}
