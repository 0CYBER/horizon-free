//! `name=`, `gamemode=` and `team=` read what vanilla reads: the plain name
//! (`EntitySelectorOptions.java:103`, `getPlainTextName`), the player's real
//! `GameType` (`:229`) and `Entity.getTeam` (`:247`), which a tamed pet answers
//! with its owner's team (`TamableAnimal.java:190-203`).
use super::*;
use horizon_core::geometry::Vec3;

fn select(game: &mut Game<'_>, text: &str) -> HashSet<Target> {
    let selector = horizon_client::command::selector::parse(
        &mut horizon_client::command::Reader::new(text),
        &game.ui.registries,
        true,
    )
    .unwrap();
    game.select(&selector).into_iter().collect()
}

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    use horizon_client::motion::PlayerMotion;
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    assert!(game.run_command("team add red"));
    assert!(game.run_command("team modify red prefix \"[R] \""));
    assert!(game.run_command("team join red @s"));
    game
}

#[test]
#[ignore = "daily"]
fn name_compares_the_plain_name() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // The team prefix shows in the display name, never in the plain one.
    assert_eq!(game.target_name(Target::Player).plain(), "[R] Player");
    assert_eq!(
        select(&mut game, "@a[name=Player]"),
        HashSet::from([Target::Player])
    );
}

#[test]
#[ignore = "daily"]
fn gamemode_compares_the_real_mode() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command("gamemode adventure"));
    assert_eq!(
        select(&mut game, "@a[gamemode=adventure]"),
        HashSet::from([Target::Player])
    );
    assert!(select(&mut game, "@a[gamemode=survival]").is_empty());
    assert!(game.run_command("gamemode spectator"));
    assert_eq!(
        select(&mut game, "@a[gamemode=spectator]"),
        HashSet::from([Target::Player])
    );
    assert!(select(&mut game, "@a[gamemode=creative]").is_empty());
}

#[test]
#[ignore = "daily"]
fn team_falls_back_to_the_owners_team() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // `Owner` tames a wolf (TamableAnimal.readAdditionalSaveData).
    let owner = game.acting_player_uuid();
    assert!(game.run_command(&format!(
        "summon wolf 4.5 64 4.5 {{UUID:[I;271,0,0,1],NoAI:1b,NoGravity:1b,\
         Owner:[I;{},{},{},{}]}}",
        owner[0], owner[1], owner[2], owner[3]
    )));
    assert!(game.run_command("summon wolf 8.5 64 4.5 {UUID:[I;271,0,0,2],NoAI:1b,NoGravity:1b}"));
    let tamed = game.target_with_uuid([271, 0, 0, 1]).unwrap();
    let untamed = game.target_with_uuid([271, 0, 0, 2]).unwrap();
    assert!(matches!(tamed, Target::Mob(_)) && matches!(untamed, Target::Mob(_)));
    assert_eq!(
        select(&mut game, "@e[type=wolf,team=red]"),
        HashSet::from([tamed])
    );
    assert_eq!(
        select(&mut game, "@e[type=wolf,team=]"),
        HashSet::from([untamed])
    );
    // A team of its own wins over the owner's (`super.getTeam()` first).
    assert!(game.run_command("team add blue"));
    assert!(game.run_command("team join blue @e[type=wolf,team=red]"));
    assert_eq!(
        select(&mut game, "@e[type=wolf,team=blue]"),
        HashSet::from([tamed])
    );
    assert!(select(&mut game, "@e[type=wolf,team=red]").is_empty());
}

#[test]
#[ignore = "daily"]
fn predicate_reads_the_players_food_and_level() {
    // `EntitySelectorOptions`' `predicate` option tests the condition with the
    // selected player as `this`, so `PlayerPredicate` reads its `FoodData`
    // and experience level, as `/execute if predicate` does (#20743).
    let mut resources = None;
    let mut game = game(&mut resources);
    let player = |fields: serde_json::Value| {
        serde_json::json!({
            "condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"type_specific/player": fields}
        })
    };
    let store = &mut game.fns.store.predicates;
    store.insert(
        "h20743:food".into(),
        player(serde_json::json!({"food": {}})),
    );
    store.insert(
        "h20743:level5".into(),
        player(serde_json::json!({"level": {"min": 5}})),
    );
    assert_eq!(
        select(&mut game, "@a[predicate=h20743:food]"),
        HashSet::from([Target::Player])
    );
    assert!(select(&mut game, "@a[predicate=h20743:level5]").is_empty());
    assert_eq!(
        select(&mut game, "@a[predicate=!h20743:level5]"),
        HashSet::from([Target::Player])
    );
    assert!(game.run_command("xp set @s 5 levels"));
    assert_eq!(
        select(&mut game, "@a[predicate=h20743:level5]"),
        HashSet::from([Target::Player])
    );
    assert!(
        game.run_command("execute if entity @a[predicate=h20743:food,predicate=h20743:level5]")
    );
}

#[test]
#[ignore = "daily"]
fn type_tag_follows_nested_tags() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // Vanilla's `#undead` lists `#zombies` and `#skeletons` rather than the zombie itself
    // (`EntityTypeTagsProvider`), and has no cow in any of them. Peaceful refuses to summon
    // a monster.
    assert!(game.run_command("difficulty easy"));
    assert!(game.run_command("summon zombie 4.5 64 4.5 {UUID:[I;272,0,0,1],NoAI:1b,NoGravity:1b}"));
    assert!(game.run_command("summon cow 8.5 64 4.5 {UUID:[I;272,0,0,2],NoAI:1b,NoGravity:1b}"));
    let zombie = game.target_with_uuid([272, 0, 0, 1]).unwrap();
    assert!(game.target_with_uuid([272, 0, 0, 2]).is_some());
    assert_eq!(
        select(&mut game, "@e[type=#minecraft:undead]"),
        HashSet::from([zombie])
    );
}
