use super::*;

#[test]
fn optional_variants_split_contiguous_materials_without_guessing_from_alpha() {
    let mut vertices = Vec::new();
    for layer in [
        0,
        super::super::OIT_ENTITY,
        0,
        super::super::TRANSLUCENT_PARTICLE_OVERLAY,
        0,
    ] {
        vertices.extend(
            [Vertex {
                layer: layer | 3 << 16,
                color: 0x40808080,
                ..bytemuck::Zeroable::zeroed()
            }; 4],
        );
    }
    let spans = [
        EntitySpan {
            stage: render_stage("BLOCK_ENTITIES"),
            id: 71,
            ..Default::default()
        },
        EntitySpan {
            start: 8,
            stage: render_stage("PARTICLES"),
            ..Default::default()
        },
    ];
    let collect = |drawn| {
        material_runs(&vertices, &spans, drawn)
            .map(|(_, range, p)| (range, p))
            .collect::<Vec<_>>()
    };
    let mut legacy = [true; PROGRAMS];
    legacy[BLOCK_TRANSLUCENT] = false;
    legacy[PARTICLE_TRANSLUCENT] = false;
    assert_eq!(
        collect(legacy),
        [(0..8, Some(BLOCK)), (8..20, Some(PARTICLE))]
    );
    assert_eq!(
        collect([true; PROGRAMS]),
        [
            (0..4, Some(BLOCK)),
            (4..8, Some(BLOCK_TRANSLUCENT)),
            (8..12, Some(PARTICLE)),
            (12..16, Some(PARTICLE_TRANSLUCENT)),
            (16..20, Some(PARTICLE)),
        ]
    );
    let casters = Casters {
        blocks: true,
        ..Default::default()
    };
    assert!(casters.cast(&spans[0], BLOCK_TRANSLUCENT));
    assert_eq!(shadow_program(BLOCK_TRANSLUCENT), BLOCK);
    assert!(!casters.cast(&spans[1], PARTICLE_TRANSLUCENT));
}

/// A slime's outer cube (`RenderTypes.entityTranslucent`) blends over its core with the pack's
/// translucent entity program, and still casts the shadow a name tag doesn't.
#[test]
fn an_entitys_blended_layers_take_the_translucent_entity_program() {
    // One slime (its core, then its outer cube), then a zombie.
    let vertices: Vec<Vertex> = [0, super::super::OIT_ENTITY, 0]
        .into_iter()
        .flat_map(|layer| {
            [Vertex {
                layer,
                ..bytemuck::Zeroable::zeroed()
            }; 4]
        })
        .collect();
    let entity = |start, id| EntitySpan {
        start,
        id,
        stage: render_stage("ENTITIES"),
        ..Default::default()
    };
    let spans = [entity(0, 7), entity(8, 9)];
    let runs = |drawn| {
        material_runs(&vertices, &spans, drawn)
            .map(|(span, range, program)| (span.id, range, program))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        runs([true; PROGRAMS]),
        [
            (7, 0..4, Some(ENTITY)),
            (7, 4..8, Some(TRANSLUCENT)),
            (9, 8..12, Some(ENTITY)),
        ]
    );
    let mut opaque_only = [true; PROGRAMS];
    opaque_only[TRANSLUCENT] = false;
    assert_eq!(
        runs(opaque_only),
        [(7, 0..8, Some(ENTITY)), (9, 8..12, Some(ENTITY))]
    );
    let casters = Casters {
        entities: true,
        ..Default::default()
    };
    let name_tag = EntitySpan {
        translucent: true,
        ..spans[0]
    };
    assert!(casters.cast(&spans[0], TRANSLUCENT));
    assert_eq!(shadow_program(TRANSLUCENT), ENTITY);
    assert!(!casters.cast(&name_tag, TRANSLUCENT));
}

#[test]
fn one_entity_can_mix_hurt_glint_and_plain_draws_even_without_a_translucent_program() {
    let glint = crate::overlay::HURT_ARMOR_GLINT;
    assert_eq!(entity_color(glint), entity_color(1));
    let blend = super::super::OIT_ENTITY;
    let vertices: Vec<_> = [0, 1, glint | (3 << 16), 8, glint | blend, blend, glint]
        .into_iter()
        .flat_map(|layer| {
            [Vertex {
                layer,
                ..bytemuck::Zeroable::zeroed()
            }; 4]
        })
        .collect();
    let spans = [EntitySpan {
        stage: render_stage("ENTITIES"),
        ..Default::default()
    }];
    let runs = |translucent| {
        let mut drawn = [true; PROGRAMS];
        drawn[TRANSLUCENT] = translucent;
        material_runs(&vertices, &spans, drawn)
            .map(|(_, range, program)| (range, program))
            .collect::<Vec<_>>()
    };
    // Both blended quads use the same program, but only the first is hurt.
    assert_eq!(
        runs(true),
        [
            (0..4, Some(ENTITY)),
            (4..16, Some(ENTITY)),
            (16..20, Some(TRANSLUCENT)),
            (20..24, Some(TRANSLUCENT)),
            (24..28, Some(ENTITY)),
        ]
    );
    assert_eq!(
        runs(false),
        [
            (0..4, Some(ENTITY)),
            (4..20, Some(ENTITY)),
            (20..24, Some(ENTITY)),
            (24..28, Some(ENTITY)),
        ]
    );
}
