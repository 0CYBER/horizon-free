use super::noai_refill_air;
#[test]
fn noai_refill_keeps_air_loaded_above_the_maximum() {
    assert_eq!(noai_refill_air(301, 300), 301);
    assert_eq!(noai_refill_air(6001, 6000), 6001);
    assert_eq!(noai_refill_air(7000, 6000), 7000);
}
#[test]
fn noai_refill_adds_four_up_to_the_maximum_only() {
    assert_eq!(noai_refill_air(100, 300), 104);
    assert_eq!(noai_refill_air(299, 300), 300);
    assert_eq!(noai_refill_air(300, 300), 300);
    assert_eq!(noai_refill_air(5999, 6000), 6000);
    assert_eq!(noai_refill_air(-19, 300), -15);
}
