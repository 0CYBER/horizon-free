use super::*;
#[test]
fn crack_uvs_keep_a_full_sprite_and_decode_each_stage() {
    let mut vertices: Vec<Vertex> = [[-1.0, -1.0], [-1.0, 0.0], [0.0, 0.0], [0.0, -1.0]]
        .into_iter()
        .map(|uv| Vertex {
            uv,
            layer: 11,
            light: crate::breaking::stage_light([0.25, 0.5]),
            ..bytemuck::Zeroable::zeroed()
        })
        .collect();
    project_cracks(
        &mut vertices,
        [0.0, 0.0, 16.0 / 4096.0, 16.0 / 9216.0],
        [4096, 9216],
    );
    assert!(
        vertices
            .iter()
            .all(|v| v.layer == 0 && v.uv[0] >= 0.25 && v.uv[0] < 0.25 + 16.0 / 4096.0)
    );
    assert!((vertices[2].uv[0] - vertices[0].uv[0]) > 15.0 / 4096.0);
    assert!((vertices[1].uv[1] - vertices[0].uv[1]) > 15.0 / 9216.0);
}
