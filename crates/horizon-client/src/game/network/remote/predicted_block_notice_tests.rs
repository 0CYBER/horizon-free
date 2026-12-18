// Applied client writes, held server updates and reconciliation through the real Game.
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
use crate::game::remote::*;
use horizon_core::position::BlockPos;
use mod_api::{BlockPart, LevelDimension, LevelSide, OnBlockStateChangeEvent, Registrar};
use std::sync::Mutex;

#[derive(Debug, PartialEq, Eq)]
struct Notice {
    dimension: LevelDimension,
    pos: [i32; 3],
    old: String,
    new: String,
    predicted: bool,
}
#[derive(Clone, Default)]
struct Observer {
    notices: Arc<Mutex<Vec<Notice>>>,
    east_states: Arc<Mutex<Vec<Option<mod_api::BlockState>>>>,
}
#[mod_api::horizon_part]
impl BlockPart for Observer {
    fn on_block_state_change(&self, level: LevelSide<'_>, event: &mut OnBlockStateChangeEvent) {
        let LevelSide::Client(level) = level else {
            panic!("prediction notice must be client-side")
        };
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        assert_eq!(level.block_state(pos), Some(event.new));
        self.east_states
            .lock()
            .unwrap()
            .push(level.block_state([pos[0] + 1, pos[1], pos[2]]));
        self.notices.lock().unwrap().push(Notice {
            dimension: event.dimension,
            pos,
            old: level.state_block(event.old).unwrap().into(),
            new: level.state_block(event.new).unwrap().into(),
            predicted: event.predicted,
        });
    }
}
struct Mod(Observer);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        r.block_part(stone, self.0.clone());
    }
}
fn with_client(name: &str, test: impl FnOnce(&mut Game<'_>, &Observer, BlockStateId)) {
    let selector = format!("game::remote::tests::predicted_block_notice_tests::{name}");
    if run_fresh_cases(
        &selector,
        "HORIZON_PREDICTED_BLOCK_NOTICE_CHILD",
        &["notice"],
    ) {
        return;
    }
    let observer = Observer::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "notice",
        Box::new(Mod(observer.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        crate::game::api_values::install_parts(&mods).unwrap();
        with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "PredictionNotice").unwrap();
            let spawn = play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                seed: 0,
                game_type: 1,
                previous_game_type: None,
                debug: false,
                flat: true,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            };
            game.enter_remote_dimension(
                &spawn,
                false,
                horizon_client::level_loading::Reason::Other,
            );
            game.remote.as_mut().unwrap().logged_in = true;
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(1, 64, 1, stone).unwrap();
            game.world.set(2, 64, 2, stone).unwrap();
            test(game, &observer, stone);
        });
    });
}
fn expected(pos: [i32; 3], old: &str, new: &str, predicted: bool) -> Notice {
    Notice {
        dimension: LevelDimension::Overworld,
        pos,
        old: old.into(),
        new: new.into(),
        predicted,
    }
}
fn update(game: &mut Game<'_>, pos: [i32; 3], state: BlockStateId) {
    game.handle_packet(C::BlockUpdate(play::BlockUpdate {
        pos,
        state: state.0 as i32,
    }))
    .unwrap();
}
fn ack(game: &mut Game<'_>) {
    game.handle_packet(C::BlockChangedAck(play::BlockChangedAck { sequence: 7 }))
        .unwrap();
}

#[test]
#[ignore = "daily"]
fn local_break_notifies_at_application() {
    with_client(
        "local_break_notifies_at_application",
        |game, seen, stone| {
            game.predict_break([1, 64, 1], stone, 7);
            assert_eq!(game.world.block(1, 64, 1), game.world.air);
            assert_eq!(
                *seen.notices.lock().unwrap(),
                [expected(
                    [1, 64, 1],
                    "minecraft:stone",
                    "minecraft:air",
                    true
                )]
            );
        },
    );
}
#[test]
#[ignore = "daily"]
fn confirmed_prediction_has_no_duplicate() {
    with_client(
        "confirmed_prediction_has_no_duplicate",
        |game, seen, stone| {
            game.predict_break([1, 64, 1], stone, 7);
            seen.notices.lock().unwrap().clear();
            let air = game.world.air;
            update(game, [1, 64, 1], air);
            ack(game);
            assert_eq!(game.world.block(1, 64, 1), game.world.air);
            assert!(seen.notices.lock().unwrap().is_empty());
        },
    );
}
#[test]
#[ignore = "daily"]
fn denied_prediction_notifies_predicted_to_server_once() {
    with_client(
        "denied_prediction_notifies_predicted_to_server_once",
        |game, seen, stone| {
            game.predict_break([1, 64, 1], stone, 7);
            seen.notices.lock().unwrap().clear();
            update(game, [1, 64, 1], stone);
            ack(game);
            ack(game);
            assert_eq!(game.world.block(1, 64, 1), stone);
            assert_eq!(
                *seen.notices.lock().unwrap(),
                [expected(
                    [1, 64, 1],
                    "minecraft:air",
                    "minecraft:stone",
                    false
                )]
            );
        },
    );
}
#[test]
#[ignore = "daily"]
fn pre_ack_server_update_stays_unheard_and_unapplied() {
    with_client(
        "pre_ack_server_update_stays_unheard_and_unapplied",
        |game, seen, stone| {
            game.predict_break([1, 64, 1], stone, 7);
            seen.notices.lock().unwrap().clear();
            update(game, [1, 64, 1], stone);
            assert_eq!(game.world.block(1, 64, 1), game.world.air);
            assert!(seen.notices.lock().unwrap().is_empty());
            ack(game);
            assert_eq!(game.world.block(1, 64, 1), stone);
            assert_eq!(
                *seen.notices.lock().unwrap(),
                [expected(
                    [1, 64, 1],
                    "minecraft:air",
                    "minecraft:stone",
                    false
                )]
            );
        },
    );
}
#[test]
#[ignore = "daily"]
fn ordinary_server_write_is_not_predicted() {
    with_client("ordinary_server_write_is_not_predicted", |game, seen, _| {
        let air = game.world.air;
        update(game, [2, 64, 2], air);
        assert_eq!(
            *seen.notices.lock().unwrap(),
            [expected(
                [2, 64, 2],
                "minecraft:stone",
                "minecraft:air",
                false
            )]
        );
    });
}
#[test]
#[ignore = "daily"]
fn equal_state_writes_are_not_notices() {
    with_client("equal_state_writes_are_not_notices", |game, seen, stone| {
        update(game, [2, 64, 2], stone);
        game.predict_blocks(&vec![(BlockPos::new(1, 64, 1), stone)], 7);
        ack(game);
        assert!(seen.notices.lock().unwrap().is_empty());
    });
}
#[test]
#[ignore = "daily"]
fn applied_placement_carries_predicted_true() {
    with_client(
        "applied_placement_carries_predicted_true",
        |game, seen, stone| {
            game.world.set(1, 64, 1, game.world.air).unwrap();
            game.predict_blocks(&vec![(BlockPos::new(1, 64, 1), stone)], 7);
            assert_eq!(
                *seen.notices.lock().unwrap(),
                [expected(
                    [1, 64, 1],
                    "minecraft:air",
                    "minecraft:stone",
                    true
                )]
            );
        },
    );
}
#[test]
#[ignore = "daily"]
fn unapplied_guesses_are_unheard() {
    with_client("unapplied_guesses_are_unheard", |game, seen, stone| {
        let air = game.world.air;
        game.with_level(|b, level, _| {
            let mut preview = DryLevel::new(level);
            b.set_block(
                &mut preview,
                &mut horizon_world::level::Ticks::default(),
                BlockPos::new(1, 64, 1),
                air,
                3,
            );
        });
        assert_eq!(game.world.block(1, 64, 1), stone);
        assert!(seen.notices.lock().unwrap().is_empty());
    });
}
/// `MultiPlayerGameMode.destroyBlock`: a creative player without game master rights predicts no
/// break of a `GameMasterBlock` (#20807). The block stays, nothing is retained for the ack.
#[test]
#[ignore = "daily"]
fn non_op_creative_predicts_no_game_master_block_break() {
    with_client(
        "non_op_creative_predicts_no_game_master_block_break",
        |game, seen, _| {
            let command_block = game
                .pack
                .assets
                .registry
                .default_state("minecraft:command_block")
                .unwrap();
            game.world.set(1, 64, 1, command_block).unwrap();
            seen.notices.lock().unwrap().clear();
            game.creative = true;
            game.ui.registries.permission = 0;
            game.predict_break([1, 64, 1], command_block, 7);
            assert_eq!(game.world.block(1, 64, 1), command_block);
            assert!(game.remote.as_ref().unwrap().predictions.is_empty());
        },
    );
}

/// `MultiPlayerGameMode.destroyBlock` predicts `fluidState.createLegacyBlock()`: a block
/// that holds water leaves a water source at once, not an air pocket until the server answers.
#[test]
#[ignore = "daily"]
fn predicted_break_of_a_watery_block_leaves_its_water() {
    with_client(
        "predicted_break_of_a_watery_block_leaves_its_water",
        |game, _, _| {
            let water = game.block_state_id("minecraft:water[level=0]").unwrap();
            for broken in [
                "minecraft:oak_slab[type=bottom,waterlogged=true]",
                "minecraft:oak_stairs[waterlogged=true]",
                "minecraft:seagrass",
                "minecraft:kelp",
                "minecraft:kelp_plant",
                "minecraft:tube_coral_fan[waterlogged=true]",
            ] {
                let state = game.block_state_id(broken).unwrap();
                game.world.set(1, 64, 1, state).unwrap();
                game.predict_break([1, 64, 1], state, 7);
                assert_eq!(game.world.block(1, 64, 1), water, "{broken}");
            }
            let dry = game
                .block_state_id("minecraft:oak_slab[type=bottom,waterlogged=false]")
                .unwrap();
            game.world.set(1, 64, 1, dry).unwrap();
            game.predict_break([1, 64, 1], dry, 7);
            assert_eq!(game.world.block(1, 64, 1), game.world.air);
        },
    );
}

/// `RedStoneOreBlock.attack` on the client lights the ore in the prediction
/// (`interact`'s `setBlockAndUpdate`), for the deepslate variant too; an ack
/// without the server's lit update (a refused break) puts the unlit ore back.
#[test]
#[ignore = "daily"]
fn attack_prediction_lights_redstone_ore_and_refusal_reverts() {
    with_client(
        "attack_prediction_lights_redstone_ore_and_refusal_reverts",
        |game, _, _| {
            for name in ["minecraft:redstone_ore", "minecraft:deepslate_redstone_ore"] {
                let ore = game.pack.assets.registry.default_state(name).unwrap();
                let lit = game.block_state_id(&format!("{name}[lit=true]")).unwrap();
                game.world.set(1, 64, 1, ore).unwrap();
                game.predict_redstone_ore_lit([1, 64, 1], ore, 7);
                assert_eq!(game.world.block(1, 64, 1), lit, "{name} previews lit");
                ack(game);
                assert_eq!(game.world.block(1, 64, 1), ore, "{name} refusal reverts");
                assert!(game.remote.as_ref().unwrap().predictions.is_empty());
                game.predict_redstone_ore_lit([1, 64, 1], ore, 7);
                update(game, [1, 64, 1], lit);
                ack(game);
                assert_eq!(
                    game.world.block(1, 64, 1),
                    lit,
                    "{name} confirmed lit stays"
                );
                assert!(game.remote.as_ref().unwrap().predictions.is_empty());
            }
        },
    );
}

/// Predicted breaks update neighbour shapes immediately, expose the post-shape neighbour state to
/// `on_block_state_change` listeners, reconcile both broken and neighbour writes under the same
/// sequence on denial or confirmation, and leave ordinary server updates free of local shape rules.
#[test]
#[ignore = "daily"]
fn predicted_break_updates_neighbour_shapes_and_reconciles_with_sequence() {
    with_client(
        "predicted_break_updates_neighbour_shapes_and_reconciles_with_sequence",
        |game, seen, stone| {
            let connected = game
                .block_state_id("minecraft:oak_fence[west=true]")
                .unwrap();
            let disconnected = game
                .block_state_id("minecraft:oak_fence[west=false]")
                .unwrap();
            let air = game.world.air;
            game.world.set(2, 64, 1, connected).unwrap();
            seen.notices.lock().unwrap().clear();
            seen.east_states.lock().unwrap().clear();

            // Predict break: both stone and adjacent fence update, and the stone listener reads
            // the fence's post-shape state.
            game.predict_break([1, 64, 1], stone, 7);
            assert_eq!(game.world.block(1, 64, 1), air);
            assert_eq!(game.world.block(2, 64, 1), disconnected);
            assert_eq!(
                *seen.east_states.lock().unwrap(),
                [Some(
                    crate::game::api_values::TryIntoApi::try_into_api(&disconnected).unwrap()
                )]
            );
            {
                let predictions = &game.remote.as_ref().unwrap().predictions;
                assert_eq!(predictions.get(&[1, 64, 1]).map(|p| p.sequence), Some(7));
                assert_eq!(predictions.get(&[2, 64, 1]).map(|p| p.sequence), Some(7));
            }

            // Denial: server restores stone without touching the fence; ack rolls both back.
            seen.notices.lock().unwrap().clear();
            update(game, [1, 64, 1], stone);
            ack(game);
            assert_eq!(game.world.block(1, 64, 1), stone);
            assert_eq!(game.world.block(2, 64, 1), connected);
            assert!(game.remote.as_ref().unwrap().predictions.is_empty());

            // Confirmation: server confirms both writes; ack leaves both settled without extra notices.
            game.predict_break([1, 64, 1], stone, 7);
            seen.notices.lock().unwrap().clear();
            update(game, [1, 64, 1], air);
            update(game, [2, 64, 1], disconnected);
            ack(game);
            assert_eq!(game.world.block(1, 64, 1), air);
            assert_eq!(game.world.block(2, 64, 1), disconnected);
            assert!(seen.notices.lock().unwrap().is_empty());

            // Ordinary server update: skips local shape rules so the fence stays as-is until the
            // server updates it.
            game.world.set(1, 64, 1, stone).unwrap();
            game.world.set(2, 64, 1, connected).unwrap();
            update(game, [1, 64, 1], air);
            assert_eq!(game.world.block(1, 64, 1), air);
            assert_eq!(game.world.block(2, 64, 1), connected);
        },
    );
}
