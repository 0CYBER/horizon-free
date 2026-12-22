use super::*;

/// The faces of one block at `at` (section-relative), each with its own layer:
/// 0 +X, 1 -X, 2 +Y (up), 3 -Y (down), 4 +Z, 5 -Z; counter-clockwise from outside.
fn block(at: [f32; 3]) -> Vec<TerrainVertex> {
    let [x, y, z] = at;
    let (a, b, c) = (x + 1.0, y + 1.0, z + 1.0);
    [
        [[a, y, z], [a, b, z], [a, b, c], [a, y, c]],
        [[x, y, z], [x, y, c], [x, b, c], [x, b, z]],
        [[x, b, z], [x, b, c], [a, b, c], [a, b, z]],
        [[x, y, z], [a, y, z], [a, y, c], [x, y, c]],
        [[x, y, c], [a, y, c], [a, b, c], [x, b, c]],
        [[x, y, z], [x, b, z], [a, b, z], [a, y, z]],
    ]
    .into_iter()
    .enumerate()
    .flat_map(|(layer, q)| q.map(|p| TerrainVertex::new(p, [0.0; 2], layer as u16, 0, 0)))
    .collect()
}

/// The layers (faces) of the quads the shadow pass draws of `solid`.
fn drawn(view: &external::ShadowView, origin: [f32; 3]) -> Vec<u16> {
    let mut solid = block([7.0, 7.0, 7.0]);
    let sides = crate::mesher::sort_tinted(&mut solid, &mut Vec::new());
    let mut layers = Vec::new();
    shadow_runs(&sides, view, origin, Quads::All, |first, quads| {
        for q in first..first + quads {
            layers.push(solid[q as usize * 4].layer);
        }
    });
    layers.sort_unstable();
    layers
}

fn view(every_face: bool) -> external::ShadowView {
    external::ShadowView {
        cull: Mat4::IDENTITY,
        light: Vec3::Y,
        distance: None,
        unculled: None,
        every_face,
        view_casters: true,
        depth_planes: false,
    }
}

/// Iris 1.11.7's shadow map holds faces turned away from the light (#9033): the block's
/// bottom face, under a sun straight above, is drawn too.
#[test]
fn the_shadow_pass_draws_faces_turned_away_from_the_light() {
    // A section 32 blocks under the camera.
    let origin = [-8.0, -40.0, -8.0];
    assert_eq!(drawn(&view(true), origin), [0, 1, 2, 3, 4, 5]);
    // Horizon's own packs keep drawing only what can face the light: no bottom face.
    assert!(!drawn(&view(false), origin).contains(&3));
}
