use super::*;
#[test]
fn bucket_axolotl_uses_aquatic_not_generic_land_ai() {
    assert_eq!(family(Species::Axolotl), Family::Aquatic);
}
