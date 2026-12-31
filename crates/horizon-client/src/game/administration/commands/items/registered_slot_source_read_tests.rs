use super::*;
#[test]
#[ignore = "daily"]
fn registered_first_three_reads_match_inline_and_keep_the_chest() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let root = std::env::current_dir()
        .unwrap()
        .join("registered-slot-read-world");
    assert!(!root.exists());
    let pack = root.join("datapacks/parity");
    std::fs::create_dir_all(pack.join("data/parity/slot_source")).unwrap();
    let meta = r#"{"pack":{"description":"parity slots","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#;
    let definition = r#"{"type":"minecraft:limit_slots","limit":3,"slot_source":{"type":"minecraft:slot_range","slots":"container.*"}}"#;
    std::fs::write(pack.join("pack.mcmeta"), meta).unwrap();
    std::fs::write(
        pack.join("data/parity/slot_source/first_three.json"),
        definition,
    )
    .unwrap();
    game.world_root = root;
    game.ensure_datapacks();
    assert_eq!(
        game.fns
            .data_resource("data/parity/slot_source/first_three.json")
            .unwrap()
            .read()
            .unwrap(),
        definition.as_bytes()
    );
    assert!(
        game.ui
            .registries
            .datapacks_enabled
            .iter()
            .any(|p| p == "file/parity")
    );
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("setblock 0 100 0 minecraft:chest{Items:[{Slot:0b,id:\"minecraft:stone\",count:5},{Slot:1b,id:\"minecraft:dirt\",count:2},{Slot:3b,id:\"minecraft:stone\",count:7},{Slot:4b,id:\"minecraft:shulker_box\",count:1,components:{\"minecraft:container\":[{slot:0,item:{id:\"minecraft:stone\",count:9}},{slot:2,item:{id:\"minecraft:dirt\",count:1}}]}}]}"));
    let before = game.block_entity_nbt([0, 100, 0]).unwrap();
    for (slot, item, count) in [
        (0, "minecraft:stone", 5),
        (1, "minecraft:dirt", 2),
        (3, "minecraft:stone", 7),
        (4, "minecraft:shulker_box", 1),
    ] {
        let actual = game.slot_get(&Slot::Block([0, 100, 0], slot)).unwrap();
        assert_eq!((&*actual.item, actual.count), (item, count));
    }
    assert!(game.run_command("scoreboard objectives add slotprobe dummy"));
    let clock = game.world.game_time;
    let inline =
        r#"{type:"limit_slots",limit:3,slot_source:{type:"slot_range",slots:"container.*"}}"#;
    let mut failures = Vec::new();
    for source in [inline, "parity:first_three"] {
        for (kind, suffix, count) in [
            ("items", " minecraft:stone", 5),
            ("items", " *", 7),
            ("slots", "", 3),
        ] {
            assert!(game.run_command("scoreboard players set #r slotprobe -99"));
            assert!(game.run_command("scoreboard players set #s slotprobe -99"));
            let command = format!(
                "execute store result score #r slotprobe store success score #s slotprobe run execute if {kind} block 0 100 0 {source}{suffix}"
            );
            let ok = game.run_command(&command);
            let result = game.score.board.score("#r", "slotprobe").unwrap().value;
            let success = game.score.board.score("#s", "slotprobe").unwrap().value;
            println!("{command}: accepted={ok}, result={result}, success={success}");
            if (ok, result, success) != (true, count, 1) {
                failures.push((command, ok, result, success));
            }
            assert_eq!(game.block_entity_nbt([0, 100, 0]).as_ref(), Some(&before));
            assert_eq!(game.world.game_time, clock);
        }
    }
    for name in ["#r", "#s"] {
        assert!(game.run_command(&format!("scoreboard players set {name} slotprobe -99")));
    }
    assert!(!game.run_command("execute store result score #r slotprobe store success score #s slotprobe run execute if slots block 0 100 0 parity:missing"));
    for name in ["#r", "#s"] {
        assert_eq!(
            game.score.board.score(name, "slotprobe").unwrap().value,
            -99
        );
    }
    assert_eq!(game.block_entity_nbt([0, 100, 0]).as_ref(), Some(&before));
    assert_eq!(game.world.game_time, clock);
    assert!(
        failures.is_empty(),
        "registered real-pack reads must match inline: {failures:?}"
    );
}
