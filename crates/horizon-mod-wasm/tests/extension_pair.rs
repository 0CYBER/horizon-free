//! Native and wasm mods share capabilities, hooks, registries, Part kinds and server services
//! both ways (#27537, #28057). The wasm mod (`tests/extension-pair`, built with
//! `cargo horizon-mod build --wasm`) goes through the production loader, the native one is a
//! compiled-in mod entry as the game's are, and both are installed into one game. Each side asks
//! the game for the other's extensions using its own copy of each key and interface.
//!
//! Run it with the built package and this tree's shared std, as `groups.rs` and `real_library.rs`:
//! `HORIZON_WASM_EXTENSION_PAIR=$PWD/crates/horizon-mod-wasm/tests/extension-pair/target/horizon-mod/extension_wasm.hmod
//! HORIZON_WASM_STD=$PWD/target/horizon-wasm-std.wasm cargo test -p horizon-mod-wasm --test extension_pair`.
use mod_api::__private::game::{BackendRefOf, Fields};
use mod_api::{
    Backend, BackendRef, BlockEntityRef, BlockEntityTypeKey, BlockSide, CapabilityKey, Flow, Hooks,
    Host, LevelRef, ModEntry, Registrar, RegistrationContext, ServerChatEvent, ServerHost, Text,
    WorldEpoch,
};
use std::sync::Mutex;

#[path = "extension_pair/mod_hooks.rs"]
mod mod_hooks;
#[path = "extension_pair/part_kinds.rs"]
mod part_kinds;
#[path = "extension_pair/registries.rs"]
mod registries;
#[path = "extension_pair/services.rs"]
mod services;

/// Where the test world's two block entities are: the native mod answers the first, the wasm mod
/// the second.
const CHEM_BOX: [i32; 3] = [0, 64, 0];
const HEAT_BOX: [i32; 3] = [1, 64, 0];

/// The native library's Wire type and handler trait (the wasm mod writes its own copy).
#[derive(Clone, Debug, Default, PartialEq, mod_api::Wire)]
pub struct ChemicalStack {
    pub chemical: String,
    pub amount: u64,
}

#[mod_api::extension]
pub trait ChemicalHandler: Send + Sync {
    fn tanks(&self, host: &mut dyn ServerHost) -> usize;
    fn contents(&self, host: &mut dyn ServerHost, tank: usize) -> Option<ChemicalStack>;
    fn insert(&self, host: &mut dyn ServerHost, stack: &ChemicalStack) -> u64;
}
const CHEMICAL: CapabilityKey<dyn ChemicalHandler> = CapabilityKey::extension("test:chemical");

/// The wasm mod's handler trait, as the native mod writes its copy.
#[mod_api::extension]
pub trait Heat: Send + Sync {
    fn temperature(&self, host: &mut dyn ServerHost) -> f64;
    fn add(&self, host: &mut dyn ServerHost, joules: f64, by: Option<&str>) -> f64;
    fn reset(&self, host: &mut dyn ServerHost, fail: bool);
}
const HEAT: CapabilityKey<dyn Heat> = CapabilityKey::extension("test:heat");

/// The native mod's tank of 1000: it lives in the game's memory only.
static TANK: Mutex<Option<ChemicalStack>> = Mutex::new(None);

struct Tank;
impl ChemicalHandler for Tank {
    fn tanks(&self, _: &mut dyn ServerHost) -> usize {
        1
    }
    fn contents(&self, _: &mut dyn ServerHost, tank: usize) -> Option<ChemicalStack> {
        (tank == 0).then(|| TANK.lock().unwrap().clone()).flatten()
    }
    fn insert(&self, _: &mut dyn ServerHost, stack: &ChemicalStack) -> u64 {
        let mut held = TANK.lock().unwrap();
        let held = held.get_or_insert_with(|| ChemicalStack {
            chemical: stack.chemical.clone(),
            amount: 0,
        });
        if held.chemical != stack.chemical {
            return 0;
        }
        let went = stack.amount.min(1000 - held.amount);
        held.amount += went;
        went
    }
}

/// The native mod: answers `CHEMICAL` for the chem box and, on `heat`, asks the wasm mod's heat box.
struct Native;
#[mod_api::__subscriptions]
impl Hooks for Native {
    fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
        mod_hooks::register(registrar);
        part_kinds::register(registrar);
        registries::register(registrar);
        services::register(registrar);
        let kind = registrar.block_entity_type_key("test:chem_box");
        registrar.block_entity_capability(&CHEMICAL, &kind, |_, at: BlockSide| {
            (at.pos == CHEM_BOX).then(|| Box::new(Tank) as Box<dyn ChemicalHandler>)
        });
    }

    fn server_chat(&self, host: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Flow {
        if let Some(result) = services::chat(host, event) {
            return result;
        }
        if event.raw_text != "heat" {
            let answer = match event.raw_text {
                "registries" => format!("extension_native: {}", registries::reply(host)),
                "filter_native" => format!("extension_native: {}", part_kinds::filter(host)),
                "small fill" => mod_hooks::fill(host, 2),
                "large fill" => mod_hooks::fill(host, 3),
                _ => return Flow::Continue,
            };
            *event.message = Text::literal(answer);
            return Flow::Continue;
        }
        let handler = host
            .level("minecraft:overworld")
            .and_then(|level| level.capability(host, &HEAT, HEAT_BOX, None));
        let answer = match handler {
            None => "none".to_owned(),
            Some(heat) => {
                let before = heat.temperature(host);
                let after = heat.add(host, 1500.0, Some("extension_native"));
                let anonymous = heat.add(host, 1000.0, None);
                format!("before={before} after={after},{anonymous}")
            }
        };
        *event.message = Text::literal(format!("extension_native: {answer}"));
        Flow::Continue
    }
}

struct World;

fn overworld() -> LevelRef {
    LevelRef::new(WorldEpoch::new(1), mod_api::DimensionKey::OVERWORLD)
}

impl mod_api::prelude::LevelsBackend for World {
    fn level_in_place(&self, level: LevelRef) -> bool {
        level == overworld()
    }
}
impl mod_api::prelude::BlockEntitiesBackend for World {
    fn block_entity_kind(&self, entity: BlockEntityRef) -> Option<BlockEntityTypeKey> {
        let kind = match entity.fields().position {
            CHEM_BOX => "test:chem_box",
            HEAT_BOX => "test:heat_box",
            _ => return None,
        };
        mod_api::__private::block_entity_type_key(kind)
    }
}
impl Backend for World {}
mod_api::impl_backend_areas!(World, except(block_entities, levels));
impl mod_api::prelude::LevelsClientBackend for World {}
impl mod_api::prelude::EntitiesHost for World {
    fn level(&self, dimension: &str) -> Option<LevelRef> {
        (dimension == "minecraft:overworld").then(overworld)
    }
}
impl mod_api::prelude::BlockEntitiesHost for World {
    fn block_entity(&self, level: LevelRef, position: [i32; 3]) -> Option<BlockEntityRef> {
        Some(mod_api::__private::game::block_entity_ref(
            level, position, 1,
        ))
    }
}
impl Host for World {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
}
mod_api::impl_host_areas!(World, except(block_entities, entities));
impl ServerHost for World {}
mod_api::impl_server_host_areas!(World);

/// Sends `text` as a chat line to every mod, as the game's chat does, and returns the replies.
fn chat(text: &str) -> Vec<String> {
    chat_with(&mut World, text)
}

fn chat_with(host: &mut dyn ServerHost, text: &str) -> Vec<String> {
    let mut answers = Vec::new();
    for entry in mod_api::__private::mods().iter() {
        let mut message = Text::literal("");
        let mut replies = Vec::new();
        let mut event = ServerChatEvent {
            cancelled: false,
            player_id: 1,
            player: 1,
            username: "tester",
            raw_text: text,
            message: &mut message,
            replies: &mut replies,
        };
        entry.fields().hooks.server_chat(host, &mut event);
        let mod_api::text::TextContent::Literal(answer) = message.content else {
            panic!("expected a literal reply")
        };
        if !answer.is_empty() {
            answers.push(answer);
        }
    }
    answers
}

#[test]
fn a_native_and_a_wasm_mod_share_extension_capabilities_both_ways() {
    test_stack::on_guest_stack(|| {
        let (Ok(package), Ok(std)) = (
            std::env::var("HORIZON_WASM_EXTENSION_PAIR"),
            std::env::var("HORIZON_WASM_STD"),
        ) else {
            eprintln!("skipping: the extension pair's wasm mod and the shared std are not set");
            return;
        };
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
        static LOGGER: Logger = Logger;
        let _ = log::set_logger(&LOGGER);
        log::set_max_level(log::LevelFilter::Warn);
        let path = std::path::Path::new(&package);
        let manifest = horizon_mod_package::Package::read(path).unwrap().manifest;
        let infos = [&manifest.id, &"extension_native".to_owned()].map(|id| {
            mod_api::PackageInfo::new(
                id.clone(),
                "0.1.0".into(),
                mod_api::PackageKind::Code,
                mod_api::Side::Both,
                vec![id.clone()],
                Vec::new(),
            )
        });
        let loaded = horizon_mod_wasm::load(
            &std::fs::read(std).unwrap(),
            vec![horizon_mod_wasm::WasmPackage {
                manifest,
                module: horizon_mod_package::Package::read_wasm(path).unwrap(),
            }],
        );
        assert!(loaded.refused.is_empty(), "{:?}", loaded.refused);
        loaded.initialize(&infos).unwrap();
        let mut mods = vec![ModEntry::new("extension_native", Box::new(Native))];
        mods.extend(loaded.into_mods());
        mods.push(ModEntry::new("filter_addon", Box::new(part_kinds::AddOn)));
        mod_api::testing::with_mods(mods.into(), || {
            mod_api::__private::install_parts(
                mod_api::__private::mods(),
                &mod_api::__private::part_tests::rule_schema(),
                |_| false,
            )
            .unwrap();
            mod_api::__private::mark_game_thread();
            let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            let types = horizon_client_core::block_entity_types::BlockEntityTypes::new(
                Default::default(),
                vec!["test:chem_box".into(), "test:heat_box".into()],
            );
            mod_api::__private::resolve_block_entity_types(types.names(), |id| types.key(id))
                .unwrap();

            services::exercise();
            part_kinds::check_both_directions();
            // Both mods read their own and the other's values from both sealed registries.
            assert_eq!(
                chat("registries"),
                [
                    "extension_native: He=2 CH4=50 EtOH=29",
                    "extension_wasm: gases=Xe=54,Ar=18,He=2 EtOH=29 helium=2",
                ]
            );

            // wasm -> native: the wasm mod fills the native tank through its own copy of the trait.
            assert_eq!(
                chat("chemical"),
                ["extension_wasm: tanks=1 inserted=600,400 contents=test:hydrogen 1000"]
            );
            // The state is the native mod's own.
            assert_eq!(
                *TANK.lock().unwrap(),
                Some(ChemicalStack {
                    chemical: "test:hydrogen".into(),
                    amount: 1000
                })
            );

            // native -> wasm: the native mod heats the wasm mod's box; the caller's name (an
            // `Option<&str>`) doubles the rate, so 300 + 1500 * 0.2, then + 1000 * 0.1.
            assert_eq!(chat("heat"), ["extension_native: before=300 after=600,700"]);
            // The state is the wasm mod's own.
            assert_eq!(chat("temperature"), ["extension_wasm: temperature=700"]);

            mod_hooks::check(chat);

            // The game itself, on the native side, reaches both providers too.
            let mut world = World;
            let own = overworld()
                .capability(&mut world, &CHEMICAL, CHEM_BOX, None)
                .expect("the native mod's provider");
            assert_eq!(own.contents(&mut world, 0).map(|s| s.amount), Some(1000));
            let heat = overworld()
                .capability(&mut world, &HEAT, HEAT_BOX, None)
                .expect("the wasm mod's provider");
            assert_eq!(heat.temperature(&mut world), 700.0);

            // A successful unit reply commits. A trap has no reply and must unwind through
            // the transaction even though the successful payload also takes zero bytes.
            use mod_api::HostTransaction;
            let mut fake = mod_api::testing::FakeHost::new();
            let host: &mut dyn ServerHost = &mut fake;
            host.transaction(|host, _| {
                heat.reset(host, false);
                Ok::<_, ()>(())
            })
            .unwrap();
            assert_eq!(heat.temperature(host), 300.0);
            let aborted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                host.transaction(|host, _| {
                    heat.reset(host, true);
                    Ok::<_, ()>(())
                })
            }));
            let panic = aborted.expect_err("the failed unit call must abort the transaction");
            let reason = panic.downcast_ref::<String>().expect("extension failure");
            assert!(
                reason.starts_with("Heat::reset wasn't answered: the provider returned no reply"),
                "{reason}"
            );
            assert_eq!(fake.journal.closed(), [(1, true), (1, false)]);
        });
    })
}

#[test]
fn missing_and_malformed_replies_abort_distinctly_but_empty_unit_commits() {
    use mod_api::{Extension, ExtensionHandler, HostTransaction};

    struct Reply(Option<&'static [u8]>);
    impl ExtensionHandler for Reply {
        fn call(&self, _: &mut dyn ServerHost, _: u32, _: &[u8]) -> Option<Vec<u8>> {
            self.0.map(<[u8]>::to_vec)
        }
    }

    let mut fake = mod_api::testing::FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    let empty = <dyn Heat>::proxy(Box::new(Reply(Some(&[]))));
    host.transaction(|host, _| {
        empty.reset(host, false);
        Ok::<_, ()>(())
    })
    .unwrap();
    // The same empty payload is truncated for a non-unit reply.
    assert_eq!(empty.temperature(host), 0.0);

    for (bytes, cause) in [
        (None, "the provider returned no reply"),
        (
            Some(&[1][..]),
            "malformed reply: data left over after the value",
        ),
    ] {
        let heat = <dyn Heat>::proxy(Box::new(Reply(bytes)));
        heat.reset(host, false);
        let aborted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            host.transaction(|host, _| {
                heat.reset(host, false);
                Ok::<_, ()>(())
            })
        }));
        let panic = aborted.expect_err("an invalid unit reply must abort the transaction");
        let reason = panic.downcast_ref::<String>().expect("extension failure");
        assert!(
            reason.starts_with(&format!("Heat::reset wasn't answered: {cause}")),
            "{reason}"
        );
    }
    assert_eq!(fake.journal.closed(), [(1, true), (1, false), (1, false)]);
}

#[path = "../src/test_stack.rs"]
mod test_stack;
