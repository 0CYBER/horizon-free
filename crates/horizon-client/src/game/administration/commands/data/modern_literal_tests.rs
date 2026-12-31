use super::*;
use crate::game::commands::execute::ExecState;

#[test]
#[ignore = "daily"]
fn admitted_modern_literals_reach_actual_storage_as_typed_tags() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    let run = |g: &mut Game<'_>, line: &str| {
        g.exec = ExecState::default();
        let source = g.player_source();
        g.execute_line(line, source)
    };
    let cases = [
        ("hex", "0x10", "16", Tag::Int(16)),
        ("underscore", "1_000", "1000", Tag::Int(1000)),
        ("unicode4", r#""\u0041""#, r#""A""#, Tag::String("A".into())),
        ("hex2", r#""\x41""#, r#""A""#, Tag::String("A".into())),
        (
            "unicode8",
            r#""\U00000041""#,
            r#""A""#,
            Tag::String("A".into()),
        ),
        (
            "trailing",
            "{n:3,}",
            "{n:3}",
            Tag::compound([("n", Tag::Int(3))]),
        ),
        ("plain", "plain", r#""plain""#, Tag::String("plain".into())),
    ];
    let clock = game.world.game_time;
    let mut differences = Vec::new();
    for (name, modern, plain, expected) in &cases {
        for route in ["merge", "modify"] {
            let target = format!("h189:{route}_{name}");
            let reference = format!("h189:ref_{route}_{name}");
            let seed = ["data merge storage ", &target, r#" {v:"seed"}"#].concat();
            assert_eq!(run(&mut game, &seed).unwrap(), 1);
            assert_eq!(
                game.score.storage.get(&target).get("v"),
                Some(&Tag::String("seed".into()))
            );
            let canonical = ["data merge storage ", &reference, " {v:", plain, "}"].concat();
            assert_eq!(run(&mut game, &canonical).unwrap(), 1);
            assert_eq!(game.score.storage.get(&reference).get("v"), Some(expected));
            let command = if route == "merge" {
                ["data merge storage ", &target, " {v:", modern, "}"].concat()
            } else {
                ["data modify storage ", &target, " v set value ", modern].concat()
            };
            let dispatcher = horizon_client::command::vanilla::game_dispatcher();
            assert!(
                dispatcher
                    .parse(&command, &game.ui.registries)
                    .executable()
                    .is_ok(),
                "admission: {route}/{name}"
            );
            let result = run(&mut game, &command);
            let actual = game.score.storage.get(&target).get("v").cloned();
            if result.as_ref().ok() != Some(&1) || actual.as_ref() != Some(expected) {
                differences.push(format!(
                    "{route}/{name}: result={result:?}, stored={actual:?}, expected={expected:?}"
                ));
            }
            // Copy actual canonical stored data back: equality is a real
            // no-change failure, independent of a formatter or parser stub.
            let copy = [
                "data modify storage ",
                &target,
                " v set from storage ",
                &reference,
                " v",
            ]
            .concat();
            if run(&mut game, &copy).is_ok() {
                differences.push(format!(
                    "{route}/{name}: canonical copy changed the stored Tag"
                ));
            }
            assert_eq!(game.score.storage.get(&target).get("v"), Some(expected));
        }
    }
    assert_eq!(game.world.game_time, clock);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}
