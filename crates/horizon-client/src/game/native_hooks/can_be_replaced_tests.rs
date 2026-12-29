#![cfg(test)]
//! `BlockPart::can_be_replaced`: a slab that keeps a label joins only a slab of the same label,
//! placed by hand and in a remote client's prediction; a placement a listener's change moves is
//! not made, and the prediction reads the live signals.
use crate::game::native_entity_refs::tests::{bind_local_player, run_fresh_cases, with_game_at};
use crate::game::{Game, GuestUse, Hit};
use horizon_client::{chunk::Chunk, items::ItemStack, motion::PlayerMotion};
use horizon_core::{
    geometry::Vec3,
    nbt::{Compound, Tag},
};
use mod_api::{
    BlockEntityPart, BlockPart, CanBeReplacedEvent, Hooks, LevelHost, ServerHost, SetPlacedByEvent,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const SLAB: &str = "replace_probe:slab";
const NAME: &str = "minecraft:custom_name";

/// While set, the `entity_place` listener labels the block it is shown "gold", and lets it be.
static RELABEL: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Default)]
struct Probe;

fn label(stack: &mod_api::ItemStack) -> Option<Tag> {
    stack.components()?.as_nbt().get(&NAME.into()).cloned()
}

#[mod_api::horizon_part]
impl BlockPart for Probe {
    fn set_placed_by(&self, host: &mut dyn ServerHost, event: &mut SetPlacedByEvent<'_>) {
        let label = event.stack.and_then(label).unwrap();
        let entity = host.block_entity(event.level, event.pos).unwrap();
        let data = Compound::from([("Label".into(), label)]);
        assert_eq!(entity.merge_data(host, data), Ok(true));
    }
    fn can_be_replaced(
        &self,
        level: &dyn LevelHost,
        event: &mut CanBeReplacedEvent<'_>,
    ) -> Option<bool> {
        let here = level.block_entity_data(event.block_entity?)?;
        let label = event.stack.and_then(label);
        if label == Some(Tag::String("comparator".into())) {
            let pos = [event.pos.x, event.pos.y, event.pos.z];
            return Some(level.try_best_neighbor_signal(pos) == Some(9));
        }
        let same = here.get(&"Label".into()) == label.as_ref();
        (!same).then_some(false)
    }
}

#[derive(Clone, Default)]
struct Entity;

#[mod_api::horizon_part]
impl BlockPart for Entity {}

#[mod_api::horizon_part]
impl BlockEntityPart for Entity {
    fn block_entity(
        &self,
        _: mod_api::LevelSide<'_>,
        _: &mut mod_api::BlockEntityEvent<'_>,
    ) -> Option<Compound> {
        Some(Compound::default())
    }
}

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let kind = r.block_entity_type("slab").blocks(&[SLAB]).build();
        r.block_entity_part(&kind, Entity).unwrap();
        let key = r.block_key(SLAB);
        r.block_part(key, self.clone());
    }
    fn blocks(&self, _: &mod_api::RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
        event
            .blocks
            .push(mod_api::Block::new(SLAB, "minecraft:oak_slab"));
    }
    fn entity_place(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityPlaceEvent,
    ) -> mod_api::Flow {
        if RELABEL.load(Ordering::SeqCst) {
            let level = host.level("minecraft:overworld").unwrap();
            let pos = [event.pos.x, event.pos.y, event.pos.z];
            let entity = host.block_entity(level, pos).unwrap();
            let data = Compound::from([("Label".into(), Tag::String("gold".into()))]);
            assert_eq!(entity.merge_data(host, data), Ok(true));
        }
        mod_api::Flow::Continue
    }
}

fn slab(label: &str) -> ItemStack {
    let mut stack = ItemStack::new(SLAB, 4);
    stack.data_mut().custom_name = Some(Tag::String(label.into()));
    stack
}

/// The middle of the top face of the bottom slab at `pos`.
fn on_top([x, y, z]: [i32; 3]) -> Hit {
    Hit {
        pos: [x, y, z],
        face: [0, 1, 0],
        point: [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5],
        inside: false,
    }
}

fn place(game: &mut Game<'_>, hit: &Hit, stack: ItemStack) {
    *game.held_mut() = Some(stack);
    game.guest_use = Some(GuestUse::OnBlock(mod_api::Hand::Main));
    assert!(game.use_hand(Some(hit)).unwrap());
}

fn kind(game: &Game<'_>, [x, y, z]: [i32; 3]) -> String {
    let state = game.world.block(x, y, z);
    let state = game.pack.assets.registry.state(state).unwrap();
    state
        .properties
        .get("type")
        .map_or_else(|| state.name.to_string(), ToString::to_string)
}

#[test]
#[ignore = "daily"]
fn a_block_part_decides_whether_a_placed_stack_may_replace_its_block() {
    if run_fresh_cases(
        "game::native_hooks::can_be_replaced_tests::a_block_part_decides_whether_a_placed_stack_may_replace_its_block",
        "HORIZON_CAN_BE_REPLACED_CHILD",
        &["game"],
    ) {
        return;
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("replace_probe", Box::new(Probe))].into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = crate::game::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(12.5, 64.0, 12.5)).unwrap());
        bind_local_player(game, 20, 456);
        game.lan_acting_fake = true;
        game.lan_acting_entity = Some(0);
        game.lan_acting_name = Some("Placer".into());
        game.lan_acting_permission = Some(0);

        let floor = |x| Hit {
            point: [f64::from(x) + 0.5, 64.0, 2.5],
            ..on_top([x, 63, 2])
        };
        for x in [2, 4] {
            place(game, &floor(x), slab("brick"));
            assert_eq!(kind(game, [x, 64, 2]), "bottom");
        }

        // The client's prediction puts each where the server will.
        let dry = |game: &mut Game<'_>, at, label| {
            let (pos, _) = game.remote_can_place(&on_top(at), &slab(label)).unwrap();
            [pos.x, pos.y, pos.z]
        };
        assert_eq!(dry(game, [2, 64, 2], "brick"), [2, 64, 2]);
        assert_eq!(dry(game, [4, 64, 2], "gold"), [4, 65, 2]);

        // Same label: the template's own rule joins them.
        place(game, &on_top([2, 64, 2]), slab("brick"));
        assert_eq!(kind(game, [2, 64, 2]), "double");
        assert_eq!(kind(game, [2, 65, 2]), "minecraft:air");

        // Another label: refused, so the second slab stands above.
        place(game, &on_top([4, 64, 2]), slab("gold"));
        assert_eq!(kind(game, [4, 64, 2]), "bottom");
        assert_eq!(kind(game, [4, 65, 2]), "bottom");

        // The position beside the clicked block is asked too: nothing fits between them.
        let side = Hit {
            pos: [5, 64, 2],
            face: [-1, 0, 0],
            point: [5.0, 64.75, 2.5],
            inside: false,
        };
        game.world.set(5, 64, 2, stone).unwrap();
        place(game, &side, slab("gold"));
        assert_eq!(kind(game, [4, 64, 2]), "bottom");
        assert_eq!(game.held().unwrap().count, 4, "a refused stack is kept");
        place(game, &side, slab("brick"));
        assert_eq!(kind(game, [4, 64, 2]), "double");

        // The listener is shown a join and relabels the slab, so the rules now put the stack
        // above, where no listener looked: nothing is placed.
        place(game, &floor(8), slab("brick"));
        RELABEL.store(true, Ordering::SeqCst);
        place(game, &on_top([8, 64, 2]), slab("brick"));
        RELABEL.store(false, Ordering::SeqCst);
        assert_eq!(kind(game, [8, 64, 2]), "bottom");
        assert_eq!(kind(game, [8, 65, 2]), "minecraft:air");
        assert_eq!(game.held().unwrap().count, 4, "a stack not placed is kept");
        place(game, &on_top([8, 64, 2]), slab("gold"));
        assert_eq!(kind(game, [8, 64, 2]), "double");

        // A listener that changes nothing: the plant is placed at the age it was shown at.
        let netherrack = game
            .pack
            .assets
            .registry
            .default_state("minecraft:netherrack")
            .unwrap();
        for x in 0..8 {
            game.world.set(x, 63, 6, netherrack).unwrap();
            let vines = ItemStack::new("minecraft:twisting_vines", 4);
            place(
                game,
                &Hit {
                    point: [f64::from(x) + 0.5, 64.0, 6.5],
                    ..on_top([x, 63, 6])
                },
                vines,
            );
            assert_eq!(kind(game, [x, 64, 6]), "minecraft:twisting_vines");
            assert_eq!(game.held().unwrap().count, 3);
        }

        // A rule that reads a comparator gets its live output in the client's prediction.
        place(game, &floor(10), slab("comparator"));
        let comparator = horizon_world::chunk::BlockState {
            name: "minecraft:comparator".into(),
            properties: [("facing", "east"), ("mode", "compare"), ("powered", "true")]
                .map(|(key, value)| (key.into(), value.into()))
                .into(),
        };
        let comparator = game.pack.assets.registry.resolve(&comparator).unwrap();
        game.world.set(11, 64, 2, comparator).unwrap();
        let output = horizon_core::position::BlockPos::new(11, 64, 2);
        game.block_ticks.comparator_outputs.insert(output, 9);
        assert_eq!(dry(game, [10, 64, 2], "comparator"), [10, 64, 2]);
        // With no room above, only the live output lets the slab be placed at all.
        game.world.set(10, 65, 2, stone).unwrap();
        let (hit, stack) = (on_top([10, 64, 2]), slab("comparator"));
        assert!(game.remote_block_place_can_place(&hit, &stack));
        game.block_ticks.comparator_outputs.insert(output, 0);
        assert!(!game.remote_block_place_can_place(&hit, &stack));
        assert!(game.remote_can_place(&hit, &stack).is_none());
    });
}
