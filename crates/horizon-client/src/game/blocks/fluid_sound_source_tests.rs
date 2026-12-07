//! The bucket and bottle sounds play on the source their vanilla caller names, not the one
//! their `item.` name suggests (#20960): `CauldronInteractions` and `BeehiveBlock.useItemOn`
//! on BLOCKS, `BottleItem.use` on water on NEUTRAL. A hosting game sends that source to its
//! clients, so this is what Players at 0 % leaves audible.
use super::*;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use mod_api::SoundSource;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 101.0, 8.5)).unwrap());
    game.selected = 0;
    game.set_mode_id(0);
    game
}

fn set(game: &mut Game<'_>, at: [i32; 3], name: &str, properties: &[(&str, &str)]) {
    let registry = &game.pack.assets.registry;
    let mut state = registry
        .state(registry.default_state(name).unwrap())
        .unwrap()
        .clone();
    for (key, value) in properties {
        state.properties.insert((*key).into(), (*value).into());
    }
    let id = registry.id(&state).unwrap();
    game.world.set(at[0], at[1], at[2], id).unwrap();
}

/// The sounds captured since `start`, by name and source.
fn heard(game: &mut Game<'_>) -> Vec<(String, usize)> {
    game.audio
        .capture
        .take()
        .unwrap()
        .into_iter()
        .map(|sound| (sound.event, sound.source))
        .collect()
}

fn start(game: &mut Game<'_>, item: &str) {
    game.inventory.fill(None);
    game.inventory[0] = Some(ItemStack::new(item, 1));
    game.audio.capture = Some(Vec::new());
}

#[test]
#[ignore = "daily"]
fn bucket_and_bottle_sounds_play_on_their_callers_source() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let blocks = SoundSource::Blocks.index();

    // CauldronInteractions.emptyBucket: SoundSource.BLOCKS.
    set(&mut game, [8, 100, 8], "minecraft:cauldron", &[]);
    start(&mut game, "minecraft:water_bucket");
    assert!(game.use_on_cauldron([8, 100, 8]).unwrap());
    assert_eq!(
        heard(&mut game),
        [("minecraft:item.bucket.empty".to_owned(), blocks)]
    );
    // A glass bottle taking water from it: SoundSource.BLOCKS.
    start(&mut game, "minecraft:glass_bottle");
    assert!(game.use_on_cauldron([8, 100, 8]).unwrap());
    assert_eq!(
        heard(&mut game),
        [("minecraft:item.bottle.fill".to_owned(), blocks)]
    );
    // CauldronInteractions.fillBucket: SoundSource.BLOCKS.
    set(&mut game, [8, 100, 8], "minecraft:lava_cauldron", &[]);
    start(&mut game, "minecraft:bucket");
    assert!(game.use_on_cauldron([8, 100, 8]).unwrap());
    assert_eq!(
        heard(&mut game),
        [("minecraft:item.bucket.fill_lava".to_owned(), blocks)]
    );

    // BeehiveBlock.useItemOn with a glass bottle: SoundSource.BLOCKS.
    set(
        &mut game,
        [8, 101, 10],
        "minecraft:beehive",
        &[("honey_level", "5")],
    );
    game.yaw = 0.0;
    game.pitch = 0.0;
    start(&mut game, "minecraft:glass_bottle");
    let bottle = game.inventory[0].clone();
    assert!(game.use_beehive([8, 101, 10], bottle.as_ref()).unwrap());
    let sounds = heard(&mut game);
    assert!(
        sounds.contains(&("minecraft:item.bottle.fill".to_owned(), blocks)),
        "{sounds:?}"
    );

    // BottleItem.use on a water block: SoundSource.NEUTRAL.
    set(&mut game, [8, 100, 8], "minecraft:water", &[]);
    game.pitch = 90.0;
    start(&mut game, "minecraft:glass_bottle");
    let bottle = game.inventory[0].clone().unwrap();
    assert!(game.use_potion_item(&bottle).unwrap());
    assert_eq!(
        heard(&mut game),
        [(
            "minecraft:item.bottle.fill".to_owned(),
            SoundSource::Neutral.index()
        )]
    );
}
