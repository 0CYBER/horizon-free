use super::*;

pub(super) struct ClientConnectPreHooks;
impl ClientConnectPreHooks {
    pub(super) fn client_connect_pre(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut mod_api::ClientConnectPreEvent<'_>,
    ) -> mod_api::Flow {
        match (event.address, event.name) {
            ("[::1]:25570", Some("Test café")) | ("127.0.0.1:25571", None) => {
                mod_api::Flow::Cancel
            }
            _ => mod_api::Flow::Continue,
        }
    }
}

#[test]
fn client_connect_pre_distinguishes_named_and_direct_destinations() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    struct Client;
    impl mod_api::Host for Client {}
    mod_api::impl_host_areas!(Client);
    impl mod_api::ClientHost for Client {}
    mod_api::impl_client_host_areas!(Client);
    install_counter();
    let module = WasmMod::default();
    for (address, name, veto) in [
        ("[::1]:25570", Some("Test café"), true),
        ("[::1]:25570", None, false),
        ("127.0.0.1:25571", Some("Test café"), false),
        ("127.0.0.1:25571", None, true),
    ] {
        let flow = module.client_connect_pre(
            &Client,
            &mut mod_api::ClientConnectPreEvent {
                address,
                name,
                cancelled: false,
            },
        );
        assert_eq!(flow == mod_api::Flow::Cancel, veto, "{address} {name:?}");
    }
}
