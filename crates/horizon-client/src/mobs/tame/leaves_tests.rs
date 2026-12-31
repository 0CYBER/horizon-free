use super::*;
use crate::mobs::villager_brain::test_world::Fixture;

/// `TamableAnimal.canTeleportTo` refuses a `LeavesBlock`, whatever its id says.
#[test]
fn a_walking_pet_keeps_off_leaves_by_their_class_not_their_id() {
    let fx = Fixture::new();
    let at = Vec3::new(0.5, 64.0, 0.5);
    for (name, classes, wolf, parrot) in [
        ("demo:canopy", &["LeavesBlock"][..], false, true),
        ("demo:pressed_leaves", &[], true, true),
    ] {
        let facts = fx.facts_as("minecraft:stone", name, classes);
        let mut w = fx.mob_world(&[], 0, 0);
        w.facts = &facts;
        for (flies, lands) in [(false, wolf), (true, parrot)] {
            let pet = PetTeleport {
                half: 0.3,
                height: 0.85,
                flies,
            };
            let landing = pet.landing(&w, at, [[0, 0, 0]]);
            assert_eq!(landing, lands.then_some(at), "{name}, flies: {flies}");
        }
    }
}
