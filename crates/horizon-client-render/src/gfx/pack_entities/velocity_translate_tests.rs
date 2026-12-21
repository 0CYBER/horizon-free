/// A pack that reads `at_velocity` translates with the entity inputs (which read the
/// previous view and last frame's vertices) and with the hand's (which read zero).
#[test]
fn a_pack_reading_at_velocity_translates_for_entities_and_the_hand() {
    let dir = std::env::temp_dir().join(format!("hz-at-velocity-{}", std::process::id()));
    let shaders = dir.join("shaders");
    std::fs::create_dir_all(&shaders).unwrap();
    std::fs::write(
        shaders.join("gbuffers_entities.vsh"),
        "#version 120\nattribute vec3 at_velocity;\nvarying vec3 v;\n\
             void main() {\n    gl_Position = ftransform();\n    v = at_velocity;\n}\n",
    )
    .unwrap();
    std::fs::write(
        shaders.join("gbuffers_entities.fsh"),
        "#version 120\nvarying vec3 v;\nvoid main() {\n    gl_FragData[0] = vec4(v, 1.0);\n}\n",
    )
    .unwrap();
    let pack = horizon_shaders::Pack::open(&dir).unwrap();
    let m = horizon_shaders::Macros::standard();
    let vsh = horizon_shaders::preprocess(&pack, "gbuffers_entities.vsh", &m);
    let fsh = horizon_shaders::preprocess(&pack, "gbuffers_entities.fsh", &m);
    for (who, inputs) in [
        ("entities", super::inputs()),
        ("hand", super::super::pack_hand::inputs()),
    ] {
        let p = horizon_shaders::translate_gbuffers(
            &vsh,
            &fsh,
            horizon_shaders::Target::Buffers,
            &inputs,
        )
        .unwrap_or_else(|e| panic!("{who}: {e:?}"));
        let previous = p
            .interface
            .uniforms
            .iter()
            .any(|u| u.name == "gbufferPreviousModelView");
        assert_eq!(
            previous,
            who == "entities",
            "{who}: previous view in the block"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
