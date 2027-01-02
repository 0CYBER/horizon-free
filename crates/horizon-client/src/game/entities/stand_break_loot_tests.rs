//! A burnt-out armor stand rolls its entity loot table: `ArmorStand.causeDamage`
//! at 0.5 health or below calls `brokenByAnything`, whose `dropAllDeathLoot`
//! rolls `minecraft:entities/armor_stand` (a stand that is not small, with
//! `mob_drops` on) before the equipment pops
//! (tools/test_stand_break_loot_parity.py measures the same on vanilla 26.3).
use super::*;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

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
    assert!(game.run_command("fill 0 99 0 15 99 15 stone"));
    game
}

/// The world pack's entity loot tables, each by its entity.
fn with_tables(game: &mut Game<'_>, name: &str, entities: &[(&str, &str)]) {
    let dir =
        std::env::temp_dir().join(format!("horizon-stand-loot-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tables = dir.join("datapacks/stand/data/minecraft/loot_table/entities");
    std::fs::create_dir_all(&tables).unwrap();
    std::fs::write(
        dir.join("datapacks/stand/pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    for (entity, table) in entities {
        std::fs::write(tables.join(format!("{entity}.json")), table).unwrap();
    }
    std::fs::write(
        dir.join("datapacks.json"),
        r#"{"enabled":["file/stand"],"disabled":[]}"#,
    )
    .unwrap();
    game.world_root = dir;
    let root = game.options.resources.clone();
    let stack = crate::game::functions::pack_stack(
        &game.world_root,
        &root,
        &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
        &Default::default(),
        false,
        &[],
        &[],
    );
    game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;
    // World open warms the loot data with the world's packs (game.rs); the
    // break's roll reads that copy, here this test's own, so the stick reaches
    // no other test's stand (#14266).
    let _ = horizon_client::structure_blocks::load_thread_loot_data(
        &game.options.resources,
        &game.pack_files(),
        game.res.item_defaults(),
    );
}

/// The world pack's table for armor stands: one stick.
fn with_stick_table(game: &mut Game<'_>, name: &str) {
    let stick = r#"{"type":"minecraft:entity","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]}"#;
    with_tables(game, name, &[("armor_stand", stick)]);
    // The table the pack installed: a direct roll, far from the stand.
    assert!(game.run_command("loot spawn 12.5 100 12.5 loot minecraft:entities/armor_stand"));
    assert!(
        game.run_command(
            "execute if entity @e[type=item,x=12.5,y=100,z=12.5,distance=..1,nbt={Item:{id:\"minecraft:stick\"}}]"
        ),
        "the pack's table is the stand's"
    );
    assert!(game.run_command("kill @e[type=item]"));
}

fn burn(game: &mut Game<'_>, small: bool) {
    let small = if small { ",Small:1b" } else { "" };
    assert!(game.run_command(&format!(
        "summon armor_stand 2.5 100 8.5 {{NoGravity:1b,Fire:200s,Health:0.6f,UUID:[I;23326,0,0,1]{small},\
         equipment:{{head:{{id:\"minecraft:diamond_helmet\",count:1}}}}}}"
    )));
    // Stands tick only in entity-ticking chunks.
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("tick freeze"));
    assert!(game.run_command("tick step 1"));
    game.tick_server(false).unwrap();
    assert!(
        !game.run_command("execute if entity 00005b1e-0000-0000-0000-000000000001"),
        "the fire breaks the stand"
    );
    assert!(
        game.run_command(
            "execute if entity @e[type=item,nbt={Item:{id:\"minecraft:diamond_helmet\"}}]"
        ),
        "its helmet pops"
    );
}

const STICK: &str = "execute if entity @e[type=item,x=2.5,y=100,z=8.5,distance=..3,nbt={Item:{id:\"minecraft:stick\"}}]";

#[test]
#[ignore = "daily"]
fn a_burnt_out_stand_drops_its_loot_table() {
    let mut resources = None;
    let mut game = game(&mut resources);
    with_stick_table(&mut game, "normal");
    burn(&mut game, false);
    assert!(game.run_command(STICK), "the table's stick drops");
}

#[test]
#[ignore = "daily"]
fn a_small_burnt_out_stand_drops_no_loot() {
    // ArmorStand.isBaby is isSmall: LivingEntity.shouldDropLoot is false.
    let mut resources = None;
    let mut game = game(&mut resources);
    with_stick_table(&mut game, "small");
    burn(&mut game, true);
    assert!(!game.run_command(STICK));
}

// Controls added after the baseline: the roll is gated by mob_drops, and one
// break rolls the table once.

fn sticks(game: &mut Game<'_>) -> String {
    game.chat_capture = Some(Vec::new());
    game.run_command(STICK);
    let said = game.chat_capture.take().unwrap_or_default();
    said.iter().map(horizon_client::text::Text::plain).collect()
}

#[test]
#[ignore = "daily"]
fn control_mob_drops_off_rolls_nothing() {
    let mut resources = None;
    let mut game = game(&mut resources);
    with_stick_table(&mut game, "nodrops");
    assert!(game.run_command("gamerule mob_drops false"));
    burn(&mut game, false);
    assert!(!game.run_command(STICK));
}

#[test]
#[ignore = "daily"]
fn control_one_break_rolls_the_table_once() {
    let mut resources = None;
    let mut game = game(&mut resources);
    with_stick_table(&mut game, "once");
    burn(&mut game, false);
    assert_eq!(sticks(&mut game), "Test passed. Count: 1");
    for _ in 0..20 {
        assert!(game.run_command("tick step 1"));
        game.tick_server(false).unwrap();
    }
    assert_eq!(sticks(&mut game), "Test passed. Count: 1");
}

#[test]
#[ignore = "daily"]
fn a_death_table_reads_the_dying_entitys_effects_and_nbt() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let table = r#"{"type":"minecraft:entity","pools":[
        {"rolls":1,"condition":{"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:effects":{"minecraft:oozing":{}}}},
            "entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]},
        {"rolls":1,"condition":{"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:nbt":"{Tags:[\"boss\"],PortalCooldown:0}"}},
            "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
    with_tables(
        &mut game,
        "state",
        &[("armor_stand", table), ("cow", table)],
    );
    game.load_server_loot();
    for (x, entity, death) in [
        // `brokenByAnything` rolls the table, and `hurtServer` answers false.
        (
            2.5,
            "armor_stand",
            "damage @e[type=armor_stand,limit=1] 1 explosion",
        ),
        (10.5, "cow", "kill @e[type=cow]"),
    ] {
        for (state, expected) in [
            ("", [false, false]),
            (
                r#"active_effects:[{id:"minecraft:oozing",duration:200}],"#,
                [true, false],
            ),
            (r#"Tags:["boss"],"#, [false, true]),
        ] {
            assert!(game.run_command(&format!(
                "summon {entity} {x} 100 8.5 {{{state}NoGravity:1b}}"
            )));
            game.run_command(death);
            assert!(!game.run_command(&format!("execute if entity @e[type={entity}]")));
            let dropped = ["emerald", "diamond"].map(|item| {
                game.run_command(&format!(
                    "execute if entity @e[type=item,x={x},y=100,z=8.5,distance=..3,nbt={{Item:{{id:\"minecraft:{item}\"}}}}]"
                ))
            });
            assert_eq!(dropped, expected, "{entity} {{{state}}}");
            game.run_command("kill @e[type=item]");
        }
    }
}
