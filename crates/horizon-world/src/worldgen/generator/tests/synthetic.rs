use super::super::biome_chunks::CACHE_LIMIT;
use super::super::live::LiveFeatures;
use super::tests::{
    ProtoSnapshot, TempDirGuard, assert_proto_chunk_byte_equal, assert_proto_snapshot_equal,
};
use super::*;

pub(super) struct SyntheticReuseFixture {
    pub(super) data: Arc<GeneratorData>,
    registry: &'static BlockRegistry,
    _dir: TempDirGuard,
}

impl SyntheticReuseFixture {
    fn overworld(&self) -> Result<OverworldGenerator, GeneratorError> {
        OverworldGenerator::for_world(
            Arc::clone(&self.data),
            12345,
            "minecraft:normal",
            "minecraft:overworld",
            false,
        )
    }

    pub(super) fn set_features(
        &mut self,
        name: &str,
        steps: Value,
    ) -> (BiomeId, &mut data::FeatureResources) {
        let id = self.data.biome_id(name).unwrap();
        let data = Arc::get_mut(&mut self.data).unwrap();
        let json = &mut data.biome_json[id.0 as usize];
        let mut biome: Value = serde_json::from_str(json).unwrap();
        biome["features"] = steps;
        *json = biome.to_string();
        (id, data.feature_resources.as_mut().unwrap())
    }

    fn live_features(&self) -> LiveFeatures {
        LiveFeatures::new(&self.data).unwrap().unwrap()
    }
}

pub(super) fn build_synthetic_reuse_data() -> SyntheticReuseFixture {
    use horizon_core::geometry::{Axis, VoxelShape};
    use horizon_core::nbt::{JavaString, Limits, NamedTag, Tag, write_named};
    static REGISTRY: OnceLock<&'static BlockRegistry> = OnceLock::new();
    static META: OnceLock<(
        Vec<Tag>,
        Vec<(bool, bool)>,
        Vec<i32>,
        Vec<(&'static str, i8)>,
    )> = OnceLock::new();

    let (states_nbt, flags, cached_shapes, block_props) = META.get_or_init(|| {
        let mut states_nbt = Vec::new();
        let mut defaults: Vec<(&'static str, i32)> = Vec::new();
        let mut flags = Vec::new();
        let mut cached_shapes = Vec::new();
        let mut block_props: Vec<(&'static str, i8)> = Vec::new();

        let mut add_simple = |name: &'static str, is_air: bool, is_solid: bool, prop_flags: i8| {
            let idx = states_nbt.len() as i32;
            states_nbt.push(Tag::compound([("id", Tag::String(name.into()))]));
            defaults.push((name, idx));
            flags.push((is_air, false));
            cached_shapes.push(i32::from(is_solid));
            block_props.push((name, prop_flags));
        };

        // Bit flags for block-properties.nbt:
        // 4 = replaceable, 8 = liquid, 16 = can_occlude.
        add_simple("minecraft:air", true, false, 4);
        add_simple("minecraft:void_air", true, false, 4);
        add_simple("minecraft:cave_air", true, false, 4);

        for solid_name in [
            "minecraft:stone",
            "minecraft:deepslate",
            "minecraft:bedrock",
            "minecraft:dirt",
            "minecraft:sand",
            "minecraft:gravel",
            "minecraft:coal_ore",
            "minecraft:iron_ore",
            "minecraft:raw_iron_block",
            "minecraft:tuff",
            "minecraft:cobblestone",
            "minecraft:end_stone",
            "minecraft:obsidian",
            "minecraft:ice",
            "minecraft:packed_ice",
            "minecraft:snow_block",
            "minecraft:chest",
            "minecraft:terracotta",
            "minecraft:orange_terracotta",
            "minecraft:yellow_terracotta",
            "minecraft:brown_terracotta",
            "minecraft:red_terracotta",
            "minecraft:white_terracotta",
            "minecraft:light_gray_terracotta",
        ] {
            add_simple(solid_name, false, true, 16);
        }

        add_simple("minecraft:torch", false, false, 0);

        for fluid_name in ["minecraft:water", "minecraft:lava"] {
            let first = states_nbt.len() as i32;
            defaults.push((fluid_name, first));
            for level in 0..16 {
                states_nbt.push(Tag::compound([
                    ("id", Tag::String(fluid_name.into())),
                    (
                        "properties",
                        Tag::compound([("level", Tag::String(level.to_string().as_str().into()))]),
                    ),
                ]));
                flags.push((false, true));
                cached_shapes.push(0);
            }
            block_props.push((fluid_name, 4 | 8));
        }

        for snowy_name in [
            "minecraft:grass_block",
            "minecraft:mycelium",
            "minecraft:podzol",
        ] {
            let first = states_nbt.len() as i32;
            defaults.push((snowy_name, first));
            for snowy in ["false", "true"] {
                states_nbt.push(Tag::compound([
                    ("id", Tag::String(snowy_name.into())),
                    (
                        "properties",
                        Tag::compound([("snowy", Tag::String(snowy.into()))]),
                    ),
                ]));
                flags.push((false, false));
                cached_shapes.push(1);
            }
            block_props.push((snowy_name, 16));
        }

        // minecraft:snow (layers 1..=8)
        {
            let first = states_nbt.len() as i32;
            defaults.push(("minecraft:snow", first));
            for layers in 1..=8 {
                states_nbt.push(Tag::compound([
                    ("id", Tag::String("minecraft:snow".into())),
                    (
                        "properties",
                        Tag::compound([(
                            "layers",
                            Tag::String(layers.to_string().as_str().into()),
                        )]),
                    ),
                ]));
                flags.push((false, false));
                cached_shapes.push(0);
            }
            block_props.push(("minecraft:snow", 4));
        }

        // minecraft:pale_moss_carpet (required by BlockPlacementBindings)
        {
            let mut default_idx = states_nbt.len() as i32;
            for bottom in ["false", "true"] {
                for north in ["none", "low", "tall"] {
                    for east in ["none", "low", "tall"] {
                        for south in ["none", "low", "tall"] {
                            for west in ["none", "low", "tall"] {
                                if bottom == "true"
                                    && north == "none"
                                    && east == "none"
                                    && south == "none"
                                    && west == "none"
                                {
                                    default_idx = states_nbt.len() as i32;
                                }
                                states_nbt.push(Tag::compound([
                                    ("id", Tag::String("minecraft:pale_moss_carpet".into())),
                                    (
                                        "properties",
                                        Tag::compound([
                                            ("bottom", Tag::String(bottom.into())),
                                            ("east", Tag::String(east.into())),
                                            ("north", Tag::String(north.into())),
                                            ("south", Tag::String(south.into())),
                                            ("west", Tag::String(west.into())),
                                        ]),
                                    ),
                                ]));
                                flags.push((false, false));
                                cached_shapes.push(0);
                            }
                        }
                    }
                }
            }
            defaults.push(("minecraft:pale_moss_carpet", default_idx));
            block_props.push(("minecraft:pale_moss_carpet", 0));
        }

        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states_nbt.clone())),
            (
                "defaults",
                Tag::compound(defaults.into_iter().map(|(k, v)| (k, Tag::Int(v)))),
            ),
        ]))
        .unwrap();
        let _ = REGISTRY.set(Box::leak(Box::new(registry)));
        (states_nbt, flags, cached_shapes, block_props)
    });
    let registry = *REGISTRY.get().unwrap();

    let guard = TempDirGuard::create("horizon-worker-reuse-test");
    let dir = guard.path();
    let blocks_dir = guard.create_subdir("blocks");

    let write_nbt = |path: &Path, tag: Tag| {
        let out = write_named(
            &NamedTag {
                name: JavaString::default(),
                tag,
            },
            Limits::default(),
        )
        .unwrap();
        std::fs::write(path, out).unwrap();
    };
    let shape_nbt = |shape: &VoxelShape, canonical: i8, occupied: Vec<u8>| {
        let (dmin, dmax) = shape.discrete_bounds();
        let axes = shape.cube_coordinate_axes();
        let cube_axes = i8::from(axes[0]) | (i8::from(axes[1]) << 1) | (i8::from(axes[2]) << 2);
        let coords = |axis| {
            Tag::LongArray(
                shape
                    .coordinates(axis)
                    .iter()
                    .map(|v| v.to_bits() as i64)
                    .collect(),
            )
        };
        Tag::compound([
            ("canonical", Tag::Byte(canonical)),
            ("x", coords(Axis::X)),
            ("y", coords(Axis::Y)),
            ("z", coords(Axis::Z)),
            ("occupied", Tag::ByteArray(occupied)),
            ("cube_axes", Tag::Byte(cube_axes)),
            ("discrete_min", Tag::IntArray(dmin.to_vec())),
            ("discrete_max", Tag::IntArray(dmax.to_vec())),
            ("cube", Tag::Byte(i8::from(shape.is_cube()))),
        ])
    };
    let shapes = vec![
        shape_nbt(&VoxelShape::empty(), 1, Vec::new()),
        shape_nbt(&VoxelShape::block(), 2, vec![1]),
    ];
    let collision_tag = |kind: Option<&str>| {
        let mut entries: Vec<(&str, Tag)> = vec![
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states_nbt.clone())),
            ("shapes", Tag::List(shapes.clone())),
            ("cached_shapes", Tag::IntArray(cached_shapes.clone())),
        ];
        if let Some(kind) = kind {
            entries.push(("Kind", Tag::String(kind.into())));
        }
        Tag::compound(entries)
    };
    write_nbt(
        &blocks_dir.join("cached-collision.nbt"),
        collision_tag(None),
    );
    write_nbt(
        &blocks_dir.join("cached-support.nbt"),
        collision_tag(Some("block_support")),
    );
    write_nbt(
        &blocks_dir.join("block-properties.nbt"),
        Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states_nbt.clone())),
            (
                "blocks",
                Tag::compound(
                    block_props
                        .iter()
                        .map(|&(name, bits)| (name, Tag::Byte(bits))),
                ),
            ),
            ("occlusion", collision_tag(None)),
        ]),
    );
    std::fs::write(
        blocks_dir.join("survival-rules.json"),
        r#"{"minecraft:snow":"SnowLayer","minecraft:torch":"CenterBelow"}"#,
    )
    .unwrap();
    std::fs::write(
        blocks_dir.join("survival-extra-definitions.json"),
        r#"{"ignition_odds":{},"fence_gates":[]}"#,
    )
    .unwrap();
    std::fs::write(
        blocks_dir.join("placement-definitions.json"),
        r#"{"double_plants":[],"mossy_carpets":[]}"#,
    )
    .unwrap();

    let write_json = |name: &str, value: Value| {
        std::fs::write(dir.join(name), serde_json::to_string(&value).unwrap()).unwrap();
    };
    let write_bundle = |name: &str, entries: &[(&str, Value)]| {
        let mut map = serde_json::Map::new();
        for (k, v) in entries {
            map.insert(
                (*k).to_owned(),
                Value::String(serde_json::to_string(v).unwrap()),
            );
        }
        std::fs::write(
            dir.join(name),
            serde_json::to_string(&Value::Object(map)).unwrap(),
        )
        .unwrap();
    };

    write_json("block_flags.json", serde_json::to_value(flags).unwrap());

    let noise_def = |base_octave: i32| {
        serde_json::json!({
            "base_octave": base_octave,
            "octave_count": 2,
            "base_amplitude": 1.0
        })
    };
    write_bundle(
        "noises.json",
        &[
            ("minecraft:clay_bands_offset", noise_def(-4)),
            ("minecraft:surface", noise_def(-4)),
            ("minecraft:surface_secondary", noise_def(-3)),
            ("minecraft:badlands_surface", noise_def(-4)),
            ("minecraft:badlands_pillar", noise_def(-3)),
            ("minecraft:badlands_pillar_roof", noise_def(-4)),
            ("minecraft:iceberg_surface", noise_def(-4)),
            ("minecraft:iceberg_pillar", noise_def(-3)),
            ("minecraft:iceberg_pillar_roof", noise_def(-4)),
            ("minecraft:aquifer_barrier", noise_def(-3)),
            ("minecraft:aquifer_fluid_level_floodedness", noise_def(-4)),
            ("minecraft:aquifer_fluid_level_spread", noise_def(-4)),
            ("minecraft:aquifer_lava", noise_def(-2)),
            ("minecraft:terrain", noise_def(-5)),
            ("minecraft:vein", noise_def(-3)),
        ],
    );
    write_bundle("densities.json", &[]);
    write_bundle("conditions.json", &[]);

    let surface_rule = serde_json::json!({
        "type": "minecraft:sequence",
        "sequence": [
            {
                "type": "minecraft:condition",
                "if_true": {
                    "type": "minecraft:vertical_gradient",
                    "random_name": "minecraft:bedrock_floor",
                    "true_at_and_below": {"above_bottom": 0},
                    "false_at_and_above": {"above_bottom": 4}
                },
                "then_run": {"type": "minecraft:block", "result_state": "minecraft:bedrock"}
            },
            {
                "type": "minecraft:condition",
                "if_true": {"type": "minecraft:above_preliminary_surface"},
                "then_run": {
                    "type": "minecraft:sequence",
                    "sequence": [
                        {
                            "type": "minecraft:condition",
                            "if_true": {
                                "type": "minecraft:stone_depth",
                                "offset": 0,
                                "add_surface_depth": false,
                                "secondary_depth_range": 0,
                                "surface_type": "floor"
                            },
                            "then_run": {
                                "type": "minecraft:sequence",
                                "sequence": [
                                    {
                                        "type": "minecraft:condition",
                                        "if_true": {
                                            "type": "minecraft:biome",
                                            "biome_is": ["minecraft:eroded_badlands"]
                                        },
                                        "then_run": {"type": "minecraft:bandlands"}
                                    },
                                    {
                                        "type": "minecraft:condition",
                                        "if_true": {
                                            "type": "minecraft:biome",
                                            "biome_is": ["minecraft:frozen_ocean"]
                                        },
                                        "then_run": {"type": "minecraft:block", "result_state": "minecraft:gravel"}
                                    },
                                    {
                                        "type": "minecraft:condition",
                                        "if_true": {
                                            "type": "minecraft:noise_threshold",
                                            "noise": "minecraft:surface",
                                            "min_threshold": 0.4,
                                            "max_threshold": 1.0
                                        },
                                        "then_run": {"type": "minecraft:block", "result_state": "minecraft:sand"}
                                    },
                                    {"type": "minecraft:block", "result_state": "minecraft:grass_block"}
                                ]
                            }
                        },
                        {
                            "type": "minecraft:condition",
                            "if_true": {
                                "type": "minecraft:stone_depth",
                                "offset": 2,
                                "add_surface_depth": true,
                                "secondary_depth_range": 0,
                                "surface_type": "floor"
                            },
                            "then_run": {"type": "minecraft:block", "result_state": "minecraft:dirt"}
                        }
                    ]
                }
            },
            {
                "type": "minecraft:ore_vein",
                "ore_block": "minecraft:iron_ore",
                "raw_ore_block": "minecraft:raw_iron_block",
                "filler_block": "minecraft:tuff",
                "raw_ore_chance": 0.2,
                "density": {
                    "type": "minecraft:mul",
                    "left": {
                        "type": "minecraft:gradient",
                        "axis": "y",
                        "from_coordinate": -32,
                        "to_coordinate": 8,
                        "from_value": 0.8,
                        "to_value": -0.2
                    },
                    "right": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:vein",
                        "xz_scale": 1.0,
                        "y_scale": 1.0
                    }
                },
                "richness": {
                    "type": "minecraft:noise",
                    "noise": "minecraft:vein",
                    "xz_scale": 2.0,
                    "y_scale": 2.0
                },
                "filler_gap": {
                    "type": "minecraft:noise",
                    "noise": "minecraft:surface_secondary",
                    "xz_scale": 1.0,
                    "y_scale": 1.0
                }
            },
            {
                "type": "minecraft:condition",
                "if_true": {
                    "type": "minecraft:vertical_gradient",
                    "random_name": "minecraft:deepslate",
                    "true_at_and_below": {"absolute": -4},
                    "false_at_and_above": {"absolute": 4}
                },
                "then_run": {"type": "minecraft:block", "result_state": "minecraft:deepslate"}
            },
            // Vanilla's overworld rule ends in stone; 26.4's fused fill
            // writes nothing where the rule returns null, so the
            // synthetic rule must be total or its underground is air.
            {"type": "minecraft:block", "result_state": "minecraft:stone"}
        ]
    });
    write_bundle(
        "rules.json",
        &[("minecraft:synthetic_surface", surface_rule)],
    );

    write_bundle(
        "carvers.json",
        &[
            (
                "minecraft:cave",
                serde_json::json!({
                    "type": "minecraft:cave",
                    "probability": 0.35,
                    "y": {
                        "type": "minecraft:uniform",
                        "min_inclusive": {"absolute": -24},
                        "max_inclusive": {"absolute": 48}
                    },
                    "count": 2,
                    "thickness": 1.0,
                    "room_vertical_radius_multiplier": 1.0,
                    "horizontal_radius_multiplier": 1.0,
                    "vertical_radius_multiplier": 1.0,
                    "floor_level": -0.7
                }),
            ),
            (
                "minecraft:canyon",
                serde_json::json!({
                    "type": "minecraft:canyon",
                    "probability": 0.25,
                    "y": {
                        "type": "minecraft:uniform",
                        "min_inclusive": {"absolute": -20},
                        "max_inclusive": {"absolute": 44}
                    },
                    "vertical_rotation": 0.0,
                    "shape": {
                        "distance_factor": 1.0,
                        "thickness": 1.0,
                        "width_smoothness": 3,
                        "horizontal_radius_factor": 1.0,
                        "vertical_radius_default_factor": 1.0,
                        "vertical_radius_center_factor": 0.0,
                        "y_scale": 3.0
                    }
                }),
            ),
        ],
    );

    let biome_features = serde_json::json!([
        [],
        [],
        [],
        [],
        [],
        [],
        ["minecraft:ore_coal"],
        [],
        [],
        ["minecraft:bonus_chest"],
        ["minecraft:freeze_top_layer"]
    ]);
    let biome_carvers = serde_json::json!(["minecraft:cave", "minecraft:canyon"]);
    write_bundle(
        "biomes.json",
        &[
            (
                "minecraft:plains",
                serde_json::json!({
                    "temperature": 0.8,
                    "downfall": 0.4,
                    "has_precipitation": true,
                    "carvers": biome_carvers,
                    "features": biome_features
                }),
            ),
            (
                "minecraft:snowy_taiga",
                serde_json::json!({
                    "temperature": -0.5,
                    "downfall": 0.4,
                    "has_precipitation": true,
                    "carvers": biome_carvers,
                    "features": biome_features
                }),
            ),
            (
                "minecraft:eroded_badlands",
                serde_json::json!({
                    "temperature": 2.0,
                    "downfall": 0.0,
                    "has_precipitation": false,
                    "carvers": biome_carvers,
                    "features": biome_features
                }),
            ),
            (
                "minecraft:frozen_ocean",
                serde_json::json!({
                    "temperature": 0.0,
                    "downfall": 0.5,
                    "has_precipitation": true,
                    "temperature_modifier": "frozen",
                    "carvers": biome_carvers,
                    "features": biome_features
                }),
            ),
        ],
    );
    write_bundle("biome_tags.json", &[]);

    let motion_blocks = serde_json::json!({
        "values": [
            "minecraft:stone",
            "minecraft:deepslate",
            "minecraft:bedrock",
            "minecraft:dirt",
            "minecraft:grass_block",
            "minecraft:mycelium",
            "minecraft:podzol",
            "minecraft:sand",
            "minecraft:gravel",
            "minecraft:coal_ore",
            "minecraft:iron_ore",
            "minecraft:raw_iron_block",
            "minecraft:tuff",
            "minecraft:cobblestone",
            "minecraft:end_stone",
            "minecraft:obsidian",
            "minecraft:ice",
            "minecraft:packed_ice",
            "minecraft:snow_block",
            "minecraft:chest",
            "minecraft:terracotta",
            "minecraft:orange_terracotta",
            "minecraft:yellow_terracotta",
            "minecraft:brown_terracotta",
            "minecraft:red_terracotta",
            "minecraft:white_terracotta",
            "minecraft:light_gray_terracotta"
        ]
    });
    write_bundle(
        "block_tags.json",
        &[
            (
                "minecraft:blocks_motion_in_heightmap",
                motion_blocks.clone(),
            ),
            (
                "minecraft:blocks_motion_in_heightmap_no_leaves",
                motion_blocks,
            ),
            (
                "minecraft:uncarvable",
                serde_json::json!({"values": ["minecraft:bedrock"]}),
            ),
            (
                "minecraft:cannot_support_snow_layer",
                serde_json::json!({"values": ["minecraft:ice", "minecraft:packed_ice"]}),
            ),
        ],
    );
    write_bundle(
        "fluid_tags.json",
        &[
            (
                "minecraft:water",
                serde_json::json!({"values": ["minecraft:water"]}),
            ),
            (
                "minecraft:lava",
                serde_json::json!({"values": ["minecraft:lava"]}),
            ),
        ],
    );

    write_bundle(
        "features.json",
        &[
            (
                "minecraft:ore_coal",
                serde_json::json!({
                    "type": "minecraft:ore",
                    "size": 8,
                    "discard_chance_on_air_exposure": 0.0,
                    "targets": [{
                        "target": {
                            "predicate_type": "minecraft:block_match",
                            "block": "minecraft:stone"
                        },
                        "state": "minecraft:coal_ore"
                    }]
                }),
            ),
            (
                "minecraft:bonus_chest",
                serde_json::json!({
                    "type": "minecraft:bonus_chest",
                    "config": {}
                }),
            ),
            (
                "minecraft:freeze_top_layer",
                serde_json::json!({
                    "type": "minecraft:freeze_top_layer",
                    "config": {}
                }),
            ),
        ],
    );
    write_bundle(
        "placed_features.json",
        &[
            (
                "minecraft:ore_coal",
                serde_json::json!({
                    "feature": "minecraft:ore_coal",
                    "placement": [
                        {"type": "minecraft:count", "count": 6},
                        {"type": "minecraft:in_square"},
                        {
                            "type": "minecraft:height_range",
                            "height": {
                                "type": "minecraft:uniform",
                                "min_inclusive": {"absolute": -32},
                                "max_inclusive": {"absolute": 48}
                            }
                        },
                        {"type": "minecraft:biome"}
                    ]
                }),
            ),
            (
                "minecraft:bonus_chest",
                serde_json::json!({
                    "feature": "minecraft:bonus_chest",
                    "placement": [
                        {"type": "minecraft:in_square"},
                        {"type": "minecraft:heightmap", "heightmap": "MOTION_BLOCKING_NO_LEAVES"},
                        {"type": "minecraft:biome"}
                    ]
                }),
            ),
            (
                "minecraft:freeze_top_layer",
                serde_json::json!({
                    "feature": "minecraft:freeze_top_layer",
                    "placement": [{"type": "minecraft:biome"}]
                }),
            ),
        ],
    );

    // Terrain oscillates across sea_level (32) and sea_level + 17 (49), so
    // warm/cold lakes, hills, caves, canyons, aquifers, and snow/ice all fire.
    let terrain_density = serde_json::json!({
        "type": "minecraft:add",
        "left": {
            "type": "minecraft:gradient",
            "axis": "y",
            "from_coordinate": 16,
            "to_coordinate": 60,
            "from_value": 1.0,
            "to_value": -1.0
        },
        "right": {
            "type": "minecraft:mul",
            "left": 0.75,
            "right": {
                "type": "minecraft:noise",
                "noise": "minecraft:terrain",
                "xz_scale": 1.0,
                "y_scale": 0.5
            }
        }
    });
    let surface_level = serde_json::json!({
        "type": "minecraft:add",
        "left": 38.0,
        "right": {
            "type": "minecraft:mul",
            "left": 14.0,
            "right": {
                "type": "minecraft:noise",
                "noise": "minecraft:terrain",
                "xz_scale": 1.0,
                "y_scale": 0.0
            }
        }
    });
    write_bundle(
        "settings.json",
        &[(
            "minecraft:synthetic_overworld",
            serde_json::json!({
                "sea_level": 32,
                "default_block": "minecraft:stone",
                "default_fluid": "minecraft:water",
                "legacy_random_source": false,
                "noise": {"min_y": -32, "height": 96},
                "noise_router": {
                    "temperature": 0.0,
                    "vegetation": 0.0,
                    "continents": 0.0,
                    "erosion": 0.0,
                    "depth": 0.0,
                    "ridges": 0.0,
                    "chunk_surface_level": surface_level,
                    "final_density": terrain_density
                },
                "aquifers": {
                    "barrier": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:aquifer_barrier",
                        "xz_scale": 1.0,
                        "y_scale": 0.5
                    },
                    "fluid_level_floodedness": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:aquifer_fluid_level_floodedness",
                        "xz_scale": 1.0,
                        "y_scale": 0.67
                    },
                    "fluid_level_spread": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:aquifer_fluid_level_spread",
                        "xz_scale": 1.0,
                        "y_scale": 0.714
                    },
                    "lava": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:aquifer_lava",
                        "xz_scale": 1.0,
                        "y_scale": 1.0
                    },
                    "exclusion": 0.0,
                    "surface_level": surface_level
                },
                "material_rule": "minecraft:synthetic_surface"
            }),
        )],
    );
    write_bundle(
        "dimension_types.json",
        &[(
            "minecraft:overworld",
            serde_json::json!({"min_y": -32, "height": 96}),
        )],
    );
    // Scale = 2 gives 4-chunk-wide checkerboard tiles: interior centers are
    // uniform single-biome 3×3s while boundary centers span mixed biome bitsets.
    write_bundle(
        "world_presets.json",
        &[(
            "minecraft:normal",
            serde_json::json!({
                "dimensions": {
                    "minecraft:overworld": {
                        "type": "minecraft:overworld",
                        "generator": {
                            "type": "minecraft:noise",
                            "settings": "minecraft:synthetic_overworld",
                            "biome_source": {
                                "type": "minecraft:checkerboard",
                                "scale": 2,
                                "biomes": [
                                    "minecraft:plains",
                                    "minecraft:snowy_taiga",
                                    "minecraft:eroded_badlands",
                                    "minecraft:frozen_ocean"
                                ]
                            }
                        }
                    }
                }
            }),
        )],
    );

    let data = GeneratorData::load(dir, registry).unwrap();
    assert!(data.warnings().is_empty(), "{:?}", data.warnings());
    SyntheticReuseFixture {
        data,
        registry,
        _dir: guard,
    }
}

fn neighborhood_positions(center: ChunkPos) -> [ChunkPos; 9] {
    std::array::from_fn(|i| {
        ChunkPos::new(
            center.x.wrapping_add(i as i32 % 3 - 1),
            center.z.wrapping_add(i as i32 / 3 - 1),
        )
    })
}

pub(super) fn verify_worker_reuse_on_centers(
    generator: &OverworldGenerator,
    centers: &[ChunkPos],
    passes: &[&[usize]],
) -> (Vec<[ProtoChunk; 9]>, Vec<DecorateStats>) {
    // Baseline: a brand-new GeneratorWorker for every proto chunk and every
    // decorated 3×3 neighborhood. Snapshot each proto chunk before decoration
    // so we verify both proto and decorated equality without generating the
    // baseline twice.
    let mut fresh_proto: BTreeMap<(i32, i32), ProtoSnapshot> = BTreeMap::new();
    let mut fresh_decorated: Vec<[ProtoChunk; 9]> = Vec::with_capacity(centers.len());
    let mut fresh_stats: Vec<DecorateStats> = Vec::with_capacity(centers.len());
    for &center in centers {
        let positions = neighborhood_positions(center);
        let mut region =
            std::array::from_fn(|i| generator.worker().generate_proto(positions[i]).unwrap());
        for (pos, chunk) in positions.iter().zip(region.iter()) {
            fresh_proto.insert((pos.x, pos.z), ProtoSnapshot::of(chunk));
        }
        let stats = generator.worker().decorate(&mut region).unwrap();
        fresh_decorated.push(region);
        fresh_stats.push(stats);
    }

    // Candidate: ONE reused GeneratorWorker across multiple shuffled passes
    // of both proto generation and decoration.
    let mut reused = generator.worker();
    let all_positions: Vec<ChunkPos> = centers
        .iter()
        .flat_map(|&c| neighborhood_positions(c))
        .collect();

    for (pass_idx, &center_order) in passes.iter().enumerate() {
        assert_eq!(center_order.len(), centers.len());
        let mut proto_order: Vec<usize> = (0..all_positions.len()).collect();
        let proto_len = proto_order.len();
        let stride = if pass_idx.is_multiple_of(2) { 7 } else { 11 };
        let offset = (pass_idx * 5 + 3) % proto_len;
        proto_order.sort_by_key(|&i| (i * stride + offset) % proto_len);

        let mut reused_proto: BTreeMap<(i32, i32), ProtoChunk> = BTreeMap::new();
        for idx in proto_order {
            let pos = all_positions[idx];
            let chunk = reused.generate_proto(pos).unwrap();
            assert_proto_snapshot_equal(
                &fresh_proto[&(pos.x, pos.z)],
                &ProtoSnapshot::of(&chunk),
                &format!("pass {pass_idx} proto ({}, {})", pos.x, pos.z),
            );
            reused_proto.insert((pos.x, pos.z), chunk);
        }

        for &center_idx in center_order {
            let center = centers[center_idx];
            let positions = neighborhood_positions(center);
            let mut region = std::array::from_fn(|i| {
                reused_proto
                    .remove(&(positions[i].x, positions[i].z))
                    .unwrap()
            });
            let stats = reused.decorate(&mut region).unwrap();
            assert_eq!(
                stats, fresh_stats[center_idx],
                "pass {pass_idx} decorate stats center ({}, {})",
                center.x, center.z
            );
            for (slot, (want, got)) in fresh_decorated[center_idx]
                .iter()
                .zip(region.iter())
                .enumerate()
            {
                assert_proto_chunk_byte_equal(
                    want,
                    got,
                    &format!(
                        "pass {pass_idx} decorated center ({}, {}) slot {slot}",
                        center.x, center.z
                    ),
                );
            }
        }
        assert_eq!(reused.state.decor_standins.len(), 9);
    }
    // Verify release() drops cached surface-rule, uniform-biome, and
    // decoration scratch state cleanly and subsequent generation still
    // matches fresh workers byte-for-byte.
    assert!(reused.state.surface_rule.is_some());
    reused.release();
    assert!(reused.state.surface_rule.is_none());
    assert!(reused.state.uniform_biomes.cells.is_empty());
    assert!(reused.state.decor_standins.is_empty());
    if let Some(&center) = centers.last() {
        let chunk = reused.generate_proto(center).unwrap();
        assert_proto_snapshot_equal(
            &fresh_proto[&(center.x, center.z)],
            &ProtoSnapshot::of(&chunk),
            &format!("post-release proto ({}, {})", center.x, center.z),
        );
    }
    (fresh_decorated, fresh_stats)
}

#[test]
fn temp_dir_guard_retries_existing_paths_and_cleans_up_on_drop() {
    let outer = TempDirGuard::create("horizon-temp-guard-test");
    let outer_path = outer.path().to_path_buf();
    assert!(outer_path.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::symlink_metadata(&outer_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    let existing = outer.create_subdir("colliding");
    let sentinel = existing.join("keep.txt");
    fs::write(&sentinel, "sentinel").unwrap();

    let inner = TempDirGuard::create_with(outer.path(), |attempt| {
        if attempt == 0 {
            "colliding".to_owned()
        } else {
            format!("fresh-{attempt}")
        }
    });
    let inner_path = inner.path().to_path_buf();
    assert_eq!(inner_path, outer.path().join("fresh-1"));
    assert!(inner_path.is_dir());

    drop(inner);
    assert!(!inner_path.exists());
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "sentinel");

    drop(outer);
    assert!(!outer_path.exists());
}

#[test]
fn worker_reuse_matches_fresh_workers_for_proto_and_decorated_chunks() {
    let fixture = build_synthetic_reuse_data();
    let generator = fixture.overworld().unwrap();

    // 3 disjoint 3×3 neighborhoods (27 proto chunks, 3 decorated regions)
    // covering all 4 biomes: uniform plains (1, 1), uniform snowy_taiga
    // (5, 1), and a mixed eroded_badlands + frozen_ocean boundary (7, 5).
    let centers = [
        ChunkPos::new(1, 1),
        ChunkPos::new(5, 1),
        ChunkPos::new(7, 5),
    ];
    let order_a = [2, 0, 1];
    let order_b = [1, 2, 0];
    let (decorated, decorate_stats) =
        verify_worker_reuse_on_centers(&generator, &centers, &[&order_a, &order_b]);
    for stats in &decorate_stats {
        assert_eq!(
            stats.failed, 0,
            "unexpected failed features: {:?}",
            stats.skipped
        );
        assert_eq!(
            stats.unsupported, 0,
            "unexpected unsupported features: {:?}",
            stats.skipped
        );
    }

    // Verify the synthetic world actually exercised surface rules, ores,
    // freezing/snow, and block entities so the equality test is non-vacuous.
    let coal_ore = fixture
        .registry
        .default_state("minecraft:coal_ore")
        .unwrap();
    let grass = fixture
        .registry
        .default_state("minecraft:grass_block")
        .unwrap();
    let deepslate = fixture
        .registry
        .default_state("minecraft:deepslate")
        .unwrap();
    let bedrock = fixture.registry.default_state("minecraft:bedrock").unwrap();
    let ice = fixture.registry.default_state("minecraft:ice").unwrap();
    let snow = fixture.registry.default_state("minecraft:snow").unwrap();
    let terracotta = fixture
        .registry
        .default_state("minecraft:terracotta")
        .unwrap();

    let mut saw_block_entities = false;
    let mut saw_coal_ore = false;
    let mut saw_grass = false;
    let mut saw_deepslate = false;
    let mut saw_bedrock = false;
    let mut saw_freeze_or_snow = false;
    let mut saw_terracotta = false;
    for region in &decorated {
        for chunk in region {
            if !chunk.block_entities.is_empty() {
                saw_block_entities = true;
            }
            let ox = chunk.position().x * 16;
            let oz = chunk.position().z * 16;
            for y in -32..64 {
                for lx in 0..16 {
                    for lz in 0..16 {
                        let b = chunk.terrain.block(ox + lx, y, oz + lz);
                        if b == coal_ore {
                            saw_coal_ore = true;
                        } else if b == grass {
                            saw_grass = true;
                        } else if b == deepslate {
                            saw_deepslate = true;
                        } else if b == bedrock {
                            saw_bedrock = true;
                        } else if b == ice || b == snow {
                            saw_freeze_or_snow = true;
                        } else if b == terracotta {
                            saw_terracotta = true;
                        }
                    }
                }
            }
        }
    }
    assert!(saw_block_entities, "expected bonus_chest block entities");
    assert!(saw_coal_ore, "expected ore_coal feature blocks");
    assert!(saw_grass, "expected grass_block from surface rule");
    assert!(saw_deepslate, "expected deepslate from surface rule");
    assert!(saw_bedrock, "expected bedrock from surface rule");
    assert!(
        saw_freeze_or_snow,
        "expected ice or snow from freeze_top_layer"
    );
    assert!(
        saw_terracotta,
        "expected terracotta from eroded_badlands bandlands"
    );
}

/// Far columns of a cold biome have snow only if its features lay it in the real chunks.
#[test]
fn far_samples_snow_only_in_biomes_that_freeze_their_top_layer() {
    // How many of the snowy taiga's dry far columns have snow, and how many there are.
    let snow = |steps: serde_json::Value| {
        let mut fixture = build_synthetic_reuse_data();
        let (taiga, resources) = fixture.set_features("minecraft:snowy_taiga", steps);
        resources.placed.insert(
            "pack:frost".into(),
            r#"{"feature": {"type": "freeze_top_layer"}, "placement": []}"#.into(),
        );
        resources
            .feature_tags
            .insert("pack:cold".into(), r#"{"values": ["pack:frost"]}"#.into());
        let generator = fixture.overworld().unwrap();
        let mut worker = generator.worker();
        let mut samples: Vec<_> = worker
            .lod_grid(0, 0, 16, 32, true)
            .unwrap()
            .into_iter()
            .filter_map(|(sample, _)| sample)
            .collect();
        samples.extend((0..32).filter_map(|i| worker.surface_sample(i * 16, i * 16)));
        samples.retain(|sample| sample.biome == taiga && sample.water.is_none());
        assert!(!samples.is_empty(), "no dry snowy taiga in the sample");
        let snowy = samples.iter().filter(|sample| sample.snows).count();
        (snowy, samples.len())
    };
    let (snowy, dry) = snow(serde_json::json!([["minecraft:freeze_top_layer"]]));
    assert_eq!(snowy, dry);
    assert_eq!(snow(serde_json::json!(["#pack:cold"])), (dry, dry));
    assert_eq!(snow(serde_json::json!([["minecraft:ore_coal"]])), (0, dry));
}

/// A pack's `tags/worldgen/feature` file tags configured features. A placed feature of the same
/// id is not in the tag, and a biome step can't name it.
#[test]
fn a_packs_feature_tag_is_not_a_placed_feature_tag() {
    let mut fixture = build_synthetic_reuse_data();
    let (plains, resources) =
        fixture.set_features("minecraft:plains", serde_json::json!(["#pack:frosts"]));
    resources.features.insert(
        "pack:frost".into(),
        r#"{"type":"minecraft:freeze_top_layer"}"#.into(),
    );
    resources.placed.insert(
        "pack:frost".into(),
        r#"{"feature":"pack:frost","placement":[]}"#.into(),
    );
    for tag in ["pack:frosts", "minecraft:can_spawn_from_bone_meal"] {
        resources.feature_tag_layers.push((
            tag.into(),
            "file/pack".into(),
            r#"{"values":["pack:frost"]}"#.into(),
        ));
    }

    let live = fixture.live_features();
    let (feature, placed) = (
        "minecraft:worldgen/feature",
        "minecraft:worldgen/placed_feature",
    );
    for (registry, tagged) in [(feature, true), (placed, false)] {
        assert_eq!(live.registry_contains(registry, "pack:frost"), Some(true));
        for tag in ["pack:frosts", "minecraft:can_spawn_from_bone_meal"] {
            assert_eq!(
                live.registry_tag_contains(registry, "pack:frost", tag),
                Some(tagged),
                "{registry} {tag}"
            );
        }
    }
    assert_eq!(
        live.registry_tag_members(feature, "pack:frosts"),
        Some(&["pack:frost".to_owned()][..])
    );
    assert_eq!(live.registry_tag_members(placed, "pack:frosts"), None);
    assert!(live.bone_meal_features(plains).is_empty());
    drop(live);

    assert!(!fixture.data.freezes_top(plains));
    let error = fixture
        .overworld()
        .err()
        .expect("the biome step names no placed feature tag");
    assert!(
        error
            .to_string()
            .contains("unknown feature tag #pack:frosts"),
        "{error}"
    );
}

#[test]
fn pack_feature_tags_merge_into_bone_meal_and_configured_tags() {
    let mut fixture = build_synthetic_reuse_data();
    let (plains, resources) = fixture.set_features(
        "minecraft:plains",
        serde_json::json!([["pack:base_flower", "pack:extra_flower"]]),
    );
    let flower = r#"{"type":"minecraft:no_op"}"#;
    resources
        .features
        .insert("pack:base_flower".into(), flower.into());
    resources
        .features
        .insert("pack:extra_flower".into(), flower.into());
    resources.placed.insert(
        "pack:base_flower".into(),
        r#"{"feature":"pack:base_flower","placement":[]}"#.into(),
    );
    resources.placed.insert(
        "pack:extra_flower".into(),
        r#"{"feature":"pack:extra_flower","placement":[]}"#.into(),
    );
    resources.feature_tags.insert(
        "minecraft:can_spawn_from_bone_meal".into(),
        r#"{"values":["pack:base_flower"]}"#.into(),
    );
    resources.feature_tag_layers.push((
        "minecraft:can_spawn_from_bone_meal".into(),
        "file/meadow".into(),
        r#"{"replace":false,"values":["pack:extra_flower"]}"#.into(),
    ));

    let live = fixture.live_features();
    assert_eq!(
        live.bone_meal_features(plains),
        &["pack:base_flower", "pack:extra_flower"]
    );
    assert_eq!(
        live.registry_tag_contains(
            "minecraft:worldgen/feature",
            "pack:extra_flower",
            "minecraft:can_spawn_from_bone_meal",
        ),
        Some(true)
    );
    drop(live);

    // A higher pack with replace:true drops earlier entries.
    let data = Arc::get_mut(&mut fixture.data).unwrap();
    data.feature_resources
        .as_mut()
        .unwrap()
        .feature_tag_layers
        .push((
            "minecraft:can_spawn_from_bone_meal".into(),
            "file/override".into(),
            r#"{"replace":true,"values":["pack:extra_flower"]}"#.into(),
        ));
    let replaced = fixture.live_features();
    assert_eq!(replaced.bone_meal_features(plains), &["pack:extra_flower"]);
    drop(replaced);

    // A higher pack that filters the tag file hides the game's flowers, so only the flower of
    // its own file, which does not replace, remains.
    let tag = "minecraft:can_spawn_from_bone_meal";
    let filter = crate::pack_filter::PackFilter::from_meta(
        "file/filter",
        &serde_json::json!({"filter": {"block": [{
            "namespace": "^minecraft$",
            "path": "^tags/worldgen/feature/can_spawn_from_bone_meal\\.json$"
        }]}}),
    )
    .unwrap();
    let data = Arc::get_mut(&mut fixture.data).unwrap();
    let resources = data.feature_resources.as_mut().unwrap();
    let (prepared, layers) = (
        resources.feature_tags.clone(),
        resources.feature_tag_layers.clone(),
    );
    let mut packs = super::super::overrides::WorldgenOverrides::default();
    packs.hide_mod_terrain(&filter, "feature_tags", prepared.keys());
    packs.add_tag(
        "feature_tags",
        tag,
        "file/filter",
        r#"{"values":["pack:extra_flower"]}"#.into(),
    );
    resources.feature_tags = packs.apply("feature_tags", prepared.clone());
    resources.feature_tag_layers = packs
        .tags("feature_tags")
        .map(|(id, pack, json)| (id.to_owned(), pack.to_owned(), json.to_owned()))
        .collect();
    let filtered = fixture.live_features();
    assert_eq!(filtered.bone_meal_features(plains), &["pack:extra_flower"]);
    drop(filtered);
    let data = Arc::get_mut(&mut fixture.data).unwrap();
    let resources = data.feature_resources.as_mut().unwrap();
    (resources.feature_tags, resources.feature_tag_layers) = (prepared, layers);

    // A file the codec rejects changes no entries, but its tag exists, empty, for the tags
    // that name it.
    let layers = &mut resources.feature_tag_layers;
    for (tag, json) in [
        ("demo:bad", r#"{"values":[false]}"#),
        (
            "minecraft:can_spawn_from_bone_meal",
            r##"{"values":["#demo:bad"]}"##,
        ),
        (
            "minecraft:can_spawn_from_bone_meal",
            r#"{"replace":true,"values":[false]}"#,
        ),
    ] {
        layers.push((tag.into(), "file/rejected".into(), json.into()));
    }
    let rejected = fixture.live_features();
    assert_eq!(rejected.bone_meal_features(plains), &["pack:extra_flower"]);
}

#[test]
fn decoration_error_preserves_caller_chunks_and_standin_pool() {
    let fixture = build_synthetic_reuse_data();
    let generator = fixture.overworld().unwrap();

    // Populate the worker's recycled stand-in pool with 9 stand-ins from (1, 1).
    let mut worker = generator.worker();
    let positions_a = neighborhood_positions(ChunkPos::new(1, 1));
    let mut region_a = std::array::from_fn(|i| worker.generate_proto(positions_a[i]).unwrap());
    let _ = worker.decorate(&mut region_a).unwrap();
    assert_eq!(worker.state.decor_standins.len(), 9);

    // Build a second 3×3 neighborhood at (5, 1) and replace slot 0's terrain
    // with a terrain-stage chunk at the same position but mismatched height
    // (16 instead of 96). This passes the 3×3 position and stage checks and
    // trips the TerrainRegion::new InvalidChunks precondition check.
    let positions_b = neighborhood_positions(ChunkPos::new(5, 1));
    let mut bad_region = std::array::from_fn(|i| worker.generate_proto(positions_b[i]).unwrap());
    let min_y = bad_region[0].terrain.min_y();
    let mut mismatched = TerrainChunk::new(
        bad_region[0].position(),
        min_y,
        16,
        fixture.registry,
        fixture.data.block_states().clone(),
    )
    .unwrap();
    mismatched.set_generation_stage(PreLightChunkStage::Terrain);
    bad_region[0].terrain = mismatched;

    let before: Vec<ProtoSnapshot> = bad_region.iter().map(ProtoSnapshot::of).collect();
    let err = worker
        .decorate(&mut bad_region)
        .expect_err("mismatched chunk height must fail decoration");
    assert!(
        err.to_string().contains("InvalidChunks"),
        "unexpected error: {err}"
    );

    // Every caller chunk must remain byte-identical to its pre-call snapshot
    // (no recycled stand-ins from (1, 1) left in caller chunks).
    for (slot, (want, got)) in before.iter().zip(bad_region.iter()).enumerate() {
        assert_proto_snapshot_equal(
            want,
            &ProtoSnapshot::of(got),
            &format!("failed decorate slot {slot}"),
        );
    }
    assert_eq!(worker.state.decor_standins.len(), 9);

    // Subsequent decoration of a valid neighborhood on the same worker must
    // still match a fresh worker byte-for-byte.
    let mut fresh_region =
        std::array::from_fn(|i| generator.worker().generate_proto(positions_b[i]).unwrap());
    let fresh_stats = generator.worker().decorate(&mut fresh_region).unwrap();

    let mut reused_region = std::array::from_fn(|i| worker.generate_proto(positions_b[i]).unwrap());
    let reused_stats = worker.decorate(&mut reused_region).unwrap();
    assert_eq!(reused_stats, fresh_stats);
    for (slot, (want, got)) in fresh_region.iter().zip(reused_region.iter()).enumerate() {
        assert_proto_chunk_byte_equal(want, got, &format!("post-error slot {slot}"));
    }

    worker.release();
    assert!(worker.state.decor_standins.is_empty());
}

// Array order fixes the state IDs for both synthetic surface bundles.
const SURFACE_BLOCKS: [(&str, bool, bool); 20] = [
    ("minecraft:air", true, false),
    ("minecraft:void_air", true, false),
    ("minecraft:cave_air", true, false),
    ("minecraft:stone", false, false),
    ("minecraft:water", false, true),
    ("minecraft:lava", false, true),
    ("minecraft:grass_block", false, false),
    ("minecraft:mycelium", false, false),
    ("minecraft:dirt", false, false),
    ("minecraft:sand", false, false),
    ("minecraft:bedrock", false, false),
    ("minecraft:packed_ice", false, false),
    ("minecraft:snow_block", false, false),
    ("minecraft:terracotta", false, false),
    ("minecraft:orange_terracotta", false, false),
    ("minecraft:yellow_terracotta", false, false),
    ("minecraft:brown_terracotta", false, false),
    ("minecraft:red_terracotta", false, false),
    ("minecraft:white_terracotta", false, false),
    ("minecraft:light_gray_terracotta", false, false),
];

fn write_surface_blocks(dir: &TempDirGuard) -> &'static BlockRegistry {
    dir.create_subdir("blocks");

    let states_json: Vec<Value> = SURFACE_BLOCKS
        .iter()
        .map(|&(name, air, fluid)| {
            let state = if fluid {
                serde_json::json!({"id": name, "properties": {"level": "0"}})
            } else {
                serde_json::json!(name)
            };
            serde_json::json!([name, air, fluid, "x", state])
        })
        .collect();
    let defaults_json: serde_json::Map<String, Value> = SURFACE_BLOCKS
        .iter()
        .enumerate()
        .map(|(i, &(name, _, _))| (name.to_owned(), Value::from(i)))
        .collect();
    let facts_bytes = serde_json::to_vec(&serde_json::json!({
        "states": states_json,
        "defaults": defaults_json,
    }))
    .expect("serialize synthetic block facts");
    let (registry, _) =
        BlockRegistry::from_facts_json_bytes(&facts_bytes).expect("build block registry");
    let registry: &'static BlockRegistry = Box::leak(Box::new(registry));

    let flags: Vec<(bool, bool)> = SURFACE_BLOCKS
        .iter()
        .map(|&(_, air, fluid)| (air, fluid))
        .collect();
    dir.write_json("block_flags.json", &serde_json::json!(flags));

    let motion_blocks = serde_json::json!({
        "values": [
            "minecraft:stone",
            "minecraft:grass_block",
            "minecraft:dirt",
            "minecraft:sand",
            "minecraft:bedrock",
            "minecraft:water",
            "minecraft:lava"
        ]
    });
    dir.write_bundle(
        "block_tags.json",
        &[
            (
                "minecraft:blocks_motion_in_heightmap",
                motion_blocks.clone(),
            ),
            (
                "minecraft:blocks_motion_in_heightmap_no_leaves",
                motion_blocks,
            ),
            (
                "minecraft:uncarvable",
                serde_json::json!({"values": ["minecraft:bedrock"]}),
            ),
        ],
    );
    dir.write_bundle("biome_tags.json", &[]);
    dir.write_bundle("conditions.json", &[]);
    registry
}

#[test]
fn distant_surface_sample_does_not_alias_sliced_y_coordinates() {
    let dir = TempDirGuard::create("horizon-wg-surface-slice-y");
    let registry = write_surface_blocks(&dir);
    dir.write_bundle("carvers.json", &[]);

    // One shared cached Y-gradient read through Y=0 (temperature) and Y=4096 (depth).
    // Under a 12-bit packed Y cache key, both slices collide and resolve desert + sand
    // instead of plains + grass_block inside Pipeline::surface_sample.
    dir.write_bundle(
        "densities.json",
        &[(
            "test:shared_y_grad",
            serde_json::json!({
                "type": "minecraft:cache",
                "input": {
                    "type": "minecraft:gradient",
                    "axis": "y",
                    "from_coordinate": 0,
                    "to_coordinate": 4096,
                    "from_value": 0.0,
                    "to_value": 1.0
                }
            }),
        )],
    );

    let noise_names = [
        "minecraft:clay_bands_offset",
        "minecraft:surface",
        "minecraft:surface_secondary",
        "minecraft:badlands_surface",
        "minecraft:badlands_pillar",
        "minecraft:badlands_pillar_roof",
        "minecraft:iceberg_surface",
        "minecraft:iceberg_pillar",
        "minecraft:iceberg_pillar_roof",
    ];
    let noise_entries: Vec<(&str, Value)> = noise_names
        .iter()
        .map(|&name| (name, serde_json::json!({"base_octave": -4})))
        .collect();
    dir.write_bundle("noises.json", &noise_entries);

    dir.write_bundle(
        "biomes.json",
        &[
            (
                "minecraft:plains",
                serde_json::json!({
                    "temperature": 0.8,
                    "downfall": 0.4,
                    "has_precipitation": true,
                    "carvers": []
                }),
            ),
            (
                "minecraft:desert",
                serde_json::json!({
                    "temperature": 2.0,
                    "downfall": 0.0,
                    "has_precipitation": false,
                    "carvers": []
                }),
            ),
        ],
    );

    dir.write_bundle(
        "rules.json",
        &[(
            "test:surface",
            serde_json::json!({
                "type": "minecraft:sequence",
                "sequence": [
                    {
                        "type": "minecraft:condition",
                        "if_true": {
                            "type": "minecraft:stone_depth",
                            "offset": 0,
                            "add_surface_depth": false,
                            "secondary_depth_range": 0,
                            "surface_type": "floor"
                        },
                        "then_run": {
                            "type": "minecraft:sequence",
                            "sequence": [
                                {
                                    "type": "minecraft:condition",
                                    "if_true": {
                                        "type": "minecraft:biome",
                                        "biome_is": ["minecraft:desert"]
                                    },
                                    "then_run": {
                                        "type": "minecraft:block",
                                        "result_state": "minecraft:sand"
                                    }
                                },
                                {
                                    "type": "minecraft:block",
                                    "result_state": "minecraft:grass_block"
                                }
                            ]
                        }
                    }
                ]
            }),
        )],
    );

    dir.write_bundle(
        "settings.json",
        &[(
            "minecraft:overworld",
            serde_json::json!({
                "noise": {"min_y": 0, "height": 80},
                "sea_level": 24,
                "default_block": "minecraft:stone",
                "default_fluid": "minecraft:water",
                "legacy_random_source": false,
                "disable_mob_generation": true,
                "material_rule": "test:surface",
                "noise_router": {
                    "temperature": {
                        "type": "minecraft:slice",
                        "axis": "y",
                        "coordinate": 0,
                        "input": "test:shared_y_grad"
                    },
                    "vegetation": 0.25,
                    "continents": 0.25,
                    "erosion": 0.0,
                    "depth": {
                        "type": "minecraft:slice",
                        "axis": "y",
                        "coordinate": 4096,
                        "input": "test:shared_y_grad"
                    },
                    "ridges": 0.0,
                    "chunk_surface_level": 48.0,
                    "final_density": {
                        "type": "minecraft:gradient",
                        "axis": "y",
                        "from_coordinate": 0,
                        "to_coordinate": 80,
                        "from_value": 2.0,
                        "to_value": -1.2
                    }
                }
            }),
        )],
    );

    let point = |depth: f64| {
        serde_json::json!({
            "temperature": [0.0, 0.0],
            "humidity": [0.25, 0.25],
            "continentalness": [0.25, 0.25],
            "erosion": [0.0, 0.0],
            "depth": [depth, depth],
            "weirdness": [0.0, 0.0],
            "offset": 0.0
        })
    };
    dir.write_bundle(
        "world_presets.json",
        &[(
            "minecraft:normal",
            serde_json::json!({
                "dimensions": {
                    "minecraft:overworld": {
                        "type": "minecraft:overworld",
                        "generator": {
                            "type": "minecraft:noise",
                            "settings": "minecraft:overworld",
                            "biome_source": {
                                "type": "minecraft:multi_noise",
                                "biomes": [
                                    {"biome": "minecraft:plains", "parameters": point(1.0)},
                                    {"biome": "minecraft:desert", "parameters": point(0.0)}
                                ]
                            }
                        }
                    }
                }
            }),
        )],
    );

    let data = GeneratorData::load(dir.path(), registry).expect("load synthetic generator data");
    let plains_id = data.biome_id("minecraft:plains").expect("plains biome id");
    let grass_id = registry
        .default_state("minecraft:grass_block")
        .expect("grass_block state");
    let generator = OverworldGenerator::for_world(
        data,
        0x005E_ED19_537B_i64,
        "minecraft:normal",
        "minecraft:overworld",
        false,
    )
    .expect("build synthetic overworld generator");
    let mut worker = generator.worker();

    for (x, z) in [
        (12, -20),
        (-12, 20),
        (0, 0),
        ((1 << 26) + 12, -(1 << 26) - 20),
    ] {
        let sample = worker
            .surface_sample(x, z)
            .expect("distant surface sample at sliced-Y column");
        assert_eq!(
            sample.biome, plains_id,
            "surface_sample biome at ({x}, {z}) must distinguish Y=0 and Y=4096 slices"
        );
        assert_eq!(
            sample.state, grass_id,
            "surface_sample material rule at ({x}, {z}) must resolve plains grass_block"
        );
    }

    let sample = worker
        .surface_sample(12, -20)
        .expect("surface sample at (12, -20)");
    let chunk = worker
        .generate_proto(ChunkPos::new(0, -2))
        .expect("proto chunk at (0, -2)");
    assert_eq!(sample.biome, chunk.biome_id_at(12, sample.height - 1, -20));
    assert_eq!(sample.state, chunk.block(12, sample.height - 1, -20));

    // Point biome queries (`carver_context`) also remain uncached and distinguish Y=0 / Y=4096.
    let point_quarts = [
        [3, 0, -5],
        [3, 1024, -5],
        [1 << 24, -1024, -(1 << 24)],
        [0, 0, 0],
    ];
    let point_biomes = worker.noise_biomes(&point_quarts);
    assert_eq!(point_biomes.len(), point_quarts.len());
    for (quart, got) in point_quarts.into_iter().zip(point_biomes) {
        assert_eq!(got.as_deref(), Some("minecraft:plains"), "quart {quart:?}");
    }
}

#[test]
fn sharded_worldgen_caches_preserve_lookup_promotion_eviction_and_clear() {
    let same_shard_keys = |target_shard: usize, count: usize, y_offset: i32| -> Vec<(i32, i32)> {
        let mut keys = Vec::with_capacity(count);
        for x in 1.. {
            let key = (x, y_offset);
            if shard_of(key, CACHE_SHARDS) == target_shard {
                keys.push(key);
                if keys.len() == count {
                    break;
                }
            }
        }
        keys
    };
    let other_shard_key = |avoid_shard: usize| -> (i32, i32) {
        (1..)
            .map(|x| (x, -9999))
            .find(|&key| shard_of(key, CACHE_SHARDS) != avoid_shard)
            .unwrap()
    };

    // BiomeCache: hit in `now`, promote from `old` -> `now`, evict after two generations,
    // keep other shards intact, and drop everything on `clear`.
    let biome_cache = BiomeCache::new();
    let kept_key = (2, -3);
    let kept_shard = shard_of(kept_key, CACHE_SHARDS);
    let bystander_key = other_shard_key(kept_shard);
    let kept = Arc::new(BiomeChunk::new(ChunkPos::new(2, -3), -64, 64, BiomeId(7)).unwrap());
    let bystander = Arc::new(
        BiomeChunk::new(
            ChunkPos::new(bystander_key.0, bystander_key.1),
            -64,
            64,
            BiomeId(9),
        )
        .unwrap(),
    );
    biome_cache.insert(kept_key, kept.clone());
    biome_cache.insert(bystander_key, bystander.clone());
    assert!(Arc::ptr_eq(&biome_cache.get(&kept_key).unwrap(), &kept));

    let per_shard = (CACHE_LIMIT / CACHE_SHARDS).max(2);
    let half = per_shard / 2;
    let first_gen = same_shard_keys(kept_shard, half, 100);
    for &k in &first_gen {
        biome_cache.insert(k, kept.clone());
    }
    // `kept_key` rotated into `old` and must promote back to `now` on lookup.
    assert!(Arc::ptr_eq(&biome_cache.get(&kept_key).unwrap(), &kept));
    let (chunks, bytes) = biome_cache.census();
    assert!(chunks >= 2 && bytes > 0);
    // Two full generations of distinct keys in the same shard evict `kept_key`.
    let evict = same_shard_keys(kept_shard, per_shard, 200);
    for &k in &evict {
        biome_cache.insert(k, kept.clone());
    }
    assert!(biome_cache.get(&kept_key).is_none());
    assert!(Arc::ptr_eq(
        &biome_cache.get(&bystander_key).unwrap(),
        &bystander
    ));
    assert!(biome_cache.len() <= CACHE_LIMIT);
    biome_cache.clear();
    assert_eq!(biome_cache.len(), 0);
    assert_eq!(biome_cache.census().0, 0);

    // LatticeCache: hit, per-shard eviction without disturbing other shards, and `clear`.
    let lattice_cache = LatticeCache::new();
    let lat_key = (5, -9);
    let lat_shard = shard_of(lat_key, CACHE_SHARDS);
    let lat_bystander = other_shard_key(lat_shard);
    let sample = Arc::new(Vec::new());
    let sample_b = Arc::new(Vec::new());
    lattice_cache.insert(lat_key, sample.clone());
    lattice_cache.insert(lat_bystander, sample_b.clone());
    assert!(Arc::ptr_eq(&lattice_cache.get(&lat_key).unwrap(), &sample));
    let lat_cap = (LATTICE_CACHE_LIMIT / CACHE_SHARDS).max(1);
    for k in same_shard_keys(lat_shard, lat_cap, 300) {
        lattice_cache.insert(k, sample.clone());
    }
    assert!(lattice_cache.get(&lat_key).is_none());
    assert!(Arc::ptr_eq(
        &lattice_cache.get(&lat_bystander).unwrap(),
        &sample_b
    ));
    lattice_cache.clear();
    assert!(lattice_cache.get(&lat_bystander).is_none());

    // CarverCache: hit, per-shard eviction without disturbing other shards, and `clear`.
    let carver_cache = CarverCache::new();
    let carver_key = (1, 2);
    let carver_shard = shard_of(carver_key, CACHE_SHARDS);
    let carver_bystander = other_shard_key(carver_shard);
    let paths = Some(Arc::new(CarverPaths::default()));
    carver_cache.insert(carver_key, paths.clone());
    carver_cache.insert(carver_bystander, paths);
    assert!(matches!(carver_cache.get(&carver_key), Some(Some(_))));
    assert_eq!(carver_cache.len(), 2);
    let carver_cap = (CARVER_CACHE_LIMIT / CACHE_SHARDS).max(1);
    for k in same_shard_keys(carver_shard, carver_cap, 400) {
        carver_cache.insert(k, None);
    }
    assert!(carver_cache.get(&carver_key).is_none());
    assert!(matches!(carver_cache.get(&carver_bystander), Some(Some(_))));
    carver_cache.clear();
    assert_eq!(carver_cache.len(), 0);
}

#[test]
fn chunk_generation_is_independent_of_chunk_order_and_thread_count() {
    use std::sync::Barrier;

    #[derive(Debug, PartialEq, Eq)]
    struct ChunkSnapshot {
        blocks: Vec<u32>,
        biomes: Vec<u32>,
        heightmaps: Vec<(HeightmapType, Vec<i32>)>,
        own_starts: Vec<(String, [i32; 2], Vec<u8>)>,
        direct_starts: Vec<(String, [i32; 2], Vec<u8>)>,
        referenced_starts: Vec<(String, [i32; 2], [i32; 3], [i32; 3])>,
    }

    fn serialize_starts(
        starts: Vec<Arc<super::super::structure::start::StructureStart>>,
    ) -> Vec<(String, [i32; 2], Vec<u8>)> {
        starts
            .into_iter()
            .map(|start| {
                let tag = start.save().expect("synthetic structure start saves");
                let bytes =
                    horizon_core::nbt::write_network(&tag, horizon_core::nbt::Limits::default())
                        .expect("serialize structure start NBT");
                (start.name.clone(), [start.chunk.x, start.chunk.z], bytes)
            })
            .collect()
    }

    fn snapshot(worker: &mut GeneratorWorker, pos: ChunkPos) -> ChunkSnapshot {
        let mut chunk = worker
            .generate_proto(pos)
            .expect("synthetic proto chunk generates");
        // The `*_WG` maps are left unprimed after the terrain stage (vanilla
        // primes them on the first decoration read); prime them here, over
        // the terrain blocks, as that read would.
        for kind in HeightmapType::ALL {
            if chunk.terrain.heightmap(kind).is_none() {
                chunk.terrain.prime_heightmaps(&[kind]).unwrap();
            }
        }
        let direct_starts = serialize_starts(worker.structure_starts(pos));
        let min_y = chunk.terrain.min_y();
        let height = chunk.terrain.height();
        let sections = (height / 16) as usize;
        let mut blocks = Vec::with_capacity(sections * 4096);
        let mut section_blocks = [0u32; 4096];
        for section in 0..sections {
            let section_y = min_y + (section as i32) * 16;
            assert!(
                chunk.terrain.section_states(section_y, &mut section_blocks),
                "in-bounds section y={section_y}"
            );
            blocks.extend_from_slice(&section_blocks);
        }
        let mut biomes = Vec::with_capacity(sections * 64);
        for section in 0..sections {
            biomes.extend(
                chunk
                    .biomes()
                    .section(section)
                    .expect("in-bounds biome section")
                    .iter()
                    .map(|b| b.0),
            );
        }
        let heightmaps = HeightmapType::ALL
            .into_iter()
            .map(|kind| {
                let map = chunk
                    .terrain
                    .heightmap(kind)
                    .expect("primed proto heightmap");
                let mut values = Vec::with_capacity(256);
                for z in 0..16 {
                    for x in 0..16 {
                        values.push(map.first_available(x, z).expect("in-bounds heightmap"));
                    }
                }
                (kind, values)
            })
            .collect();
        let own_starts = serialize_starts(chunk.own_starts());
        let referenced_starts = chunk
            .structures()
            .into_iter()
            .map(|(name, start_chunk, min, max)| {
                (name.to_owned(), [start_chunk.x, start_chunk.z], min, max)
            })
            .collect();
        ChunkSnapshot {
            blocks,
            biomes,
            heightmaps,
            own_starts,
            direct_starts,
            referenced_starts,
        }
    }

    // Build a compact self-contained synthetic worldgen bundle exercising
    // multi-noise biomes, cached density functions, noise terrain, surface
    // rules, cave carving, and cross-chunk structure starts.
    let dir = TempDirGuard::create("horizon-wg-order-threads");
    let registry = write_surface_blocks(&dir);
    let state_count = registry.len();
    dir.write_bundle("densities.json", &[]);
    dir.write_bundle("template_pools.json", &[]);

    let rotate: Vec<[usize; 3]> = (0..state_count).map(|i| [i, i, i]).collect();
    let mirror: Vec<[usize; 2]> = (0..state_count).map(|i| [i, i]).collect();
    let full_block: Vec<bool> = SURFACE_BLOCKS
        .iter()
        .map(|&(_, air, fluid)| !air && !fluid)
        .collect();
    dir.write_json(
        "blocks/structure-blocks.json",
        &serde_json::json!({
            "rotate": rotate,
            "mirror": mirror,
            "full_block": full_block,
            "loot_containers": [],
            "block_entities": {},
        }),
    );

    let noise_names = [
        "minecraft:clay_bands_offset",
        "minecraft:surface",
        "minecraft:surface_secondary",
        "minecraft:badlands_surface",
        "minecraft:badlands_pillar",
        "minecraft:badlands_pillar_roof",
        "minecraft:iceberg_surface",
        "minecraft:iceberg_pillar",
        "minecraft:iceberg_pillar_roof",
        "minecraft:temperature",
        "minecraft:vegetation",
        "minecraft:continentalness",
        "minecraft:erosion",
        "minecraft:ridge",
        "minecraft:jagged",
    ];
    let noise_entries: Vec<(&str, Value)> = noise_names
        .iter()
        .map(|&name| (name, serde_json::json!({"base_octave": -4})))
        .collect();
    dir.write_bundle("noises.json", &noise_entries);

    dir.write_bundle(
        "carvers.json",
        &[(
            "minecraft:cave",
            serde_json::json!({
                "type": "minecraft:cave",
                "probability": 0.45,
                "count": {"type": "minecraft:uniform", "min_inclusive": 1, "max_inclusive": 2},
                "y": {
                    "type": "minecraft:uniform",
                    "min_inclusive": {"absolute": 8},
                    "max_inclusive": {"absolute": 44}
                },
                "thickness": {"type": "minecraft:uniform", "min_inclusive": 0.6, "max_exclusive": 1.4},
                "room_vertical_radius_multiplier": {"type": "minecraft:uniform", "min_inclusive": 0.5, "max_exclusive": 1.0},
                "horizontal_radius_multiplier": {"type": "minecraft:uniform", "min_inclusive": 0.6, "max_exclusive": 1.0},
                "vertical_radius_multiplier": {"type": "minecraft:uniform", "min_inclusive": 0.6, "max_exclusive": 1.0},
                "floor_level": {"type": "minecraft:uniform", "min_inclusive": -1.0, "max_exclusive": -0.5}
            }),
        )],
    );

    dir.write_bundle(
        "biomes.json",
        &[
            (
                "minecraft:plains",
                serde_json::json!({
                    "temperature": 0.8,
                    "downfall": 0.4,
                    "has_precipitation": true,
                    "carvers": ["minecraft:cave"]
                }),
            ),
            (
                "minecraft:desert",
                serde_json::json!({
                    "temperature": 2.0,
                    "downfall": 0.0,
                    "has_precipitation": false,
                    "carvers": ["minecraft:cave"]
                }),
            ),
            (
                "minecraft:swamp",
                serde_json::json!({
                    "temperature": 0.8,
                    "downfall": 0.9,
                    "has_precipitation": true,
                    "carvers": ["minecraft:cave"]
                }),
            ),
            (
                "minecraft:forest",
                serde_json::json!({
                    "temperature": 0.7,
                    "downfall": 0.8,
                    "has_precipitation": true,
                    "carvers": ["minecraft:cave"]
                }),
            ),
        ],
    );

    dir.write_bundle(
        "rules.json",
        &[(
            "test:surface",
            serde_json::json!({
                "type": "minecraft:sequence",
                "sequence": [
                    {
                        "type": "minecraft:condition",
                        "if_true": {
                            "type": "minecraft:stone_depth",
                            "offset": 0,
                            "add_surface_depth": false,
                            "secondary_depth_range": 0,
                            "surface_type": "floor"
                        },
                        "then_run": {
                            "type": "minecraft:sequence",
                            "sequence": [
                                {
                                    "type": "minecraft:condition",
                                    "if_true": {
                                        "type": "minecraft:biome",
                                        "biome_is": ["minecraft:desert"]
                                    },
                                    "then_run": {
                                        "type": "minecraft:block",
                                        "result_state": "minecraft:sand"
                                    }
                                },
                                {
                                    "type": "minecraft:block",
                                    "result_state": "minecraft:grass_block"
                                }
                            ]
                        }
                    },
                    {
                        "type": "minecraft:condition",
                        "if_true": {
                            "type": "minecraft:stone_depth",
                            "offset": 0,
                            "add_surface_depth": true,
                            "secondary_depth_range": 0,
                            "surface_type": "floor"
                        },
                        "then_run": {
                            "type": "minecraft:block",
                            "result_state": "minecraft:dirt"
                        }
                    }
                ]
            }),
        )],
    );

    dir.write_bundle(
        "settings.json",
        &[(
            "minecraft:overworld",
            serde_json::json!({
                "noise": {"min_y": 0, "height": 80},
                "sea_level": 24,
                "default_block": "minecraft:stone",
                "default_fluid": "minecraft:water",
                "legacy_random_source": false,
                "disable_mob_generation": true,
                "material_rule": "test:surface",
                "noise_router": {
                    "temperature": {
                        "type": "minecraft:cache",
                        "input": {
                            "type": "minecraft:add",
                            "left": {
                                "type": "minecraft:gradient",
                                "axis": "x",
                                "from_coordinate": -32,
                                "to_coordinate": 32,
                                "from_value": -1.0,
                                "to_value": 1.0
                            },
                            "right": {
                                "type": "minecraft:noise",
                                "noise": "minecraft:temperature",
                                "xz_scale": 1.0,
                                "y_scale": 0.0
                            }
                        }
                    },
                    "vegetation": {
                        "type": "minecraft:cache",
                        "input": {
                            "type": "minecraft:add",
                            "left": {
                                "type": "minecraft:gradient",
                                "axis": "z",
                                "from_coordinate": -32,
                                "to_coordinate": 32,
                                "from_value": -1.0,
                                "to_value": 1.0
                            },
                            "right": {
                                "type": "minecraft:noise",
                                "noise": "minecraft:vegetation",
                                "xz_scale": 1.0,
                                "y_scale": 0.0
                            }
                        }
                    },
                    "continents": {
                        "type": "minecraft:cache",
                        "input": {
                            "type": "minecraft:noise",
                            "noise": "minecraft:continentalness",
                            "xz_scale": 1.0,
                            "y_scale": 0.0
                        }
                    },
                    "erosion": {
                        "type": "minecraft:cache",
                        "input": {
                            "type": "minecraft:noise",
                            "noise": "minecraft:erosion",
                            "xz_scale": 1.0,
                            "y_scale": 0.0
                        }
                    },
                    "depth": {
                        "type": "minecraft:gradient",
                        "axis": "y",
                        "from_coordinate": 0,
                        "to_coordinate": 80,
                        "from_value": 1.0,
                        "to_value": -1.0
                    },
                    "ridges": {
                        "type": "minecraft:slice",
                        "axis": "y",
                        "coordinate": 4096,
                        "input": {
                            "type": "minecraft:cache",
                            "input": {
                                "type": "minecraft:noise",
                                "noise": "minecraft:ridge",
                                "xz_scale": 1.0,
                                "y_scale": 0.0
                            }
                        }
                    },
                    "chunk_surface_level": 48.0,
                    "final_density": {
                        "type": "minecraft:add",
                        "left": {
                            "type": "minecraft:interpolated",
                            "cell_size_xz": 4,
                            "cell_size_y": 8,
                            "input": {
                                "type": "minecraft:add",
                                "left": {
                                    "type": "minecraft:gradient",
                                    "axis": "y",
                                    "from_coordinate": 0,
                                    "to_coordinate": 80,
                                    "from_value": 2.0,
                                    "to_value": -1.2
                                },
                                "right": {
                                    "type": "minecraft:noise",
                                    "noise": "minecraft:jagged",
                                    "xz_scale": 0.5,
                                    "y_scale": 0.25
                                }
                            }
                        },
                        "right": {"type": "minecraft:beardifier"}
                    }
                }
            }),
        )],
    );

    let all_biomes = serde_json::json!([
        "minecraft:plains",
        "minecraft:desert",
        "minecraft:swamp",
        "minecraft:forest"
    ]);
    dir.write_bundle(
        "structures.json",
        &[
            (
                "minecraft:desert_pyramid",
                serde_json::json!({
                    "type": "minecraft:desert_pyramid",
                    "biomes": &all_biomes,
                    "step": "surface_structures",
                    "terrain_adaptation": "beard_thin"
                }),
            ),
            (
                "minecraft:swamp_hut",
                serde_json::json!({
                    "type": "minecraft:swamp_hut",
                    "biomes": &all_biomes,
                    "step": "surface_structures",
                    "terrain_adaptation": "none"
                }),
            ),
        ],
    );
    dir.write_bundle(
        "structure_sets.json",
        &[
            (
                "minecraft:desert_pyramids",
                serde_json::json!({
                    "structures": [{"structure": "minecraft:desert_pyramid", "weight": 1}],
                    "placement": {
                        "type": "minecraft:random_spread",
                        "salt": 14357617,
                        "spacing": 2,
                        "separation": 1
                    }
                }),
            ),
            (
                "minecraft:swamp_huts",
                serde_json::json!({
                    "structures": [{"structure": "minecraft:swamp_hut", "weight": 1}],
                    "placement": {
                        "type": "minecraft:random_spread",
                        "salt": 14357620,
                        "spacing": 2,
                        "separation": 1
                    }
                }),
            ),
        ],
    );

    let param = |t: [f64; 2], h: [f64; 2]| {
        serde_json::json!({
            "temperature": t,
            "humidity": h,
            "continentalness": [-1.0, 1.0],
            "erosion": [-1.0, 1.0],
            "depth": [-1.0, 1.0],
            "weirdness": [-1.0, 1.0],
            "offset": 0.0
        })
    };
    dir.write_bundle(
        "world_presets.json",
        &[(
            "minecraft:normal",
            serde_json::json!({
                "dimensions": {
                    "minecraft:overworld": {
                        "type": "minecraft:overworld",
                        "generator": {
                            "type": "minecraft:noise",
                            "settings": "minecraft:overworld",
                            "biome_source": {
                                "type": "minecraft:multi_noise",
                                "biomes": [
                                    {"biome": "minecraft:plains", "parameters": param([-1.0, 0.0], [-1.0, 0.0])},
                                    {"biome": "minecraft:desert", "parameters": param([0.0, 1.0], [-1.0, 0.0])},
                                    {"biome": "minecraft:swamp", "parameters": param([-1.0, 0.0], [0.0, 1.0])},
                                    {"biome": "minecraft:forest", "parameters": param([0.0, 1.0], [0.0, 1.0])}
                                ]
                            }
                        }
                    }
                }
            }),
        )],
    );

    let data = GeneratorData::load(dir.path(), registry).expect("load synthetic generator data");
    let seed = 0x005E_ED19_537A_i64;
    let new_generator = || {
        OverworldGenerator::for_world(
            data.clone(),
            seed,
            "minecraft:normal",
            "minecraft:overworld",
            true,
        )
        .expect("build synthetic overworld generator")
    };

    let mut order_a = Vec::with_capacity(16);
    for z in -2..2 {
        for x in -2..2 {
            order_a.push(ChunkPos::new(x, z));
        }
    }
    let mut order_b: Vec<ChunkPos> = order_a
        .iter()
        .copied()
        .rev()
        .filter(|pos| (pos.x + pos.z) & 1 != 0)
        .collect();
    order_b.extend(
        order_a
            .iter()
            .copied()
            .rev()
            .filter(|pos| (pos.x + pos.z) & 1 == 0),
    );
    assert_eq!(order_b.len(), order_a.len());
    assert_ne!(order_a, order_b);

    // Run 1: single worker in row-major order.
    let generator_a = new_generator();
    let mut worker_a = generator_a.worker();
    let mut results_a = BTreeMap::new();
    for &pos in &order_a {
        results_a.insert((pos.x, pos.z), snapshot(&mut worker_a, pos));
    }

    // Guard against vacuous passes: confirm biomes, surface blocks, and
    // structure starts/references are genuinely exercised across the grid.
    let mut seen_biomes = BTreeSet::new();
    let mut seen_blocks = BTreeSet::new();
    let mut total_own_starts = 0usize;
    let mut total_referenced_starts = 0usize;
    for snap in results_a.values() {
        assert_eq!(snap.own_starts, snap.direct_starts);
        seen_biomes.extend(snap.biomes.iter().copied());
        seen_blocks.extend(snap.blocks.iter().copied());
        total_own_starts += snap.own_starts.len();
        total_referenced_starts += snap.referenced_starts.len();
    }
    assert!(
        seen_biomes.len() >= 2,
        "expected multiple biomes across grid, got {seen_biomes:?}"
    );
    let grass_id = registry.default_state("minecraft:grass_block").unwrap().0;
    let sand_id = registry.default_state("minecraft:sand").unwrap().0;
    assert!(
        seen_blocks.contains(&grass_id) && seen_blocks.contains(&sand_id),
        "expected both grass_block and sand surface rules to trigger"
    );
    assert!(
        total_own_starts >= 4 && total_referenced_starts >= 4,
        "expected structure starts and references across grid, got own={total_own_starts} refs={total_referenced_starts}"
    );

    // Run 2: single worker in reversed checkerboard order on a fresh generator.
    let generator_b = new_generator();
    let mut worker_b = generator_b.worker();
    let mut results_b = BTreeMap::new();
    for &pos in &order_b {
        results_b.insert((pos.x, pos.z), snapshot(&mut worker_b, pos));
    }
    assert_eq!(
        results_b, results_a,
        "chunk output must be independent of chunk generation order"
    );

    // Run 3: 8 concurrent workers contending on a single fresh generator.
    let generator_c = new_generator();
    let barrier = Barrier::new(8);
    let results_c = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for tid in 0..8 {
            let generator = &generator_c;
            let barrier = &barrier;
            let results_c = &results_c;
            let order = &order_a;
            scope.spawn(move || {
                let mut worker = generator.worker();
                barrier.wait();
                let mut local = Vec::new();
                for pos in order.iter().copied().skip(tid).step_by(8) {
                    local.push(((pos.x, pos.z), snapshot(&mut worker, pos)));
                }
                let mut out = results_c.lock().unwrap();
                for (key, snap) in local {
                    out.insert(key, snap);
                }
            });
        }
    });
    assert_eq!(
        results_c.into_inner().unwrap(),
        results_a,
        "chunk output must be identical across 1 vs 8 concurrent workers"
    );
}
