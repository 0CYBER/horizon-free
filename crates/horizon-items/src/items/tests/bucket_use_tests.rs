use super::*;
#[test]
fn every_filled_bucket_has_the_native_content_and_sound() {
    use horizon_world::level::BucketContent as C;
    assert_eq!(
        bucket_contents("minecraft:powder_snow_bucket"),
        Some((C::Powder, "minecraft:item.bucket.empty_powder_snow", None))
    );
    assert_eq!(
        bucket_contents("minecraft:tadpole_bucket"),
        Some((
            C::MobWater,
            "minecraft:item.bucket.empty_tadpole",
            Some("tadpole")
        ))
    );
    assert_eq!(
        bucket_contents("minecraft:sulfur_cube_bucket"),
        Some((
            C::Nothing,
            "minecraft:item.bucket.empty_sulfur_cube",
            Some("sulfur_cube")
        ))
    );
    for id in ["cod", "salmon", "pufferfish", "tropical_fish", "axolotl"] {
        assert!(bucket_contents(&format!("minecraft:{id}_bucket")).is_some());
    }
    assert!(bucket_contents("minecraft:bucket").is_none());
    assert!(bucket_contents("minecraft:milk_bucket").is_none());
}
