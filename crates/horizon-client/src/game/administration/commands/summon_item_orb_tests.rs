//! `/summon item` and `/summon experience_orb`: `SummonCommand.createEntity`
//! builds both from `{id:..}` through their `(EntityType, Level)` factory, so
//! the orb is never unstuck, and an empty item is discarded while loading
//! (`ItemEntity.readAdditionalSaveData`) yet the command still succeeds.
use super::super::{Audio, Game, Options, Progress, Settings, execution_role, load_resources};
use super::Target;
use horizon_client::chunk::Chunk;
use horizon_client::text::Text;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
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
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    test(&mut game);
}

/// `ItemEntity(EntityType, Level)` leaves the stack `ItemStack.EMPTY`, and
/// `readAdditionalSaveData` discards such an entity, so `addEntity` adds
/// nothing; `tryAddFreshEntityWithPassengers` still answers true, so both
/// summon forms report success. The entity id is taken all the same, and the
/// name is the air item's: `ItemStack.EMPTY.getItemName()` is "Air".
#[test]
#[ignore = "daily"]
fn summon_item_succeeds_with_and_without_nbt_without_leaving_an_entity() {
    with_game(|game| {
        for command in [
            "summon minecraft:item 4.5 200 4.5",
            "summon minecraft:item 4.5 200 4.5 {}",
        ] {
            let before = game.next_entity;
            assert!(
                game.run_command(command),
                "{command}: {:?}",
                game.ui.chat.recent_lines(3)
            );
            assert_eq!(game.next_entity, before + 1, "{command}");
            assert!(game.dropped.is_empty(), "{command}");
            assert_eq!(
                game.ui.chat.recent_components(1),
                vec![serde_json::json!({
                    "translate": "commands.summon.success",
                    "with": [{ "translate": "block.minecraft.air" }],
                })],
                "{command}"
            );
        }
    });
}

/// `ExperienceOrb(EntityType, Level)` is the factory `EntityType` uses: the
/// position is `SummonCommand`'s `snapTo` and nothing unsticks it, so an orb
/// summoned against the top of a block stays where it was asked for.
#[test]
#[ignore = "daily"]
fn a_summoned_orb_keeps_the_position_it_was_asked_for() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 100 4 stone"));
        // Its box (0.5 tall) reaches into the stone's top 0.2, which is what
        // makes the constructor's unstuck search move it in the first place.
        assert!(
            game.run_command("summon minecraft:experience_orb 4.5 100.8 4.5"),
            "{:?}",
            game.ui.chat.recent_lines(3)
        );
        let orb = game.orbs.last().expect("an orb");
        assert_eq!(orb.position, Vec3::new(4.5, 100.8, 4.5));
        assert_eq!(orb.velocity, Vec3::ZERO);
        assert_eq!(orb.points(), 0);
        assert_eq!(orb.count, 1);
    });
}

/// `ItemEntity.getName` in command feedback: a dropped item with no authored
/// name is named by its description translation (`block.minecraft.stone`),
/// with no literal fallback baked in for one language; an authored
/// `minecraft:item_name` keeps its component, and the entity's `CustomName`
/// wins over it, as vanilla's `getName` chooses. A potion is named by its
/// contents, and neither the stack's `custom_name` nor a book's title counts.
#[test]
#[ignore = "daily"]
fn a_dropped_items_name_keeps_its_translation_key_and_authored_components() {
    with_game(|game| {
        let cases = [
            (
                r#"summon minecraft:item 4.5 200 4.5 {Item:{id:"minecraft:stone",count:1}}"#,
                serde_json::json!({"translate": "block.minecraft.stone"}),
            ),
            (
                r#"summon minecraft:item 4.5 200 4.5 {Item:{id:"minecraft:stone",count:1,components:{"minecraft:item_name":{translate:"item.minecraft.diamond",fallback:"Gem"}}}}"#,
                serde_json::json!({"translate": "item.minecraft.diamond", "fallback": "Gem"}),
            ),
            (
                r#"summon minecraft:item 4.5 200 4.5 {CustomName:{translate:"entity.minecraft.pig",fallback:"Pig"},Item:{id:"minecraft:stone",count:1,components:{"minecraft:item_name":{translate:"item.minecraft.diamond",fallback:"Gem"}}}}"#,
                serde_json::json!({"translate": "entity.minecraft.pig", "fallback": "Pig"}),
            ),
            (
                r#"summon minecraft:item 4.5 200 4.5 {Item:{id:"minecraft:potion",count:1,components:{"minecraft:custom_name":"Mine"}}}"#,
                serde_json::json!({"translate": "item.minecraft.potion.effect.empty"}),
            ),
            (
                r#"summon minecraft:item 4.5 200 4.5 {Item:{id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{title:"Log",author:"A"}}}}"#,
                serde_json::json!({"translate": "item.minecraft.written_book"}),
            ),
        ];
        for (command, expected) in cases {
            assert!(
                game.run_command(command),
                "{command}: {:?}",
                game.ui.chat.recent_lines(3)
            );
            let id = game.dropped.last().expect("a dropped item").id;
            assert_eq!(
                game.target_name(Target::Item(id)).component(),
                expected,
                "{command}"
            );
            assert_eq!(
                game.ui.chat.recent_components(1),
                vec![serde_json::json!({
                    "translate": "commands.summon.success",
                    "with": [expected],
                })],
                "{command}"
            );
        }
    });
}

/// `Entity.getDisplayName` of an ominous item spawner: its CustomName from the
/// compound it keeps (`OminousItemSpawner.raw`), else the entity type's name.
#[test]
#[ignore = "daily"]
fn an_ominous_item_spawner_is_named_by_its_custom_name() {
    with_game(|game| {
        assert!(
            game.run_command(
                r#"summon minecraft:ominous_item_spawner 4.5 200 4.5 {CustomName:"sw"}"#
            ),
            "{:?}",
            game.ui.chat.recent_lines(3)
        );
        let id = game.ominous_spawners.last().expect("a spawner").id;
        assert_eq!(game.target_name(Target::Spawner(id)), Text::literal("sw"));
    });
}

/// `SummonCommand.spawnEntity` names the summoned dragon by
/// `Entity.getDisplayName`: "Ender Dragon" with the `show_entity` hover and
/// its UUID as the insertion, not the empty name of a mob id it isn't (#20668).
#[test]
#[ignore = "daily"]
fn a_summoned_ender_dragon_is_named_by_its_display_name() {
    with_game(|game| {
        assert!(
            game.run_command("summon minecraft:ender_dragon 4.5 200 4.5"),
            "{:?}",
            game.ui.chat.recent_lines(3)
        );
        let id = game.dragon.as_ref().expect("a dragon").id;
        let uuid = horizon_client::save::uuid_text(game.persist.uuid_of(id).expect("a UUID"));
        let name = serde_json::json!({ "translate": "entity.minecraft.ender_dragon" });
        assert_eq!(
            game.ui.chat.recent_components(1),
            vec![serde_json::json!({
                "translate": "commands.summon.success",
                "with": [{
                    "translate": "entity.minecraft.ender_dragon",
                    "hover_event": {
                        "action": "show_entity",
                        "id": "minecraft:ender_dragon",
                        "uuid": uuid,
                        "name": name,
                    },
                    "insertion": uuid,
                }],
            })]
        );
    });
}
