use super::*;
use crate::gfx::entity_skin::{SkinFrame, SkinJob};
#[test]
#[ignore = "daily"]
fn native_fluid_stays_native_while_model_uses_pack() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let layout = super::super::pack_draw::DrawUniforms::new(&device);
    let mut geometry = PackEntities::new(&device, &layout.layout);
    for overlay in [
        super::super::FLUID_OVERLAY,
        super::super::TERRAIN_MODEL_SOLID_OVERLAY,
        super::super::TERRAIN_MODEL_CUTOUT_OVERLAY,
        super::super::TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY,
        super::super::TERRAIN_MODEL_TRANSLUCENT_OVERLAY,
    ] {
        let mut mixed = vec![
            Vertex {
                layer: 0,
                ..bytemuck::Zeroable::zeroed()
            };
            8
        ];
        for v in &mut mixed[4..] {
            v.layer = overlay | 279 << 16;
            v.uv = [0.25, 0.75];
            v.glint_uv = [17.0, 0.0];
        }
        let mut rest = Vec::new();
        for hidden in [false, true] {
            geometry.prepare(
                &device,
                &queue,
                &layout.layout,
                &mixed,
                &[EntitySpan {
                    start: 0,
                    id: 77,
                    stage: render_stage("BLOCK_ENTITIES"),
                    hidden,
                    ..Default::default()
                }],
                [true; PROGRAMS],
                ([0.; 4], [1; 2]),
                Casters {
                    blocks: true,
                    ..Default::default()
                },
                &mut rest,
                None,
                (&[], &[]),
            );
            assert_eq!(
                geometry.scratch.len(),
                4,
                "the model still uses the shader pack"
            );
            assert_eq!(geometry.draws.len(), 1);
            assert_eq!(
                (geometry.draws[0].pack, geometry.draws[0].shadow),
                (!hidden, true)
            );
            if hidden {
                assert!(
                    rest.is_empty(),
                    "hidden native fluid must not leak into the visible pass"
                );
            } else {
                assert_eq!(
                    bytemuck::cast_slice::<_, u8>(&rest),
                    bytemuck::cast_slice::<_, u8>(&mixed[4..]),
                    "fluid UV/layer payload cannot be sampled from the entity atlas"
                );
            }
        }
    }
}

#[test]
fn posed_draws_preserve_subject_ids_overlays_and_hidden_shadow_casters() {
    let mut skin = SkinFrame {
        vertices: 24,
        ..Default::default()
    };
    skin.spans = vec![
        EntitySpan {
            start: 0,
            stage: render_stage("ENTITIES"),
            id: 40,
            ..Default::default()
        },
        EntitySpan {
            start: 12,
            stage: render_stage("ENTITIES"),
            id: 41,
            hidden: true,
            ..Default::default()
        },
    ];
    skin.jobs = vec![
        SkinJob {
            dst: 0,
            count: 4,
            overlay: 1,
            ..Default::default()
        },
        SkinJob {
            dst: 4,
            count: 4,
            overlay: 1,
            ..Default::default()
        },
        SkinJob {
            dst: 8,
            count: 12,
            overlay: 5,
            ..Default::default()
        },
        SkinJob {
            dst: 20,
            count: 4,
            overlay: 5,
            ..Default::default()
        },
    ];
    let runs = skin_runs(&skin);
    assert_eq!(
        runs.iter()
            .map(|(s, r, o)| (s.id, r.clone(), *o, s.hidden))
            .collect::<Vec<_>>(),
        [
            (40, 0..8, 1, false),
            (40, 8..12, 5, false),
            (41, 12..24, 5, true)
        ]
    );
    assert_eq!(entity_color(runs[0].2)[3], 0.30196077);
    assert!(
        Casters {
            entities: true,
            ..Default::default()
        }
        .cast(&runs[2].0, ENTITY)
    );
    skin.truncate((2, 0, 8));
    assert_eq!(skin.vertices, 8);
    assert_eq!(skin.spans.len(), 1);
}

#[test]
fn end_portal_faces_reach_the_shadow_pass_with_their_block_entity() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let layout = super::super::pack_draw::DrawUniforms::new(&device);
    let mut geometry = PackEntities::new(&device, &layout.layout);
    // One block entity: a plain face, then an End portal face (overlay layer 9).
    let cpu: Vec<Vertex> = [0, 0, 0, 0, 9, 9, 9, 9]
        .into_iter()
        .map(|layer| Vertex {
            layer,
            ..bytemuck::Zeroable::zeroed()
        })
        .collect();
    let spans = [EntitySpan {
        start: 0,
        id: 99,
        stage: render_stage("BLOCK_ENTITIES"),
        ..Default::default()
    }];
    let mut rest = Vec::new();
    geometry.prepare(
        &device,
        &queue,
        &layout.layout,
        &cpu,
        &spans,
        [true; PROGRAMS],
        ([0.; 4], [1; 2]),
        Casters {
            blocks: true,
            ..Default::default()
        },
        &mut rest,
        None,
        (&[], &[]),
    );
    assert_eq!(
        (geometry.draws.iter())
            .map(|d| (d.portal, d.shadow))
            .collect::<Vec<_>>(),
        [(false, true), (true, true)],
        "the portal face casts as its block entity does"
    );
}

/// A boat's water patch (`RenderTypes.waterMask`) is a draw of its own, depth only, that casts
/// no shadow; with no pack program for entities, Horizon draws it with the boat.
#[test]
fn a_boats_water_patch_draws_depth_only() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let layout = super::super::pack_draw::DrawUniforms::new(&device);
    let mut geometry = PackEntities::new(&device, &layout.layout);
    let mask = super::super::entity_batch::WATER_MASK_OVERLAY;
    // One boat: a hull face, then the water patch.
    let cpu: Vec<Vertex> = [0, 0, 0, 0, mask, mask, mask, mask]
        .into_iter()
        .map(|layer| Vertex {
            layer,
            ..bytemuck::Zeroable::zeroed()
        })
        .collect();
    let spans = [EntitySpan {
        start: 0,
        id: 7,
        stage: render_stage("ENTITIES"),
        ..Default::default()
    }];
    let mut rest = Vec::new();
    let shadows = Casters {
        entities: true,
        ..Default::default()
    };
    let mut prepare = |drawn, rest: &mut Vec<Vertex>| {
        geometry.prepare(
            &device,
            &queue,
            &layout.layout,
            &cpu,
            &spans,
            drawn,
            ([0.; 4], [1; 2]),
            shadows,
            rest,
            None,
            (&[], &[]),
        );
        let draws = (geometry.draws.iter())
            .map(|d| (d.base, d.program, d.pack, d.shadow, d.water_mask))
            .collect::<Vec<_>>();
        let heights: Vec<f32> = geometry.scratch.iter().map(|v| v.pos[1]).collect();
        (draws, heights)
    };
    assert_eq!(
        prepare([true; PROGRAMS], &mut rest),
        (
            vec![
                (0, ENTITY, true, true, false),
                (4, ENTITY, true, false, true)
            ],
            // Where they lie: the patch at the water line, not moved.
            vec![0.0; 8]
        )
    );
    assert!(rest.is_empty());
    let mut no_entities = [true; PROGRAMS];
    no_entities[ENTITY] = false;
    let (draws, _) = prepare(no_entities, &mut rest);
    assert!(draws.iter().all(|d| !d.2), "{draws:?}");
    assert_eq!(rest.len(), 8, "the boat and its patch stay Horizon's");
}

/// A beacon beam's opaque core and translucent glow (`RenderTypes.beaconBeam(false|true)`)
/// are two draws of the beam program; only the glow is drawn without depth writes.
#[test]
fn a_beams_glow_is_a_draw_of_its_own() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let layout = super::super::pack_draw::DrawUniforms::new(&device);
    let mut geometry = PackEntities::new(&device, &layout.layout);
    // One face of the core, then one of the glow, one sprite copy each.
    let cpu: Vec<Vertex> = [6, 6 | super::super::OIT_ENTITY]
        .into_iter()
        .flat_map(|layer| {
            [[0.0, 1.0], [0.0, 0.0], [1.0, 0.0], [1.0, 1.0]].map(|uv| Vertex {
                layer,
                uv,
                ..bytemuck::Zeroable::zeroed()
            })
        })
        .collect();
    let spans = [EntitySpan {
        start: 0,
        id: 3,
        stage: render_stage("NONE"),
        ..Default::default()
    }];
    let mut rest = Vec::new();
    geometry.prepare(
        &device,
        &queue,
        &layout.layout,
        &cpu,
        &spans,
        [true; PROGRAMS],
        ([0.; 4], [1; 2]),
        Casters::default(),
        &mut rest,
        None,
        (&[], &[]),
    );
    assert_eq!(
        (geometry.draws.iter())
            .map(|d| (d.program, d.quads, d.no_depth_write))
            .collect::<Vec<_>>(),
        [(BEAM, 1, false), (BEAM, 1, true)]
    );
    assert!(rest.is_empty());
}

/// A banner's pattern layers (`RenderTypes.bannerPattern`) draw after the flags, apart from
/// them, with the block program's pipeline that blends and writes no depth; an authored
/// `gbuffers_block_translucent` takes them instead.
#[test]
fn banner_patterns_blend_after_the_flag() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let layout = super::super::pack_draw::DrawUniforms::new(&device);
    let mut geometry = PackEntities::new(&device, &layout.layout);
    // A flag face, its base colour and one pattern, then a second banner's flag.
    let pattern = super::super::BANNER_PATTERN;
    let cpu: Vec<Vertex> = [0, pattern, pattern, 0]
        .into_iter()
        .flat_map(|layer| {
            [0; 4].map(|_| Vertex {
                layer,
                ..bytemuck::Zeroable::zeroed()
            })
        })
        .collect();
    let span = |start, id| EntitySpan {
        start,
        id,
        stage: render_stage("BLOCK_ENTITIES"),
        ..Default::default()
    };
    let spans = [span(0, 1), span(12, 2)];
    let mut rest = Vec::new();
    let mut draws = |drawn| {
        geometry.prepare(
            &device,
            &queue,
            &layout.layout,
            &cpu,
            &spans,
            drawn,
            ([0.; 4], [1; 2]),
            Casters::default(),
            &mut rest,
            None,
            (&[], &[]),
        );
        (geometry.draws.iter())
            .map(|d| (d.program, d.base, d.quads, d.no_depth_write))
            .collect::<Vec<_>>()
    };
    let mut legacy = [true; PROGRAMS];
    legacy[BLOCK_TRANSLUCENT] = false;
    assert_eq!(
        draws(legacy),
        [
            (BLOCK, 0, 1, false),
            (BLOCK, 4, 2, true),
            (BLOCK, 12, 1, false)
        ]
    );
    assert_eq!(
        draws([true; PROGRAMS]),
        [
            (BLOCK, 0, 1, false),
            (BLOCK_TRANSLUCENT, 4, 2, false),
            (BLOCK, 12, 1, false)
        ]
    );
    assert!(rest.is_empty());
}

#[test]
fn posed_and_cpu_draws_keep_offsets_uniforms_and_special_fallbacks() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let layout = super::super::pack_draw::DrawUniforms::new(&device);
    let mut geometry = PackEntities::new(&device, &layout.layout);
    let entity = |start, id| EntitySpan {
        start,
        id,
        stage: render_stage("ENTITIES"),
        ..Default::default()
    };
    let mut skin = SkinFrame {
        vertices: 12,
        spans: vec![
            entity(0, 40),
            EntitySpan {
                hidden: true,
                ..entity(4, 41)
            },
            EntitySpan {
                start: 8,
                id: 99,
                stage: render_stage("BLOCK_ENTITIES"),
                emissive: true,
                ..Default::default()
            },
        ],
        jobs: [1 | (2 << 16), 5, 0]
            .into_iter()
            .enumerate()
            .map(|(i, overlay)| SkinJob {
                dst: i as u32 * 4,
                count: 4,
                overlay,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let cpu = vec![
        Vertex {
            layer: 0,
            ..bytemuck::Zeroable::zeroed()
        };
        8
    ];
    let spans = [entity(4, 50)];
    let mut rest = Vec::new();
    let shadows = Casters {
        entities: true,
        blocks: true,
        ..Default::default()
    };
    geometry.prepare(
        &device,
        &queue,
        &layout.layout,
        &cpu,
        &spans,
        [true; PROGRAMS],
        ([0.; 4], [1; 2]),
        shadows,
        &mut rest,
        Some(&skin),
        (&[], &[]),
    );
    assert_eq!(rest.len(), 4, "untagged CPU prefix stays in Horizon's draw");
    assert_eq!(geometry.scratch.len(), 4, "only CPU geometry is uploaded");
    assert_eq!(
        geometry
            .draws
            .iter()
            .map(|d| (d.base, d.quads, d.pack, d.shadow))
            .collect::<Vec<_>>(),
        [
            (0, 1, true, true),
            (4, 1, false, true),
            (8, 1, true, true),
            (12, 1, true, true)
        ]
    );
    let slot = |i: usize| &geometry.uniforms[i * geometry.stride as usize..][..SLOT as usize];
    let word = |bytes: &[u8], at| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!((word(slot(0), 4), word(slot(0), 8)), (40, 0));
    assert_eq!((word(slot(1), 4), word(slot(1), 8)), (41, 0));
    assert_eq!((word(slot(2), 4), word(slot(2), 8)), (0, 99));
    assert_eq!((word(slot(3), 4), word(slot(3), 8)), (50, 0));
    let hurt: &[f32] = bytemuck::cast_slice(&slot(0)[16..32]);
    assert_eq!(&hurt[..3], &[1.0, 0.0, 0.0]);
    assert!((hurt[3] - 77.0 / 255.0).abs() < 1e-6);
    let flash: &[f32] = bytemuck::cast_slice(&slot(1)[16..32]);
    assert_eq!(&flash[..3], &[1.0, 1.0, 1.0]);
    assert!((flash[3] - 192.0 / 255.0).abs() < 1e-6);
    assert_eq!(word(slot(2), 0), render_stage("BLOCK_ENTITIES") as i32);

    let mut special = cpu.clone();
    special[4..].iter_mut().for_each(|v| v.layer = 2);
    geometry.prepare(
        &device,
        &queue,
        &layout.layout,
        &special,
        &spans,
        [true; PROGRAMS],
        ([0.; 4], [1; 2]),
        shadows,
        &mut rest,
        None,
        (&[], &[]),
    );
    assert!(geometry.draws.is_empty());
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&rest),
        bytemuck::cast_slice::<_, u8>(&special)
    );

    // Culling can retain hidden jobs for a pack whose entity caster is absent.
    // The compute output must still fit, even though no visible/shadow draw uses it.
    skin.vertices = 5000;
    skin.jobs.truncate(1);
    skin.jobs[0].count = 5000;
    skin.spans = vec![EntitySpan {
        hidden: true,
        ..entity(0, 60)
    }];
    geometry.prepare(
        &device,
        &queue,
        &layout.layout,
        &[],
        &[],
        [false; PROGRAMS],
        ([0.; 4], [1; 2]),
        Casters::default(),
        &mut rest,
        Some(&skin),
        (&[], &[]),
    );
    assert!(geometry.draws.is_empty());
    assert!(geometry.skin_target().size() >= 5000 * 44);
}
