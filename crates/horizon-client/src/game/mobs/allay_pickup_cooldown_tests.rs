//! An allay saves and loads its item pickup cooldown memory
//! (`item_pickup_cooldown_ticks`, `{value: …}`), which `AllayAi` sets to 60 when
//! it throws an item (tools/test_allay_pickup_cooldown_parity.py measures the
//! same on vanilla 26.3).
use super::*;
use horizon_client::chunk::Chunk;
use horizon_client::mobs::allay;
use horizon_core::nbt::Tag;
use horizon_core::position::ChunkPos;
use horizon_gameplay::mob_level::MobLevel;
use std::sync::Arc;

const SUPPLIED: &str = "00006096-0000-0000-0000-000000000001";

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = Game::new(
        res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    game.load_ticking_neighbourhood(0, 0);
    for command in [
        "forceload add 0 0",
        "fill 0 99 0 15 99 15 stone",
        "tick freeze",
        "summon allay 4.5 101 8.5 {PersistenceRequired:1b,NoGravity:1b,UUID:[I;24726,0,0,1],Brain:{memories:{\"minecraft:item_pickup_cooldown_ticks\":{value:30}}}}",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    game
}

fn index(game: &mut Game<'_>) -> usize {
    match game.target_with_uuid(horizon_client::save::uuid_from_text(SUPPLIED).unwrap()) {
        Some(super::commands::Target::Mob(id)) => {
            game.mobs.iter().position(|m| m.id == id).unwrap()
        }
        other => panic!("{other:?}"),
    }
}

fn saved(game: &mut Game<'_>, i: usize) -> Option<Tag> {
    game.mob_tree_nbt(i)
        .get("Brain")
        .and_then(|b| b.get("memories"))
        .and_then(|m| m.get("minecraft:item_pickup_cooldown_ticks"))
        .cloned()
}

#[test]
#[ignore = "daily"]
fn an_allay_keeps_its_item_pickup_cooldown_memory() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let i = index(&mut game);
    // The supplied memory is loaded into the pickup cooldown and saved back.
    assert_eq!(allay::pickup_cooldown(&game.mobs[i]), Some(30), "loaded");
    assert_eq!(
        saved(&mut game, i),
        Some(Tag::compound([("value", Tag::Int(30))])),
        "saved"
    );
    // It counts down with the allay's ticks.
    for _ in 0..10 {
        assert!(game.run_command("tick step 1"));
        game.tick_server(false).unwrap();
    }
    assert_eq!(
        saved(&mut game, i),
        Some(Tag::compound([("value", Tag::Int(20))])),
        "after 10 ticks"
    );
    // CountDownCooldownTicks: the memory reaches 0 and is erased a tick later
    // (`stop`).
    step(&mut game, 20);
    assert_eq!(
        saved(&mut game, i),
        Some(Tag::compound([("value", Tag::Int(0))])),
        "at 0"
    );
    step(&mut game, 1);
    assert_eq!(saved(&mut game, i), None, "erased the tick after");
}

#[test]
#[ignore = "daily"]
fn pickup_cooldown_saves_the_full_integer_value() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let i = index(&mut game);
    assert!(game.run_command(&format!(
        "item replace entity {SUPPLIED} weapon.mainhand with minecraft:diamond 1"
    )));
    for ticks in [i32::MIN, -1, 0, 1, i32::MAX] {
        allay::set_pickup_cooldown(&mut game.mobs[i], Some(ticks));
        assert!(
            !game.mobs[i].can_pick_up_loot(),
            "memory present at {ticks}"
        );
        assert_eq!(
            saved(&mut game, i),
            Some(Tag::compound([("value", Tag::Int(ticks))])),
            "saved {ticks}"
        );
        let tag = game.mob_tree_nbt(i);
        let loaded = horizon_client::entity_nbt::mob_from_nbt(
            &tag,
            game.res.mob_types(),
            game.mobs[i].id,
            None,
        )
        .unwrap();
        assert_eq!(
            allay::pickup_cooldown(&loaded),
            Some(ticks),
            "loaded {ticks}"
        );
    }
    allay::set_pickup_cooldown(&mut game.mobs[i], None);
    assert!(game.mobs[i].can_pick_up_loot(), "memory erased");
}

// Added controls (after the frozen baseline above).
fn step(game: &mut Game<'_>, ticks: u32) {
    for _ in 0..ticks {
        assert!(game.run_command("tick step 1"));
        game.tick_server(false).unwrap();
    }
}

/// The saved key follows the model: none without a cooldown (no raw memory,
/// or a raw one the model has since ended), the value a throw sets, the same
/// value after a save and load, and a NoAI allay keeps its value (no Brain tick).
#[test]
#[ignore = "daily"]
fn the_saved_pickup_cooldown_follows_the_model() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon allay 10.5 101 8.5 {PersistenceRequired:1b,NoGravity:1b,UUID:[I;24726,0,0,3]}"
    ));
    assert!(game.run_command(
        "summon allay 7.5 101 8.5 {NoAI:1b,PersistenceRequired:1b,NoGravity:1b,UUID:[I;24726,0,0,2],Brain:{memories:{\"minecraft:item_pickup_cooldown_ticks\":{value:30}}}}"
    ));
    let at =
        |game: &mut Game<'_>, tail: u32| match game.target_with_uuid([24726, 0, 0, tail as i32]) {
            Some(super::commands::Target::Mob(id)) => {
                game.mobs.iter().position(|m| m.id == id).unwrap()
            }
            other => panic!("{other:?}"),
        };
    // No raw memory, no cooldown: no key.
    let plain = at(&mut game, 3);
    assert_eq!(saved(&mut game, plain), None, "no raw memory");
    // A loaded memory the model has ended: no key (the raw copy is not echoed).
    let supplied = index(&mut game);
    allay::set_pickup_cooldown(&mut game.mobs[supplied], None);
    assert_eq!(saved(&mut game, supplied), None, "stale raw memory");
    // A model mutation, as a throw does (`allays.rs`): saved with its value.
    allay::set_pickup_cooldown(&mut game.mobs[plain], Some(60));
    let tag = saved(&mut game, plain);
    assert_eq!(
        tag,
        Some(Tag::compound([("value", Tag::Int(60))])),
        "a throw"
    );
    // Saved and loaded again: the same value.
    let whole = game.mob_tree_nbt(plain);
    let reloaded =
        horizon_client::entity_nbt::mob_from_nbt(&whole, game.res.mob_types(), 99, None).unwrap();
    assert_eq!(
        allay::pickup_cooldown(&reloaded),
        Some(60),
        "load after save"
    );
    // NoAI: no Brain tick, the value stays.
    let frozen = at(&mut game, 2);
    step(&mut game, 5);
    assert_eq!(
        saved(&mut game, frozen),
        Some(Tag::compound([("value", Tag::Int(30))])),
        "NoAI keeps it"
    );
}

/// An allay picks up a wanted item within reach even without line of sight (#20557).
#[test]
#[ignore = "daily"]
fn an_allay_picks_up_wanted_item_in_reach_without_line_of_sight() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon allay 1.5 101 1.5 {PersistenceRequired:1b,NoGravity:1b,UUID:[I;24726,0,0,4]}"
    ));
    let i = match game.target_with_uuid([24726, 0, 0, 4]) {
        Some(super::commands::Target::Mob(id)) => {
            game.mobs.iter().position(|m| m.id == id).unwrap()
        }
        other => panic!("{other:?}"),
    };
    game.mobs[i]
        .extra
        .set_main_hand_stack(Some(ItemStack::new("minecraft:diamond", 1)));
    let id = game.mobs[i].id;
    game.creatures.ticked.insert(id);

    // Place stone at 1, 101, 1 to obstruct line of sight.
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    game.world.set(1, 101, 1, stone).unwrap();

    // Spawn diamond at 0.275, 101.0, 0.875 (anchor position is outside reach,
    // but item AABB intersects reach).
    game.spawn_item(
        ItemStack::new("minecraft:diamond", 1),
        [0.275, 101.0, 0.875],
        [0.0; 3],
        0,
    );

    // Verify boundary condition: item position is outside reach, but its bounding box intersects reach.
    let reach = allay::pickup_reach(game.mobs[i].bounds());
    let drop = &game.dropped[0];
    assert!(
        !reach.contains(drop.position),
        "item position should be outside reach"
    );
    assert!(
        reach.intersects(drop.bounds()),
        "item bounding box should intersect reach"
    );

    // Line of sight is obstructed.
    let w = game.mob_world();
    let eye = horizon_core::geometry::Vec3::new(1.5, game.mobs[i].eye_y(), 1.5);
    let at = horizon_core::geometry::Vec3::new(0.275, 101.0 + 0.2125, 0.875);
    assert!(
        !w.line_of_sight(eye, at),
        "line of sight should be obstructed"
    );

    // The allay picks up the item because it is in reach (#20557).
    game.tick_allays();
    assert_eq!(allay::inventory(&game.mobs[i]).map(|s| s.count), Some(1));
    assert!(game.dropped.is_empty());
}

/// Taking its item back throws the pocket load from 0.3 below the allay's
/// eyes toward its own position: zero velocity, default pickup delay
/// (`BehaviorUtils.throwItem`).
#[test]
#[ignore = "daily"]
fn taking_an_item_back_from_an_allay_throws_it_below_its_eyes() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon allay 4.5 101 8.5 {PersistenceRequired:1b,NoGravity:1b,UUID:[I;24726,0,0,5]}"
    ));
    let i = match game.target_with_uuid([24726, 0, 0, 5]) {
        Some(super::commands::Target::Mob(id)) => {
            game.mobs.iter().position(|m| m.id == id).unwrap()
        }
        other => panic!("{other:?}"),
    };
    let (at, eye_y) = (game.mobs[i].position, game.mobs[i].eye_y());
    game.mobs[i]
        .extra
        .set_main_hand_stack(Some(ItemStack::new("minecraft:diamond", 1)));
    game.mobs[i]
        .extra
        .allay
        .as_mut()
        .unwrap()
        .add(ItemStack::new("minecraft:emerald", 1), 64);
    game.hand = horizon_client::first_person::Hand::Main;
    assert!(
        game.interact_allay(i, None),
        "the empty hand takes the item back"
    );
    let thrown = game
        .dropped
        .iter()
        .find(|e| &*e.stack.item == "minecraft:emerald")
        .expect("the pocket load is thrown into the level");
    assert_eq!(
        thrown.position,
        horizon_core::geometry::Vec3::new(at.x, eye_y - f64::from(0.3f32), at.z),
        "spawned 0.3 below the eyes"
    );
    assert_eq!(
        thrown.velocity,
        horizon_core::geometry::Vec3::ZERO,
        "thrown toward its own position"
    );
    assert_eq!(thrown.pickup_delay, 10, "the default pickup delay");
    // BehaviorUtils.throwItem sets the thrower: the allay itself, saved.
    assert_eq!(thrown.thrower, Some([24726, 0, 0, 5]), "the allay threw it");
    let saved = horizon_client::entity_nbt::item_entity_to_nbt(thrown, [0, 0, 0, 9], None);
    assert_eq!(
        saved.get("Thrower"),
        Some(&Tag::IntArray(vec![24726, 0, 0, 5])),
        "saved as Thrower"
    );
}

/// `AllayAi.getLikedPlayer` accepts only a survival or creative player.
#[test]
#[ignore = "daily"]
fn the_liked_player_lookup_only_accepts_survival_and_creative() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let uuid = horizon_client::lan::playerdata::uuid_ints(12);
        let gi = game.guest_index(12).unwrap();
        for (mode, accepted) in [(0, true), (1, true), (2, false), (3, false)] {
            game.lan.as_mut().unwrap().hub.guests.update(gi, |guest| {
                guest.loaded = true;
                guest.game_mode = mode;
            });
            assert_eq!(
                game.player_by_uuid(uuid).is_some(),
                accepted,
                "game mode {mode}"
            );
        }
    });
}

/// `Mob.aiStep` pickup reach (#20559): an allay's reach is its box grown by
/// (1, 1, 1), so a matching drop whose box overlaps that grown box is taken
/// with no AI even when its centre point lies outside it, one past the grow
/// is left, and one whose box top reaches the grow from below is taken.
#[test]
#[ignore = "daily"]
fn an_allay_takes_a_drop_by_its_box_within_one_grown_reach() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let held_allay = |game: &mut Game<'_>, tail: i32, at: &str| {
        assert!(game.run_command(&format!(
            "summon allay {at} {{NoAI:1b,PersistenceRequired:1b,NoGravity:1b,UUID:[I;24726,0,0,{tail}]}}"
        )));
        let i = match game.target_with_uuid([24726, 0, 0, tail]) {
            Some(super::commands::Target::Mob(id)) => {
                game.mobs.iter().position(|m| m.id == id).unwrap()
            }
            other => panic!("{other:?}"),
        };
        game.mobs[i]
            .extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:diamond", 1)));
        game.creatures.ticked.insert(game.mobs[i].id);
        i
    };
    let i = held_allay(&mut game, 6, "10.5 101 8.5");
    // Past the grow: the drop's box (centre 1.45 away, box from 1.325) does
    // not meet the grown box (edge at width/2 + 1 = 1.175 from the centre).
    game.spawn_item(
        ItemStack::new("minecraft:diamond", 1),
        [11.95, 101.0, 8.5],
        [0.0; 3],
        0,
    );
    game.tick_allays();
    assert_eq!(allay::inventory(&game.mobs[i]).map(|s| s.count), None);
    assert_eq!(game.dropped.len(), 1);
    game.dropped.clear();
    // Centre 1.25 away: its point is outside the grown box, its box (from
    // 1.125) overlaps it, so the allay takes it.
    game.spawn_item(
        ItemStack::new("minecraft:diamond", 1),
        [11.75, 101.0, 8.5],
        [0.0; 3],
        0,
    );
    let reach = allay::pickup_reach(game.mobs[i].bounds());
    let drop = &game.dropped[0];
    assert!(!reach.contains(drop.position));
    assert!(reach.intersects(drop.bounds()));
    game.tick_allays();
    assert_eq!(allay::inventory(&game.mobs[i]).map(|s| s.count), Some(1));
    assert!(game.dropped.is_empty());
    // The (1, 1, 1) grow reaches one block below the feet as well: a drop
    // whose box top (feet - 0.95) crosses the grown box's bottom is taken.
    let below = held_allay(&mut game, 7, "20.5 101 8.5");
    game.spawn_item(
        ItemStack::new("minecraft:diamond", 1),
        [20.5, 99.8, 8.5],
        [0.0; 3],
        0,
    );
    game.tick_allays();
    assert_eq!(
        allay::inventory(&game.mobs[below]).map(|s| s.count),
        Some(1)
    );
    assert!(game.dropped.is_empty());
}
