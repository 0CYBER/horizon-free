use super::*;

/// Air, a stair with two properties (its default `facing=north,half=bottom`)
/// and wheat with an integer `age`, as `parse` reads them.
fn blocks() -> (Arc<Registries>, &'static BlockRegistry) {
    let facts = br#"{"defaults":{"minecraft:air":0,"minecraft:oak_stairs":1,"minecraft:wheat":5},"states":[
            ["air",true,false,"","minecraft:air"],
            ["s",false,false,"",{"id":"minecraft:oak_stairs","properties":{"facing":"north","half":"bottom"}}],
            ["s",false,false,"",{"id":"minecraft:oak_stairs","properties":{"facing":"north","half":"top"}}],
            ["s",false,false,"",{"id":"minecraft:oak_stairs","properties":{"facing":"east","half":"bottom"}}],
            ["s",false,false,"",{"id":"minecraft:oak_stairs","properties":{"facing":"east","half":"top"}}],
            ["w",false,false,"",{"id":"minecraft:wheat","properties":{"age":"0"}}],
            ["w",false,false,"",{"id":"minecraft:wheat","properties":{"age":"1"}}]
        ]}"#;
    let registry = Box::leak(Box::new(
        BlockRegistry::from_facts_json(&facts[..]).unwrap(),
    ));
    (block_registries(registry), registry)
}

/// A state's saved NBT round-trips, in the `Name`/`Properties` form and the modern
/// `id`/`properties` one, and reads tolerantly as vanilla's reader does.
#[test]
#[ignore = "daily"]
fn block_states_round_trip_through_nbt() {
    use horizon_core::nbt::{Compound, JavaString, Tag, parse_snbt};
    super::super::native_entity_refs::tests::with_game(|game| {
        let air = game.block_state_id("minecraft:air").unwrap();
        let stair = game
            .block_state_id("minecraft:oak_stairs[facing=east,half=top]")
            .unwrap();
        let sign = game
            .block_state_id("minecraft:oak_sign[rotation=9]")
            .unwrap();
        for state in [air, stair, sign] {
            let nbt = game.block_state_nbt(state).unwrap();
            assert_eq!(game.block_state_from_nbt(&nbt), Some(state));
        }
        let nbt = game.block_state_nbt(stair).unwrap();
        assert_eq!(
            nbt.get(&JavaString::from("Name")),
            Some(&Tag::String("minecraft:oak_stairs".into()))
        );
        let properties = match nbt.get(&JavaString::from("Properties")) {
            Some(Tag::Compound(properties)) => properties.clone(),
            other => panic!("expected properties, got {other:?}"),
        };
        assert_eq!(
            properties.get(&JavaString::from("facing")),
            Some(&Tag::String("east".into()))
        );
        assert!(
            !game
                .block_state_nbt(air)
                .unwrap()
                .contains_key(&JavaString::from("Properties")),
            "air has no properties"
        );
        // The palette form chunks save ({id, properties}) reads to the same state.
        let mut modern = Compound::new();
        modern.insert("id".into(), Tag::String("minecraft:oak_stairs".into()));
        modern.insert("properties".into(), Tag::Compound(properties));
        assert_eq!(game.block_state_from_nbt(&modern), Some(stair));
        // A name without a namespace is `minecraft:`'s, as `Identifier.parse` reads it.
        let (unnamespaced, _) =
            parse_snbt("{Name: \"oak_stairs\", Properties: {facing: \"east\"}}").unwrap();
        let Tag::Compound(unnamespaced) = unnamespaced else {
            panic!("expected a compound")
        };
        assert_eq!(
            game.block_state_from_nbt(&unnamespaced),
            Some(stair),
            "an unnamespaced Name reads as minecraft:'s"
        );
        // Tolerant: an unknown property is ignored and an invalid value keeps its default.
        let (tolerant, _) = parse_snbt(
            "{Name: \"minecraft:oak_stairs\", Properties: {facing: \"sideways\", nope: \"1\"}}",
        )
        .unwrap();
        let Tag::Compound(tolerant) = tolerant else {
            panic!("expected a compound")
        };
        let read = game.block_state_from_nbt(&tolerant).unwrap();
        assert_eq!(
            game.block_state_string(read),
            game.block_state_string(game.block_state_id("minecraft:oak_stairs").unwrap())
        );
        // No block name, or an unknown block: None.
        for text in [
            "{Properties: {facing: \"east\"}}",
            "{Name: \"minecraft:not_a_block\"}",
        ] {
            let (tag, _) = parse_snbt(text).unwrap();
            let Tag::Compound(tag) = tag else {
                panic!("expected a compound")
            };
            assert_eq!(game.block_state_from_nbt(&tag), None, "{text}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn item_and_block_registry_facts_use_the_loaded_tables() {
    use super::super::api_values::TryIntoApi;
    use mod_api::Host;
    super::super::native_entity_refs::tests::with_game(|game| {
        let host: &dyn Host = game;
        let remainder = host
            .item_crafting_remainder(
                &ItemStack::new("minecraft:water_bucket", 1)
                    .try_into_api()
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(
            remainder.item(),
            mod_api::__private::item_key("minecraft:bucket").unwrap()
        );
        assert_eq!(remainder.count(), 1);
        assert!(
            host.item_crafting_remainder(
                &ItemStack::new("minecraft:stone", 1).try_into_api().unwrap()
            )
            .is_none()
        );
        assert_eq!(
            host.block_item(mod_platform::__private::part_tests::block_key(
                "minecraft:stone"
            ))
            .and_then(mod_api::__private::item_key_id),
            Some("minecraft:stone")
        );
        assert_eq!(
            host.block_item(mod_platform::__private::part_tests::block_key(
                "minecraft:water"
            ))
            .and_then(mod_api::__private::item_key_id),
            Some("minecraft:air")
        );
        let item = |id| mod_api::__private::item_key(id).unwrap();
        let block = mod_platform::__private::part_tests::block_key;
        assert_eq!(
            host.item_block(item("minecraft:oak_planks")),
            Some(block("minecraft:oak_planks"))
        );
        // `Block.byItem(WHEAT_SEEDS)` is `Blocks.WHEAT`, whose item id is
        // the seeds' even though the names differ.
        assert_eq!(
            host.item_block(item("minecraft:wheat_seeds")),
            Some(block("minecraft:wheat"))
        );
        // A standing/wall item places its standing block; the wall variant
        // is the placement's, not the item's (`Block.byItem(TORCH)`).
        assert_eq!(
            host.item_block(item("minecraft:torch")),
            Some(block("minecraft:torch"))
        );
        assert_eq!(host.item_block(item("minecraft:stick")), None);
    });
}

/// A mod item maps back to the content block it places: the item's
/// binding is the block the content root registered for it.
#[test]
#[ignore = "daily"]
fn item_block_maps_a_mod_items_back_to_its_block() {
    use super::super::native_entity_refs::tests::{run_fresh_cases, with_game_at};
    use mod_api::{self, Hooks, Host};
    use std::sync::Arc;

    const CHILD: &str = "HORIZON_ITEM_BLOCK_MOD_CHILD";
    if run_fresh_cases(
        "game::native_block_states::tests::item_block_maps_a_mod_items_back_to_its_block",
        CHILD,
        &["game"],
    ) {
        return;
    }
    const CRATE: &str = "item_test:crate";
    struct TestMod;
    #[mod_api::__subscriptions]
    impl Hooks for TestMod {
        fn blocks(
            &self,
            _context: &mod_api::RegistrationContext,
            event: &mut mod_api::BlocksEvent<'_>,
        ) {
            event
                .blocks
                .push(mod_api::Block::new(CRATE, "minecraft:stone"));
        }
    }
    let mods: mod_api::Mods = Arc::from([mod_api::ModEntry::new("item_test", Box::new(TestMod))]);
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = super::super::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    with_game_at(root, |game| {
        let host: &dyn Host = game;
        assert_eq!(
            host.item_block(mod_api::__private::item_key(CRATE).unwrap()),
            mod_api::__private::block_key(CRATE)
        );
    });
}

#[test]
#[ignore = "daily"]
fn host_key_iteration_matches_the_26_3_registries_in_registry_order() {
    use mod_api::Host;
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    // The content root publishes the built-in entity-type and menu orders, as startup does.
    let root = super::super::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    super::super::native_entity_refs::tests::with_game_at(root.clone(), |game| {
        let host: &dyn Host = game;
        let blocks = host.block_keys();
        assert_eq!(blocks.len(), 1286);
        assert_eq!(blocks[0].id(host), "minecraft:air");
        assert_eq!(blocks.last().unwrap().id(host), "minecraft:firefly_bush");

        let items = host.item_keys();
        assert_eq!(items.len(), 1658);
        assert_eq!(items[0].id(host), "minecraft:air");
        assert_eq!(items.last().unwrap().id(host), "minecraft:ominous_bottle");

        let entities = host.entity_type_keys();
        assert_eq!(entities.len(), 161);
        assert_eq!(entities[0].id(host), "minecraft:acacia_boat");
        assert_eq!(
            entities.last().unwrap().id(host),
            "minecraft:fishing_bobber"
        );

        let menus = host.menu_keys();
        assert_eq!(menus.len(), 25);
        assert_eq!(menus[0].id(host), "minecraft:generic_9x1");
        assert_eq!(menus.last().unwrap().id(host), "minecraft:stonecutter");

        // Enchantments load with the item tables, which this harness stops short of;
        // read them the way a world open does.
        let items = horizon_client::items::Items::load(
            &root,
            game.pack.assets.registry,
            game.res.facts(),
            &horizon_world::loot::PackOverlay::NONE,
            game.res.item_defaults(),
        )
        .unwrap();
        mod_api::__private::resolve_enchantments(
            items.enchantments.list.iter().map(|entry| &*entry.id),
        )
        .unwrap();
        let enchantments = host.enchantment_keys();
        assert_eq!(enchantments.len(), 43);
        assert_eq!(enchantments[0].id(host), "minecraft:aqua_affinity");
        assert_eq!(
            enchantments.last().unwrap().id(host),
            "minecraft:wind_burst"
        );

        // A second read is the same table in the same order.
        assert_eq!(host.block_keys(), blocks);
        assert_eq!(host.enchantment_keys(), enchantments);
    });
}

#[test]
#[ignore = "daily"]
fn public_host_resolves_literal_block_and_effect_names() {
    mod_platform::testing::with_mods(std::sync::Arc::from([]), || {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        super::super::native_entity_refs::tests::with_game_at(root, |game| {
            let host: &dyn mod_api::Host = game;
            assert_eq!(
                host.block_key("minecraft:stone").unwrap().id(host),
                "minecraft:stone"
            );
            assert_eq!(
                host.effect_key("minecraft:speed").unwrap().id(host),
                "minecraft:speed"
            );
            assert_eq!(host.block_key("test:missing_block"), None);
            assert_eq!(host.effect_key("test:missing_effect"), None);
        });
    });
}

#[test]
fn description_ids_write_a_path_separator_as_a_dot() {
    assert_eq!(
        super::description_id("fluid_type", "ruby:molten/iron").as_deref(),
        Some("fluid_type.ruby.molten.iron")
    );
    assert_eq!(super::description_id("block", "no_namespace"), None);
}

#[test]
#[ignore = "daily"]
fn fluid_type_properties_answer_each_fluid_family() {
    use mod_api::{Host, HostFluidStates};
    super::super::native_entity_refs::tests::with_game(|game| {
        let host: &dyn Host = game;
        let service = host.fluid_states();
        let read = |id| {
            service
                .type_properties(host.fluid_key(id).unwrap())
                .unwrap()
        };
        let water = FluidTypeProperties {
            description_id: "block.minecraft.water".into(),
            light_level: 0,
            fall_distance_modifier: 0.0,
            can_push_entity: true,
            can_swim: true,
            can_drown: true,
            can_extinguish: true,
            can_hydrate: true,
            supports_boating: true,
            explosion_resistance: 100.0,
            randomly_ticks: false,
            drip_particle: Some("minecraft:dripping_water".into()),
        };
        let lava = FluidTypeProperties {
            description_id: "block.minecraft.lava".into(),
            light_level: 15,
            fall_distance_modifier: 0.5,
            can_push_entity: true,
            can_swim: false,
            can_drown: false,
            can_extinguish: false,
            can_hydrate: false,
            supports_boating: false,
            explosion_resistance: 100.0,
            randomly_ticks: true,
            drip_particle: Some("minecraft:dripping_lava".into()),
        };
        let inert = |description_id: &str| FluidTypeProperties {
            description_id: description_id.into(),
            light_level: 0,
            fall_distance_modifier: 1.0,
            can_push_entity: false,
            explosion_resistance: 0.0,
            randomly_ticks: false,
            drip_particle: None,
            ..lava.clone()
        };
        assert_eq!(read("minecraft:water"), water);
        assert_eq!(read("minecraft:flowing_water"), water);
        assert_eq!(read("minecraft:lava"), lava);
        assert_eq!(read("minecraft:flowing_lava"), lava);
        assert_eq!(read("minecraft:empty"), inert("block.minecraft.air"));
        assert_eq!(
            read("horizon:definition_test"),
            inert("fluid_type.horizon.definition_test")
        );
        assert_eq!(host.fluid_key("minecraft:no_such_fluid"), None);
    });
}

/// `FluidState.createLegacyBlock`: a source is its block at level 0, flowing water of amount
/// 3 is level 5, falling adds 8, the empty fluid is air; states no fluid can be in have none.
#[test]
#[ignore = "daily"]
fn legacy_blocks_follow_the_liquid_levels() {
    use mod_api::{Host, HostFluidStates};
    super::super::native_entity_refs::tests::with_game(|game| {
        let host: &dyn Host = game;
        let service = host.fluid_states();
        // A mod may edit the copy it is given, so any amount and source flag can reach the
        // service: start from the engine's state and overwrite them.
        let state = |id: &str, amount, falling, source| {
            let kind = FluidKind::from_name(id).unwrap_or(FluidKind::Water);
            let _ = EngineFluidState::new(kind, 1, falling);
            let mut state =
                mod_api::__private::fluid_state(host.fluid_key(id).unwrap(), 1, falling, false);
            (state.amount, state.source) = (amount, source);
            state
        };
        let block = |state: FluidState| {
            let id = service.legacy_block(state)?;
            game.pack.assets.registry.state(BlockStateId(id.0)).cloned()
        };
        let liquid = |name: &str, level: &str| {
            Some(BlockState {
                name: name.into(),
                properties: [("level".to_owned(), level.to_owned())].into(),
            })
        };
        assert_eq!(
            block(state("minecraft:water", 8, false, true)),
            liquid("minecraft:water", "0")
        );
        assert_eq!(
            block(state("minecraft:flowing_water", 3, false, false)),
            liquid("minecraft:water", "5")
        );
        assert_eq!(
            block(state("minecraft:flowing_lava", 3, true, false)),
            liquid("minecraft:lava", "13")
        );
        assert_eq!(
            block(state("minecraft:flowing_water", 1, false, false)),
            liquid("minecraft:water", "7")
        );
        assert_eq!(
            block(state("minecraft:empty", 0, false, false)).map(|s| s.name),
            Some("minecraft:air".into())
        );
        for refused in [
            state("minecraft:flowing_water", 9, false, false),
            state("minecraft:flowing_water", 0, false, false),
            state("minecraft:water", 3, false, true),
            state("minecraft:empty", 8, false, false),
            state("horizon:definition_test", 8, false, true),
            state("minecraft:flowing_water", u8::MAX, true, false),
        ] {
            assert_eq!(service.legacy_block(refused), None, "{refused:?}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn fluid_definitions_and_constraints_use_the_loaded_registry() {
    use mod_api::{Host, HostFluidStates};
    super::super::native_entity_refs::tests::with_game(|game| {
        let host: &dyn Host = game;
        let water = host.fluid_key("minecraft:water").unwrap();
        let flowing = host.fluid_key("minecraft:flowing_water").unwrap();
        let service = host.fluid_states();
        for phase in [
            mod_api::__private::ModPhase::Setup,
            mod_api::__private::ModPhase::Reloading,
        ] {
            let _scope = mod_api::__private::PhaseOwner::scope(phase);
            assert!(matches!(
                service.definition(water),
                Some(FluidDefinition::World { .. })
            ));
            assert_eq!(service.validate(water, &[]), Ok(()));
        }
        let tank = host.fluid_key("horizon:definition_test").unwrap();
        assert_eq!(service.definition(tank), Some(FluidDefinition::TankOnly));
        assert_eq!(
            service.validate(tank, &[]),
            Err(FluidStateError::NoWorldState)
        );
        for (id, amount, source, property_count) in [
            ("minecraft:empty", 0, false, 0),
            ("minecraft:water", 8, true, 1),
            ("minecraft:flowing_water", 1, false, 2),
            ("minecraft:lava", 8, true, 1),
            ("minecraft:flowing_lava", 1, false, 2),
        ] {
            let key = host.fluid_key(id).unwrap();
            let FluidDefinition::World {
                default,
                properties,
            } = service.definition(key).unwrap()
            else {
                panic!("world definition")
            };
            assert_eq!(
                (
                    default.fluid,
                    default.amount,
                    default.source,
                    default.falling
                ),
                (key, amount, source, amount != 0)
            );
            assert_eq!(properties.len(), property_count);
            assert_eq!(service.validate(key, &[]), Ok(()));
        }
        assert_eq!(
            service.validate(
                flowing,
                &[
                    StateConstraint::new("unknown", "true"),
                    StateConstraint::new("level", "1"),
                    StateConstraint::new("level", "1")
                ]
            ),
            Err(FluidStateError::UnknownProperty(0))
        );
        let FluidDefinition::World {
            default,
            properties,
        } = service.definition(water).unwrap()
        else {
            panic!("world fluid")
        };
        assert!(default.is_source());
        assert!(properties.iter().any(|p| p.name == "falling"));
        assert_eq!(
            service.validate(water, &[StateConstraint::new("level", "8")]),
            Err(FluidStateError::UnknownProperty(0))
        );
        assert_eq!(
            service.validate(flowing, &[StateConstraint::new("level", "9")]),
            Err(FluidStateError::InvalidValue(0))
        );
        assert_eq!(
            service.validate(
                flowing,
                &[
                    StateConstraint::new("level", "8"),
                    StateConstraint::new("level", "8")
                ]
            ),
            Err(FluidStateError::Duplicate(1))
        );
        assert!(default.matches(&[StateConstraint::new("falling", "true")]));
        assert!(!default.matches(&[StateConstraint::new("unknown", "true")]));
        let FluidDefinition::World {
            default: flowing_default,
            ..
        } = service.definition(flowing).unwrap()
        else {
            panic!("flowing fluid")
        };
        assert!(flowing_default.matches(&[StateConstraint::new("level", "1")]));
        assert!(!flowing_default.matches(&[StateConstraint::new("level", "8")]));
    });
}

#[test]
fn block_property_constraints_validate_and_match_partial_states() {
    let (reg, registry) = blocks();
    let target = registry.state(BlockStateId(1)).unwrap();
    let definition = &reg.blocks["minecraft:oak_stairs"];
    let check = |id, constraints: &[StateConstraint]| {
        let state = registry.state(BlockStateId(id)).unwrap();
        match_state_properties(
            definition,
            target.name == state.name,
            |name, value| {
                state
                    .properties
                    .get(name)
                    .is_some_and(|actual| actual == value)
            },
            constraints,
        )
    };
    let east = StateConstraint::new("facing", "east");
    assert_eq!(check(4, std::slice::from_ref(&east)), Ok(true));
    assert_eq!(check(1, std::slice::from_ref(&east)), Ok(false));
    assert_eq!(check(0, std::slice::from_ref(&east)), Ok(false));
    assert_eq!(
        check(4, &[StateConstraint::new("shape", "straight")]),
        Err(StateMatchError::UnknownProperty(0))
    );
    assert_eq!(
        check(4, &[StateConstraint::new("facing", "up")]),
        Err(StateMatchError::InvalidValue(0))
    );
    assert_eq!(check(4, &[]), Ok(true));
    assert_eq!(definition.len(), 2);
    assert!(
        definition
            .iter()
            .any(|(name, values)| name == "half" && values.contains(&"top".to_owned()))
    );
}

#[test]
fn a_state_name_reads_as_setblock_reads_it_and_round_trips() {
    let (reg, registry) = blocks();
    let id = |name: &str| parse(&reg, registry, name);
    assert_eq!(id("minecraft:air"), Some(BlockStateId(0)));
    assert_eq!(id("oak_stairs"), Some(BlockStateId(1)));
    assert_eq!(
        id("oak_stairs[half=top,facing=east]"),
        Some(BlockStateId(4))
    );
    assert_eq!(
        id("minecraft:oak_stairs[facing=east]"),
        Some(BlockStateId(3))
    );
    // IntegerProperty.getValue: Integer.parseInt.
    assert_eq!(id("wheat[age=01]"), Some(BlockStateId(6)));
    for state in 0..7 {
        let text = serialize(registry.state(BlockStateId(state)).unwrap());
        assert_eq!(id(&text), Some(BlockStateId(state)), "{text}");
    }
    assert_eq!(
        serialize(registry.state(BlockStateId(4)).unwrap()),
        "minecraft:oak_stairs[facing=east,half=top]"
    );
    assert_eq!(
        serialize(registry.state(BlockStateId(0)).unwrap()),
        "minecraft:air"
    );
}

#[test]
fn a_state_name_that_does_not_read_has_no_id() {
    let (reg, registry) = blocks();
    for name in [
        "minecraft:nothing",
        "oak_stairs[shape=straight]",
        "oak_stairs[facing=up]",
        "oak_stairs[facing=east,facing=north]",
        "wheat[age=2]",
        "oak_stairs{}",
        "oak_stairs extra",
        "#minecraft:stairs",
        "",
    ] {
        assert_eq!(parse(&reg, registry, name), None, "{name:?}");
    }
}

#[test]
fn a_block_key_resolves_its_default_state() {
    use mod_platform::__private::part_tests;
    let (_, registry) = blocks();
    mod_platform::__private::install(Default::default());
    crate::game::api_values::register_game_keys([
        "minecraft:oak_stairs".to_owned(),
        "minecraft:wheat".to_owned(),
    ]);
    crate::game::api_values::resolve_block_definitions(registry).unwrap();
    assert_eq!(
        crate::game::api_values::default_state(part_tests::block_key("oak_stairs")).unwrap(),
        BlockStateId(1)
    );
    assert_eq!(
        crate::game::api_values::default_state(part_tests::block_key("minecraft:wheat")).unwrap(),
        BlockStateId(5)
    );
    // A valid key has no mapping on a different owning thread. Raw unknown slots are
    // refused by the generated host boundary, not revalidated by typed operations.
    let key = part_tests::block_key("minecraft:wheat");
    assert!(
        std::thread::spawn(move || crate::game::api_values::default_state(key))
            .join()
            .unwrap()
            .is_none()
    );
}
