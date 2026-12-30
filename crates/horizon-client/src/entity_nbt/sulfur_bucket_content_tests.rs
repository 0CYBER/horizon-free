use super::*;
use crate::mobs::Species;

fn mob(species: Species, id: &str) -> Mob {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let ty = Arc::make_mut(&mut kind);
    ty.species = species;
    ty.id = id.into();
    Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
}

/// `MobBucketItem.spawn` → `SulfurCube.applyImplicitComponent`: a cube
/// released from its bucket wears the block the bucket recorded
/// (`minecraft:sulfur_cube_content`) as its body again (#17990).
#[test]
fn a_released_sulfur_cube_keeps_the_block_its_bucket_carried() {
    let mut cube = mob(Species::SulfurCube, "minecraft:sulfur_cube");
    cube.extra.set_body(Some("minecraft:oak_planks".into()));
    let mut bucket = crate::items::ItemStack::new("minecraft:sulfur_cube_bucket", 1);
    bucket.extra = Some(std::sync::Arc::new(bucket_components(&cube)));
    let bucket = item_from_nbt(&item_to_nbt(&bucket)).unwrap();

    let mut released = mob(Species::SulfurCube, "minecraft:sulfur_cube");
    apply_item_components(&mut released, &bucket);
    assert_eq!(released.extra.body_id(), Some("minecraft:oak_planks"));

    let empty = crate::items::ItemStack::new("minecraft:sulfur_cube_bucket", 1);
    let mut released = mob(Species::SulfurCube, "minecraft:sulfur_cube");
    apply_item_components(&mut released, &empty);
    assert_eq!(released.extra.body_id(), None, "a bucket without content");

    let mut cod = mob(Species::Cod, "minecraft:cod");
    apply_item_components(&mut cod, &bucket);
    assert_eq!(cod.extra.body_id(), None, "only a sulfur cube reads it");
}
