//! Refuses to open a level whose build range would cut its saved chunks.
use super::*;
use std::time::SystemTime;

/// How many of the last saved chunks are read.
const CHUNKS: usize = 16;
/// How many of the last written region files those chunks are looked for in.
const REGIONS: usize = 4;

/// [`check`] for every level of `world`, for a world about to open: before anything in it changes.
pub fn check_saved_ranges(world: &Path, shapes: &crate::chunk::LevelShapes) -> Result<()> {
    if is_native_world(world) {
        return Ok(());
    }
    [
        "minecraft:overworld",
        "minecraft:the_nether",
        "minecraft:the_end",
    ]
    .into_iter()
    .chain(shapes.extra().iter().map(|level| level.id))
    .try_for_each(|level| check(&dimension_dir(world, level), level, shapes.get(level)))
}

/// Refuses the level in the dimension folder `root` when its last saved chunks hold blocks outside
/// `shape`: a chunk that is saved again loses them. Whatever gave the level another range, a mod, a
/// data pack or a Horizon version that reads their files in another way, its chunks tell. Native
/// storage refuses such records by itself.
pub(super) fn check(root: &Path, dimension: &str, shape: LevelShape) -> Result<()> {
    let Some((min, max)) = blocks_outside(root, shape) else {
        return Ok(());
    };
    Err(format!(
        "The level {dimension} is now {} to {} blocks high, but its saved chunks have blocks between \
         {min} and {max}: opening it would delete them. Put back the mod or data pack that gave the \
         level its height, or correct the \"min_y\" and \"height\" of its dimension type.",
        shape.min_y,
        shape.min_y + shape.height - 1,
    )
    .into())
}

/// The block range of the last saved chunks' sections that have blocks, when it leaves `shape`.
/// A file or record that can't be read is left to the level's own reads.
fn blocks_outside(root: &Path, shape: LevelShape) -> Option<(i32, i32)> {
    let mut files: Vec<(SystemTime, PathBuf)> = fs::read_dir(root.join("region"))
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            let mca = path.extension().is_some_and(|e| e == "mca");
            Some((mca.then(|| entry.metadata().ok()?.modified().ok())??, path))
        })
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    files.truncate(REGIONS);
    let mut regions: Vec<RegionFile> = files
        .iter()
        .filter_map(|(_, path)| RegionFile::open(path).ok())
        .collect();
    let mut chunks: Vec<_> = regions
        .iter()
        .enumerate()
        .flat_map(|(region, file)| file.chunks().map(move |(pos, time)| (time, region, pos)))
        .collect();
    chunks.sort_by_key(|(time, ..)| std::cmp::Reverse(*time));
    chunks.truncate(CHUNKS);
    let (mut low, mut high) = (i32::MAX, i32::MIN);
    for (_, region, pos) in chunks {
        let Some(root) = regions[region].read_nbt(pos).ok().flatten() else {
            continue;
        };
        let Some(Tag::List(sections)) = root.tag.get("sections") else {
            continue;
        };
        for section in sections.iter().filter(|section| has_blocks(section)) {
            if let Some(y) = number(section.get("Y")) {
                (low, high) = (low.min(y as i32), high.max(y as i32));
            }
        }
    }
    if low > high || (shape.has_section(low) && shape.has_section(high)) {
        return None;
    }
    Some((low * 16, high * 16 + 15))
}

/// Whether any block of the section is not air. A palette can list blocks that are gone, so the
/// blocks themselves are read.
fn has_blocks(section: &Tag) -> bool {
    let Some(states) = section.get("block_states") else {
        return false;
    };
    let Some(Tag::List(palette)) = states.get("palette") else {
        return false;
    };
    let is_block = |state: &Tag| {
        // 26.4 saves a state's block as `id`, earlier versions as `Name`.
        let name = text(
            state
                .get("id")
                .or_else(|| state.get("Name"))
                .or(Some(state)),
        );
        !name.is_some_and(|name| {
            matches!(
                name.strip_prefix("minecraft:").unwrap_or(&name),
                "air" | "cave_air" | "void_air"
            )
        })
    };
    let palette: Vec<u32> = palette.iter().map(|s| u32::from(is_block(s))).collect();
    if !palette.contains(&1) {
        return false;
    }
    let data = match states.get("data") {
        Some(Tag::LongArray(data)) => Some(data.iter().map(|&w| w as u64).collect::<Vec<_>>()),
        _ => None,
    };
    PalettedContainer::from_packed(block_strategy(), palette, data.as_deref())
        .is_ok_and(|blocks| blocks.has(|block| block == 1))
}

#[cfg(test)]
mod tests {
    use super::super::backend_tests::{biomes, registry};
    use super::*;
    use horizon_world::worldgen::overrides::{DIMENSIONS, WorldgenOverrides};

    /// A superflat Overworld saved from Y -64 up, whose data pack's stem names its type without a
    /// namespace: read as the Nether's, that type would cut the ground off at Y 0.
    #[test]
    fn a_level_does_not_open_with_a_range_that_cuts_its_saved_chunks() {
        let world = tempfile::tempdir().unwrap();
        let overworld = "minecraft:overworld";
        let open = |shape| SaveDir::for_world(world.path(), overworld, shape);
        let mut chunk = Chunk::empty(3, -2);
        for y in [-64, 20] {
            chunk.set(1, y, 2, 1);
        }
        open(LevelShape::OVERWORLD)
            .unwrap()
            .save(&[Arc::new(chunk)], registry(), biomes())
            .unwrap();

        let mut overrides = WorldgenOverrides::default();
        let stem = r#"{"type":"the_nether","generator":{"type":"minecraft:flat"}}"#;
        overrides.set(DIMENSIONS, overworld, stem.into());
        let range = overrides.level_height(overworld).unwrap();
        let shape = |min_y, height| LevelShape::new(min_y, height, height, true, false).unwrap();
        let refused = open(shape(range.min_y, range.height)).err().unwrap();
        assert!(
            refused.to_string().contains("blocks between -64 and 31"),
            "{refused}"
        );
        // The range it was saved with, a taller one, and a smaller one that holds every block.
        for (min_y, height) in [(-64, 384), (-128, 512), (-64, 128)] {
            assert!(open(shape(min_y, height)).is_ok(), "{min_y} {height}");
        }
        assert!(open(shape(-64, 80)).is_err());
    }

    /// A level whose last saved chunks hold no block, and one with no chunk, open with any range.
    #[test]
    fn a_level_without_saved_blocks_opens_with_any_range() {
        let world = tempfile::tempdir().unwrap();
        let nether = "minecraft:the_nether";
        let open = |shape| SaveDir::for_world(world.path(), nether, shape);
        fs::create_dir_all(dimension_dir(world.path(), nether).join("region")).unwrap();
        assert!(open(LevelShape::NETHER).is_ok());
        open(LevelShape::OVERWORLD)
            .unwrap()
            .save(&[Arc::new(Chunk::empty(3, -2))], registry(), biomes())
            .unwrap();
        assert!(open(LevelShape::NETHER).is_ok());
    }

    /// A section keeps a removed block in its palette until it is packed again.
    #[test]
    fn a_block_only_the_palette_names_is_no_block() {
        let section = |first: i64| {
            let state = |id: &str| Tag::compound([("id", string(id))]);
            let mut data = vec![0; 256];
            data[0] = first;
            Tag::compound([(
                "block_states",
                Tag::compound([
                    (
                        "palette",
                        Tag::List(vec![state("minecraft:air"), state("minecraft:stone")]),
                    ),
                    ("data", Tag::LongArray(data)),
                ]),
            )])
        };
        assert!(!has_blocks(&section(0)));
        assert!(has_blocks(&section(1)));
    }

    /// The check of a whole world, which runs before its owner's files change, names the level.
    #[test]
    fn a_world_is_refused_for_any_of_its_levels() {
        let world = tempfile::tempdir().unwrap();
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(1, 300, 2, 1);
        SaveDir::for_world(world.path(), "minecraft:the_end", LevelShape::OVERWORLD)
            .unwrap()
            .save(&[Arc::new(chunk)], registry(), biomes())
            .unwrap();
        let mut shapes = crate::chunk::LevelShapes::VANILLA;
        let refused = check_saved_ranges(world.path(), &shapes).unwrap_err();
        assert!(
            refused.to_string().contains("minecraft:the_end"),
            "{refused}"
        );
        shapes.end = LevelShape::OVERWORLD;
        assert!(check_saved_ranges(world.path(), &shapes).is_ok());
    }
}
