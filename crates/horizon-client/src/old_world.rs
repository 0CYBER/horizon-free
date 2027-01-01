//! The chunks an older version saved, as `Blender.of` reads them: which saved
//! chunks are old (`IOWorker.isOldChunkAround`), their `blending_data`, border
//! columns (`BlendingData.calculateData`) and the biomes they keep.
use crate::{
    biome::Biomes,
    chunk::Chunk,
    save::{SaveDir, SavedNoiseBiomes},
};
use horizon_core::position::ChunkPos;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};
use {
    horizon_core::nbt::Tag,
    horizon_world::{
        chunk_status::ChunkStatus,
        registry::BlockStateId,
        worldgen::{
            biome::BiomeId,
            biome_chunk::BiomeChunk,
            blending::{BlendingData, Direction8, OldChunk, OldWorld, Sides},
            generator::GeneratorData,
        },
    },
};

/// The generator's noise biomes of an old chunk still to be upgraded, by section
/// (`OldWorld::upgrading_biomes`).
type Upgrading = Vec<[Option<BiomeId>; 64]>;

/// A level's saved chunks that an older version generated.
pub struct SavedOldWorld {
    save: Arc<SaveDir>,
    assets: Arc<crate::assets::Assets>,
    biomes: Arc<Biomes>,
    data: Arc<GeneratorData>,
    /// The old chunks of each region file (`SaveDir::old_chunk_bits`).
    regions: Mutex<HashMap<(i32, i32), Arc<OnceLock<[u64; 16]>>>>,
    /// Each old chunk's blending data, its border columns calculated.
    blending: Mutex<HashMap<(i32, i32), Option<Arc<BlendingData>>>>,
    kept_biomes: Mutex<HashMap<(i32, i32), Arc<BiomeChunk<BiomeId>>>>,
    /// What `old_biomes` read of a chunk that has yet to choose its biomes, for the
    /// `upgrading_biomes` that follows it.
    upgrading: Mutex<HashMap<(i32, i32), Option<Upgrading>>>,
}
impl SavedOldWorld {
    pub fn new(
        save: Arc<SaveDir>,
        assets: Arc<crate::assets::Assets>,
        biomes: Arc<Biomes>,
        data: Arc<GeneratorData>,
    ) -> Self {
        Self {
            save,
            assets,
            biomes,
            data,
            regions: Default::default(),
            blending: Default::default(),
            kept_biomes: Default::default(),
            upgrading: Default::default(),
        }
    }
    /// One scan per region: the workers that ask while it runs wait for it
    /// (outside the map's lock) instead of each decoding the region's chunks.
    fn region_bits(&self, rx: i32, rz: i32) -> Arc<OnceLock<[u64; 16]>> {
        let cell = self
            .regions
            .lock()
            .unwrap()
            .entry((rx, rz))
            .or_default()
            .clone();
        cell.get_or_init(|| {
            self.save.share_old_scan(rx, rz, cell.clone());
            self.save.old_chunk_bits(rx, rz)
        });
        cell
    }
    fn is_old(&self, x: i32, z: i32) -> bool {
        let bits = self.region_bits(x >> 5, z >> 5);
        let bits = bits.get().expect("scanned");
        let index = ((x & 31) + (z & 31) * 32) as usize;
        bits[index / 64] & (1 << (index % 64)) != 0
    }
    /// The saved chunk, decoded, if it is old: complete, or with `proto`, one still to be
    /// upgraded, such as a chunk from before 1.18, which the datafixer leaves `empty` with its
    /// blocks under a `retrogen`. Vanilla blends beside, and limits carving around, either.
    fn old_chunk(&self, x: i32, z: i32, proto: bool) -> Option<Chunk> {
        if !self.is_old(x, z) {
            return None;
        }
        self.save
            .tables
            .get_or_init(|| Arc::new(crate::save::SaveTables::new(&self.assets)));
        let registry = &self.assets.registry;
        self.save.load(x, z, registry, &self.biomes).or_else(|| {
            let load = || self.save.load_proto(x, z, registry, &self.biomes);
            proto.then(load).flatten().map(|proto| proto.column)
        })
    }
    fn client_to_generator_biome(&self, id: u16) -> BiomeId {
        let name = &self.biomes.get(id).name;
        self.data.biome_id(name).unwrap_or(BiomeId(0))
    }
    /// The data `blending` already calculated for an old chunk, from the cache
    /// alone: it never calculates (the save writes what the generation made).
    pub fn calculated(&self, x: i32, z: i32) -> Option<Arc<BlendingData>> {
        self.blending
            .lock()
            .unwrap()
            .get(&(x, z))
            .cloned()
            .flatten()
    }
    /// The noise biomes a chunk's record carries, and the status it is at.
    fn saved_noise(&self, x: i32, z: i32) -> Option<SavedNoiseBiomes> {
        self.save
            .saved_noise_biomes(x, z, &self.assets.registry, &self.biomes)
    }
    fn noise_chunk(
        &self,
        x: i32,
        z: i32,
        saved: &SavedNoiseBiomes,
    ) -> Option<Arc<BiomeChunk<BiomeId>>> {
        let (min, height) = (saved.shape.min_y, saved.shape.height);
        let mut noise = BiomeChunk::new(ChunkPos::new(x, z), min, height, BiomeId(0)).ok()?;
        noise
            .fill(min, min + height - 1, |[qx, qy, qz]| {
                let section = &saved.sections[(qy - (min >> 2)) as usize / 4];
                let at = (qy & 3) << 4 | (qz & 3) << 2 | (qx & 3);
                let id = section.get(at as usize) as u16;
                Ok::<_, ()>(self.client_to_generator_biome(id))
            })
            .ok()?;
        Some(Arc::new(noise))
    }
    /// `OldWorld::upgrading_biomes`, of a record already read.
    fn upgrading_sections(&self, x: i32, z: i32, saved: &SavedNoiseBiomes) -> Option<Upgrading> {
        (self.is_old(x, z) && saved.upgrading && saved.status < ChunkStatus::NoiseBiomes).then(
            || {
                let known = |id: u32| self.data.biome_id(&self.biomes.get(id as u16).name);
                saved
                    .sections
                    .iter()
                    .map(|section| std::array::from_fn(|i| known(section.get(i))))
                    .collect()
            },
        )
    }
    /// The packed `blending_data` of a saved chunk.
    fn packed(&self, x: i32, z: i32) -> Option<BlendingData> {
        let root = self.save.raw_chunk(x, z)?;
        let tag = root.tag.get("blending_data")?;
        let int = |key: &str| match tag.get(key) {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        };
        let heights = match tag.get("heights") {
            Some(Tag::List(list)) => Some(
                list.iter()
                    .map(|v| match v {
                        Tag::Float(bits) => f32::from_bits(*bits),
                        Tag::Double(bits) => f64::from_bits(*bits) as f32,
                        _ => f32::MAX,
                    })
                    .collect::<Vec<f32>>(),
            ),
            _ => None,
        };
        BlendingData::unpack(int("min_section")?, int("max_section")?, heights.as_deref())
    }
}
struct View<'a> {
    noise: Option<Arc<BiomeChunk<BiomeId>>>,
    chunk: &'a Chunk,
    data: &'a GeneratorData,
    old: &'a SavedOldWorld,
}
impl OldChunk for View<'_> {
    fn has_surface_heightmap(&self) -> bool {
        // A saved full chunk keeps the four final heightmaps only.
        false
    }
    fn surface_height(&self, _: i32, _: i32) -> i32 {
        unreachable!("a saved chunk has no worldgen heightmap")
    }
    fn is_surface_block(&self, x: i32, y: i32, z: i32) -> bool {
        self.data
            .is_old_chunk_surface(BlockStateId(self.chunk.get(x, y, z)))
    }
    fn is_ground(&self, x: i32, y: i32, z: i32) -> bool {
        self.data
            .is_old_chunk_ground(BlockStateId(self.chunk.get(x, y, z)))
    }
    fn column_biome(&self, x: i32, qy: i32, z: i32) -> BiomeId {
        if let Some(noise) = &self.noise {
            return *noise.noise_biome([x >> 2, qy, z >> 2]);
        }
        // Vanilla asks the chunk for `x + 2`, which it takes within itself.
        let id = self.chunk.biome((x + 2) & 15, qy * 4 + 2, (z + 2) & 15);
        self.old.client_to_generator_biome(id)
    }
}
impl OldWorld for SavedOldWorld {
    fn is_old_chunk_around(&self, center: ChunkPos, range: i32) -> bool {
        for rx in (center.x - range) >> 5..=(center.x + range) >> 5 {
            for rz in (center.z - range) >> 5..=(center.z + range) >> 5 {
                let bits = self.region_bits(rx, rz);
                let bits = bits.get().expect("scanned");
                if bits.iter().all(|word| *word == 0) {
                    continue;
                }
                for x in (center.x - range).max(rx << 5)..=(center.x + range).min((rx << 5) + 31) {
                    for z in
                        (center.z - range).max(rz << 5)..=(center.z + range).min((rz << 5) + 31)
                    {
                        let index = ((x & 31) + (z & 31) * 32) as usize;
                        if bits[index / 64] & (1 << (index % 64)) != 0 {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
    fn is_old_chunk(&self, x: i32, z: i32) -> bool {
        self.save.is_old_chunk(x, z)
    }
    fn prefetch_old_chunks(&self, chunks: &mut [ChunkPos]) {
        self.save.prefetch_old_chunks(chunks);
    }
    fn may_have_saved_start(&self, x: i32, z: i32, names: &[String]) -> bool {
        self.save.may_have_saved_start(x, z, names)
    }
    fn saved_starts(&self, x: i32, z: i32) -> Vec<horizon_world::worldgen::blending::SavedStart> {
        self.save
            .raw_chunk(x, z)
            .map(|root| starts_of(&root.tag))
            .unwrap_or_default()
    }
    fn blending(&self, x: i32, z: i32) -> Option<Arc<BlendingData>> {
        if !self.is_old(x, z) {
            return None;
        }
        if let Some(found) = self.blending.lock().unwrap().get(&(x, z)) {
            return found.clone();
        }
        let made = (|| {
            let packed = self.packed(x, z)?;
            let chunk = self.old_chunk(x, z, true)?;
            let mut sides = Sides::default();
            for side in Direction8::ALL {
                let (dx, dz) = side.step();
                if !self.is_old(x + dx, z + dz) {
                    sides.insert(side);
                }
            }
            let view = View {
                // `getBiomeColumn` takes a proto chunk's noise biomes
                // whatever its status.
                noise: self
                    .saved_noise(x, z)
                    .and_then(|saved| self.noise_chunk(x, z, &saved)),
                chunk: &chunk,
                data: &self.data,
                old: self,
            };
            Some(Arc::new(packed.calculated(&view, sides)))
        })();
        self.blending.lock().unwrap().insert((x, z), made.clone());
        made
    }
    fn old_biomes(&self, x: i32, z: i32) -> Option<Arc<BiomeChunk<BiomeId>>> {
        // An old world's edge also has chunks generated part of the way, which
        // are not old but keep their noise biomes. They lie within structure
        // starts' reach of the old chunks.
        if !self.is_old_chunk_around(ChunkPos::new(x, z), 8) {
            return None;
        }
        if let Some(found) = self.kept_biomes.lock().unwrap().get(&(x, z)) {
            return Some(found.clone());
        }
        let saved = self.saved_noise(x, z);
        if let Some(saved) = &saved
            && saved.status < ChunkStatus::NoiseBiomes
        {
            // It runs the biome step again (`upgrading_biomes`), and is no full chunk to load.
            let sections = self.upgrading_sections(x, z, saved);
            let mut cache = self.upgrading.lock().unwrap();
            if cache.len() > 256 {
                cache.clear();
            }
            cache.insert((x, z), sections);
            return None;
        }
        // Once its noise biomes are made they are never sampled again.
        let kept = saved.and_then(|saved| self.noise_chunk(x, z, &saved));
        let made = kept.or_else(|| {
            let chunk = self.old_chunk(x, z, false)?;
            // As `noise_chunk`'s: the generator reads both kinds side by side.
            let (min, height) = (self.save.shape.min_y, self.save.shape.height);
            let mut biomes = BiomeChunk::new(ChunkPos::new(x, z), min, height, BiomeId(0)).ok()?;
            biomes
                .fill(min, min + height - 1, |[qx, qy, qz]| {
                    Ok::<_, ()>(self.client_to_generator_biome(chunk.biome(qx * 4, qy * 4, qz * 4)))
                })
                .ok()?;
            Some(Arc::new(biomes))
        })?;
        // A chunk still to be upgraded has none yet, but will once it is saved: not kept.
        let mut cache = self.kept_biomes.lock().unwrap();
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert((x, z), made.clone());
        Some(made)
    }
    fn upgrading_biomes(&self, x: i32, z: i32) -> Option<Upgrading> {
        if !self.is_old(x, z) {
            return None;
        }
        // Taken, not kept: the chunk has other biomes once its upgrade is saved.
        let read = self.upgrading.lock().unwrap().remove(&(x, z));
        read.unwrap_or_else(|| self.upgrading_sections(x, z, &self.saved_noise(x, z)?))
    }
}

/// The `structures.starts` of a saved chunk: each valid start's name and the
/// union of its pieces' `BB`.
fn starts_of(chunk: &Tag) -> Vec<horizon_world::worldgen::blending::SavedStart> {
    let Some(Tag::Compound(starts)) = chunk.get("structures").and_then(|s| s.get("starts")) else {
        return Vec::new();
    };
    starts
        .iter()
        .filter(|(_, start)| {
            !matches!(start.get("id"), Some(Tag::String(id)) if id.to_string_lossy() == "INVALID")
        })
        .map(|(name, start)| {
            let mut bounds: Option<[i32; 6]> = None;
            if let Some(Tag::List(children)) = start.get("Children") {
                for child in children {
                    if let Some(Tag::IntArray(bb)) = child.get("BB")
                        && let [a, b, c, d, e, f] = bb[..]
                    {
                        bounds = Some(match bounds {
                            None => [a, b, c, d, e, f],
                            Some([x0, y0, z0, x1, y1, z1]) => [
                                x0.min(a),
                                y0.min(b),
                                z0.min(c),
                                x1.max(d),
                                y1.max(e),
                                z1.max(f),
                            ],
                        });
                    }
                }
            }
            let pieces = match start.get("Children") {
                Some(Tag::List(children)) => children.clone(),
                _ => Vec::new(),
            };
            horizon_world::worldgen::blending::SavedStart {
                name: name.to_string_lossy(),
                bounds,
                pieces,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_starts_are_the_valid_ones_with_their_pieces_union() {
        let piece = |bb: [i32; 6]| Tag::compound([("BB", Tag::IntArray(bb.to_vec()))]);
        let chunk = Tag::compound([(
            "structures",
            Tag::compound([(
                "starts",
                Tag::compound([
                    (
                        "minecraft:village_plains",
                        Tag::compound([
                            ("id", Tag::String("minecraft:village_plains".into())),
                            (
                                "Children",
                                Tag::List(vec![
                                    piece([0, 60, 0, 10, 70, 8]),
                                    piece([-4, 62, 3, 6, 72, 20]),
                                ]),
                            ),
                        ]),
                    ),
                    (
                        "minecraft:mineshaft",
                        Tag::compound([("id", Tag::String("INVALID".into()))]),
                    ),
                ]),
            )]),
        )]);
        let starts = starts_of(&chunk);
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0].name, "minecraft:village_plains");
        assert_eq!(starts[0].bounds, Some([-4, 60, 0, 10, 72, 20]));
        assert_eq!(starts[0].pieces.len(), 2, "the Children come with it");
        assert!(starts_of(&Tag::compound([("DataVersion", Tag::Int(1))])).is_empty());
    }

    /// An old chunk at `(0, 0)` and, at `(1, 0)` and `(20, 0)`, chunks that
    /// only got as far as their noise biomes.
    #[test]
    #[ignore = "daily"]
    fn part_generated_chunks_and_blending_columns_read_what_vanilla_reads() {
        use horizon_core::nbt::{Limits, NamedTag};
        use horizon_world::compression::Compression;
        use horizon_world::region::{ChunkRecord, RegionFile};
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources"),
        );
        let assets = Arc::new(crate::assets::Assets::load(&root).unwrap());
        let resources = horizon_assets::resource_source::ResourceRoot::directory(root.clone());
        let biomes = Arc::new(Biomes::load(&resources).unwrap());
        let data = GeneratorData::load(&root.join("worldgen"), &assets.registry).unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("region")).unwrap();
        let mut region =
            RegionFile::open_writable(folder.path().join("region/r.0.0.mca"), true).unwrap();
        let string = |s: &str| Tag::String(s.into());
        let desert_section = || {
            Tag::compound([(
                "noise_biomes",
                Tag::compound([("palette", Tag::List(vec![string("minecraft:desert")]))]),
            )])
        };
        for (x, old) in [(0, true), (1, false), (20, false)] {
            let mut section = desert_section();
            let Tag::Compound(fields) = &mut section else {
                unreachable!()
            };
            fields.insert("Y".into(), Tag::Byte(0));
            let mut tag = Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
                ("xPos", Tag::Int(x)),
                ("zPos", Tag::Int(0)),
                ("yPos", Tag::Int(-4)),
                ("status", string("minecraft:noise_biomes")),
                ("sections", Tag::List(vec![section])),
            ]);
            if let (true, Tag::Compound(fields)) = (old, &mut tag) {
                fields.insert("blending_data".into(), Tag::Compound(Default::default()));
            }
            let record = NamedTag {
                name: "".into(),
                tag,
            };
            let record =
                ChunkRecord::from_nbt(&record, Compression::Zlib, 0, Limits::saved()).unwrap();
            region.write(ChunkPos::new(x, 0), &record).unwrap();
        }
        drop(region);
        let save = Arc::new(SaveDir::new(
            folder.path().into(),
            crate::chunk::LevelShape::OVERWORLD,
        ));
        let old = SavedOldWorld::new(save, assets.clone(), biomes.clone(), data);
        let desert = old.data.biome_id("minecraft:desert").unwrap();
        let kept = old.old_biomes(1, 0).expect("kept beside an old chunk");
        assert_eq!(*kept.noise_biome([4, 0, 0]), desert);
        assert!(old.old_biomes(20, 0).is_none(), "no old chunk near it");

        // `BlendingData.getBiomeColumn` asks a finished chunk for x + 2 and
        // z + 2 within itself: column (15, 0) is read at (1, 2).
        let mut chunk = Chunk::empty(0, 0);
        let savanna = biomes.id("minecraft:savanna");
        chunk.set_biome_block(1, 2, 2, savanna);
        let view = View {
            noise: None,
            chunk: &chunk,
            data: &old.data,
            old: &old,
        };
        assert_eq!(
            view.column_biome(15, 0, 0),
            old.data.biome_id("minecraft:savanna").unwrap()
        );

        // A finished old chunk and a half-generated one, in a data pack's build range.
        let shape = crate::chunk::LevelShape::new(-32, 288, 288, true, false).unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("region")).unwrap();
        let mut region =
            RegionFile::open_writable(folder.path().join("region/r.0.0.mca"), true).unwrap();
        let mut chunk = Chunk::with_layout(0, 0, shape.column());
        for y in 0..16 {
            for (x, z) in (0..16).flat_map(|x| (0..16).map(move |z| (x, z))) {
                chunk.set_biome_block(x, y, z, savanna);
            }
        }
        let mut full = crate::save::encode_with(&chunk, &assets.registry, &biomes, None, shape);
        let mut half = desert_section();
        let Tag::Compound(fields) = &mut half else {
            unreachable!()
        };
        fields.insert("Y".into(), Tag::Byte(0));
        let half = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
                ("xPos", Tag::Int(1)),
                ("zPos", Tag::Int(0)),
                ("yPos", Tag::Int(-2)),
                ("status", string("minecraft:noise_biomes")),
                ("sections", Tag::List(vec![half])),
            ]),
        };
        let Tag::Compound(fields) = &mut full.tag else {
            unreachable!()
        };
        fields.insert("blending_data".into(), Tag::Compound(Default::default()));
        for (x, record) in [(0, &full), (1, &half)] {
            let record =
                ChunkRecord::from_nbt(record, Compression::Zlib, 0, Limits::saved()).unwrap();
            region.write(ChunkPos::new(x, 0), &record).unwrap();
        }
        drop(region);
        let save = Arc::new(SaveDir::new(folder.path().into(), shape));
        let data = GeneratorData::load(&root.join("worldgen"), &assets.registry).unwrap();
        let old = SavedOldWorld::new(save, assets, biomes, data);
        for (x, biome) in [(0, "minecraft:savanna"), (1, "minecraft:desert")] {
            let kept = old.old_biomes(x, 0).expect("kept");
            let sections = (0..).map_while(|i| kept.section(i)).count();
            assert_eq!((kept.quart_range().0, sections), (-8, 18), "chunk {x}");
            let biome = old.data.biome_id(biome).unwrap();
            assert_eq!(*kept.noise_biome([x * 4, 0, 0]), biome);
            assert_ne!(*kept.noise_biome([x * 4, 4, 0]), biome, "the section above");
        }
    }
}
