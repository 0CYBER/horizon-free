//! A saved chunk for a player's far ring, decoded straight from its record's bytes.
//!
//! A far ring sends thousands of chunks a second and drops each once it is encoded, so the tree of
//! tags `decode_with` reads was a fifth of a chunk's cost. Only an ordinary record is read here: a
//! full, lit chunk of this version. Any other is left to the tree reader.
use super::{
    chunk_decode::{biome_container, decode_after_sections, light_sections, record_status},
    *,
};
use horizon_core::nbt::{Cursor, Error};

/// The root entries read as tags. The sections are read here; the rest (structures, ticks,
/// heightmaps) is nothing a far reader uses.
const ROOT: [&str; 8] = [
    "DataVersion",
    "xPos",
    "zPos",
    "status",
    "Status",
    "retrogen",
    "isLightOn",
    "block_entities",
];

/// What a chunk is decoded with.
pub(super) struct FarDecoder<'a> {
    pub registry: &'a BlockRegistry,
    pub biomes: &'a Biomes,
    pub tables: Option<&'a SaveTables>,
    pub shape: LevelShape,
    pub limits: Limits,
}

/// A section's entries: payloads still in the file.
#[derive(Default)]
struct Saved<'a> {
    y: Option<i8>,
    blocks: Option<Palette<'a>>,
    biomes: Option<Palette<'a>>,
    sky: Option<&'a [u8]>,
    block: Option<&'a [u8]>,
    noise: bool,
}

/// A saved palette: its list's element type and elements, and its words.
struct Palette<'a> {
    id: u8,
    entries: Vec<&'a [u8]>,
    data: Option<Vec<u64>>,
}

impl FarDecoder<'_> {
    /// The chunk as `decode_with` and `load_light` read it, but for the entries not in [`ROOT`].
    /// `None` for a record the tree reader is to read.
    pub fn decode(&self, bytes: &[u8]) -> std::result::Result<Option<Chunk>, Error> {
        let Some(mut file) = Cursor::file(bytes, self.limits)? else {
            return Ok(None);
        };
        let (mut root, mut sections) = (Compound::new(), None);
        while let Some((key, id)) = file.next_key()? {
            if key.is("sections") {
                if id != 9 || sections.is_some() {
                    return Ok(None);
                }
                let Some(read) = self.sections(&mut file)? else {
                    return Ok(None);
                };
                sections = Some(read);
            } else if let Some(&name) = ROOT.iter().find(|name| key.is(name)) {
                root.insert(name.into(), file.tag(id, 1)?);
            } else {
                file.skip(id, 1)?;
            }
        }
        let root = NamedTag {
            name: Default::default(),
            tag: Tag::Compound(root),
        };
        let tag = &root.tag;
        let (Some(sections), Some(&Tag::Int(x)), Some(&Tag::Int(z))) =
            (sections, tag.get("xPos"), tag.get("zPos"))
        else {
            return Ok(None);
        };
        if tag.get("DataVersion") != Some(&Tag::Int(WORLD_DATA_VERSION))
            || tag.get("isLightOn") != Some(&Tag::Byte(1))
            || tag.get("retrogen").is_some()
            || record_status(tag).as_deref() != Some("minecraft:full")
        {
            return Ok(None);
        }
        let mut chunk = Chunk::with_layout(x, z, self.shape.column());
        let mut layers = vec![(None, None); chunk.sections.len()];
        let mut seen = vec![false; chunk.sections.len()];
        for saved in sections {
            // Sections past the column hold only light.
            let Some(y) = saved.y else { return Ok(None) };
            let Some(si) = chunk.section_index(i32::from(y) * 16) else {
                continue;
            };
            if std::mem::replace(&mut seen[si], true) {
                return Ok(None);
            }
            layers[si] = (saved.sky, saved.block);
            let target = Arc::make_mut(&mut chunk.sections[si]);
            if let Some(blocks) = saved.blocks {
                let Some(blocks) = self.blocks(blocks)? else {
                    return Ok(None);
                };
                target.blocks = blocks;
            }
            if let Some(biomes) = saved.biomes {
                let Some(biomes) = self.biomes(biomes) else {
                    return Ok(None);
                };
                target.biomes = biomes;
            }
        }
        let items = self.tables.and_then(SaveTables::saved_item_registry);
        decode_after_sections(&root, &mut chunk, self.registry, self.tables, items);
        light_sections(layers, &mut chunk, self.shape.sky_light);
        Ok(Some(chunk))
    }

    fn sections<'a>(
        &self,
        file: &mut Cursor<'a>,
    ) -> std::result::Result<Option<Vec<Saved<'a>>>, Error> {
        let (id, len) = file.list(1)?;
        if id != 10 && len > 0 {
            return Ok(None);
        }
        let mut sections = Vec::with_capacity(len.min(64));
        for _ in 0..len {
            file.compound(2)?;
            let mut saved = Saved::default();
            while let Some((key, id)) = file.next_key()? {
                if key.is("Y") && id == 1 {
                    saved.y = Some(file.bytes(id, 3)?[0] as i8);
                } else if (key.is("SkyLight") || key.is("BlockLight")) && id == 7 {
                    // After the array's length; `load_light` takes whole layers alone.
                    let layer = Some(&file.bytes(id, 3)?[4..]).filter(|l| l.len() == 2048);
                    match key.is("SkyLight") {
                        true => saved.sky = layer,
                        false => saved.block = layer,
                    }
                } else if (key.is("block_states") || key.is("biomes")) && id == 10 {
                    let Some(palette) = palette(file)? else {
                        return Ok(None);
                    };
                    match key.is("biomes") {
                        true => saved.biomes = Some(palette),
                        false => saved.blocks = Some(palette),
                    }
                } else if ["Y", "SkyLight", "BlockLight", "block_states", "biomes"]
                    .iter()
                    .any(|name| key.is(name))
                {
                    return Ok(None);
                } else {
                    saved.noise |= key.is("noise_biomes");
                    file.skip(id, 3)?;
                }
            }
            // The tree reader takes a section's noise biomes when it has no others.
            if saved.noise && saved.biomes.is_none() {
                return Ok(None);
            }
            sections.push(saved);
        }
        Ok(Some(sections))
    }

    fn blocks(&self, saved: Palette<'_>) -> std::result::Result<Option<PalettedContainer>, Error> {
        let Some(air) = self.registry.default_state("minecraft:air") else {
            return Ok(None);
        };
        let mut palette = Vec::with_capacity(saved.entries.len());
        for entry in saved.entries {
            let state = self
                .registry
                .saved_state_id_from(entry, saved.id, self.limits)?;
            palette.push(state.unwrap_or(air).0);
        }
        Ok(PalettedContainer::from_packed_owned(block_strategy(), palette, saved.data).ok())
    }

    fn biomes(&self, saved: Palette<'_>) -> Option<PalettedContainer> {
        if saved.id != 8 {
            return None;
        }
        let name = |entry: &&[u8]| {
            // After the string's length. Java's modified UTF-8 differs only past ASCII.
            let name = std::str::from_utf8(&entry[2..])
                .ok()
                .filter(|n| n.is_ascii())?;
            Some(u32::from(self.biomes.saved_id(name)))
        };
        let palette = saved.entries.iter().map(name).collect::<Option<_>>()?;
        biome_container(palette, saved.data, true)
    }
}

/// A `block_states` or `biomes` compound; `None` for one not laid out as every save's.
fn palette<'a>(file: &mut Cursor<'a>) -> std::result::Result<Option<Palette<'a>>, Error> {
    file.compound(3)?;
    let (mut list, mut data) = (None, None);
    while let Some((key, id)) = file.next_key()? {
        if key.is("palette") && id == 9 && list.is_none() {
            let (id, len) = file.list(4)?;
            let mut entries = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                entries.push(file.bytes(id, 5)?);
            }
            list = Some((id, entries));
        } else if key.is("data") && id == 12 {
            let (words, _) = file.bytes(id, 4)?[4..].as_chunks::<8>();
            data = Some(words.iter().map(|&w| u64::from_be_bytes(w)).collect());
        } else {
            return Ok(None);
        }
    }
    Ok(list.map(|(id, entries)| Palette { id, entries, data }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column with long and short palettes, per-block biomes, both kinds of light and a chest,
    /// read from its bytes and from its tags.
    #[test]
    fn a_chunk_reads_the_same_from_its_bytes_as_from_its_tags() {
        let Some((assets, biomes)) = super::super::tests::chunk_assets() else {
            return;
        };
        let registry = &assets.registry;
        let tables = SaveTables::new(&assets);
        let chest = registry.default_state("minecraft:chest").unwrap().0;
        let stone = registry.default_state("minecraft:stone").unwrap().0;
        let forest = biomes.id("minecraft:forest");
        let mut chunk = Chunk::empty(-3, 9);
        for i in 0..4096 {
            let (x, y, z) = (i & 15, i >> 8, i >> 4 & 15);
            // More states than a list palette holds, then a handful, some with properties.
            chunk.set(x, y, z, (i % 300) as u32);
            chunk.set(x, 16 + y, z, [stone, chest, chest + 1][(i % 3) as usize]);
            if i % 5 == 0 {
                chunk.set_biome_block(x, 32 + y, z, forest);
            }
        }
        let pos = (-3 * 16 + 1, 16, 9 * 16);
        chunk
            .block_entities
            .push((pos, crate::containers::BlockEntity::Chest(vec![None; 27])));
        chunk.lit = true;
        let mut light = Box::new([0x30; 4096]);
        light[7] = 0x3e;
        Arc::make_mut(&mut chunk.sections[4]).light = crate::chunk::Light::full(&light);
        light[9] = 0x5e;
        Arc::make_mut(&mut chunk.sections[5]).light = crate::chunk::Light::full(&light);

        let root = encode(&chunk, registry, &biomes);
        let decoder = FarDecoder {
            registry,
            biomes: &biomes,
            tables: Some(&tables),
            shape: LevelShape::OVERWORLD,
            limits: Limits::default(),
        };
        let read = |root: &NamedTag| {
            let bytes = nbt::write_named(root, Limits::default()).unwrap();
            decoder.decode(&bytes).unwrap()
        };
        let mut tree = decode(&root, registry, &biomes).unwrap();
        load_light(&root.tag, &mut tree, true);
        // The second read finds the palettes' states by their bytes.
        for far in [read(&root), read(&root)].map(Option::unwrap) {
            assert!(far.lit && far.light_loaded);
            for y in tree.min_y()..tree.min_y() + 16 * tree.sections.len() as i32 {
                for (x, z) in (0..256).map(|i| (i & 15, i >> 4)) {
                    let at = |c: &Chunk| (c.block(x, y, z), c.biome(x, y, z), c.light(x, y, z));
                    assert_eq!(at(&far), at(&tree), "{x} {y} {z}");
                }
            }
            assert_eq!(far.block(1, 3, 2).0, (3 << 8 | 2 << 4 | 1) % 300);
            assert_eq!(far.light(7, 0, 0), 0x3e);
            assert_eq!(far.block_entities.len(), 1);
            assert_eq!(far.block_entities[0].0, pos);
            assert_eq!(
                far.saved.unwrap().block_entity_order,
                tree.saved.as_ref().unwrap().block_entity_order
            );
        }

        // What the tree reader upgrades, bakes or turns away is left to it.
        let with = |key: &str, value: Tag| {
            let mut root = root.clone();
            let Tag::Compound(map) = &mut root.tag else {
                unreachable!()
            };
            map.insert(key.into(), value);
            root
        };
        for other in [
            with("DataVersion", Tag::Int(WORLD_DATA_VERSION - 1)),
            with("isLightOn", Tag::Byte(0)),
            with("status", Tag::String("minecraft:noise_biomes".into())),
            with("retrogen", Tag::Compound(Compound::new())),
            with("sections", Tag::Int(0)),
        ] {
            assert!(read(&other).is_none());
        }
    }
}
