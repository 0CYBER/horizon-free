use super::*;
use std::{hint::black_box, time::Instant};

/// The staged hand's quads take the hand's kind, and each held item's id up to the next
/// mark (the arm after it 0), beside quads of the batch before it that have none.
#[test]
fn the_hand_takes_its_items_ids() {
    use bytemuck::Zeroable;
    let mut batch = EntityBatch {
        combined: vec![Vertex::zeroed(); 4 * 5],
        hand: 4..20,
        ..Default::default()
    };
    batch.stage_hand(&[(0, 0), (4, 7), (12, 0)]);
    assert_eq!(batch.quad_ids, [0, 0, 7, 7, 0]);
    let kind = super::super::native_entity::KIND_SHIFT;
    assert!(batch.combined[4..].iter().all(|v| v.layer >> kind == 4));
    assert!(batch.combined[..4].iter().all(|v| v.layer == 0));
    // An arm alone leaves the ids as they were.
    batch.quad_ids.clear();
    batch.stage_hand(&[(0, 0)]);
    assert!(batch.quad_ids.is_empty());
}

#[test]
fn ordinary_cuts_skip_shadows_and_text() {
    let mut stream = Vec::new();
    for (layer, x) in [(14, 1.0), (0, 2.0)] {
        stream.extend(std::iter::repeat_n(
            Vertex {
                layer,
                pos: [x, 0.0, 0.0],
                ..geometry(1, false)[0]
            },
            4,
        ));
    }
    let cut = stream.len() as u32;
    stream.extend(std::iter::repeat_n(
        Vertex {
            layer: 0,
            pos: [3.0, 0.0, 0.0],
            ..geometry(1, false)[0]
        },
        4,
    ));
    assert_eq!(ordinary_vertices_before(&stream, cut, false), 4);
    let tagged = vec![
        Vertex {
            layer: OIT_ENTITY,
            color: u32::MAX,
            ..geometry(1, false)[0]
        };
        4
    ];
    assert_eq!(ordinary_vertices_before(&tagged, 4, true), 0);
    assert_eq!(ordinary_vertices_before(&tagged, 4, false), 4);
}

/// A spectator in front of a later display blends over it. A full-alpha player can
/// share the head's layer, and a pack still sees each model's own material and HDR tier.
#[test]
fn faded_bodies_follow_opaque_displays_and_blend_far_to_near() {
    use super::super::native_entity::EntityKind;
    let body = OIT_ENTITY | 3 << 16;
    let quad = |layer, color, z| {
        [Vertex {
            layer,
            color,
            pos: [0.0, 0.0, z],
            ..geometry(1, false)[0]
        }; 4]
    };
    let head = 0x26ff_ffff;
    let stream = [
        quad(body, head, 2.0),
        quad(body, u32::MAX, 5.0),
        quad(body, head, 9.0),
        quad(0, u32::MAX, 8.0),
        quad(body | 1, 0x13ff_ffff, 9.0),
        quad(TEXT_POLYGON_OFFSET_OVERLAY, u32::MAX, 7.0),
        quad(body, 0x80ff_ffff, 6.0),           // experience orb
        quad(OIT_ENTITY | 6, 0x20ff_ffff, 3.0), // beacon glow
    ]
    .concat();
    let mut batch = EntityBatch::default();
    for i in 0..8 {
        batch.kinds.mark(i * 4, i as u32 + 1);
    }
    batch.kinds.push(0..stream.len(), EntityKind::Entity);
    let counts = batch.update(&stream, &[], &[], &[], false);
    assert_eq!((counts[0], counts[1], counts[9]), (4, 1, 3));
    assert_eq!(batch.quad_ids, [2, 4, 7, 8, 0, 3, 5, 1]);
    let order = |batch: &EntityBatch| {
        batch
            .combined
            .iter()
            .step_by(4)
            .map(|v| v.pos[2])
            .collect::<Vec<_>>()
    };
    let classic = [5.0, 8.0, 6.0, 3.0, 7.0, 9.0, 9.0, 2.0];
    assert_eq!(order(&batch), classic);
    assert!(batch.combined[20..].iter().all(|v| v.layer & body == body));
    let mut cuts = Vec::new();
    ordinary_vertices_at_cuts(&stream, [4, 8, 20], false, &mut cuts);
    assert_eq!(cuts, [0, 4, 8]);

    // The same sort without a pack. Improved transparency takes all tagged
    // models in submission order instead.
    batch.update(&stream, &[], &[], &[], false);
    assert_eq!(order(&batch), classic);
    let counts = batch.update(&stream, &[], &[], &[], true);
    assert_eq!((counts[0], counts[9]), (1, 6));
    assert_eq!(order(&batch), [8.0, 7.0, 2.0, 5.0, 9.0, 9.0, 6.0, 3.0]);
}

#[test]
fn one_walk_matches_the_per_draw_cut_on_mixed_streams() {
    let layers = [
        0u32,
        SHADOW_OVERLAY,
        TEXT_POLYGON_OFFSET_OVERLAY,
        11,
        12,
        OIT_ENTITY,
        OIT_ENTITY | 11,
        WORLD_TEXT_OVERLAY,
        WORLD_TEXT_POLYGON_OFFSET_OVERLAY,
        TRANSLUCENT_ITEM_OVERLAY,
        TRANSLUCENT_GLINT_ITEM_OVERLAY,
        ENERGY_SWIRL_OVERLAY,
        ARMOR_GLINT_ONLY_OVERLAY,
        WATER_MASK_OVERLAY,
        TRANSLUCENT_PARTICLE_OVERLAY,
        7,
    ];
    let mut state = 0x1234_5678u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state
    };
    for oit in [false, true] {
        for _trial in 0..24 {
            let quads = (next() % 180) as usize;
            let stream: Vec<_> = (0..quads)
                .flat_map(|_| {
                    let layer = layers[(next() as usize) % layers.len()];
                    std::iter::repeat_n(
                        Vertex {
                            layer,
                            ..geometry(1, false)[0]
                        },
                        4,
                    )
                })
                .collect();
            let draws = (next() % 36) as usize;
            let mut cuts: Vec<u32> = Vec::with_capacity(draws);
            for index in 0..draws {
                let previous = cuts.last().copied().unwrap_or(0);
                let cut = if index > 0 && next() % 5 == 0 {
                    next() % (stream.len() as u32 + 8)
                } else {
                    previous.saturating_add(next() % 24)
                };
                cuts.push(cut);
            }
            let mut out = Vec::new();
            ordinary_vertices_at_cuts(&stream, cuts.iter().copied(), oit, &mut out);
            assert_eq!(out.len(), cuts.len());
            for (index, cut) in cuts.iter().enumerate() {
                assert_eq!(
                    out[index],
                    ordinary_vertices_before(&stream, *cut, oit),
                    "oit {oit} cut {cut}"
                );
            }
        }
    }
}

#[test]
fn a_decreasing_cut_matches_the_per_draw_walk() {
    let stream = geometry(8, true);
    let cuts = [24u32, 4, 16, 0, 24, 7];
    for oit in [false, true] {
        let mut out = Vec::new();
        ordinary_vertices_at_cuts(&stream, cuts, oit, &mut out);
        let expected: Vec<_> = cuts
            .iter()
            .map(|cut| ordinary_vertices_before(&stream, *cut, oit))
            .collect();
        assert_eq!(out, expected);
    }
}

#[test]
fn a_long_prefix_is_walked_once_for_every_copy() {
    let stream_len = 10_000u32;
    let draws = 1_000u32;
    let stream = geometry(stream_len as usize, true);
    let end = stream.len() as u32;
    let cuts = vec![end; draws as usize];
    let mut out = Vec::new();
    let walked = ordinary_vertices_at_cuts(&stream, cuts.iter().copied(), true, &mut out);
    let stream_len = u64::from(stream_len);
    let draws = u64::from(draws);
    assert!(
        walked >= stream_len && walked <= stream_len + draws,
        "walked {walked} quads, bound {stream_len}..={}",
        stream_len + draws
    );
    let expected = ordinary_vertices_before(&stream, end, true);
    assert!(out.iter().all(|cut| *cut == expected));
    assert_eq!(out.len(), draws as usize);
}
#[test]
fn native_models_keep_opaque_order_and_do_not_move_existing_materials_or_tails() {
    let quad = |layer, x| {
        [Vertex {
            layer,
            pos: [x, 0.0, 0.0],
            ..geometry(1, false)[0]
        }; 4]
    };
    let entities: Vec<_> = [
        (FLUID_OVERLAY, 10.0),
        (WORLD_TEXT_OVERLAY, 11.0),
        (TERRAIN_MODEL_SOLID_OVERLAY | 279 << 16, 3.0),
        (TERRAIN_MODEL_SOLID_OVERLAY, 1.0),
        (TERRAIN_MODEL_CUTOUT_OVERLAY, 4.0),
        (TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY, 5.0),
        (OIT_ENTITY, 6.0),
        (0, 7.0),
    ]
    .into_iter()
    .flat_map(|(layer, x)| quad(layer, x))
    .collect();
    let mut batch = EntityBatch::default();
    let counts = batch.update(
        &entities,
        &quad(0, 8.0),
        &quad(0, 9.0),
        &quad(0, 12.0),
        true,
    );
    assert_eq!(
        counts,
        [1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0, 2, 1, 1, 0, 0, 0]
    );
    let xs: Vec<_> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
    assert_eq!(
        xs,
        [7.0, 6.0, 10.0, 11.0, 3.0, 1.0, 4.0, 5.0, 8.0, 9.0, 12.0]
    );
    assert_eq!(
        batch.combined[16].layer,
        TERRAIN_MODEL_SOLID_OVERLAY | 279 << 16
    );
}
#[test]
fn translucent_terrain_models_sort_far_to_near_after_opaque_terrain_models() {
    let quad = |layer, x| {
        [Vertex {
            layer,
            pos: [x, 0.0, 0.0],
            ..geometry(1, false)[0]
        }; 4]
    };
    let entities: Vec<_> = [
        (TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 12 << 16, 2.0),
        (TERRAIN_MODEL_SOLID_OVERLAY, 1.0),
        (TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 34 << 16, 9.0),
        (TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 56 << 16, 5.0),
    ]
    .into_iter()
    .flat_map(|(layer, x)| quad(layer, x))
    .collect();
    let mut batch = EntityBatch::default();
    let counts = batch.update(&entities, &[], &[], &[], true);
    assert_eq!(
        counts,
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 3, 0, 0]
    );
    let xs: Vec<_> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
    assert_eq!(xs, [1.0, 9.0, 5.0, 2.0]);
    assert_eq!(
        batch.combined[4].layer,
        TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 34 << 16
    );
    assert_eq!(
        batch.combined[8].layer,
        TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 56 << 16
    );
    assert_eq!(
        batch.combined[12].layer,
        TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 12 << 16
    );
}
#[test]
fn tagging_oit_does_not_corrupt_a_native_models_sprite_index() {
    let mut vertices = [geometry(1, false)[0]; 2];
    vertices[0].layer = TERRAIN_MODEL_CUTOUT_OVERLAY | 17 << 16;
    vertices[1].layer = 3;
    mark_oit(&mut vertices);
    assert_eq!(vertices[0].layer, TERRAIN_MODEL_CUTOUT_OVERLAY | 17 << 16);
    assert_eq!(vertices[1].layer, 3 | OIT_ENTITY);
}
#[test]
fn fluid_and_world_canvas_sort_after_oit_eyes_before_frame_tails() {
    let quad = |layer, x| {
        [Vertex {
            layer,
            pos: [x, 0.0, 0.0],
            ..geometry(1, false)[0]
        }; 4]
    };
    let entities: Vec<_> = [
        (0, 1.0),
        (35, 2.0),
        (OIT_ENTITY, 3.0),
        (WORLD_TEXT_OVERLAY, 4.0),
        (WORLD_TEXT_OVERLAY, 5.0),
        (WORLD_TEXT_POLYGON_OFFSET_OVERLAY, 6.0),
        (FLUID_OVERLAY, 11.0),
        (FLUID_OVERLAY | OIT_ENTITY, 12.0),
    ]
    .into_iter()
    .flat_map(|(layer, x)| quad(layer, x))
    .collect();
    let additive: Vec<_> = [(OIT_ENTITY | 2, 7.0), (2, 8.0)]
        .into_iter()
        .flat_map(|(layer, x)| quad(layer, x))
        .collect();
    let mut batch = EntityBatch::default();
    assert_eq!(
        batch.update(&entities, &additive, &quad(0, 9.0), &quad(0, 10.0), true),
        [1, 1, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 1, 0, 0, 0, 0, 0, 0]
    );
    let positions: Vec<_> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
    assert_eq!(
        positions,
        [
            1.0, 2.0, 3.0, 7.0, 12.0, 11.0, 5.0, 4.0, 6.0, 8.0, 9.0, 10.0
        ]
    );
}

// Retain the original implementation as the equivalence/benchmark oracle.
fn baseline(
    entities: &[Vertex],
    additive: &[Vertex],
    hand: &[Vertex],
) -> (Vec<Vertex>, [u32; MATERIALS]) {
    let mut combined = Vec::with_capacity(entities.len() + additive.len() + hand.len());
    let mut counts = [0; MATERIALS];
    for (i, layer) in [0, 35, 11, 12, 13, 34, 14, 15].into_iter().enumerate() {
        for quad in entities.as_chunks::<4>().0 {
            let material = match quad[0].layer {
                35 => 35,
                11 => 11,
                12 => 12,
                13 => 13,
                34 => 34,
                14 => 14,
                15 => 15,
                _ => 0,
            };
            if material == layer {
                combined.extend_from_slice(quad);
                counts[i] += 1;
            }
        }
    }
    combined.extend_from_slice(additive);
    combined.extend_from_slice(hand);
    (combined, counts)
}

fn geometry(quads: usize, mixed: bool) -> Vec<Vertex> {
    (0..quads * 4)
        .map(|index| Vertex {
            pos: [index as f32, 2.0, 3.0],
            uv: [index as f32, 5.0],
            layer: if mixed {
                [7, 11, 14, 35, 12, 4, 13, 15, 0][index / 4 % 9]
            } else {
                0
            },
            color: index as u32,
            light: (index * 3) as u32,
            normal: [1, 2, 3, 4],

            glint_uv: [0.0, 0.0],
        })
        .collect()
}

fn equivalent(batch: &mut EntityBatch, entities: &[Vertex], additive: &[Vertex], hand: &[Vertex]) {
    let (expected, counts) = baseline(entities, additive, hand);
    assert_eq!(batch.update(entities, additive, hand, &[], false), counts);
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&batch.combined),
        bytemuck::cast_slice::<_, u8>(&expected)
    );
}

#[test]
fn a_tier_in_the_high_bits_keeps_the_material() {
    for layer in [0u32, 11, 12, 15, 32, 33, 35, OIT_ENTITY] {
        for oit in [false, true] {
            assert_eq!(material(layer | 4 << 16, oit), material(layer, oit));
        }
    }
}

#[test]
fn material_lut_matches_reference_for_all_overlays_and_oit() {
    let reference = |layer: u32, oit: bool| -> usize {
        match layer & 0xffff {
            TERRAIN_MODEL_SOLID_OVERLAY => return 13,
            TERRAIN_MODEL_CUTOUT_OVERLAY => return 14,
            TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY => return 15,
            TERRAIN_MODEL_TRANSLUCENT_OVERLAY => return 16,
            FLUID_OVERLAY => return 10,
            DYNAMIC_OPAQUE_OVERLAY => return 17,
            DYNAMIC_TRANSLUCENT_OVERLAY => return 18,
            // Text has its own OIT stages, not the general entity program.
            WORLD_TEXT_OVERLAY => return 11,
            WORLD_TEXT_POLYGON_OFFSET_OVERLAY => return 12,
            TEXT_POLYGON_OFFSET_OVERLAY => return 1,
            _ => {}
        }
        if oit && layer & OIT_ENTITY != 0 {
            return 9;
        }
        match layer & 0xffff {
            11 => 2,
            12 => 3,
            WATER_MASK_OVERLAY => 4,
            ENERGY_SWIRL_OVERLAY | ARMOR_GLINT_ONLY_OVERLAY => 5,
            SHADOW_OVERLAY => 6,
            TRANSLUCENT_PARTICLE_OVERLAY => 7,
            TRANSLUCENT_ITEM_OVERLAY
            | TRANSLUCENT_GLINT_ITEM_OVERLAY
            | FADED_GLINT_ITEM_OVERLAY => 8,
            _ => 0,
        }
    };
    for overlay in (0..=64u32).chain([0xffff]) {
        for flags in [0u32, OIT_ENTITY, 5 << 16, OIT_ENTITY | (5 << 16)] {
            let layer = overlay | flags;
            for oit in [false, true] {
                assert_eq!(
                    material(layer, oit),
                    reference(layer, oit),
                    "layer={layer:#x} oit={oit}"
                );
            }
        }
    }
}

#[test]
fn fluid_and_world_text_sort_is_stable_on_equal_distances() {
    let quad = |layer: u32, x: f32, color: u32| {
        [Vertex {
            layer,
            pos: [x, 0.0, 0.0],
            color,
            ..geometry(1, false)[0]
        }; 4]
    };
    let entities: Vec<_> = [
        (WORLD_TEXT_OVERLAY, 5.0, 1),
        (WORLD_TEXT_OVERLAY, 5.0, 2),
        (WORLD_TEXT_OVERLAY, 10.0, 3),
        (WORLD_TEXT_OVERLAY, 5.0, 4),
        (WORLD_TEXT_OVERLAY, 10.0, 5),
    ]
    .into_iter()
    .flat_map(|(layer, x, color)| quad(layer, x, color))
    .collect();
    let mut batch = EntityBatch::default();
    let counts = batch.update(&entities, &[], &[], &[], false);
    assert_eq!(counts[11], 5);
    let order: Vec<_> = batch.combined.iter().step_by(4).map(|v| v.color).collect();
    assert_eq!(order, [3, 5, 1, 2, 4]);
}

/// Glass items one behind the other: each writes depth, so the far one goes first, whatever
/// order the game drew them in. What a native pack's stage reads of a quad follows it.
#[test]
fn translucent_items_draw_far_to_near() {
    use super::super::native_entity::{EntityKind, kind_bits};
    let quad = |layer: u32, z: f32| {
        (0..4).map(move |_| Vertex {
            pos: [0.0, 0.0, z],
            layer,
            ..geometry(1, false)[0]
        })
    };
    let glass = TRANSLUCENT_ITEM_OVERLAY;
    let entities: Vec<Vertex> = [(glass, -2.0), (0, -9.0), (glass, -5.0), (glass, -3.0)]
        .into_iter()
        .flat_map(|(layer, z)| quad(layer, z))
        .collect();
    let mut batch = EntityBatch::default();
    batch.kinds.mark(0, 3);
    batch.kinds.push(0..4, EntityKind::Item);
    batch.kinds.mark(8, 5);
    batch.kinds.push(8..16, EntityKind::Entity);
    let counts = batch.update(&entities, &[], &[], &[], false);
    assert_eq!((counts[ORDINARY], counts[TRANSLUCENT_ITEMS]), (1, 3));
    let zs = |batch: &EntityBatch| -> Vec<f32> {
        batch.combined.iter().step_by(4).map(|v| v.pos[2]).collect()
    };
    assert_eq!(zs(&batch), [-9.0, -5.0, -3.0, -2.0]);
    assert_eq!(batch.quad_ids, [0, 5, 5, 3]);
    let kinds = [
        None,
        Some(EntityKind::Entity),
        Some(EntityKind::Entity),
        Some(EntityKind::Item),
    ];
    let layers = batch.combined.iter().step_by(4).map(|v| v.layer & !0xffff);
    assert!(layers.eq(kinds.map(|kind| kind.map_or(0, kind_bits))));
    // Improved transparency needs no order.
    batch.update(&entities, &[], &[], &[], true);
    assert_eq!(zs(&batch), [-9.0, -2.0, -5.0, -3.0]);
}

#[test]
fn oit_entity_quads_are_a_last_material_only_when_on() {
    let quad = |layer: u32, x: f32| {
        (0..4).map(move |_| Vertex {
            pos: [x, 0.0, 0.0],
            layer,
            color: u32::MAX,
            ..geometry(1, false)[0]
        })
    };
    // Plain, tagged, plain, shadow, tagged with a hurt overlay.
    let entities: Vec<Vertex> = [
        (0, 0.0),
        (OIT_ENTITY | 3 << 16, 1.0),
        (1, 2.0),
        (SHADOW_OVERLAY, 3.0),
        (OIT_ENTITY | 1, 4.0),
    ]
    .into_iter()
    .flat_map(|(layer, x)| quad(layer, x))
    .collect();
    let mut batch = EntityBatch::default();
    // Off: the tag alone changes nothing, full-alpha quads keep their place.
    let counts = batch.update(&entities, &[], &[], &[], false);
    assert_eq!(
        counts,
        [4, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    let xs: Vec<f32> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
    assert_eq!(xs, [0.0, 1.0, 2.0, 4.0, 3.0]);
    // On: the tagged quads come last, in order.
    let counts = batch.update(&entities, &[], &[], &[], true);
    assert_eq!(
        counts,
        [2, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    let xs: Vec<f32> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
    assert_eq!(xs, [0.0, 2.0, 3.0, 1.0, 4.0]);
}

#[test]
fn tagged_additive_quads_join_the_last_material_only_when_on() {
    let quad = |layer: u32, x: f32| {
        (0..4).map(move |_| Vertex {
            pos: [x, 0.0, 0.0],
            layer,
            normal: [1, 2, 3, 4],
            ..geometry(1, false)[0]
        })
    };
    // The dragon's eyes (tagged, overlay 2) and a ray (plain).
    let additive: Vec<Vertex> = [(2 | OIT_ENTITY | 3 << 16, 1.0), (2, 2.0)]
        .into_iter()
        .flat_map(|(layer, x)| quad(layer, x))
        .collect();
    let entities: Vec<Vertex> = quad(0, 0.0).collect();
    let mut batch = EntityBatch::default();
    // Off: untouched.
    let counts = batch.update(&entities, &additive, &[], &[], false);
    assert_eq!((counts[9], batch.moved_additive), (0, 0));
    assert_eq!(batch.combined.len(), 12);
    assert_eq!(batch.combined[4].layer, 2 | OIT_ENTITY | 3 << 16);
    // On: the eyes are an entity quad without the additive overlay, the ray stays.
    let counts = batch.update(&entities, &additive, &[], &[], true);
    assert_eq!((counts[0], counts[9], batch.moved_additive), (1, 1, 1));
    let xs: Vec<f32> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
    assert_eq!(xs, [0.0, 1.0, 2.0]);
    assert_eq!(batch.combined[4].layer, OIT_ENTITY | 3 << 16);
    assert_eq!(batch.combined[4].normal, [0; 4]);
    assert_eq!(batch.combined[8].layer, 2);
}

#[test]
fn stable_material_order_tails_and_reuse() {
    let mut batch = EntityBatch::default();
    let mut entities = geometry(4096, true);
    // Only the first vertex determines a quad's material.
    entities[1].layer = 12;
    let additive = geometry(3, true);
    let hand = geometry(2, false);
    // Warm every bucket and the combined buffer to their maximum sizes.
    equivalent(&mut batch, &entities, &additive, &hand);
    let capacities = batch.runs.each_ref().map(|b| b.capacity());
    let capacity = batch.combined.capacity();
    let pointer = batch.combined.as_ptr();
    for length in [0, 1, 3, 4, 511, entities.len(), 17, 0, entities.len()] {
        equivalent(&mut batch, &entities[..length], &additive[..5], &hand[..3]);
        assert_eq!(batch.runs.each_ref().map(|b| b.capacity()), capacities);
        assert_eq!(batch.combined.capacity(), capacity);
        assert_eq!(batch.combined.as_ptr(), pointer);
    }
    equivalent(&mut batch, &[], &[], &[]);
    assert!(batch.combined.is_empty());
    // Grow again, then confirm empty/small frames retain the new storage.
    let larger = geometry(8192, true);
    equivalent(&mut batch, &larger, &additive, &hand);
    let capacities = batch.runs.each_ref().map(|b| b.capacity());
    let capacity = batch.combined.capacity();
    for entities in [&larger[..7], &larger[..], &[]] {
        equivalent(&mut batch, entities, &[], &[]);
        assert_eq!(batch.runs.each_ref().map(|b| b.capacity()), capacities);
        assert_eq!(batch.combined.capacity(), capacity);
    }
}

#[test]
#[ignore = "manual production-helper microbenchmark"]
fn benchmark_entity_batch() {
    let additive = geometry(16, false);
    let hand = geometry(8, false);
    for (name, mixed, quads) in [
        ("mixed", true, 65_536),
        ("single", false, 65_536),
        ("runs", true, 65_536),
        ("mixed", true, 262_144),
        ("single", false, 262_144),
    ] {
        let mut entities = geometry(quads, mixed);
        if name == "runs" {
            // Model/material runs: normal 16, glint 4, overlay 4, shadow 2.
            for (index, quad) in entities.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let layer = match index % 26 {
                    0..16 => 0,
                    16..20 => 11,
                    20..24 => 12,
                    _ => 4,
                };
                for vertex in quad {
                    vertex.layer = layer;
                }
            }
        }
        let mut batch = EntityBatch::default();
        equivalent(&mut batch, &entities, &additive, &hand);
        for _ in 0..50 {
            black_box(baseline(black_box(&entities), &additive, &hand));
            black_box(batch.update(black_box(&entities), &additive, &hand, &[], false));
            black_box(&batch.combined);
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        for _ in 0..15 {
            let start = Instant::now();
            for _ in 0..100 {
                black_box(baseline(black_box(&entities), &additive, &hand));
            }
            before.push(start.elapsed().as_nanos() / 100);
            let start = Instant::now();
            for _ in 0..100 {
                black_box(batch.update(black_box(&entities), &additive, &hand, &[], false));
                black_box(&batch.combined);
            }
            after.push(start.elapsed().as_nanos() / 100);
        }
        before.sort_unstable();
        after.sort_unstable();
        println!(
            "{name}: {quads} quads, baseline={} ns/frame optimized={} ns/frame speedup={:.2}x scratch={} bytes",
            before[7],
            after[7],
            before[7] as f64 / after[7] as f64,
            batch.combined.capacity() * std::mem::size_of::<Vertex>()
                + batch
                    .runs
                    .iter()
                    .map(|b| b.capacity() * std::mem::size_of::<(usize, usize)>())
                    .sum::<usize>()
        );
    }
}

/// The particle quads a frame hands over as records land in `combined` where the vertices
/// the engine would have pushed at the cut land, written by the batch or left as zeros the
/// GPU writes (or the batch afterwards, where the pass cannot bind its buffers), among every
/// other material, with improved transparency on and off.
#[test]
fn handed_over_particle_quads_land_where_their_vertices_would() {
    use crate::gfx::ParticleQuad;
    let layers = [
        0,
        SHADOW_OVERLAY,
        TRANSLUCENT_PARTICLE_OVERLAY,
        TRANSLUCENT_ITEM_OVERLAY,
        TEXT_POLYGON_OFFSET_OVERLAY,
        11,
        OIT_ENTITY,
        2 << 16,
        FLUID_OVERLAY,
        WORLD_TEXT_OVERLAY,
        TERRAIN_MODEL_SOLID_OVERLAY,
    ];
    let mut state = 0x9e37_79b9u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state >> 8
    };
    for oit in [false, true] {
        for _trial in 0..24 {
            let quads_in_stream = next() % 40;
            let stream: Vec<Vertex> = (0..quads_in_stream)
                .flat_map(|q| {
                    let layer = layers[next() as usize % layers.len()];
                    std::array::from_fn::<_, 4, _>(|corner| Vertex {
                        layer,
                        pos: [q as f32, corner as f32, -1.0],
                        ..geometry(1, false)[0]
                    })
                })
                .collect();
            let cut = (next() as usize % (stream.len() / 4 + 1)) * 4;
            let mut quads = ParticleQuads {
                cut: cut as u32,
                ..Default::default()
            };
            // What the engine would have pushed there, in its order.
            let mut pushed = Vec::new();
            for i in 0..next() % 12 {
                let overlay = if next().is_multiple_of(3) {
                    TRANSLUCENT_PARTICLE_OVERLAY
                } else {
                    0
                };
                let quad = ParticleQuad {
                    center: [i as f32, 0.5, -2.0],
                    layer: overlay | ((next() % 3) << 16),
                    d0: [0.25, -0.25, 0.0],
                    color: next(),
                    d1: [0.25, 0.25, 0.0],
                    light: 0xf0,
                    uv: [0.0, 0.0, 0.5, 0.5],
                };
                pushed.extend_from_slice(&quad.vertices());
                quads.list(quad.layer).expect("a particle layer").push(quad);
            }
            let with_vertices: Vec<Vertex> = stream[..cut]
                .iter()
                .chain(&pushed)
                .chain(&stream[cut..])
                .copied()
                .collect();
            let mut cpu = EntityBatch::default();
            let counts = cpu.update(&with_vertices, &[], &[], &[], oit);
            for expand in [true, false] {
                let mut batch = EntityBatch::default();
                let room = ParticleRoom {
                    quads: &quads,
                    expand,
                };
                let got = batch.update_with_particles(&stream, &[], &[], &[], oit, Some(room));
                assert_eq!(got, counts, "oit {oit}");
                for (list, (first, vertices)) in [&quads.opaque, &quads.translucent]
                    .into_iter()
                    .zip(batch.particle_room)
                {
                    assert_eq!(vertices as usize, list.len() * 4);
                    for (i, quad) in list.iter().enumerate() {
                        let at = first as usize + i * 4;
                        let written = &mut batch.combined[at..at + 4];
                        if !expand {
                            // Zeros, which the GPU overwrites with the same vertices.
                            assert!(
                                bytemuck::cast_slice::<_, u8>(&*written)
                                    .iter()
                                    .all(|&b| b == 0)
                            );
                            written.copy_from_slice(&quad.vertices());
                        }
                    }
                }
                assert_eq!(
                    bytemuck::cast_slice::<_, u8>(&batch.combined),
                    bytemuck::cast_slice::<_, u8>(&cpu.combined),
                    "oit {oit}, expand {expand}"
                );
                if !expand {
                    // A frame whose pass cannot bind its buffers: the batch fills the room.
                    let mut filled = EntityBatch::default();
                    filled.update_with_particles(&stream, &[], &[], &[], oit, Some(room));
                    filled.expand_particle_room(&quads);
                    assert_eq!(
                        bytemuck::cast_slice::<_, u8>(&filled.combined),
                        bytemuck::cast_slice::<_, u8>(&cpu.combined),
                        "oit {oit}, filled by the batch"
                    );
                }
            }
        }
    }
}

#[test]
fn additive_runs_splits_particles_from_dragon_eyes_and_rays() {
    let additive: Vec<Vertex> = [
        ADDITIVE_PARTICLE_OVERLAY | (2 << 16),
        ADDITIVE_PARTICLE_OVERLAY,
        0,
        DRAGON_RAYS_OVERLAY,
        DRAGON_RAYS_OVERLAY,
        ADDITIVE_PARTICLE_OVERLAY,
    ]
    .into_iter()
    .flat_map(|layer| {
        [Vertex {
            normal: [0; 4],
            pos: [0.0; 3],
            uv: [0.0; 2],
            layer,
            color: 0,
            light: 0,
            glint_uv: [0.0; 2],
        }; 4]
    })
    .collect();
    let entities: Vec<_> = additive_runs(&additive, false).collect();
    let particles: Vec<_> = additive_runs(&additive, true).collect();
    assert_eq!(entities, [(2..3, false), (3..5, true)]);
    assert_eq!(particles, [(0..2, false), (5..6, false)]);
}

#[test]
fn dynamic_texture_handle_survives_vertex_encoding_and_runs_coalesce() {
    let quad = |layer: u32, handle: u32, z: f32| {
        [Vertex {
            pos: [0.0, 0.0, z],
            uv: [0.0, 0.0],
            layer,
            color: u32::MAX,
            light: 0x00F0_00F0,
            normal: [0; 4],
            glint_uv: encode_dynamic_texture_handle(handle),
        }; 4]
    };
    let mut entities = Vec::new();
    entities.extend_from_slice(&quad(DYNAMIC_OPAQUE_OVERLAY, 7, 1.0));
    entities.extend_from_slice(&quad(DYNAMIC_OPAQUE_OVERLAY, 7, 2.0));
    entities.extend_from_slice(&quad(DYNAMIC_OPAQUE_OVERLAY, 19, 3.0));
    entities.extend_from_slice(&quad(DYNAMIC_TRANSLUCENT_OVERLAY, 5, 2.0));
    entities.extend_from_slice(&quad(DYNAMIC_TRANSLUCENT_OVERLAY, 9, 10.0));

    let mut batch = EntityBatch::default();
    let counts = batch.update(&entities, &[], &[], &[], true);
    assert_eq!(counts[17], 3);
    assert_eq!(counts[18], 2);

    let combined_quads = batch.combined.as_chunks::<4>().0;
    let mut opaque_runs = Vec::new();
    collect_dynamic_texture_runs(&combined_quads[..3], &mut opaque_runs);
    assert_eq!(opaque_runs, vec![(7, 0..2), (19, 2..3)]);

    // Translucent dynamic quads sort far to near: z=10 (handle 9) before z=2 (handle 5).
    let mut trans_runs = Vec::new();
    collect_dynamic_texture_runs(&combined_quads[3..5], &mut trans_runs);
    assert_eq!(trans_runs, vec![(9, 0..1), (5, 1..2)]);

    // Hand dynamic runs stay empty when no dynamic quads are present, and coalesce mixed
    // atlas + dynamic-arm quads otherwise.
    let mut hand_runs = Vec::new();
    let plain_hand = [quad(0, 0, 0.0), quad(0, 0, 0.0)];
    collect_hand_dynamic_runs(&plain_hand, &mut hand_runs);
    assert!(hand_runs.is_empty());

    let mixed_hand = [
        quad(DYNAMIC_OPAQUE_OVERLAY, 7, 0.0),
        quad(DYNAMIC_OPAQUE_OVERLAY, 7, 0.0),
        quad(0, 0, 0.0),
        quad(DYNAMIC_OPAQUE_OVERLAY, 11, 0.0),
    ];
    collect_hand_dynamic_runs(&mixed_hand, &mut hand_runs);
    assert_eq!(
        hand_runs,
        vec![(Some(7), 0..2), (None, 2..3), (Some(11), 3..4)]
    );
}
