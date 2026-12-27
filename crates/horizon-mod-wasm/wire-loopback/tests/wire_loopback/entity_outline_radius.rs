use super::*;

pub(super) struct EntityOutlineRadiusHooks;
impl EntityOutlineRadiusHooks {
    pub(super) fn entity_outline_radius(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut mod_api::EntityOutlineRadiusEvent,
    ) {
        event.radius *= 2.5;
    }
}

/// A wasm mod reads the radius and its answer comes back across the wire.
#[test]
fn a_wasm_mod_sets_the_outline_radius() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    struct Client;
    impl mod_api::Host for Client {}
    mod_api::impl_host_areas!(Client);
    impl mod_api::ClientHost for Client {}
    mod_api::impl_client_host_areas!(Client);
    install_counter();
    let module = WasmMod::default();
    let mut event = mod_api::EntityOutlineRadiusEvent { radius: 2.0 };
    module.entity_outline_radius(&Client, &mut event);
    assert_eq!(event.radius, 5.0);
}
