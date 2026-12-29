//! Run the declaring guest through Wasmtime and the generated Host imports.
use mod_api::__private::game::BackendRefOf;
use mod_api::*;
struct World(
    DatapackRegistrySet,
    std::cell::Cell<[u32; 3]>,
    std::cell::Cell<bool>,
    std::collections::HashMap<TagKey, Vec<ItemKey>>,
);
impl Host for World {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
}
impl Backend for World {}
mod_api::impl_backend_areas!(World, except(levels));
impl mod_api::prelude::LevelsClientBackend for World {}
mod_api::impl_host_areas!(World, except(levels, keys, tags, items));
impl mod_api::prelude::ItemsHost for World {
    fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
        mod_api::__private::item_key_by_identifier(id)
    }
}
impl mod_api::prelude::TagsHost for World {
    fn tags(&self) -> &dyn Tags {
        self
    }
}
impl Tags for World {
    fn key(&self, id: &Identifier) -> Option<TagKey> {
        mod_api::__private::tag_key(id)
    }
    fn lookup_items(&self, key: TagKey) -> ItemTagLookup {
        self.3
            .get(&key)
            .cloned()
            .map_or(ItemTagLookup::Missing, ItemTagLookup::Members)
    }
    fn items(&self, key: TagKey) -> Option<Vec<ItemKey>> {
        Some(self.3.get(&key).cloned().unwrap_or_default())
    }
}
impl mod_api::prelude::LevelsHost for World {
    fn is_loaded(&self, id: &str) -> bool {
        if id == "datapack_fixture_completed" {
            self.2.set(true);
        }
        id == "datapack_fixture" || id == "datapack_fixture_completed"
    }
}
impl mod_api::prelude::KeysHost for World {
    fn registry_entry(&self, registry: &str, id: &str) -> Option<RegistryEntry> {
        // The game's built-in block registry, which the datapack set does not hold.
        (self.0.contains_entry(registry, id)
            || (registry, id) == ("minecraft:block", "minecraft:stone"))
            .then(|| {
                RegistryEntry::new(
                    Identifier::parse(registry).unwrap(),
                    Identifier::parse(id).unwrap(),
                )
            })
    }
    fn registry_entries(&self, registry: &str) -> Option<Vec<Identifier>> {
        self.0
            .entries(registry)
            .ok()?
            .into_iter()
            .map(|id| Identifier::parse(id).ok())
            .collect()
    }
    fn registry_entry_key_slot(&self, entry: &RegistryEntry) -> Option<u32> {
        (entry.registry.to_string() == "minecraft:block"
            && entry.id.to_string() == "minecraft:stone")
            .then_some(5)
    }
    fn registry_entry_in_tag(&self, entry: &RegistryEntry, tag: &str) -> Option<bool> {
        self.0
            .tag_contains(&entry.registry.to_string(), &entry.id.to_string(), tag)
    }
}
impl mod_api::prelude::LevelsBackend for World {
    fn level_datapack_entries(&self, _: LevelRef, registry: &str) -> Option<Vec<String>> {
        let mut calls = self.1.get();
        calls[0] += 1;
        self.1.set(calls);
        Some(
            self.0
                .entries(registry)
                .ok()?
                .into_iter()
                .map(str::to_owned)
                .collect(),
        )
    }
    fn level_datapack_handle(
        &self,
        _: LevelRef,
        registry: &str,
        entry: &str,
    ) -> Result<DatapackHandle, DatapackReadError> {
        let mut calls = self.1.get();
        calls[1] += 1;
        self.1.set(calls);
        self.0.handle(registry, entry)
    }
    fn level_datapack_read(
        &self,
        _: LevelRef,
        handle: &DatapackHandle,
    ) -> Result<Vec<(String, DatapackValue)>, DatapackReadError> {
        let mut calls = self.1.get();
        calls[2] += 1;
        self.1.set(calls);
        Ok(self.0.get(handle)?.values.clone())
    }
}
impl ServerHost for World {}
mod_api::impl_server_host_areas!(World);
#[test]
#[ignore = "daily"]
fn real_wasm_datapack_reads_preserve_values_and_ordering() {
    crate::test_stack::on_guest_stack(|| {
        struct Logger;
        impl log::Log for Logger {
            fn enabled(&self, _: &log::Metadata<'_>) -> bool {
                true
            }
            fn log(&self, record: &log::Record<'_>) {
                eprintln!("{}", record.args());
            }
            fn flush(&self) {}
        }
        let _ = log::set_logger(&Logger);
        log::set_max_level(log::LevelFilter::Warn);
        use horizon_mod_package::manifest::Package;
        use horizon_mod_wasm::{WasmPackage, load};
        let path = std::env::var("HORIZON_WASM_FIXTURE").unwrap();
        let manifest = Package::read(std::path::Path::new(&path)).unwrap().manifest;
        let info = PackageInfo::new(
            manifest.id.clone(),
            manifest.version.clone(),
            PackageKind::Code,
            Side::Both,
            vec![manifest.id.clone()],
            vec![],
        );
        let loaded = load(
            &std::fs::read(std::env::var("HORIZON_WASM_STD").unwrap()).unwrap(),
            vec![WasmPackage {
                manifest,
                module: Package::read_wasm(std::path::Path::new(&path)).unwrap(),
            }],
        );
        assert!(loaded.refused.is_empty(), "{:?}", loaded.refused);
        loaded.initialize(&[info]).unwrap();
        let declaration = DatapackRegistryDeclaration {
            mod_id: "wasm_fixture".into(),
            key: "wasm_fixture:spell".into(),
            fields: vec![DatapackField::required(
                "power",
                DatapackFieldKind::Int { min: 0, max: 100 },
            )],
            sync: DatapackRegistrySync::ServerOnly,
        };
        let mut candidate = DatapackCandidate::build(
            &[declaration],
            &[
                (
                    "data/wasm_fixture/wasm_fixture/spell/fire.json".into(),
                    vec![("pack".to_owned(), br#"{"power":7}"#.to_vec())],
                ),
                (
                    "data/addon/wasm_fixture/spell/ice.json".into(),
                    vec![("pack".to_owned(), br#"{"power":3}"#.to_vec())],
                ),
            ],
        )
        .unwrap();
        candidate
            .bind_tags(
                "wasm_fixture:spell",
                [("wasm_fixture:hot".into(), vec!["wasm_fixture:fire".into()])].into(),
            )
            .unwrap();
        let mut world = World(
            DatapackRegistrySet::first(candidate, 8),
            std::cell::Cell::new([0; 3]),
            std::cell::Cell::new(false),
            Default::default(),
        );
        mod_api::testing::with_mods(loaded.into_mods().into(), || {
            mod_api::__private::mark_game_thread();
            let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            mod_api::testing::FakeRegistries::default()
                .resolve_items(
                    ["minecraft:coal", "minecraft:stick"].map(|id| Identifier::parse(id).unwrap()),
                )
                .unwrap();
            let key =
                |name| mod_api::__private::tag_key(&Identifier::parse(name).unwrap()).unwrap();
            world.3.insert(key("wasm_fixture:empty"), vec![]);
            world.3.insert(
                key("wasm_fixture:ordered"),
                vec![
                    mod_api::__private::item_key("minecraft:stick").unwrap(),
                    mod_api::__private::item_key("minecraft:coal").unwrap(),
                ],
            );
            mod_api::dispatch_server_started(&mut world, true);
            assert!(
                world.2.get(),
                "all assertions in the guest must finish; calls: {:?}",
                world.1.get()
            );
            assert_eq!(
                world.1.get(),
                [2, 2, 1],
                "the real guest must execute all three host imports"
            );
        });
    })
}

#[path = "../src/test_stack.rs"]
mod test_stack;
