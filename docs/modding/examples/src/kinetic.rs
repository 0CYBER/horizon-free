//! The motor, shaft and load in the kinetic network guide.
// ANCHOR: shaft_line
use mod_api::{Direction, FixedKineticHandler, KINETIC, KineticNode, Registrar};

pub fn register_machines(r: &mut dyn Registrar) {
    let shaft = KineticNode::shaft(Direction::East);
    for (name, node) in [
        ("minecraft:gold_block", shaft.generating(16.0, 10.0)),
        ("minecraft:iron_block", shaft),
        ("minecraft:copper_block", shaft.consuming(6.0)),
    ] {
        let block = r.block_key(name);
        r.block_capability(&KINETIC, &block, move |_, _, _, _| {
            Some(Box::new(FixedKineticHandler::new(node)))
        });
    }
}
// ANCHOR_END: shaft_line
