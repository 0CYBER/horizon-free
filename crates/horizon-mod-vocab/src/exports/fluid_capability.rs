mod __private {
    // hidden: game-side fluid ingredient parser backed by current registry and tags
    pub use crate::block::fluid_capability::parse_fluid_ingredient;
}
pub use block::fluid_capability::{
    FLUIDS, FluidIngredient, FluidIngredientError, FluidResource, FluidStack, ITEM_FLUIDS,
    SizedFluidIngredient,
};
pub use item::item_component_handlers::{
    ItemComponentEnergy, ItemComponentFluidTank, ItemComponentHandler,
};
