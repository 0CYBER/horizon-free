use super::*;
use crate::game::{
    native_entity_refs::tests::run_fresh_cases, native_guest_turn_tests::with_guests,
};
use mod_api::{
    AdvancementProgress, DataPackFilesEvent, Hooks, ModEntry, Mods, PlayerAdvancementProgressEvent,
    ServerHost,
};
use std::sync::Mutex;

const ID: &str = "testmod:progress";
const DATE: &str = "2020-01-02 03:04:05 +0000";

/// Removes its scratch directory on drop, including a panic path.
struct ScratchDir(std::path::PathBuf);

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
struct Observation {
    player: u128,
    criterion: String,
    kind: ProgressType,
    progress: AdvancementProgress,
    rewarded: Option<bool>,
}

struct Observer(Arc<Mutex<Vec<Observation>>>);
#[mod_api::__subscriptions]
impl Hooks for Observer {
    fn data_pack_files(&self, _: &mut dyn ServerHost, event: &mut DataPackFilesEvent<'_>) {
        if matches!(
            std::env::var("HORIZON_PROGRESS_SNAPSHOT_CHILD").as_deref(),
            Ok("command-reload" | "nested-reload")
        ) {
            event.files.push((
                "advancement/testmod:progress".into(),
                br#"{
                "criteria": {
                    "alpha": {"trigger": "minecraft:tick"},
                    "gamma": {"trigger": "minecraft:impossible"}
                },
                "requirements": [["alpha"], ["gamma"]],
                "rewards": {"recipes": ["testmod:reward"], "experience": 7,
                    "loot": ["testmod:reward"], "function": "testmod:reward"}
            }"#
                .to_vec(),
            ));
            event.files.push((
                "recipe/testmod:reward".into(),
                br#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:diamond","count":1}}"#.to_vec(),
            ));
            event.files.push((
                "loot_table/testmod:reward".into(),
                br#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#.to_vec(),
            ));
        }
    }

    fn player_advancement_progress(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerAdvancementProgressEvent<'_>,
    ) {
        if event.advancement != ID {
            return;
        }
        // Read through the Host during dispatch: no progress storage borrow is retained.
        let rewarded = host
            .player(event.player)
            .and_then(|player| player.has_discovered_recipe(host, "testmod:reward"));
        self.0.lock().unwrap().push(Observation {
            player: event.player,
            criterion: event.criterion.to_owned(),
            kind: event.progress_type,
            progress: event.progress.clone(),
            rewarded,
        });
    }
}

fn assert_progress(progress: &AdvancementProgress, obtained: [bool; 3], groups: u32, done: bool) {
    assert_eq!(
        progress
            .criteria
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["alpha", "beta", "gamma"]
    );
    assert_eq!(
        progress
            .criteria
            .iter()
            .map(|c| c.obtained_at.is_some())
            .collect::<Vec<_>>(),
        obtained
    );
    assert_eq!(
        progress.requirements,
        vec![vec!["alpha", "beta"], vec!["gamma"]]
    );
    assert_eq!(progress.completed_requirements, groups);
    assert_eq!(progress.done, done);
}

#[test]
#[ignore = "daily"]
fn progress_events_capture_each_players_full_mutation_state() {
    if run_fresh_cases(
        "game::advancements::progress_tests::progress_events_capture_each_players_full_mutation_state",
        "HORIZON_PROGRESS_SNAPSHOT_CHILD",
        &[
            "acting",
            "first",
            "reload",
            "command-reload",
            "nested-reload",
        ],
    ) {
        return;
    }
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "observer",
        Box::new(Observer(observed.clone())),
    )]
    .into();
    mod_platform::__private::install(mods);
    let scratch = std::env::current_dir().unwrap().join("progress-data");
    let dir = scratch.join("data/testmod/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("progress.json"),
        r#"{
        "criteria": {
            "alpha": {"trigger": "minecraft:tick"},
            "beta": {"trigger": "minecraft:tick"},
            "gamma": {"trigger": "minecraft:tick"}
        },
        "requirements": [["alpha", "beta"], ["gamma"]],
        "rewards": {"recipes": ["testmod:reward"]}
    }"#,
    )
    .unwrap();
    let case = std::env::var("HORIZON_PROGRESS_SNAPSHOT_CHILD").unwrap();
    with_guests(|game| {
        if matches!(case.as_str(), "command-reload" | "nested-reload") {
            use crate::game::lan_actions::GuestCommand;
            game.world_root = scratch.join("world");
            let pack = game.world_root.join("datapacks/test");
            std::fs::create_dir_all(pack.join("data/testmod/function")).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"test","pack_format":121}}"#,
            )
            .unwrap();
            std::fs::write(
                pack.join("data/testmod/function/reward.mcfunction"),
                "scoreboard players add @s reward_hits 1\n",
            )
            .unwrap();
            std::fs::write(
                game.world_root.join("datapacks.json"),
                r#"{"enabled":["file/test"],"disabled":[]}"#,
            )
            .unwrap();
            game.adv.tree = Arc::new(Tree::load(&scratch.join("data")));
            game.score.board.add_objective(
                "reward_hits",
                "dummy",
                serde_json::json!({"text":"reward_hits"}),
                horizon_client::scoreboard::RenderType::Integer,
                false,
                None,
            );
            game.lan.as_mut().unwrap().hub.guests.update_all(|guest| {
                guest.advancements_loaded = true;
                guest.advancements.grant(ID, "gamma", DATE);
            });
            game.lan.as_mut().unwrap().hub.mods_loaded = true;
            let reload = |game: &mut Game<'_>| {
                assert!(game.run_guest_command(GuestCommand {
                    conn: 12,
                    command: "reload".into(),
                    permission: 4,
                    integrated: true,
                    quiet: false,
                }));
            };
            if case == "nested-reload" {
                game.as_guest(13, reload).unwrap();
            } else {
                reload(game);
            }
            assert!(
                game.fns.store.functions.contains_key("testmod:reward"),
                "reward function was not loaded"
            );
            let events = observed.lock().unwrap();
            let first: Vec<_> = events.iter().filter(|event| event.player == 12).collect();
            assert_eq!(first.len(), 1);
            assert_eq!(first[0].criterion, "alpha");
            assert_eq!(first[0].kind, ProgressType::Grant);
            assert_eq!(
                first[0].rewarded,
                Some(false),
                "live state is read before rewards"
            );
            let progress = &first[0].progress;
            assert_eq!(
                progress
                    .criteria
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>(),
                ["alpha", "gamma"]
            );
            assert!(progress.criteria[0].obtained_at.is_some());
            assert_eq!(progress.criteria[1].obtained_at.as_deref(), Some(DATE));
            assert_eq!(progress.requirements, vec![vec!["alpha"], vec!["gamma"]]);
            assert_eq!(progress.completed_requirements, 2);
            assert!(progress.done);
            assert_eq!(events.len(), 2, "each guest receives its progress event");
            for event in events.iter() {
                if event.player == 12 {
                    assert_eq!(
                        event.progress.criteria[1].obtained_at.as_deref(),
                        Some(DATE)
                    );
                    assert!(event.progress.done);
                }
            }
            let kept = first[0].progress.clone();
            drop(events);
            for conn in [12, 13] {
                let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                assert_eq!(guest.xp_total, if conn == 12 { 7 } else { 0 });
                {
                    let item = "minecraft:stone";
                    assert_eq!(
                        guest
                            .inventory
                            .iter()
                            .flatten()
                            .filter(|stack| stack.item.as_ref() == item)
                            .map(|stack| stack.count as usize)
                            .sum::<usize>(),
                        usize::from(conn == 12),
                        "{conn}: {item}"
                    );
                }
                if conn == 13 && case == "nested-reload" {
                    continue;
                }
                assert!(
                    guest.advancements.has(ID, "alpha"),
                    "alpha survives leaving the turn"
                );
                assert_eq!(guest.advancements.criteria[ID]["gamma"], DATE);
                assert!(
                    guest.recipe_book.knows("testmod:reward"),
                    "reward belongs to the same live player"
                );
            }
            assert_eq!(
                game.score
                    .board
                    .score("guest12", "reward_hits")
                    .map(|score| score.value),
                Some(1)
            );
            assert_eq!(
                game.score
                    .board
                    .score("guest13", "reward_hits")
                    .map(|score| score.value),
                None
            );
            if case == "nested-reload" {
                game.as_guest(13, |game| game.tick_advancements()).unwrap();
            }
            reload(game);
            assert_eq!(
                observed.lock().unwrap().len(),
                if case == "nested-reload" { 3 } else { 2 },
                "a repeated reload makes no duplicate grant"
            );
            for conn in [12, 13] {
                game.as_guest(conn, |game| game.tick_advancements())
                    .unwrap();
                let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                assert_eq!(
                    guest.xp_total,
                    if conn == 12 || case == "nested-reload" {
                        7
                    } else {
                        0
                    }
                );
                {
                    let item = "minecraft:stone";
                    assert_eq!(
                        guest
                            .inventory
                            .iter()
                            .flatten()
                            .filter(|stack| stack.item.as_ref() == item)
                            .map(|stack| stack.count as usize)
                            .sum::<usize>(),
                        usize::from(conn == 12 || case == "nested-reload"),
                        "{conn}: {item}"
                    );
                }
            }
            assert_eq!(kept.criteria[1].obtained_at.as_deref(), Some(DATE));
            assert!(kept.done);
        } else if case == "acting" {
            game.adv.tree = Arc::new(Tree::load(&scratch.join("data")));
            // Another player has unrelated progress: the acting snapshot must not use it.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |guest| guest.advancements.grant(ID, "gamma", DATE))
                .unwrap();
            game.as_guest(12, |game| {
                game.adv.progress.grant(ID, "alpha", DATE);
                let index = game.adv.tree.by_id[ID];
                assert!(game.grant_advancement(index, Some("beta")));
                assert!(
                    !game.grant_advancement(index, Some("beta")),
                    "no duplicate event"
                );
                assert!(game.grant_advancement(index, Some("gamma")));
                assert!(game.revoke_advancement(index, Some("alpha")));
                assert!(game.revoke_advancement(index, Some("beta")));
                assert!(game.revoke_advancement(index, Some("gamma")));
                assert!(
                    !game.revoke_advancement(index, Some("gamma")),
                    "no no-op event"
                );
            })
            .unwrap();
            let events = observed.lock().unwrap();
            assert_eq!(events.len(), 5);
            assert!(events.iter().all(|event| event.player == 12));
            assert_eq!(
                events
                    .iter()
                    .map(|event| (event.criterion.as_str(), event.kind))
                    .collect::<Vec<_>>(),
                vec![
                    ("beta", ProgressType::Grant),
                    ("gamma", ProgressType::Grant),
                    ("alpha", ProgressType::Revoke),
                    ("beta", ProgressType::Revoke),
                    ("gamma", ProgressType::Revoke),
                ]
            );
            assert_progress(&events[0].progress, [true, true, false], 1, false);
            assert_progress(&events[1].progress, [true, true, true], 2, true);
            assert_progress(&events[2].progress, [false, true, true], 2, true);
            assert_progress(&events[3].progress, [false, false, true], 1, false);
            assert_progress(&events[4].progress, [false, false, false], 0, false);
            assert_eq!(
                events[0].progress.criteria[0].obtained_at.as_deref(),
                Some(DATE)
            );
            assert_eq!(
                events[0].progress.criteria[1].obtained_at,
                events[1].progress.criteria[1].obtained_at
            );
            assert_eq!(
                events[1].rewarded,
                Some(false),
                "completion is captured before rewards"
            );
        } else {
            let mut sync = horizon_client::lan::data::SyncData::empty();
            sync.advancements = horizon_client::lan::ServerAdvancements::load(
                &scratch,
                &horizon_world::loot::PackOverlay::NONE,
                // Rewards must name a recipe registered in the server's index.
                std::collections::BTreeMap::from([(
                    "testmod:reward".into(),
                    r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:diamond","count":1}}"#.into(),
                )]),
                Default::default(),
            );
            let reload = case == "reload";
            let host = game.lan.as_mut().unwrap();
            host.hub.guests.update_all(|guest| {
                guest.advancements_loaded = reload;
            });
            host.hub
                .update_guest(13, |guest| guest.advancements.grant(ID, "gamma", DATE))
                .unwrap();
            host.hub.mods_loaded = reload;
            game.with_advancement_hub(|hub, owners| hub.reload_resources(Arc::new(sync), owners));
            if reload {
                game.run_native_advancement_grants();
            } else {
                game.tick_lan(false);
            }
            let events = observed.lock().unwrap();
            assert_eq!(
                events.len(),
                4,
                "one mutation at a time, including each guest's prior progress"
            );
            assert!(
                events
                    .iter()
                    .all(|event| event.kind == ProgressType::Grant
                        && event.rewarded == Some(false))
            );
            let first: Vec<_> = events.iter().filter(|event| event.player == 12).collect();
            assert_eq!(
                first
                    .iter()
                    .map(|event| event.criterion.as_str())
                    .collect::<Vec<_>>(),
                ["alpha", "beta", "gamma"]
            );
            assert_progress(&first[0].progress, [true, false, false], 1, false);
            assert_progress(&first[1].progress, [true, true, false], 1, false);
            assert_progress(&first[2].progress, [true, true, true], 2, true);
            let second: Vec<_> = events.iter().filter(|event| event.player == 13).collect();
            assert_eq!(second.len(), 1);
            assert_eq!(second[0].criterion, "alpha");
            assert_progress(&second[0].progress, [true, false, true], 2, true);
            assert_eq!(
                second[0].progress.criteria[2].obtained_at.as_deref(),
                Some(DATE)
            );
            for conn in [12, 13] {
                assert!(
                    game.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(conn)
                        .unwrap()
                        .recipe_book
                        .knows("testmod:reward")
                );
            }
        }
    });
    std::fs::remove_dir_all(scratch).unwrap();
}

/// `ServerPlayer.doTick` reads `LOCATION` when the player's own `tickCount % 20` is 0, not the
/// game's tick: two players joined at different ticks are evaluated at different ticks.
#[test]
#[ignore = "daily"]
fn location_is_read_every_twenty_ticks_of_each_players_own_count() {
    let scratch = std::env::current_dir().unwrap().join("location-data");
    let dir = scratch.join("data/testmod/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("here.json"),
        r#"{"criteria": {"here": {"trigger": "minecraft:location"}}}"#,
    )
    .unwrap();
    with_guests(|game| {
        game.adv.tree = Arc::new(Tree::load(&scratch.join("data")));
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_all(|guest| guest.advancements_loaded = true);
        // The game's tick is a multiple of 20 for both: the old reading evaluates both.
        game.ticks = 40;
        let count = |game: &mut Game<'_>, conn, ticks: i32| {
            game.as_guest(conn, |game| {
                game.player.as_mut().unwrap().health.tick_count = ticks;
                game.tick_advancements();
            })
            .unwrap();
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(conn)
                .unwrap()
                .advancements
                .has("testmod:here", "here")
        };
        assert!(!count(game, 12, 7), "7 of its own: not yet");
        assert!(
            !count(game, 13, 19),
            "19 of its own: not yet, on a game tick of 40"
        );
        assert!(
            count(game, 13, 20),
            "20 of its own: now, the other one still waiting"
        );
        assert!(
            !game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .advancements
                .has("testmod:here", "here")
        );
        assert!(count(game, 12, 40), "40 of its own");
    });
    let _ = std::fs::remove_dir_all(&scratch);
}

/// `ServerPlayer.teleport` to another level keeps the player object, so its `tickCount` goes on;
/// `PlayerList.respawn` makes a new one, which starts at 0.
#[test]
#[ignore = "daily"]
fn the_tick_count_goes_through_a_change_of_level_and_not_through_a_respawn() {
    with_guests(|game| {
        let count = |game: &mut Game<'_>| {
            game.as_guest(12, |game| game.player.as_ref().unwrap().health.tick_count)
                .unwrap()
        };
        game.as_guest(12, |game| {
            game.player.as_mut().unwrap().health.tick_count = 57
        });
        let i = game.guest_index(12).unwrap();
        for (restore_all, expected) in [(true, 57), (false, 0)] {
            game.as_guest(12, |game| {
                game.player.as_mut().unwrap().health.tick_count = 57
            });
            game.lan.as_mut().unwrap().hub.guests.update(i, |g| {
                g.new_body(restore_all);
            });
            assert_eq!(count(game), expected, "restore_all {restore_all}");
        }
    });
}

/// A player's progress listener completing the same advancement is the one completion.
#[test]
#[ignore = "daily"]
fn a_completion_awarded_inside_its_own_listener_pays_once() {
    if run_fresh_cases(
        "game::advancements::progress_tests::a_completion_awarded_inside_its_own_listener_pays_once",
        "HORIZON_ADVANCEMENT_CHAIN_CHILD",
        &["chain"],
    ) {
        return;
    }
    struct Chain(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Chain {
        fn player_advancement_progress(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerAdvancementProgressEvent<'_>,
        ) {
            if event.advancement != ID {
                return;
            }
            self.0.lock().unwrap().push(event.criterion.to_owned());
            if event.criterion == "a" {
                let player = host.player(event.player).expect("the awarding player");
                player.award_advancement(host, &mod_api::Identifier::parse(ID).unwrap(), Some("b"));
            }
        }
    }
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new("chain", Box::new(Chain(observed.clone())))].into();
    mod_platform::__private::install(mods);
    let scratch = std::env::current_dir().unwrap().join("chain-data");
    let _cleanup = ScratchDir(scratch.clone());
    let dir = scratch.join("data/testmod/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("progress.json"),
        r#"{
        "criteria": {
            "a": {"trigger": "minecraft:tick"},
            "b": {"trigger": "minecraft:tick"}
        },
        "requirements": [["a"], ["b"]],
        "rewards": {"experience": 7}
    }"#,
    )
    .unwrap();
    let _case = std::env::var("HORIZON_ADVANCEMENT_CHAIN_CHILD").unwrap();
    with_guests(|game| {
        game.adv.tree = Arc::new(Tree::load(&scratch.join("data")));
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_all(|guest| guest.advancements_loaded = true);
        game.as_guest(12, |game| {
            let index = game.adv.tree.by_id[ID];
            assert!(game.grant_advancement(index, Some("a")));
        })
        .unwrap();
        let events = observed.lock().unwrap();
        assert_eq!(
            events.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            ["a", "b"],
            "the listener's award is heard once, the outer grant not again"
        );
        drop(events);
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        assert_eq!(guest.xp_total, 7, "the completion's reward runs once");
        game.as_guest(12, |game| {
            let index = game.adv.tree.by_id[ID];
            assert!(!game.grant_advancement(index, Some("b")));
        })
        .unwrap();
        assert_eq!(observed.lock().unwrap().len(), 2, "no repeat grant");
    });
}
