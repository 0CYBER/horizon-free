use crate::{
    EntityTypeKey,
    content::registry_keys,
    wire::{Reader, Writer},
};

#[test]
fn entity_type_key_derive_checks_host_slots_and_round_trips() {
    registry_keys::resolve_entity_types(["minecraft:zombie", "minecraft:player"]).unwrap();
    let zombie = registry_keys::resolved_entity_type_key("minecraft:zombie").unwrap();
    let player = registry_keys::resolved_entity_type_key("minecraft:player").unwrap();
    assert_ne!(zombie, player);
    assert_eq!(
        registry_keys::resolved_entity_type_key("zombie"),
        Some(zombie)
    );
    assert_eq!(
        registry_keys::resolved_entity_type_key_parts(&["minecraft:", "zombie"]),
        Some(zombie)
    );
    assert_eq!(
        registry_keys::resolved_entity_type_key("test:missing"),
        None
    );
    let mut bytes = Writer::new();
    bytes.put(&zombie);
    assert_eq!(bytes.bytes(), &u32::from(&zombie).to_le_bytes());
    assert_eq!(
        Reader::decode::<EntityTypeKey>(bytes.bytes()).unwrap(),
        zombie
    );
    assert!(Reader::decode::<EntityTypeKey>(&u32::MAX.to_le_bytes()).is_err());
    assert_eq!(
        registry_keys::entity_type_key_id(zombie).as_deref(),
        Some("minecraft:zombie")
    );
}

#[test]
fn entity_type_key_category_reads_from_backend_and_returns_none_without_one() {
    struct BareHost;
    impl crate::Host for BareHost {}
    crate::impl_host_areas!(BareHost);

    struct CategoryHost {
        zombie: EntityTypeKey,
    }
    impl crate::Host for CategoryHost {
        fn backend(&self) -> Option<crate::BackendRef<'_>> {
            Some(crate::BackendRef::of(self))
        }
    }
    impl crate::host::keys::KeysBackend for CategoryHost {
        fn entity_type_category(&self, key: EntityTypeKey) -> Option<crate::MobCategory> {
            Some(if key == self.zombie {
                crate::MobCategory::Monster
            } else {
                crate::MobCategory::Misc
            })
        }
    }
    impl crate::Backend for CategoryHost {}
    crate::impl_host_areas!(CategoryHost);
    crate::impl_backend_areas!(CategoryHost, except(keys));

    registry_keys::resolve_entity_types(["minecraft:zombie", "minecraft:player"]).unwrap();
    let zombie = registry_keys::resolved_entity_type_key("minecraft:zombie").unwrap();
    let player = registry_keys::resolved_entity_type_key("minecraft:player").unwrap();

    assert_eq!(zombie.category(&BareHost), None);

    let host = CategoryHost { zombie };
    assert_eq!(zombie.category(&host), Some(crate::MobCategory::Monster));
    assert_eq!(player.category(&host), Some(crate::MobCategory::Misc));
}
