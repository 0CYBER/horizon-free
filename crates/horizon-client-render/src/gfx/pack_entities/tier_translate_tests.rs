/// A pack's entity and hand programs may read `horizonTier`, the overlay's HDR tier.
#[test]
fn a_pack_reading_horizon_tier_translates_for_entities_and_the_hand() {
    let dir = std::env::temp_dir().join(format!("hz-entity-tier-{}", std::process::id()));
    let shaders = dir.join("shaders");
    std::fs::create_dir_all(&shaders).unwrap();
    std::fs::write(
        shaders.join("gbuffers_entities.vsh"),
        "#version 120\nattribute float horizonTier;\nvarying float t;\n\
             void main() {\n    gl_Position = ftransform();\n    t = horizonTier;\n}\n",
    )
    .unwrap();
    std::fs::write(
        shaders.join("gbuffers_entities.fsh"),
        "#version 120\nvarying float t;\nvoid main() {\n    gl_FragData[0] = vec4(t);\n}\n",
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
        let attribute = inputs.attributes.iter().find(|a| a.0 == "horizonTier");
        assert!(attribute.is_some(), "{who}");
        horizon_shaders::translate_gbuffers(&vsh, &fsh, horizon_shaders::Target::Buffers, &inputs)
            .unwrap_or_else(|e| panic!("{who}: {e:?}"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
