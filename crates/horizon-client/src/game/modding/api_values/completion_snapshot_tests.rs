use super::*;
#[test]
fn completion_round_trip_keeps_range_tooltip_and_numeric_order() {
    let source = horizon_client_core::suggestion::Suggestion {
        range: (4, 7),
        text: "42".into(),
        tooltip: Some("count".into()),
        int_value: Some(42),
    };
    let mut api = source.try_into_api().unwrap();
    api.text = "43".into();
    api.int_value = Some(43);
    let engine = api
        .try_into_engine(&Items::for_tests(Default::default()))
        .unwrap();
    assert_eq!(engine.range, (4, 7));
    assert_eq!(engine.tooltip.as_deref(), Some("count"));
    assert_eq!(engine.int_value, Some(43));
    assert_eq!(engine.apply("foo 123 bar"), "foo 43 bar");
    assert_eq!(source.text, "42");
}
