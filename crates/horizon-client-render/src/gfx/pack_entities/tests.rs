use super::*;

#[test]
fn destroy_stage_uses_the_pack_only_when_a_program_is_available() {
    let destroy = EntitySpan {
        stage: render_stage("DESTROY"),
        ..Default::default()
    };
    assert!(drawn_by_pack(&destroy, [true; PROGRAMS]).is_some());
    assert_eq!(drawn_by_pack(&destroy, [false; PROGRAMS]), None);
}

#[test]
fn runs_split_the_list_between_pack_and_horizon() {
    let v = |layer| Vertex {
        layer,
        ..bytemuck::Zeroable::zeroed()
    };
    let span = |start, stage: &str, id| EntitySpan {
        start,
        stage: render_stage(stage),
        id,
        ..Default::default()
    };
    let spans = [
        span(2, "ENTITIES", 7),
        span(5, "PARTICLES", 0),
        span(6, "BLOCK_ENTITIES", 9),
    ];
    let ranges: Vec<_> = runs(10, &spans).map(|(_, r)| r).collect();
    assert_eq!(ranges, [2..5, 5..6, 6..10]);
    let all = [true; PROGRAMS];
    assert_eq!(drawn_by_pack(&spans[0], all), Some(ENTITY));
    assert_eq!(drawn_by_pack(&spans[1], all), Some(PARTICLE));
    assert_eq!(
        drawn_by_pack(
            &spans[1],
            [true, true, true, false, true, true, false, false]
        ),
        None
    );
    assert_eq!(
        drawn_by_pack(
            &spans[2],
            [true, false, true, true, true, true, false, false]
        ),
        None
    );
    assert_eq!(drawn_by_pack(&spans[2], all), Some(BLOCK));
    let shadow = EntitySpan {
        translucent: true,
        ..spans[0]
    };
    assert_eq!(drawn_by_pack(&shadow, all), Some(TRANSLUCENT));
    assert_eq!(drawn_by_pack(&span(0, "DESTROY", 0), all), Some(DESTROY));
    // A beacon beam's quads stay Horizon's.
    assert!(plain(&[v(0), v(0), v(0), v(0), v(1)]));
    assert!(!plain(&[v(0), v(0), v(0), v(0), v(6)]));
    assert_eq!(entity_color(1)[0], 1.0);
    assert!((entity_color(1)[3] - (1.0 - 178.0 / 255.0)).abs() < 1e-6);
    assert_eq!(entity_color(0), [0.0; 4]);
    // The shadow pass: entities, the player alone, block entities, those that emit light.
    let all = Casters {
        entities: true,
        blocks: true,
        ..Default::default()
    };
    let player = EntitySpan {
        player: true,
        ..spans[0]
    };
    let lit = EntitySpan {
        emissive: true,
        ..spans[2]
    };
    assert!(all.cast(&spans[0], ENTITY) && all.cast(&spans[2], BLOCK));
    assert!(!all.cast(&spans[1], PARTICLE));
    let some = Casters {
        only_player: true,
        only_lit: true,
        ..all
    };
    assert!(!some.cast(&spans[0], ENTITY) && some.cast(&player, ENTITY));
    assert!(!some.cast(&spans[2], BLOCK) && some.cast(&lit, BLOCK));
}
