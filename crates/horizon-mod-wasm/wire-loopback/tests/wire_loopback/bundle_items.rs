use super::*;
use mod_api::__private::game::{BackendMutRefOf, BackendRefOf};
use mod_api::prelude::*;

struct World;
impl mod_api::Backend for World {}
mod_api::impl_backend_areas!(World, except(items));
impl ItemsBackend for World {
    fn item_bundle_slots_configured(
        &self,
        stack: &mod_api::ItemStack,
        _: &mod_api::BundleConfig,
    ) -> Result<Option<Vec<Option<mod_api::ItemStack>>>, mod_api::BundleReadError> {
        Ok(Some(vec![Some(stack.clone())]))
    }
    fn item_bundle_capacity_configured(
        &self,
        _: &mod_api::ItemStack,
        _: &mod_api::BundleConfig,
        slot: usize,
        _: &mod_api::ItemStack,
    ) -> Result<u32, mod_api::BundleReadError> {
        Ok(if slot == 0 { 13 } else { 0 })
    }
    fn item_bundle_insert_slot_configured(
        &self,
        stack: &mod_api::ItemStack,
        _: &mod_api::BundleConfig,
        slot: usize,
        item: &mod_api::ItemStack,
    ) -> Result<Option<(u32, mod_api::ItemStack)>, mod_api::BundleReadError> {
        Ok((slot == 0).then(|| (item.count().min(13), stack.clone())))
    }
    fn item_bundle_extract_configured(
        &self,
        stack: &mod_api::ItemStack,
        _: &mod_api::BundleConfig,
        slot: usize,
        max: u32,
    ) -> Result<Option<(Option<mod_api::ItemStack>, mod_api::ItemStack)>, mod_api::BundleReadError>
    {
        Ok((slot == 0 && max > 0).then(|| (Some(stack.clone()), stack.clone())))
    }
    fn item_bundle_metrics(
        &self,
        _: &mod_api::ItemStack,
        _: &mod_api::BundleConfig,
    ) -> Result<Option<mod_api::BundleMetrics>, mod_api::BundleReadError> {
        Ok(Some(mod_api::BundleMetrics::new(
            0.5,
            false,
            Some(mod_api::ItemBar {
                width: 7,
                color: 0x7087FF,
            }),
        )))
    }
}
impl mod_api::Host for World {
    fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
        Some(mod_api::BackendRef::of(self))
    }
}
mod_api::impl_host_areas!(World);

impl mod_api::BackendMut for World {}
mod_api::impl_backend_mut_areas!(World, except(items));
impl ItemsBackendMut for World {
    fn game_stack(&mut self, _: &mod_api::ItemPlace) -> Option<mod_api::ItemStack> {
        mod_api::ItemStack::new(REGISTERED_ITEM.get().unwrap(), 3)
    }
    fn notice_place_write(&mut self, _: &mod_api::ItemPlace, _: &mod_api::Transaction) {}
}
impl mod_api::ServerHost for World {
    fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
        Some(mod_api::BackendMutRef::of(self))
    }
}
mod_api::impl_server_host_areas!(World);

#[test]
fn bundle_backend_operations_round_trip() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    install_counter();
    let stack = mod_api::ItemStack::new(REGISTERED_ITEM.get().unwrap(), 3).unwrap();
    let mut frame = boundary::Frame::default();
    let mut world = World;
    frame.set_server_host_mut(&mut world);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let config = mod_api::BundleConfig::vanilla();
    assert_eq!(
        guest::Guest.item_bundle_slots_configured(&stack, &config),
        Ok(Some(vec![Some(stack.clone())]))
    );
    assert_eq!(
        guest::Guest.item_bundle_capacity_configured(&stack, &config, 0, &stack),
        Ok(13)
    );
    assert_eq!(
        guest::Guest.item_bundle_capacity_configured(&stack, &config, 1, &stack),
        Ok(0)
    );
    assert_eq!(
        guest::Guest.item_bundle_insert_slot_configured(&stack, &config, 0, &stack),
        Ok(Some((3, stack.clone())))
    );
    assert_eq!(
        guest::Guest.item_bundle_extract_configured(&stack, &config, 0, 1),
        Ok(Some((Some(stack.clone()), stack.clone())))
    );
    assert_eq!(
        guest::Guest.item_bundle_metrics(&stack, &config),
        Ok(Some(mod_api::BundleMetrics::new(
            0.5,
            false,
            Some(mod_api::ItemBar {
                width: 7,
                color: 0x7087FF,
            }),
        )))
    );
    use mod_api::ResourceHandler;
    let custom =
        mod_api::BundleConfig::new(mod_api::ComponentId::new("sample:pouch_contents").unwrap())
            .with_capacity_multiplier(2);
    let handler = mod_api::BundleItems::with_config(
        mod_api::ItemPlace::PlayerSlot { player: 7, slot: 0 },
        custom,
    );
    assert_eq!(handler.size(&mut guest::Guest), 1);
    assert_eq!(handler.amount(&mut guest::Guest, 0), 3);
    assert_eq!(
        handler.resource(&mut guest::Guest, 0),
        Some(mod_api::ItemResource::of(&stack))
    );
    guest::set_transport(None);
}
