//! Mobs saved in the record of their vehicle, including vehicles supplied by mods.
use super::*;
use crate::game::{
    commands::Target,
    general::save_load_tests::{record_tag, with_types},
    region_teleport_tests::on_server_stack,
    regions::tests as regions_tests,
};
use horizon_client::{
    chunk::Chunk,
    entity_nbt::{kind, uuid},
    items::ItemStack,
    mobs::Mob,
    save::LevelShape,
};
use horizon_core::{geometry::Vec3, nbt::Tag};
use std::sync::Arc;

const MOUNT: Uuid = [4, 4, 4, 1];
const RIDER: Uuid = [4, 4, 4, 2];
const CARGO: &str = "minecraft:diamond";

/// Three loaded columns, the mount in `mount` and an equipped pig in `rider`.
fn scene(g: &mut Game<'_>, mount: i32, rider: i32) -> (u32, u32) {
    g.world_root = g.save.root.clone();
    g.world.chunks.clear();
    for x in 0..3 {
        g.world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
    }
    let tag = record_tag("mymod:robot", MOUNT, b"cargo", Vec::new());
    g.load_listed("mymod:robot", None, None, tag).unwrap();
    let robot = g.resident_entities.general.rows[0].id;
    let pig = g.take_entity_id();
    let pigs = g.res.mob_types().get("minecraft:pig").unwrap().clone();
    let mut mob = Mob::new(pig, pigs, Vec3::new(1.0, 64.0, 1.0), 0.0);
    mob.extra.equipment[0] = Some(ItemStack::new(CARGO, 1));
    g.mobs.push(mob);
    g.persist.uuids.insert(pig, RIDER);
    walk(g, Target::General(robot), mount);
    walk(g, Target::Mob(pig), rider);
    (robot, pig)
}

fn walk(g: &mut Game<'_>, who: Target, x: i32) {
    let x = f64::from(x * 16 + 1);
    match who {
        Target::Mob(id) => {
            let i = g.mobs.iter().position(|m| m.id == id).unwrap();
            g.mobs[i].position.x = x;
        }
        Target::General(id) => {
            let rows = &mut g.resident_entities.general.rows;
            rows.iter_mut().find(|r| r.id == id).unwrap().position.x = x;
        }
        _ => unreachable!(),
    }
}

fn mounts(g: &mut Game<'_>, rider: u32, vehicle: u32) {
    let (rider, vehicle) = (g.entity(rider).unwrap(), g.entity(vehicle).unwrap());
    assert!(g.entity_start_riding(rider, vehicle, true));
}

/// Every entity of the column a fresh reader finds: its UUID and its vehicle's.
fn disk(g: &Game<'_>, x: i32) -> Vec<(Uuid, Option<Uuid>)> {
    fn walk(tag: &Tag, vehicle: Option<Uuid>, out: &mut Vec<(Uuid, Option<Uuid>)>) {
        let id = uuid(tag).unwrap();
        out.push((id, vehicle));
        match kind(tag).unwrap().as_str() {
            "minecraft:minecart" => {}
            "mymod:robot" => {
                assert_eq!(tag.get("Payload"), Some(&Tag::ByteArray(b"cargo".to_vec())));
            }
            _ => {
                let stack = tag.get("equipment").and_then(|e| e.get("mainhand"));
                let stack = stack.expect("the pig lost its stack");
                assert_eq!(stack.get("id"), Some(&Tag::String(CARGO.into())));
                assert_eq!(stack.get("count"), Some(&Tag::Int(1)));
            }
        }
        for key in ["Passengers", "HorizonMobPassengers"] {
            if let Some(Tag::List(riders)) = tag.get(key) {
                riders.iter().for_each(|rider| walk(rider, Some(id), out));
            }
        }
    }
    g.save.flush().unwrap();
    let mut out = Vec::new();
    for tree in SaveDir::new(g.save.root.clone(), LevelShape::OVERWORLD).load_entities(x, 0) {
        walk(&tree, None, &mut out);
    }
    out.sort();
    out
}

const RIDDEN: [(Uuid, Option<Uuid>); 2] = [(MOUNT, None), (RIDER, Some(MOUNT))];

#[test]
#[ignore = "daily"]
fn a_mob_that_boarded_a_mods_entity_goes_to_its_record() {
    with_types(|g| {
        let (robot, pig) = scene(g, 1, 0);
        g.save_entities(true).unwrap();
        assert_eq!(
            (disk(g, 0), disk(g, 1)),
            (vec![(RIDER, None)], vec![RIDDEN[0]])
        );
        mounts(g, pig, robot);
        g.save_items_of(&[(0, 0)]);
        assert_eq!((disk(g, 0), disk(g, 1)), (vec![], RIDDEN.to_vec()));
    });
}

#[test]
#[ignore = "daily"]
fn a_mob_and_the_mods_entity_it_rides_stop_waiting_once_written() {
    with_types(|g| {
        let (robot, pig) = scene(g, 0, 0);
        mounts(g, pig, robot);
        g.save_entities(true).unwrap();
        walk(g, Target::General(robot), 1);
        walk(g, Target::Mob(pig), 1);
        let mut incoming = StoredItems::default();
        for id in [robot, pig] {
            g.persist.stored_items.move_to(id, &mut incoming);
        }
        g.persist.stored_items.crossed(&mut incoming);
        g.save_items_that_crossed();
        assert_eq!((disk(g, 0), disk(g, 1)), (vec![], RIDDEN.to_vec()));
        assert!(g.persist.stored_items.at_rest(&g.save), "still waits");
    });
}

/// The world as one that opens it now loads it: these columns' entities, in this order.
fn reopen(g: &mut Game<'_>, columns: &[i32]) -> Box<Game<'static>> {
    g.save.flush().unwrap();
    let mut opened = regions_tests::spare_game(g);
    opened.world_root = g.world_root.clone();
    opened.save = Arc::new(SaveDir::new(g.save.root.clone(), LevelShape::OVERWORLD));
    for x in 0..3 {
        (opened.world.chunks).insert((x, 0), Arc::new(Chunk::empty(x, 0)));
    }
    for &x in columns {
        let tags = opened.save.load_entities(x, 0);
        opened.world.queue_entity_nbt((x, 0), tags);
        opened.spawn_loaded_entities();
    }
    opened
}

/// The live mobs with the pig's UUID: whether each has the diamond, and what it rides.
fn pigs(g: &Game<'_>) -> Vec<(bool, Option<u32>)> {
    (g.mobs.iter())
        .filter(|m| g.persist.uuids.get(&m.id) == Some(&RIDER))
        .map(|m| {
            let stack = m.extra.equipment[0].as_ref();
            (stack.is_some_and(|s| *s.item == *CARGO), m.extra.mount)
        })
        .collect()
}

/// The server dies before the column the robot left is saved.
#[test]
#[ignore = "daily"]
fn a_mob_that_boarded_a_mods_entity_is_there_after_a_kill() {
    on_server_stack(|| {
        with_types(|g| {
            let (robot, pig) = scene(g, 2, 0);
            g.save_entities(true).unwrap();
            walk(g, Target::General(robot), 1);
            mounts(g, pig, robot);
            g.save_items_of(&[(0, 0)]);
            assert_eq!((disk(g, 0), disk(g, 1)), (vec![], RIDDEN.to_vec()));
            let mut opened = reopen(g, &[2, 1, 0]);
            assert_eq!(pigs(&opened), [(true, None)]);
            assert_eq!(opened.resident_entities.general.rows.len(), 1);
            opened.save_entities(true).unwrap();
            let mut all: Vec<_> = (0..3).flat_map(|x| disk(&opened, x)).collect();
            all.sort();
            assert_eq!(all, [RIDDEN[0], (RIDER, None)]);
        });
    });
}

/// The robot is live elsewhere when a column with its record loads: the pig and the other robot in that are only there.
#[test]
#[ignore = "daily"]
fn a_mob_on_a_mods_entity_that_is_not_loaded_is_loaded_without_it() {
    on_server_stack(|| {
        with_types(|g| {
            let (robot, pig) = scene(g, 0, 0);
            mounts(g, pig, robot);
            let mut ridden = g.command_target_nbt(Target::General(robot)).unwrap();
            if let Tag::Compound(fields) = &mut ridden {
                let mut other = record_tag("mymod:robot", OTHER, b"cargo", Vec::new());
                if let Tag::Compound(fields) = &mut other {
                    fields.insert("Pos".into(), doubles([17.0, 64.0, 1.0]));
                }
                fields.insert("Passengers".into(), Tag::List(vec![other]));
            }
            g.mobs.clear();
            g.persist.uuids.remove(&pig);
            g.world.queue_entity_nbt((1, 0), vec![ridden]);
            g.spawn_loaded_entities();
            assert_eq!(pigs(g), [(true, None)]);
            assert_eq!(g.resident_entities.general.rows.len(), 2);
            let pig = g.mobs[0].id;
            walk(g, Target::Mob(pig), 1);
            g.save_entities(true).unwrap();
            assert_eq!(
                (disk(g, 0), disk(g, 1)),
                (vec![RIDDEN[0]], vec![(RIDER, None), (OTHER, None)])
            );
        });
    });
}

const OUTER: Uuid = [4, 4, 4, 3];
const CART: Uuid = [4, 4, 4, 4];
const OTHER: Uuid = [4, 4, 4, 5];
const LAST: Uuid = [4, 4, 4, 6];

fn doubles(at: [f64; 3]) -> Tag {
    Tag::List(at.map(|v| Tag::Double(v.to_bits())).to_vec())
}

/// A saved cart in the second column with `rider` on it.
fn cart_with(rider: Tag) -> Tag {
    Tag::compound([
        ("id", Tag::String("minecraft:minecart".into())),
        ("UUID", Tag::IntArray(CART.to_vec())),
        ("Pos", doubles([20.5, 64.0, 1.5])),
        ("Passengers", Tag::List(vec![rider])),
    ])
}

/// A robot in the level is among others in the record of a cart: those stay in it. Whoever rode the robot rides the
/// cart.
#[test]
#[ignore = "daily"]
fn riders_of_a_mods_entity_that_is_not_loaded_in_a_cart_stay_in_the_carts_record() {
    on_server_stack(|| {
        for with_a_mob in [true, false] {
            with_types(|g| {
                let (robot, pig) = scene(g, 0, 0);
                mounts(g, pig, robot);
                let ridden = g.command_target_nbt(Target::General(robot)).unwrap();
                let mobs = ridden.get("HorizonMobPassengers").expect("no mob riders");
                let general = |uuid, riders| record_tag("mymod:robot", uuid, b"cargo", riders);
                let mount = general(MOUNT, vec![general(LAST, Vec::new())]);
                let mut root = general(OUTER, vec![mount, general(OTHER, Vec::new())]);
                if with_a_mob && let Tag::Compound(fields) = &mut root {
                    fields.insert("HorizonMobPassengers".into(), mobs.clone());
                }
                g.mobs.clear();
                g.persist.uuids.remove(&pig);
                (g.world).queue_entity_nbt((1, 0), vec![cart_with(root)]);
                g.spawn_loaded_entities();
                assert_eq!(g.carts.len(), 1);
                g.save_entities(true).unwrap();
                let stored = disk(g, 1);
                let vehicle = |who| stored.iter().find(|(id, _)| *id == who).map(|(_, on)| *on);
                assert_eq!(vehicle(CART), Some(None));
                assert_eq!(vehicle(OUTER), Some(Some(CART)));
                assert_eq!(vehicle(OTHER), Some(Some(OUTER)));
                assert_eq!(vehicle(LAST), Some(Some(CART)));
                assert_eq!(vehicle(RIDER), with_a_mob.then_some(Some(OUTER)));
            });
        }
    });
}

/// Its own position is not the vehicle's between two seat passes, nor on a vehicle in a chunk that does not tick.
#[test]
#[ignore = "daily"]
fn a_mob_unloads_with_the_mods_entity_it_rides_wherever_it_is_itself() {
    for (robot_in, gone) in [(1, 0), (0, 0)] {
        with_types(|g| {
            let (robot, pig) = scene(g, robot_in, 1 - robot_in);
            mounts(g, pig, robot);
            walk(g, Target::Mob(pig), 1 - robot_in);
            let keys = HashSet::from([(gone, 0)]);
            let unloaded = g.entity_chunks(&keys, true);
            g.save.save_entities(unloaded).unwrap();
            let stays = robot_in != gone;
            assert_eq!(pigs(g), vec![(true, Some(robot)); usize::from(stays)]);
            assert_eq!(
                g.resident_entities.general.rows.len(),
                usize::from(stays),
                "the robot in {robot_in}, {gone} unloads"
            );
            if stays {
                g.save_entities(true).unwrap();
            }
            let mut disks = [vec![], vec![]];
            disks[robot_in as usize] = RIDDEN.to_vec();
            assert_eq!([disk(g, 0), disk(g, 1)], disks);
        });
    }
}

const LIVE: Uuid = [4, 4, 4, 9];

/// The command only knows vanilla types, but a rider can be a mod's.
fn summoned(g: &mut Game<'_>, robot: i32, riders: &str) -> bool {
    g.run_command(&format!(
        "summon minecraft:minecart 8.5 70 8.5 {{Passengers:[{{id:\"mymod:robot\",\
         UUID:[I;5,5,5,{robot}],Motion:[0d,0d,0d],PayloadVersion:3s,Payload:[B;],\
         HorizonMobPassengers:[{riders}]}}]}}"
    ))
}

fn ready_for_commands(g: &mut Game<'_>) {
    g.options.dedicated = Some(Vec::new());
    g.build_registries();
    g.set_allow_commands(true);
    g.ui.difficulty = 2;
    (g.world.chunks).insert((0, 0), Arc::new(Chunk::empty(0, 0)));
}

#[test]
#[ignore = "daily"]
fn mobs_summoned_on_a_mods_entity_stand_where_it_does_and_are_not_finalized() {
    with_types(|g| {
        ready_for_commands(g);
        // Finalizing a skeleton gives it a bow.
        let nested =
            r#"{id:"minecraft:pig",Passengers:[{id:"minecraft:skeleton","horizon:finalize":1b}]}"#;
        assert!(summoned(g, 1, nested));
        assert_eq!(g.resident_entities.general.rows.len(), 1);
        let robot = g.resident_entities.general.rows[0].id;
        let mut kinds: Vec<_> = (g.mobs.iter())
            .map(|m| {
                assert_eq!(m.position, Vec3::new(8.5, 70.0, 8.5), "{}", m.kind.id);
                assert!(m.extra.equipment[0].is_none(), "finalized");
                (m.kind.id.to_string(), m.extra.mount == Some(robot))
            })
            .collect();
        kinds.sort();
        assert_eq!(
            kinds,
            [
                ("minecraft:pig".to_owned(), true),
                ("minecraft:skeleton".to_owned(), false)
            ]
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_summon_with_a_live_uuid_on_a_mods_entity_is_refused_whole() {
    with_types(|g| {
        ready_for_commands(g);
        let pig = g.take_entity_id();
        let pigs = g.res.mob_types().get("minecraft:pig").unwrap().clone();
        g.mobs
            .push(Mob::new(pig, pigs, Vec3::new(1.0, 64.0, 1.0), 0.0));
        g.persist.uuids.insert(pig, LIVE);
        let live = r#"{id:"minecraft:cow"},{id:"minecraft:pig",UUID:[I;4,4,4,9]}"#;
        assert!(!summoned(g, 2, live));
        assert!(g.carts.is_empty() && g.resident_entities.general.rows.is_empty());
        assert_eq!(g.mobs.len(), 1);
        assert!(g.persist.off_level.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn no_monster_is_summoned_on_a_mods_entity_in_peaceful() {
    with_types(|g| {
        ready_for_commands(g);
        g.ui.difficulty = 0;
        assert!(summoned(
            g,
            3,
            r#"{id:"minecraft:zombie"},{id:"minecraft:pig",Passengers:[{id:"minecraft:zombie"}]}"#
        ));
        let kinds: Vec<_> = g.mobs.iter().map(|m| m.kind.id.to_string()).collect();
        assert_eq!(kinds, ["minecraft:pig"]);
    });
}

/// Check both links of a chicken jockey and the equipment of its baby zombie.
fn check_jockey(g: &Game<'_>, vehicle: u32) {
    assert_eq!(g.mobs.len(), 2);
    let bird = g.mobs.iter().find(|m| m.extra.jockey).unwrap();
    assert_eq!(g.persist.uuids.get(&bird.id), Some(&OTHER));
    assert_eq!(bird.extra.mount, Some(vehicle));
    let baby = g.mobs.iter().find(|m| m.is_baby()).unwrap();
    assert_eq!(g.persist.uuids.get(&baby.id), Some(&RIDER));
    assert_eq!(baby.extra.mount, Some(bird.id));
    let stack = baby.extra.equipment[0].as_ref().unwrap();
    assert_eq!((&*stack.item, stack.count), (CARGO, 3));
}

/// The vehicle is just inside column 0. Between seat updates its riders are in column 1.
fn unload_jockey(base: &mut Game<'_>, kind: &str, gone: &[i32], shared: bool) {
    use horizon_client::motion::PlayerMotion;
    let mut g = regions_tests::spare_game(base);
    g.reset_entity_residency();
    g.native_lifecycle
        .begin_open(mod_api::Authority::IntegratedServer);
    let world = tempfile::tempdir().unwrap();
    g.world_root = world.path().to_owned();
    g.save = Arc::new(SaveDir::new(g.world_root.clone(), LevelShape::OVERWORLD));
    for x in 0..2 {
        g.world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
    }
    let pos = Vec3::new(15.9, 64.0, 1.0);
    g.player = Some(PlayerMotion::new(g.motion, pos).unwrap());
    g.ui.difficulty = 2;
    let tag = Tag::compound([
        ("id", Tag::String(kind.into())),
        ("UUID", Tag::IntArray(MOUNT.to_vec())),
        ("Pos", doubles([pos.x, pos.y, pos.z])),
    ]);
    g.world.queue_entity_nbt((0, 0), vec![tag]);
    g.spawn_loaded_entities();
    let root = g.vehicle_by_uuid(MOUNT).unwrap();
    let vehicle = g.level_entity(root as i32).unwrap();
    let mut spawn = |kind: &str, uuid| {
        let id = g.take_entity_id();
        let ty = g.res.mob_types().get(kind).unwrap().clone();
        g.mobs.push(Mob::new(id, ty, pos, 0.0));
        g.persist.uuids.insert(id, uuid);
        id
    };
    let bird = spawn("minecraft:chicken", OTHER);
    let baby = spawn("minecraft:zombie", RIDER);
    g.mobs[0].extra.jockey = true;
    horizon_client::mobs::finalize::set_baby(&mut g.mobs[1], true);
    g.mobs[1].extra.equipment[0] = Some(ItemStack::new(CARGO, 3));
    assert!(g.ride_mount(Target::Mob(bird), Target::Player).is_err());
    g.ride_mount(Target::Mob(bird), vehicle).unwrap();
    g.ride_mount(Target::Mob(baby), Target::Mob(bird)).unwrap();

    if shared {
        g.ride_mount(Target::Player, vehicle).unwrap();
    }
    for m in g.mobs.iter_mut() {
        m.position.x = 16.1;
    }
    check_jockey(&g, root);
    let keys: Vec<_> = gone.iter().map(|&x| (x, 0)).collect();
    assert!(g.save_departing_chunk_keys(&keys));
    let unloaded: Vec<_> = keys
        .iter()
        .map(|key| g.world.chunks.remove(key).unwrap())
        .collect();
    g.unload_entities(&unloaded);
    if shared || !gone.contains(&0) {
        assert_eq!(g.vehicle_by_uuid(MOUNT), Some(root));
        check_jockey(&g, root);
        if shared {
            assert_eq!(g.riding, Some(root));
        }
    } else {
        assert!(g.vehicle_by_uuid(MOUNT).is_none());
        assert!(g.mobs.is_empty());
    }
    g.save_entities(true).unwrap();
    g.save.flush().unwrap();
    if shared {
        check_jockey(&g, root);
        return;
    }
    let disk = SaveDir::new(g.world_root.clone(), LevelShape::OVERWORLD);
    assert!(disk.try_load_entities(1, 0).unwrap().is_empty());
    let trees = disk.try_load_entities(0, 0).unwrap();
    assert_eq!(trees.len(), 1);
    let mut tree = &trees[0];
    for id in [MOUNT, OTHER, RIDER] {
        assert_eq!(uuid(tree), Some(id));
        if id != RIDER {
            let Some(Tag::List(children)) = tree.get("Passengers") else {
                panic!("missing rider on {kind}")
            };
            assert_eq!(children.len(), 1);
            tree = &children[0];
        }
    }
    let opened = reopen(&mut g, &[1, 0]);
    check_jockey(&opened, opened.vehicle_by_uuid(MOUNT).unwrap());
}

#[test]
#[ignore = "daily"]
fn a_chicken_jockey_unloads_with_its_vehicle_across_a_chunk_border() {
    on_server_stack(|| {
        crate::game::native_entity_refs::tests::with_game(|base| {
            for gone in [&[1][..], &[0], &[0, 1]] {
                for kind in [
                    "minecraft:minecart",
                    "minecraft:oak_boat",
                    "minecraft:armor_stand",
                    "minecraft:block_display",
                ] {
                    unload_jockey(base, kind, gone, false);
                }
                unload_jockey(base, "minecraft:oak_boat", gone, true);
            }
        });
    });
}

/// A boat and an equipped pig, with the given vehicles between them in boarding order.
/// Only the first intermediate vehicle is across the border in column 1.
fn unload_chain(middle: &[&'static str]) {
    let middle = middle.to_vec();
    on_server_stack(move || {
        crate::game::native_entity_refs::tests::with_game(|g| {
            g.world_root = g.save.root.clone();
            for x in 0..2 {
                g.world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
            }
            let mut chain = vec![("minecraft:oak_boat", OUTER)];
            for (i, &kind) in middle.iter().enumerate() {
                chain.push((kind, [8, 8, 8, i as i32]));
            }
            chain.push(("minecraft:pig", RIDER));
            let mut riders = Vec::new();
            for (i, &(kind, id)) in chain.iter().enumerate().rev() {
                let mut tag = Tag::compound([
                    ("id", Tag::String(kind.into())),
                    ("UUID", Tag::IntArray(id.to_vec())),
                    (
                        "Pos",
                        doubles([if i == 1 { 16.1 } else { 15.9 }, 64.0, 1.0]),
                    ),
                    ("Passengers", Tag::List(riders)),
                ]);
                if kind == "minecraft:item"
                    && let Tag::Compound(fields) = &mut tag
                {
                    fields.insert(
                        "Item".into(),
                        Tag::compound([
                            ("id", Tag::String("minecraft:emerald".into())),
                            ("count", Tag::Int(5)),
                        ]),
                    );
                }
                riders = vec![tag];
            }
            g.world.queue_entity_nbt((0, 0), riders);
            g.spawn_loaded_entities();
            let pig = g.vehicle_by_uuid(RIDER).unwrap();
            g.mob_object_mut(pig).unwrap().extra.equipment[0] = Some(ItemStack::new(CARGO, 1));
            let check = |game: &Game<'_>| {
                assert_eq!(game.boats.len(), 1);
                assert_eq!(
                    game.mobs.len(),
                    1 + usize::from(middle.contains(&"minecraft:cow"))
                );
                let mut vehicle = None;
                for &(kind, uuid) in &chain {
                    let id = game
                        .vehicle_by_uuid(uuid)
                        .unwrap_or_else(|| panic!("missing {kind} {uuid:?}"));
                    assert_eq!(game.passenger_vehicle(id), vehicle, "{kind}");
                    if uuid == RIDER {
                        assert_eq!(pigs(game), [(true, vehicle)]);
                    }
                    if kind == "minecraft:item" {
                        assert_eq!(game.dropped.len(), 1);
                        let stack = &game.dropped[0].stack;
                        assert_eq!((&*stack.item, stack.count), ("minecraft:emerald", 5));
                    }
                    vehicle = Some(id);
                }
            };
            check(g);
            assert!(g.save_departing_chunk_keys(&[(1, 0)]));
            let chunk = g.world.chunks.remove(&(1, 0)).unwrap();
            g.unload_entities(&[chunk]);
            check(g);
            g.save_entities(true).unwrap();
            check(&reopen(g, &[1, 0]));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mob_keeps_the_vehicles_between_it_and_its_root_when_a_chunk_unloads() {
    unload_chain(&[
        "minecraft:minecart",
        "minecraft:armor_stand",
        "minecraft:block_display",
    ]);
}

#[test]
#[ignore = "daily"]
fn a_mob_more_than_sixteen_seats_up_unloads_with_the_boat() {
    let mut vehicles = ["minecraft:block_display"; 16];
    vehicles[0] = "minecraft:cow";
    unload_chain(&vehicles);
}

#[test]
#[ignore = "daily"]
fn an_item_carrying_a_mob_unloads_with_its_boat() {
    unload_chain(&["minecraft:item"]);
}

#[test]
#[ignore = "daily"]
fn a_projectile_carrying_a_mob_unloads_with_its_boat() {
    unload_chain(&["minecraft:arrow"]);
}

#[test]
#[ignore = "daily"]
fn an_off_level_boat_or_cart_keeps_a_rider_when_the_riders_chunk_unloads() {
    on_server_stack(|| {
        crate::game::native_entity_refs::tests::with_game(|g| {
            for cart in [false, true] {
                for item in [false, true] {
                    for rider_first in [false, true] {
                        g.world_root = g.save.root.clone();
                        g.world.chunks.clear();
                        g.mobs.clear();
                        g.dropped.clear();
                        g.boats.clear();
                        g.carts.clear();
                        g.persist.off_level.clear();
                        g.persist.uuids.clear();
                        g.persist.raw.clear();
                        g.persist.passenger_slots.clear();
                        g.persist.leave_items.clear();
                        for x in 0..2 {
                            g.world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
                        }
                        let vehicle = g.take_entity_id();
                        let rider = g.take_entity_id();
                        let at = Vec3::new(0.5, 64.0, 0.5);
                        let object = if cart {
                            crate::game::persist::OffLevel::Cart(
                                crate::game::minecarts::Minecart::new(
                                    vehicle,
                                    crate::game::minecarts::CartKind::Rideable,
                                    at,
                                ),
                            )
                        } else {
                            crate::game::persist::OffLevel::Boat(crate::game::boats::Boat::new(
                                vehicle,
                                "oak".into(),
                                at,
                                0.0,
                            ))
                        };
                        g.persist.off_level.insert(vehicle, object);
                        g.persist.uuids.insert(vehicle, OUTER);
                        if item {
                            g.dropped.push(crate::game::ItemEntity::new(
                                rider,
                                ItemStack::new(CARGO, 1),
                                Vec3::new(16.1, 64.0, 0.5),
                                Vec3::ZERO,
                                0.0,
                            ));
                        } else {
                            let kind = g.res.mob_types().get("minecraft:pig").unwrap().clone();
                            let mut mob = Mob::new(rider, kind, Vec3::new(16.1, 64.0, 0.5), 0.0);
                            mob.extra.mount = Some(vehicle);
                            mob.extra.vehicle_order = i64::from(rider);
                            mob.extra.equipment[0] = Some(ItemStack::new(CARGO, 1));
                            g.mobs.push(mob);
                        }
                        g.persist.uuids.insert(rider, RIDER);
                        g.link_loaded_passenger(rider, vehicle);

                        let unload = |g: &mut Game<'_>, key| {
                            assert!(g.save_departing_chunk_keys(&[key]));
                            let chunk = g.world.chunks.remove(&key).unwrap();
                            g.unload_entities(&[chunk]);
                        };
                        let first = if rider_first { (1, 0) } else { (0, 0) };
                        let second = if rider_first { (0, 0) } else { (1, 0) };
                        unload(g, first);
                        assert!(g.persist.off_level.contains_key(&vehicle));
                        assert_eq!(g.passenger_vehicle(rider), Some(vehicle));
                        assert!(if item {
                            g.dropped.iter().any(|item| item.id == rider)
                        } else {
                            g.mobs.iter().any(|mob| mob.id == rider)
                        });
                        unload(g, second);
                        assert!(!g.persist.off_level.contains_key(&vehicle));
                        assert!(g.persist.passenger_slots.is_empty());
                        assert_eq!(g.passenger_vehicle(rider), None);
                        assert!(!if item {
                            g.dropped.iter().any(|item| item.id == rider)
                        } else {
                            g.mobs.iter().any(|mob| mob.id == rider)
                        });
                    }
                }
            }
        });
    });
}

fn off_level_riders(g: &mut Game<'_>, cart: bool, positions: [i32; 2]) -> (u32, u32, u32) {
    g.world_root = g.save.root.clone();
    g.world.chunks.clear();
    for x in 0..3 {
        g.world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
    }
    let vehicle = g.take_entity_id();
    let a = g.take_entity_id();
    let b = g.take_entity_id();
    let at = Vec3::new(0.5, 64.0, 0.5);
    let object = if cart {
        crate::game::persist::OffLevel::Cart(crate::game::minecarts::Minecart::new(
            vehicle,
            crate::game::minecarts::CartKind::Rideable,
            at,
        ))
    } else {
        crate::game::persist::OffLevel::Boat(crate::game::boats::Boat::new(
            vehicle,
            "oak".into(),
            at,
            0.0,
        ))
    };
    g.persist.off_level.insert(vehicle, object);
    g.persist.uuids.insert(vehicle, OUTER);
    let kind = g.res.mob_types().get("minecraft:pig").unwrap().clone();
    let mut first = Mob::new(
        a,
        kind.clone(),
        Vec3::new(f64::from(positions[0] * 16) + 1.0, 64.0, 0.5),
        0.0,
    );
    first.extra.mount = Some(vehicle);
    first.extra.vehicle_order = i64::from(a);
    first.extra.equipment[0] = Some(ItemStack::new(CARGO, 1));
    let mut second = Mob::new(
        b,
        kind,
        Vec3::new(f64::from(positions[1] * 16) + 1.0, 64.0, 0.5),
        0.0,
    );
    second.extra.mount = Some(a);
    second.extra.vehicle_order = i64::from(b);
    second.extra.equipment[0] = Some(ItemStack::new(CARGO, 2));
    g.mobs.extend([first, second]);
    g.persist.uuids.insert(a, RIDER);
    g.persist.uuids.insert(b, LAST);
    g.link_loaded_passenger(a, vehicle);
    g.link_loaded_passenger(b, a);

    (vehicle, a, b)
}

fn off_level_chain(cart: bool, positions: [i32; 2], order: [i32; 3]) {
    on_server_stack(move || {
        crate::game::native_entity_refs::tests::with_game(|g| {
            let (vehicle, a, b) = off_level_riders(g, cart, positions);
            for (step, x) in order.into_iter().enumerate() {
                let key = (x, 0);
                let chunk = g.world.chunks.remove(&key).unwrap();
                g.unload_entities(&[chunk]);
                let final_step = step == order.len() - 1;
                if final_step {
                    assert!(g.persist.off_level.is_empty());
                    assert!(g.mobs.is_empty());
                    assert!(g.persist.passenger_slots.is_empty());
                } else {
                    assert!(g.persist.off_level.contains_key(&vehicle));
                    assert_eq!(g.passenger_vehicle(a), Some(vehicle));
                    assert_eq!(g.passenger_vehicle(b), Some(a));
                    for (id, count) in [(a, 1), (b, 2)] {
                        let mob = g.mobs.iter().find(|mob| mob.id == id).unwrap();
                        assert_eq!(mob.extra.equipment[0].as_ref().unwrap().count, count);
                    }
                }
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_off_level_boat_or_cart_keeps_a_rider_chain_until_all_member_chunks_unload() {
    for cart in [false, true] {
        for positions in [[1, 2], [2, 1]] {
            for order in [[0, 1, 2], [1, 0, 2], [2, 0, 1], [2, 1, 0]] {
                off_level_chain(cart, positions, order);
            }
        }
    }
}

#[test]
#[ignore = "daily"]
fn an_off_level_tree_stays_when_its_chunks_are_absent_for_unrelated_keys() {
    on_server_stack(|| {
        crate::game::native_entity_refs::tests::with_game(|g| {
            let (vehicle, a, b) = off_level_riders(g, false, [1, 2]);
            g.world.chunks.clear();
            for key in [(9, 0), (11, 0)] {
                g.unload_entities(&[Arc::new(Chunk::empty(key.0, key.1))]);
                assert!(g.persist.off_level.contains_key(&vehicle));
                assert_eq!(g.passenger_vehicle(a), Some(vehicle));
                assert_eq!(g.passenger_vehicle(b), Some(a));
                assert_eq!(g.mobs.len(), 2);
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_off_level_tree_stays_for_a_foreign_only_key_when_its_chunks_are_absent() {
    on_server_stack(|| {
        crate::game::native_entity_refs::tests::with_game(|g| {
            let (vehicle, a, b) = off_level_riders(g, false, [1, 2]);
            g.world.chunks.clear();
            g.streaming.lent = Some(Arc::new([(1, 0)].into_iter().collect()));
            g.unload_entities(&[Arc::new(Chunk::empty(1, 0))]);
            assert!(g.persist.off_level.contains_key(&vehicle));
            assert_eq!(g.passenger_vehicle(a), Some(vehicle));
            assert_eq!(g.passenger_vehicle(b), Some(a));
            assert_eq!(g.mobs.len(), 2);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mob_riding_a_potionless_breath_cloud_stays_with_the_clouds_tree() {
    on_server_stack(|| {
        crate::game::native_entity_refs::tests::with_game(|g| {
            g.world_root = g.save.root.clone();
            g.world.chunks.clear();
            for x in 0..2 {
                g.world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
            }
            let cloud = g.take_entity_id();
            let rider = g.take_entity_id();
            g.persist.uuids.insert(cloud, OUTER);
            g.persist.uuids.insert(rider, RIDER);
            g.breath_clouds.push(crate::game::dragon::Breath {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: cloud,
                at: [0.5, 64.0, 0.5],
                motion: [0.0, 0.0, 0.0],
                radius: 3.0,
                age: 20,
                duration: 600,
                from_dragon: true,
                victims: Vec::new(),
                potion: None,
            });
            let kind = g.res.mob_types().get("minecraft:pig").unwrap().clone();
            g.mobs
                .push(Mob::new(rider, kind, Vec3::new(16.5, 64.0, 0.5), 0.0));
            g.link_loaded_passenger(rider, cloud);
            let chunk = g.world.chunks.remove(&(0, 0)).unwrap();
            g.unload_entities(&[chunk]);
            assert_eq!(g.passenger_vehicle(rider), Some(cloud));
            assert!(g.mobs.iter().any(|mob| mob.id == rider));
            assert!(g.breath_clouds.iter().any(|breath| breath.id == cloud));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_vehicle_that_cannot_be_saved_refuses_a_mob() {
    with_types(|g| {
        let (_, pig) = scene(g, 0, 1);
        let tag = record_tag("mymod:ghost", OTHER, b"", vec![]);
        g.load_listed("mymod:ghost", None, None, tag).unwrap();
        let ghost = g.resident_entities.general.rows[1].id;
        assert!(!g.entity_start_riding(g.entity(pig).unwrap(), g.entity(ghost).unwrap(), true));
        assert_eq!(pigs(g), [(true, None)]);
    });
}

#[test]
#[ignore = "daily"]
fn a_mob_already_on_a_vehicle_that_cannot_be_saved_returns_on_foot() {
    on_server_stack(|| {
        with_types(|g| {
            let (_, pig) = scene(g, 0, 1);
            let tag = record_tag("mymod:ghost", OTHER, b"", vec![]);
            g.load_listed("mymod:ghost", None, None, tag).unwrap();
            let ghost = g.resident_entities.general.rows[1].id;
            g.link_loaded_passenger(pig, ghost);
            assert!(g.save_departing_chunk_keys(&[(1, 0)]));
            let chunk = g.world.chunks.remove(&(1, 0)).unwrap();
            g.unload_entities(&[chunk]);
            assert!(g.mobs.is_empty());
            g.save_entities(true).unwrap();
            let stored =
                SaveDir::new(g.save.root.clone(), LevelShape::OVERWORLD).load_entities(1, 0);
            assert_eq!(stored.len(), 1);
            assert_eq!(stored[0].get("Pos"), Some(&doubles([17.0, 64.0, 1.0])));
            let mut opened = reopen(g, &[1, 0]);
            assert_eq!(pigs(&opened), [(true, None)]);
            assert_eq!(opened.mobs.len(), 1);
            assert_eq!(opened.mobs[0].position, Vec3::new(17.0, 64.0, 1.0));
            let chunk = opened.world.chunks.remove(&(1, 0)).unwrap();
            opened.unload_entities(&[chunk]);
            assert_eq!(disk(&opened, 0), [(MOUNT, None)]);
            assert_eq!(disk(&opened, 1), [(RIDER, None)]);
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_rider_leaves_with_a_resident_root_kept_out_of_saves() {
    on_server_stack(|| {
        with_types(|g| {
            let (robot, pig) = scene(g, 0, 1);
            assert!(g.entity_set_saved(g.entity(robot).unwrap(), false));
            mounts(g, pig, robot);
            assert!(g.save_departing_chunk_keys(&[(0, 0)]));
            let chunk = g.world.chunks.remove(&(0, 0)).unwrap();
            g.unload_entities(&[chunk]);
            assert!(g.mobs.is_empty());
            assert!(g.resident_entities.general.rows.is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_rider_above_a_non_saving_member_stays_with_its_own_chunk() {
    on_server_stack(|| {
        with_types(|g| {
            g.world_root = g.save.root.clone();
            g.world.chunks.clear();
            for x in 0..2 {
                g.world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
            }
            let boat = g.take_entity_id();
            g.boats.push(crate::game::boats::Boat::new(
                boat,
                "oak".into(),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            ));
            g.persist.uuids.insert(boat, OUTER);
            g.load_listed(
                "mymod:ghost",
                None,
                None,
                record_tag("mymod:ghost", OTHER, b"", Vec::new()),
            )
            .unwrap();
            let ghost = g.resident_entities.general.rows[0].id;
            let pig = g.take_entity_id();
            let kind = g.res.mob_types().get("minecraft:pig").unwrap().clone();
            g.mobs
                .push(Mob::new(pig, kind, Vec3::new(16.5, 64.0, 0.5), 0.0));
            g.persist.uuids.insert(pig, RIDER);
            g.link_loaded_passenger(ghost, boat);
            g.link_loaded_passenger(pig, ghost);
            let chunk = g.world.chunks.remove(&(0, 0)).unwrap();
            g.unload_entities(&[chunk]);
            assert!(g.boats.is_empty());
            assert!(g.resident_entities.general.rows.is_empty());
            assert!(g.mobs.iter().any(|mob| mob.id == pig));
            assert_eq!(g.passenger_vehicle(pig), None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_new_mount_after_an_interrupted_save_is_written() {
    on_server_stack(|| {
        with_types(|g| {
            let (_, pig) = scene(g, 0, 1);
            let boat = g.take_entity_id();
            g.boats.push(crate::game::boats::Boat::new(
                boat,
                "oak".into(),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            ));
            g.persist.uuids.insert(boat, OUTER);
            g.save_entities(true).unwrap();
            walk(g, Target::Mob(pig), 0);
            let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                g.save_moved_items(|_, _, _| panic!("interrupt save"));
            }));
            assert!(interrupted.is_err());
            mounts(g, pig, boat);
            g.save_entities(true).unwrap();
            let opened = reopen(g, &[1, 0]);
            assert_eq!(
                pigs(&opened),
                [(true, Some(opened.vehicle_by_uuid(OUTER).unwrap()))]
            );
        })
    });
}
