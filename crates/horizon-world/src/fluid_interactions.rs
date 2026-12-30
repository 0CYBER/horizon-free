//! What two touching blocks make of a fluid, as mods declare it
//! (`data/<id>/horizon/fluid_interaction/`): NeoForge's `FluidInteractionRegistry`, keyed by the
//! fluid that reacts, with a reaction for flowing down as well. Vanilla's own reactions are code
//! (`level/fluids.rs`) and come first.
use std::sync::{PoisonError, RwLock};

/// How the source fluid touches the other block, and so which of the two cells changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluidContact {
    /// Beside or above the source fluid (`LiquidBlock.POSSIBLE_FLOW_DIRECTIONS`): the source
    /// fluid's own block changes.
    Side,
    /// Below the source fluid, which would flow there: the block below changes.
    Down,
}

/// What the source fluid touches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FluidNeighbour {
    /// A fluid, by its source's id: still or flowing.
    Fluid(String),
    /// A block that is no fluid, in any state.
    Block(String),
}

/// One declared reaction. Ids are resolved when the block tables load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluidInteraction {
    /// The fluid that reacts, by its source's id.
    pub source: String,
    pub contact: FluidContact,
    pub with: FluidNeighbour,
    /// The block the changed cell becomes, in its default state.
    pub result: String,
    /// What it becomes instead where the reacting fluid is not a source.
    pub flowing_result: Option<String>,
}

static DECLARED: RwLock<Vec<FluidInteraction>> = RwLock::new(Vec::new());

/// Replaces every declared reaction. Block tables loaded afterwards use them; call it after the
/// mods' fluids are registered. The caller has refused ambiguous and reserved ones.
pub fn set_fluid_interactions(interactions: Vec<FluidInteraction>) {
    *DECLARED.write().unwrap_or_else(PoisonError::into_inner) = interactions;
}

pub(crate) fn with_declared<T>(read: impl FnOnce(&[FluidInteraction]) -> T) -> T {
    read(&DECLARED.read().unwrap_or_else(PoisonError::into_inner))
}
