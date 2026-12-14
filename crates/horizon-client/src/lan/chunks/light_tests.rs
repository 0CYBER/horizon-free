use super::*;
use crate::chunk::{MIN_Y, SECTIONS};
use horizon_protocol::packets::play;

/// A neighbour still a proto chunk counts for the light layers as it
/// will once loaded (#4294: vanilla counts a neighbour at
/// INITIALIZE_LIGHT).
#[test]
fn a_proto_neighbour_counts_for_the_light_layers() {
    let encoder = super::tests::encoder();
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    for x in -1..=1 {
        for z in -1..=1 {
            let mut chunk = Chunk::empty(x, z);
            chunk.set(0, MIN_Y, 0, 1);
            world.chunks.insert((x, z), Arc::new(chunk));
        }
    }
    // The neighbour east has a block ten sections up.
    let mut tall = Chunk::empty(1, 0);
    tall.set(0, MIN_Y, 0, 1);
    tall.set(0, MIN_Y + 16 * 10, 0, 1);
    world.chunks.insert((1, 0), Arc::new(tall));
    let centre = world.chunks[&(0, 0)].clone();
    let loaded = encoder.body_in(&centre, &world);
    world.chunks.remove(&(1, 0));
    assert_ne!(encoder.body_in(&centre, &world), loaded);
    let mut sections = SectionMask::EMPTY;
    sections.insert(0);
    sections.insert(10);
    let proto = |x, z| ((x, z) == (1, 0)).then_some(sections);
    assert_eq!(encoder.body_with(&centre, &world, &proto), loaded);
}

/// A chunk saved with omitted empty light layers sends the same initial light
/// masks and layers as one saved in full, across normal, proto-neighbour,
/// far-column, and no-skylight paths.
#[test]
fn sparse_and_full_saved_light_send_identical_initial_masks_and_layers() {
    let decode_light = |bytes: &[u8]| {
        let mut r = horizon_protocol::buf::Reader::new(bytes);
        let id = r.varint().unwrap();
        let Ok(play::Clientbound::LevelChunkWithLight(packet)) =
            play::Clientbound::decode(id, r.rest())
        else {
            panic!("not a LevelChunkWithLight packet");
        };
        packet.light
    };
    let bits = |mask: &[u8], count: usize| -> Vec<usize> {
        (0..count)
            .filter(|&b| horizon_protocol::buf::bit(mask, b))
            .collect()
    };
    let section_tag = |y: i8, entries: Vec<(&str, Tag)>| {
        let mut all = vec![("Y", Tag::Byte(y))];
        all.extend(entries);
        Tag::compound(all)
    };

    // Section 5 (Y = 1) has varying sky light (bottom row byte 0 = 0x5A) and
    // uniform block light 0x21. Section 4 inherits section 5's bottom row;
    // section 3 is an opaque ceiling (sky 0) so sections 0..=2 inherit 0;
    // sections 6..24 are open sky (15).
    let mut s5_sky = vec![0u8; 2048];
    s5_sky[0] = 0x5A;
    let s5_block = vec![0x21u8; 2048];
    let mut s4_sky_repeated = vec![0u8; 2048];
    for row in s4_sky_repeated.as_chunks_mut::<128>().0 {
        row[0] = 0x5A;
    }

    let sparse_overworld = Tag::compound([
        ("isLightOn", Tag::Byte(1)),
        (
            "sections",
            Tag::List(vec![
                section_tag(-1, vec![("SkyLight", Tag::ByteArray(vec![0u8; 2048]))]),
                section_tag(
                    1,
                    vec![
                        ("SkyLight", Tag::ByteArray(s5_sky.clone())),
                        ("BlockLight", Tag::ByteArray(s5_block.clone())),
                    ],
                ),
            ]),
        ),
    ]);
    let full_overworld = Tag::compound([
        ("isLightOn", Tag::Byte(1)),
        (
            "sections",
            Tag::List(
                (0..SECTIONS)
                    .map(|si| {
                        let y = ((MIN_Y >> 4) + si as i32) as i8;
                        let sky = match si {
                            0..=3 => vec![0u8; 2048],
                            4 => s4_sky_repeated.clone(),
                            5 => s5_sky.clone(),
                            _ => vec![0xFFu8; 2048],
                        };
                        let block = if si == 5 {
                            s5_block.clone()
                        } else {
                            vec![0u8; 2048]
                        };
                        section_tag(
                            y,
                            vec![
                                ("SkyLight", Tag::ByteArray(sky)),
                                ("BlockLight", Tag::ByteArray(block)),
                            ],
                        )
                    })
                    .collect(),
            ),
        ),
    ]);

    let make_column = |tag: &Tag, shape: LevelShape| {
        let mut chunk = Chunk::with_layout(0, 0, shape.column());
        chunk.set(0, shape.min_y, 0, 1);
        chunk.set(0, shape.min_y + 16 * 5, 0, 1);
        crate::save::load_light(tag, &mut chunk, shape.sky_light);
        chunk
    };

    let sparse = Arc::new(make_column(&sparse_overworld, LevelShape::OVERWORLD));
    let full = Arc::new(make_column(&full_overworld, LevelShape::OVERWORLD));
    let encoder = super::tests::encoder();
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    for x in -1..=1 {
        for z in -1..=1 {
            if (x, z) == (0, 0) || (x, z) == (1, 0) {
                continue;
            }
            let mut neighbour = Chunk::empty(x, z);
            neighbour.set(0, MIN_Y, 0, 1);
            world.chunks.insert((x, z), Arc::new(neighbour));
        }
    }

    // Normal path without proto neighbour.
    world.chunks.insert((0, 0), sparse.clone());
    let sparse_in = encoder.body_in(&sparse, &world);
    world.chunks.insert((0, 0), full.clone());
    let full_in = encoder.body_in(&full, &world);
    assert_eq!(sparse_in, full_in);
    assert_eq!(decode_light(&sparse_in), decode_light(&full_in));

    // Normal path with a proto neighbour contributing section 12 (where both
    // light layers were omitted from the sparse save).
    let mut proto_sections = SectionMask::EMPTY;
    proto_sections.insert(0);
    proto_sections.insert(12);
    let proto = |x, z| ((x, z) == (1, 0)).then_some(proto_sections);
    world.chunks.insert((0, 0), sparse.clone());
    let sparse_proto = encoder.body_with(&sparse, &world, &proto);
    world.chunks.insert((0, 0), full.clone());
    let full_proto = encoder.body_with(&full, &world, &proto);
    assert_eq!(sparse_proto, full_proto);
    let light = decode_light(&sparse_proto);
    assert_eq!(light, decode_light(&full_proto));
    // Occupied sections around (0, 0): {0, 5, 12} -> light sections {0,1,2, 5,6,7, 12,13,14}.
    assert_eq!(bits(&light.sky_mask, SECTIONS + 2), [5, 6, 7, 12, 13, 14]);
    assert_eq!(bits(&light.empty_sky_mask, SECTIONS + 2), [0, 1, 2]);
    assert_eq!(bits(&light.block_mask, SECTIONS + 2), [6]);
    assert_eq!(
        bits(&light.empty_block_mask, SECTIONS + 2),
        [0, 1, 2, 5, 7, 12, 13, 14]
    );
    assert_eq!(light.sky[0], s4_sky_repeated);
    assert_eq!(light.sky[1], s5_sky);
    assert_eq!(light.sky[2], vec![0xFFu8; 2048]);
    assert_eq!(light.block, std::slice::from_ref(&s5_block));

    // Far-column paths (resident `body_far` and saved `body_alone`).
    let sparse_far = encoder.body_far(&sparse, &world);
    let full_far = encoder.body_far(&full, &world);
    assert_eq!(sparse_far, full_far);
    let sparse_alone = encoder.body_alone(&sparse);
    let full_alone = encoder.body_alone(&full);
    assert_eq!(sparse_alone, full_alone);
    assert_eq!(sparse_far, sparse_alone);
    let far_light = decode_light(&sparse_far);
    assert_eq!(
        bits(&far_light.sky_mask, SECTIONS + 2),
        (5..SECTIONS + 2).collect::<Vec<_>>()
    );
    assert_eq!(
        bits(&far_light.empty_sky_mask, SECTIONS + 2),
        [0, 1, 2, 3, 4]
    );
    assert_eq!(bits(&far_light.block_mask, SECTIONS + 2), [6]);
    assert_eq!(
        bits(&far_light.empty_block_mask, SECTIONS + 2),
        (0..SECTIONS + 2).filter(|&b| b != 6).collect::<Vec<_>>()
    );

    // No-skylight dimension (Nether): sparse vs full across all paths.
    let nether_sections = LevelShape::NETHER.section_count();
    let sparse_nether = Tag::compound([
        ("isLightOn", Tag::Byte(1)),
        (
            "sections",
            Tag::List(vec![section_tag(
                5,
                vec![("BlockLight", Tag::ByteArray(s5_block.clone()))],
            )]),
        ),
    ]);
    let full_nether = Tag::compound([
        ("isLightOn", Tag::Byte(1)),
        (
            "sections",
            Tag::List(
                (0..nether_sections)
                    .map(|si| {
                        let block = if si == 5 {
                            s5_block.clone()
                        } else {
                            vec![0u8; 2048]
                        };
                        section_tag(si as i8, vec![("BlockLight", Tag::ByteArray(block))])
                    })
                    .collect(),
            ),
        ),
    ]);
    let mut nether_encoder = encoder;
    nether_encoder.set_dimension(LevelShape::NETHER);
    let sparse_n = Arc::new(make_column(&sparse_nether, LevelShape::NETHER));
    let full_n = Arc::new(make_column(&full_nether, LevelShape::NETHER));
    let mut nether_world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    // Column section 14 is Nether section 10 (Nether min_y = 0, column min_y = -64).
    let mut nether_proto_sections = SectionMask::EMPTY;
    nether_proto_sections.insert(14);
    let nether_proto = |x, z| ((x, z) == (1, 0)).then_some(nether_proto_sections);
    nether_world.chunks.insert((0, 0), sparse_n.clone());
    let sparse_n_in = nether_encoder.body_in(&sparse_n, &nether_world);
    let sparse_n_proto = nether_encoder.body_with(&sparse_n, &nether_world, &nether_proto);
    nether_world.chunks.insert((0, 0), full_n.clone());
    let full_n_in = nether_encoder.body_in(&full_n, &nether_world);
    let full_n_proto = nether_encoder.body_with(&full_n, &nether_world, &nether_proto);
    assert_eq!(sparse_n_in, full_n_in);
    assert_eq!(sparse_n_proto, full_n_proto);
    let n_light = decode_light(&sparse_n_proto);
    assert!(n_light.sky_mask.is_empty());
    assert!(n_light.empty_sky_mask.is_empty());
    assert!(n_light.sky.is_empty());
    assert_eq!(bits(&n_light.block_mask, nether_sections + 2), [6]);
    assert_eq!(
        bits(&n_light.empty_block_mask, nether_sections + 2),
        [0, 1, 2, 5, 7, 10, 11, 12]
    );
    assert_eq!(
        nether_encoder.body_far(&sparse_n, &nether_world),
        nether_encoder.body_far(&full_n, &nether_world)
    );
    assert_eq!(
        nether_encoder.body_alone(&sparse_n),
        nether_encoder.body_alone(&full_n)
    );
}
