use super::{
    BlockShapes, StateValues,
    tests::{MANIFEST_TEXT, hmod},
};
use std::collections::BTreeMap;

#[test]
fn declared_shapes_accept_arbitrary_box_counts_and_reject_nonfinite() {
    let many = BlockShapes(StateValues {
        property: String::new(),
        properties: vec![],
        values: BTreeMap::new(),
        default: Some(vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]; 100]),
    });
    assert!(many.check().is_ok());
    let mut nonfinite = many;
    nonfinite.default = Some(vec![[f64::NAN; 6]]);
    assert!(nonfinite.check().is_err());
}

#[test]
fn declared_waterlogged_property_must_be_boolean() {
    let ok = hmod(
        "waterlogged-bool",
        MANIFEST_TEXT,
        &[(
            "data/ruby/horizon/block/a.json",
            br#"{"template":"minecraft:stone","state_properties":{"waterlogged":{"type":"boolean"}}}"#,
        )],
    );
    assert!(ok.is_ok(), "boolean waterlogged should be accepted: {ok:?}");
    let err = hmod(
        "waterlogged-enum",
        MANIFEST_TEXT,
        &[(
            "data/ruby/horizon/block/a.json",
            br#"{"template":"minecraft:stone","state_properties":{"waterlogged":{"type":"enum","values":["false","true"]}}}"#,
        )],
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("waterlogged"),
        "error should name waterlogged: {err}"
    );
}
