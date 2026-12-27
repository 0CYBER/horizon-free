use super::*;

/// `CampfireBlockEntity.cooldownTick` clamps with `Mth.clamp(progress, 0,
/// cookingTime)` = `min(max(progress, 0), cookingTime)`. A cooking time a
/// command saved as negative answers itself, where `i32::clamp` (which
/// needs min <= max) would panic.
#[test]
fn a_negative_cooking_time_cools_to_itself() {
    let mut c = Campfire::default();
    c.progress[0] = 5;
    c.total[0] = -1;
    assert!(c.cooldown_tick());
    assert_eq!(
        c.progress[0], -1,
        "Mth.clamp(3, 0, -1) is -1, as vanilla answers"
    );
}
