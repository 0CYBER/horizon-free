//! The provider enums as the published SDKs have them, written out by hand.
use crate::wire::{Wire, layouts_of};
use crate::*;
use std::sync::Arc;

type Block<T> = Arc<dyn BlockCapabilityProvider<T>>;
type Item<T> = Arc<dyn ItemCapabilityProvider<T>>;
type Entity<T, C> = Arc<dyn EntityCapabilityProvider<T, C>>;

/// c666da0ce8.
#[allow(dead_code)]
mod v3 {
    use super::*;
    #[derive(horizon_mod_api_macros::Wire)]
    pub enum BlockProviderOf {
        ResourceHandlerItemResource(Block<dyn ResourceHandler<ItemResource>>),
        EnergyHandler(Block<dyn EnergyHandler>),
        ResourceHandlerFluidResource(Block<dyn ResourceHandler<FluidResource>>),
        ItemStorage(Block<dyn ItemStorage>),
        KineticHandler(Block<dyn KineticHandler>),
        Own(OwnProvider),
    }
    #[derive(horizon_mod_api_macros::Wire)]
    pub enum ItemProviderOf {
        EnergyHandler(Item<dyn EnergyHandler>),
        ResourceHandlerFluidResource(Item<dyn ResourceHandler<FluidResource>>),
        ResourceHandlerItemResource(Item<dyn ResourceHandler<ItemResource>>),
        Own(OwnProvider),
    }
    #[derive(horizon_mod_api_macros::Wire)]
    pub enum EntityProviderOf {
        ResourceHandlerItemResourceOptionDirection(
            Entity<dyn ResourceHandler<ItemResource>, Option<Direction>>,
        ),
        EnergyHandlerOptionDirection(Entity<dyn EnergyHandler, Option<Direction>>),
        ResourceHandlerFluidResourceOptionDirection(
            Entity<dyn ResourceHandler<FluidResource>, Option<Direction>>,
        ),
        ResourceHandlerItemResource(Entity<dyn ResourceHandler<ItemResource>, ()>),
        Own(OwnProvider),
    }
}

/// fe2aeab5, before the item `ItemStorage` provider case.
#[expect(
    dead_code,
    reason = "revision layout snapshot, read through layout() only"
)]
mod v4 {
    use super::*;
    #[derive(horizon_mod_api_macros::Wire)]
    pub enum BlockProviderOf {
        ResourceHandlerItemResource(Block<dyn ResourceHandler<ItemResource>>),
        EnergyHandler(Block<dyn EnergyHandler>),
        LongEnergyHandler(Block<dyn LongEnergyHandler>),
        ResourceHandlerFluidResource(Block<dyn ResourceHandler<FluidResource>>),
        ItemStorage(Block<dyn ItemStorage>),
        KineticHandler(Block<dyn KineticHandler>),
        Own(OwnProvider),
    }
    #[derive(horizon_mod_api_macros::Wire)]
    pub enum ItemProviderOf {
        EnergyHandler(Item<dyn EnergyHandler>),
        LongEnergyHandler(Item<dyn LongEnergyHandler>),
        ResourceHandlerFluidResource(Item<dyn ResourceHandler<FluidResource>>),
        ResourceHandlerItemResource(Item<dyn ResourceHandler<ItemResource>>),
        Own(OwnProvider),
    }
    #[derive(horizon_mod_api_macros::Wire)]
    pub enum EntityProviderOf {
        ResourceHandlerItemResourceOptionDirection(
            Entity<dyn ResourceHandler<ItemResource>, Option<Direction>>,
        ),
        EnergyHandlerOptionDirection(Entity<dyn EnergyHandler, Option<Direction>>),
        LongEnergyHandlerOptionDirection(Entity<dyn LongEnergyHandler, Option<Direction>>),
        ResourceHandlerFluidResourceOptionDirection(
            Entity<dyn ResourceHandler<FluidResource>, Option<Direction>>,
        ),
        ResourceHandlerItemResource(Entity<dyn ResourceHandler<ItemResource>, ()>),
        Own(OwnProvider),
    }
}

/// 7ec3f5b46c and before.
#[allow(dead_code)]
mod v2 {
    use super::*;
    #[derive(horizon_mod_api_macros::Wire)]
    pub enum BlockProviderOf {
        ResourceHandlerItemResource(Block<dyn ResourceHandler<ItemResource>>),
        EnergyHandler(Block<dyn EnergyHandler>),
        ResourceHandlerFluidResource(Block<dyn ResourceHandler<FluidResource>>),
        ItemStorage(Block<dyn ItemStorage>),
        Own(OwnProvider),
    }
}

fn layout<T: Wire>(revision: u32) -> u64 {
    layouts_of(revision, || T::layout(&mut Vec::new()))
}

#[test]
fn older_mods_know_the_provider_enums_as_their_sdk_had_them() {
    assert_eq!(
        layout::<BlockProviderOf>(3),
        layout::<v3::BlockProviderOf>(3)
    );
    assert_eq!(layout::<ItemProviderOf>(3), layout::<v3::ItemProviderOf>(3));
    assert_eq!(
        layout::<EntityProviderOf>(3),
        layout::<v3::EntityProviderOf>(3)
    );
    assert_eq!(
        layout::<BlockProviderOf>(2),
        layout::<v2::BlockProviderOf>(2)
    );
    assert_eq!(
        layout::<BlockProviderOf>(4),
        layout::<v4::BlockProviderOf>(4)
    );
    assert_eq!(layout::<ItemProviderOf>(4), layout::<v4::ItemProviderOf>(4));
    assert_eq!(
        layout::<EntityProviderOf>(4),
        layout::<v4::EntityProviderOf>(4)
    );
}
