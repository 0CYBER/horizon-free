//! Validate service declarations before publishing a mod table.
use super::*;

impl ServerServicesRegistrar for PartRegistrar {
    fn declare_service_type(&mut self, name: &str, interface: &str, identity: u64) {
        if !self.declare_service_name(name) {
            return;
        }
        self.parts.services.insert(
            name.into(),
            DeclaredService {
                mod_id: self.mod_id,
                mod_index: self.mod_index,
                interface: interface.into(),
                identity,
                required_by: None,
                provider: None,
            },
        );
    }

    fn declare_scoped_type(
        &mut self,
        name: &str,
        type_name: &str,
        factory: Arc<dyn ScopedStateFactory>,
    ) {
        if !self.declare_service_name(name) {
            return;
        }
        self.parts.scoped.insert(
            name.into(),
            DeclaredScopedState {
                mod_id: self.mod_id,
                mod_index: self.mod_index,
                wasm: self.mod_wasm,
                type_name: type_name.into(),
                factory,
            },
        );
    }

    fn require_scoped_type(&mut self, name: &str, type_name: &str) {
        let Some(state) = self.parts.scoped.get(name) else {
            self.refused.push(format!(
                "mod {} requires undeclared scoped state {name:?}",
                self.mod_id
            ));
            return;
        };
        if state.wasm != self.mod_wasm {
            self.refused.push(format!(
                "mod {} cannot share scoped state {name} with {} across native and wasm targets. Use a ServiceKey interface",
                self.mod_id, state.mod_id
            ));
        } else if state.type_name.as_ref() != type_name {
            self.refused.push(format!(
                "mod {} requires scoped state {name} as {type_name}, but {} declared {}",
                self.mod_id, state.mod_id, state.type_name
            ));
        }
    }

    fn require_service_type(&mut self, name: &str, interface: &str, identity: u64) {
        let owner = self.mod_id;
        if let Some(service) = self.declared_service(name, interface, identity) {
            service.required_by.get_or_insert(owner);
        }
    }

    fn provide_service_type(
        &mut self,
        name: &str,
        interface: &str,
        identity: u64,
        factory: Arc<dyn ServerServiceFactory>,
    ) {
        let (mod_id, mod_index) = (self.mod_id, self.mod_index);
        let Some(service) = self.declared_service(name, interface, identity) else {
            return;
        };
        if let Some(first) = &service.provider {
            let first = first.mod_id;
            self.refused.push(format!(
                "service {name} has two providers, {first} and {mod_id}"
            ));
            return;
        }
        service.provider = Some(ServiceProvider {
            mod_id,
            mod_index,
            factory,
        });
    }
}

impl PartRegistrar {
    fn declare_service_name(&mut self, name: &str) -> bool {
        if crate::Identifier::parse_namespaced(name).is_none_or(|id| id.namespace() != self.mod_id)
        {
            self.refused.push(format!(
                "mod {} declared invalid service name {name:?}, expected its own namespace",
                self.mod_id
            ));
            return false;
        }
        if let Some(first) = self
            .parts
            .services
            .get(name)
            .map(|service| service.mod_id)
            .or_else(|| self.parts.scoped.get(name).map(|state| state.mod_id))
        {
            self.refused.push(format!(
                "service {name} was declared twice, by {first} and {}",
                self.mod_id
            ));
            return false;
        }
        true
    }

    fn declared_service(
        &mut self,
        name: &str,
        interface: &str,
        identity: u64,
    ) -> Option<&mut DeclaredService> {
        let Some(service) = self.parts.services.get_mut(name) else {
            self.refused.push(format!(
                "mod {} used undeclared service {name:?}",
                self.mod_id
            ));
            return None;
        };
        if service.identity != identity || service.interface.as_ref() != interface {
            self.refused.push(format!(
                "service {name} has incompatible interfaces, {} by {} and {interface} by {} (check method order and Wire layouts)",
                service.interface, service.mod_id, self.mod_id
            ));
            return None;
        }
        Some(service)
    }
}

/// The API, the consumer and the implementation can all be separate mods.
/// Only the declaration must precede the other two.
pub(crate) fn validate_services(registrar: &mut PartRegistrar) {
    let mut missing = registrar
        .parts
        .services
        .iter()
        .filter_map(|(name, service)| {
            let consumer = service.required_by?;
            service
                .provider
                .is_none()
                .then(|| format!("mod {consumer} requires service {name}, but no mod provides it"))
        })
        .collect::<Vec<_>>();
    missing.sort_unstable();
    registrar.refused.extend(missing);
}

#[cfg(test)]
mod tests {
    use crate::__private::{ServerServices, part_tests::install_parts_fixture};
    use crate::{
        Hooks, Host, ModEntry, Registrar, RegistrationContext, Scoped, ScopedError, ServerHost,
        ServerServiceRef, ServiceKey, WorldEpoch,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    #[crate::extension(crate = crate)]
    trait Grid: Send + Sync {
        fn add(&self, host: &mut dyn ServerHost, watts: u32) -> u32;
    }

    const GRID: ServiceKey<dyn Grid> = ServiceKey::new("power:grid");

    mod stale {
        use crate::{ServerHost, ServiceKey};

        #[crate::extension(crate = crate)]
        pub trait Grid: Send + Sync {
            fn add(&self, host: &mut dyn ServerHost, watts: u64) -> u32;
        }

        pub const GRID: ServiceKey<dyn Grid> = ServiceKey::new("power:grid");
    }

    struct Network {
        watts: AtomicU32,
        drops: Arc<AtomicU32>,
    }

    impl Grid for Network {
        fn add(&self, _: &mut dyn ServerHost, watts: u32) -> u32 {
            self.watts.fetch_add(watts, Ordering::Relaxed) + watts
        }
    }

    impl Drop for Network {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    enum Role {
        Declare,
        Require,
        Old,
        Provider(Arc<AtomicU32>),
        Refuse,
    }

    #[mod_api::__subscriptions]
    impl Hooks for Role {
        fn register(&self, r: &mut dyn Registrar, context: &RegistrationContext) {
            match self {
                Self::Declare => r.declare_service(&GRID),
                Self::Require => GRID.required(r),
                Self::Old => stale::GRID.required(r),
                Self::Provider(drops) => {
                    let drops = drops.clone();
                    r.provide_service(&GRID, move || {
                        Box::new(Network {
                            watts: AtomicU32::new(0),
                            drops: drops.clone(),
                        })
                    });
                }
                Self::Refuse => {
                    r.provide_service(&GRID, || unreachable!());
                    context.refuse("no energy available");
                }
            }
        }
    }

    fn entry(name: &'static str, role: Role) -> ModEntry {
        ModEntry::new(name, Box::new(role))
    }

    fn api() -> ModEntry {
        entry("power", Role::Declare)
    }

    #[test]
    fn only_a_single_declaration_in_the_owners_namespace_is_accepted() {
        for mods in [
            vec![entry("foreign", Role::Declare)],
            vec![api(), api()],
            vec![entry("consumer", Role::Require)],
        ] {
            let errors = install_parts_fixture(&mods).unwrap_err();
            assert!(
                errors.iter().any(|e| e.contains("power:grid")),
                "{errors:?}"
            );
        }
    }

    #[test]
    fn two_providers_refuse_the_load_naming_both() {
        let errors = install_parts_fixture(&[
            api(),
            entry("coal", Role::Provider(Arc::default())),
            entry("solar", Role::Provider(Arc::default())),
        ])
        .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.contains("power:grid") && e.contains("solar") && e.contains("coal")),
            "{errors:?}"
        );
    }

    #[test]
    fn mismatched_wire_layouts_refuse_a_requirement_with_the_same_interface_name() {
        let errors = install_parts_fixture(&[
            api(),
            entry("solar", Role::Provider(Arc::default())),
            entry("machine", Role::Old),
        ])
        .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.contains("power:grid") && e.contains("machine") && e.contains("Grid")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_required_service_needs_a_provider_that_completed_registration() {
        let errors = install_parts_fixture(&[
            api(),
            entry("machine", Role::Require),
            entry("solar", Role::Refuse),
        ])
        .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.contains("power:grid") && e.contains("machine")),
            "{errors:?}"
        );
    }

    struct Server(ServerServices);
    impl Host for Server {}
    crate::impl_host_areas!(Server);
    impl ServerHost for Server {}
    crate::impl_server_host_areas!(Server, except(mod_services, mod_state));

    impl crate::prelude::ModStateServerHost for Server {
        fn transaction_lifecycle(&self) -> crate::TransactionLifecycle {
            crate::TransactionLifecycle::None
        }
    }

    impl crate::prelude::ModServicesServerHost for Server {
        fn scoped_server_state(&mut self, name: &str) -> Option<crate::OwnProvider> {
            self.0.scoped(name)
        }

        fn resolve_mod_service(&self, name: &str, identity: u64) -> Option<ServerServiceRef> {
            self.0.resolve(name, identity)
        }
        fn invoke_mod_service(
            &mut self,
            service: ServerServiceRef,
            method: u32,
            args: &[u8],
        ) -> Option<Vec<u8>> {
            self.0.for_region().invoke(self, service, method, args)
        }
    }

    #[derive(Default)]
    struct Cache {
        visits: std::cell::Cell<u32>,
        live: Arc<()>,
    }

    const CACHE: Scoped<crate::Server, Cache> = Scoped::new("power:cache", Cache::default);
    const ALIAS: Scoped<crate::Server, Cache> =
        Scoped::new("power:cache", || panic!("addon initializer"));

    struct Library;
    #[mod_api::__subscriptions]
    impl Hooks for Library {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            r.declare_scoped(&CACHE);
        }
    }

    struct Addon;
    #[mod_api::__subscriptions]
    impl Hooks for Addon {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            ALIAS.required(r);
        }
    }

    #[test]
    fn scoped_dependencies_across_targets_fail_at_registration_in_either_direction() {
        for mods in [
            [
                ModEntry::new("power", Box::new(Library)),
                ModEntry::wasm("machine", Box::new(Addon)),
            ],
            [
                ModEntry::wasm("power", Box::new(Library)),
                ModEntry::new("machine", Box::new(Addon)),
            ],
        ] {
            let errors = install_parts_fixture(&mods).unwrap_err();
            assert!(
                errors.iter().any(|e| e.contains("power:cache")
                    && e.contains("machine")
                    && e.contains("native and wasm")),
                "{errors:?}"
            );
        }
    }

    #[test]
    fn a_local_borrow_is_exclusive_and_the_value_dies_with_its_server() {
        let mods = vec![
            ModEntry::new("power", Box::new(Library)),
            ModEntry::new("machine", Box::new(Addon)),
        ];
        crate::testing::with_mods(mods.into(), || {
            install_parts_fixture(crate::__private::mods()).unwrap();
            let mut first = Server(ServerServices::open(|| WorldEpoch::new(1)));
            let mut region = Server(first.0.for_region());
            let token = ALIAS
                .with_mut(&mut first, |cache| {
                    cache.visits.set(3);
                    assert_eq!(
                        CACHE.with_mut(&mut region, |_| ()),
                        Err(ScopedError::Busy("power:cache"))
                    );
                    Arc::downgrade(&cache.live)
                })
                .unwrap();
            assert_eq!(
                CACHE.with_mut(&mut region, |cache| cache.visits.get()),
                Ok(3)
            );
            assert!(crate::__private::set_mod_enabled("power", false));
            assert_eq!(
                CACHE.with_mut(&mut region, |_| ()),
                Err(ScopedError::Unavailable("power:cache"))
            );
            assert!(crate::__private::set_mod_enabled("power", true));
            let mut other = Server(ServerServices::open(|| WorldEpoch::new(2)));
            assert_eq!(
                CACHE.with_mut(&mut other, |cache| cache.visits.get()),
                Ok(0)
            );
            let through_stop = first.0.stopping();
            assert!(token.upgrade().is_some());
            drop(through_stop);
            assert!(token.upgrade().is_none());
            assert_eq!(
                CACHE.with_mut(&mut region, |_| ()),
                Err(ScopedError::Unavailable("power:cache"))
            );
        });
    }

    #[test]
    fn shadowing_a_scoped_key_with_a_different_rust_type_cannot_borrow_its_state() {
        crate::testing::with_mods(
            vec![ModEntry::new("power", Box::new(Library))].into(),
            || {
                install_parts_fixture(crate::__private::mods()).unwrap();
                let mut server = Server(ServerServices::open(|| WorldEpoch::new(1)));
                let wrong = Scoped::new("power:cache", || 0_u32);
                assert_eq!(
                    wrong.with_mut(&mut server, |_| ()),
                    Err(ScopedError::NotLocal("power:cache"))
                );
            },
        );
    }

    #[test]
    fn optional_service_without_a_provider_leaves_the_consumer_running() {
        crate::testing::with_mods(vec![api()].into(), || {
            install_parts_fixture(crate::__private::mods()).unwrap();
            let server = Server(ServerServices::open(|| WorldEpoch::new(1)));
            assert!(GRID.get(&server).is_none());
        });
    }

    #[test]
    fn regions_share_a_service_until_stop_but_cannot_keep_it_or_reuse_its_handle() {
        let drops = Arc::<AtomicU32>::default();
        let mods = vec![
            api(),
            entry("machine", Role::Require),
            entry("solar", Role::Provider(drops.clone())),
        ];
        crate::testing::with_mods(mods.into(), || {
            install_parts_fixture(crate::__private::mods()).unwrap();
            let mut first = Server(ServerServices::open(|| WorldEpoch::new(1)));
            let mut region = Server(first.0.for_region());
            assert!(stale::GRID.get(&first).is_none());
            let old = GRID.get(&first).unwrap();
            assert_eq!(old.add(&mut first, 3), 3);
            assert_eq!(GRID.get(&region).unwrap().add(&mut region, 4), 7);
            let mut second = Server(ServerServices::open(|| WorldEpoch::new(2)));
            assert_eq!(old.add(&mut second, 1), 0);
            assert_eq!(GRID.get(&second).unwrap().add(&mut second, 1), 1);

            let through_stop = first.0.stopping();
            assert_eq!(old.add(&mut first, 2), 9);
            drop(through_stop);
            assert_eq!(drops.load(Ordering::Relaxed), 1);
            assert!(GRID.get(&region).is_none());
            assert_eq!(old.add(&mut region, 1), 0);
            assert_eq!(GRID.get(&second).unwrap().add(&mut second, 1), 2);
            drop(second);
            assert_eq!(drops.load(Ordering::Relaxed), 2);
        });
    }

    #[test]
    fn a_region_call_still_running_after_stop_cannot_reenter_the_server() {
        #[derive(Clone, Default)]
        struct InFlight(Arc<std::sync::Mutex<Option<ServerServices>>>);

        #[mod_api::__subscriptions]
        impl Hooks for InFlight {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.declare_scoped(&CACHE);
                r.declare_service(&GRID);
                let probe = self.clone();
                r.provide_service(&GRID, move || Box::new(probe.clone()));
            }
        }

        impl Grid for InFlight {
            fn add(&self, host: &mut dyn ServerHost, watts: u32) -> u32 {
                if watts == 0 {
                    return 7;
                }
                let held = GRID.get(host).unwrap();
                assert_eq!(held.add(host, 0), 7);
                assert!(CACHE.with_mut(host, |_| ()).is_ok());

                // End the stopped listeners synchronously while this invocation
                // still holds the session, as an abandoned region would.
                let stopping = self.0.lock().unwrap().take().unwrap();
                drop(stopping);
                let resolved = GRID.get(host).is_some();
                let nested = held.add(host, 0);
                let scoped = CACHE.with_mut(host, |_| ());
                assert_eq!(
                    (resolved, nested, scoped),
                    (false, 0, Err(ScopedError::Unavailable("power:cache")))
                );
                watts
            }
        }

        let probe = InFlight::default();
        let mods = vec![ModEntry::new("power", Box::new(probe.clone()))];
        crate::testing::with_mods(mods.into(), || {
            install_parts_fixture(crate::__private::mods()).unwrap();
            let mut server = Server(ServerServices::open(|| WorldEpoch::new(1)));
            let mut region = Server(server.0.for_region());
            *probe.0.lock().unwrap() = Some(server.0.stopping());
            assert_eq!(GRID.get(&region).unwrap().add(&mut region, 3), 3);
        });
    }

    #[test]
    fn switching_off_either_owner_blocks_calls_through_held_handles() {
        let mods = vec![api(), entry("solar", Role::Provider(Arc::default()))];
        crate::testing::with_mods(mods.into(), || {
            install_parts_fixture(crate::__private::mods()).unwrap();
            let mut server = Server(ServerServices::open(|| WorldEpoch::new(1)));
            let service = GRID.get(&server).unwrap();
            for owner in ["power", "solar"] {
                assert!(crate::__private::set_mod_enabled(owner, false));
                assert!(GRID.get(&server).is_none());
                assert_eq!(service.add(&mut server, 4), 0);
                assert!(crate::__private::set_mod_enabled(owner, true));
            }
            assert_eq!(service.add(&mut server, 2), 2);
        });
    }
}
