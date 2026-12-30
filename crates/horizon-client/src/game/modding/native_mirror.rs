// game-module-visibility: pub(crate)
//! The engine side of `mirror`: the callback every template placement mirrors its states
//! through before `rotate` turns them, asking the parts of each state's block as `rotate` does.
use super::native_rotate;
use horizon_world::registry::BlockStateId as EngineState;
use horizon_world::worldgen::structure::Mirror;
use mod_api::{HookId, StructureMirror};

/// The engine's `mirror` callback: the state the parts of `state`'s block answer at `pos` for
/// `state` mirrored by `mirror`, starting from the game's `table`.
pub(crate) fn mirror(
    state: EngineState,
    pos: [i32; 3],
    mirror: Mirror,
    table: EngineState,
) -> EngineState {
    let mirror = match mirror {
        Mirror::None => StructureMirror::None,
        Mirror::LeftRight => StructureMirror::LeftRight,
        Mirror::FrontBack => StructureMirror::FrontBack,
    };
    native_rotate::ask(
        HookId::Mirror,
        "mirror",
        state,
        table,
        |host, asked, out| {
            mod_api::world::rotation::native_mirror(host, asked, pos, mirror, out);
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use crate::game::native_worldgen_parts;
    use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};
    use horizon_world::registry::BlockRegistry;
    use horizon_world::worldgen::structure::Rotation;
    use mod_api::{
        BlockPart, BlockState, Hooks, MirrorEvent, ModEntry, Mods, RotateEvent, WorldgenHost,
    };
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, PoisonError};

    /// What the furnace's part was asked with.
    static ASKED: Mutex<Vec<(BlockState, [i32; 3], StructureMirror)>> = Mutex::new(Vec::new());

    /// The states the furnace's part was asked to rotate.
    static TURNED: Mutex<Vec<BlockState>> = Mutex::new(Vec::new());

    /// A furnace that faces east once mirrored, and notes what it is then asked to rotate.
    struct East;
    #[mod_api::horizon_part]
    impl BlockPart for East {
        fn mirror(&self, context: &dyn WorldgenHost, event: &mut MirrorEvent<'_>) {
            ASKED.lock().unwrap_or_else(PoisonError::into_inner).push((
                event.state,
                event.pos,
                event.mirror,
            ));
            *event.mirrored = context
                .state_with_property(event.state, "facing", "east")
                .unwrap();
        }
        fn rotate(&self, _: &dyn WorldgenHost, event: &mut RotateEvent<'_>) {
            TURNED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event.state);
        }
    }
    /// The state of another block the smoker's part answers.
    static OTHER: Mutex<Option<BlockState>> = Mutex::new(None);
    /// A smoker's part answering a state of another block.
    struct Stone;
    #[mod_api::horizon_part]
    impl BlockPart for Stone {
        fn mirror(&self, _: &dyn WorldgenHost, event: &mut MirrorEvent<'_>) {
            *event.mirrored = OTHER
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .unwrap();
        }
    }
    /// A lectern's part that panics.
    struct Panics;
    #[mod_api::horizon_part]
    impl BlockPart for Panics {
        fn mirror(&self, _: &dyn WorldgenHost, _: &mut MirrorEvent<'_>) {
            panic!("a part that panics");
        }
    }
    struct Mirrors;
    #[mod_api::__subscriptions]
    impl Hooks for Mirrors {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let furnace = r.block_key("minecraft:furnace");
            r.block_part(furnace, East);
            let smoker = r.block_key("minecraft:smoker");
            r.block_part(smoker, Stone);
            let lectern = r.block_key("minecraft:lectern");
            r.block_part(lectern, Panics);
        }
    }

    /// `name` facing `facing`.
    fn facing(registry: &BlockRegistry, name: &str, facing: &str) -> EngineState {
        let default = registry.default_state(name).unwrap();
        crate::game::native_hooks::with_property(registry, default, "facing", facing).unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn a_part_mirrors_its_block_as_a_template_places_it() {
        let _publishing = native_worldgen_parts::PUBLISHING
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mods: Mods = vec![ModEntry::new("mirrors", Box::new(Mirrors))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let registry = &game.pack.assets.registry;
                let transforms = game.state_transforms().unwrap();
                // A server resolves its parts against its tags and publishes them.
                game.options.dedicated = Some(Vec::new());
                game.resolve_parts().unwrap();
                let index = native_worldgen_parts::index().unwrap();
                *OTHER.lock().unwrap_or_else(PoisonError::into_inner) = index
                    .to_api(registry.default_state("minecraft:stone").unwrap())
                    .ok();
                let root = std::env::temp_dir().join("horizon-mirror-no-settings");
                let load = LoadContext::new(
                    DataLoadOrigin::ServerDataLoad,
                    Arc::new(LoadInputs::new(BTreeMap::new(), root)),
                    [],
                );
                horizon_world::native_worldgen_hooks::publish_context(Arc::new(
                    load.worldgen_context([]),
                ));
                let _ = horizon_world::native_worldgen_hooks::install(
                    horizon_world::native_worldgen_hooks::NativeWorldgenHooks {
                        alter_ground: crate::game::api_values::alter_ground,
                        on_tree_grow: crate::game::native_tree_grow::on_tree_grow,
                        mirror,
                        rotate: native_rotate::rotate,
                        can_survive: crate::game::native_survival::can_survive_v2,
                        may_place_on: crate::game::native_survival::may_place_on_v2,
                        can_sustain_plant: crate::game::native_survival::can_sustain_plant_v2,
                        feature: native_worldgen_parts::feature,
                    },
                );
                // `/place template … clockwise_90 left_right`, as a template places a state:
                // LEFT_RIGHT turns north to south, then CLOCKWISE_90 turns south to west.
                let place = |name: &str| {
                    let state = facing(registry, name, "north");
                    let pos = [4, 64, 2];
                    let mirrored = transforms.mirror_at(state, pos, Mirror::LeftRight);
                    transforms.rotate_at(mirrored, pos, Rotation::Clockwise90)
                };
                // No part answers for the blast furnace: the game's own mirror and rotation.
                assert_eq!(
                    place("minecraft:blast_furnace"),
                    facing(registry, "minecraft:blast_furnace", "west")
                );
                // The part's east, then the game's rotation of it.
                assert_eq!(
                    place("minecraft:furnace"),
                    facing(registry, "minecraft:furnace", "south")
                );
                // `rotate` is asked with the state `mirror` answered.
                let east = index
                    .to_api(facing(registry, "minecraft:furnace", "east"))
                    .unwrap();
                assert_eq!(
                    *TURNED.lock().unwrap_or_else(PoisonError::into_inner),
                    [east]
                );
                let asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner).clone();
                let north = index
                    .to_api(facing(registry, "minecraft:furnace", "north"))
                    .unwrap();
                assert_eq!(asked, [(north, [4, 64, 2], StructureMirror::LeftRight)]);
                // A state of another block, and a panicking part, keep the game's state.
                for name in ["minecraft:smoker", "minecraft:lectern"] {
                    assert_eq!(place(name), facing(registry, name, "west"));
                }
            });
        });
    }
}
