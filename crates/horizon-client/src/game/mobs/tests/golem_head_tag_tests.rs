//! Blocks listed in `#horizon:golem_heads` serve as golem heads alongside
//! vanilla carved pumpkins and jack o'lanterns, through both `is_golem_head`
//! and `Sim::on_place` (`LevelEvent::BlockEvent { kind: "golem" }`).
use super::super::*;
use crate::game::native_entity_refs::tests::with_game;
use crate::game::world_loading::WorldRequest;
use mod_api::{DataPackFilesEvent, Hooks, ModEntry, ServerHost};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

struct GolemHeadTag(Arc<AtomicBool>);

#[mod_api::__subscriptions]
impl Hooks for GolemHeadTag {
    fn data_pack_files(&self, _: &mut dyn ServerHost, event: &mut DataPackFilesEvent<'_>) {
        let values = if self.0.load(Ordering::SeqCst) {
            r#"["minecraft:melon"]"#
        } else {
            "[]"
        };
        event.files.push((
            "tags/horizon:block/golem_heads".into(),
            format!(r#"{{"replace":true,"values":{values}}}"#).into_bytes(),
        ));
    }
}

fn request(root: &Path) -> WorldRequest {
    let mut request = WorldRequest::new(
        "test",
        Some("test"),
        Some(1),
        true,
        None,
        Arc::new(horizon_client::gamerules::RuleRegistry::vanilla()),
    )
    .unwrap();
    request.save_root = root.to_owned();
    request
}

fn block_name(game: &Game<'_>, p: [i32; 3]) -> String {
    game.res
        .facts()
        .get(game.world.block(p[0], p[1], p[2]))
        .name
        .to_string()
}

fn clear_box(game: &mut Game<'_>) {
    let air = game.world.air;
    for x in 4..=12 {
        for z in 4..=12 {
            let chunk = (x >> 4, z >> 4);
            if !game.world.chunks.contains_key(&chunk) {
                game.world.chunks.insert(
                    chunk,
                    Arc::new(horizon_client::chunk::Chunk::empty(chunk.0, chunk.1)),
                );
            }
            for y in 62..=68 {
                game.world.set(x, y, z, air).unwrap();
            }
        }
    }
    game.mobs.clear();
}

fn fixture(enabled_initially: bool, run: impl FnOnce(&mut Game<'_>, &Arc<AtomicBool>)) {
    let enabled = Arc::new(AtomicBool::new(enabled_initially));
    mod_platform::testing::with_mods(
        vec![ModEntry::new(
            "golem_head_test",
            Box::new(GolemHeadTag(enabled.clone())),
        )]
        .into(),
        || {
            with_game(|game| {
                let scratch = tempfile::tempdir().unwrap();
                let root = scratch.path().to_owned();
                game.load_world(request(&root)).unwrap();
                assert!(game.run_command("reload"));
                run(game, &enabled);
                let _ = std::fs::remove_dir_all(root);
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_tagged_block_on_snow_iron_and_copper_builds_each_golem() {
    fixture(true, |game, _| {
        let (melon, hay, snow, iron, copper) = {
            let reg = &game.pack.assets.registry;
            (
                reg.default_state("minecraft:melon").unwrap(),
                reg.default_state("minecraft:hay_block").unwrap(),
                reg.default_state("minecraft:snow_block").unwrap(),
                reg.default_state("minecraft:iron_block").unwrap(),
                reg.default_state("minecraft:copper_block").unwrap(),
            )
        };

        // Snow golem: two snow blocks + tagged head placed via `level_set` (`Sim::on_place`).
        clear_box(game);
        game.world.set(8, 64, 8, snow).unwrap();
        game.world.set(8, 65, 8, snow).unwrap();
        game.level_set([8, 66, 8], melon).unwrap();
        assert_eq!(
            game.mobs
                .iter()
                .filter(|m| m.kind.id == "minecraft:snow_golem")
                .count(),
            1
        );
        assert_eq!(block_name(game, [8, 66, 8]), "minecraft:air");

        // Iron golem: four iron blocks in a T + tagged head.
        clear_box(game);
        for p in [[8, 64, 8], [8, 65, 8], [7, 65, 8], [9, 65, 8]] {
            game.world.set(p[0], p[1], p[2], iron).unwrap();
        }
        game.level_set([8, 66, 8], melon).unwrap();
        assert_eq!(
            game.mobs
                .iter()
                .filter(|m| m.kind.id == "minecraft:iron_golem")
                .count(),
            1
        );
        assert_eq!(block_name(game, [8, 66, 8]), "minecraft:air");

        // Copper golem: copper block + tagged head.
        clear_box(game);
        game.world.set(8, 64, 8, copper).unwrap();
        game.level_set([8, 65, 8], melon).unwrap();
        assert_eq!(
            game.mobs
                .iter()
                .filter(|m| m.kind.id == "minecraft:copper_golem")
                .count(),
            1
        );
        assert_eq!(block_name(game, [8, 65, 8]), "minecraft:air");
        assert_eq!(block_name(game, [8, 64, 8]), "minecraft:copper_chest");

        // An untagged block builds none of them.
        clear_box(game);
        game.world.set(8, 64, 8, snow).unwrap();
        game.world.set(8, 65, 8, snow).unwrap();
        game.level_set([8, 66, 8], hay).unwrap();
        assert!(game.mobs.is_empty());
        assert_eq!(block_name(game, [8, 66, 8]), "minecraft:hay_block");

        clear_box(game);
        for p in [[8, 64, 8], [8, 65, 8], [7, 65, 8], [9, 65, 8]] {
            game.world.set(p[0], p[1], p[2], iron).unwrap();
        }
        game.level_set([8, 66, 8], hay).unwrap();
        assert!(game.mobs.is_empty());

        clear_box(game);
        game.world.set(8, 64, 8, copper).unwrap();
        game.level_set([8, 65, 8], hay).unwrap();
        assert!(game.mobs.is_empty());
        assert_eq!(block_name(game, [8, 64, 8]), "minecraft:copper_block");
    });
}

#[test]
#[ignore = "daily"]
fn an_empty_tag_builds_nothing() {
    fixture(false, |game, _| {
        let (melon, carved, snow) = {
            let reg = &game.pack.assets.registry;
            (
                reg.default_state("minecraft:melon").unwrap(),
                reg.default_state("minecraft:carved_pumpkin").unwrap(),
                reg.default_state("minecraft:snow_block").unwrap(),
            )
        };

        clear_box(game);
        game.world.set(8, 64, 8, snow).unwrap();
        game.world.set(8, 65, 8, snow).unwrap();
        game.level_set([8, 66, 8], melon).unwrap();
        assert!(game.mobs.is_empty());
        assert_eq!(block_name(game, [8, 66, 8]), "minecraft:melon");

        // Vanilla carved pumpkin still works when the extension tag is empty.
        game.level_set([8, 66, 8], carved).unwrap();
        assert_eq!(
            game.mobs
                .iter()
                .filter(|m| m.kind.id == "minecraft:snow_golem")
                .count(),
            1
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_reload_that_removes_the_block_from_the_tag_stops_it_building() {
    fixture(true, |game, enabled| {
        let (melon, snow) = {
            let reg = &game.pack.assets.registry;
            (
                reg.default_state("minecraft:melon").unwrap(),
                reg.default_state("minecraft:snow_block").unwrap(),
            )
        };

        clear_box(game);
        game.world.set(8, 64, 8, snow).unwrap();
        game.world.set(8, 65, 8, snow).unwrap();
        game.level_set([8, 66, 8], melon).unwrap();
        assert_eq!(
            game.mobs
                .iter()
                .filter(|m| m.kind.id == "minecraft:snow_golem")
                .count(),
            1
        );

        enabled.store(false, Ordering::SeqCst);
        assert!(game.run_command("reload"));

        clear_box(game);
        game.world.set(8, 64, 8, snow).unwrap();
        game.world.set(8, 65, 8, snow).unwrap();
        game.level_set([8, 66, 8], melon).unwrap();
        assert!(game.mobs.is_empty());
        assert_eq!(block_name(game, [8, 66, 8]), "minecraft:melon");
    });
}
