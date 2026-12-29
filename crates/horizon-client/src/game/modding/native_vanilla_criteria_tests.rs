//! Typed PlayerRef triggers against a loaded advancement on a two-player server.
use super::{Game, native_guest_turn_tests::with_guests};
use horizon_client::{advancements::Tree, chunk::Chunk, entities::ArmorStand, mobs::Mob};
use horizon_core::geometry::Vec3;
use mod_api::{
    EntityRef, ItemStack, PlayerRef, StackWriteError, TriggerCriterionError, WorldEpoch,
};
use serde_json::{Value, json};
use std::sync::Arc;

fn with_criteria(criteria: Value, test: impl FnOnce(&mut Game<'_>, PlayerRef)) {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("probe/advancement");
    std::fs::create_dir_all(&folder).unwrap();
    let definition = json!({"criteria": criteria, "rewards": {"experience": 7}});
    std::fs::write(folder.join("events.json"), definition.to_string()).unwrap();
    let tree = Arc::new(Tree::load(dir.path()));
    assert!(tree.get("probe:events").is_some());
    with_guests(|game| {
        game.build_registries();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.adv.tree = tree;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_all(|g| g.advancements_loaded = true);
        let player = game.player(12).unwrap();
        test(game, player);
        assert!(
            !game
                .command_guest(13)
                .unwrap()
                .advancements
                .criteria
                .contains_key("probe:events")
        );
    });
}

fn has(game: &Game<'_>, criterion: &str) -> bool {
    game.command_guest(12)
        .unwrap()
        .advancements
        .has("probe:events", criterion)
}

fn stack(name: &str, count: u32) -> ItemStack {
    ItemStack::new(mod_api::__private::item_key(name).unwrap(), count).unwrap()
}

fn mob(game: &mut Game<'_>, id: u32, kind: &str) -> EntityRef {
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    game.mobs
        .push(Mob::new(id, kind, Vec3::new(6.0, 64.0, 9.0), 0.0));
    game.entity(id).unwrap()
}

#[test]
#[ignore = "daily"]
fn placement_tests_the_current_block_and_original_tool_only() {
    let criteria = json!({
        "place": {"trigger": "minecraft:placed_block", "conditions": {
            "location": {"type": "minecraft:all_of", "terms": [
                {"type": "minecraft:match_block", "blocks": "minecraft:stone"},
                {"type": "minecraft:match_tool", "predicate": {"items": "minecraft:stick", "count": 2}},
                {"type": "minecraft:location_check", "predicate": {"position": {"x": 4.5, "y": 64.5, "z": 2.5}}}
            ]}
        }},
        "use": {"trigger": "minecraft:item_used_on_block"},
        "any": {"trigger": "minecraft:any_block_use"}
    });
    with_criteria(criteria, |g, p| {
        let tool = stack("minecraft:stick", 2);
        let pos = [4, 64, 2];
        assert_eq!(
            p.trigger_placed_block(g, [100000, 64, 2], &tool),
            Err(TriggerCriterionError::UnloadedChunk)
        );
        assert_eq!(p.trigger_placed_block(g, pos, &tool), Ok(()));
        assert!(!has(g, "place"), "still air");
        let stone = g
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        g.world.set(4, 64, 2, stone).unwrap();
        assert_eq!(
            p.trigger_placed_block(g, pos, &stack("minecraft:stick", 1)),
            Ok(())
        );
        assert!(!has(g, "place"), "already shrunk");
        assert_eq!(p.trigger_placed_block(g, pos, &tool), Ok(()));
        assert!(has(g, "place"));
        assert!(!has(g, "use") && !has(g, "any"));
    });
}

#[test]
#[ignore = "daily"]
fn filled_bucket_and_used_totem_match_supplied_items_and_reward_once() {
    let criteria = json!({
        "fill": {"trigger": "minecraft:filled_bucket", "conditions": {"item": {"items": "minecraft:cod_bucket"}}},
        "protect": {"trigger": "minecraft:used_totem", "conditions": {"item": {"items": "minecraft:emerald", "count": 2}}}
    });
    with_criteria(criteria, |g, p| {
        let bucket = stack("minecraft:cod_bucket", 1);
        let charm = stack("minecraft:emerald", 2);
        let invalid = stack("minecraft:cod_bucket", 2);
        assert_eq!(
            p.trigger_filled_bucket(g, &invalid),
            Err(TriggerCriterionError::Stack(
                StackWriteError::CountExceeded { maximum: 1 }
            ))
        );
        assert_eq!(p.trigger_filled_bucket(g, &charm), Ok(()));
        assert_eq!(p.trigger_used_totem(g, &bucket), Ok(()));
        assert!(!has(g, "fill") && !has(g, "protect"));
        g.as_guest(13, |g| p.trigger_filled_bucket(g, &bucket))
            .unwrap()
            .unwrap();
        assert!(has(g, "fill") && !has(g, "protect"));
        assert_eq!(g.command_guest(12).unwrap().xp_total, 0);
        for _ in 0..2 {
            assert_eq!(p.trigger_used_totem(g, &charm), Ok(()));
            assert!(has(g, "protect"));
            assert_eq!(g.command_guest(12).unwrap().xp_total, 7);
            assert_eq!(g.command_guest(13).unwrap().xp_total, 0);
        }
    });
}

#[test]
#[ignore = "daily"]
fn summon_tests_the_live_entity_from_the_chosen_player() {
    let criteria = json!({
        "near": {"trigger": "minecraft:summoned_entity", "conditions": {
            "entity": {"type": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:entity_type": "minecraft:pig", "minecraft:distance": {"absolute": 5}}}
        }},
        "wrong_player": {"trigger": "minecraft:summoned_entity", "conditions": {
            "player": {"type": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:entity_type": "minecraft:pig"}}
        }}
    });
    with_criteria(criteria, |g, p| {
        let pig = mob(g, 42, "minecraft:pig");
        let stale = EntityRef::new(WorldEpoch::new(pig.epoch().get() + 1), pig.id());
        let other = g.player(13).unwrap().entity();
        g.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |guest| guest.dimension = "minecraft:the_nether".into())
            .unwrap();
        for unavailable in [stale, other] {
            assert_eq!(
                p.trigger_summoned_entity(g, unavailable),
                Err(TriggerCriterionError::EntityUnavailable)
            );
        }
        let cow = mob(g, 43, "minecraft:cow");
        assert_eq!(p.trigger_summoned_entity(g, cow), Ok(()));
        assert!(!has(g, "near"));
        // The guest stands at (3,64,5), five blocks from the pig at (6,64,9).
        assert_eq!(p.trigger_summoned_entity(g, pig), Ok(()));
        assert!(has(g, "near"));
        assert!(!has(g, "wrong_player"));
    });
}

#[test]
#[ignore = "daily"]
fn summoned_entity_matches_the_armor_stands_live_nbt() {
    let criteria = json!({
        "small": {"trigger": "minecraft:summoned_entity", "conditions": {
            "entity": {"type": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:nbt": "{Small:1b}"}}
        }}
    });
    with_criteria(criteria, |g, p| {
        g.armor_stands
            .push(ArmorStand::new(42, Vec3::new(6.0, 64.0, 9.0), 0.0));
        let stand = g.entity(42).unwrap();
        assert_eq!(p.trigger_summoned_entity(g, stand), Ok(()));
        assert!(!has(g, "small"));
        g.armor_stands[0].small = true;
        assert_eq!(p.trigger_summoned_entity(g, stand), Ok(()));
        assert!(has(g, "small"));
    });
}

#[test]
#[ignore = "daily"]
fn tame_requires_an_animal_even_without_an_entity_condition() {
    let criteria = json!({
        "any": {"trigger": "minecraft:tame_animal"},
        "wolf": {"trigger": "minecraft:tame_animal", "conditions": {
            "entity": {"type": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:entity_type": "minecraft:wolf"}}
        }},
        "silent": {"trigger": "minecraft:tame_animal", "conditions": {
            "entity": {"type": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:nbt": "{Silent:1b}"}}
        }}
    });
    with_criteria(criteria, |g, p| {
        let zombie = mob(g, 42, "minecraft:zombie");
        let cat = mob(g, 43, "minecraft:cat");
        let wolf = mob(g, 44, "minecraft:wolf");
        let [zombie, cat, wolf] = [zombie, cat, wolf].map(|e| g.mob(e).unwrap());
        assert_eq!(
            p.trigger_tame_animal(g, zombie),
            Err(TriggerCriterionError::NotAnimal)
        );
        assert!(!has(g, "any"));
        assert_eq!(p.trigger_tame_animal(g, cat), Ok(()));
        assert!(has(g, "any") && !has(g, "wolf"));
        g.mobs.retain(|m| m.id != cat.entity().id());
        assert_eq!(
            p.trigger_tame_animal(g, cat),
            Err(TriggerCriterionError::EntityUnavailable)
        );
        assert_eq!(p.trigger_tame_animal(g, wolf), Ok(()));
        assert!(has(g, "wolf"));
        assert!(!has(g, "silent"));
        g.mobs.iter_mut().find(|m| m.id == 44).unwrap().silent = true;
        assert_eq!(p.trigger_tame_animal(g, wolf), Ok(()));
        assert!(has(g, "silent"));
    });
}
