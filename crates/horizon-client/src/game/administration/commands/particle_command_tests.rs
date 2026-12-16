//! `/particle` hands each type's options to the client draw: `ParticleArgument`
//! parses the SNBT and `ParticleTypes.CODEC` (the type's own options codec)
//! turns it into what `ParticleProvider.createParticle` reads — a block
//! crumble's block state, a dust transition's colours and scale, a spell's
//! colour and power, a sculk charge's roll, a vibration's destination.
//!
//! The options are also decoded before anything is made, and the success line names the
//! type's registry key (`ParticleArgument.readParticle`, `ParticleCommand.sendParticles`).
use super::*;
use horizon_client::{
    chunk::Chunk,
    motion::PlayerMotion,
    particles::{ParticleLevel, ParticleOptions, ParticleType},
};
use horizon_core::geometry::Vec3;
use mod_api::client::particles::PositionSource;
use std::sync::Arc;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let mut game = crate::game::game_tests::tests::loaded_game(
        resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("fill 0 99 0 15 99 15 stone"));
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 100.0, 0.5)).unwrap());
    game
}

/// The one particle the window asks the engine for with `command`, at the
/// player's own block and with no spread.
fn drawn(game: &mut Game<'_>, command: &str) -> ParticleOptions {
    game.particles.created_requests = Some(Vec::new());
    assert!(game.run_command(command), "{command}");
    let mut made = game.particles.created_requests.take().unwrap();
    assert_eq!(made.len(), 1, "{command}");
    made.remove(0).0
}

#[test]
#[ignore = "daily"]
fn particle_options_carry_their_codec_data() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // BlockParticleOption: `block_crumble` is the crumbs of the named block.
    let crumble = drawn(
        &mut game,
        "particle minecraft:block_crumble{block_state:\"minecraft:stone\"} 0.5 100.5 0.5 0 0 0 0 1",
    );
    assert_eq!(crumble.ty, ParticleType::BlockCrumble);
    let (sprite, _) = crumble.block.expect("the crumbs carry their block");
    assert_eq!(sprite, "block/stone");
    // DustColorTransitionOptions: `from_color`, `to_color` and `scale`.
    let transition = drawn(
        &mut game,
        "particle minecraft:dust_color_transition{from_color:0,to_color:0,scale:2} 0.5 100.5 0.5 0 0 0 0 1",
    );
    assert_eq!(transition.ty, ParticleType::DustColorTransition);
    assert_eq!(transition.color[..3], [0.0; 3]);
    assert_eq!(transition.to_color, [0.0; 3]);
    assert_eq!(transition.scale, 2.0);
    // SpellParticleOption: its colour and power.
    let effect = drawn(
        &mut game,
        "particle minecraft:effect{color:16711680,power:2} 0.5 100.5 0.5 0 0 0 0 1",
    );
    assert_eq!(effect.ty, ParticleType::Effect);
    assert_eq!(effect.color[..3], [1.0, 0.0, 0.0]);
    assert_eq!(effect.scale, 2.0);
    // SculkChargeParticleOptions.roll.
    let charge = drawn(
        &mut game,
        "particle minecraft:sculk_charge{roll:0.5} 0.5 100.5 0.5 0 0 0 0 1",
    );
    assert_eq!(charge.ty, ParticleType::SculkCharge);
    assert_eq!(charge.scale, 0.5);
    // VibrationParticleOption: its block destination and arrival ticks.
    let vibration = drawn(
        &mut game,
        "particle minecraft:vibration{destination:{type:\"minecraft:block\",pos:[0,64,0]},arrival_in_ticks:20} 0.5 100.5 0.5 0 0 0 0 1",
    );
    assert_eq!(vibration.ty, ParticleType::Vibration);
    assert_eq!(
        vibration.vibration,
        Some((PositionSource::Block([0, 64, 0]), [0.5, 64.5, 0.5], 20))
    );
    // TrailParticleOption: its target, colour and duration.
    let trail = drawn(
        &mut game,
        "particle minecraft:trail{target:[1.0,2.0,3.0],color:16711680,duration:20} 0.5 100.5 0.5 0 0 0 0 1",
    );
    assert_eq!(trail.ty, ParticleType::Trail);
    assert_eq!(trail.trail, Some(([1.0, 2.0, 3.0], 20)));
    assert_eq!(trail.color, [1.0, 0.0, 0.0, 1.0]);
}

/// The crumbs the command names are drawn: `TerrainParticle.CrumblingProvider`
/// keeps no particle for options that carry no block.
#[test]
#[ignore = "daily"]
fn block_crumble_draws_the_block_it_names() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.particles.created_requests = None;
    game.particles.clear();
    assert!(game.run_command(
        "particle minecraft:block_crumble{block_state:\"minecraft:stone\"} 0.5 100.5 0.5 0 0 0 0 1"
    ));
    let level = ParticleLevel {
        world: &game.world,
        facts: game.res.facts(),
        collision: game.collision,
        player: None,
        cached_chunk: std::cell::Cell::new(None),
    };
    game.particles.tick(&level);
    assert_eq!(game.particles.len(), 1, "the crumble is drawn");
}

/// `/particle minecraft:elder_guardian`: a plain `SimpleParticleType` with
/// no options; the command succeeds and the apparition is drawn.
#[test]
#[ignore = "daily"]
fn elder_guardian_particle_command_spawns_the_apparition() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.particles.created_requests = None;
    game.particles.clear();
    assert!(game.run_command(
        "particle minecraft:elder_guardian 0.5 100.5 0.5 0 0 0 0 1"
    ));
    let level = ParticleLevel {
        world: &game.world,
        facts: game.res.facts(),
        collision: game.collision,
        player: None,
        cached_chunk: std::cell::Cell::new(None),
    };
    game.particles.tick(&level);
    assert_eq!(
        game.particles.elder_guardians(),
        [30],
        "the apparition is drawn"
    );
}

/// The owner standing at the origin of a server game with the commands allowed.
fn with_owner_game(test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.build_registries();
        game.set_allow_commands(true);
        test(game);
    });
}

/// Runs a command and returns whether it succeeded, what the player was told
/// and the particles the level was asked for.
fn run(
    game: &mut Game<'_>,
    command: &str,
) -> (
    bool,
    Vec<String>,
    Vec<(ParticleOptions, [f64; 3], [f64; 3])>,
) {
    game.particles.created_requests = Some(Vec::new());
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let told = game
        .chat_capture
        .take()
        .unwrap()
        .iter()
        .map(|t| t.plain())
        .collect();
    (ok, told, game.particles.created_requests.take().unwrap())
}

#[test]
#[ignore = "daily"]
fn particle_options_are_decoded_before_a_particle_is_made() {
    with_owner_game(|game| {
        for (command, message) in [
            (
                "particle minecraft:dust{color:0,scale:10} 0.5 65.0 0.5",
                "Can't parse particle options: Value must be within range [0.01;4.0]: 10.0",
            ),
            (
                "particle minecraft:dust{color:\"red\",scale:1} 0.5 65.0 0.5",
                "Can't parse particle options: Failed to parse either. First: Not a number; Second: Not a list: \"red\"",
            ),
            (
                "particle minecraft:item{item:\"minecraft:not_an_item\"} 0.5 65.0 0.5",
                "Can't parse particle options: Failed to parse either. First: Not a map: \"minecraft:not_an_item\"; Second: Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: minecraft:not_an_item",
            ),
            (
                "particle minecraft:item{item:{}} 0.5 65.0 0.5",
                "Can't parse particle options: Failed to parse either. First: No key id in MapLike[{}]; Second: Not a string",
            ),
        ] {
            let (ok, told, made) = run(game, command);
            assert!(!ok, "{command}");
            assert_eq!(told, [message], "{command}");
            assert!(made.is_empty(), "{command} made a particle");
        }
    });
}

#[test]
#[ignore = "daily"]
fn the_success_line_names_the_registry_key() {
    with_owner_game(|game| {
        let (ok, told, made) = run(game, "particle flame 0.5 65.0 0.5");
        assert!(ok);
        assert_eq!(told, ["Displaying particle minecraft:flame"]);
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].0.ty, ParticleType::Flame);

        // A scale inside the codec's range reaches the particle as it was typed.
        let (ok, told, made) = run(
            game,
            "particle minecraft:dust{color:0,scale:4.0} 0.5 65.0 0.5",
        );
        assert!(ok);
        assert_eq!(told, ["Displaying particle minecraft:dust"]);
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].0.ty, ParticleType::Dust);
        assert_eq!(made[0].0.scale, 4.0);

        // An item id resolves through the registries (`Item.CODEC`), and the
        // particle it names is made.
        let (ok, told, made) = run(
            game,
            "particle minecraft:item{item:\"minecraft:stone\"} 0.5 65.0 0.5",
        );
        assert!(ok);
        assert_eq!(told, ["Displaying particle minecraft:item"]);
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].0.ty, ParticleType::Item);
    });
}

/// The wire data `Hub::particle` encodes for `options`, against the real
/// registries, with the sync data it decoded against.
fn wire_data(
    options: &ParticleOptions,
) -> (
    Option<horizon_protocol::entity_data::ParticleData>,
    Arc<horizon_client::lan::data::SyncData>,
) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut sync = horizon_client::lan::data::SyncData::empty();
    sync.builtin = horizon_protocol::registry::Builtin::load(
        &horizon_protocol::registry::Builtin::find(&root).unwrap(),
    )
    .unwrap();
    let sync = Arc::new(sync);
    let (hub, _, _) =
        crate::game::lan_particles::tests::test_hub("Command particle", vec![], Some(sync.clone()));
    (hub.particle(options, None).and_then(|p| p.data), sync)
}

/// Trail and item options the command makes carry what a guest's packet
/// needs: the trail's target/colour/duration and the item's stack template.
#[test]
#[ignore = "daily"]
fn trail_and_item_options_reach_the_guest_packet() {
    with_owner_game(|game| {
        let (ok, told, made) = run(
            game,
            "particle minecraft:trail{target:[1.0,64.0,3.0],color:16711680,duration:20} 0.5 65.0 0.5",
        );
        assert!(ok);
        assert_eq!(told, ["Displaying particle minecraft:trail"]);
        assert_eq!(made.len(), 1);
        let (data, _) = wire_data(&made[0].0);
        assert_eq!(
            data,
            Some(horizon_protocol::entity_data::ParticleData::Trail(
                [1.0, 64.0, 3.0],
                0xFF0000,
                20
            ))
        );

        let (ok, told, made) = run(
            game,
            "particle minecraft:item{item:\"minecraft:stone\"} 0.5 65.0 0.5",
        );
        assert!(ok);
        assert_eq!(told, ["Displaying particle minecraft:item"]);
        assert_eq!(made.len(), 1);
        assert_eq!(
            made[0].0.item_stack,
            Some(horizon_client::items::ItemStack::new("minecraft:stone", 1))
        );
        let (data, sync) = wire_data(&made[0].0);
        let Some(horizon_protocol::entity_data::ParticleData::Item(stack)) = data else {
            panic!("not an item particle: {data:?}");
        };
        assert_eq!(
            sync.builtin.get("minecraft:item").unwrap().name(stack.item),
            Some("minecraft:stone")
        );
    });
}

/// Options the type's codec refuses are `particle.invalidOptions` errors and
/// make no particle and no success line (`ParticleArgument.readParticle`).
#[test]
#[ignore = "daily"]
fn particle_options_the_codec_refuses_fail_without_success() {
    with_owner_game(|game| {
        for (command, message) in [
            (
                "particle minecraft:vibration{destination:{type:\"entity\",source_entity:[I;1,2,3,4],y_offset:0.0},arrival_in_ticks:20} 0.5 65.0 0.5",
                "Can't parse particle options: Entity position sources are not allowed",
            ),
            (
                "particle minecraft:block{block_state:\"minecraft:notablock\"} 0.5 65.0 0.5",
                "Can't parse particle options: Failed to parse either. First: Failed to parse either. First: Unknown registry key in ResourceKey[minecraft:root / minecraft:block]: minecraft:notablock; Second: Not a map: \"minecraft:notablock\"; Second: Unknown registry key in ResourceKey[minecraft:root / minecraft:block]: minecraft:notablock",
            ),
            (
                "particle minecraft:trail{target:[0.0,0.0,0.0],color:0,duration:0} 0.5 65.0 0.5",
                "Can't parse particle options: Value must be within range [1;2147483647]: 0",
            ),
            // SpellParticleOption's fields are all optional, but a present
            // one its codec refuses is still an error, never a default.
            (
                "particle minecraft:effect{color:\"red\",power:1} 0.5 65.0 0.5",
                "Can't parse particle options: Not a number",
            ),
            (
                "particle minecraft:instant_effect{power:\"fast\"} 0.5 65.0 0.5",
                "Can't parse particle options: Not a number",
            ),
        ] {
            let (ok, told, made) = run(game, command);
            assert!(!ok, "{command}");
            assert_eq!(told, [message], "{command}");
            assert!(made.is_empty(), "{command} made a particle");
        }
        // `FULL_CODEC` reads block properties as a string map: a non-string
        // property value refuses the options instead of being dropped.
        let (ok, _told, made) = run(
            game,
            "particle minecraft:block{block_state:{id:\"minecraft:oak_log\",properties:{axis:1}}} 0.5 65.0 0.5",
        );
        assert!(!ok);
        assert!(made.is_empty(), "a dropped property made a particle");
    });
}
