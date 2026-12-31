use super::container_slots;

/// `SlotRanges`: `contents` is id 0, `container.N` and `hotbar.N` id N and `inventory.N` id 9 + N;
/// `ContainerEntity.getChestVehicleSlot` takes an id below the container's size.
#[test]
fn slot_names_reach_a_vehicles_container_by_their_vanilla_ids() {
    let slots = |name, size| container_slots(name, size).collect::<Vec<_>>();
    assert_eq!(slots("contents", 27), [0]);
    assert_eq!(slots("container.26", 27), [26]);
    assert_eq!(slots("hotbar.3", 27), [3]);
    assert_eq!(slots("inventory.0", 27), [9]);
    assert_eq!(slots("inventory.*", 27), (9..27).collect::<Vec<_>>());
    // A hopper minecart has five slots, a plain boat none.
    assert_eq!(slots("container.*", 5), [0, 1, 2, 3, 4]);
    assert!(slots("inventory.0", 5).is_empty());
    assert!(slots("container.*", 0).is_empty());
    assert!(slots("weapon.mainhand", 27).is_empty());
}
