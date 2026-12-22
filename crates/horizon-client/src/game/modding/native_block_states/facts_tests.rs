use crate::game::api_values::TryIntoApi;
use mod_api::{BlockStateRecord, HostBlockStates};

/// `block_entity_type` names the factory of a chest, a barrel (its own type), a trapped chest
/// and a sign, and is None for stone (no block entity) and air.
#[test]
#[ignore = "daily"]
fn block_state_block_entity_type_names_the_factory() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let state = |name: &str| {
            game.pack
                .assets
                .registry
                .default_state(name)
                .unwrap()
                .try_into_api()
                .unwrap()
        };
        let facts = game.block_states();
        assert_eq!(
            facts.block_entity_type(state("minecraft:chest")),
            Some("minecraft:chest".to_owned())
        );
        assert_eq!(
            facts.block_entity_type(state("minecraft:barrel")),
            Some("minecraft:barrel".to_owned())
        );
        assert_eq!(
            facts.block_entity_type(state("minecraft:oak_sign")),
            Some("minecraft:sign".to_owned())
        );
        assert_eq!(facts.block_entity_type(state("minecraft:stone")), None);
        assert_eq!(facts.block_entity_type(state("minecraft:air")), None);
    });
}

#[test]
#[ignore = "daily"]
fn block_state_facts_read_vanillas_tables_through_the_host() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let state = |name: &str| {
            game.pack
                .assets
                .registry
                .default_state(name)
                .unwrap()
                .try_into_api()
                .unwrap()
        };
        let (stone, obsidian, bedrock) = (
            state("minecraft:stone"),
            state("minecraft:obsidian"),
            state("minecraft:bedrock"),
        );
        let (air, grass, chest) = (
            state("minecraft:air"),
            state("minecraft:short_grass"),
            state("minecraft:chest"),
        );
        let stairs = state("minecraft:oak_stairs");
        let facts = game.block_states();
        // destroyTime: stone 1.5, obsidian 50, bedrock -1 (unbreakable).
        assert_eq!(facts.destroy_speed(stone), Some(1.5));
        assert_eq!(facts.destroy_speed(obsidian), Some(50.0));
        assert_eq!(facts.destroy_speed(bedrock), Some(-1.0));
        // canBeReplaced: air and grass, not stone.
        assert_eq!(facts.replaceable(air), Some(true));
        assert_eq!(facts.replaceable(grass), Some(true));
        assert_eq!(facts.replaceable(stone), Some(false));
        assert_eq!(facts.has_block_entity(chest), Some(true));
        assert_eq!(facts.has_block_entity(stone), Some(false));
        // MapColor.STONE is id 11 and air has none.
        assert_eq!(facts.map_color(stone), Some(11));
        assert_eq!(facts.map_color(air), Some(0));
        assert_eq!(
            facts.map_color_rgba((1 << 2) | 2),
            Some([127, 178, 56, 255])
        );
        assert_eq!(facts.map_color_rgba(0), Some([0, 0, 0, 0]));
        // SoundType.STONE: its break event, at volume and pitch 1.
        let sound = facts.sound(stone).unwrap();
        assert_eq!(&*sound.break_sound, "minecraft:block.stone.break");
        assert_eq!((sound.volume, sound.pitch), (1.0, 1.0));
        // Oak stairs: facing 4 × half 2 × shape 5 × waterlogged 2 = 80 states, its default
        // among them; stone has one.
        let range = facts
            .states_of(mod_platform::__private::part_tests::block_key(
                "minecraft:oak_stairs",
            ))
            .unwrap();
        assert_eq!(range.len(), 80);
        assert!(range.contains(stairs));
        let key = mod_platform::__private::part_tests::block_key("minecraft:oak_stairs");
        assert!(range.iter().all(|state| state.block() == key));
        assert_eq!(
            range
                .iter()
                .map(mod_api::BlockState::ordinal)
                .collect::<Vec<_>>(),
            (0..80).collect::<Vec<u16>>()
        );
        assert_eq!(
            facts
                .states_of(mod_platform::__private::part_tests::block_key(
                    "minecraft:stone"
                ))
                .map(|r| (r.first(), r.len())),
            Some((stone, 1))
        );
        // A forged local ordinal refuses at the generated Game crossing.
        let invalid = BlockStateRecord::new(stone.block(), u16::MAX).into();
        assert_eq!(facts.destroy_speed(invalid), None);
        assert_eq!(facts.sound(invalid), None);
    });
}
