use super::native_entity_refs::tests::{run_fresh_cases, with_client_game};
use crate::game::event_loop::NoEventLoop;
use std::sync::mpsc::channel;

const NAME: &str =
    "game::datapack_failure_tests::a_world_with_a_broken_pack_opens_in_safe_mode_and_recovers";
const AT: [i32; 3] = [2, 100, 2];

/// Hears the screens and lets each one open, which is enough for the title to hold a new
/// one back until the game has asked (`Title::gated`).
struct Listener;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Listener {
    fn screen_opening(
        &self,
        _: &dyn mod_api::ClientHost,
        _: &mut mod_api::ScreenOpeningEvent<'_>,
    ) -> Option<mod_api::ScreenOpening> {
        None
    }
}

fn with_listened_game(test: impl FnOnce(&mut super::Game<'_>)) {
    let mods = vec![mod_api::ModEntry::new("listener", Box::new(Listener))];
    mod_platform::testing::with_mods(mods.into(), || with_client_game(test));
}

/// Runs `read` on the server thread.
fn on_server<T: Send + 'static>(
    game: &super::Game<'_>,
    read: impl FnOnce(&mut super::Game<'_>) -> T + Send + 'static,
) -> T {
    let (tx, rx) = channel();
    let server = game.integrated.as_ref().expect("an integrated server");
    assert!(server.post(move |game| tx.send(read(game)).unwrap()));
    rx.recv_timeout(std::time::Duration::from_secs(120))
        .unwrap()
}

fn close(game: &mut super::Game<'_>) {
    game.remote = None;
    game.integrated.take().unwrap().stop().unwrap();
}

/// What the loaded world holds where the block was put, and whether the pack is on.
fn state(game: &super::Game<'_>) -> (String, bool) {
    on_server(game, |game| {
        let id = game.world.block(AT[0], AT[1], AT[2]);
        let block = game.pack.assets.registry.state(id).unwrap().name.clone();
        let on = game.fns.enabled().iter().any(|id| id == "file/faulty");
        (block.to_string(), on)
    })
}

/// `WorldOpenFlows.openWorldLoadLevelStem`: a pack that fails the load leads to the datapack
/// failure screen, whose safe mode loses nothing; the repaired pack loads again.
#[test]
#[ignore = "daily"]
fn a_world_with_a_broken_pack_opens_in_safe_mode_and_recovers() {
    if run_fresh_cases(
        NAME,
        "HORIZON_DATAPACK_FAILURE_CHILD",
        &["open", "locked", "late", "missing"],
    ) {
        return;
    }
    with_listened_game(|game| {
        game.settings.render_distance = 2;
        game.settings.simulation_distance = 2;
        let options = horizon_client::title::WorldOptions {
            world_type: horizon_client::save::WorldPreset::Flat,
            ..Default::default()
        };
        game.open_integrated("broken", Some("Broken"), Some(1), true, Some(&options))
            .unwrap();
        on_server(game, |game| {
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:diamond_block");
            game.world.set(AT[0], AT[1], AT[2], state.unwrap()).unwrap();
        });
        close(game);

        let pack = std::path::Path::new("saves/broken/datapacks/faulty");
        let predicates = pack.join("data/fixture/predicate");
        std::fs::create_dir_all(&predicates).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(predicates.join("broken.json"), r#"{"type":"inverted"}"#).unwrap();

        game.title = Some(game.new_title("saves".into()));
        let world = std::path::Path::new("saves/broken");
        let case = std::env::var("HORIZON_DATAPACK_FAILURE_CHILD").unwrap();
        if case == "locked" {
            // An enabled pack alone must not turn a lock refusal into a pack failure.
            let _other = horizon_client::save::SessionLock::acquire(world).unwrap();
            game.open_existing_world("broken").unwrap();
            assert!(game.integrated.is_none());
            let title = game.title.as_mut().unwrap();
            let horizon_client::title::Mode::Error { message, .. } = &title.mode else {
                panic!("the title does not show the refusal");
            };
            assert!(message.contains("already open"), "{message}");
            // A control client hears the refusal instead of `ok`, also while a mod that
            // hears the screens keeps the title from showing it at once.
            for gated in [false, true] {
                let title = game.title.as_mut().unwrap();
                title.mode = horizon_client::title::Mode::Main;
                assert_eq!(title.gated, gated);
                let (reply, _) = channel();
                let heard = game.control_command("open broken", &reply, &NoEventLoop);
                let heard = heard.expect_err("the refusal").to_string();
                assert!(heard.contains("already open"), "{heard}");
                assert!(matches!(
                    game.title.as_ref().unwrap().mode,
                    horizon_client::title::Mode::Error { .. }
                ));
            }
            game.title = Some(game.new_title("saves".into()));
        }
        game.open_existing_world("broken").unwrap();
        assert!(game.integrated.is_none());
        let title = game.title.as_mut().unwrap();
        assert!(
            matches!(
                &title.mode,
                horizon_client::title::Mode::DatapackFailure { folder, safe_failed: false }
                    if folder == "broken"
            ),
            "the failure screen"
        );
        let answer = title.answer_datapack_failure("broken".into(), true);
        assert!(matches!(answer, horizon_client::title::Action::Play { .. }));
        if case == "missing" {
            // A rejected retry must not turn the next ordinary Play into Safe Mode.
            std::fs::rename(world, "saves/away").unwrap();
            game.open_existing_world("broken").unwrap();
            assert!(matches!(
                &game.title.as_ref().unwrap().mode,
                horizon_client::title::Mode::DatapackFailure { folder, safe_failed: true }
                    if folder == "broken"
            ));
            std::fs::rename("saves/away", world).unwrap();
            std::fs::write(
                predicates.join("broken.json"),
                r#"{"type":"killed_by_player"}"#,
            )
            .unwrap();
            game.open_existing_world("broken").unwrap();
            assert_eq!(state(game), ("minecraft:diamond_block".into(), true));
            close(game);
            return;
        }
        let file = world.join("datapacks.json");
        let original = b"{ \"enabled\": [\"file/faulty\"], \"disabled\": [] }\n";
        std::fs::write(&file, original).unwrap();
        if case != "open" {
            let _other = (case == "locked").then(|| {
                // A provisional write followed by rollback also changes the timestamp.
                std::fs::File::options()
                    .write(true)
                    .open(&file)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH)
                    .unwrap();
                horizon_client::save::SessionLock::acquire(world).unwrap()
            });
            game.open_existing_world("broken").unwrap();
            assert!(game.integrated.is_none());
            assert!(matches!(
                game.title.as_ref().unwrap().mode,
                horizon_client::title::Mode::DatapackFailure {
                    safe_failed: true,
                    ..
                }
            ));
            if case == "locked" {
                assert_eq!(
                    file.metadata().unwrap().modified().unwrap(),
                    std::time::UNIX_EPOCH
                );
            }
            assert_eq!(std::fs::read(file).unwrap(), original);
            return;
        }
        game.open_existing_world("broken").unwrap();
        assert_eq!(state(game), ("minecraft:diamond_block".into(), false));
        close(game);
        assert!(!world.read_dir().unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("datapacks.json.restore-")
        }));

        std::fs::write(
            predicates.join("broken.json"),
            r#"{"type":"inverted","term":{"type":"killed_by_player"}}"#,
        )
        .unwrap();
        game.title = Some(game.new_title("saves".into()));
        game.open_existing_world("broken").unwrap();
        assert_eq!(state(game), ("minecraft:diamond_block".into(), true));
        close(game);
    });
}

/// `CreateWorldScreen.createWorldAndCleanup`: packs that can't be copied stop the new world, tell
/// it and lead back; vanilla's folder walk also stops at one it can't read as a pack.
#[test]
#[ignore = "daily"]
fn a_new_world_whose_packs_cannot_be_copied_is_not_created() {
    const NAME: &str =
        "game::datapack_failure_tests::a_new_world_whose_packs_cannot_be_copied_is_not_created";
    if run_fresh_cases(NAME, "HORIZON_PACK_COPY_CHILD", &["blocked"]) {
        return;
    }
    with_client_game(|game| {
        let saves = std::path::Path::new("saves");
        let packs = std::path::Path::new("mcworld-fixture");
        std::fs::create_dir_all(packs.join("pack")).unwrap();
        std::fs::create_dir_all(saves.join("New World")).unwrap();
        // A file where the packs go: nothing can be copied under it.
        std::fs::write(saves.join("New World/datapacks"), "").unwrap();
        let mut title = game.new_title(saves.into());
        title.open_new_world();
        title.finish_preparing();
        game.title = Some(title);
        let options = horizon_client::title::WorldOptions {
            pack_dir: Some(packs.into()),
            ..Default::default()
        };
        game.open_world(
            "New World",
            Some("New World"),
            Some(1),
            true,
            Some(&options),
        )
        .unwrap();

        assert!(game.integrated.is_none());
        assert!(!saves.join("New World/level.dat").exists());
        assert!(!packs.exists(), "the temporary folder stays");
        let title = game.title.as_mut().unwrap();
        assert!(matches!(title.mode, horizon_client::title::Mode::Main));
        let toast = title.take_pending_toast().unwrap();
        assert_eq!(
            (toast.title.plain(), toast.message.unwrap().plain()),
            ("Failed to copy packs".into(), "New World".into())
        );
    });
}
