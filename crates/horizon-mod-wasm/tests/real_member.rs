//! The build-tool fixture is a real shared module, not a component.
// Generated fixtures exercise every shape; TODO(arismoko/horizon#2273): make the generator emit clippy-clean code.
#![allow(clippy::all, unused_comparisons, unreachable_patterns, dead_code)]
#[path = "fixture/src/lending.rs"]
mod lending;
use horizon_mod_package::manifest::Package;
use horizon_mod_wasm::{WasmPackage, load};

struct Quiet;
impl mod_api::Host for Quiet {}
mod_api::impl_host_areas!(Quiet, except(items));
impl mod_api::prelude::ItemsHost for Quiet {
    fn item_key(&self, id: &mod_api::Identifier) -> Option<mod_api::ItemKey> {
        mod_api::__private::item_key_by_identifier(id)
    }
}
impl mod_api::ClientHost for Quiet {}
mod_api::impl_client_host_areas!(Quiet);
impl mod_api::ServerHost for Quiet {}
mod_api::impl_server_host_areas!(Quiet, except(projectiles));
static OWNER_LAUNCH_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
impl mod_api::prelude::ProjectilesServerHost for Quiet {
    fn spawn_projectile_from_rotation(
        &mut self,
        owner: mod_api::LivingRef,
        kind: &mod_api::Identifier,
        stack: &mod_api::ItemStack,
        offset: f32,
        power: f32,
        spread: f32,
    ) -> Option<mod_api::ProjectileRef> {
        assert_eq!(
            owner,
            mod_api::LivingRef::new(mod_api::EntityRef::new(mod_api::WorldEpoch::new(1), 21))
        );
        assert_eq!(kind.to_string(), "minecraft:snowball");
        assert_eq!(stack.count(), 16);
        assert_eq!((offset, power, spread), (0.0, 1.5, 1.0));
        OWNER_LAUNCH_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // This lower-layer harness has no Game and therefore no live owner.
        None
    }
}

#[test]
#[ignore = "needs HORIZON_WASM_STD or HORIZON_WASM_FIXTURE_RAW; prints a member's sections"]
fn dump_members() {
    crate::test_stack::on_guest_stack(|| {
        for (name, path) in [
            ("std", "HORIZON_WASM_STD"),
            ("fixture", "HORIZON_WASM_FIXTURE_RAW"),
        ] {
            let Ok(path) = std::env::var(path) else {
                println!("=== {name} === skipped: {path} is not set");
                continue;
            };
            let bytes = std::fs::read(path).unwrap();
            println!("=== {name} ===");
            for payload in wasmparser::Parser::new(0).parse_all(&bytes) {
                match payload.unwrap() {
                    wasmparser::Payload::CustomSection(s) if s.name() == "dylink.0" => {
                        println!("dylink.0: {:02x?}", s.data())
                    }
                    wasmparser::Payload::ImportSection(s) => {
                        for i in s.into_imports() {
                            println!("import: {:?}", i.unwrap());
                        }
                    }
                    wasmparser::Payload::ExportSection(s) => {
                        for e in s {
                            println!("export: {:?}", e.unwrap());
                        }
                    }
                    _ => {}
                }
            }
        }
    })
}

#[test]
#[ignore = "needs HORIZON_WASM_FIXTURE and HORIZON_WASM_STD, which the wasm-mods workflow builds"]
fn real_member() {
    crate::test_stack::on_guest_stack(|| {
        let (Ok(fixture), Ok(std)) = (
            std::env::var("HORIZON_WASM_FIXTURE"),
            std::env::var("HORIZON_WASM_STD"),
        ) else {
            panic!(
                "HORIZON_WASM_FIXTURE and HORIZON_WASM_STD must be set: run with the wasm-mods workflow's environment"
            );
        };
        mod_api::__private::initialize().unwrap();
        let path = std::path::Path::new(&fixture);
        let manifest = Package::read(path).unwrap().manifest;
        let info = mod_api::PackageInfo::new(
            manifest.id.clone(),
            manifest.version.clone(),
            mod_api::PackageKind::Code,
            mod_api::Side::Both,
            vec![manifest.id.clone()],
            Vec::new(),
        );
        let package = WasmPackage {
            manifest,
            module: Package::read_wasm(path).unwrap(),
        };
        let loaded = load(&std::fs::read(std).unwrap(), vec![package]);
        assert!(loaded.refused.is_empty(), "{:?}", loaded.refused);
        assert_eq!(loaded.manifests().len(), 1);
        loaded.initialize(&[info]).expect("guest initialization");
        mod_api::testing::with_mods(loaded.into_mods().into(), || {
            mod_api::__private::install_parts(
                mod_api::__private::mods(),
                &mod_api::__private::part_tests::rule_schema(),
                |_| false,
            )
            .unwrap();
            assert!(
                mod_api::__private::block_entity_types()
                    .iter()
                    .any(|kind| kind.id == "wasm_fixture:counter")
            );
            mod_api::__private::mark_game_thread();
            // This harness now owns a live world, just like the engine thread that
            // invokes these gameplay hooks. Loading and registration above run in Packages.
            let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            let wants_body = |id: &str| {
                mod_api::__private::client_packet_body_listened(
                    &mod_api::Identifier::parse(id).unwrap(),
                )
            };
            assert!(wants_body("minecraft:ping"));
            assert!(!wants_body("minecraft:level_chunk_with_light"));
            // Independent expected values cross the actual wasm guest boundary. Game packet
            // and observer behavior must be checked at the higher client layer, not by Quiet.
            for key in [
                mod_api::InteractionKey::Attack,
                mod_api::InteractionKey::Use,
                mod_api::InteractionKey::PickBlock,
            ] {
                for (hand, attempt, expected_cancel, expected_swing) in [
                    (
                        mod_api::Hand::Main,
                        mod_api::InteractionAttempt::Press,
                        false,
                        false,
                    ),
                    (
                        mod_api::Hand::Main,
                        mod_api::InteractionAttempt::Held,
                        false,
                        true,
                    ),
                    (
                        mod_api::Hand::Off,
                        mod_api::InteractionAttempt::Press,
                        true,
                        false,
                    ),
                    (
                        mod_api::Hand::Off,
                        mod_api::InteractionAttempt::Held,
                        true,
                        true,
                    ),
                ] {
                    let (mut swing, mut canceled) = (true, false);
                    mod_api::dispatch_interaction_key_mapping_triggered(
                        &mut Quiet,
                        key,
                        hand,
                        attempt,
                        &mut swing,
                        &mut canceled,
                    );
                    assert_eq!(
                        (canceled, swing),
                        (expected_cancel, expected_swing),
                        "{key:?} {hand:?} {attempt:?}"
                    );
                }
            }
            lending::check(&mut Quiet);
            // Exercise the same three subscriptions as the native residency regression.
            // The guest only observes; terminal falling-block retirement belongs to
            // the engine and does not depend on the listener's target.
            let mut listened = false;
            mod_api::dispatch_entity_tick_listened(&mut Quiet, &mut listened);
            assert!(listened);
            let mut canceled = false;
            mod_api::dispatch_entity_tick_pre(
                &mut Quiet,
                "minecraft:overworld",
                71,
                "minecraft:item",
                &mut canceled,
            );
            assert!(!canceled);
            mod_api::dispatch_entity_tick_post(
                &mut Quiet,
                "minecraft:overworld",
                71,
                "minecraft:item",
            );
            let mut entity =
                mod_api::ModBlockEntity::new("wasm_fixture:counter".into(), Default::default());
            mod_api::dispatch_block_entity_tick(
                &mut Quiet,
                &mut mod_api::BlockEntityTickReply::Changed,
                [0, 64, 0],
                &mut entity,
            );
            assert_eq!(entity.data, [23]);
            mod_api::__private::resolve_items([
                "minecraft:snowball",
                "minecraft:bow",
                "minecraft:paper",
            ])
            .unwrap();
            lending::check_death(
                &mut Quiet,
                mod_api::__private::item_key("minecraft:bow").unwrap(),
            );
            let mut launch = mod_api::ModBlockEntity::new(
                "wasm_fixture:owner_launch".into(),
                Default::default(),
            );
            mod_api::dispatch_block_entity_tick(
                &mut Quiet,
                &mut mod_api::BlockEntityTickReply::Changed,
                [0, 64, 0],
                &mut launch,
            );
            assert_eq!(
                launch.data,
                [2],
                "the real wasm guest receives the launch refusal"
            );
            assert_eq!(
                OWNER_LAUNCH_CALLS.load(std::sync::atomic::Ordering::Relaxed),
                1,
                "the guest must cross the owner-launch host boundary exactly once"
            );
            for key in ["entity_pre_calls", "entity_post_calls"] {
                assert_eq!(
                    entity.nbt.get(&key.into()),
                    Some(&mod_api::Tag::Int(1)),
                    "{key}"
                );
            }
            assert_eq!(
                entity.nbt.get(&"counter".into()),
                Some(&mod_api::Tag::Int(17))
            );
            // An answered collect run by the wasm guest: its entry comes back named after it.
            let mut types = Vec::new();
            {
                use mod_api::__private::game::RegistrationContextNew;
                mod_api::dispatch_register_json_animation_types(
                    &mod_api::RegistrationContext::new(),
                    &mut types,
                );
            }
            let named: Vec<_> = types
                .iter()
                .map(|entry| (entry.answer.clone(), entry.mod_id))
                .collect();
            assert_eq!(
                named,
                [(
                    mod_api::JsonAnimationType::Target(
                        mod_api::Identifier::parse("wasm_fixture:pulse").unwrap()
                    ),
                    "wasm_fixture"
                )]
            );
            // Both standalone outputs cross the real wasm boundary, with host-owned
            // attribution even when source/result namespaces do not match the mod.
            {
                use mod_api::__private::game::RegistrationContextNew;
                let mut models = vec!["native:kept".to_owned()];
                let mut forms = Vec::new();
                mod_api::dispatch_standalone_models(
                    &mod_api::RegistrationContext::new(),
                    &mut models,
                    &mut forms,
                );
                assert_eq!(models, ["native:kept", "wasm_fixture:block/plain"]);
                assert_eq!(forms.len(), 2);
                assert!(forms.iter().all(|entry| entry.mod_id == "wasm_fixture"));
                assert_eq!(
                    forms[0].answer,
                    mod_api::StandaloneModelForm::Rotated {
                        id: "another_namespace:east".into(),
                        model: "dependency:block/arrow".into(),
                        turns: [2, 1, 3],
                        uvlock: true,
                    }
                );
                assert_eq!(
                    forms[1].answer,
                    mod_api::StandaloneModelForm::Combined {
                        id: "wasm_fixture:assembly".into(),
                        parts: vec![
                            "dependency:block/base".into(),
                            "dependency:block/overlay".into()
                        ],
                    }
                );
            }
        });
    })
}

#[path = "../src/test_stack.rs"]
mod test_stack;
