//! Bed use through the same dry-level boundary as the remote click predictor.
use super::DryLevel;
use horizon_core::{
    geometry::{BlockHit, Direction, Vec3},
    position::BlockPos,
    random::LegacyRandom,
};
use horizon_world::{
    chunk::BlockState,
    level::{
        Behaviours, InteractionResult, LevelAccess, LevelEvent, PlayerContext, PlayerEffect, Ticks,
        UseBranch, data::load_registry,
    },
    registry::{BlockRegistry, BlockStateId},
};
use std::{collections::HashMap, path::PathBuf};

struct BedLevel {
    blocks: HashMap<BlockPos, BlockStateId>,
    air: BlockStateId,
    client: bool,
    random: LegacyRandom,
    events: Vec<LevelEvent>,
}

impl horizon_world::level::BlockEntityNeighbors for BedLevel {}
impl LevelAccess for BedLevel {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.blocks.get(&pos).copied().unwrap_or(self.air)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        Some(self.blocks.insert(pos, state).unwrap_or(self.air))
    }
    fn is_loaded(&self, _: BlockPos) -> bool {
        true
    }
    fn random(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        6000
    }
    fn is_client_side(&self) -> bool {
        self.client
    }
    fn emit(&mut self, event: LevelEvent) {
        self.events.push(event);
    }
}

fn fixture() -> (BlockRegistry, Behaviours) {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    let registry = load_registry(&root).expect("prepared registry");
    let behaviours = Behaviours::load(&registry, &root).expect("prepared behaviours");
    (registry, behaviours)
}

fn bed_cases(registry: &BlockRegistry, b: &Behaviours, expect_predicted_bed_swing: bool) {
    let foot = BlockPos::new(0, 65, 0);
    let head = BlockPos::new(1, 65, 0);
    let bed = |part: &str| {
        registry
            .resolve(&BlockState {
                name: "minecraft:red_bed".into(),
                properties: [("facing", "east"), ("occupied", "false"), ("part", part)]
                    .into_iter()
                    .map(|(k, v)| (k.into(), v.into()))
                    .collect(),
            })
            .unwrap()
    };
    let foot_state = bed("foot");
    let head_state = bed("head");
    let player = PlayerContext {
        yaw: 0.0,
        pitch: 0.0,
        may_build: true,
        can_eat: false,
        game_master: false,
        respawn_point: None,
    };
    let air = registry.default_state("minecraft:air").unwrap();
    let hit = |pos: BlockPos| BlockHit {
        block: pos,
        direction: Direction::Up,
        location: Vec3::new(f64::from(pos.x) + 0.5, 65.5, 0.5),
        inside: false,
    };
    for (clicked, clicked_state, other, other_state) in [
        (foot, foot_state, head, head_state),
        (head, head_state, foot, foot_state),
    ] {
        for item in [None, Some("minecraft:stone"), Some("minecraft:stick")] {
            for complete in [true, false] {
                let mut base = BedLevel {
                    blocks: HashMap::from([(clicked, clicked_state)]),
                    air,
                    client: true,
                    random: LegacyRandom::new(1),
                    events: Vec::new(),
                };
                if complete {
                    base.blocks.insert(other, other_state);
                }
                let original = base.blocks.clone();
                let mut preview = DryLevel::new(&base);
                let (result, branch) = b.use_item_on_branch(
                    &mut preview,
                    &mut Ticks::default(),
                    clicked_state,
                    hit(clicked),
                    player,
                    item,
                );
                assert_eq!(branch, UseBranch::WithoutItem);
                assert!(result.consumes_action(), "a bed ends the click");
                assert_eq!(
                    result.should_swing(),
                    complete && expect_predicted_bed_swing,
                    "client bed should not swing before the authoritative server swing"
                );
                assert!(preview.changed.is_empty());
                assert_eq!(base.blocks, original);
                assert!(base.events.is_empty());

                base.client = false;
                let (server, branch) = b.use_item_on_branch(
                    &mut base,
                    &mut Ticks::default(),
                    clicked_state,
                    hit(clicked),
                    player,
                    item,
                );
                assert_eq!(branch, UseBranch::WithoutItem);
                assert!(server.consumes_action());
                assert_eq!(server.should_swing(), complete);
                if complete {
                    assert!(matches!(
                        base.events.as_slice(),
                        [LevelEvent::Player {
                            pos,
                            state,
                            effect: PlayerEffect::Sleep,
                        }] if *pos == head && *state == head_state
                    ));
                } else {
                    assert!(base.events.is_empty());
                }
                eprintln!(
                    "BEDPROOF bed {} {} {complete} predicted={} server={} sleep={}",
                    if clicked == head { "head" } else { "foot" },
                    item.unwrap_or("empty"),
                    result.should_swing(),
                    server.should_swing(),
                    base.events.len()
                );
            }
        }
    }
    for name in ["minecraft:chest", "minecraft:crafting_table"] {
        let state = registry.default_state(name).unwrap();
        let base = BedLevel {
            blocks: HashMap::from([(foot, state)]),
            air,
            client: true,
            random: LegacyRandom::new(1),
            events: Vec::new(),
        };
        for item in [None, Some("minecraft:stone"), Some("minecraft:stick")] {
            let mut preview = DryLevel::new(&base);
            let (result, branch) = b.use_item_on_branch(
                &mut preview,
                &mut Ticks::default(),
                state,
                hit(foot),
                player,
                item,
            );
            assert_eq!(branch, UseBranch::WithoutItem);
            assert_eq!(result, InteractionResult::Success);
            assert!(preview.changed.is_empty());
            eprintln!(
                "BEDPROOF control {name} {} predicted=true",
                item.unwrap_or("empty")
            );
        }
    }
}

#[test]
#[ignore = "daily"]
fn remote_bed_use_waits_for_the_server_swing() {
    let (registry, behaviours) = fixture();
    bed_cases(&registry, &behaviours, false);
}
