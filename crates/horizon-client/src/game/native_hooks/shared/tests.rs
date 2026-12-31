use super::super::{
    Audio, Progress, Settings, load_resources, native_entity_refs::tests::with_game,
};
use crate::game::execution_role::ExecutionRole;
use horizon_world::registry::BlockStateId;
use std::sync::Arc;

#[test]
fn a_content_blocks_named_menu_becomes_a_container() {
    assert!(horizon_client::containers::register_mod_block_menus([(
        "ruby:press".to_owned(),
        "minecraft:generic_9x3".to_owned(),
    )]));
    let container = super::content_container("ruby:press").unwrap();
    assert_eq!(container.slots, 27);
    assert_eq!(container.menu.as_deref(), Some("minecraft:generic_9x3"));
    assert_eq!(super::content_container("minecraft:chest"), None);
    assert_eq!(super::content_container("ruby:unknown"), None);
}

#[test]
fn checked_block_container_refuses_over_256_slots_and_accepts_256_slots() {
    use mod_api::ModContainer;
    let oversized = ModContainer {
        slots: 257,
        ..Default::default()
    };
    assert_eq!(
        super::checked_block_container("ruby:vault", oversized),
        None
    );

    let exact = ModContainer {
        slots: 256,
        inputs: vec![0, 255, 256],
        ..Default::default()
    };
    let checked = super::checked_block_container("ruby:chest", exact).unwrap();
    assert_eq!(checked.slots, 256);
    assert_eq!(checked.inputs, [0, 255]);
}

#[test]
fn mod_menu_type_allows_more_than_256_slots() {
    assert!(horizon_client::containers::register_mod_menu_types([(
        "ruby:large_menu".into(),
        257,
        0,
        Vec::new(),
        Vec::new(),
        None,
        None,
    )]));
    let menu = horizon_client::containers::mod_menu_type("ruby:large_menu").unwrap();
    assert_eq!(menu.slots, 257);
    assert_eq!(
        super::mod_menu("ruby:large_menu"),
        Some(("ruby:large_menu", 257))
    );
}

#[test]
fn body_after_id_strips_the_varint_id() {
    assert_eq!(super::body_after_id(&[5, 1, 2, 3]), [1, 2, 3]);
    // A two-byte VarInt id, as a high packet id encodes.
    assert_eq!(super::body_after_id(&[0x80, 0x01, 9]), [9]);
    assert_eq!(super::body_after_id(&[7]), Vec::<u8>::new());
}

#[test]
fn client_packet_view_exposes_the_type_and_custom_payload_only() {
    use horizon_protocol::packets::{
        configuration::{CustomPayload, Ping},
        play::Clientbound,
    };
    let ping = super::client_packet_view(&Clientbound::Ping(Ping { id: 7 }));
    assert_eq!(ping.id.to_string(), "minecraft:ping");
    assert_eq!(ping.custom_payload, None);

    let payload = super::client_packet_view(&Clientbound::CustomPayload(CustomPayload {
        channel: "example:message".into(),
        data: vec![0, 127, 255],
    }));
    assert_eq!(payload.id.to_string(), "minecraft:custom_payload");
    let payload = payload.custom_payload.unwrap();
    assert_eq!(payload.channel, "example:message");
    assert_eq!(payload.data, [0, 127, 255]);

    for id in [-1, i32::MAX] {
        let unknown = super::client_packet_view(&Clientbound::Unknown(id, vec![9]));
        assert_eq!(unknown.id.to_string(), "horizon:unknown");
        assert_eq!(unknown.custom_payload, None);
    }
}

#[test]
fn serverbound_packet_view_names_the_packets_the_game_sends() {
    use horizon_protocol::packets::{
        configuration::CustomPayload,
        play::{Serverbound, SetCarriedItem},
    };
    let slot =
        super::serverbound_packet_view(&Serverbound::SetCarriedItem(SetCarriedItem { slot: 3 }));
    assert_eq!(slot.id.to_string(), "minecraft:set_carried_item");
    assert_eq!(slot.custom_payload, None);

    let payload = super::serverbound_packet_view(&Serverbound::CustomPayload(CustomPayload {
        channel: "example:message".into(),
        data: vec![1, 2],
    }));
    assert_eq!(payload.id.to_string(), "minecraft:custom_payload");
    let payload = payload.custom_payload.unwrap();
    assert_eq!(
        (payload.channel.as_str(), payload.data.as_slice()),
        ("example:message", &[1, 2][..])
    );

    let unknown = super::serverbound_packet_view(&Serverbound::Unknown(-1, vec![9]));
    assert_eq!(unknown.id.to_string(), "horizon:unknown");
}

#[test]
#[ignore = "daily"]
fn enchantment_registry_returns_records_and_unknown_cost() {
    with_game(|game| {
        let all = game.enchantments();
        let sharpness = all.iter().find(|e| e.id == "minecraft:sharpness").unwrap();
        assert_eq!(
            (
                sharpness.max_level,
                sharpness.weight,
                sharpness.anvil_cost,
                sharpness.curse,
            ),
            (5, 10, 1, false)
        );
        assert_eq!(
            sharpness.description,
            mod_api::Text::translate("enchantment.minecraft.sharpness", Vec::new())
        );
        let binding = all
            .iter()
            .find(|e| e.id == "minecraft:binding_curse")
            .unwrap();
        assert_eq!(
            (
                binding.max_level,
                binding.weight,
                binding.anvil_cost,
                binding.curse,
            ),
            (1, 1, 8, true)
        );
        let mending = all.iter().find(|e| e.id == "minecraft:mending").unwrap();
        assert_eq!(
            (
                mending.max_level,
                mending.weight,
                mending.anvil_cost,
                mending.curse,
            ),
            (1, 2, 4, false)
        );
        assert!(
            game.enchantment_min_cost("minecraft:sharpness", 1)
                .is_some()
        );
        assert_eq!(game.enchantment_min_cost("missing:unknown", 1), None);
    });
}
#[test]
#[ignore = "daily"]
fn a_servers_synced_enchantment_reaches_the_registry_reads() {
    with_game(assert_synced_enchantment_reads);
}

fn assert_synced_enchantment_reads(game: &mut super::Game<'_>) {
    use horizon_protocol::connection::Pipe;
    use horizon_protocol::packets::configuration::{
        RegistryData, RegistryEntry, RegistryTags, TagEntry, UpdateTags,
    };

    game.options.execution_role = ExecutionRole::Client;
    let (client, _server) = Pipe::pair();
    game.connect_local(client, "EnchantReadTest").unwrap();
    let definition = serde_json::json!({
        "description": "Drill",
        "supported_items": "minecraft:diamond_pickaxe",
        "weight": 3,
        "max_level": 3,
        "min_cost": { "base": 11, "per_level_above_first": 7 },
        "max_cost": { "base": 30, "per_level_above_first": 7 },
        "anvil_cost": 4,
        "slots": ["mainhand"],
        "effects": {}
    });
    let synced = game
        .stations()
        .enchantments
        .with_entries([("fixture:drill", &definition)])
        .expect("fixture:drill is a valid enchantment")
        .expect("the game's own table lacks fixture:drill");
    game.remote.as_mut().unwrap().enchantments = Some(Arc::new(synced));

    let all = game.enchantments();
    let drill = all
        .iter()
        .find(|e| e.id == "fixture:drill")
        .expect("synced enchantment must appear in enchantments()");
    assert_eq!(
        (drill.max_level, drill.weight, drill.anvil_cost, drill.curse),
        (3, 3, 4, false)
    );
    assert_eq!(drill.description, mod_api::Text::literal("Drill"));
    let sharpness = all.iter().find(|e| e.id == "minecraft:sharpness").unwrap();
    assert_eq!(
        sharpness.description,
        mod_api::Text::translate("enchantment.minecraft.sharpness", Vec::new())
    );
    assert_eq!(game.enchantment_min_cost("fixture:drill", 2), Some(18));
    let pickaxe = mod_api::__private::item_key("minecraft:diamond_pickaxe").unwrap();
    assert!(game.enchantment_supports("fixture:drill", pickaxe));

    // The local table doesn't know the server's curse tag. Both its initial
    // membership and a later replacement use the server's registry order.
    Arc::make_mut(&mut game.remote.as_mut().unwrap().registries).add(RegistryData {
        registry: "minecraft:enchantment".into(),
        entries: vec![
            RegistryEntry {
                id: "minecraft:sharpness".into(),
                data: None,
            },
            RegistryEntry {
                id: "fixture:drill".into(),
                data: None,
            },
        ],
    });
    for (ids, expected) in [(vec![1], true), (vec![], false)] {
        Arc::make_mut(&mut game.remote.as_mut().unwrap().registries).add_tags(&UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:enchantment".into(),
                tags: vec![TagEntry {
                    name: "minecraft:curse".into(),
                    ids,
                }],
            }],
        });
        let updated = game.enchantments();
        let drill = updated.iter().find(|e| e.id == "fixture:drill").unwrap();
        assert_eq!(drill.curse, expected);
    }
}
#[test]
#[ignore = "daily"]
fn translate_gives_the_text_of_a_defined_key_and_none_otherwise() {
    use horizon_client::lang::{Language, ResourceSource, scoped};
    struct Empty;
    impl ResourceSource for Empty {
        fn read(&self, _: &str) -> Option<Vec<u8>> {
            None
        }
    }
    with_game(|game| {
        let (got, _) = scoped(Language::load(&[&Empty], "en_us"), || {
            (
                game.translate("horizon.options.controller"),
                game.translate("missing.key"),
            )
        });
        assert_eq!(got, (Some("Controller".to_owned()), None));
    });
}
#[test]
#[ignore = "daily"]
fn a_trait_mod_measures_text_through_its_draw_context() {
    use super::super::host::draw::GameDrawContext;
    use mod_api::DrawContext;

    with_game(|game| {
        let mut batch = horizon_client::hud::HudBatch::scratch([320, 240]);
        let draw = GameDrawContext::new(game, &mut batch);
        // A server's HUD atlas is metrics-only (upstream 2e5a2629a): no sprite sheets,
        // while an upper-case A still advances 6 GUI pixels.
        assert_eq!(draw.text_width("AA"), 12.0);
        assert_eq!(draw.text_width(""), 0.0);
    });
}

#[test]
#[ignore = "daily"]
fn declared_types_create_tick_and_reload_through_game() {
    use super::super::native_entity_refs::tests::{record_key, run_fresh_cases, with_game_at};
    use horizon_client::{chunk::Chunk, containers::BlockEntity, save};
    use mod_api::{self, *};

    const CHILD: &str = "HORIZON_DECLARED_BE_GAME_CHILD";
    if run_fresh_cases(
        "game::native_hooks::tests::declared_types_create_tick_and_reload_through_game",
        CHILD,
        &["valid", "unknown_block", "unknown_type", "block_not_type"],
    ) {
        return;
    }

    const FIRST: &str = "be_test:press";
    const SECOND: &str = "be_test:ornate_banner";
    const EMPTY: &str = "be_test:blank";
    const PLAIN: &str = "be_test:plain_banner";
    #[derive(Default)]
    struct Keys {
        own: std::sync::OnceLock<BlockEntityTypeKey>,
        shared: std::sync::OnceLock<BlockEntityTypeKey>,
        vanilla: std::sync::OnceLock<BlockEntityTypeKey>,
    }
    trait Probe {
        fn value(&self) -> u32;
    }
    struct Marker(u32);
    impl Probe for Marker {
        fn value(&self) -> u32 {
            self.0
        }
    }
    const PROBE: CapabilityKey<dyn Probe> = CapabilityKey::new("be_test:probe");
    struct Press;
    #[mod_api::horizon_part]
    impl BlockPart for Press {}
    #[mod_api::horizon_part]
    impl BlockEntityPart for Press {
        fn block_entity(&self, _: LevelSide<'_>, _: &mut BlockEntityEvent<'_>) -> Option<Compound> {
            Some(Compound::from([("energy".into(), Tag::Long(6300))]))
        }
        fn block_entity_tick(&self, _: &mut dyn ServerHost, event: &mut BlockEntityTickEvent<'_>) {
            let Some(Tag::Long(energy)) = event.entity.nbt.get_mut(&"energy".into()) else {
                panic!("factory payload missing");
            };
            *energy += 1;
        }
    }
    struct User {
        keys: Arc<Keys>,
        unknown: Option<&'static str>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for User {
        fn register(&self, registrar: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let kind = registrar.block_entity_type_key("be_test:shared");
            registrar
                .block_entity_part(&kind, Press)
                .expect("native type");
            registrar.block_entity_capability_offer(&PROBE, &kind, |_, _, _, offer| {
                offer.offer(|_, _| Box::new(Marker(6300)));
            });
            record_key(&self.keys.shared, kind);
            let vanilla = registrar.block_entity_type_key("minecraft:chest");
            registrar.block_entity_capability_offer(&PROBE, &vanilla, |_, _, _, offer| {
                offer.offer(|_, _| Box::new(Marker(26)));
            });
            record_key(&self.keys.vanilla, vanilla);
            if let Some(id) = self.unknown {
                registrar.block_entity_type_key(id);
            }
        }
    }
    struct TestMod {
        invalid: bool,
        keys: Arc<Keys>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for TestMod {
        fn register(&self, registrar: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let kind = registrar
                .block_entity_type("shared")
                .blocks(if self.invalid {
                    &["be_test:missing"]
                } else {
                    &[FIRST, SECOND]
                })
                .build();
            record_key(&self.keys.own, kind);
            registrar
                .block_entity_type("empty")
                .blocks(&[EMPTY])
                .build();
        }
        fn blocks(&self, _context: &mod_api::RegistrationContext, event: &mut BlocksEvent<'_>) {
            event.blocks.extend(
                [FIRST, SECOND, EMPTY, PLAIN]
                    .map(|id| mod_api::Block::new(id, "minecraft:white_banner")),
            );
        }
    }
    let case = std::env::var(CHILD).unwrap();
    let invalid = case == "unknown_block";
    let unknown = match case.as_str() {
        "unknown_type" => Some("other:missing"),
        "block_not_type" => Some("minecraft:red_shulker_box"),
        _ => None,
    };
    let keys = Arc::new(Keys::default());
    let mods: Mods = Arc::from([
        ModEntry::new(
            "be_user",
            Box::new(User {
                keys: keys.clone(),
                unknown,
            }),
        ),
        ModEntry::new(
            "be_test",
            Box::new(TestMod {
                invalid,
                keys: keys.clone(),
            }),
        ),
    ]);
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = super::super::mods::content_root(&base, &Default::default());
    if invalid {
        let error = root.unwrap_err().to_string();
        assert!(error.contains("be_test:shared"), "{error}");
        assert!(error.contains("be_test:missing"), "{error}");
        // Nothing was prepared: at most the lock the preparation ran under.
        for entry in std::fs::read_dir(".horizon-cache/mod-content")
            .into_iter()
            .flatten()
        {
            let path = entry.unwrap().path();
            assert_eq!(path.extension(), Some("lock".as_ref()), "{path:?}");
        }
        return;
    }
    if let Some(id) = unknown {
        let error = root.unwrap_err().to_string();
        assert!(error.contains("be_user"), "{error}");
        assert!(error.contains("unknown block entity type"), "{error}");
        assert!(error.contains(id), "{error}");
        assert!(horizon_client::block_entity_types::current().is_none());
        return;
    }
    assert_eq!(keys.shared.get(), keys.own.get());
    with_game_at(root.unwrap().prepared().to_path_buf(), |game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for (x, block) in [
            (1, FIRST),
            (2, SECOND),
            (3, EMPTY),
            (4, PLAIN),
            (5, "minecraft:chest"),
        ] {
            let state = game.pack.assets.registry.default_state(block).unwrap();
            assert_eq!(
                game.level_set_block(level, [x, 63, 0], stone, BlockUpdateFlags::NONE),
                Ok(true)
            );
            assert_eq!(
                game.level_set_block(level, [x, 64, 0], state, BlockUpdateFlags::NONE),
                Ok(true)
            );
            let pos = (x, 64, 0);
            if block == PLAIN {
                // No declared type claims it, and no mod adds it to `minecraft:banner`'s
                // valid blocks, so its template creates no entity (`validateBlockState`).
                assert!(game.world.block_entities.get(&pos).is_none());
                assert!(game.block_entity(level, [x, 64, 0]).is_none());
                continue;
            }
            let handle = game.block_entity(level, [x, 64, 0]).unwrap();
            if block == "minecraft:chest" {
                assert_eq!(handle.kind(game).as_ref(), keys.vanilla.get());
                let probe = level.capability(game, &PROBE, [x, 64, 0], None).unwrap();
                assert_eq!((probe.value(), probe.owner()), (26, "be_user".into()));
                continue;
            }
            let Some(BlockEntity::Mod(entity)) = game.world.block_entities.get(&pos) else {
                panic!("declared type did not override its banner template");
            };
            if block == EMPTY {
                assert_eq!(entity.id(), "be_test:empty");
                assert!(entity.nbt.is_empty());
                continue;
            }
            assert_eq!(entity.id(), "be_test:shared");
            assert_eq!(entity.nbt.get(&"energy".into()), Some(&Tag::Long(6300)));
            assert_eq!(handle.kind(game).as_ref(), keys.shared.get());
            let probe = level.capability(game, &PROBE, [x, 64, 0], None).unwrap();
            assert_eq!((probe.value(), probe.owner()), (6300, "be_user".into()));
            game.tick_mod_block_entity(pos);
            let saved = save::block_entity_encode::encode(
                pos,
                game.world.block_entities.get(&pos).unwrap(),
                block,
            );
            assert_eq!(saved.get("energy"), Some(&Tag::Long(6301)));
            let (saved_pos, restored) = save::decode_block_entity_for_block(&saved, block).unwrap();
            assert_eq!(saved_pos, pos);
            assert_eq!(restored.id(), "be_test:shared");
            assert!(save::decode_block_entity_for_block(&saved, EMPTY).is_none());
            game.world.block_entities.insert(pos, restored);
            game.tick_mod_block_entity(pos);
            let saved = save::block_entity_encode::encode(
                pos,
                game.world.block_entities.get(&pos).unwrap(),
                block,
            );
            assert_eq!(saved.get("energy"), Some(&Tag::Long(6302)));
        }

        // A level hook's `LevelWriteHost::set_block` fires the same hook in its write.
        let first = game.pack.assets.registry.default_state(FIRST).unwrap();
        use crate::game::api_values::TryIntoApi;
        let written = game.with_level(|_, level, ticks| {
            LevelWriteHost::set_block(
                &mut super::super::mod_api_host::LevelTicks::new(level, ticks),
                [5, 64, 0],
                first.try_into_api().unwrap(),
                BlockUpdateFlags::NONE,
            )
        });
        assert!(written);
        let Some(BlockEntity::Mod(entity)) = game.world.block_entities.get(&(5, 64, 0)) else {
            panic!("a level write did not create the declared block entity");
        };
        assert_eq!(entity.id(), "be_test:shared");
        assert_eq!(entity.nbt.get(&"energy".into()), Some(&Tag::Long(6300)));
    });
}

#[test]
#[ignore = "daily"]
fn client_host_reads_current_pause_state() {
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        game.pause = false;
        assert!(!mod_api::prelude::ClientViewClientHost::is_paused(game));
        game.pause = true;
        assert!(mod_api::prelude::ClientViewClientHost::is_paused(game));
    });
}

#[test]
#[ignore = "daily"]
fn client_host_reads_playing_and_key_mappings() {
    use super::super::Screen;

    use winit::keyboard::KeyCode;

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        game.screen = Screen::Playing;
        assert!(mod_api::prelude::ClientInputClientHost::playing(game));
        game.screen = Screen::Chat;
        assert!(!mod_api::prelude::ClientInputClientHost::playing(game));

        // Vanilla's default bindings: forward is W, attack the left mouse button.
        let forward = mod_api::prelude::ClientInputClientHost::mapping(game, "key.forward")
            .unwrap()
            .unwrap();
        assert_eq!(
            (forward.down, forward.label),
            (false, mod_api::Text::literal("W"))
        );
        game.keys.insert(KeyCode::KeyW);
        assert!(
            mod_api::prelude::ClientInputClientHost::mapping(game, "key.forward")
                .unwrap()
                .unwrap()
                .down
        );
        let attack = mod_api::prelude::ClientInputClientHost::mapping(game, "key.attack")
            .unwrap()
            .unwrap();
        assert_eq!(
            attack.label,
            mod_api::Text::translate("key.mouse.left", Vec::new())
        );
        assert!(
            mod_api::prelude::ClientInputClientHost::mapping(game, "key.mymod.boost")
                .unwrap()
                .is_none()
        );
    });
}

#[test]
#[ignore = "daily"]
fn replacing_mod_block_entity_payload_keeps_its_type_and_saved_identity() {
    use horizon_client::chunk::Chunk;
    use horizon_client::containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields};
    use horizon_client::save::{block_entity_encode, decode_block_entity};

    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let pos = (1, 64, 1);
        let machine = ModBlockEntity::new("test:machine".into(), Default::default());
        let made = machine.revision();
        game.world
            .block_entities
            .insert(pos, BlockEntity::Mod(Box::new(machine)));
        assert_eq!(
            game.native_with_mod_block_entity([1, 64, 1], |entity| {
                **entity = ModBlockEntityFields {
                    data: vec![7],
                    ..Default::default()
                };
                assert_eq!(entity.id(), "test:machine");
            }),
            Some(())
        );
        let entity = game.world.block_entities.get(&pos).unwrap();
        let BlockEntity::Mod(machine) = entity else {
            panic!("not a mod block entity");
        };
        assert_eq!(machine.id(), "test:machine");
        assert_eq!(machine.data, [7]);
        assert_ne!(machine.revision(), made);
        assert!(game.world.modified.contains(&(0, 0)));
        let saved = block_entity_encode::encode(pos, entity, "minecraft:stone");
        let (saved_pos, loaded) = decode_block_entity(&saved).unwrap();
        assert_eq!(saved_pos, pos);
        assert_eq!(loaded.id(), "test:machine");
    });
}

#[test]
fn hand_pose_rejects_invalid_components() {
    let identity = super::hand_pose_matrix([0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
    assert_eq!(identity, glam::Mat4::IDENTITY);
    assert_eq!(
        super::hand_pose_matrix([
            f32::NAN,
            17.0,
            f32::INFINITY,
            3601.0,
            -3601.0,
            f32::NAN,
            0.0
        ]),
        identity
    );
    let point = super::hand_pose_matrix([1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 2.0])
        .transform_point3(glam::Vec3::X);
    assert_eq!(point, glam::Vec3::new(3.0, 2.0, 3.0));
}
#[test]
fn observed_overlay_prefers_first_open_screen() {
    assert_eq!(
        super::observed_overlay_id(&[(false, "sign"), (false, "book")]),
        None
    );
    assert_eq!(
        super::observed_overlay_id(&[(false, "sign"), (true, "book")]),
        Some("book")
    );
    assert_eq!(
        super::observed_overlay_id(&[(true, "sign"), (true, "book")]),
        Some("sign")
    );
}

/// Exercise the gameplay constructor, where name-based entities compete
/// with a mod block's sign template.
#[test]
#[ignore = "daily"]
fn mod_sign_constructor_prioritizes_templates_over_suffixes() {
    // This fixture adds blocks that are absent from the shared vanilla
    // game's frozen process-wide block definitions.
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::native_hooks::tests::mod_sign_constructor_prioritizes_templates_over_suffixes",
        "HORIZON_SIGN_CONSTRUCTOR_CHILD",
        &["signs"],
    ) {
        return;
    }
    use super::super::{Game, Options};
    use horizon_client::mod_content::{ContentMod, build};
    use horizon_mod_package::content::{Block, Content};

    let base = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let root = std::env::temp_dir().join(format!(
        "horizon-sign-constructor-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cases = [
        ("ruby:notice_banner", "minecraft:oak_sign", false),
        ("ruby:board_shelf", "minecraft:oak_wall_sign", false),
        ("ruby:lantern_head", "minecraft:oak_hanging_sign", true),
        (
            "ruby:bracket_skull",
            "minecraft:oak_wall_hanging_sign",
            true,
        ),
    ];
    let mut content = Content::declared("ruby");
    let blocks: Vec<_> = cases
        .iter()
        .map(|&(id, template, _)| (id, template))
        .chain([("ruby:road_sign", "minecraft:stone")])
        .map(|(id, template)| Block {
            id: id.into(),
            template: template.into(),
            item: false,
            sign_text_color: (id == "ruby:notice_banner").then(|| "light_blue".into()),
            sign_text_glow: (id == "ruby:notice_banner").then_some(true),
            ..Default::default()
        })
        .collect();
    content.declare(&blocks, &[]).unwrap();
    build(
        &base,
        std::path::Path::new(""),
        &[ContentMod {
            id: "ruby".into(),
            content,
            jars: Vec::new(),
        }],
        &root,
        &horizon_mod_package::enabled::EnabledMods::new([("ruby".into(), mod_api::Side::Both)]),
    )
    .unwrap();
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        super::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = super::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();

    for (name, hanging) in cases
        .map(|(name, _, hanging)| (name, hanging))
        .into_iter()
        .chain([
            ("minecraft:oak_sign", false),
            ("minecraft:oak_hanging_sign", true),
        ])
    {
        match game.new_block_entity(name) {
            Some(super::BlockEntity::Sign(sign)) => {
                assert_eq!(sign.hanging, hanging, "{name}")
            }
            entity => panic!("{name}: expected a sign, got {entity:?}"),
        }
    }
    // `createDefaultSignText`: a declared colour and glow on both sides of a new sign, black
    // and unlit on one that declares none.
    let mut text = |name| match game.new_block_entity(name) {
        Some(super::BlockEntity::Sign(sign)) => {
            assert_eq!(sign.front.color, sign.back.color);
            assert_eq!(sign.front.glowing, sign.back.glowing);
            (sign.front.color, sign.front.glowing)
        }
        entity => panic!("{name}: expected a sign, got {entity:?}"),
    };
    assert_eq!(text("ruby:notice_banner"), (3, true));
    assert_eq!(text("ruby:board_shelf"), (15, false));
    assert_eq!(text("minecraft:oak_sign"), (15, false));
    assert!(game.new_block_entity("ruby:road_sign").is_none());
    assert!(matches!(
        game.new_block_entity("minecraft:white_banner"),
        Some(super::BlockEntity::Banner(_))
    ));
    let _ = std::fs::remove_dir_all(&root);
}

include!("tests_ui_and_hooks.rs");
