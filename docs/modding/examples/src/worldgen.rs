//! Load-resolved worldgen values, shared by native and generated worker interfaces.

pub mod terrain {
    // ANCHOR: terrain
    use mod_api::{
        BlockKey, ChunkAccess, ChunkGenerator, DimensionSettings, Hooks, Registrar,
        RegistrationContext, serde_json,
    };
    use std::sync::Arc;

    struct Floor {
        stone: BlockKey,
        offset: i32,
    }
    impl ChunkGenerator for Floor {
        fn for_settings(&self, settings: &str) -> Option<Result<Arc<dyn ChunkGenerator>, String>> {
            let object: serde_json::Value = match serde_json::from_str(settings) {
                Ok(object) => object,
                Err(error) => return Some(Err(error.to_string())),
            };
            let offset = object.get("offset")?;
            Some(match offset.as_i64() {
                Some(n @ 0..=15) => Ok(Arc::new(Floor {
                    stone: self.stone,
                    offset: n as i32,
                })),
                _ => Err("offset must be an integer from 0 to 15".into()),
            })
        }

        fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
            let stone = chunk.state(self.stone);
            let [x, z] = [chunk.pos().x * 16, chunk.pos().z * 16];
            let y = chunk.min_y() + self.offset;
            for dx in 0..16 {
                for dz in 0..16 {
                    chunk.set_block([x + dx, y, z + dz], stone);
                }
            }
        }
    }
    #[derive(Default)]
    pub struct TerrainMod;
    #[mod_api::horizon_mod]
    impl Hooks for TerrainMod {
        fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
            let stone = registrar.block_key("minecraft:stone");
            registrar.register_chunk_generator("floor", Floor { stone, offset: 0 });
            registrar.register_dimension(
                "floor",
                DimensionSettings {
                    generator: "mymod:floor".into(),
                    ..Default::default()
                },
            );
        }
    }
    // ANCHOR_END: terrain
}

pub mod biome_source {
    // ANCHOR: biome_source
    use mod_api::{BiomeSource, DimensionSettings, Hooks, Registrar, RegistrationContext};

    /// A random biome in each 5x5 square of quart cells (20 blocks wide).
    struct Chaos;
    impl BiomeSource for Chaos {
        fn possible_biomes(&self) -> Vec<String> {
            vec![
                "minecraft:desert".into(),
                "minecraft:jungle".into(),
                "minecraft:snowy_plains".into(),
            ]
        }
        fn noise_biome(&self, [x, _, z]: [i32; 3], seed: i64) -> u16 {
            let cell = (i64::from(x.div_euclid(5)) << 32) ^ i64::from(z.div_euclid(5)) ^ seed;
            (cell.wrapping_mul(6364136223846793005) >> 48) as u16
        }
    }
    #[derive(Default)]
    pub struct ChaosMod;
    #[mod_api::horizon_mod]
    impl Hooks for ChaosMod {
        fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
            registrar.register_biome_source("chaos", Chaos);
            registrar.register_dimension(
                "chaos",
                DimensionSettings {
                    mod_biome_source: Some("mymod:chaos".into()),
                    ..Default::default()
                },
            );
        }
    }
    // ANCHOR_END: biome_source
}

pub mod density_function {
    // ANCHOR: density_function
    use mod_api::{
        DensityFunction, DensityFunctionType, Hooks, Registrar, RegistrationContext, serde_json,
    };
    use std::sync::Arc;

    /// `{"type": "mymod:plates", "size": 512}`: square plates `size` blocks wide, each raised
    /// (1) or sunk (-1) by the seed.
    struct Plates;
    impl DensityFunctionType for Plates {
        fn decode(&self, json: &str) -> Result<Arc<dyn DensityFunction>, String> {
            let object: serde_json::Value =
                serde_json::from_str(json).map_err(|e| e.to_string())?;
            match object["size"].as_i64() {
                Some(size @ 1..=65536) => Ok(Arc::new(Plate { size: size as i32 })),
                _ => Err("size must be 1 to 65536 blocks".into()),
            }
        }
    }
    struct Plate {
        size: i32,
    }
    impl DensityFunction for Plate {
        fn range(&self) -> [f32; 2] {
            [-1.0, 1.0]
        }
        fn varies_with_y(&self) -> bool {
            false
        }
        fn sample(&self, [x, _, z]: [i32; 3], seed: i64) -> f32 {
            let cell = (i64::from(x.div_euclid(self.size)) << 32)
                ^ i64::from(z.div_euclid(self.size))
                ^ seed;
            if cell.wrapping_mul(6364136223846793005) < 0 {
                -1.0
            } else {
                1.0
            }
        }
    }
    #[derive(Default)]
    pub struct PlatesMod;
    #[mod_api::horizon_mod]
    impl Hooks for PlatesMod {
        fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
            registrar.register_density_function_type("plates", Plates);
        }
    }
    // ANCHOR_END: density_function
}

pub mod structures {
    // ANCHOR: structure
    use mod_api::{
        BlockKey, BlockMetadata, BlockState, BoundingBox, Compound, FoundStructure,
        GenerationContext, Hooks, PieceContext, Registrar, RegistrationContext, StateConstraint,
        StructureError, StructurePiece, StructureType, Tag,
    };
    use std::sync::Arc;

    const MATERIAL: &str = "minecraft:oak_log";
    struct Tower {
        material: BlockKey,
    }
    #[derive(Debug)]
    struct Pillar {
        min: [i32; 3],
        max: [i32; 3],
        state: BlockState,
        axis: String,
    }

    impl StructureType for Tower {
        fn find_generation_point(
            &self,
            context: &mut dyn GenerationContext,
        ) -> Option<FoundStructure> {
            let state = BlockState::of(
                context.metadata(),
                self.material,
                &[StateConstraint::new("axis", "y")],
            )
            .ok()?;
            let min = [
                context.chunk().x * 16,
                context.sea_level(),
                context.chunk().z * 16,
            ];
            Some(FoundStructure {
                position: min,
                pieces: vec![Arc::new(Pillar {
                    min,
                    max: [min[0], min[1] + 4, min[2]],
                    state,
                    axis: "y".into(),
                })],
            })
        }
        fn load_piece(
            &self,
            metadata: &dyn BlockMetadata,
            tag: &Compound,
        ) -> Result<Arc<dyn StructurePiece>, StructureError> {
            let block = saved_text(tag, "block")?;
            if metadata
                .name(self.material)
                .map_err(|error| StructureError(format!("saved material: {error:?}")))?
                != block
            {
                return Err(StructureError(
                    "saved block does not match this pillar's material".into(),
                ));
            }
            let axis = saved_text(tag, "axis")?;
            let state = BlockState::of(
                metadata,
                self.material,
                &[StateConstraint::new("axis", &axis)],
            )
            .map_err(|error| StructureError(format!("saved block properties: {error:?}")))?;
            Ok(Arc::new(Pillar {
                min: saved_position(tag, "min")?,
                max: saved_position(tag, "max")?,
                state,
                axis,
            }))
        }
    }
    impl StructurePiece for Pillar {
        fn bounding_box(&self) -> BoundingBox {
            BoundingBox::new(self.min, self.max)
        }
        fn post_process(&self, context: &mut dyn PieceContext) -> Result<(), StructureError> {
            for y in self.min[1]..=self.max[1] {
                context.set_block([self.min[0], y, self.min[2]], self.state);
            }
            Ok(())
        }
        fn add_additional_save_data(&self, tag: &mut Compound) {
            tag.insert("min".into(), Tag::IntArray(self.min.to_vec()));
            tag.insert("max".into(), Tag::IntArray(self.max.to_vec()));
            tag.insert("block".into(), Tag::String(MATERIAL.into()));
            tag.insert("axis".into(), Tag::String(self.axis.as_str().into()));
        }
    }
    fn saved_text(tag: &Compound, key: &str) -> Result<String, StructureError> {
        match tag.get(&key.into()) {
            Some(Tag::String(value)) => value
                .to_string()
                .map_err(|error| StructureError(error.to_string())),
            _ => Err(StructureError(format!("missing or invalid saved {key}"))),
        }
    }
    fn saved_position(tag: &Compound, key: &str) -> Result<[i32; 3], StructureError> {
        match tag.get(&key.into()) {
            Some(Tag::IntArray(values)) if values.len() == 3 => {
                Ok([values[0], values[1], values[2]])
            }
            _ => Err(StructureError(format!("missing or invalid saved {key}"))),
        }
    }
    #[derive(Default)]
    pub struct StructureMod;
    #[mod_api::horizon_mod]
    impl Hooks for StructureMod {
        fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
            let material = registrar.block_key(MATERIAL);
            registrar.register_structure_type("tower", Tower { material });
        }
    }
    // ANCHOR_END: structure
}
