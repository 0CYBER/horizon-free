use super::{EntityState, solid_entity_supports_feet, vanilla_solid_entity_supports_feet};
use horizon_protocol::entity_data::Value;

fn state(kind: &str, position: [f64; 3], meta: Vec<(u8, i32, Value)>) -> EntityState {
    EntityState {
        kind: kind.into(),
        position,
        meta,
        ..Default::default()
    }
}

#[test]
fn vanilla_solid_entity_supports_feet_matches_can_be_collided_with() {
    let ghast = state("minecraft:happy_ghast", [10.0, 100.0, 20.0], vec![]);
    // Feet on the four-block top, overlapping the box (half 2.0 + player half 0.3).
    assert!(vanilla_solid_entity_supports_feet(
        &ghast,
        [10.0, 104.0, 20.0],
        0.6
    ));
    assert!(vanilla_solid_entity_supports_feet(
        &ghast,
        [12.2, 104.0, 22.2],
        0.6
    ));
    // Hovering above the top, sunk below it, or clear of the box is no support.
    assert!(!vanilla_solid_entity_supports_feet(
        &ghast,
        [10.0, 104.2, 20.0],
        0.6
    ));
    assert!(!vanilla_solid_entity_supports_feet(
        &ghast,
        [10.0, 103.8, 20.0],
        0.6
    ));
    assert!(!vanilla_solid_entity_supports_feet(
        &ghast,
        [12.4, 104.0, 20.0],
        0.6
    ));
    // A baby happy ghast is never collidable, and a dead one neither
    // (`HappyGhast.canBeCollidedWith`: `!isBaby() && isAlive()`).
    let baby = state(
        "minecraft:happy_ghast",
        [10.0, 100.0, 20.0],
        vec![(16, 0, Value::Bool(true))],
    );
    assert!(!vanilla_solid_entity_supports_feet(
        &baby,
        [10.0, 104.0, 20.0],
        0.6
    ));
    let dead_ghast = state(
        "minecraft:happy_ghast",
        [10.0, 100.0, 20.0],
        vec![(9, 0, Value::Float(0.0))],
    );
    assert!(!vanilla_solid_entity_supports_feet(
        &dead_ghast,
        [10.0, 104.0, 20.0],
        0.6
    ));

    let shulker = state("minecraft:shulker", [0.0, 80.0, 0.0], vec![]);
    assert!(vanilla_solid_entity_supports_feet(
        &shulker,
        [0.0, 81.0, 0.0],
        0.6
    ));
    assert!(vanilla_solid_entity_supports_feet(
        &shulker,
        [0.0, 81.5, 0.0],
        0.6
    ));
    let dead_shulker = state(
        "minecraft:shulker",
        [0.0, 80.0, 0.0],
        vec![(9, 0, Value::Float(0.0))],
    );
    assert!(!vanilla_solid_entity_supports_feet(
        &dead_shulker,
        [0.0, 81.0, 0.0],
        0.6
    ));

    // A boat is collidable as it stands (`AbstractBoat.canBeCollidedWith`).
    let boat = state("minecraft:oak_boat", [5.0, 70.0, 5.0], vec![]);
    assert!(vanilla_solid_entity_supports_feet(
        &boat,
        [5.0, 70.5625, 5.0],
        0.6
    ));
    assert!(!vanilla_solid_entity_supports_feet(
        &boat,
        [5.0, 70.7625, 5.0],
        0.6
    ));

    // No other entity overrides `canBeCollidedWith`.
    let zombie = state("minecraft:zombie", [0.0, 70.0, 0.0], vec![]);
    assert!(!vanilla_solid_entity_supports_feet(
        &zombie,
        [0.0, 71.95, 0.0],
        0.6
    ));
}

#[test]
fn solid_entity_supports_feet_covers_happy_ghast_shulker_boat_and_raft() {
    let ghast = state("minecraft:happy_ghast", [10.0, 100.0, 20.0], vec![]);
    assert!(solid_entity_supports_feet(&ghast, [10.0, 104.0, 20.0], 0.6));
    assert!(solid_entity_supports_feet(&ghast, [12.2, 104.0, 22.2], 0.6));
    assert!(!solid_entity_supports_feet(
        &ghast,
        [10.0, 106.0, 20.0],
        0.6
    ));
    assert!(!solid_entity_supports_feet(
        &ghast,
        [15.0, 104.0, 20.0],
        0.6
    ));
    // A baby happy ghast is never collidable (`HappyGhast.canBeCollidedWith`:
    // `!isBaby()`), even at the adult's top under lenient floating's reach.
    let baby = state(
        "minecraft:happy_ghast",
        [10.0, 100.0, 20.0],
        vec![(16, 0, Value::Bool(true))],
    );
    assert!(!solid_entity_supports_feet(&baby, [10.0, 104.0, 20.0], 0.6));
    // A dead happy ghast is never collidable either
    // (`HappyGhast.canBeCollidedWith`: `!isBaby() && isAlive()`), even at
    // the adult's top under lenient floating's reach.
    let dead_ghast = state(
        "minecraft:happy_ghast",
        [10.0, 100.0, 20.0],
        vec![(9, 0, Value::Float(0.0))],
    );
    assert!(!solid_entity_supports_feet(
        &dead_ghast,
        [10.0, 104.0, 20.0],
        0.6
    ));

    let shulker = state("minecraft:shulker", [0.0, 80.0, 0.0], vec![]);
    assert!(solid_entity_supports_feet(&shulker, [0.0, 81.0, 0.0], 0.6));
    assert!(solid_entity_supports_feet(&shulker, [0.0, 81.5, 0.0], 0.6));
    // A dead shulker is never collidable (`Shulker.canBeCollidedWith`
    // is `isAlive()`), even at its top under lenient floating's reach.
    let dead_shulker = state(
        "minecraft:shulker",
        [0.0, 80.0, 0.0],
        vec![(9, 0, Value::Float(0.0))],
    );
    assert!(!solid_entity_supports_feet(
        &dead_shulker,
        [0.0, 81.0, 0.0],
        0.6
    ));
    assert!(!solid_entity_supports_feet(&shulker, [0.0, 83.0, 0.0], 0.6));

    let boat = state("minecraft:oak_boat", [5.0, 70.0, 5.0], vec![]);
    assert!(solid_entity_supports_feet(&boat, [5.0, 70.5625, 5.0], 0.6));
    assert!(!solid_entity_supports_feet(&boat, [5.0, 73.0, 5.0], 0.6));

    let raft = state("minecraft:bamboo_chest_raft", [5.0, 70.0, 5.0], vec![]);
    assert!(solid_entity_supports_feet(&raft, [5.0, 70.5625, 5.0], 0.6));
    let zombie = state("minecraft:zombie", [0.0, 70.0, 0.0], vec![]);
    assert!(!solid_entity_supports_feet(&zombie, [0.0, 71.95, 0.0], 0.6));
}
