//! Native behavioral coverage of the explicit default-provider domain cutover.
#[cfg(test)]
mod tests {
    use crate::{
        ENERGY, FLUIDS, Hooks, Host, ITEM_FLUIDS, ITEM_ITEMS, ITEM_STORAGE, ITEMS, ModEntry,
        Registrar, RegistrationContext, STORAGE,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    };

    struct Defaults {
        slots: Arc<AtomicU32>,
        calls: Arc<AtomicUsize>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for Defaults {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let machine = r.block_key("defaults:machine");
            let backpack = r.item_key("defaults:backpack");
            let bucket = r.item_key("minecraft:water_bucket");
            let later = r.block_key("later:machine");
            assert!(!r.is_block_capability_registered(&ITEMS, &later));
            assert!(!r.is_block_capability_registered(&ITEMS, &machine));
            assert!(!r.is_block_capability_registered(&STORAGE, &machine));
            assert!(!r.is_block_capability_registered(&FLUIDS, &machine));
            assert!(!r.is_block_capability_registered(&ENERGY, &machine));
            assert!(!r.is_item_capability_registered(&ITEM_ITEMS, &backpack));
            assert!(!r.is_item_capability_registered(&ITEM_STORAGE, &backpack));
            assert!(r.is_item_capability_registered(&ITEM_FLUIDS, &bucket));
            // A registered provider can currently answer no slots/tanks/energy. Its type
            // domain is still registered, so a fallback must not replace it.
            r.block_container(&machine, Default::default());
            r.block_fluids(&machine, Default::default());
            r.block_energy(&machine, Default::default());
            assert!(r.is_block_capability_registered(&ITEMS, &machine));
            assert!(r.is_block_capability_registered(&STORAGE, &machine));
            assert!(r.is_block_capability_registered(&FLUIDS, &machine));
            assert!(r.is_block_capability_registered(&ENERGY, &machine));
            let slots = self.slots.clone();
            let calls = self.calls.clone();
            r.item_container(&backpack, move |_: &dyn Host| {
                calls.fetch_add(1, Ordering::SeqCst);
                let current = slots.load(Ordering::SeqCst);
                (current > 0).then_some(current)
            });
            assert!(r.is_item_capability_registered(&ITEM_ITEMS, &backpack));
            assert!(r.is_item_capability_registered(&ITEM_STORAGE, &backpack));
            assert_eq!(self.calls.load(Ordering::SeqCst), 0);
            // A slot-only provider answers ITEM_STORAGE through its default too.
            let slot_only = r.item_key("defaults:slot_only");
            assert!(!r.is_item_capability_registered(&ITEM_STORAGE, &slot_only));
            r.item_capability(&ITEM_ITEMS, "defaults:slot_only", |_, _| None);
            assert!(r.is_item_capability_registered(&ITEM_ITEMS, &slot_only));
            assert!(r.is_item_capability_registered(&ITEM_STORAGE, &slot_only));
        }
    }

    struct LaterDefaults;
    #[mod_api::__subscriptions]
    impl Hooks for LaterDefaults {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let earlier = r.block_key("defaults:machine");
            let later = r.block_key("later:machine");
            assert!(r.is_block_capability_registered(&ITEMS, &earlier));
            assert!(!r.is_block_capability_registered(&ITEMS, &later));
            let replacement = crate::ModContainer {
                slots: 9,
                ..Default::default()
            };
            r.block_container(&earlier, replacement.clone());
            r.block_container(&later, replacement);
            assert!(r.is_block_capability_registered(&ITEMS, &later));
        }
    }

    struct Keeper;
    #[mod_api::__subscriptions]
    impl Hooks for Keeper {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let machine = r.block_key("keeper:machine");
            let chest = r.block_key("keeper:chest");
            r.block_container(&machine, Default::default());
            r.block_container(&chest, Default::default());
            r.block_container_keeps_contents(&machine);
            r.block_container_facing(&machine, "facing");
            r.block_energy_facing(&chest, "axis");
        }
    }

    /// Declares a container and an energy buffer for one block, turned with the named property.
    struct Storage(&'static str, i32);
    #[mod_api::__subscriptions]
    impl Hooks for Storage {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let shared = r.block_key("shared:machine");
            let container = crate::ModContainer {
                slots: self.1 as usize,
                ..Default::default()
            };
            r.block_container(&shared, container);
            let energy = crate::ModEnergyBuffer {
                capacity: self.1,
                ..Default::default()
            };
            r.block_energy(&shared, energy);
            if !self.0.is_empty() {
                r.block_container_facing(&shared, self.0);
                r.block_energy_facing(&shared, self.0);
            }
        }
    }

    #[test]
    fn faces_turn_with_the_property_of_the_mod_whose_storage_the_block_has() {
        let mods: crate::Mods = vec![
            ModEntry::new("fixed", Box::new(Storage("", 1))),
            ModEntry::new("turned", Box::new(Storage("facing", 2))),
            ModEntry::new("other", Box::new(Storage("axis", 3))),
        ]
        .into();
        crate::__private::install(mods.clone());
        crate::__private::part_tests::install_parts_fixture(&mods).unwrap();
        use mod_vocab::__private::parts_installation as installed;
        let now = || {
            let block = "shared:machine";
            (
                installed::block_container(block).unwrap().slots,
                installed::block_container_facing(block),
                installed::block_energy(block).unwrap().capacity,
                installed::block_energy_facing(block),
            )
        };
        // The first mod's storage has fixed faces: the second mod's property isn't for them.
        assert_eq!(now(), (1, None, 1, None));
        assert!(crate::__private::set_mod_enabled("fixed", false));
        let facing = Some("facing".to_owned());
        assert_eq!(now(), (2, facing.clone(), 2, facing));
        assert!(crate::__private::set_mod_enabled("turned", false));
        let axis = Some("axis".to_owned());
        assert_eq!(now(), (3, axis.clone(), 3, axis));
    }

    #[test]
    fn a_kept_container_is_answered_for_its_block_while_its_mod_is_on() {
        // Installed for dispatch as well, so the mod can be switched off.
        let mods: crate::Mods = vec![ModEntry::new("keeper", Box::new(Keeper))].into();
        crate::__private::install(mods.clone());
        crate::__private::part_tests::install_parts_fixture(&mods).unwrap();
        let keeps = mod_vocab::__private::parts_installation::block_container_keeps_contents;
        let facing = mod_vocab::__private::parts_installation::block_container_facing;
        let energy_facing = mod_vocab::__private::parts_installation::block_energy_facing;
        assert_eq!(facing("keeper:machine").as_deref(), Some("facing"));
        assert_eq!(facing("keeper:chest"), None);
        // Each storage of a block has its own.
        assert_eq!(energy_facing("keeper:machine"), None);
        assert_eq!(energy_facing("keeper:chest").as_deref(), Some("axis"));
        // Only the block the mod named keeps its stacks; its other container scatters.
        assert!(keeps("keeper:machine"));
        assert!(!keeps("keeper:chest"));
        // A switched-off mod keeps nothing: the game scatters the stacks again.
        assert!(crate::__private::set_mod_enabled("keeper", false));
        assert!(!keeps("keeper:machine"));
        assert_eq!(facing("keeper:machine"), None);
        assert!(crate::__private::set_mod_enabled("keeper", true));
        assert!(keeps("keeper:machine"));
    }

    #[test]
    fn native_default_domains_do_not_evaluate_dynamic_item_providers() {
        let slots = Arc::new(AtomicU32::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        crate::__private::part_tests::install_parts_fixture(&[
            ModEntry::new(
                "defaults",
                Box::new(Defaults {
                    slots: slots.clone(),
                    calls: calls.clone(),
                }),
            ),
            ModEntry::new("later", Box::new(LaterDefaults)),
        ])
        .unwrap();
        let host = crate::testing::FakeHost::new();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            mod_vocab::__private::parts_installation::item_container_slots(
                &host,
                "defaults:backpack"
            ),
            None
        );
        slots.store(7, Ordering::SeqCst);
        assert_eq!(
            mod_vocab::__private::parts_installation::item_container_slots(
                &host,
                "defaults:backpack"
            ),
            Some(7)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            mod_vocab::__private::parts_installation::block_container("defaults:machine")
                .unwrap()
                .slots,
            0
        );
        assert_eq!(
            mod_vocab::__private::parts_installation::block_container("later:machine")
                .unwrap()
                .slots,
            9
        );
        assert!(
            mod_vocab::__private::parts_installation::block_fluids("defaults:machine").is_some()
        );
        assert!(
            mod_vocab::__private::parts_installation::block_energy("defaults:machine").is_some()
        );
    }

    #[test]
    fn requested_entity_type_slots_resolve_without_renumbering_and_refuse_unknown_ids() {
        let mut registrar = super::super::PartRegistrar::new("requester");
        let registrar_api = &mut registrar as &mut dyn Registrar;
        let zombie = registrar_api.entity_type_key("minecraft:zombie");
        let pig = registrar_api.entity_type_key("minecraft:pig");
        assert_ne!(zombie, pig);
        super::super::install_registrar(registrar, &crate::__private::part_tests::rule_schema())
            .unwrap();
        mod_vocab::__private::resolve_entity_types(["minecraft:pig", "minecraft:zombie"]).unwrap();
        assert_eq!(
            mod_vocab::__private::entity_type_key_id(zombie).as_deref(),
            Some("minecraft:zombie")
        );
        assert_eq!(
            mod_vocab::__private::entity_type_key_id(pig).as_deref(),
            Some("minecraft:pig")
        );
        assert_eq!(mod_vocab::__private::entity_type_keys(), [pig, zombie]);
        let errors = mod_vocab::__private::resolve_entity_types(["minecraft:pig"]).unwrap_err();
        assert_eq!(
            errors,
            ["mod requester requested unknown entity type minecraft:zombie"]
        );
        assert_eq!(
            mod_vocab::__private::entity_type_key_id(zombie).as_deref(),
            Some("minecraft:zombie")
        );
    }

    #[test]
    fn block_container_refuses_over_256_slots_and_accepts_256_slots() {
        let mut registrar = super::super::PartRegistrar::new("storage");
        {
            let registrar_api = &mut registrar as &mut dyn Registrar;
            let vault = registrar_api.block_key("storage:vault");
            let chest = registrar_api.block_key("storage:chest");
            registrar_api.block_container(
                &vault,
                crate::ModContainer {
                    slots: 257,
                    ..Default::default()
                },
            );
            assert!(
                !registrar_api.is_block_capability_registered(&ITEMS, &vault),
                "oversized container must not be registered"
            );
            registrar_api.block_container(
                &chest,
                crate::ModContainer {
                    slots: 256,
                    ..Default::default()
                },
            );
            assert!(
                registrar_api.is_block_capability_registered(&ITEMS, &chest),
                "256-slot container must be accepted"
            );
        }
        assert_eq!(registrar.refused.len(), 1);
        let refusal = &registrar.refused[0];
        assert!(refusal.contains("storage"), "{refusal}");
        assert!(refusal.contains("storage:vault"), "{refusal}");
        assert!(refusal.contains("257"), "{refusal}");
        assert!(refusal.contains("256"), "{refusal}");
        assert!(
            !registrar
                .parts
                .default_block_containers
                .contains_key("storage:vault")
        );
        assert_eq!(
            registrar.parts.default_block_containers["storage:chest"][0]
                .1
                .slots,
            256
        );
    }

    #[test]
    fn entity_capability_registered_reports_all_and_living_family_coverage() {
        const LIVING_CAP: crate::EntityCapabilityKey<dyn crate::EnergyHandler> =
            crate::EntityCapabilityKey::new("test:reg_living_cap");
        const ALL_CAP: crate::EntityCapabilityKey<dyn crate::EnergyHandler> =
            crate::EntityCapabilityKey::new("test:reg_all_cap");

        let mut registrar = super::super::PartRegistrar::new("family_reg");
        let r = &mut registrar as &mut dyn Registrar;
        let golem = r.entity_type_key("family_reg:golem");
        let boat = r.entity_type_key("minecraft:oak_boat");
        r.declare_entity_attributes("golem", "minecraft:zombie", vec![])
            .unwrap();

        assert!(!r.is_entity_capability_registered(&LIVING_CAP, &golem));
        assert!(!r.is_entity_capability_registered(&LIVING_CAP, &boat));
        assert!(!r.is_entity_capability_registered(&ALL_CAP, &golem));
        assert!(!r.is_entity_capability_registered(&ALL_CAP, &boat));

        r.entity_capability(&LIVING_CAP, crate::LIVING_ENTITY_FAMILY, |_, _, ()| None);
        assert!(r.is_entity_capability_registered(&LIVING_CAP, &golem));
        assert!(!r.is_entity_capability_registered(&LIVING_CAP, &boat));

        r.entity_capability_all(&ALL_CAP, |_, _, ()| None);
        assert!(r.is_entity_capability_registered(&ALL_CAP, &golem));
        assert!(r.is_entity_capability_registered(&ALL_CAP, &boat));
    }

    #[test]
    fn an_energy_key_is_registered_where_its_32_or_64_bit_twin_is() {
        let mut registrar = super::super::PartRegistrar::new("twin_reg");
        let r = &mut registrar as &mut dyn Registrar;
        let machine = r.block_key("twin_reg:machine");
        let battery = r.block_key("twin_reg:battery");
        let robot = r.entity_type_key("twin_reg:robot");
        let cell = r.item_key("twin_reg:cell");
        assert!(!r.is_block_capability_registered(&crate::ENERGY_LONG, &machine));
        assert!(!r.is_block_capability_registered(&ENERGY, &battery));
        assert!(!r.is_entity_capability_registered(&crate::ENTITY_ENERGY, &robot));
        assert!(!r.is_item_capability_registered(&crate::ITEM_ENERGY_LONG, &cell));

        // The game's buffer answers ENERGY, and ENERGY_LONG through it; a 64-bit provider
        // answers ENERGY_LONG, and ENERGY through it.
        r.block_energy(&machine, Default::default());
        r.block_capability_offer(&crate::ENERGY_LONG, &battery, |_, _, _, _, _, _| {});
        r.entity_capability(&crate::ENTITY_ENERGY_LONG, "twin_reg:robot", |_, _, _| None);
        r.item_capability(&crate::ITEM_ENERGY, "twin_reg:cell", |_, _| None);
        assert!(r.is_block_capability_registered(&crate::ENERGY_LONG, &machine));
        assert!(r.is_block_capability_registered(&ENERGY, &battery));
        assert!(r.is_entity_capability_registered(&crate::ENTITY_ENERGY, &robot));
        assert!(r.is_item_capability_registered(&crate::ITEM_ENERGY_LONG, &cell));
        // Another capability has no twin.
        assert!(!r.is_block_capability_registered(&ITEMS, &battery));
    }
}

/// Registering providers of an `#[mod_api::extension]` capability (horizon-rust/horizon#27537):
/// a trait's copies are one handler type, by identity; another version, or a key made with
/// `new` under the same name, is another, refused as for any two handler types.
#[cfg(test)]
mod extension_tests {
    use crate::{BlockSide, CapabilityKey, Registrar, ServerHost};

    mod library {
        use crate::ServerHost;
        #[crate::extension(crate = crate)]
        pub trait Heat: Send + Sync {
            fn temperature(&self, host: &mut dyn ServerHost) -> f64;
            fn add(&self, host: &mut dyn ServerHost, joules: f64, from: Option<&str>);
        }
        pub const HEAT: crate::CapabilityKey<dyn Heat> =
            crate::CapabilityKey::extension("test:heat");
    }
    mod add_on {
        use crate::ServerHost;
        #[crate::extension(crate = crate)]
        pub trait Heat: Send + Sync {
            fn temperature(&self, host: &mut dyn ServerHost) -> f64;
            fn add(&self, host: &mut dyn ServerHost, joules: f64, from: Option<&str>);
        }
        pub const HEAT: crate::CapabilityKey<dyn Heat> =
            crate::CapabilityKey::extension("test:heat");
        /// Built against an older version: `add` had no source.
        pub mod older {
            use crate::ServerHost;
            #[crate::extension(crate = crate)]
            pub trait Heat: Send + Sync {
                fn temperature(&self, host: &mut dyn ServerHost) -> f64;
                fn add(&self, host: &mut dyn ServerHost, joules: f64);
            }
            pub const HEAT: crate::CapabilityKey<dyn Heat> =
                crate::CapabilityKey::extension("test:heat");
        }
    }

    /// Traits with a method that is compiled out, before the one both have.
    mod gated {
        use crate::ServerHost;
        #[crate::extension(crate = crate)]
        pub trait Heat: Send + Sync {
            #[cfg(any())]
            fn cool(&self, host: &mut dyn ServerHost, by: NoSuchType);
            fn temperature(&self, host: &mut dyn ServerHost) -> f64;
        }
        pub mod without {
            use crate::ServerHost;
            #[crate::extension(crate = crate)]
            pub trait Heat: Send + Sync {
                fn temperature(&self, host: &mut dyn ServerHost) -> f64;
            }
        }
        pub mod without_a_macro {
            use crate::ServerHost;
            #[crate::extension(crate = crate)]
            pub trait Heat: Send + Sync {
                #[cfg(any())]
                no_such_macro!();
                fn temperature(&self, host: &mut dyn ServerHost) -> f64;
            }
        }
        pub mod with {
            use crate::ServerHost;
            #[crate::extension(crate = crate)]
            pub trait Heat: Send + Sync {
                #[cfg(not(any()))]
                fn cool(&self, host: &mut dyn ServerHost, by: f64);
                fn temperature(&self, host: &mut dyn ServerHost) -> f64;
            }
        }
        pub mod with_no_cfg {
            use crate::ServerHost;
            #[crate::extension(crate = crate)]
            pub trait Heat: Send + Sync {
                fn cool(&self, host: &mut dyn ServerHost, by: f64);
                fn temperature(&self, host: &mut dyn ServerHost) -> f64;
            }
        }
    }

    #[test]
    fn a_compiled_out_method_leaves_the_identity_but_keeps_its_number() {
        use crate::Extension;
        let gated = <dyn gated::Heat as Extension>::identity();
        // `temperature` is method 1 in the gated trait and method 0 without the other.
        assert_ne!(gated, <dyn gated::without::Heat as Extension>::identity());
        assert_ne!(gated, <dyn gated::with::Heat as Extension>::identity());
        // A `cfg` that leaves its method in changes nothing.
        assert_eq!(
            <dyn gated::with::Heat as Extension>::identity(),
            <dyn gated::with_no_cfg::Heat as Extension>::identity()
        );
        // A macro that is compiled out is as if it weren't there.
        assert_eq!(
            <dyn gated::without::Heat as Extension>::identity(),
            <dyn gated::without_a_macro::Heat as Extension>::identity()
        );
    }

    #[test]
    fn a_method_after_a_compiled_out_one_is_served_under_its_number() {
        use crate::Extension;
        let host = &mut crate::testing::FakeHost::new();
        let plain = <dyn gated::without::Heat as Extension>::serve(&Hot, host, 0, &[]);
        assert!(plain.is_some());
        let mut gated = |method| <dyn gated::Heat as Extension>::serve(&Hot, host, method, &[]);
        assert_eq!(gated(0), None);
        assert_eq!(gated(1), plain);
    }

    struct Hot;
    impl gated::Heat for Hot {
        fn temperature(&self, _: &mut dyn ServerHost) -> f64 {
            300.0
        }
    }
    impl gated::without::Heat for Hot {
        fn temperature(&self, _: &mut dyn ServerHost) -> f64 {
            300.0
        }
    }
    impl library::Heat for Hot {
        fn temperature(&self, _: &mut dyn ServerHost) -> f64 {
            300.0
        }
        fn add(&self, _: &mut dyn ServerHost, _: f64, _: Option<&str>) {}
    }
    impl add_on::Heat for Hot {
        fn temperature(&self, _: &mut dyn ServerHost) -> f64 {
            300.0
        }
        fn add(&self, _: &mut dyn ServerHost, _: f64, _: Option<&str>) {}
    }
    impl add_on::older::Heat for Hot {
        fn temperature(&self, _: &mut dyn ServerHost) -> f64 {
            300.0
        }
        fn add(&self, _: &mut dyn ServerHost, _: f64) {}
    }

    #[test]
    fn copies_of_an_extension_trait_are_one_handler_type_and_other_versions_are_refused() {
        let mut r = crate::parts::PartRegistrar::new("library");
        let furnace = (&mut r as &mut dyn Registrar).block_entity_type_key("test:furnace");
        (&mut r as &mut dyn Registrar).block_entity_capability(
            &library::HEAT,
            &furnace,
            |_: &mut dyn ServerHost, _: BlockSide| Some(Box::new(Hot) as Box<dyn library::Heat>),
        );
        r.mod_id = "add_on";
        r.mod_index = 1;
        let boiler = (&mut r as &mut dyn Registrar).block_entity_type_key("test:boiler");
        (&mut r as &mut dyn Registrar).block_entity_capability(
            &add_on::HEAT,
            &boiler,
            |_: &mut dyn ServerHost, _: BlockSide| Some(Box::new(Hot) as Box<dyn add_on::Heat>),
        );
        assert!(r.refused.is_empty(), "{:?}", r.refused);
        r.mod_id = "stale";
        r.mod_index = 2;
        (&mut r as &mut dyn Registrar).block_entity_capability(
            &add_on::older::HEAT,
            &boiler,
            |_: &mut dyn ServerHost, _: BlockSide| {
                Some(Box::new(Hot) as Box<dyn add_on::older::Heat>)
            },
        );
        r.mod_id = "plain";
        r.mod_index = 3;
        const PLAIN: CapabilityKey<dyn library::Heat> = CapabilityKey::new("test:heat");
        (&mut r as &mut dyn Registrar).block_entity_capability(
            &PLAIN,
            &boiler,
            |_: &mut dyn ServerHost, _: BlockSide| Some(Box::new(Hot) as Box<dyn library::Heat>),
        );
        assert_eq!(r.refused.len(), 2, "{:?}", r.refused);
        for (refusal, by) in r.refused.iter().zip(["stale", "plain"]) {
            assert!(
                refusal.starts_with("capability test:heat is answered with two handler types"),
                "{refusal}"
            );
            assert!(refusal.contains("extension Heat#"), "{refusal}");
            assert!(refusal.contains(&format!("by {by}")), "{refusal}");
        }
    }
}

/// Built-in transfer capabilities arrive proxyable, matching the NeoForge default a
/// forwarding block reads. `KINETIC` and a mod's own unmarked key stay false. A later
/// `false` mark on a built-in contradicts the game's seed and refuses registration.
#[cfg(test)]
mod builtin_proxy_tests {
    use crate::{
        CapabilityKey, ENERGY, ENERGY_LONG, FLUIDS, Hooks, Host, ITEMS, KINETIC, ModEntry,
        Registrar, RegistrationContext, STORAGE,
    };

    const TRANSFER: [&str; 5] = [
        "horizon:energy",
        "horizon:energy_long",
        "horizon:fluids",
        "horizon:items",
        "horizon:storage",
    ];
    const UNMARKED: CapabilityKey<dyn crate::EnergyHandler> =
        CapabilityKey::new("test:unmarked_proxy");

    fn sorted_proxyable(host: &dyn Host) -> Vec<String> {
        let mut names = crate::block_capability_proxyable_names(host);
        names.sort();
        names
    }

    fn assert_builtin_transfer_proxyable(host: &dyn Host) {
        assert_eq!(sorted_proxyable(host), TRANSFER);
        assert!(ITEMS.is_proxyable(host));
        assert!(FLUIDS.is_proxyable(host));
        assert!(ENERGY.is_proxyable(host));
        assert!(ENERGY_LONG.is_proxyable(host));
        assert!(STORAGE.is_proxyable(host));
        assert!(!KINETIC.is_proxyable(host));
        assert!(!UNMARKED.is_proxyable(host));
        assert!(!crate::block_capability_proxyable(host, KINETIC.name));
        assert!(!crate::block_capability_proxyable(host, UNMARKED.name));
    }

    #[test]
    fn builtin_transfer_capabilities_are_proxyable_before_parts_install() {
        crate::testing::with_mods(Vec::<ModEntry>::new().into(), || {
            crate::testing::rebuild_parts(|| {
                let host = crate::testing::FakeHost::new();
                assert_builtin_transfer_proxyable(&host);
                Ok::<(), ()>(())
            })
            .unwrap();
        });
    }

    #[test]
    fn builtin_transfer_capabilities_are_proxyable_with_no_mod_marks() {
        crate::testing::with_mods(Vec::<ModEntry>::new().into(), || {
            crate::__private::part_tests::install_parts_fixture(&[]).unwrap();
            let host = crate::testing::FakeHost::new();
            assert_builtin_transfer_proxyable(&host);
        });
    }

    struct RepeatItemsTrue;
    #[mod_api::__subscriptions]
    impl Hooks for RepeatItemsTrue {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            assert!(r.block_capability_proxyable(ITEMS.name));
            r.set_capability_proxyable(&ITEMS, true);
            r.set_capability_proxyable(&ITEMS, true);
            assert!(r.block_capability_proxyable(ITEMS.name));
        }
    }

    #[test]
    fn repeating_a_true_mark_on_a_builtin_transfer_capability_loads() {
        let mods: crate::Mods =
            vec![ModEntry::new("repeat_items", Box::new(RepeatItemsTrue))].into();
        crate::testing::with_mods(mods.clone(), || {
            crate::__private::part_tests::install_parts_fixture(&mods).unwrap();
            let host = crate::testing::FakeHost::new();
            assert!(ITEMS.is_proxyable(&host));
            assert_eq!(sorted_proxyable(&host), TRANSFER);
        });
    }

    struct ContradictItemsFalse;
    #[mod_api::__subscriptions]
    impl Hooks for ContradictItemsFalse {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            r.set_capability_proxyable(&ITEMS, false);
        }
    }

    #[test]
    fn contradicting_a_builtin_transfer_mark_refuses_registration() {
        let mods: crate::Mods = vec![ModEntry::new(
            "contradict_items",
            Box::new(ContradictItemsFalse),
        )]
        .into();
        crate::testing::with_mods(mods.clone(), || {
            let errors = crate::__private::part_tests::install_parts_fixture(&mods).unwrap_err();
            assert!(
                errors.iter().any(|error| {
                    error.contains("contradict_items")
                        && error.contains("horizon:items")
                        && error.contains("proxyable=false")
                        && error.contains("built-in proxyable=true mark Horizon seeds")
                        && error.contains("remove the explicit proxyable=false mark")
                }),
                "{errors:?}"
            );
            let host = crate::testing::FakeHost::new();
            // Failed registration must not publish the attempted last value.
            assert!(ITEMS.is_proxyable(&host));
            assert_eq!(sorted_proxyable(&host), TRANSFER);
        });
    }
}
