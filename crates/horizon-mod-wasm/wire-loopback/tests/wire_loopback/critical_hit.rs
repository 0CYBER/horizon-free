use super::*;

pub(super) struct CriticalHitHooks;
impl CriticalHitHooks {
    pub(super) fn critical_hit(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::CriticalHitEvent<'_>,
    ) {
        assert_eq!(event.target_kind, "minecraft:cow");
        event.critical = true;
        event.damage_multiplier = 1.75;
    }

    pub(super) fn critical_hit_v2(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut mod_api::CriticalHitV2Event<'_>,
    ) {
        assert_eq!(event.target_kind, "minecraft:cow");
        assert_eq!(event.critical, event.vanilla_critical);
        assert_eq!(
            event.damage_multiplier,
            if event.critical { 1.5 } else { 1.0 }
        );
        event.critical = matches!(host, mod_api::HostSide::Server(_));
        event.damage_multiplier = if event.critical { 2.25 } else { 0.0 };
    }
}

#[test]
fn critical_hit_guest_distinguishes_prediction_from_authority() {
    let _phase = enter_world();
    install_counter();
    struct World;
    impl mod_api::Host for World {}
    mod_api::impl_host_areas!(World);
    impl mod_api::ServerHost for World {}
    mod_api::impl_server_host_areas!(World);
    impl mod_api::ClientHost for World {}
    mod_api::impl_client_host_areas!(World);
    let module = WasmMod::default();
    let mut world = World;
    // The original server call stays independently usable by a pre-v2 guest.
    let mut original = mod_api::CriticalHitEvent {
        target_kind: "minecraft:cow",
        vanilla_critical: false,
        critical: false,
        damage_multiplier: 1.0,
    };
    module.critical_hit(&mut world, &mut original);
    assert!(original.critical);
    assert_eq!(original.damage_multiplier, 1.75);

    for client in [true, false] {
        let mut event = mod_api::CriticalHitV2Event {
            target_kind: "minecraft:cow",
            vanilla_critical: client,
            critical: client,
            damage_multiplier: if client { 1.5 } else { 1.0 },
        };
        let host = if client {
            mod_api::HostSide::Client(&mut world)
        } else {
            mod_api::HostSide::Server(&mut world)
        };
        module.critical_hit_v2(host, &mut event);
        assert_eq!(event.critical, !client);
        assert_eq!(event.damage_multiplier, if client { 0.0 } else { 2.25 });
    }
}
