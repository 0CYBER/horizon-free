//! Native behavioral coverage of the explicit default-provider domain cutover.
#[cfg(test)]
mod tests {
    use crate::{
        ENERGY, FLUIDS, Hooks, Host, ITEM_FLUIDS, ITEM_ITEMS, ITEMS, ModEntry, Registrar,
        RegistrationContext, STORAGE,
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
            assert_eq!(self.calls.load(Ordering::SeqCst), 0);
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
        }
    }

    #[test]
    fn a_kept_container_is_answered_for_its_block_while_its_mod_is_on() {
        // Installed for dispatch as well, so the mod can be switched off.
        let mods: crate::Mods = vec![ModEntry::new("keeper", Box::new(Keeper))].into();
        crate::__private::install(mods.clone());
        crate::__private::part_tests::install_parts_fixture(&mods).unwrap();
        let keeps = mod_vocab::__private::parts_installation::block_container_keeps_contents;
        // Only the block the mod named keeps its stacks; its other container scatters.
        assert!(keeps("keeper:machine"));
        assert!(!keeps("keeper:chest"));
        // A switched-off mod keeps nothing: the game scatters the stacks again.
        assert!(crate::__private::set_mod_enabled("keeper", false));
        assert!(!keeps("keeper:machine"));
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
        r.block_capability(&crate::ENERGY_LONG, &battery, |_, _, _, _, _, _| {});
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
