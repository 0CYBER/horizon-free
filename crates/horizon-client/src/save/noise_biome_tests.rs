use super::backend_tests::{biomes, registry};
use super::*;

/// `SerializableChunkData`: each section's `noise_biomes` stand beside its `Y`, whatever the
/// level's range. Counted from elsewhere than the level's floor they drift with every save.
#[test]
fn noise_biomes_stay_at_their_height_through_saves() {
    let level = |min_y, height| LevelShape::new(min_y, height, height, true, false).unwrap();
    for shape in [
        LevelShape::OVERWORLD,
        LevelShape::NETHER,
        LevelShape::END,
        level(-32, 288),
        level(-128, 512),
        level(128, 256),
    ] {
        let name = |section: i32| format!("test:{section}");
        let sections = shape.min_section()..shape.min_section() + shape.section_count() as i32;
        let noise = sections
            .clone()
            .map(|y| PalettedContainer::new(BIOME_STRATEGY, biomes().saved_id(&name(y)).into()))
            .collect();
        let mut proto = SavedProto {
            column: Chunk::with_layout(0, 0, shape.column()),
            decorated: false,
            block_entities: Vec::new(),
            entities: Vec::new(),
            noise_biomes: Some(noise),
            retrogen: None,
            terrain_pending: false,
            item_registry: None,
        };
        for save in 1..=3 {
            let record = encode_proto(&proto, registry(), biomes(), None, shape);
            let Some(Tag::List(saved)) = record.tag.get("sections") else {
                panic!("sections");
            };
            let found: Vec<_> = saved
                .iter()
                .map(|section| {
                    let palette = section.get("noise_biomes").unwrap().get("palette");
                    (number(section.get("Y")).unwrap() as i32, palette.cloned())
                })
                .collect();
            let expected: Vec<_> = sections
                .clone()
                .map(|y| (y, Some(Tag::List(vec![string(&name(y))]))))
                .collect();
            assert_eq!(found, expected, "{shape:?}, save {save}");
            proto = decode_proto(&record, registry(), biomes(), None, shape).expect("resumable");
        }
    }
}
