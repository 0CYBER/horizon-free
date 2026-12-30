use super::*;
use horizon_core::{
    nbt::{Limits, NamedTag, read_named, write_named},
    random::RandomSource,
};
use horizon_world::{
    registry::{BlockRegistry, BlockStateId},
    worldgen::{
        anchor::WorldGenerationContext,
        biome::BiomeId,
        block_feature::FeatureBlockBindings,
        feature::{FeatureBlocks, FeatureWorld},
        feature_catalog::FeatureCatalog,
        placement::PlacementContext,
        structure::{
            StructureResources,
            legacy::SolidRender,
            start::{
                StructureRegistry, StructureStart, create_starts, place_in_chunk, read_saved_start,
            },
        },
    },
};
use mod_api::{
    Hooks, JigsawSettings, PoolElement, PoolElementType, Registrar, RegistrationContext,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

struct Orchard;
#[mod_api::__subscriptions]
impl Hooks for Orchard {
    fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
        registrar.register_structure_type("orchard", Orchard);
        registrar.register_pool_element_type("fruit", Orchard);
    }
}
impl PoolElementType for Orchard {
    fn decode(&self, data: &Compound) -> Result<PoolElement, StructureError> {
        let Some(Tag::String(kind)) = data.get(&"kind".into()) else {
            return Err(StructureError("fruit needs a kind".into()));
        };
        if kind.to_string_lossy() == "bare" {
            return Ok(PoolElement::wrap(Compound::from([(
                "element_type".into(),
                Tag::String("minecraft:empty_pool_element".into()),
            )])));
        }
        if kind.to_string_lossy() == "graft" {
            let Some(Tag::Compound(inner)) = data.get(&"delegate".into()) else {
                return Err(StructureError("graft needs a delegate".into()));
            };
            if !matches!(data.get(&"origin".into()), Some(Tag::IntArray(_))) {
                return Err(StructureError("graft needs saved coordinates".into()));
            }
            return Ok(PoolElement::wrap(inner.clone()));
        }
        if kind.to_string_lossy() != "apple" {
            return Err(StructureError("unknown fruit".into()));
        }
        Ok(PoolElement::feature("garden:marker", false))
    }
}

#[derive(Debug)]
struct Marker([i32; 3]);
impl StructurePiece for Marker {
    fn bounding_box(&self) -> BoundingBox {
        BoundingBox::new(self.0, self.0)
    }
    fn post_process(&self, context: &mut dyn PieceContext) -> Result<(), StructureError> {
        assert!(!context.place_feature("garden:marker", [self.0[0] + 16, 64, self.0[2]])?);
        assert!(context.place_feature("garden:marker", self.0)?);
        Ok(())
    }
    fn add_additional_save_data(&self, tag: &mut Compound) {
        tag.insert("marker".into(), Tag::IntArray(self.0.to_vec()));
    }
}
impl StructureType for Orchard {
    fn find_generation_point(&self, context: &mut dyn GenerationContext) -> Option<FoundStructure> {
        let chunk = context.chunk();
        let x = chunk.x * 16;
        let z = chunk.z * 16 + 4;
        let mut settings = JigsawSettings::new("garden:start", [x + 4, 65, z], 1);
        settings.waterlogging = false;
        let position = context.assemble_jigsaw(&settings)?;
        assert_eq!(position, [x + 4, 65, z]);
        let pool = context.template_pool("garden:extras")?;
        assert_eq!(pool.fallback, "minecraft:empty");
        assert_eq!(
            pool.elements.iter().map(|e| e.1).collect::<Vec<_>>(),
            [2, 5, 3]
        );
        let carried = pool.elements[2].0.clone();
        let bare = pool.elements[0].0.clone();
        assert_eq!(
            bare.data.get(&"kind".into()),
            Some(&Tag::String("bare".into()))
        );
        assert!(
            context
                .add_pool_piece(bare, position, mod_api::StructureRotation::None, true)
                .is_none()
        );
        let (element, _) = pool.elements.into_iter().max_by_key(|e| e.1)?;
        let p = [x + 7, 64, z];
        let element = PoolElement::wrap(Compound::from([
            ("element_type".into(), Tag::String("garden:fruit".into())),
            ("kind".into(), Tag::String("graft".into())),
            ("delegate".into(), Tag::Compound(element.data)),
            ("origin".into(), Tag::IntArray(p.to_vec())),
        ]));
        let element = PoolElement::wrap(Compound::from([
            (
                "element_type".into(),
                Tag::String("minecraft:list_pool_element".into()),
            ),
            ("projection".into(), Tag::String("rigid".into())),
            (
                "elements".into(),
                Tag::List(vec![Tag::Compound(element.data)]),
            ),
        ]));
        assert_eq!(
            context.add_pool_piece(element, p, mod_api::StructureRotation::Clockwise90, true)?,
            BoundingBox::new(p, p)
        );
        context.add_pool_piece(
            carried,
            [x + 20, 64, z],
            mod_api::StructureRotation::None,
            true,
        )?;
        Some(FoundStructure {
            position,
            pieces: vec![Arc::new(Marker([x + 10, 64, z]))],
        })
    }
    fn load_piece(
        &self,
        _: &dyn BlockMetadata,
        tag: &Compound,
    ) -> Result<Arc<dyn StructurePiece>, StructureError> {
        let Some(Tag::IntArray(pos)) = tag.get(&"marker".into()) else {
            return Err(StructureError("missing marker".into()));
        };
        let pos = pos
            .as_slice()
            .try_into()
            .map_err(|_| StructureError("bad marker".into()))?;
        Ok(Arc::new(Marker(pos)))
    }
    fn after_place(
        &self,
        context: &mut dyn PieceContext,
        boxes: &[BoundingBox],
    ) -> Result<(), StructureError> {
        let [x, y, z] = boxes.last().unwrap().min;
        assert!(context.place_feature("garden:marker", [x + 2, y, z])?);
        Ok(())
    }
}

fn definitions(with_pools: bool) -> StructureRegistry {
    let pools = if with_pools {
        BTreeMap::from([
            (
                "garden:start".into(),
                json!({"fallback":"minecraft:empty","elements":[
                    {"weight":3,"element":{"element_type":"garden:fruit","kind":"apple"}}
                ]})
                .to_string(),
            ),
            (
                "garden:extras".into(),
                json!({"fallback":"minecraft:empty","elements":[
                    {"weight":2,"element":{"element_type":"garden:fruit","kind":"bare"}},
                    {"weight":5,"element":{"element_type":"minecraft:feature_pool_element",
                        "projection":"rigid","feature":"garden:marker"}},
                    {"weight":3,"element":{"element_type":"minecraft:single_pool_element",
                        "location":"garden:room","processors":{"processors":[]},"projection":"rigid",
                        "horizon:ground_level":7, "horizon:enhanced_terrain_adaptation":{
                            "kernel_size":2, "kernel_distance":3, "top":"carve", "bottom":"none",
                            "padding":{"x":2,"z":5}}}}
                ]})
                .to_string(),
            ),
            // Make the feature connector's target shuffle observable on a rejected start.
            (
                "minecraft:empty".into(),
                json!({"fallback":"minecraft:empty","elements":[
                    {"weight":3,"element":{"element_type":"minecraft:empty_pool_element"}}
                ]})
                .to_string(),
            ),
        ])
    } else {
        BTreeMap::new()
    };
    StructureRegistry::new(
        &BTreeMap::from([(
            "garden:grove".into(),
            json!({
                "type":"garden:orchard", "biomes":["test:plain"]
            })
            .to_string(),
        )]),
        &BTreeMap::from([(
            "garden:set".into(),
            json!({
                "structures":[{"structure":"garden:grove","weight":1}],
                "placement":{"type":"minecraft:random_spread","spacing":1,"separation":0,"salt":53}
            })
            .to_string(),
        )]),
        pools,
        &|_| Ok(BTreeSet::from([BiomeId(0)])),
        &installed_structure_types(),
    )
    .unwrap()
}

fn resources(registry: &'static BlockRegistry) -> StructureResources {
    StructureResources::new(
        registry,
        Default::default(),
        std::path::Path::new("unused"),
        BTreeMap::new(),
        &BTreeMap::new(),
    )
    .with_pool_element_types(Arc::new(installed_pool_element_types()))
}

#[derive(Default)]
struct Garden(Vec<([i32; 3], BlockStateId)>);
impl FeatureWorld for Garden {
    type Error = PlacementQueryError;
    fn block(&mut self, pos: [i32; 3]) -> PieceResult<BlockStateId> {
        Ok(self
            .0
            .iter()
            .rev()
            .find(|e| e.0 == pos)
            .map_or(BlockStateId(0), |e| e.1))
    }
    fn set_block(&mut self, pos: [i32; 3], state: BlockStateId, _: i32) -> PieceResult<bool> {
        self.0.push((pos, state));
        Ok(true)
    }
}
impl PlacementContext for Garden {
    fn generation(&self) -> WorldGenerationContext {
        WorldGenerationContext::new(-64, 384, 63)
    }
    fn min_y(&mut self) -> PieceResult<i32> {
        Ok(-64)
    }
    fn height(
        &mut self,
        _: horizon_world::heightmap::HeightmapType,
        _: i32,
        _: i32,
    ) -> PieceResult<i32> {
        Ok(65)
    }
}
struct Stone;
impl SolidRender for Stone {
    fn solid_render(&self, state: BlockStateId) -> bool {
        state == BlockStateId(1)
    }
}

fn place(start: &StructureStart, resources: &StructureResources, bindings: &FeatureBlockBindings) {
    let catalog = FeatureCatalog::from_resources(
        &BTreeMap::from([("garden:stone".into(), json!({
            "type":"minecraft:replace_single_block", "targets":[{
                "target":{"predicate_type":"minecraft:random_block_match","block":"minecraft:air","probability":1.0},
                "state":{"id":"minecraft:stone"}
            }]
        }).to_string())]),
        &BTreeMap::from([("garden:marker".into(), json!({
            "feature":"garden:stone","placement":[]
        }).to_string())]),
        &Default::default(),
    ).unwrap();
    let mut garden = Garden::default();
    let mut random = LegacyRandom::new(73);
    let blocks = FeatureBlocks::from_registry(&resources.registry).unwrap();
    place_in_chunk(
        start,
        &mut garden,
        resources,
        &Stone,
        &mut random,
        BoundingBox::new([0, -63, 0], [15, 319, 15]),
        &mut |world, random, id, pos| {
            catalog
                .placed_feature_with_blocks(&json!(id).to_string(), bindings)
                .unwrap()
                .place(world, random, pos, blocks)
                .map_err(|e| PlacementQueryError::Failed(e.to_string()))
        },
    )
    .unwrap();
    assert_eq!(
        garden.0,
        [4, 7, 10, 12].map(|x| ([x, 64, 4], BlockStateId(1)))
    );
    // java.util.Random(73), four nextFloat() calls then nextLong().
    // The clipped fifth origin must not consume a draw.
    assert_eq!(random.next_long(), 4_964_557_500_910_087_225);
}

fn setup() -> &'static BlockRegistry {
    mod_platform::__private::part_tests::install_parts_fixture(&[mod_api::ModEntry::new(
        "garden",
        Box::new(Orchard),
    )])
    .unwrap();
    static REGISTRY: std::sync::LazyLock<BlockRegistry> = std::sync::LazyLock::new(test_registry);
    &REGISTRY
}

#[test]
fn registered_jigsaw_is_worker_stable_and_reopens_without_source_pools() {
    let registry = setup();
    let bindings = FeatureBlockBindings::new(registry, Default::default()).unwrap();
    let generate = |workers: usize| {
        let defs = definitions(true);
        let resources = resources(registry);
        let run = |worker| {
            (worker..8)
                .step_by(workers)
                .map(|x| {
                    let mut starts = create_starts(
                        &defs,
                        &resources,
                        &bindings,
                        &mut StubContext,
                        &[0],
                        &Default::default(),
                        ChunkPos::new(x as i32, 0),
                    );
                    let start = starts.pop().expect("registered structure start");
                    if x == 0 {
                        place(&start, &resources, &bindings);
                    }
                    (x, start.save().unwrap())
                })
                .collect::<Vec<_>>()
        };
        std::thread::scope(|scope| {
            let runs: Vec<_> = (0..workers).map(|i| scope.spawn(move || run(i))).collect();
            runs.into_iter()
                .flat_map(|t| t.join().unwrap())
                .collect::<BTreeMap<_, _>>()
        })
    };
    let serial = generate(1);
    assert_eq!(generate(4), serial);
    let original = &serial[&0];
    let Some(Tag::List(children)) = original.get("Children") else {
        panic!("missing pieces")
    };
    let center = children[0].get("pool_element").unwrap();
    assert_eq!(
        center.get("element_type"),
        Some(&Tag::String("garden:fruit".into()))
    );
    assert_eq!(center.get("kind"), Some(&Tag::String("apple".into())));
    let Some(Tag::List(elements)) = children[1].get("pool_element").unwrap().get("elements") else {
        panic!("missing element list");
    };
    let graft = &elements[0];
    assert_eq!(graft.get("origin"), Some(&Tag::IntArray(vec![7, 64, 4])));
    assert_eq!(
        graft.get("delegate").unwrap().get("feature"),
        Some(&Tag::String("garden:marker".into()))
    );
    // The carried single traveled through template_pool -> add_pool_piece.
    let room = &children[2];
    assert_eq!(room.get("ground_level_delta"), Some(&Tag::Int(7)));
    let element = room.get("pool_element").unwrap();
    assert_eq!(element.get("horizon:ground_level"), Some(&Tag::Int(7)));
    let terrain = element.get("horizon:enhanced_terrain_adaptation").unwrap();
    assert_eq!(terrain.get("kernel_distance"), Some(&Tag::Int(3)));
    assert_eq!(terrain.get("padding").unwrap().get("z"), Some(&Tag::Int(5)));
    let bytes = write_named(
        &NamedTag {
            name: "".into(),
            tag: original.clone(),
        },
        Limits::saved(),
    )
    .unwrap();
    let (saved, _) = read_named(&bytes, Limits::saved()).unwrap();
    let reopened = definitions(false);
    let fresh = resources(registry);
    let read = |tag: &Tag| {
        read_saved_start(
            0,
            &reopened.structures[0],
            ChunkPos::new(0, 0),
            tag,
            999,
            &fresh,
            &bindings,
        )
    };
    let loaded = read(&saved.tag).expect("must load without regenerating the start");
    assert_eq!(loaded.save().as_ref(), Some(original));
    place(&loaded, &fresh, &bindings);
    // This has the same JSON as the valid start, but the decoder requires
    // the original NBT array and a JSON-only cache would bypass it.
    let mut invalid_array = saved.tag.clone();
    let Some(Tag::List(pieces)) = invalid_array.get_mut("Children") else {
        unreachable!()
    };
    let Some(Tag::List(elements)) = pieces[1]
        .get_mut("pool_element")
        .unwrap()
        .get_mut("elements")
    else {
        unreachable!()
    };
    *elements[0].get_mut("origin").unwrap() = Tag::List([7, 64, 4].map(Tag::Int).into());
    assert!(read(&invalid_array).is_none());
    for (field, invalid) in [("element_type", "unknown:fruit"), ("kind", "invalid")] {
        let mut bad = saved.tag.clone();
        let Some(Tag::List(pieces)) = bad.get_mut("Children") else {
            unreachable!()
        };
        *pieces[0]
            .get_mut("pool_element")
            .unwrap()
            .get_mut(field)
            .unwrap() = Tag::String(invalid.into());
        assert!(read(&bad).is_none());
    }
}

/// At chunk (0,0) the start random is Java Random(1). The first draw is
/// rotation 2; the second is entry 1 of three, not the empty entry at 0.
#[test]
fn builtin_jigsaw_keeps_rotation_before_weight_and_drops_zero_depth() {
    let registry = setup();
    let bindings = FeatureBlockBindings::new(registry, Default::default()).unwrap();
    let resources = resources(registry);
    let generate = |size: i32| {
        let def = json!({
            "type":"minecraft:jigsaw","biomes":["test:plain"],
            "start_pool":"garden:vanilla","size":size,"start_height":{"absolute":65}
        });
        let set = json!({
            "structures":[{"structure":"garden:house","weight":1}],
            "placement":{"type":"minecraft:random_spread","spacing":1,"separation":0,"salt":53}
        });
        let pool = json!({"fallback":"minecraft:empty","elements":[
            {"weight":1,"element":{"element_type":"minecraft:empty_pool_element"}},
            {"weight":2,"element":{"element_type":"minecraft:feature_pool_element",
                "feature":"garden:marker","projection":"rigid"}}
        ]});
        let defs = StructureRegistry::new(
            &BTreeMap::from([("garden:house".into(), def.to_string())]),
            &BTreeMap::from([("garden:set".into(), set.to_string())]),
            BTreeMap::from([("garden:vanilla".into(), pool.to_string())]),
            &|_| Ok(BTreeSet::from([BiomeId(0)])),
            &installed_structure_types(),
        )
        .unwrap();
        create_starts(
            &defs,
            &resources,
            &bindings,
            &mut StubContext,
            &[0],
            &Default::default(),
            ChunkPos::new(0, 0),
        )
    };
    assert!(generate(0).is_empty());
    let start = generate(1).pop().expect("nonempty weighted start");
    assert_eq!(start.bounding_box, BoundingBox::new([0, 64, 0], [0, 64, 0]));
    let piece = start.pieces[0].save().unwrap();
    assert_eq!(
        piece.get(&"rotation".into()),
        Some(&Tag::String("CLOCKWISE_180".into()))
    );
}

#[test]
fn invalid_biome_stops_before_child_shuffle() {
    let registry = setup();
    let bindings = FeatureBlockBindings::new(registry, Default::default()).unwrap();
    let defs = definitions(true);
    let resources = resources(registry);
    let allowed = BTreeSet::from([BiomeId(1)]);
    let mut output = JigsawOutput::default();
    let generation = JigsawGeneration::new(
        &resources,
        &bindings,
        &defs.pools,
        Some(&allowed),
        horizon_core::density::TerrainAdjustment::None,
        &mut output,
    );
    let mut random = WorldgenRandom::new(LegacyRandom::new(59));
    let horizon_world::worldgen::structure::start::StructureKind::Mod(ty) =
        &defs.structures[0].kind
    else {
        unreachable!()
    };
    assert!(
        ty.ty
            .find_generation_point(
                &mut StubContext,
                generation,
                ChunkPos::new(0, 0),
                &ty.config,
                &mut random
            )
            .is_none()
    );
    // java.util.Random(59), nextInt(4), nextInt(3), then nextLong().
    assert_eq!(random.next_long(), 2_583_605_497_933_446_082);
}
