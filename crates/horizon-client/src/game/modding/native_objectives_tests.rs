//! Cross the generated host boundary, including the actual packets sent to guest 13.
#![cfg(test)]
use super::{
    Game,
    native_client_session::tests::logged_client,
    native_entity_refs::tests::{run_fresh_cases, with_client_game},
    native_guest_turn_tests::with_guests,
    native_viewer_presentation_tests::{listen, sent},
};
use horizon_protocol::packets::play::Clientbound;
use mod_api::{
    __private::{ModPhase, PhaseOwner},
    ClientHost, DisplaySlot, EntityRef, ObjectiveRenderType, ScoreEntry, ScoreHolder,
    ScoreboardError as Error, ServerHost, Sidebar, SidebarLine, TeamCollisionRule, TeamColor,
    TeamNameTagVisibility, Text, WorldEpoch,
};

#[test]
#[ignore = "daily"]
fn commands_and_reloads_preserve_scores_but_not_objective_handles() {
    with_guests(|game| {
        let root = tempfile::tempdir().unwrap();
        game.world_root = root.path().to_owned();
        game.build_registries();
        game.set_allow_commands(true);
        game.options.dedicated = Some(Vec::new());
        let _phase = PhaseOwner::scope(ModPhase::World);
        let guest = game.player(12).unwrap();
        let mob_id = 300001;
        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            mob_id,
            cow,
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        ));
        game.persist.uuids.insert(mob_id, [1, 2, 3, 4]);
        let mob = game.entity(mob_id).unwrap();
        let host: &mut dyn ServerHost = game;
        let points = host.add_objective("points", "dummy").unwrap();
        let animal = ScoreEntry::new(points, ScoreHolder::Entity(mob));
        host.set_score(&animal, 0).unwrap();
        let uuid = horizon_client::save::uuid_text([1, 2, 3, 4]);
        assert_eq!(host.scoreboard_score(&uuid, "points"), Some(0));
        let entry = ScoreEntry::new(points, ScoreHolder::Player(guest));
        let entity = ScoreEntry::new(points, ScoreHolder::Entity(guest.entity()));
        assert_eq!(host.score_value(&entry), Ok(None));
        assert_eq!(host.reset_score(&entry), Ok(false));
        host.set_score(&entity, 0).unwrap();
        assert_eq!(host.score_value(&entry), Ok(Some(0)));
        assert_eq!(host.scoreboard_score("guest12", "points"), Some(0));
        assert_eq!(host.change_score(&entry, -1), Ok(-1));
        host.set_score(&entry, i32::MAX).unwrap();
        assert_eq!(host.change_score(&entity, 1), Ok(i32::MIN));
        assert_eq!(host.reset_score(&entry), Ok(true));
        assert_eq!(host.score_value(&entity), Ok(None));
        points
            .set_display_name(host, Text::literal("Race"))
            .unwrap();
        points
            .set_render_type(host, ObjectiveRenderType::Hearts)
            .unwrap();
        points.set_display_auto_update(host, true).unwrap();
        host.set_score(&entry, 10).unwrap();
        let slot = DisplaySlot::TeamSidebar(TeamColor::Red);
        let other = host.add_objective("other", "dummy").unwrap();
        assert_eq!(host.set_display_objective(slot, Some(other)), Ok(true));
        assert_eq!(host.set_display_objective(slot, Some(points)), Ok(true));
        assert_eq!(host.set_display_objective(slot, Some(points)), Ok(false));
        host.set_display_objective(DisplaySlot::BelowName, Some(points))
            .unwrap();
        host.set_display_objective(DisplaySlot::BelowName, None)
            .unwrap();
        assert!(game.run_command("scoreboard players add guest12 points 3"));
        assert_eq!((game as &dyn ServerHost).score_value(&entity), Ok(Some(13)));
        game.save_scoreboard();
        game.score = Default::default();
        game.load_scoreboard();
        let host: &mut dyn ServerHost = game;
        let loaded = host.objective("points").unwrap();
        assert_eq!(host.display_objective(slot), Some(loaded));
        assert_eq!(host.display_objective(DisplaySlot::BelowName), None);
        let settings = loaded.settings(host).unwrap();
        assert_eq!(settings.display_name.plain(), "Race");
        assert_eq!(settings.render_type, ObjectiveRenderType::Hearts);
        assert!(settings.display_auto_update);
        assert_eq!(host.scoreboard_score("guest12", "points"), Some(13));
        assert_eq!(host.scoreboard_score(&uuid, "points"), Some(0));
        let rows = host.scoreboard_scores(loaded).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r.holder == uuid && r.value == 0));
        assert!(rows.iter().any(|r| r.holder == "guest12" && r.value == 13));
        assert_eq!(host.scoreboard_scores(points), Err(Error::Stale));
        assert_eq!(host.change_score(&entry, 2), Err(Error::Stale));
        let saved = ScoreEntry::new(loaded, ScoreHolder::Player(guest));
        let before = game.score.board.clone();
        assert!(game.run_command("scoreboard objectives remove points"));
        assert!(game.run_command("scoreboard objectives add points dummy"));
        let host: &mut dyn ServerHost = game;
        let fresh = host.objective("points").unwrap();
        assert_ne!(loaded, fresh);
        assert_eq!(host.score_value(&saved), Err(Error::Stale));
        assert_eq!(host.set_score(&saved, 7), Err(Error::Stale));
        assert_eq!(loaded.remove(host), Err(Error::Stale));
        assert_eq!(
            host.set_display_objective(slot, Some(loaded)),
            Err(Error::Stale)
        );
        assert_eq!(host.display_objective(slot), None);
        assert_eq!(host.scoreboard_score("guest12", "points"), None);
        host.set_display_objective(slot, Some(fresh)).unwrap();
        fresh.remove(host).unwrap();
        assert_eq!(host.objective("points"), None);
        assert_eq!(host.display_objective(slot), None);
        // Restoring a snapshot restores its actual identities, never a later occupant.
        game.adopt_shared_scores(Some(&before), None);
        let host: &mut dyn ServerHost = game;
        assert_eq!(host.score_value(&saved), Ok(Some(13)));
        assert_eq!(fresh.settings(host), Err(Error::Stale));
        assert_eq!(host.display_objective(slot), Some(loaded));
        game.native_lifecycle
            .begin_open(mod_api::Authority::IntegratedServer);
        let host: &mut dyn ServerHost = game;
        assert_eq!(loaded.settings(host), Err(Error::Stale));
        assert_eq!(host.score_value(&saved), Err(Error::Stale));
        let current = host.objective("points").unwrap();
        assert_ne!(loaded, current);
        assert_eq!(current.settings(host).unwrap().display_name.plain(), "Race");
    });
}

#[test]
#[ignore = "daily"]
fn invalid_writes_leave_the_board_untouched() {
    with_guests(|game| {
        let _phase = PhaseOwner::scope(ModPhase::World);
        let guest = game.player(12).unwrap().entity();
        let host: &mut dyn ServerHost = game;
        for name in ["", "two words", "x:y", "bad\nname"] {
            assert_eq!(host.add_objective(name, "dummy"), Err(Error::InvalidName));
        }
        assert_eq!(
            host.add_objective(&"a".repeat(32768), "dummy"),
            Err(Error::NotEncodable)
        );
        assert_eq!(
            host.add_objective("x", "not_a_criterion"),
            Err(Error::UnknownCriteria)
        );
        let health = host.add_objective("x", "health").unwrap();
        assert_eq!(host.add_objective("x", "dummy"), Err(Error::NameTaken));
        assert!(health.settings(host).unwrap().read_only);
        let row = ScoreEntry::new(health, ScoreHolder::Name("test".into()));
        assert_eq!(host.set_score(&row, 0), Err(Error::ReadOnly));
        assert_eq!(host.change_score(&row, 1), Err(Error::ReadOnly));
        assert_eq!(host.score_value(&row), Ok(None));
        // A game-owned score still allows the same reset as /scoreboard players reset.
        game.score.board.set("test", "x", 20);
        let host: &mut dyn ServerHost = game;
        assert_eq!(host.reset_score(&row), Ok(true));
        assert_eq!(host.score_value(&row), Ok(None));
        let objective = host.add_objective("safe", "dummy").unwrap();
        let original = game.score.board.clone();
        let host: &mut dyn ServerHost = game;
        let wide = "界".repeat(21846);
        assert_eq!(
            objective.set_display_name(host, Text::literal(&wide)),
            Err(Error::NotEncodable)
        );
        // Every string fits modified UTF-8 individually and the component's heap charge
        // fits vanilla's NBT quota, but together they overflow an uncompressed frame.
        let line = Text::literal("界".repeat(21000));
        let big = (0..34).fold(Text::literal("Title"), |t, _| t.append(line.clone()));
        assert_eq!(
            objective.set_display_name(host, big),
            Err(Error::NotEncodable)
        );
        for name in [wide, "x".repeat(32768)] {
            let row = ScoreEntry::new(objective, ScoreHolder::Name(name));
            assert_eq!(host.set_score(&row, 1), Err(Error::NotEncodable));
        }
        let stale = EntityRef::new(WorldEpoch::new(guest.epoch().get() + 1), guest.id());
        for holder in [ScoreHolder::Name(String::new()), ScoreHolder::Entity(stale)] {
            let row = ScoreEntry::new(objective, holder);
            assert_eq!(host.change_score(&row, 1), Err(Error::UnknownHolder));
        }
        {
            let _setup = PhaseOwner::scope(ModPhase::Setup);
            assert_eq!(host.objective("safe"), None);
            assert_eq!(objective.remove(host), Err(Error::Unavailable));
            assert_eq!(
                host.add_objective("early", "dummy"),
                Err(Error::Unavailable)
            );
        }
        assert_eq!(game.score.board, original);
    });
}

fn receive(game: &mut Game<'_>, packets: Vec<Clientbound>) {
    for packet in packets {
        game.handle_packet(packet).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn team_settings_follow_commands_saves_and_guest_packets() {
    use TeamCollisionRule::{PushOtherTeams, PushOwnTeam};
    use TeamNameTagVisibility::{HideForOtherTeams, HideForOwnTeam};

    let mut packets = Vec::new();
    with_guests(|game| {
        let root = tempfile::tempdir().unwrap();
        game.world_root = root.path().to_owned();
        game.build_registries();
        game.set_allow_commands(true);
        game.options.dedicated = Some(Vec::new());
        let _phase = PhaseOwner::scope(ModPhase::World);
        let guest = game.player(12).unwrap();
        for command in [
            "team add race",
            r#"team modify race prefix {"text":"[A] "}"#,
            "team modify race nametagVisibility hideForOtherTeams",
            "team modify race collisionRule pushOwnTeam",
        ] {
            assert!(game.run_command(command));
        }
        let rx = listen(game);
        game.lan_sync_scoreboard();
        packets.extend(sent(&rx));
        let host: &mut dyn ServerHost = game;
        let team = host.team("race").unwrap();
        assert_eq!(team.clone().prefix(host).unwrap().unwrap().plain(), "[A] ");
        assert_eq!(
            team.clone().name_tag_visibility(host),
            Some(HideForOtherTeams)
        );
        assert_eq!(team.clone().collision_rule(host), Some(PushOwnTeam));
        assert_eq!(
            host.team_join(team.clone(), ScoreHolder::Entity(guest.entity())),
            Ok(true)
        );
        assert_eq!(
            host.team_of(&ScoreHolder::Player(guest)),
            Some(team.clone())
        );
        assert_eq!(
            host.team_set_prefix(team.clone(), Text::literal("[B] ")),
            Ok(true)
        );
        assert_eq!(
            host.team_set_suffix(team.clone(), Text::literal(" +")),
            Ok(true)
        );
        assert_eq!(
            host.team_set_suffix(team.clone(), Text::literal(" +")),
            Ok(false)
        );
        assert!(host.team_set_name_tag_visibility(team.clone(), HideForOwnTeam));
        assert!(host.team_set_collision_rule(team.clone(), PushOtherTeams));
        assert!(!host.team_set_collision_rule(team.clone(), PushOtherTeams));
        assert_eq!(
            host.team_set_suffix(team.clone(), Text::literal("界".repeat(21846))),
            Err(Error::NotEncodable)
        );
        game.lan_sync_scoreboard();
        packets.extend(sent(&rx));
        game.save_scoreboard();
        game.score = Default::default();
        game.load_scoreboard();
        let host: &mut dyn ServerHost = game;
        let team = host.team_of(&ScoreHolder::Player(guest)).unwrap();
        assert_eq!(team.clone().prefix(host).unwrap().unwrap().plain(), "[B] ");
        assert_eq!(team.clone().suffix(host).unwrap().unwrap().plain(), " +");
        assert_eq!(team.clone().name_tag_visibility(host), Some(HideForOwnTeam));
        assert_eq!(team.clone().collision_rule(host), Some(PushOtherTeams));
        assert!(host.team_remove(team.clone()));
        assert_eq!(team.clone().prefix(host).unwrap(), None);
        assert_eq!(
            host.team_set_prefix(team.clone(), Text::literal("old")),
            Err(Error::Stale)
        );
        assert!(!host.team_set_name_tag_visibility(team, HideForOtherTeams));
    });
    with_client_game(|game| {
        use horizon_client::scoreboard as sb;
        let _phase = PhaseOwner::scope(ModPhase::World);
        let _connection = logged_client(game);
        receive(game, packets);
        let team = game.score.board.players_team("guest12").unwrap();
        assert_eq!(sb::comp_text(&team.prefix).plain(), "[B] ");
        assert_eq!(sb::comp_text(&team.suffix).plain(), " +");
        assert_eq!(team.nametag_visibility, sb::Visibility::HideForOwnTeam);
        assert_eq!(team.collision_rule, sb::CollisionRule::PushOtherTeams);
    });
}

#[test]
#[ignore = "daily"]
fn client_snapshots_follow_only_the_received_board() {
    let mut batches = Vec::new();
    with_guests(|game| {
        let _phase = PhaseOwner::scope(ModPhase::World);
        let rx = listen(game);
        let viewer = game.player(13).unwrap();
        let host: &mut dyn ServerHost = game;
        host.add_objective("private", "dummy").unwrap();
        let o = host.add_objective("rank", "dummy").unwrap();
        let row = ScoreEntry::new(o, ScoreHolder::Name("#hidden".into()));
        host.set_score(&row, 0).unwrap();
        host.set_display_objective(DisplaySlot::Sidebar, Some(o))
            .unwrap();
        host.set_display_objective(DisplaySlot::List, Some(o))
            .unwrap();
        game.lan_sync_scoreboard();
        batches.push(sent(&rx));
        let overlay = Sidebar::new(
            Text::literal("Temporary"),
            vec![SidebarLine::new(Text::literal("line"), None)],
        );
        assert_eq!(viewer.set_sidebar(game, Some(overlay)), Ok(true));
        batches.push(sent(&rx));
        // Unlike a synthetic sidebar, this is a real objective's row sent to this viewer.
        viewer
            .set_score_text(
                game,
                DisplaySlot::List,
                "#hidden",
                6,
                Some(Text::literal("Six")),
            )
            .unwrap();
        batches.push(sent(&rx));
        assert_eq!(
            (game as &dyn ServerHost).scoreboard_score("#hidden", "rank"),
            Some(0)
        );
        o.set_display_name(game, Text::literal("Current")).unwrap();
        (game as &mut dyn ServerHost).change_score(&row, 9).unwrap();
        game.lan_sync_scoreboard();
        batches.push(sent(&rx));
        (game as &mut dyn ServerHost).reset_score(&row).unwrap();
        game.lan_sync_scoreboard();
        batches.push(sent(&rx));
        o.remove(game).unwrap();
        game.lan_sync_scoreboard();
        batches.push(sent(&rx));
    });
    with_client_game(|game| {
        let _phase = PhaseOwner::scope(ModPhase::World);
        assert_eq!((game as &dyn ClientHost).client_scoreboard(), None);
        let _connection = logged_client(game);
        let snapshot = |g: &Game<'_>| (g as &dyn ClientHost).client_scoreboard().unwrap();
        assert!(snapshot(game).objectives.is_empty());
        let mut batches = batches.into_iter();
        receive(game, batches.next().unwrap());
        let first = snapshot(game);
        assert!(first.objective("private").is_none());
        let rank = first.display_objective(DisplaySlot::List).unwrap();
        assert_eq!(rank.name, "rank");
        assert_eq!(rank.score("#hidden").unwrap().value, 0);
        assert_eq!(rank.score("absent"), None);
        receive(game, batches.next().unwrap());
        assert_eq!(
            game.sidebar_objective().unwrap().display_text().plain(),
            "Temporary"
        );
        assert_eq!(
            snapshot(game),
            first,
            "personal sidebar is not scoreboard data"
        );
        receive(game, batches.next().unwrap());
        let personal = snapshot(game);
        let list = personal.display_objective(DisplaySlot::List).unwrap();
        assert_eq!(list.score("#hidden").unwrap().value, 6);
        receive(game, batches.next().unwrap());
        let now = snapshot(game);
        let updated = now.display_objective(DisplaySlot::Sidebar).unwrap();
        assert_eq!(updated.display_name.plain(), "Current");
        assert_eq!(updated.score("#hidden").unwrap().value, 9);
        assert_eq!(rank.score("#hidden").unwrap().value, 0, "snapshot is owned");
        assert_eq!(
            (game as &mut dyn ServerHost).add_objective("local", "dummy"),
            Err(Error::Unavailable)
        );
        receive(game, batches.next().unwrap());
        assert_eq!(
            snapshot(game).objective("rank").unwrap().score("#hidden"),
            None
        );
        receive(game, batches.next().unwrap());
        assert!(snapshot(game).objectives.is_empty());
    });
}

#[test]
fn team_sidebar_scores_reach_native_and_compiled_guests() {
    use horizon_client::scoreboard as sb;

    // Read a team-specific slot directly, even without that team or a visible HUD.
    let mut state = super::scoreboard::ScoreState::default();
    state.board.add_objective(
        "probe",
        "dummy",
        sb::literal("Race"),
        sb::RenderType::Hearts,
        false,
        None,
    );
    state.receive_display_objective("sidebar.team.dark_blue".into(), "probe".into());
    state.board.set("guest12", "probe", 23);
    let native = state.client_snapshot();
    let slot = DisplaySlot::TeamSidebar(TeamColor::DarkBlue);
    let objective = native.display_objective(slot).unwrap();
    assert_eq!(native.display_objective(DisplaySlot::Sidebar), None);
    let expected = objective.score("guest12").unwrap().value;
    assert_eq!(expected, 23);

    // With the separately built fixture, exercise the same read across both guest boundaries.
    if std::env::var_os("HORIZON_WASM_FIXTURE").is_none() {
        return;
    }
    if run_fresh_cases(
        "game::native_objectives_tests::team_sidebar_scores_reach_native_and_compiled_guests",
        "HORIZON_OBJECTIVES_CHILD",
        &["guest"],
    ) {
        return;
    }
    horizon_guest_stack::run_on_guest_stack(move || {
        use horizon_mod_package::manifest::Package;
        use mod_api::{PackageInfo, PackageKind, Side};
        let path = std::path::PathBuf::from(std::env::var_os("HORIZON_WASM_FIXTURE").unwrap());
        let manifest = Package::read(&path).unwrap().manifest;
        let info = |id: &str, version: &str, kind| {
            PackageInfo::new(
                id.into(),
                version.into(),
                kind,
                Side::Both,
                vec![id.into()],
                vec![],
            )
        };
        let code = info(&manifest.id, &manifest.version, PackageKind::Code);
        let probe = info("scoreboard_probe", "1.0.0", PackageKind::Content);
        let loaded = horizon_mod_wasm::load(
            &std::fs::read(std::env::var_os("HORIZON_WASM_STD").unwrap()).unwrap(),
            vec![horizon_mod_wasm::WasmPackage {
                manifest,
                module: Package::read_wasm(&path).unwrap(),
            }],
        );
        assert!(loaded.refused.is_empty(), "{:?}", loaded.refused);
        loaded.initialize(&[code.clone(), probe.clone()]).unwrap();
        super::api_values::install_test_platform();
        mod_platform::__private::install_packages(&[code], &[probe]);
        mod_platform::testing::with_mods(loaded.into_mods().into(), || {
            let mut packets = vec![];
            with_guests(|game| {
                let _phase = PhaseOwner::scope(ModPhase::World);
                let rx = listen(game);
                game.native_server_started(false);
                assert_eq!(game.scoreboard_score("guest12", "probe"), Some(23));
                game.lan_sync_scoreboard();
                packets = sent(&rx);
            });
            with_client_game(|game| {
                let _phase = PhaseOwner::scope(ModPhase::World);
                let _connection = logged_client(game);
                receive(game, packets);
                let mut result = -3.0;
                game.native_tick_target_millis(&mut result);
                assert_eq!(
                    result, expected as f32,
                    "client guest decoded the server guest's score"
                );
            });
        });
    });
}
