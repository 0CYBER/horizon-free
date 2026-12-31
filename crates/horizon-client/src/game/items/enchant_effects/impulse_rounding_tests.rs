#[test]
fn impulse_matches_pinned_joml_components() {
    let effect = serde_json::json!({"direction":[0,0,1],"coordinate_scale":[1,1,1],"magnitude":1});
    let v = super::look_impulse(&effect, 1, 45.0, 30.0);
    assert_eq!(
        [v.x, v.y, v.z],
        [-0.6123724579811096, -0.4999999701976776, 0.6123723983764648]
    );
}
