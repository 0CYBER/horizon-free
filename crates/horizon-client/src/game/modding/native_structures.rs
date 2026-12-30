//! Structure templates read for server mods (vanilla's
//! `StructureTemplateManager.get`, and what `StructureTemplate.placeInWorld`
//! would place) without placing them: a builder reads a template once, then
//! places its blocks one at a time.
use super::{Game, api_values::TryIntoApi};
use horizon_client::structure_block::parse_identifier;
use horizon_core::position::BlockPos;
use horizon_core::random::{LegacyRandom, RandomSource, position_seed};
use horizon_world::registry::BlockStateId;
use horizon_world::worldgen::structure::processor::{PlaceSettings, placed_entity};
use horizon_world::worldgen::structure::{Mirror, Rotation, StateTransforms, StructureTemplate};
use mod_api::Compound;
use mod_api::content::crash::current_native_mod;

use mod_api::{StructureMirror, StructureRotation, StructureTemplateSnapshot};

/// The wire revision that added `StructureTemplateSnapshot::entities`.
const ENTITIES_REVISION: u32 = 5;

/// Game-owned placement result; numeric states never escape to mods.
#[derive(Debug, PartialEq)]
pub(super) struct TemplateSnapshot<'a> {
    pub size: [i32; 3],
    pub blocks: Vec<TemplateBlock<'a>>,
}
#[derive(Debug, PartialEq)]
pub(super) struct TemplateBlock<'a> {
    pub pos: [i32; 3],
    pub state: BlockStateId,
    pub nbt: Option<&'a Compound>,
}
// Native mods use this; nothing in Horizon does.
impl Game<'_> {
    /// For a server mod: structure template `id` (`mymod:hut`, found as
    /// `StructureTemplateManager.get` finds it: the world's saved structures,
    /// then the game's and the mods' own) as `/place template id` would place
    /// it at `at` with `rotation` and `mirror`, without placing anything. The
    /// blocks come in vanilla's placement order (full blocks, the others, then
    /// those with a block entity, each by y, x, z), from the palette
    /// `/place template` picks at `at`; no processor runs. The entities are the
    /// saved data each would be loaded from there. None for an id that doesn't parse or has a `.`
    /// or `..` part, a template the game doesn't have, an unknown or unavailable
    /// state mapping (the entire snapshot is refused), and on a client. None too, with a line in
    /// the log, for a template too large to load (`TemplateFile`).
    /// API @API:structure_template@.
    pub(super) fn structure_template(
        &mut self,
        id: &str,
        at: [i32; 3],
        rotation: StructureRotation,
        mirror: StructureMirror,
    ) -> Option<StructureTemplateSnapshot> {
        if !self.native_authoritative() {
            return None;
        }
        let rotation = engine_rotation(rotation)?;
        let mirror = engine_mirror(mirror)?;
        let id = template_id(id)?;
        let transforms = self.state_transforms()?;
        let registry = &self.pack.assets.registry.clone();
        let with_entities = horizon_mod_runtime::guest_wire::revision_of(current_native_mod())
            .is_none_or(|revision| revision >= ENTITIES_REVISION);
        let entry = self.cached_template(&id)?;
        // A mod built before the entities is not sent them.
        let mut template = if with_entities {
            StructureTemplate::from_nbt(&entry.tag, registry, transforms)
        } else {
            StructureTemplate::from_nbt_without_entities(&entry.tag, registry, transforms)
        };
        let entities = placed(&mut template, at, rotation, mirror);
        let mut snapshot = placements(&template, transforms, at, rotation, mirror)
            .try_into_api()
            .ok()?;
        snapshot.entities = entities;
        Some(snapshot)
    }
}

// Native mods use these; nothing in Horizon does.
impl Game<'_> {
    /// `state` turned by `rotation` as a template turns each state it places at `pos`: the
    /// game's table, or the state a mod block's parts answer through the `rotate` hook. None
    /// for an unknown state, a rotation this game doesn't know, or no state tables.
    pub(super) fn block_state_rotated(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> Option<BlockStateId> {
        self.pack.assets.registry.state(state)?;
        let rotation = engine_rotation(rotation)?;
        Some(self.state_transforms()?.rotate_at(state, pos, rotation))
    }
    /// `state` mirrored by `mirror` as a template mirrors each state it places at `pos`: the
    /// game's table, or the state a mod block's parts answer through the `mirror` hook. None for
    /// an unknown state, a mirror this game doesn't know, or no state tables.
    pub(super) fn block_state_mirrored(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        mirror: StructureMirror,
    ) -> Option<BlockStateId> {
        self.pack.assets.registry.state(state)?;
        let mirror = engine_mirror(mirror)?;
        Some(self.state_transforms()?.mirror_at(state, pos, mirror))
    }
}

pub(super) fn engine_rotation(rotation: StructureRotation) -> Option<Rotation> {
    Some(match rotation {
        StructureRotation::None => Rotation::None,
        StructureRotation::Clockwise90 => Rotation::Clockwise90,
        StructureRotation::Clockwise180 => Rotation::Clockwise180,
        StructureRotation::Counterclockwise90 => Rotation::Counterclockwise90,
        _ => return None,
    })
}

pub(super) fn engine_mirror(mirror: StructureMirror) -> Option<Mirror> {
    Some(match mirror {
        StructureMirror::None => Mirror::None,
        StructureMirror::LeftRight => Mirror::LeftRight,
        StructureMirror::FrontBack => Mirror::FrontBack,
        _ => return None,
    })
}

/// `Identifier.tryParse`, less the paths the world's `generated` folder
/// refuses (`FileUtil.isPathNormalized`): one with a `.` or `..` part.
fn template_id(id: &str) -> Option<String> {
    let id = parse_identifier(id)?;
    let (_, path) = id.split_once(':')?;
    path.split('/')
        .all(|part| part != "." && part != "..")
        .then_some(id)
}

/// The entities placing `template` as [`placements`] does would load, moved out of it.
fn placed(
    template: &mut StructureTemplate,
    at: [i32; 3],
    rotation: Rotation,
    mirror: Mirror,
) -> Vec<Compound> {
    let entities = std::mem::take(&mut template.entities);
    if places_nothing(template) {
        return Vec::new();
    }
    let mut settings = PlaceSettings::new(rotation);
    settings.mirror = mirror;
    entities
        .into_iter()
        .map(|entity| placed_entity(entity, at, &settings))
        .collect()
}

/// Whether placing `template` does nothing: it has no palette or a side below 1.
fn places_nothing(template: &StructureTemplate) -> bool {
    template.palettes().is_empty() || template.size.iter().any(|side| *side < 1)
}

/// The blocks `StructureTemplate.placeInWorld` places for `template` at `at`
/// with the pivot at its origin and no processors, as `/place template` and
/// the structure block place it: the palette `getRandomPalette` draws from a
/// random seeded with `at`, each position transformed and moved to `at`, each
/// state mirrored, then rotated. A template with no palette or a side below 1
/// places nothing.
fn placements<'a>(
    template: &'a StructureTemplate,
    transforms: &StateTransforms,
    at: [i32; 3],
    rotation: Rotation,
    mirror: Mirror,
) -> TemplateSnapshot<'a> {
    let size = template.size(rotation);
    let palettes = template.palettes();
    if places_nothing(template) {
        return TemplateSnapshot {
            size,
            blocks: Vec::new(),
        };
    }
    let palette = LegacyRandom::new(position_seed(BlockPos::new(at[0], at[1], at[2])))
        .next_int_bound(palettes.len() as i32)
        .unwrap_or(0) as usize;
    let blocks = palettes[palette]
        .blocks()
        .map(|block| {
            let relative = StructureTemplate::transform(block.pos, mirror, rotation, [0; 3]);
            let pos = std::array::from_fn(|i| relative[i].wrapping_add(at[i]));
            TemplateBlock {
                pos,
                state: transforms.rotate_at(
                    transforms.mirror_at(block.state, pos, mirror),
                    pos,
                    rotation,
                ),
                nbt: block.nbt,
            }
        })
        .collect();
    TemplateSnapshot { size, blocks }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::{Compound, Tag};
    use horizon_core::version::DATA_VERSION;
    use horizon_world::registry::BlockRegistry;
    use horizon_world::registry::BlockStateId;

    // Air, stone, then a block facing north, east, south and west.
    const NAMES: [&str; 6] = [
        "minecraft:air",
        "minecraft:stone",
        "test:north",
        "test:east",
        "test:south",
        "test:west",
    ];

    fn registry() -> BlockRegistry {
        let state = |name: &str| Tag::compound([("id", Tag::String(name.into()))]);
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            (
                "states",
                Tag::List(NAMES.iter().map(|n| state(n)).collect()),
            ),
            (
                "defaults",
                Tag::compound(NAMES.iter().zip(0..).map(|(n, i)| (*n, Tag::Int(i)))),
            ),
        ]))
        .unwrap()
    }

    /// Vanilla's turns of a facing: clockwise 90, 180 and counterclockwise 90
    /// (north, east, south, west), and its mirrors: left-right swaps north
    /// and south, front-back east and west.
    fn transforms() -> StateTransforms {
        StateTransforms::from_json(
            r#"{"rotate":[[0,0,0],[1,1,1],[3,4,5],[4,5,2],[5,2,3],[2,3,4]],
                "mirror":[[0,0],[1,1],[4,2],[3,5],[2,4],[5,3]],
                "full_block":[false,true,false,false,false,false],
                "loot_containers":[],"block_entities":{}}"#,
            NAMES.len(),
        )
        .unwrap()
    }

    fn named(name: &str) -> Tag {
        Tag::compound([("Name", Tag::String(name.into()))])
    }

    fn block(pos: [i32; 3], state: i32, nbt: Option<Compound>) -> Tag {
        let pos = Tag::List(pos.iter().map(|v| Tag::Int(*v)).collect());
        let mut fields = vec![("pos", pos), ("state", Tag::Int(state))];
        if let Some(nbt) = nbt {
            fields.push(("nbt", Tag::Compound(nbt)));
        }
        Tag::compound(fields)
    }

    fn template(size: [i32; 3], palettes: Vec<Vec<Tag>>, blocks: Vec<Tag>) -> StructureTemplate {
        let size = Tag::List(size.iter().map(|v| Tag::Int(*v)).collect());
        let palettes = Tag::List(palettes.into_iter().map(Tag::List).collect());
        let tag = Tag::compound([
            ("size", size),
            ("palettes", palettes),
            ("blocks", Tag::List(blocks)),
        ]);
        StructureTemplate::from_nbt(&tag, &registry(), &transforms())
    }

    #[test]
    fn a_template_reads_as_place_template_turns_mirrors_and_orders_it() {
        let mut chest = Compound::new();
        chest.insert("id".into(), Tag::String("minecraft:chest".into()));
        let template = template(
            [2, 1, 3],
            vec![vec![
                named("minecraft:stone"),
                named("test:north"),
                named("test:east"),
            ]],
            vec![
                block([0, 0, 1], 2, Some(chest.clone())),
                block([1, 0, 2], 1, None),
                block([0, 0, 0], 0, None),
            ],
        );
        let read = placements(
            &template,
            &transforms(),
            [10, 64, 20],
            Rotation::Clockwise90,
            Mirror::FrontBack,
        );
        // A quarter turn swaps the sides along x and z.
        assert_eq!(read.size, [3, 1, 2]);
        // StructureTemplate.transform: front-back negates x, then a clockwise
        // quarter turn about the origin takes (x, y, z) to (-z, y, x). Each
        // state is mirrored, then turned: north stays north, then faces east;
        // east faces west, then north. The full block comes first, the block
        // entity last.
        fn at<'a>(pos: [i32; 3], name: &str, nbt: Option<&'a Compound>) -> TemplateBlock<'a> {
            TemplateBlock {
                pos,
                state: BlockStateId(NAMES.iter().position(|n| *n == name).unwrap() as u32),
                nbt,
            }
        }
        assert_eq!(
            read.blocks,
            [
                at([10, 64, 20], "minecraft:stone", None),
                at([8, 64, 19], "test:east", None),
                at([9, 64, 20], "test:north", Some(&chest)),
            ]
        );
    }

    /// `StructureTemplate.placeEntities`: an entity moves and turns with the blocks, and its saved
    /// UUID goes, so each placing makes a new one.
    #[test]
    fn a_templates_entities_read_as_placing_it_would_load_them() {
        let doubles = |at: [f64; 3]| Tag::List(at.map(|v| Tag::Double(v.to_bits())).to_vec());
        let floats = |at: [f32; 2]| Tag::List(at.map(|v| Tag::Float(v.to_bits())).to_vec());
        let mut villager = Compound::new();
        villager.insert("id".into(), Tag::String("minecraft:villager".into()));
        villager.insert("Pos".into(), doubles([100.5, 5.0, 100.25]));
        villager.insert("Rotation".into(), floats([30.0, 10.0]));
        villager.insert("UUID".into(), Tag::IntArray(vec![1, 2, 3, 4]));
        let mut template = template(
            [2, 1, 3],
            vec![vec![named("minecraft:stone")]],
            vec![block([0, 0, 0], 0, None)],
        );
        let saved = horizon_world::worldgen::structure::EntityInfo {
            pos: [1.5, 0.0, 2.25],
            block_pos: [1, 0, 2],
            nbt: villager.clone(),
        };
        template.entities.push(saved.clone());
        let read = placed(
            &mut template,
            [10, 64, 20],
            Rotation::Clockwise90,
            Mirror::None,
        );
        // A clockwise quarter turn about the origin's block takes (x, z) to (1 - z, x), and the
        // yaw goes up by 90.
        villager.remove(&"UUID".into());
        villager.insert("Pos".into(), doubles([8.75, 64.0, 21.5]));
        villager.insert("Rotation".into(), floats([120.0, 10.0]));
        assert_eq!(read, [villager]);
        // At the world's edge the block position wraps, as Java's does.
        template.entities.push(saved);
        let edge = [i32::MAX, 64, 0];
        let read = placed(&mut template, edge, Rotation::None, Mirror::None);
        assert_eq!(read.len(), 1);
    }

    #[test]
    fn a_template_with_palettes_gives_the_one_place_template_picks_there() {
        let template = template(
            [1, 1, 1],
            vec![vec![named("minecraft:stone")], vec![named("test:west")]],
            vec![block([0, 0, 0], 0, None)],
        );
        // Mth.getSeed(0, 0, 0) is 0, and `new Random(0).nextInt(2)` is 1
        // (its first `nextInt()` is -1155484576): the second palette.
        let read = placements(
            &template,
            &transforms(),
            [0, 0, 0],
            Rotation::None,
            Mirror::None,
        );
        assert_eq!(read.blocks.len(), 1);
        assert_eq!(read.blocks[0].state, BlockStateId(5));
    }

    #[test]
    fn template_offset_uses_java_wrapping_positions() {
        let template = template(
            [2, 1, 1],
            vec![vec![named("minecraft:stone")]],
            vec![block([1, 0, 0], 0, None)],
        );
        let read = placements(
            &template,
            &transforms(),
            [i32::MAX, 64, 0],
            Rotation::None,
            Mirror::None,
        );
        assert_eq!(read.blocks[0].pos, [i32::MIN, 64, 0]);
    }

    #[test]
    fn template_ids_parse_as_identifiers_without_dot_parts() {
        assert_eq!(template_id("hut").as_deref(), Some("minecraft:hut"));
        assert_eq!(
            template_id("mymod:houses/hut").as_deref(),
            Some("mymod:houses/hut")
        );
        assert_eq!(template_id("mymod:../saves/hut"), None);
        assert_eq!(template_id("mymod:houses/./hut"), None);
    }

    /// `BlockState.rotate` and `BlockState.mirror` for mods, each block answering for its own
    /// properties as vanilla's do (expected values from vanilla's `Rotation` and `Mirror`).
    #[test]
    #[ignore = "daily"]
    fn a_mod_turns_and_mirrors_states_as_a_template_does() {
        use mod_api::HostBlockStates as _;
        use mod_api::prelude::BlockStatesHost as Host;
        crate::game::native_entity_refs::tests::with_game(|game| {
            let state = |name: &str| Host::block_state_id(&*game, name).unwrap();
            let name = |s| Host::block_state_string(&*game, s).unwrap();
            let turn = |from: &str, rotation| {
                name(
                    game.block_states()
                        .rotated(state(from), [0, 64, 0], rotation)
                        .unwrap(),
                )
            };
            let flip = |from: &str, mirror| {
                name(
                    game.block_states()
                        .mirrored(state(from), [0, 64, 0], mirror)
                        .unwrap(),
                )
            };
            let stair = "minecraft:oak_stairs[facing=north,half=bottom,shape=straight]";
            assert_eq!(
                turn(stair, StructureRotation::Clockwise90),
                "minecraft:oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]"
            );
            assert_eq!(
                turn(
                    "minecraft:rail[shape=north_south]",
                    StructureRotation::Clockwise90
                ),
                "minecraft:rail[shape=east_west,waterlogged=false]"
            );
            assert_eq!(
                turn(
                    "minecraft:oak_sign[rotation=0]",
                    StructureRotation::Clockwise90
                ),
                "minecraft:oak_sign[rotation=4,waterlogged=false]"
            );
            assert_eq!(
                turn(
                    "minecraft:oak_sign[rotation=0]",
                    StructureRotation::Counterclockwise90
                ),
                "minecraft:oak_sign[rotation=12,waterlogged=false]"
            );
            assert_eq!(
                turn("minecraft:oak_log[axis=x]", StructureRotation::Clockwise90),
                "minecraft:oak_log[axis=z]"
            );
            assert_eq!(
                flip(stair, StructureMirror::LeftRight),
                "minecraft:oak_stairs[facing=south,half=bottom,shape=straight,waterlogged=false]"
            );
            assert_eq!(
                flip("minecraft:furnace[facing=east]", StructureMirror::FrontBack),
                "minecraft:furnace[facing=west,lit=false]"
            );
            assert_eq!(
                turn("minecraft:stone", StructureRotation::Clockwise180),
                "minecraft:stone"
            );
            assert_eq!(
                flip("minecraft:stone", StructureMirror::LeftRight),
                "minecraft:stone"
            );
        });
    }

    /// A mod block's `rotate` and `mirror` parts decide what `rotated` and `mirrored` answer, as
    /// they decide what a template places: a furnace whose parts always answer `facing=north`
    /// when turned and `facing=east` when mirrored reads so, where the game's table alone would
    /// give west and north.
    #[test]
    #[ignore = "daily"]
    fn a_rotate_part_decides_what_a_mod_reads_as_the_turned_state() {
        use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};
        use mod_api::HostBlockStates as _;
        use mod_api::prelude::BlockStatesHost as Host;
        use mod_api::{BlockPart, Hooks, MirrorEvent, ModEntry, Mods, RotateEvent, WorldgenHost};
        use std::collections::BTreeMap;
        use std::sync::{Arc, PoisonError};

        struct North;
        #[mod_api::horizon_part]
        impl BlockPart for North {
            fn rotate(&self, context: &dyn WorldgenHost, event: &mut RotateEvent<'_>) {
                *event.rotated = context
                    .state_with_property(event.state, "facing", "north")
                    .unwrap();
            }
            fn mirror(&self, context: &dyn WorldgenHost, event: &mut MirrorEvent<'_>) {
                *event.mirrored = context
                    .state_with_property(event.state, "facing", "east")
                    .unwrap();
            }
        }
        struct Turns;
        #[mod_api::__subscriptions]
        impl Hooks for Turns {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                let furnace = r.block_key("minecraft:furnace");
                r.block_part(furnace, North);
            }
        }

        let _publishing = super::super::native_worldgen_parts::PUBLISHING
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mods: Mods = vec![ModEntry::new("turns", Box::new(Turns))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                // A server resolves its parts and publishes them, with the engine's callbacks.
                game.options.dedicated = Some(Vec::new());
                game.resolve_parts().unwrap();
                let load = LoadContext::new(
                    DataLoadOrigin::ServerDataLoad,
                    Arc::new(LoadInputs::new(
                        BTreeMap::new(),
                        game.options.resources.clone(),
                    )),
                    [],
                );
                horizon_world::native_worldgen_hooks::publish_context(Arc::new(
                    load.worldgen_context([]),
                ));
                let _ = horizon_world::native_worldgen_hooks::install(
                    horizon_world::native_worldgen_hooks::NativeWorldgenHooks {
                        alter_ground: crate::game::api_values::alter_ground,
                        on_tree_grow: crate::game::native_tree_grow::on_tree_grow,
                        mirror: crate::game::native_mirror::mirror,
                        rotate: crate::game::native_rotate::rotate,
                        can_survive: crate::game::native_survival::can_survive_v2,
                        may_place_on: crate::game::native_survival::may_place_on_v2,
                        can_sustain_plant: crate::game::native_survival::can_sustain_plant_v2,
                        feature: super::super::native_worldgen_parts::feature,
                    },
                );
                let state = |name: &str| Host::block_state_id(&*game, name).unwrap();
                let name = |s| Host::block_state_string(&*game, s).unwrap();
                let turn = |from: &str| {
                    name(
                        game.block_states()
                            .rotated(state(from), [0, 64, 0], StructureRotation::Clockwise90)
                            .unwrap(),
                    )
                };
                assert_eq!(
                    turn("minecraft:furnace[facing=south]"),
                    "minecraft:furnace[facing=north,lit=false]",
                    "the part's answer"
                );
                assert_eq!(
                    turn("minecraft:blast_furnace[facing=south]"),
                    "minecraft:blast_furnace[facing=west,lit=false]",
                    "no part: the game's table"
                );
                let flip = |from: &str| {
                    name(
                        game.block_states()
                            .mirrored(state(from), [0, 64, 0], StructureMirror::LeftRight)
                            .unwrap(),
                    )
                };
                assert_eq!(
                    flip("minecraft:furnace[facing=south]"),
                    "minecraft:furnace[facing=east,lit=false]",
                    "the mirror part's answer"
                );
                assert_eq!(
                    flip("minecraft:blast_furnace[facing=south]"),
                    "minecraft:blast_furnace[facing=north,lit=false]",
                    "no part: the game's table"
                );
            });
        });
    }
}
