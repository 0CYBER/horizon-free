//! The loader's worker must retain the owning test installation, not an empty TLS context.
use super::*;
use std::sync::Arc;

struct Owner;
impl mod_api::Hooks for Owner {
    fn subscribed(&self) -> &'static [Option<mod_api::HookId>] {
        &[]
    }
    fn register(&self, registrar: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        registrar.block_key("minecraft:stone");
    }
}

#[test]
fn persistent_registries_record_mod_namespaces_and_skip_network_menus() {
    use horizon_protocol::registry::{Builtin, Ids};
    let ids =
        |names: &[&str]| Ids::from_names(names.iter().map(|name| (*name).to_owned()).collect());
    let builtin = Builtin {
        registries: [
            ("minecraft:item", ids(&["minecraft:stone", "items:widget"])),
            (
                "minecraft:potion",
                ids(&["minecraft:healing", "brews:swift"]),
            ),
            (
                "minecraft:villager_profession",
                ids(&["minecraft:farmer", "jobs:smith"]),
            ),
            (
                "minecraft:villager_type",
                ids(&["minecraft:plains", "folk:desert"]),
            ),
            (
                "minecraft:attribute",
                ids(&["minecraft:speed", "stats:mana"]),
            ),
            (
                "minecraft:data_component_type",
                ids(&["minecraft:damage", "parts:custom"]),
            ),
            (
                "minecraft:point_of_interest_type",
                ids(&["minecraft:home", "homes:bed"]),
            ),
            ("minecraft:menu", ids(&["minecraft:chest", "screens:panel"])),
        ]
        .into_iter()
        .map(|(registry, ids)| (registry.to_owned(), ids))
        .collect(),
    };
    assert_eq!(
        persistent_registry_namespaces(&builtin, ["minecraft:vanilla", "declared:attr"]),
        [
            "brews", "declared", "folk", "homes", "items", "jobs", "parts", "stats"
        ]
    );
}

#[test]
#[ignore = "daily"]
fn loader_workers_keep_owning_mod_sets_and_share_only_matching_numeric_payloads() {
    let prepared = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources are required"),
    );
    let scratch = tempfile::tempdir().unwrap();
    // The real loader needs these three inputs. Cache writes must never touch a shared root.
    for name in ["horizon-resources.json", "facts.json", "block-tags.json"] {
        std::fs::copy(prepared.join(name), scratch.path().join(name)).unwrap();
    }
    let first: mod_api::Mods = Arc::from([mod_api::ModEntry::new("loader_first", Box::new(Owner))]);
    let second: mod_api::Mods =
        Arc::from([mod_api::ModEntry::new("loader_second", Box::new(Owner))]);
    let root = scratch.path();
    let loaded: Vec<_> = std::thread::scope(|owners| {
        [first.clone(), first, second]
            .into_iter()
            .map(|mods| {
                owners.spawn(move || {
                    mod_platform::testing::with_mods(mods, || {
                        mod_platform::__private::part_tests::install_parts_fixture(
                            mod_api::__private::mods(),
                        )
                        .unwrap();
                        let ids: Vec<_> = mod_api::__private::installed_code_ids().collect();
                        let stone =
                            mod_platform::__private::part_tests::block_key("minecraft:stone");
                        let installation = mod_api::__private::registry_installation_identity();
                        assert!(installation.1.is_some());
                        std::thread::scope(|workers| {
                            // A plain spawn loses the test-local Parts installation.
                            let raw = workers
                                .spawn(mod_api::__private::registry_installation_identity)
                                .join()
                                .unwrap();
                            assert!(raw.1.is_none());
                            assert_ne!(raw, installation);
                            named_scope(workers, "installation-test", move || {
                                assert_eq!(
                                    mod_api::__private::registry_installation_identity(),
                                    installation
                                );
                                assert_eq!(
                                    mod_api::__private::installed_code_ids().collect::<Vec<_>>(),
                                    ids
                                );
                                assert_eq!(
                                    mod_platform::__private::part_tests::block_key(
                                        "minecraft:stone"
                                    ),
                                    stone
                                );
                                horizon_client::assets::Assets::load(root).unwrap().registry
                            })
                            .join()
                            .unwrap()
                        })
                    })
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|owner| owner.join().unwrap())
            .collect()
    });
    // Different Parts epochs keep different worker owners, even with the same Mods Arc.
    assert!(!std::ptr::eq(loaded[0], loaded[1]));
    let state = |registry: &'static horizon_world::registry::BlockRegistry| {
        registry
            .state(registry.default_state("minecraft:stone").unwrap())
            .unwrap()
    };
    // References to the same immutable Vec element prove payload sharing without a new API.
    assert!(std::ptr::eq(state(loaded[0]), state(loaded[1])));
    assert!(!std::ptr::eq(state(loaded[0]), state(loaded[2])));
}

/// A menu load for a role with no window (a dedicated server) prepares the
/// game's own handoff tables but no renderer textures: nothing uploads them,
/// and preparing them is what panicked an isolated server load.
#[test]
#[ignore = "daily"]
fn a_server_role_load_prepares_no_window_textures() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources are required"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        Instant::now(),
        true,
        crate::game::execution_role::ExecutionRole::DedicatedServer,
        &Progress::new(),
        &mut |_, _| {},
    )
    .unwrap();
    let Loaded {
        game_cpu,
        renderer_cpu,
        rest_loader,
        ..
    } = loaded;
    if let Some(rest) = rest_loader {
        let _ = rest.handle.join();
    }
    assert!(
        game_cpu.is_some(),
        "the game's handoff tables still prepare"
    );
    assert!(
        renderer_cpu.is_none(),
        "a server role prepares no window textures"
    );
}
