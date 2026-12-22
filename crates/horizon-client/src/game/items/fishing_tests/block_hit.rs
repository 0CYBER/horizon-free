//! A flying bobber that strikes a block calls its `onProjectileHit`
//! (`FishingHook.onHitBlock` -> `Projectile.onHitBlock`, #12936): a target
//! block is powered and a bell rings, both credited to the rod's owner.
use crate::game::fishing::Hook;
use crate::game::*;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = PathBuf::from(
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
        Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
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
    for command in ["forceload add 0 0", "fill 0 63 0 15 63 15 stone"] {
        assert!(game.run_command(command), "{command}");
    }
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 8.5)).unwrap());
    game.selected = 0;
    game.set_mode_id(0);
    game.inventory[0] = Some(ItemStack::new("minecraft:fishing_rod", 1));
    game
}

/// A bobber at `from` flying east at 0.5 a tick, ticked until the custom
/// statistic `stat` counts its first hit (or 20 ticks).
fn cast_east(game: &mut Game<'_>, from: Vec3, stat: &str) {
    let mut hook = Hook::remote(7, from, [0, 0, 0, 7]);
    hook.velocity = Vec3::new(0.5, 0.0, 0.0);
    game.install_fishing_hook(hook);
    for _ in 0..20 {
        game.tick_fishing();
        if game.stats.get("custom", stat) > 0 {
            break;
        }
    }
}

fn property(game: &Game<'_>, at: [i32; 3], key: &str) -> Option<String> {
    let state = game.world.block(at[0], at[1], at[2]);
    game.pack
        .assets
        .registry
        .state(state)
        .and_then(|s| s.properties.get(key).cloned())
}

#[test]
#[ignore = "daily"]
fn a_bobber_powers_a_target_block_and_counts_the_hit() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command("setblock 4 64 2 minecraft:target"));
    // Nothing under its flight: the target is the first block it meets.
    assert!(game.run_command("fill 0 63 0 3 63 4 minecraft:air"));
    assert_eq!(property(&game, [4, 64, 2], "power").as_deref(), Some("0"));
    // checkCollision's ray (the bobber's centre) comes before move(): from 2.7 its
    // third tick's ray, 3.66 to 4.08, crosses the face before the box can stop
    // it at 3.875.
    cast_east(&mut game, Vec3::new(2.7, 64.6, 2.5), "minecraft:target_hit");
    let power: u32 = property(&game, [4, 64, 2], "power")
        .and_then(|p| p.parse().ok())
        .expect("a power");
    assert!(power > 0, "the target stayed unpowered");
    assert_eq!(game.stats.get("custom", "minecraft:target_hit"), 1);
}

/// `target_hit`'s projectile is the bobber's saved compound: `FishingHook`
/// saves nothing of its own, so the common entity fields (its UUID here).
#[test]
#[ignore = "daily"]
fn a_bobber_on_a_target_is_tested_by_its_compound() {
    let scratch = std::env::temp_dir().join(format!("bobber-nbt-{}", std::process::id()));
    let dir = scratch.join("data/testmod/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    let criterion = |uuid: &str| {
        format!(
            r#"{{"trigger": "minecraft:target_hit", "conditions": {{"projectile":
                {{"type": "minecraft:entity_properties", "entity": "this",
                 "predicate": {{"minecraft:nbt": "{{UUID:[I;0,0,0,{uuid}]}}"}}}}}}}}"#
        )
    };
    std::fs::write(
        dir.join("bobber.json"),
        format!(
            r#"{{"criteria": {{"own": {}, "other": {}}}, "requirements": [["own"], ["other"]]}}"#,
            criterion("7"),
            criterion("8")
        ),
    )
    .unwrap();
    let mut resources = None;
    let mut game = game(&mut resources);
    game.adv.tree = Arc::new(horizon_client::advancements::Tree::load(
        &scratch.join("data"),
    ));
    assert!(game.run_command("setblock 4 64 2 minecraft:target"));
    assert!(game.run_command("fill 0 63 0 3 63 4 minecraft:air"));
    cast_east(&mut game, Vec3::new(2.7, 64.6, 2.5), "minecraft:target_hit");
    std::fs::remove_dir_all(scratch).unwrap();
    assert_eq!(game.stats.get("custom", "minecraft:target_hit"), 1);
    assert!(game.adv.progress.has("testmod:bobber", "own"));
    assert!(!game.adv.progress.has("testmod:bobber", "other"));
}

#[test]
#[ignore = "daily"]
fn a_bobber_rings_a_floor_bell_on_its_side() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command("setblock 4 64 5 minecraft:bell[attachment=floor,facing=east]"));
    // Struck on the west face (the bell's axis), low enough for isProperHit.
    cast_east(&mut game, Vec3::new(2.5, 64.6, 5.5), "minecraft:bell_ring");
    assert_eq!(game.stats.get("custom", "minecraft:bell_ring"), 1);
}

/// `AmethystBlock.onProjectileHit`, which `AmethystClusterBlock` and
/// `BuddingAmethystBlock` inherit without overriding: a projectile that strikes
/// a cluster, a bud, budding amethyst or the plain block rings
/// `block.amethyst_block.chime` at the struck block, at 1.0 and pitched by the
/// level random; a block outside the class rings nothing and draws nothing.
#[test]
#[ignore = "daily"]
fn a_bobber_chimes_on_every_amethyst_block() {
    use crate::game::creatures::ProjectileHitter;
    use horizon_client::mobs::Who;
    use horizon_core::random::RandomSource;
    let mut resources = None;
    let mut game = game(&mut resources);
    game.audio.capture = Some(Vec::new());
    // The projectile a bobber's `onHitBlock` names (`FishingHook.onHitBlock`).
    let projectile = ProjectileHitter {
        id: 1,
        owner: Some(Who::Player),
        guest: None,
        arrow: false,
        kind: "minecraft:fishing_bobber",
        position: Vec3::new(4.5, 64.6, 2.5),
    };
    let strike = |game: &mut Game<'_>| {
        game.audio.capture.as_mut().unwrap().clear();
        let mut random = game.world.random.clone();
        let pitch = 0.5 + random.next_float() * 1.2;
        game.projectile_block_impact(
            &projectile,
            [4, 64, 2],
            Vec3::new(4.5, 64.0, 2.5),
            [0, 1, 0],
        )
        .unwrap();
        let played = game.audio.capture.as_ref().unwrap().clone();
        // What the level random draws next: the chime's one draw, and no other.
        (played, pitch, random.next_float())
    };
    for name in [
        "minecraft:amethyst_block",
        "minecraft:budding_amethyst",
        "minecraft:amethyst_cluster",
        "minecraft:large_amethyst_bud",
        "minecraft:medium_amethyst_bud",
        "minecraft:small_amethyst_bud",
    ] {
        assert!(
            game.run_command(&format!("setblock 4 64 2 {name}")),
            "{name}"
        );
        let (played, pitch, after) = strike(&mut game);
        assert_eq!(played.len(), 1, "{name}: one chime");
        assert_eq!(played[0].event, "minecraft:block.amethyst_block.chime");
        assert_eq!(played[0].position, [4.5, 64.5, 2.5], "{name}: the block");
        assert_eq!(played[0].volume, 1.0);
        assert_eq!(played[0].pitch, pitch, "{name}: one level draw");
        assert_eq!(game.world.random.next_float(), after);
    }
    assert!(game.run_command("setblock 4 64 2 minecraft:stone"));
    let mut before = game.world.random.clone();
    let (played, _, _) = strike(&mut game);
    assert!(played.is_empty(), "stone is no amethyst");
    assert_eq!(
        game.world.random.next_float(),
        before.next_float(),
        "stone draws nothing"
    );
}

/// A projectile's impact builds the level only at a bell, a big dripleaf or a target block
/// (`with_level_at_class`). Against the same impacts with the level built every time, the blocks
/// that result, the sounds, the level's random draws and the pending level events are the same,
/// for those three blocks, an amethyst block (which rings through the level's event queue) and
/// stone.
#[test]
#[ignore = "daily"]
fn an_impact_without_building_the_level_gives_what_the_level_gave() {
    use crate::game::creatures::ProjectileHitter;
    use horizon_core::random::RandomSource;
    const BLOCKS: [(&str, [i32; 3]); 5] = [
        ("minecraft:stone", [3, 64, 3]),
        ("minecraft:bell[attachment=floor,facing=north]", [4, 64, 3]),
        ("minecraft:big_dripleaf", [5, 64, 3]),
        ("minecraft:target", [6, 64, 3]),
        ("minecraft:amethyst_block", [7, 64, 3]),
    ];
    let run = |game: &mut Game<'_>, build_always: bool| -> String {
        crate::game::BUILD_LEVEL_AT_ANY_BLOCK.set(build_always);
        game.audio.capture = Some(Vec::new());
        for (block, pos) in BLOCKS {
            assert!(
                game.run_command(&format!(
                    "setblock {} {} {} {block}",
                    pos[0], pos[1], pos[2]
                )),
                "{block}"
            );
        }
        let mut text = String::new();
        for (_, pos) in BLOCKS {
            let at = Vec3::new(
                f64::from(pos[0]) + 0.5,
                f64::from(pos[1]) + 0.6,
                f64::from(pos[2]) + 0.5,
            );
            let hitter = ProjectileHitter {
                id: 1,
                owner: None,
                guest: None,
                arrow: true,
                kind: "minecraft:arrow",
                position: at,
            };
            for face in [[0, 1, 0], [0, 0, -1]] {
                game.projectile_block_impact(&hitter, pos, at, face)
                    .unwrap();
                game.target_block_hit(&hitter, |_| None, pos, at, face);
            }
            let state = game.world.block(pos[0], pos[1], pos[2]);
            let played: Vec<String> = game
                .audio
                .capture
                .as_mut()
                .unwrap()
                .drain(..)
                .map(|s| format!("{} {:?} {} {}", s.event, s.position, s.volume, s.pitch))
                .collect();
            text.push_str(&format!("{pos:?} {state:?} {played:?}\n"));
        }
        text.push_str(&format!(
            "draws {} {} events {}",
            game.world.random.next_int(),
            game.world.random.next_int(),
            game.level_events.len()
        ));
        crate::game::BUILD_LEVEL_AT_ANY_BLOCK.set(false);
        text
    };
    let mut shortcut_resources = None;
    let mut shortcut = game(&mut shortcut_resources);
    let mut plain_resources = None;
    let mut plain = game(&mut plain_resources);
    plain.world.random = shortcut.world.random.clone();
    let with_shortcut = run(&mut shortcut, false);
    let with_plain_level = run(&mut plain, true);
    assert_eq!(with_shortcut, with_plain_level);
}
