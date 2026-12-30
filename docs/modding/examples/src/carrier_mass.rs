//! Compiled example for previewing a moving structure.
// ANCHOR: weigh_frame
use mod_api::{BlockKey, CarrierMass, CarrierMassError, CarrierSelection, LevelRef, ServerHost};

pub fn weigh_frame(
    host: &dyn ServerHost,
    level: LevelRef,
    cells: Vec<[i32; 3]>,
    stone: BlockKey,
    gold: BlockKey,
) -> Result<CarrierMass, CarrierMassError> {
    let selection = CarrierSelection::new(cells, vec![(stone, 3.0), (gold, 9.0)])?;
    level.carrier_mass(host, &selection)
}
// ANCHOR_END: weigh_frame
