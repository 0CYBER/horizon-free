#[test]
fn frame_model_reads_resolved_resources_without_files() {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        ("assets/minecraft/models/block/item_frame.json".into(), Resource::bytes(br##"{"textures":{"x":"example:block/frame"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"north":{"texture":"#x"}}}]}"##.to_vec())),
    ]));
    let model = super::bake_frame(&source, "item_frame");
    assert_eq!(model.len(), 1);
    assert_eq!(model[0].2, "example:block/frame");
}

#[test]
fn prepared_frame_quads_match_uncached_transform_across_all_facings() {
    use horizon_client::hud::Rect;
    use horizon_client::mesher::Vertex;
    let model: super::FrameModel = vec![
        (
            [
                [0.125, 0.125, 0.9375],
                [0.875, 0.125, 0.9375],
                [0.875, 0.875, 0.9375],
                [0.125, 0.875, 0.9375],
            ],
            [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            "block/oak_planks".into(),
        ),
        (
            [
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 1.0],
                [1.0, 1.0, 1.0],
                [0.0, 1.0, 1.0],
            ],
            [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            "block/missing_in_atlas".into(),
        ),
    ];
    let mut sprites = std::collections::HashMap::new();
    sprites.insert(
        "block/oak_planks".into(),
        Rect {
            u0: 0.125,
            v0: 0.25,
            u1: 0.375,
            v1: 0.5,
            w: 16,
            h: 16,
        },
    );
    let camera = glam::DVec3::new(128.25, 63.5, -256.75);
    let pos = [140i32, 68, -240];
    let origin = glam::DVec3::new(
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]) + 0.5,
        f64::from(pos[2]) + 0.5,
    ) - camera;
    let steps = [
        [0, -1, 0],
        [0, 1, 0],
        [0, 0, -1],
        [0, 0, 1],
        [-1, 0, 0],
        [1, 0, 0],
    ];
    for facing in 0u8..6 {
        let s = steps[usize::from(facing)];
        let (x_rot, y_rot) = if s[1] == 0 {
            let to_y = match facing {
                3 => 0.0,
                4 => 90.0,
                2 => 180.0,
                _ => 270.0,
            };
            (0.0f64, 180.0f64 - to_y)
        } else {
            (-90.0 * f64::from(s[1]), 180.0)
        };
        let pose = glam::DMat4::from_translation(origin)
            * glam::DMat4::from_rotation_x(x_rot.to_radians())
            * glam::DMat4::from_rotation_y(y_rot.to_radians());
        let mut expected = Vec::new();
        for (corners, uv, sprite) in &model {
            let Some(r) = sprites.get(sprite) else {
                continue;
            };
            let at = corners.map(|c| {
                pose.transform_point3(glam::DVec3::new(
                    f64::from(c[0]) - 0.5,
                    f64::from(c[1]) - 0.5,
                    f64::from(c[2]) - 0.5,
                ))
            });
            let n = (at[1] - at[0]).cross(at[2] - at[0]).normalize_or_zero();
            let normal = [0, 1, 2].map(|k| (n[k].clamp(-1.0, 1.0) * 127.0) as i8);
            let mapped_uv = uv.map(|[u, v]| [r.u0 + u * (r.u1 - r.u0), r.v0 + v * (r.v1 - r.v0)]);
            for (p, uv) in at.into_iter().zip(mapped_uv) {
                expected.push(Vertex {
                    normal: [normal[0], normal[1], normal[2], -127],
                    pos: p.as_vec3().to_array(),
                    uv,
                    layer: 0,
                    color: 0xFFFF_FFFF,
                    light: 0x00F0_00F0,
                    glint_uv: [0.0, 0.0],
                });
            }
        }

        let prepared = super::prepare_frame_quads(
            &model,
            usize::from(facing),
            super::frame_facing_rotations()[usize::from(facing)],
            &sprites,
        );
        let mut actual = Vec::new();
        for q in &prepared {
            for (corner, uv) in q.corners.into_iter().zip(q.uv) {
                actual.push(Vertex {
                    normal: q.normal,
                    pos: (origin + corner).as_vec3().to_array(),
                    uv,
                    layer: 0,
                    color: 0xFFFF_FFFF,
                    light: 0x00F0_00F0,
                    glint_uv: [0.0, 0.0],
                });
            }
        }
        assert_eq!(actual.len(), expected.len(), "facing {facing}");
        for (i, (a, e)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(a.pos, e.pos, "facing {facing} vert {i} pos");
            assert_eq!(a.uv, e.uv, "facing {facing} vert {i} uv");
            assert_eq!(a.normal, e.normal, "facing {facing} vert {i} normal");
            assert_eq!(a.layer, e.layer, "facing {facing} vert {i} layer");
            assert_eq!(a.color, e.color, "facing {facing} vert {i} color");
            assert_eq!(a.light, e.light, "facing {facing} vert {i} light");
        }
    }
}

#[test]
fn prepared_frame_cache_invalidates_on_pack_reload_generation() {
    use horizon_client::hud::Rect;
    let model: super::FrameModel = vec![(
        [
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
        ],
        [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        "block/frame".into(),
    )];
    let mut sprites_v1 = std::collections::HashMap::new();
    sprites_v1.insert(
        "block/frame".into(),
        Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.5,
            v1: 0.5,
            w: 16,
            h: 16,
        },
    );
    let key_v1 = super::PreparedFrameCacheKey {
        pack_generation: 1,
        sprites_ptr: std::ptr::from_ref(&sprites_v1) as usize,
        sprites_len: sprites_v1.len(),
        models: [(model.as_ptr() as usize, model.len()); 4],
    };
    let mut cache = super::PreparedFrameCache::new(key_v1);
    assert_eq!(cache.quads(0, 3, &model, &sprites_v1)[0].uv[2], [0.5, 0.5]);

    let mut sprites_v2 = std::collections::HashMap::new();
    sprites_v2.insert(
        "block/frame".into(),
        Rect {
            u0: 0.5,
            v0: 0.5,
            u1: 1.0,
            v1: 1.0,
            w: 16,
            h: 16,
        },
    );
    let key_v2 = super::PreparedFrameCacheKey {
        pack_generation: 2,
        sprites_ptr: std::ptr::from_ref(&sprites_v2) as usize,
        sprites_len: sprites_v2.len(),
        models: [(model.as_ptr() as usize, model.len()); 4],
    };
    assert_ne!(cache.key, key_v2);
    let mut reloaded = super::PreparedFrameCache::new(key_v2);
    assert_eq!(
        reloaded.quads(0, 3, &model, &sprites_v2)[0].uv[2],
        [1.0, 1.0]
    );
}
#[test]
fn fixed_item_axes_keep_facing_depth_and_signed_rotations() {
    use glam::{DMat4, DVec3};
    let origins = [
        DVec3::new(1.25, -0.4375, -0.5),
        DVec3::new(-1023.991, 71.6, 0.001),
        DVec3::ZERO,
    ];
    for facing in 0..6 {
        for rotation in -8_i8..=8 {
            for invisible in [false, true] {
                let depth = if invisible { 0.5 } else { 0.4375 };
                for origin in origins {
                    let pose = DMat4::from_translation(origin)
                        * super::frame_facing_rotations()[facing]
                        * DMat4::from_translation(DVec3::Z * depth)
                        * DMat4::from_rotation_z((f64::from(rotation) * 45.0).to_radians())
                        * DMat4::from_scale(DVec3::splat(0.5));
                    assert_eq!(
                        super::frame_item_pose(origin, facing, rotation, invisible),
                        pose.as_mat4()
                    );
                }
            }
        }
    }
}
