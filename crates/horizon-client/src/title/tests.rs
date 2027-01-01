use super::*;
use crate::gamerules::{GameRules, Rule, RuleRegistry, Value};
use horizon_core::nbt::Tag;
use std::{
    fs,
    sync::atomic::{AtomicUsize, Ordering},
};
use winit::keyboard::KeyCode;

fn atlas() -> HudAtlas {
    HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ))
    .unwrap()
}

pub(super) struct Fixture {
    root: PathBuf,
    pub(super) title: Title,
}
impl Fixture {
    pub(super) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "horizon-world-menu-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("saves")).unwrap();
        Self {
            title: Title::new(root.join("saves"), &root, ""),
            root,
        }
    }
    pub(super) fn world(&self, folder: &str, name: &str) {
        let settings = crate::save::new_world_gen_settings(123456, Default::default(), None, None);
        crate::save::write_dat(
            &self.title.saves.join(folder).join("level.dat"),
            Tag::compound([
                (
                    "Data",
                    Tag::compound([
                        ("LevelName", Tag::String(name.into())),
                        ("version", Tag::Int(19133)),
                        ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
                        ("GameType", Tag::Int(1)),
                        ("allowCommands", Tag::Byte(1)),
                        ("WorldGenSettings", settings),
                        (
                            "Version",
                            Tag::compound([("Name", Tag::String("26.3".into()))]),
                        ),
                        ("UnmodeledData", Tag::Long(987654321)),
                    ]),
                ),
                ("OtherRootData", Tag::String("preserve me".into())),
            ]),
        )
        .unwrap();
    }
    pub(super) fn click(&mut self, label: &str) -> Action {
        self.click_with_sound(label).0
    }
    fn click_with_sound(&mut self, label: &str) -> (Action, bool) {
        let button = self
            .title
            .buttons(480.0, 262.0)
            .into_iter()
            .find(|b| b.label == label)
            .unwrap();
        self.title
            .click(button.x + button.w / 2.0, button.y + 10.0, (480.0, 262.0))
    }
    fn select(&mut self) {
        self.title.enter_singleplayer();
        self.title.click(240.0, 60.0, (480.0, 262.0));
    }
    /// Create New World, past the preparing read: the screen the pack
    /// screens hand their selection to.
    fn enter_create_world_for_packs(&mut self) {
        // A world, so Singleplayer opens the list and its Create New World
        // goes through preparing (an empty list opens Create directly).
        self.world("World", "World");
        self.title.enter_singleplayer();
        // The Select screen's Create button reads the worldgen data first
        // (`openCreateWorldScreen` behind `createWorld.preparing`).
        assert_eq!(self.click_with_sound("Create New World").0, Action::None);
        assert!(
            self.title.preparing(),
            "Create New World goes through preparing"
        );
        self.title.finish_preparing();
        assert!(matches!(self.title.creation_packs(), Some((_, _))));
    }
}
include!("preset_tests.rs");

/// Join a Friend needs a resolver; these tests stand one in (`net::JOINS_FRIENDS_IN_TEST`).
fn with_resolver() -> Fixture {
    crate::net::JOINS_FRIENDS_IN_TEST.set(true);
    Fixture::new()
}

#[test]
fn without_a_resolver_the_friends_icon_is_inactive_and_opens_nothing() {
    crate::net::JOINS_FRIENDS_IN_TEST.set(false);
    let mut f = Fixture::new();
    let icons: Vec<_> = f
        .title
        .buttons(480.0, 262.0)
        .into_iter()
        .filter(|b| b.icon.is_some())
        .map(|b| (b.label, b.enabled, b.x))
        .collect();
    // Same place and look as with one, only greyed; Language and Accessibility stay active.
    let friends = icons.iter().find(|(label, ..)| label == "Friends").unwrap();
    assert!(!friends.1);
    assert!(
        icons
            .iter()
            .filter(|(label, ..)| label != "Friends")
            .all(|(_, on, _)| *on)
    );
    assert_eq!(f.click("Friends"), Action::None);
    assert!(matches!(f.title.mode, Mode::Main));
    crate::net::JOINS_FRIENDS_IN_TEST.set(true);
    let with: Vec<_> = f
        .title
        .buttons(480.0, 262.0)
        .into_iter()
        .filter(|b| b.icon.is_some())
        .map(|b| (b.label, b.x))
        .collect();
    assert_eq!(
        with,
        icons
            .into_iter()
            .map(|(l, _, x)| (l, x))
            .collect::<Vec<_>>()
    );
    crate::net::JOINS_FRIENDS_IN_TEST.set(false);
}

mod multiplayer_parent_navigation {
    use super::*;
    use crate::multiplayer::{Outcome, Screen};

    #[test]
    fn friend_cancel_returns_to_title() {
        let mut f = with_resolver();
        f.click("Friends");
        assert!(matches!(
            f.title.mode,
            Mode::Multiplayer(Screen::Friend { .. })
        ));
        assert_eq!(f.click("Cancel"), Action::None);
        assert!(matches!(f.title.mode, Mode::Main));
    }

    #[test]
    fn friend_escape_returns_to_title() {
        let mut f = with_resolver();
        f.click("Friends");
        assert!(matches!(
            f.title.mode,
            Mode::Multiplayer(Screen::Friend { .. })
        ));
        f.title.escape();
        assert!(matches!(f.title.mode, Mode::Main));
    }

    #[test]
    fn friend_from_server_list_cancel_and_escape_return_to_list() {
        for escape in [false, true] {
            let mut f = Fixture::new();
            f.click("Multiplayer");
            f.click("Proceed");
            // The legacy entry has a click handler but no visible button.
            assert!(matches!(
                f.title
                    .multiplayer_click(Some(47), 0.0, 0.0, (480.0, 262.0)),
                Outcome::None
            ));
            assert!(matches!(
                f.title.mode,
                Mode::Multiplayer(Screen::Friend { .. })
            ));
            if escape {
                f.title.escape();
            } else {
                assert_eq!(f.click("Cancel"), Action::None);
            }
            assert!(matches!(
                f.title.mode,
                Mode::Multiplayer(Screen::List { .. })
            ));
        }
    }

    #[test]
    fn direct_and_add_edit_cancel_and_escape_return_to_list() {
        for screen in [
            Screen::Direct {
                address: String::new(),
            },
            Screen::Edit {
                index: None,
                name: String::new(),
                address: String::new(),
                focus: 0,
                packs: None,
                save_error: false,
            },
            Screen::Edit {
                index: Some(0),
                name: String::new(),
                address: String::new(),
                focus: 0,
                packs: None,
                save_error: false,
            },
        ] {
            for escape in [false, true] {
                let mut f = Fixture::new();
                f.title.mode = Mode::Multiplayer(screen.clone());
                if escape {
                    f.title.escape();
                } else {
                    assert_eq!(f.click("Cancel"), Action::None);
                }
                assert!(matches!(
                    f.title.mode,
                    Mode::Multiplayer(Screen::List { .. })
                ));
            }
        }
    }
}

#[test]
fn direct_connection_remembers_the_address_on_cancel_escape_and_join() {
    let mut f = Fixture::new();
    f.title.last_server = "localhost:25566".into();
    f.click("Multiplayer");
    // SafetyScreen comes first while its box was never ticked.
    assert!(matches!(f.title.mode, Mode::MultiplayerWarning { .. }));
    f.click("Proceed");
    f.click("Direct Connection");
    assert_eq!(f.title.focused_field().unwrap().1, "localhost:25566");

    *f.title.focused_field().unwrap().1 = "example.org:25567".into();
    f.click("Cancel");
    f.click("Direct Connection");
    assert_eq!(f.title.focused_field().unwrap().1, "example.org:25567");

    *f.title.focused_field().unwrap().1 = "[::1]:25568".into();
    f.title.escape();
    f.title.escape();
    f.click("Multiplayer");
    f.click("Proceed");
    f.click("Direct Connection");
    assert_eq!(f.title.focused_field().unwrap().1, "[::1]:25568");

    *f.title.focused_field().unwrap().1 = "localhost:25569".into();
    assert_eq!(
        f.click("Join Server"),
        Action::Connect {
            address: "localhost:25569".into(),
            lan: false,
            realm: false,
            server_name: None,
        }
    );
    assert_eq!(f.title.last_server, "localhost:25569");

    f.title.focused_field().unwrap().1.clear();
    f.title.escape();
    f.click("Direct Connection");
    assert!(f.title.focused_field().unwrap().1.is_empty());
}

#[test]
fn redirected_direct_connection_keeps_the_remembered_address_on_escape() {
    let mut f = Fixture::new();
    f.title.last_server = "localhost:25566".into();
    assert!(f.title.open_by_id("direct_connect"));
    assert_eq!(f.title.focused_field().unwrap().1, "localhost:25566");
    f.title.escape();
    assert_eq!(f.title.last_server, "localhost:25566");
}

#[test]
fn open_by_id_world_create_resets_create_recreated() {
    let mut f = Fixture::new();
    f.title.create_recreated = true;
    assert!(f.title.open_by_id("world_create"));
    assert!(!f.title.create_recreated);
    assert!(f.title.create_return_to_main);
}

/// While the game gates the title (a mod listens to the screen hooks), the
/// multiplayer list's own steps are asked for, not applied: the game fires
/// `screen_opening` first, then applies them (`take_requested`).
#[test]
fn a_gated_title_asks_for_the_multiplayer_lists_steps() {
    use crate::multiplayer::Screen;
    let mut f = Fixture::new();
    f.title.last_server = "localhost:25566".into();
    f.click("Multiplayer");
    f.click("Proceed");
    f.title.gated = true;
    f.click("Direct Connection");
    assert!(matches!(
        f.title.mode,
        Mode::Multiplayer(Screen::List { .. })
    ));
    let (next, _) = f
        .title
        .take_requested()
        .expect("Direct Connection is asked for");
    assert!(matches!(
        &next,
        Mode::Multiplayer(Screen::Direct { address }) if address == "localhost:25566"
    ));
    f.title.mode = next;
    f.title.escape();
    assert!(matches!(
        f.title.mode,
        Mode::Multiplayer(Screen::Direct { .. })
    ));
    assert!(matches!(
        f.title.take_requested(),
        Some((Mode::Multiplayer(Screen::List { .. }), _))
    ));
}

/// A gated title asks for the Realms screen a Realm's disconnect screen goes back to, as for
/// the multiplayer list's other steps: the disconnect screen stays until the game applies it.
#[test]
fn a_gated_title_asks_for_realms_after_a_realm_disconnect() {
    let mut f = Fixture::new();
    f.title.mode = Mode::Multiplayer(crate::multiplayer::Screen::Disconnected {
        title: crate::multiplayer::DisconnectTitle::Lost,
        reason: Text::empty(),
        retry: None,
        lines: std::cell::Cell::new(1),
        back: crate::multiplayer::DisconnectBack::Realms,
        report: None,
        bug_report: None,
    });
    f.title.gated = true;
    f.title.escape();
    assert!(matches!(
        f.title.mode,
        Mode::Multiplayer(crate::multiplayer::Screen::Disconnected { .. })
    ));
    assert!(matches!(
        f.title.take_requested(),
        Some((Mode::Realms(_), _))
    ));
}

#[test]
#[ignore = "daily"]
fn f5_reloads_the_server_list() {
    let mut f = Fixture::new();
    f.click("Multiplayer");
    f.click("Proceed");
    let file = crate::multiplayer::servers_file(&f.title.saves);
    horizon_protocol::servers::save(
        &file,
        &[horizon_protocol::servers::ServerEntry::new(
            "Local",
            "127.0.0.1:1",
        )],
    )
    .unwrap();
    let listed = |f: &Fixture| match &f.title.mode {
        Mode::Multiplayer(crate::multiplayer::Screen::List { servers, .. }) => servers.len(),
        _ => usize::MAX,
    };
    assert_eq!(listed(&f), 0);
    f.title.refresh_servers();
    assert_eq!(listed(&f), 1);
    // Only the list refreshes.
    f.title.mode = Mode::Main;
    f.title.refresh_servers();
    assert!(matches!(f.title.mode, Mode::Main));
}

#[test]
fn empty_singleplayer_opens_creation_and_cancel_returns_to_title() {
    let mut f = Fixture::new();
    f.click("Singleplayer");
    assert!(matches!(f.title.mode, Mode::Create { .. }));
    f.click("Cancel");
    assert!(matches!(f.title.mode, Mode::Main));
    f.click("Singleplayer");
    f.title.escape();
    assert!(matches!(f.title.mode, Mode::Main));
    // Filtering an existing list down to zero results must not create a world.
    f.world("One", "One");
    f.title.enter_singleplayer();
    f.title.type_text("no match");
    assert!(matches!(f.title.mode, Mode::Select { .. }));
}

#[test]
fn selector_controls_require_selection_and_search_uses_filtered_indices() {
    let mut f = Fixture::new();
    f.world("A", "Alpha");
    f.world("B", "Beta");
    f.title.enter_singleplayer();
    let Mode::Select { worlds, .. } = &mut f.title.mode else {
        panic!("existing worlds should open the selector");
    };
    // Beta must have a different index in the full list and filtered list.
    // Filesystem timestamp precision must not decide which world comes first.
    worlds.sort_by(|a, b| a.folder.cmp(&b.folder));
    for label in ["Play Selected World", "Edit", "Delete", "Re-Create"] {
        assert!(
            !f.title
                .buttons(480.0, 262.0)
                .iter()
                .find(|b| b.label == label)
                .unwrap()
                .enabled
        );
        assert_eq!(f.click(label), Action::None);
    }
    // Clicking the disabled footer controls leaves the search box unfocused.
    f.title.click(240.0, 31.0, (480.0, 262.0));
    f.title.type_text("bEtA");
    assert_eq!(f.title.search, "bEtA");
    f.title.click(240.0, 60.0, (480.0, 262.0));
    f.click("Edit");
    assert!(matches!(&f.title.mode, Mode::Edit { world, .. } if world.folder == "B"));
    f.title.escape();
    assert!(
        matches!(&f.title.mode, Mode::Select { worlds, selected: Some(i) } if worlds[*i].folder == "B")
    );
    f.title.search_focused = true;
    f.title.backspace();
    assert!(matches!(f.title.mode, Mode::Select { selected: None, .. }));
}

#[test]
fn edit_layout_disables_missing_icon_and_opens_the_optimize_question() {
    let mut f = Fixture::new();
    f.world("World", "New World");
    f.select();
    f.click("Edit");
    let buttons = f.title.buttons(480.0, 262.0);
    let reset = buttons.iter().find(|b| b.label == "Reset Icon").unwrap();
    assert_eq!(
        (reset.x, reset.y, reset.w, reset.enabled),
        (140.0, 78.0, 200.0, false)
    );
    // A 1920x1046 client area has a fractional height at GUI scale 4;
    // vanilla rounds up to 262 GUI pixels before positioning the layout.
    assert_eq!(f.title.buttons(480.0, 261.5)[0].y, 78.0);
    assert!(
        buttons
            .iter()
            .find(|b| b.label == "Optimize World")
            .unwrap()
            .enabled
    );
    f.click("Optimize World");
    assert!(matches!(f.title.mode, Mode::OptimizeConfirm { .. }));
    f.title.escape();
    assert!(matches!(f.title.mode, Mode::Edit { .. }));
    fs::write(f.title.saves.join("World/icon.png"), b"icon").unwrap();
    assert!(
        f.title
            .buttons(480.0, 262.0)
            .iter()
            .find(|b| b.label == "Reset Icon")
            .unwrap()
            .enabled
    );
    f.click("Reset Icon");
    assert!(!f.title.saves.join("World/icon.png").exists());
    assert!(
        !f.title
            .buttons(480.0, 262.0)
            .iter()
            .find(|b| b.label == "Reset Icon")
            .unwrap()
            .enabled
    );
    f.title.click(240.0, 60.0, (480.0, 262.0));
    for _ in 0..32 {
        f.title.backspace();
    }
    assert!(
        !f.title
            .buttons(480.0, 262.0)
            .iter()
            .find(|b| b.label == "Save")
            .unwrap()
            .enabled
    );
}

#[test]
fn rename_preserves_unknown_metadata_and_cancel_discards_edits() {
    let mut f = Fixture::new();
    f.world("World", "Original");
    let path = f.title.saves.join("World/level.dat");
    let original = crate::save::read_dat(&path).unwrap();
    f.select();
    f.click("Edit");
    f.title.type_text(" discarded");
    f.click("Cancel");
    assert_eq!(crate::save::read_dat(&path).unwrap(), original);
    f.click("Edit");
    for _ in 0..32 {
        f.title.backspace();
    }
    f.title.type_text("  Renamed 世界  ");
    f.click("Save");
    let mut expected = original;
    let Some(Tag::Compound(data)) = expected.get_mut("Data") else {
        panic!()
    };
    data.insert("LevelName".into(), Tag::String("Renamed 世界".into()));
    assert_eq!(crate::save::read_dat(&path).unwrap(), expected);
    assert!(path.with_file_name("level.dat_old").is_file());
    assert!(
        matches!(&f.title.mode, Mode::Select { worlds, selected: Some(i) } if worlds[*i].name == "Renamed 世界")
    );
    f.click("Edit");
    f.title.type_text(" via Enter");
    f.title.confirm_edit();
    assert_eq!(
        Level::read(&f.title.saves.join("World")).unwrap().name,
        "Renamed 世界 via Enter"
    );
}

#[test]
fn delete_requires_confirmation_and_both_cancel_paths_preserve_world() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    f.click("Delete");
    assert!(matches!(f.title.mode, Mode::Delete { .. }));
    assert!(f.title.saves.join("World/level.dat").is_file());
    f.click("Cancel");
    f.click("Delete");
    f.title.escape();
    assert!(f.title.saves.join("World/level.dat").is_file());
    f.click("Delete");
    let delete = f
        .title
        .buttons(480.0, 262.0)
        .into_iter()
        .find(|b| b.label == "Delete")
        .unwrap();
    assert_eq!((delete.x, delete.y, delete.w), (88.0, 146.0, 150.0));
    f.click("Delete");
    assert!(!f.title.saves.join("World").exists());
    // The last world gone, vanilla opens a fresh Create New World, not an empty list.
    assert!(matches!(&f.title.mode, Mode::Create { name, .. } if name == "New World"));
    f.click("Cancel");
    assert!(matches!(f.title.mode, Mode::Main));
    f.click("Singleplayer");
    assert!(matches!(f.title.mode, Mode::Create { .. }));
}

#[test]
fn a_world_that_cannot_be_deleted_shows_the_toast_over_the_list() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    f.click("Delete");
    let open = crate::save::SessionLock::acquire(&f.title.saves.join("World")).unwrap();
    f.click("Delete");
    drop(open);
    assert!(
        matches!(&f.title.pending_toast, Some(WorldToast::DeleteFailure(folder)) if folder == "World")
    );
    assert!(matches!(&f.title.mode, Mode::Select { worlds, .. } if worlds.len() == 1));
    assert!(f.title.saves.join("World/level.dat").is_file());
}

#[test]
fn deleting_one_of_two_worlds_keeps_the_list() {
    let mut f = Fixture::new();
    f.world("One", "One");
    f.world("Two", "Two");
    f.select();
    f.click("Delete");
    f.click("Delete");
    assert!(matches!(&f.title.mode, Mode::Select { worlds, .. } if worlds.len() == 1));
}

#[test]
fn a_list_emptied_elsewhere_opens_create_world() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.title.enter_singleplayer();
    world_management::delete(&f.title.saves, "World").unwrap();
    f.title.worlds_changed();
    assert!(matches!(f.title.mode, Mode::Create { .. }));
    f.title.escape();
    assert!(matches!(f.title.mode, Mode::Main));
}

#[test]
fn backup_zip_preserves_nested_files_excludes_lock_and_keeps_duplicate_backups() {
    let f = Fixture::new();
    f.world("World", "World");
    let world = f.title.saves.join("World");
    fs::create_dir_all(world.join("dimensions/minecraft/overworld/region")).unwrap();
    fs::write(world.join("session.lock"), b"locked").unwrap();
    fs::write(
        world.join("dimensions/minecraft/overworld/region/r.0.0.mca"),
        b"chunk bytes",
    )
    .unwrap();
    for _ in 0..2 {
        assert!(world_management::backup(&f.title.saves, "World").unwrap().1 > 0);
    }
    let archives: Vec<_> = fs::read_dir(f.root.join("backups"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(archives.len(), 2);
    for archive in archives {
        let mut zip = zip::ZipArchive::new(fs::File::open(archive).unwrap()).unwrap();
        assert!(zip.by_name("World/session.lock").is_err());
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut zip.by_name("World/level.dat").unwrap(), &mut bytes)
            .unwrap();
        assert_eq!(bytes, fs::read(world.join("level.dat")).unwrap());
        bytes.clear();
        std::io::Read::read_to_end(
            &mut zip
                .by_name("World/dimensions/minecraft/overworld/region/r.0.0.mca")
                .unwrap(),
            &mut bytes,
        )
        .unwrap();
        assert_eq!(bytes, b"chunk bytes");
    }
}

#[test]
fn backup_screen_blocks_navigation_and_returns_to_the_selected_world() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    f.click("Edit");
    f.title.type_text(" unsaved");
    f.click("Make Backup");
    assert!(matches!(f.title.mode, Mode::Backup { .. }));
    assert!(f.title.buttons(480.0, 262.0).is_empty());
    f.title.escape();
    assert!(matches!(f.title.mode, Mode::Backup { .. }));
    // The first frame must be shown even when the backup finishes immediately.
    f.title.poll_backup();
    assert!(matches!(f.title.mode, Mode::Backup { .. }));
    f.finish_backup();
    assert!(
        matches!(&f.title.mode, Mode::Select { worlds, selected: Some(i) } if worlds[*i].folder == "World")
    );
    assert!(
        matches!(&f.title.pending_toast, Some(WorldToast::Created { folder, bytes }) if folder == "World" && *bytes > 0)
    );
    assert_eq!(
        Level::read(&f.title.saves.join("World")).unwrap().name,
        "World"
    );
}

#[test]
fn failed_backup_returns_to_the_selected_world_with_an_error_toast() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    f.click("Edit");
    f.title.type_text(" unsaved");
    // A file at the backup-directory path makes the real worker fail reliably.
    fs::write(f.root.join("backups"), b"not a directory").unwrap();
    f.click("Make Backup");
    f.finish_backup();
    assert!(
        matches!(&f.title.mode, Mode::Select { worlds, selected: Some(i) } if worlds[*i].folder == "World")
    );
    let Some(WorldToast::Failed(error)) = &f.title.pending_toast else {
        panic!("backup failures should produce an error toast");
    };
    assert!(!error.is_empty());
    assert_eq!(
        Level::read(&f.title.saves.join("World")).unwrap().name,
        "World"
    );
    assert_eq!(
        fs::read(f.root.join("backups")).unwrap(),
        b"not a directory"
    );
}

#[test]
fn stopped_backup_worker_returns_to_the_list_with_an_error_toast() {
    let mut f = Fixture::new();
    f.world("World", "World");
    let world = list_worlds(&f.title.saves).remove(0);
    let (send, receive) = mpsc::channel();
    f.title.mode = Mode::Backup { world };
    f.title.backup = Some(receive);
    f.title.backup_shown.set(true);
    drop(send);
    f.title.poll_backup();
    assert!(
        matches!(&f.title.mode, Mode::Select { worlds, selected: Some(i) } if worlds[*i].folder == "World")
    );
    assert!(
        matches!(&f.title.pending_toast, Some(WorldToast::Failed(error)) if error == "Backup worker stopped")
    );
}

#[test]
fn backup_toast_slides_in_and_out_with_its_sounds() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    f.click("Edit");
    f.click("Make Backup");
    f.title.poll_backup();
    f.finish_backup();
    assert!(!f.title.has_toast(), "candidate waits for the game Host");
    let candidate = f.title.take_pending_toast().unwrap();
    f.title.apply_toast(candidate);
    assert_eq!(f.title.update_toast(1.0), Some("minecraft:ui.toast.in"));
    assert_eq!(f.title.update_toast(1.0), None);
    let age = |f: &mut Fixture, ms: u64| {
        let origin = f
            .title
            .toast
            .as_mut()
            .unwrap()
            .slide
            .origin
            .as_mut()
            .unwrap();
        *origin -= std::time::Duration::from_millis(ms);
    };
    // Half way in: (300 / 600)² of its width shows.
    age(&mut f, 300);
    assert_eq!(f.title.update_toast(1.0), None);
    let portion = f.title.toast.as_ref().unwrap().slide.portion;
    assert!((portion - 0.25).abs() < 0.02, "{portion}");
    // Shown in full for the display time, then out.
    age(&mut f, 300);
    f.title.update_toast(1.0);
    age(&mut f, 5100);
    assert_eq!(f.title.update_toast(1.0), Some("minecraft:ui.toast.out"));
    assert!(f.title.toast.is_some());
    age(&mut f, 700);
    assert_eq!(f.title.update_toast(1.0), None);
    assert!(f.title.toast.is_none());
}

#[test]
fn failed_operations_show_error_and_leave_world_intact() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    let icon = f.title.saves.join("World/icon.png");
    fs::write(icon, b"icon").unwrap();
    f.click("Edit");
    let open = crate::save::SessionLock::acquire(&f.title.saves.join("World")).unwrap();
    f.click("Reset Icon");
    drop(open);
    assert!(matches!(f.title.mode, Mode::Error { .. }));
    f.click("Back");
    assert!(matches!(f.title.mode, Mode::Edit { .. }));
    assert!(f.title.saves.join("World").is_dir());
    for bad in ["../World", "..", ".", "/World"] {
        assert!(world_management::delete(&f.title.saves, bad).is_err());
    }
}

/// `LevelStorageSource.validateAndCreateAccess`: the world folder's links are
/// looked for before an access is made, and one is enough to keep the world
/// closed - `WorldOpenFlows.createWorldAccess` shows the symlink warning in
/// place of the world (`symlink_warning.title.world`), and the session lock
/// is never taken, so the world is not held by this instance.
#[cfg(unix)]
#[test]
fn a_world_folder_holding_a_link_is_not_opened() {
    let mut f = Fixture::new();
    f.world("World", "World");
    let outside = f.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), "keep").unwrap();
    std::os::unix::fs::symlink(&outside, f.title.saves.join("World/link")).unwrap();
    assert_eq!(
        world_management::symlinks(&f.title.saves, "World")
            .unwrap()
            .len(),
        1
    );
    f.select();
    let language = lang::Language::of(
        "en_us",
        [("symlink_warning.message.world".into(), "See %1$s".into())],
    );
    let (action, _) = lang::scoped(language, || f.click("Play Selected World"));
    assert_eq!(action, Action::None, "the world opened");
    assert!(
        matches!(
            &f.title.mode,
            Mode::Error {
                alert: Some(Alert::Symlink),
                message,
                ..
            } if message == "See https://aka.ms/MinecraftSymLinks"
        ),
        "{:?} is missing the symlink warning or its help address",
        f.title.mode
    );
    assert!(
        crate::save::SessionLock::acquire(&f.title.saves.join("World")).is_ok(),
        "the refused world was left unlocked"
    );
    // A world with no links in it still opens.
    f.world("Clean", "Clean");
    f.select();
    assert_eq!(
        world_management::symlinks(&f.title.saves, "Clean").unwrap(),
        Vec::<std::path::PathBuf>::new()
    );
}

/// The folder itself is a link to a save elsewhere: the list shows it (its
/// `level.dat` reads through the link), but Play must refuse it as it refuses
/// a link inside a folder, and must not write through it - `SessionLock`
/// would create `session.lock` in the folder the link names, outside `saves`.
#[cfg(unix)]
#[test]
fn a_world_folder_that_is_itself_a_link_is_not_opened_and_nothing_is_written_through_it() {
    let mut f = Fixture::new();
    f.world("Linked", "Linked");
    let kept = fs::read(f.title.saves.join("Linked/level.dat")).unwrap();
    fs::remove_dir_all(f.title.saves.join("Linked")).unwrap();
    let outside = f.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("level.dat"), &kept).unwrap();
    std::os::unix::fs::symlink(&outside, f.title.saves.join("Linked")).unwrap();
    assert_eq!(
        world_management::symlinks(&f.title.saves, "Linked").unwrap(),
        vec![f.title.saves.join("Linked")]
    );
    f.select();
    assert_eq!(
        f.click("Play Selected World"),
        Action::None,
        "the world opened"
    );
    assert!(
        matches!(
            &f.title.mode,
            Mode::Error {
                alert: Some(Alert::Symlink),
                ..
            }
        ),
        "{:?} is not the symlink warning",
        f.title.mode
    );
    assert!(
        !outside.join("session.lock").exists(),
        "session.lock was written through the link"
    );
    assert_eq!(fs::read(outside.join("level.dat")).unwrap(), kept);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

/// A folder that vanishes (or cannot be read) between listing and Play cannot
/// be checked for links: still refused, but with the access-failure toast
/// vanilla gives an io failure, not the symlink warning.
#[test]
fn a_world_whose_folder_cannot_be_checked_is_an_access_failure_not_a_symlink_warning() {
    let mut f = Fixture::new();
    f.world("Gone", "Gone");
    f.select();
    fs::remove_dir_all(f.title.saves.join("Gone")).unwrap();
    assert_eq!(
        f.click("Play Selected World"),
        Action::None,
        "the world opened"
    );
    assert!(
        matches!(&f.title.pending_toast, Some(WorldToast::AccessFailure(folder)) if folder == "Gone"),
        "the access-failure toast was not shown"
    );
    assert!(
        !matches!(
            &f.title.mode,
            Mode::Error {
                alert: Some(Alert::Symlink),
                ..
            }
        ),
        "{:?} is the symlink warning",
        f.title.mode
    );
    assert!(!f.title.saves.join("Gone").exists());
}

#[cfg(unix)]
#[test]
fn backup_rejects_symlinks_and_removes_incomplete_archive() {
    let f = Fixture::new();
    f.world("World", "World");
    std::os::unix::fs::symlink(f.root.join("outside"), f.title.saves.join("World/link")).unwrap();
    assert!(world_management::backup(&f.title.saves, "World").is_err());
    assert_eq!(fs::read_dir(f.root.join("backups")).unwrap().count(), 0);
}

#[test]
fn recreate_uses_existing_name_seed_and_mode_and_scroll_reaches_later_rows() {
    let mut f = Fixture::new();
    for i in 0..10 {
        f.world(&format!("World{i}"), &format!("World {i}"));
    }
    f.select();
    f.click("Re-Create");
    assert!(
        matches!(&f.title.mode,Mode::Create { name,seed,creative:true,.. } if name.starts_with("World ") && seed == "123456")
    );
    f.click("Cancel");
    f.title
        .scroll_worlds(-100.0, (240.0, 100.0), (480.0, 262.0));
    assert!(f.title.scroll.get().amount > 0.0);
    let Mode::Select { worlds, .. } = &f.title.mode else {
        panic!()
    };
    let last = worlds.last().unwrap().folder.clone();
    f.title.click(240.0, 180.0, (480.0, 262.0));
    assert!(
        matches!(&f.title.mode,Mode::Select { worlds,selected:Some(i) } if worlds[*i].folder == last)
    );
}

#[test]
fn only_the_vertical_wheel_cycles_a_create_world_button() {
    let mut f = Fixture::new();
    f.enter_create_world_for_packs();
    let size = (480.0, 262.0);
    let labels = |f: &Fixture| {
        let Mode::Create {
            creative, options, ..
        } = &f.title.mode
        else {
            panic!("not on Create World");
        };
        create_world::buttons(
            size.0,
            size.1,
            *creative,
            options,
            f.title.preset_data.is_some(),
        )
    };
    let button = labels(&f)
        .into_iter()
        .find(|b| b.enabled)
        .expect("an enabled button");
    // What the buttons cycle: their labels read the same without a language loaded.
    let state = |f: &Fixture| {
        let Mode::Create {
            creative, options, ..
        } = &f.title.mode
        else {
            panic!("not on Create World");
        };
        (*creative, options.clone())
    };
    let at = (button.x + 1.0, button.y + 1.0);
    let before = state(&f);
    // A horizontal notch arrives with no vertical part.
    f.title.scroll_worlds(0.0, at, size);
    assert_eq!(state(&f), before);
    f.title.scroll_worlds(-1.0, at, size);
    assert_ne!(state(&f), before);
}

#[test]
fn stick_scroll_moves_the_world_list_with_the_pointer_outside_it() {
    let mut f = Fixture::new();
    for i in 0..10 {
        f.world(&format!("World{i}"), &format!("World {i}"));
    }
    f.select();
    let (outside, size) = ((10.0, 2.0), (480.0, 262.0));
    f.title.scroll_worlds(-1.0, outside, size);
    assert_eq!(f.title.scroll.get().amount, 0.0);
    f.title.step_scroll(-1.0, outside, size);
    assert_eq!(f.title.scroll.get().amount, 0.0);
    // The stick goes by the list the last frame drew.
    crate::widgets::scroll_area([0.0, 32.0, 400.0, 166.0], 0.0, 100.0);
    crate::widgets::end_frame(u64::MAX);
    f.title.stick_scroll(-1.0, outside, size);
    assert_eq!(f.title.scroll.get().amount, 18.0);
}

#[test]
fn classic_navigation_buttons_sound_even_without_a_game_action() {
    let mut f = Fixture::new();
    f.world("World", "World");
    assert_eq!(
        f.title.click(0.0, 0.0, (480.0, 262.0)),
        (Action::None, false)
    );
    assert_eq!(f.click_with_sound("Minecraft Realms"), (Action::None, true));
    // The Realms screen's Back, as the loaded language names it.
    assert_eq!(
        f.click_with_sound(&crate::lang::get("gui.back")),
        (Action::None, true)
    );
    assert_eq!(f.click_with_sound("Singleplayer"), (Action::None, true));
    assert_eq!(
        f.click_with_sound("Play Selected World"),
        (Action::None, false)
    );
    assert_eq!(f.click_with_sound("Create New World"), (Action::None, true));
    // Create New World prepares the world generation first
    // (`CreateWorldScreen.openCreateWorldScreen`); the game opens the
    // screen once that is done.
    assert!(f.title.click(240.0, 55.0, (480.0, 262.0)).0 == Action::None);
    assert!(
        f.title.preparing(),
        "Create New World goes through preparing"
    );
    f.title.finish_preparing();
    // The Game tab's game mode cycle button.
    let mode = f
        .title
        .buttons(480.0, 262.0)
        .into_iter()
        .find(|b| b.id == 20)
        .unwrap();
    assert_eq!(
        f.title.click(mode.x + 1.0, mode.y + 1.0, (480.0, 262.0)),
        (Action::None, true)
    );
    assert_eq!(f.click_with_sound("Cancel"), (Action::None, true));
    assert_eq!(f.click_with_sound("Back"), (Action::None, true));
    assert_eq!(f.click_with_sound("Options..."), (Action::Options, true));
}

/// A feature pack the resources root ships (`PackSource.FEATURE`).
fn feature_pack(root: &Path) {
    let pack = root.join("data/minecraft/datapacks/test_feature");
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"t"}}"#).unwrap();
}

#[test]
fn offer_data_packs_without_a_feature_applies_at_once() {
    let mut f = Fixture::new();
    f.enter_create_world_for_packs();
    f.title
        .offer_data_packs(&f.root, vec!["vanilla".into(), "file/t.zip".into()]);
    // `tryApplyNewDataPacks`: no confirm screen, the selection applies and
    // the data is read again.
    assert!(f.title.confirm_experiments.borrow().is_none());
    assert!(f.title.preparing());
    assert_eq!(
        f.title.creation_packs().map(|(_, ids)| ids),
        Some(vec!["vanilla".to_owned(), "file/t.zip".to_owned()])
    );
}

#[test]
fn offer_data_packs_with_a_feature_asks_and_the_confirm_screen_decides() {
    let mut f = Fixture::new();
    feature_pack(&f.root);
    f.enter_create_world_for_packs();
    f.title
        .offer_data_packs(&f.root, vec!["vanilla".into(), "test_feature".into()]);
    // The confirm screen is up, the selection waits.
    assert!(f.title.confirm_experiments.borrow().is_some());
    assert!(!f.title.preparing());
    assert_eq!(
        f.title.creation_packs().map(|(_, ids)| ids),
        Some(vec!["vanilla".to_owned()])
    );
    // Back (`onAbort`): the Data Packs screen reopens with the selection
    // it had, the confirm screen is gone.
    let atlas = atlas();
    // Back in the grid's last row, for a 480-wide screen (columnSpacing 10). The message is 3 to 5
    // lines in any font, so this height is on the row.
    let row = 190.0;
    let back_x = ((480.0_f32 - (150.0 * 2.0 + 10.0)) / 2.0).trunc() + 150.0 + 10.0 + 1.0;
    f.title.press_rules(&atlas, (back_x, row), (480.0, 262.0));
    assert!(f.title.confirm_experiments.borrow().is_none());
    assert!(f.title.take_reopen_data_packs());
    assert_eq!(
        f.title.creation_packs().map(|(_, ids)| ids),
        Some(vec!["vanilla".to_owned()])
    );
    // The screen is offered again, and Proceed applies the selection and
    // asks for the read.
    f.title
        .offer_data_packs(&f.root, vec!["vanilla".into(), "test_feature".into()]);
    // Escape on the packs' details goes back to the question.
    let details = |f: &Fixture| {
        f.title
            .confirm_experiments
            .borrow()
            .as_ref()
            .unwrap()
            .details
    };
    assert!(
        f.title
            .press_rules(&atlas, (240.0, row - 40.0), (480.0, 262.0))
    );
    assert!(details(&f));
    f.title.escape();
    assert!(!details(&f));
    // The Proceed button, left of the pair.
    let proceed_x = ((480.0_f32 - (150.0 * 2.0 + 10.0)) / 2.0).trunc() + 1.0;
    f.title
        .press_rules(&atlas, (proceed_x, row), (480.0, 262.0));
    assert!(f.title.confirm_experiments.borrow().is_none());
    assert!(f.title.preparing());
    assert_eq!(
        f.title.creation_packs().map(|(_, ids)| ids),
        Some(vec!["vanilla".to_owned(), "test_feature".to_owned()])
    );
}

#[test]
fn preparing_takes_no_input() {
    let mut f = Fixture::new();
    f.enter_create_world_for_packs();
    f.title
        .offer_data_packs(&f.root, vec!["vanilla".into(), "file/t.zip".into()]);
    assert!(f.title.preparing());
    // Escape during the read: nothing closes, the options survive
    // (GenericMessageScreen.shouldCloseOnEsc is false).
    f.title.escape();
    assert!(f.title.preparing());
    assert!(f.title.creation_packs().is_some());
    // Typed text doesn't reach the focused field either.
    let before = format!("{:?}", f.title.mode);
    f.title.type_text("typed during the read");
    assert_eq!(format!("{:?}", f.title.mode), before);
    f.title.finish_preparing();
    assert!(!f.title.preparing());
}

#[test]
fn classic_world_selection_is_silent_until_the_entry_launches() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.title.enter_singleplayer();
    assert_eq!(
        f.title.click(240.0, 60.0, (480.0, 262.0)),
        (Action::None, false)
    );
    assert_eq!(
        f.title.click(240.0, 60.0, (480.0, 262.0)),
        (
            Action::Play {
                folder: "World".into()
            },
            true
        )
    );
}

#[test]
fn middle_clicking_a_world_selects_it_without_joining() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.title.enter_singleplayer();
    let size = (480.0, 262.0);
    let enabled = |f: &Fixture, label: &str| {
        f.title
            .buttons(size.0, size.1)
            .into_iter()
            .find(|b| b.label == label)
            .unwrap()
            .enabled
    };
    assert!(!enabled(&f, "Edit"), "nothing is selected yet");
    assert!(f.title.select_world_at(240.0, 60.0, size));
    assert!(matches!(
        f.title.mode,
        Mode::Select {
            selected: Some(0),
            ..
        }
    ));
    assert!(
        enabled(&f, "Edit"),
        "the selection callback reaches the footer"
    );
    // Again on the selected row: still only a selection, not a join.
    assert!(f.title.select_world_at(240.0, 60.0, size));
    assert!(matches!(f.title.mode, Mode::Select { .. }));
    // Outside the rows (the footer) nothing is selected.
    assert!(!f.title.select_world_at(240.0, 250.0, size));
}

#[test]
fn a_world_open_elsewhere_stays_closed_behind_a_toast() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.title.enter_singleplayer();
    let open = crate::save::SessionLock::acquire(&f.title.saves.join("World")).unwrap();
    let (icon_x, icon_y) = (240.0 - 135.0 + 2.0, LIST_TOP + 4.0);
    assert_eq!(
        f.title
            .click(icon_x + 16.0, icon_y + 16.0, (480.0, 262.0))
            .0,
        Action::None
    );
    assert!(
        matches!(&f.title.pending_toast, Some(WorldToast::AccessFailure(folder)) if folder == "World")
    );
    assert!(matches!(f.title.mode, Mode::Select { .. }));
    drop(open);
    assert_eq!(
        f.title
            .click(icon_x + 16.0, icon_y + 16.0, (480.0, 262.0))
            .0,
        Action::Play {
            folder: "World".into()
        }
    );
}

#[test]
fn clicking_a_world_icon_joins_it_at_once() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.title.enter_singleplayer();
    // WorldListEntry.mouseOverIcon: the row's 32x32 icon, left of its text.
    let (icon_x, icon_y) = (240.0 - 135.0 + 2.0, LIST_TOP + 4.0);
    assert_eq!(
        f.title.click(icon_x + 31.0, icon_y + 16.0, (480.0, 262.0)),
        (
            Action::Play {
                folder: "World".into()
            },
            true
        )
    );
    // Right of the icon only selects the row.
    f.title.enter_singleplayer();
    assert_eq!(
        f.title.click(icon_x + 33.0, icon_y + 16.0, (480.0, 262.0)),
        (Action::None, false)
    );
}

#[test]
fn world_management_buttons_sound_when_enabled() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    assert_eq!(f.click_with_sound("Edit"), (Action::None, true));
    assert_eq!(f.click_with_sound("Reset Icon"), (Action::None, false));
    assert_eq!(f.click_with_sound("Optimize World"), (Action::None, true));
    f.title.escape();
    fs::write(f.title.saves.join("World/icon.png"), b"icon").unwrap();
    assert_eq!(f.click_with_sound("Reset Icon"), (Action::None, true));
    let Mode::Edit { name, .. } = &mut f.title.mode else {
        panic!("edit screen")
    };
    name.clear();
    assert_eq!(f.click_with_sound("Save"), (Action::None, false));
    let Mode::Edit { name, .. } = &mut f.title.mode else {
        panic!("edit screen")
    };
    *name = "Renamed".into();
    assert_eq!(f.click_with_sound("Save"), (Action::None, true));
    assert_eq!(f.click_with_sound("Edit"), (Action::None, true));
    assert_eq!(f.click_with_sound("Cancel"), (Action::None, true));
    assert_eq!(f.click_with_sound("Delete"), (Action::None, true));
    assert_eq!(f.click_with_sound("Cancel"), (Action::None, true));
    assert_eq!(f.click_with_sound("Delete"), (Action::None, true));
    assert_eq!(f.click_with_sound("Delete"), (Action::None, true));
    assert!(matches!(f.title.mode, Mode::Create { .. }));
}

#[test]
fn backup_button_sounds_and_the_progress_screen_is_silent() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    f.click("Edit");
    assert_eq!(f.click_with_sound("Make Backup"), (Action::None, true));
    assert_eq!(
        f.title.click(240.0, 120.0, (480.0, 262.0)),
        (Action::None, false)
    );
    assert!(matches!(f.title.mode, Mode::Backup { .. }));
    f.finish_backup();
    assert!(matches!(f.title.mode, Mode::Select { .. }));
}

#[test]
fn failed_world_operation_back_button_plays_the_click_sound() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    let icon = f.title.saves.join("World/icon.png");
    fs::write(icon, b"icon").unwrap();
    f.click("Edit");
    let open = crate::save::SessionLock::acquire(&f.title.saves.join("World")).unwrap();
    assert_eq!(f.click_with_sound("Reset Icon"), (Action::None, true));
    drop(open);
    assert!(matches!(f.title.mode, Mode::Error { .. }));
    assert_eq!(f.click_with_sound("Back"), (Action::None, true));
    assert!(matches!(f.title.mode, Mode::Edit { .. }));
}

#[test]
fn delete_refuses_an_open_world_then_removes_it_with_its_lock() {
    let f = Fixture::new();
    f.world("World", "World");
    let open = crate::save::SessionLock::acquire(&f.title.saves.join("World")).unwrap();
    assert!(world_management::delete(&f.title.saves, "World").is_err());
    assert!(f.title.saves.join("World/level.dat").is_file());
    drop(open);
    world_management::delete(&f.title.saves, "World").unwrap();
    assert!(!f.title.saves.join("World").exists());
}

#[cfg(unix)]
#[test]
fn delete_removes_links_without_following_them() {
    let f = Fixture::new();
    f.world("World", "World");
    let outside = f.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), "keep").unwrap();
    std::os::unix::fs::symlink(&outside, f.title.saves.join("World/link")).unwrap();
    std::os::unix::fs::symlink(&outside, f.title.saves.join("Linked")).unwrap();
    assert!(world_management::delete(&f.title.saves, "Linked").is_err());
    world_management::delete(&f.title.saves, "World").unwrap();
    assert!(!f.title.saves.join("World").exists());
    assert!(outside.join("keep.txt").is_file());
}

#[path = "draw_cursor_tests.rs"]
mod draw_cursor_tests;

/// Test translations for title tooltips and world names without dates or version details.
struct TooltipStrings;
impl crate::lang::ResourceSource for TooltipStrings {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        (path == "assets/minecraft/lang/en_us.json").then(|| {
            br#"{
                "gui.friends.open.tooltip": "Friends",
                "options.language.tooltip": "Change Language",
                "options.accessibility.tooltip": "Accessibility Settings",
                "narrator.select": "Select %s",
                "narrator.select.world_info": "%s",
                "selectWorld.tooltip.fromNewerVersion1": "Newer save.",
                "selectWorld.tooltip.fromNewerVersion2": "Back up first."
            }"#
            .to_vec()
        })
    }
}

/// `WorldListEntry.getNarration` ends with the experimental note.
#[test]
fn an_experimental_world_is_narrated_as_one() {
    let f = Fixture::new();
    f.world("Exp", "Exp");
    let mut world = only_world(&f);
    world.experimental = true;
    let english = crate::lang::Language::load(&[&TooltipStrings], "en_us");
    let narrated = crate::lang::scoped(english, || super::worlds::world_narration(&world));
    assert_eq!(narrated.0, "Select Exp. Experimental");
}

/// Draws `title` at 480 x 262 in English with the pointer at `mouse`: the
/// frame's tooltip as the narrator gets it, and what was drawn.
fn draw_hovered(
    title: &Title,
    atlas: &crate::hud::HudAtlas,
    mouse: (f32, f32),
    frame: &mut u64,
) -> (Option<String>, Vec<crate::hud::HudVertex>) {
    crate::widgets::end_frame(*frame);
    let _ = crate::widgets::take_last_narration();
    let mut batch = HudBatch::new(
        [480, 262],
        crate::hud::GuiScale {
            requested: 1,
            unicode: false,
        },
    );
    let english = crate::lang::Language::load(&[&TooltipStrings], "en_us");
    crate::lang::scoped(english, || {
        title.draw(atlas, &mut batch, mouse, true, &mut |_, _| {})
    });
    crate::widgets::end_frame(*frame + 1);
    *frame += 2;
    (
        crate::widgets::take_last_narration().tooltip,
        batch.vertices,
    )
}

/// The middle of the button `id` at 480 x 262.
fn button_middle(title: &Title, id: u8) -> (f32, f32) {
    let buttons = title.buttons(480.0, 262.0);
    let b = buttons.iter().find(|b| b.id == id).unwrap();
    (b.x + b.w / 2.0, b.y + 10.0)
}

/// The icon row's buttons carry vanilla's tooltips (`CommonButtons.language`,
/// `accessibility`, `FriendsButton`), shown while the pointer is on one, beside
/// it as `MenuTooltipPositioner` puts them (#12067).
#[test]
fn icon_buttons_show_their_tooltip_while_hovered() {
    let f = Fixture::new();
    let atlas = atlas();
    crate::widgets::set_narrating(true);
    let mut frame = 12_067_000;
    let (none, plain) = draw_hovered(&f.title, &atlas, (0.0, 0.0), &mut frame);
    assert_eq!(none, None);
    // The icons sit at y 185, 20 high. Over the middle of one (y 195),
    // MenuTooltipPositioner puts the text 12 right of the pointer and at
    // 195 + 3 + round(lerp(13 / 20, 17, 5)) = 198 + 9 = 207.
    for (id, text, top_left) in [
        (5, "Friends", (228.0, 207.0)),
        (6, "Change Language", (252.0, 207.0)),
        (7, "Accessibility Settings", (276.0, 207.0)),
    ] {
        let mouse = button_middle(&f.title, id);
        let (tooltip, drawn) = draw_hovered(&f.title, &atlas, mouse, &mut frame);
        assert_eq!(tooltip.as_deref(), Some(text), "icon button {id}");
        // The test atlas has no widget or tooltip sprites, so everything past
        // the plain frame's vertices is the tooltip's text.
        assert!(
            drawn.len() > plain.len(),
            "icon button {id} drew no tooltip"
        );
        let tail = &drawn[plain.len()..];
        let min_x = tail.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
        let min_y = tail.iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
        assert_eq!((min_x, min_y), top_left, "icon button {id}");
    }
    // A text button without a tooltip shows none.
    let singleplayer = button_middle(&f.title, 1);
    assert_eq!(
        draw_hovered(&f.title, &atlas, singleplayer, &mut frame).0,
        None
    );
    crate::widgets::set_narrating(false);
}

/// `AccessibilityOnboardingScreen.init` builds its Accessibility Settings...
/// and Language... buttons with the same `CommonButtons`, tooltips and all.
#[test]
fn onboarding_common_buttons_show_their_tooltip_while_hovered() {
    let mut f = Fixture::new();
    f.title.start_onboarding();
    let atlas = atlas();
    crate::widgets::set_narrating(true);
    let mut frame = 12_067_100;
    // The first frame also wraps the message the buttons are laid out under.
    let (none, plain) = draw_hovered(&f.title, &atlas, (0.0, 0.0), &mut frame);
    assert_eq!(none, None);
    for (id, text) in [
        (onboarding::ACCESSIBILITY, "Accessibility Settings"),
        (onboarding::LANGUAGE, "Change Language"),
    ] {
        let mouse = button_middle(&f.title, id);
        let (tooltip, drawn) = draw_hovered(&f.title, &atlas, mouse, &mut frame);
        assert_eq!(tooltip.as_deref(), Some(text), "onboarding button {id}");
        assert!(
            drawn.len() > plain.len(),
            "onboarding button {id} drew no tooltip"
        );
    }
    for id in [
        onboarding::NARRATOR,
        onboarding::SOUNDS,
        onboarding::CONTINUE,
    ] {
        let mouse = button_middle(&f.title, id);
        let (tooltip, _) = draw_hovered(&f.title, &atlas, mouse, &mut frame);
        assert_eq!(tooltip, None, "onboarding button {id}");
    }
    crate::widgets::set_narrating(false);
}

#[test]
fn world_search_hint_is_gray_and_only_shown_empty_and_unfocused() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    let atlas = atlas();
    let draw = |title: &Title| {
        let mut batch = HudBatch::scratch([480, 262]);
        title.draw(&atlas, &mut batch, (0.0, 0.0), true, &mut |_, _| {});
        batch
    };
    let has_hint = |batch: &HudBatch| {
        batch
            .vertices
            .iter()
            .any(|v| v.color == rgba(170, 170, 170, 255) && (21.0..41.0).contains(&v.pos[1]))
    };
    assert!(has_hint(&draw(&f.title)));

    f.title.click(240.0, 31.0, (480.0, 262.0));
    assert!(f.title.search_focused);
    assert!(!has_hint(&draw(&f.title)));
    f.title.type_text("World");
    f.title.click(240.0, 60.0, (480.0, 262.0));
    assert!(!f.title.search_focused);
    assert!(!has_hint(&draw(&f.title)));
}

#[test]
fn world_rows_keep_filtered_order_and_selection_across_draws() {
    use crate::widgets::{self, Kind, What};

    let mut f = Fixture::new();
    f.world("A", "Hidden");
    f.world("B", "Øcho %s");
    f.world("C-ØCHO", "Folder match");
    f.title.enter_singleplayer();
    let Mode::Select { worlds, .. } = &mut f.title.mode else {
        unreachable!()
    };
    worlds.sort_by(|a, b| a.folder.cmp(&b.folder));
    worlds[2].downgrade = true;
    f.title.type_text("øChO");
    f.title.click(240.0, 96.0, (480.0, 262.0));

    let atlas = atlas();
    let draw = |title: &Title, size, frame| {
        widgets::end_frame(frame);
        widgets::set_narrating(true);
        let mut batch = HudBatch::scratch(size);
        let english = crate::lang::Language::load(&[&TooltipStrings], "en_us");
        crate::lang::scoped(english, || {
            title.draw(&atlas, &mut batch, (130.0, 60.0), true, &mut |_, _| {})
        });
        widgets::end_frame(frame + 1);
        let narration = widgets::take_last_narration();
        widgets::set_narrating(false);
        let rows = widgets::last_labelled()
            .into_iter()
            .filter(|w| w.kind == Kind::Row)
            .map(|w| (w.label, w.x, w.y))
            .collect::<Vec<_>>();
        let spoken = |r: widgets::Row| (r.index, r.narration);
        let list = narration
            .items
            .into_iter()
            .find_map(|item| match item.what {
                What::List {
                    total,
                    hovered,
                    selected,
                    ..
                } => Some((total, hovered.map(spoken), selected.map(spoken))),
                _ => None,
            });
        (rows, list, narration.tooltip)
    };
    assert_eq!(
        draw(&f.title, [480, 262], 101),
        (
            vec![
                ("Øcho %s".into(), 105.0, 51.0),
                ("Folder match".into(), 105.0, 87.0)
            ],
            Some((
                2,
                Some((0, "Select Øcho %s".into())),
                Some((1, "Select Folder match".into()))
            )),
            None,
        )
    );

    // Scroll one row. Only the folder match has a downgrade warning.
    f.title.scroll_worlds(-2.0, (130.0, 60.0), (480.0, 149.0));
    assert_eq!(
        draw(&f.title, [480, 149], 103),
        (
            vec![("Folder match".into(), 105.0, 51.0)],
            Some((
                2,
                Some((1, "Select Folder match".into())),
                Some((1, "Select Folder match".into()))
            )),
            Some("Newer save. Back up first.".into()),
        )
    );

    // The same search after a rename and resize must use the current saves.
    let Mode::Select { worlds, .. } = &mut f.title.mode else {
        unreachable!()
    };
    worlds[1].name = "Renamed".into();
    assert_eq!(
        draw(&f.title, [520, 262], 105),
        (
            vec![("Folder match".into(), 125.0, 51.0)],
            Some((
                1,
                Some((0, "Select Folder match".into())),
                Some((0, "Select Folder match".into()))
            )),
            Some("Newer save. Back up first.".into()),
        )
    );
    f.title.search.clear();
    assert_eq!(
        draw(&f.title, [520, 262], 107),
        (
            vec![
                ("Hidden".into(), 125.0, 51.0),
                ("Renamed".into(), 125.0, 87.0),
                ("Folder match".into(), 125.0, 123.0)
            ],
            Some((
                3,
                Some((0, "Select Hidden".into())),
                Some((2, "Select Folder match".into()))
            )),
            None,
        )
    );
}

#[test]
fn scrolled_world_list_draws_inside_the_list_and_drags_its_scroller() {
    let mut f = Fixture::new();
    for i in 0..10 {
        f.world(&format!("World{i}"), &format!("World {i}"));
    }
    f.select();
    let size = (480.0, 262.0);
    // SelectWorldScreen's list: 49 to h - 60, scroller at the row's right + 8.
    let bar = (480.0 / 2.0 - ROW_WIDTH / 2.0 + ROW_WIDTH + 8.0 + 3.0, 60.0);
    f.title.click(bar.0, bar.1, size);
    f.title.drag((bar.0, 120.0), size);
    let moved = f.title.scroll.get().amount;
    assert!(moved > 0.0);
    f.title.release();
    f.title.drag((bar.0, 60.0), size);
    assert_eq!(f.title.scroll.get().amount, moved);
    let atlas = atlas();
    let mut batch = HudBatch::scratch([480, 262]);
    f.title
        .draw(&atlas, &mut batch, (0.0, 0.0), true, &mut |_, _| {});
    assert!(!batch.vertices.is_empty());
}

#[test]
fn create_world_tabs_follow_vanilla_and_their_choices_reach_the_action() {
    let mut f = Fixture::new();
    f.click("Singleplayer");
    let size = (480.0, 262.0);
    let labels = |f: &Fixture| -> Vec<(String, f32, f32, bool)> {
        f.title
            .buttons(size.0, size.1)
            .into_iter()
            .map(|b| (b.label, b.x, b.y, b.enabled))
            .collect()
    };
    // Game tab: the grid (210 × 117) at (0.5, 1/6) of 24..h-33, footer centred.
    let game = labels(&f);
    assert_eq!(game[0].1, 135.0);
    assert_eq!(game[0].2, 24.0 + 14.0 + 41.0);
    assert_eq!((game[3].1, game[3].2), (86.0, 235.0));
    assert_eq!((game[4].1, game[4].2), (244.0, 235.0));
    // Survival, Hardcore (Hard, no cheats, both locked), Creative (cheats on).
    f.title.click(240.0, game[0].2 + 10.0, size);
    let Mode::Create { options, .. } = &f.title.mode else {
        panic!()
    };
    assert!(options.hardcore && options.difficulty() == 3 && !options.commands(false));
    assert!(!labels(&f)[1].3 && !labels(&f)[2].3);
    f.title.click(240.0, game[0].2 + 10.0, size);
    let Mode::Create {
        creative, options, ..
    } = &f.title.mode
    else {
        panic!()
    };
    assert!(*creative && !options.hardcore && options.commands(true));
    // The World tab (second of three 124-wide tabs from x 54): its seed box
    // takes the focus, the world type cycles and the switches toggle.
    let (action, sound) = f.title.click(54.0 + 124.0 + 10.0, 10.0, size);
    assert!(sound && action == Action::None);
    let world = labels(&f);
    assert_eq!((world[0].1, world[0].2), (85.0, 38.0));
    assert_eq!((world[2].1, world[2].2), (85.0 + 266.0, 38.0 + 73.0));
    // The world-type button cycles through vanilla's world presets.
    let world_type = |f: &Fixture| -> crate::save::WorldPreset {
        let Mode::Create { options, .. } = &f.title.mode else {
            panic!()
        };
        options.world_type
    };
    assert_eq!(world_type(&f), crate::save::WorldPreset::Normal);
    for expected in [
        crate::save::WorldPreset::Flat,
        crate::save::WorldPreset::LargeBiomes,
        crate::save::WorldPreset::Amplified,
        crate::save::WorldPreset::SingleBiomeSurface,
        crate::save::WorldPreset::Normal,
    ] {
        f.title.click(world[0].1 + 10.0, world[0].2 + 10.0, size);
        assert_eq!(world_type(&f), expected);
    }
    // The amplified preset is the third one.
    for _ in 0..3 {
        f.title.click(world[0].1 + 10.0, world[0].2 + 10.0, size);
    }
    f.title.click(world[3].1 + 10.0, world[3].2 + 10.0, size);
    f.title.click(100.0, 38.0 + 41.0 + 10.0, size);
    let Mode::Create { focus, options, .. } = &f.title.mode else {
        panic!()
    };
    assert_eq!(*focus, 1);
    assert_eq!(options.world_type, crate::save::WorldPreset::Amplified);
    assert!(options.bonus_chest());
    let Action::Create { options, .. } = f.title.create_action() else {
        panic!()
    };
    assert_eq!(
        options.world_gen(),
        crate::save::WorldGen {
            preset: crate::save::WorldPreset::Amplified,
            structures: true,
            bonus_chest: true
        }
    );
    // The More tab: Game Rules, Experiments and Data Packs all open; Data
    // Packs opens on a new pack folder, and its selection reaches the action.
    f.title.click(54.0 + 248.0 + 10.0, 10.0, size);
    let more = labels(&f);
    assert_eq!(
        more[..3].iter().map(|b| b.3).collect::<Vec<_>>(),
        [true, true, true]
    );
    let (action, sound) = f.title.click(more[2].1 + 10.0, more[2].2 + 10.0, size);
    let Action::DataPacks { dir, selected } = action else {
        panic!("{action:?}")
    };
    assert!(sound && dir.is_dir() && selected == ["vanilla"]);
    f.title
        .set_data_packs(vec!["vanilla".into(), "file/ttm.zip".into()]);
    let Action::Create { options, .. } = f.title.create_action() else {
        panic!()
    };
    assert_eq!(options.data_packs, ["vanilla", "file/ttm.zip"]);
    assert_eq!(options.pack_dir.as_ref(), Some(&dir));
    // Cancel removes the folder (removeTempDataPackDir).
    f.title.escape();
    assert!(!dir.exists());
}

#[test]
fn ctrl_digits_and_ctrl_tab_switch_the_create_world_tabs() {
    let mut f = Fixture::new();
    f.click("Singleplayer");
    assert!(matches!(f.title.mode, Mode::Create { .. }));
    let shown = |f: &Fixture| -> (usize, u8) {
        let Mode::Create { focus, options, .. } = &f.title.mode else {
            panic!("the Create World screen")
        };
        (options.tab, *focus)
    };
    // The screen opens on the Game tab with the name box focused.
    assert_eq!(shown(&f), (0, 0));
    // `TabNavigationBar.getNextTabIndex`: a digit is floorMod(key - 1, 10), so
    // Ctrl+2 is the World tab, Ctrl+3 the More tab. The tab's fields are new
    // widgets, so the name box that had the keys gives them up.
    assert_eq!(
        f.title.tab_bar_key(KeyCode::Digit2, true, false),
        Some(true)
    );
    assert_eq!(shown(&f), (1, 2));
    assert_eq!(
        f.title.tab_bar_key(KeyCode::Numpad3, true, false),
        Some(true)
    );
    assert_eq!(shown(&f), (2, 2));
    // The same tab again changes nothing and plays no click sound.
    assert_eq!(
        f.title.tab_bar_key(KeyCode::Digit3, true, false),
        Some(false)
    );
    // Ctrl+4..9 and Ctrl+0 ask for tabs past the third: Mth.clamp keeps the
    // last tab, and none of them moves or sounds.
    for key in [KeyCode::Digit4, KeyCode::Digit9, KeyCode::Digit0] {
        assert_eq!(f.title.tab_bar_key(key, true, false), Some(false));
        assert_eq!(shown(&f).0, 2);
    }
    // Ctrl+Tab steps one tab forward and Ctrl+Shift+Tab one back, wrapping.
    assert_eq!(
        f.title.tab_bar_key(KeyCode::Digit1, true, false),
        Some(true)
    );
    assert_eq!(shown(&f).0, 0);
    assert_eq!(f.title.tab_bar_key(KeyCode::Tab, true, false), Some(true));
    assert_eq!(shown(&f).0, 1);
    assert_eq!(f.title.tab_bar_key(KeyCode::Tab, true, true), Some(true));
    assert_eq!(shown(&f).0, 0);
    assert_eq!(f.title.tab_bar_key(KeyCode::Tab, true, true), Some(true));
    assert_eq!(shown(&f).0, 2);
    // Without Ctrl the bar leaves the key alone, so the digit still types.
    assert_eq!(f.title.tab_bar_key(KeyCode::Digit2, false, false), None);
    assert_eq!(shown(&f).0, 2);
    // Only the Create World screen has a tab bar under these keys.
    f.click("Cancel");
    assert!(matches!(f.title.mode, Mode::Main));
    assert_eq!(f.title.tab_bar_key(KeyCode::Digit2, true, false), None);
}

#[test]
fn new_world_generation_settings_round_trip() {
    let f = Fixture::new();
    let dir = f.root.join("flat");
    let options = crate::save::WorldGen {
        preset: crate::save::WorldPreset::Flat,
        structures: false,
        bonus_chest: true,
    };
    crate::save::write_world_gen_settings(&dir, 42, options).unwrap();
    assert_eq!(crate::save::WorldGen::read(&dir), Some(options));
    let settings = crate::save::world_gen_settings(&dir).unwrap();
    let generator = settings
        .get("dimensions")
        .and_then(|d| d.get("minecraft:overworld"))
        .and_then(|o| o.get("generator"));
    assert_eq!(
        crate::save::text(generator.and_then(|g| g.get("type"))).as_deref(),
        Some("minecraft:flat")
    );
}

#[test]
fn each_world_preset_writes_its_own_generator() {
    let f = Fixture::new();
    let generator = |preset: crate::save::WorldPreset| {
        // A folder per preset; Windows refuses the `:` of the id in a name.
        let dir = f.root.join(preset.id().replace(':', "_"));
        let options = crate::save::WorldGen {
            preset,
            structures: true,
            bonus_chest: false,
        };
        crate::save::write_world_gen_settings(&dir, 42, options).unwrap();
        assert_eq!(crate::save::WorldGen::read(&dir), Some(options));
        let settings = crate::save::world_gen_settings(&dir).unwrap();
        let generator = settings
            .get("dimensions")
            .and_then(|d| d.get("minecraft:overworld"))
            .and_then(|o| o.get("generator"))
            .cloned()
            .unwrap();
        (
            crate::save::text(generator.get("type")),
            crate::save::text(generator.get("settings")),
            crate::save::text(generator.get("biome_source").and_then(|s| s.get("type"))),
        )
    };
    assert_eq!(
        generator(crate::save::WorldPreset::Normal),
        (
            Some("minecraft:noise".to_owned()),
            Some("minecraft:overworld".to_owned()),
            Some("minecraft:multi_noise".to_owned()),
        )
    );
    assert_eq!(
        generator(crate::save::WorldPreset::Amplified),
        (
            Some("minecraft:noise".to_owned()),
            Some("minecraft:amplified".to_owned()),
            Some("minecraft:multi_noise".to_owned()),
        )
    );
    assert_eq!(
        generator(crate::save::WorldPreset::LargeBiomes),
        (
            Some("minecraft:noise".to_owned()),
            Some("minecraft:large_biomes".to_owned()),
            Some("minecraft:multi_noise".to_owned()),
        )
    );
    assert_eq!(
        generator(crate::save::WorldPreset::SingleBiomeSurface),
        (
            Some("minecraft:noise".to_owned()),
            Some("minecraft:overworld".to_owned()),
            Some("minecraft:fixed".to_owned()),
        )
    );
    assert_eq!(
        generator(crate::save::WorldPreset::Flat).0,
        Some("minecraft:flat".to_owned())
    );
}

#[test]
fn world_fields_edit_at_their_cursor() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.title.enter_singleplayer();
    // The search box takes the focus.
    f.title.click(240.0, 30.0, (480.0, 262.0));
    f.title.type_text("hello world");
    for _ in 0..5 {
        assert!(f.title.field_key(KeyCode::ArrowLeft, false, false));
    }
    f.title.type_text("X");
    assert_eq!(f.title.search, "hello Xworld");
    // Shift+Home selects back to the start; typing replaces the selection.
    f.title.field_key(KeyCode::Home, false, true);
    f.title.type_text("Y");
    assert_eq!(f.title.search, "Yworld");
    // Ctrl+Left jumps a word; Backspace deletes before the cursor.
    f.title.field_key(KeyCode::ArrowLeft, true, false);
    f.title.field_key(KeyCode::ArrowRight, false, false);
    f.title.field_key(KeyCode::Backspace, false, false);
    assert_eq!(f.title.search, "world");
}

/// `ManageServerScreen`'s focus order: the name, the address, the Server
/// Resource Packs button, Done, Cancel, then the name again.
#[test]
fn tab_walks_the_edit_server_screen_through_its_buttons() {
    use crate::multiplayer::Screen;
    let size = (854.0, 480.0);
    let mut f = Fixture::new();
    f.title.mode = Mode::Multiplayer(Screen::Edit {
        index: None,
        name: "Minecraft Server".into(),
        address: "localhost".into(),
        focus: 0,
        packs: None,
        save_error: false,
    });
    let focus = |f: &Fixture| match &f.title.mode {
        Mode::Multiplayer(Screen::Edit { focus, .. }) => (*focus, f.title.focused_button),
        _ => panic!("edit"),
    };
    let mut seen = Vec::new();
    for _ in 0..5 {
        f.title.tab_dir(false, size);
        seen.push(focus(&f));
    }
    // Address, then packs (60), Done (50), Cancel (51), and round to the name.
    assert_eq!(
        seen,
        [
            (1, None),
            (2, Some(60)),
            (2, Some(50)),
            (2, Some(51)),
            (0, None)
        ]
    );
    // A button has the focus: typing goes nowhere.
    f.title.tab_dir(true, size);
    assert_eq!(focus(&f), (2, Some(51)));
    f.title.type_text("x");
    let Mode::Multiplayer(Screen::Edit { name, address, .. }) = &f.title.mode else {
        panic!("edit");
    };
    assert_eq!(
        (name.as_str(), address.as_str()),
        ("Minecraft Server", "localhost")
    );
}

#[test]
fn server_fields_edit_at_their_cursor() {
    let mut f = Fixture::new();
    f.title.mode = Mode::Multiplayer(crate::multiplayer::Screen::Edit {
        index: None,
        name: "Minecraft Server".into(),
        address: String::new(),
        focus: 1,
        packs: None,
        save_error: false,
    });
    f.title.type_text("localhost");
    for _ in 0..4 {
        assert!(f.title.field_key(KeyCode::ArrowLeft, false, false));
    }
    f.title.type_text("X");
    let Mode::Multiplayer(crate::multiplayer::Screen::Edit { address, .. }) = &f.title.mode else {
        panic!("add server");
    };
    assert_eq!(address, "localXhost");
    // Shift+Home selects back to the start; typing replaces the selection.
    f.title.field_key(KeyCode::Home, false, true);
    f.title.type_text("Y");
    let Mode::Multiplayer(crate::multiplayer::Screen::Edit { address, .. }) = &f.title.mode else {
        panic!("add server");
    };
    assert_eq!(address, "Yhost");
    // Shift+Tab moves back to the name, which edits at its own cursor.
    f.title.tab_dir(true, (854.0, 480.0));
    f.title.field_key(KeyCode::ArrowLeft, false, false);
    f.title.type_text("X");
    let Mode::Multiplayer(crate::multiplayer::Screen::Edit { name, .. }) = &f.title.mode else {
        panic!("add server");
    };
    assert_eq!(name, "Minecraft ServeXr");
    f.title.mode = Mode::Multiplayer(crate::multiplayer::Screen::Direct {
        address: String::new(),
    });
    f.title.type_text("one two");
    // Ctrl+Backspace deletes the word before the caret.
    f.title.field_key(KeyCode::Backspace, true, false);
    let Mode::Multiplayer(crate::multiplayer::Screen::Direct { address }) = &f.title.mode else {
        panic!("direct");
    };
    assert_eq!(address, "one ");
}
#[test]
fn world_list_names_every_game_mode_and_hardcore_in_red() {
    let f = Fixture::new();
    f.world("Creative", "Creative");
    let level = |folder: &str, game_type: i32, hardcore: bool| {
        crate::save::write_dat(
            &f.title.saves.join(folder).join("level.dat"),
            Tag::compound([(
                "Data",
                Tag::compound([
                    ("LevelName", Tag::String(folder.into())),
                    ("version", Tag::Int(19133)),
                    ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
                    ("GameType", Tag::Int(game_type)),
                    (
                        "difficulty_settings",
                        Tag::compound([
                            ("difficulty", Tag::String("hard".into())),
                            ("hardcore", Tag::Byte(i8::from(hardcore))),
                        ]),
                    ),
                    (
                        "Version",
                        Tag::compound([("Name", Tag::String("26.3".into()))]),
                    ),
                ]),
            )]),
        )
        .unwrap();
    };
    level("Hardcore", 0, true);
    level("Adventure", 2, false);
    level("Spectator", 3, false);
    let worlds = list_worlds(&f.title.saves);
    let info = |folder: &str| world_info(worlds.iter().find(|w| w.folder == folder).unwrap());

    let hardcore = info("Hardcore");
    assert_eq!(hardcore.plain(), "Hardcore Mode, Version: 26.3");
    assert_eq!(hardcore.spans[0].text, "Hardcore Mode");
    assert_eq!(hardcore.spans[0].style.color, Some(0xFF0000));
    assert!(hardcore.spans[1..].iter().all(|s| s.style.color.is_none()));
    assert_eq!(info("Adventure").plain(), "Adventure Mode, Version: 26.3");
    assert_eq!(info("Spectator").plain(), "Spectator Mode, Version: 26.3");
    let creative = info("Creative");
    assert_eq!(creative.plain(), "Creative Mode, Commands, Version: 26.3");
    assert!(creative.spans.iter().all(|s| s.style.color.is_none()));
}

#[test]
fn a_world_from_before_difficulty_settings_still_shows_hardcore() {
    let f = Fixture::new();
    // A 1.21 world: level.dat has the legacy Difficulty, hardcore and
    // DifficultyLocked keys and no difficulty_settings yet (LevelDatDifficultyFix
    // makes them, under the summary's LIGHTWEIGHT_LEVEL datafix).
    crate::save::write_dat(
        &f.title.saves.join("Legacy").join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String("Legacy".into())),
                ("version", Tag::Int(19133)),
                ("DataVersion", Tag::Int(3955)),
                ("GameType", Tag::Int(0)),
                ("Difficulty", Tag::Byte(3)),
                ("DifficultyLocked", Tag::Byte(0)),
                ("hardcore", Tag::Byte(1)),
                (
                    "Version",
                    Tag::compound([("Name", Tag::String("1.21".into()))]),
                ),
            ]),
        )]),
    )
    .unwrap();
    let worlds = list_worlds(&f.title.saves);
    let legacy = worlds.iter().find(|w| w.folder == "Legacy").unwrap();
    let info = world_info(legacy);
    assert_eq!(info.plain(), "Hardcore Mode, Version: 1.21");
    assert_eq!(info.spans[0].style.color, Some(0xFF0000));
    assert!(legacy.hardcore, "the legacy world is hardcore");
}

#[test]
fn a_last_played_that_cannot_be_a_time_lists_the_world_with_its_files_time() {
    let f = Fixture::new();
    // i64::MAX milliseconds overflows SystemTime on Windows.
    for (folder, millis) in [("Huge", i64::MAX), ("Negative", -5_000)] {
        f.world(folder, folder);
        let path = f.title.saves.join(folder).join("level.dat");
        let mut root = crate::save::read_dat(&path).unwrap();
        if let Some(Tag::Compound(data)) = root.get_mut("Data") {
            data.insert("LastPlayed".into(), Tag::Long(millis));
        }
        crate::save::write_dat(&path, root).unwrap();
    }

    let worlds = list_worlds(&f.title.saves);
    assert_eq!(worlds.len(), 2);
    for w in &worlds {
        let changed = fs::metadata(f.title.saves.join(&w.folder).join("level.dat"))
            .and_then(|m| m.modified())
            .unwrap();
        assert_eq!(w.modified, changed, "{}", w.folder);
        assert!(!w.corrupted, "{}", w.folder);
    }
}

#[test]
fn world_with_unreadable_level_dat_stays_in_the_world_list() {
    let f = Fixture::new();
    f.world("Broken", "My World");
    f.world("Broken", "My World");
    fs::write(f.title.saves.join("Broken/level.dat"), b"truncated").unwrap();
    // A folder with only level.dat_old is a world too (findLevelCandidates).
    f.world("Old only", "Old only");
    f.world("Old only", "Old only");
    fs::remove_file(f.title.saves.join("Old only/level.dat")).unwrap();
    let mut listed: Vec<String> = list_worlds(&f.title.saves)
        .into_iter()
        .map(|w| w.folder)
        .collect();
    listed.sort();
    assert_eq!(listed, ["Broken", "Old only"]);
}

#[test]
fn world_with_unreadable_level_dat_is_listed_and_recovers_from_level_dat_old() {
    let mut f = Fixture::new();
    // A second save keeps the first level.dat as level.dat_old; then level.dat
    // is cut short, as a crash in the middle of a save leaves it.
    f.world("Broken", "My World");
    f.world("Broken", "My World");
    let dir = f.title.saves.join("Broken");
    fs::write(dir.join("level.dat"), b"truncated").unwrap();

    // LevelStorageSource.readLevelSummary: a CorruptedLevelSummary, still listed.
    let worlds = list_worlds(&f.title.saves);
    let broken = worlds
        .iter()
        .find(|w| w.folder == "Broken")
        .expect("a world whose level.dat does not read stays in the list");
    assert!(broken.corrupted);
    assert_eq!(broken.name, "Broken");
    let info = world_info(broken);
    assert_eq!(info.plain(), "Failed to load world summary");
    assert_eq!(info.spans[0].style.color, Some(0xFF0000));

    f.select();
    let buttons = f.title.buttons(480.0, 262.0);
    let enabled = |label: &str| buttons.iter().find(|b| b.label == label).unwrap().enabled;
    assert!(enabled("Attempt to Recover"));
    assert!(!enabled("Edit") && !enabled("Re-Create") && enabled("Delete"));

    // Its primary action opens RecoverWorldDataScreen, not the world.
    assert_eq!(f.click("Attempt to Recover"), Action::None);
    let Mode::Recover { issues, .. } = &f.title.mode else {
        panic!("expected the recovery screen, got {:?}", f.title.mode);
    };
    assert!(matches!(
        issues[0],
        Some(crate::save::DatIssue::Unreadable(_))
    ));
    assert_eq!(issues[1], None);
    assert_eq!(fs::read(dir.join("level.dat")).unwrap(), b"truncated");

    // attemptRestore backs the world up first, then restoreLevelDataFromOld: level.dat_old
    // back in place, the broken file kept aside.
    f.click("Attempt to Restore");
    assert!(matches!(f.title.mode, Mode::Backup { .. }));
    f.finish_backup();
    assert!(matches!(
        f.title.mode,
        Mode::Recovered { success: true, .. }
    ));
    assert_eq!(Level::read_summary(&dir).unwrap().name, "My World");
    assert!(!dir.join("level.dat_old").exists());
    let kept: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("level.dat_corrupted_")
        })
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read(kept[0].path()).unwrap(), b"truncated");
    assert_eq!(
        f.click("Continue"),
        Action::Play {
            folder: "Broken".into()
        }
    );
    assert!(!list_worlds(&f.title.saves)[0].corrupted);
}

#[test]
fn world_with_nothing_to_recover_from_is_listed_but_never_opened() {
    let mut f = Fixture::new();
    let dir = f.title.saves.join("Lost");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("level.dat"), b"garbage").unwrap();
    // A folder without level.dat or level.dat_old is no world (findLevelCandidates).
    fs::create_dir_all(f.title.saves.join("Not a world")).unwrap();
    let worlds = list_worlds(&f.title.saves);
    assert_eq!(worlds.len(), 1);
    assert!(worlds[0].corrupted);

    f.select();
    f.click("Attempt to Recover");
    let Mode::Recover { issues, .. } = &f.title.mode else {
        panic!("expected the recovery screen, got {:?}", f.title.mode);
    };
    assert_eq!(issues[1], Some(crate::save::DatIssue::Missing));
    let restore = f
        .title
        .buttons(480.0, 262.0)
        .into_iter()
        .find(|b| b.label == "Attempt to Restore")
        .unwrap();
    assert!(!restore.enabled);
    assert_eq!(
        f.title.button_tooltip(restore.id),
        Some("recover_world.no_fallback")
    );
    // Pressed anyway, attemptRestore fails without touching the files.
    f.title.attempt_restore(worlds[0].clone());
    assert!(matches!(
        f.title.mode,
        Mode::Recovered { success: false, .. }
    ));
    assert_eq!(fs::read(dir.join("level.dat")).unwrap(), b"garbage");
    f.click("Back");
    assert!(matches!(f.title.mode, Mode::Select { .. }));
}

#[test]
fn title_screen_keyboard_navigation_and_activation() {
    let mut f = Fixture::new();
    f.world("w1", "World 1");
    let size = (480.0, 262.0);
    assert_eq!(f.title.focused_button, None);

    // Tab forwards focuses the first button (Singleplayer, id 1)
    f.title.tab_dir(false, size);
    assert_eq!(f.title.focused_button, Some(1));

    // Tab again focuses Multiplayer (id 4)
    f.title.tab_dir(false, size);
    assert_eq!(f.title.focused_button, Some(4));

    // Shift+Tab reverses focus to Singleplayer
    f.title.tab_dir(true, size);
    assert_eq!(f.title.focused_button, Some(1));

    // Enter confirms focused button (Singleplayer opens world select) and triggers sound
    let (action, sound) = f.title.confirm_key_size(size);
    assert_eq!(action, Action::None);
    assert!(sound);
    assert!(matches!(f.title.mode, Mode::Select { .. }));
    assert_eq!(f.title.focused_button, None);

    // Navigate to Create New World button (id 11) on the select screen: the
    // "Preparing for world creation" screen comes first, then the create screen.
    f.title.focused_button = Some(11);
    let (action, sound) = f.title.confirm_key_size(size);
    assert_eq!(action, Action::None);
    assert!(sound);
    assert!(f.title.preparing());
    f.title.finish_preparing();
    assert!(matches!(f.title.mode, Mode::Create { .. }));

    // Focus and toggle Game Mode cycle button (id 20) from Survival to Hardcore
    f.title.focused_button = Some(20);
    let (action, sound) = f.title.confirm_key_size(size);
    assert_eq!(action, Action::None);
    assert!(sound);

    // In Hardcore, Difficulty button (id 23) is disabled, so confirming it does not sound
    f.title.focused_button = Some(23);
    let (action, sound) = f.title.confirm_key_size(size);
    assert_eq!(action, Action::None);
    assert!(!sound);

    // Toggle Game Mode cycle button again (Hardcore to Creative)
    f.title.focused_button = Some(20);
    let (action, sound) = f.title.confirm_key_size(size);
    assert_eq!(action, Action::None);
    assert!(sound);

    // Now Difficulty button (id 23) is enabled in Creative, so confirming it sounds
    f.title.focused_button = Some(23);
    let (action, sound) = f.title.confirm_key_size(size);
    assert_eq!(action, Action::None);
    assert!(sound);
}

#[test]
fn mouse_opening_singleplayer_does_not_steal_select_world_enter() {
    let mut f = Fixture::new();
    f.world("w1", "World 1");

    assert_eq!(f.click("Singleplayer"), Action::None);
    assert!(matches!(f.title.mode, Mode::Select { .. }));
    assert_eq!(f.title.focused_button, None);

    // Select the row, then press Enter as a keyboard user would.
    f.title.click(240.0, 60.0, (480.0, 262.0));
    let (action, sound) = f.title.confirm_key_size((480.0, 262.0));
    assert_eq!(
        action,
        Action::Play {
            folder: "w1".to_owned()
        }
    );
    assert!(sound);
}

/// Rewrites a test world's `WorldGenSettings` (in level.dat, where `world_gen_settings` falls back).
fn set_world_gen(f: &Fixture, folder: &str, change: impl FnOnce(&mut Tag)) {
    let path = f.title.saves.join(folder).join("level.dat");
    let mut root = crate::save::read_dat(&path).unwrap();
    change(
        root.get_mut("Data")
            .unwrap()
            .get_mut("WorldGenSettings")
            .unwrap(),
    );
    crate::save::write_dat(&path, root).unwrap();
}

pub(super) fn only_world(f: &Fixture) -> WorldEntry {
    let worlds = list_worlds(&f.title.saves);
    assert_eq!(worlds.len(), 1);
    worlds[0].clone()
}

fn storage_world(f: &Fixture, version: i32) {
    crate::save::write_dat(
        &f.title.saves.join("Old/level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String("Old".into())),
                ("version", Tag::Int(version)),
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
            ]),
        )]),
    )
    .unwrap();
}

#[test]
fn mcregion_world_requires_conversion_before_play() {
    for version in [19132, 19133] {
        let mut f = Fixture::new();
        storage_world(&f, version);
        let world = only_world(&f);
        assert!(!world.corrupted);
        f.select();
        let buttons = f.title.buttons(480.0, 262.0);
        let enabled = |id| buttons.iter().find(|b| b.id == id).unwrap().enabled;
        let actions = [10, 13, 15, 14].map(enabled);
        let [play, edit, recreate, delete] = actions;
        println!("storage-actions {version} {play} {edit} {recreate} {delete}");
        let anvil = version == 19133;
        assert_eq!(actions, [anvil, anvil, anvil, true]);
        if !anvil {
            let info = world_info(&world);
            assert_eq!(info.plain(), "Must be converted!");
            assert_eq!(info.spans[0].style.color, Some(crate::text::RED));
            assert_eq!(f.title.play(world), Action::None);
            assert!(matches!(f.title.mode, Mode::Select { .. }));
        }
    }
}

#[test]
fn mcregion_restore_returns_to_the_selector_or_request_origin() {
    for requested in [false, true] {
        let mut f = Fixture::new();
        storage_world(&f, 19132);
        let dir = f.title.saves.join("Old");
        let file = dir.join("level.dat");
        let saved = fs::read(&file).unwrap();
        fs::rename(&file, dir.join("level.dat_old")).unwrap();
        fs::write(&file, b"truncated").unwrap();
        if requested {
            assert!(f.title.ask_world_request("Old", "Clock Mod".into()));
            assert_eq!(f.click("Yes"), Action::None);
        } else {
            f.select();
            assert_eq!(f.click("Attempt to Recover"), Action::None);
        }
        f.click("Attempt to Restore");
        f.finish_backup();
        assert!(matches!(
            f.title.mode,
            Mode::Recovered { success: true, .. }
        ));
        assert_eq!(f.click("Continue"), Action::None);
        if requested {
            assert!(matches!(f.title.mode, Mode::Main));
        } else {
            let Mode::Select {
                worlds,
                selected: Some(index),
            } = &f.title.mode
            else {
                panic!("expected the refreshed world list");
            };
            assert!(worlds[*index].manual_conversion);
            assert!(!worlds[*index].can_play());
        }
        assert_eq!(fs::read(file).unwrap(), saved);
    }
}

#[test]
fn a_stable_world_opens_at_once() {
    let mut f = Fixture::new();
    f.world("Plain", "Plain");
    let world = only_world(&f);
    assert_eq!(
        f.title.play(world),
        Action::Play {
            folder: "Plain".into()
        }
    );
}

#[test]
fn a_customized_world_asks_for_a_backup_before_it_opens() {
    let mut f = Fixture::new();
    f.world("Custom", "Custom");
    set_world_gen(&f, "Custom", |settings| {
        if let Tag::Compound(map) = settings {
            map.insert(
                "legacy_custom_options".into(),
                Tag::String("{\"seaLevel\":63}".into()),
            );
        }
    });
    let world = only_world(&f);
    assert_eq!(f.title.play(world), Action::None);
    assert!(matches!(
        f.title.mode,
        Mode::BackupBeforeUpgrade {
            downgrade: None,
            stem: Some(StemIssue::Customized),
            ..
        }
    ));
    // The narrator reads the question on the screen, then its warning.
    let narrated = f.title.narration().unwrap().title;
    assert!(narrated.starts_with("Customized worlds are no longer supported"));
    assert!(narrated.ends_with("We're sorry for the inconvenience!"));
    // BackupConfirmScreen: Create Backup and Load, I Know What I'm Doing!, Cancel.
    assert_eq!(
        f.click("I Know What I'm Doing!"),
        Action::Play {
            folder: "Custom".into()
        }
    );
}

fn make_experimental(settings: &mut Tag) {
    let nether = Tag::compound([
        ("type", Tag::String("minecraft:the_nether".into())),
        (
            "generator",
            Tag::compound([
                ("type", Tag::String("minecraft:noise".into())),
                ("settings", Tag::String("minecraft:nether".into())),
                (
                    "biome_source",
                    Tag::compound([("type", Tag::String("minecraft:fixed".into()))]),
                ),
            ]),
        ),
    ]);
    if let Some(Tag::Compound(dims)) = settings.get_mut("dimensions") {
        dims.insert("minecraft:the_nether".into(), nether);
    }
}

#[test]
fn an_experimental_world_opens_at_once_with_the_warning_switched_off() {
    let mut f = Fixture::new();
    f.world("Exp", "Exp");
    set_world_gen(&f, "Exp", make_experimental);
    f.title.skip_experimental_warning = true;
    let world = only_world(&f);
    assert_eq!(
        f.title.play(world),
        Action::Play {
            folder: "Exp".into()
        }
    );
    assert!(!matches!(f.title.mode, Mode::BackupBeforeUpgrade { .. }));
}

#[test]
fn switching_the_experimental_warning_off_keeps_the_customized_question() {
    let mut f = Fixture::new();
    f.world("Custom", "Custom");
    set_world_gen(&f, "Custom", |settings| {
        if let Tag::Compound(map) = settings {
            map.insert(
                "legacy_custom_options".into(),
                Tag::String("{\"seaLevel\":63}".into()),
            );
        }
    });
    f.title.skip_experimental_warning = true;
    let world = only_world(&f);
    assert_eq!(f.title.play(world), Action::None);
    assert!(matches!(
        f.title.mode,
        Mode::BackupBeforeUpgrade {
            stem: Some(StemIssue::Customized),
            ..
        }
    ));
}

#[test]
fn the_experimental_warning_is_on_by_default() {
    // Not toggled here: the switch is process-wide and other tests build titles in parallel.
    assert!(!Fixture::new().title.skip_experimental_warning);
}

#[test]
fn an_experimental_world_is_backed_up_then_opened_without_asking_again() {
    let mut f = Fixture::new();
    f.world("Exp", "Exp");
    set_world_gen(&f, "Exp", |settings| {
        let nether = Tag::compound([
            ("type", Tag::String("minecraft:the_nether".into())),
            (
                "generator",
                Tag::compound([
                    ("type", Tag::String("minecraft:noise".into())),
                    ("settings", Tag::String("minecraft:nether".into())),
                    (
                        "biome_source",
                        Tag::compound([("type", Tag::String("minecraft:fixed".into()))]),
                    ),
                ]),
            ),
        ]);
        if let Some(Tag::Compound(dims)) = settings.get_mut("dimensions") {
            dims.insert("minecraft:the_nether".into(), nether);
        }
    });
    let world = only_world(&f);
    assert_eq!(f.title.play(world), Action::None);
    assert!(matches!(
        f.title.mode,
        Mode::BackupBeforeUpgrade {
            stem: Some(StemIssue::Experimental),
            ..
        }
    ));
    f.click("Create Backup and Load");
    assert!(matches!(f.title.mode, Mode::Backup { .. }));
    f.finish_backup();
    // The backup was the question's answer: the world opens next.
    assert_eq!(f.title.take_open_request().as_deref(), Some("Exp"));
    assert_eq!(fs::read_dir(f.root.join("backups")).unwrap().count(), 1);
}

#[test]
fn low_disk_space_asks_to_continue_or_go_back() {
    let mut f = Fixture::new();
    f.world("Tight", "Tight");
    let world = only_world(&f);
    f.title.mode = Mode::LowDiskSpace {
        world: world.clone(),
    };
    let labels: Vec<String> = f
        .title
        .buttons(480.0, 262.0)
        .into_iter()
        .map(|b| b.label)
        .collect();
    assert_eq!(labels, ["Continue", "Back"]);
    assert_eq!(f.click("Back"), Action::None);
    assert!(matches!(f.title.mode, Mode::Select { .. }));
    f.title.mode = Mode::LowDiskSpace { world };
    assert_eq!(
        f.click("Continue"),
        Action::Play {
            folder: "Tight".into()
        }
    );
}

/// `WorldOpenFlows.confirmWorldCreation`: Re-Create of a world with an experiment on asks
/// before creating it (No goes back to Create New World, Yes creates it); a fresh world with
/// the same experiment skips the question (`skipWarning`, stable registries).
#[test]
fn recreating_a_world_with_experiments_asks_before_creating_it() {
    let mut f = Fixture::new();
    let pack = f.root.join("data/minecraft/datapacks/trade_rebalance");
    fs::create_dir_all(&pack).unwrap();
    fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"t"},"features":{"enabled":["minecraft:trade_rebalance"]}}"#,
    )
    .unwrap();
    let strings =
        |ids: &[&str]| Tag::List(ids.iter().map(|id| Tag::String((*id).into())).collect());
    crate::save::write_dat(
        &f.title.saves.join("Exp").join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String("Exp".into())),
                ("version", Tag::Int(19133)),
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("GameType", Tag::Int(1)),
                (
                    "WorldGenSettings",
                    Tag::compound([("seed", Tag::Long(123456))]),
                ),
                (
                    "enabled_features",
                    strings(&["minecraft:vanilla", "minecraft:trade_rebalance"]),
                ),
                (
                    "DataPacks",
                    Tag::compound([
                        ("Enabled", strings(&["vanilla", "trade_rebalance"])),
                        ("Disabled", strings(&[])),
                    ]),
                ),
            ]),
        )]),
    )
    .unwrap();
    f.select();
    f.click("Re-Create");
    assert!(matches!(f.title.mode, Mode::Create { .. }));
    assert_eq!(f.click("Create New World"), Action::None);
    assert!(matches!(f.title.mode, Mode::ConfirmCreation { .. }));
    let labels: Vec<String> = (f.title.buttons(480.0, 262.0).into_iter())
        .map(|b| b.label)
        .collect();
    assert_eq!(labels, ["Yes", "No"]);
    assert_eq!(f.click("No"), Action::None);
    assert!(matches!(f.title.mode, Mode::Create { .. }));
    assert_eq!(f.click("Create New World"), Action::None);
    let Action::Create { name, options, .. } = f.click("Yes") else {
        panic!("Yes creates the world")
    };
    assert_eq!(name, "Exp");
    assert!(options.data_packs.iter().any(|id| id == "trade_rebalance"));

    // A fresh world with the same experiment is created without the question.
    f.title.set_mode(Mode::Main);
    f.title.enter_singleplayer();
    f.title.create_recreated = false;
    let mut fresh = f.title.new_world();
    if let Mode::Create { options, .. } = &mut fresh {
        options.data_packs = vec!["vanilla".into(), "trade_rebalance".into()];
    }
    f.title.set_mode(fresh);
    assert!(matches!(f.click("Create New World"), Action::Create { .. }));
}

/// `lifecycleFromRegistries`: a fresh world whose data pack brings a world registry entry (a
/// biome) is experimental and asks even though it was not re-created; a pack with only
/// functions leaves the registries stable and the world is created at once.
#[test]
fn a_fresh_world_with_a_worldgen_data_pack_asks_before_creating_it() {
    let mut f = Fixture::new();
    let packs = f.root.join("new-world-packs");
    let pack = |name: &str, file: &str| {
        let dir = packs.join(name);
        fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
        fs::write(dir.join("pack.mcmeta"), r#"{"pack":{"description":"t"}}"#).unwrap();
        fs::write(dir.join(file), "{}").unwrap();
    };
    pack("biomes", "data/example/worldgen/biome/glade.json");
    pack("functions", "data/example/function/hello.mcfunction");
    let create_with = |f: &mut Fixture, pack: &str| {
        f.title.set_mode(Mode::Main);
        f.title.enter_singleplayer();
        let mut fresh = f.title.new_world();
        if let Mode::Create { options, .. } = &mut fresh {
            options.pack_dir = Some(packs.clone());
            options.data_packs = vec!["vanilla".into(), format!("file/{pack}")];
        }
        f.title.set_mode(fresh);
        f.click("Create New World")
    };
    assert!(matches!(
        create_with(&mut f, "functions"),
        Action::Create { .. }
    ));
    assert_eq!(create_with(&mut f, "biomes"), Action::None);
    assert!(matches!(f.title.mode, Mode::ConfirmCreation { .. }));
    assert!(matches!(f.click("Yes"), Action::Create { .. }));
}

/// `WorldDimensions.bake`: creation judges the dimensions it will use, so a restored or edited
/// preset with an extra dimension asks, while the stock Overworld, Nether and End do not.
#[test]
fn a_world_whose_preset_adds_a_dimension_asks_before_creating_it() {
    let mut f = Fixture::new();
    let create_with = |f: &mut Fixture, extra: bool| {
        f.title.set_mode(Mode::Main);
        f.title.enter_singleplayer();
        let mut fresh = f.title.new_world();
        if let Mode::Create { options, .. } = &mut fresh {
            let mut dimensions = options.editor_dimensions().expect("default dimensions");
            if extra {
                let overworld = dimensions.get("minecraft:overworld").unwrap().clone();
                let Tag::Compound(stems) = &mut dimensions else {
                    panic!("dimensions are a compound")
                };
                stems.insert("example:moon".into(), overworld);
            }
            options.preset_dimensions = Some(dimensions);
        }
        f.title.set_mode(fresh);
        f.click("Create New World")
    };
    assert!(matches!(create_with(&mut f, false), Action::Create { .. }));
    assert_eq!(create_with(&mut f, true), Action::None);
    assert!(matches!(f.title.mode, Mode::ConfirmCreation { .. }));
}

/// `REGISTRATION_INFO_CACHE`: a registry entry counts for the highest selected pack that has
/// it, so a world pack's biome hidden under a vanilla feature pack's copy creates at once, and
/// the same biome on top asks.
#[test]
fn the_highest_pack_decides_whether_a_registry_entry_is_experimental() {
    let mut f = Fixture::new();
    let biome = "data/example/worldgen/biome/glade.json";
    let feature = f.root.join("data/minecraft/datapacks/trade_rebalance");
    fs::create_dir_all(feature.join(biome).parent().unwrap()).unwrap();
    fs::write(
        feature.join("pack.mcmeta"),
        r#"{"pack":{"description":"t"},"features":{"enabled":["minecraft:trade_rebalance"]}}"#,
    )
    .unwrap();
    fs::write(feature.join(biome), "{}").unwrap();
    let packs = f.root.join("new-world-packs");
    let world_pack = packs.join("biomes");
    fs::create_dir_all(world_pack.join(biome).parent().unwrap()).unwrap();
    fs::write(
        world_pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"t"}}"#,
    )
    .unwrap();
    fs::write(world_pack.join(biome), "{}").unwrap();
    let create_with = |f: &mut Fixture, order: [&str; 3]| {
        f.title.set_mode(Mode::Main);
        f.title.enter_singleplayer();
        let mut fresh = f.title.new_world();
        if let Mode::Create { options, .. } = &mut fresh {
            options.pack_dir = Some(packs.clone());
            options.data_packs = order.iter().map(|id| (*id).to_string()).collect();
        }
        f.title.set_mode(fresh);
        f.click("Create New World")
    };
    assert!(matches!(
        create_with(&mut f, ["vanilla", "file/biomes", "trade_rebalance"]),
        Action::Create { .. }
    ));
    assert_eq!(
        create_with(&mut f, ["vanilla", "trade_rebalance", "file/biomes"]),
        Action::None
    );
    assert!(matches!(f.title.mode, Mode::ConfirmCreation { .. }));
}

#[test]
fn a_world_opened_by_name_with_unreadable_level_data_shows_the_recovery_screen() {
    let mut f = Fixture::new();
    // No such world yet: it opens (and is made) as usual.
    assert!(!f.title.open_recover("Fresh"));
    f.world("Fine", "Fine");
    assert!(!f.title.open_recover("Fine"));
    assert!(matches!(f.title.mode, Mode::Main));
    f.world("Broken", "Broken");
    f.world("Broken", "Broken");
    fs::write(f.title.saves.join("Broken/level.dat"), b"truncated").unwrap();
    assert!(f.title.open_recover("Broken"));
    let Mode::Recover { world, issues } = &f.title.mode else {
        panic!("expected the recovery screen, got {:?}", f.title.mode);
    };
    assert_eq!(world.folder, "Broken");
    assert!(matches!(
        issues[0],
        Some(crate::save::DatIssue::Unreadable(_))
    ));
    assert_eq!(issues[1], None);
}

fn old_entity_chunk(f: &Fixture, folder: &str) -> PathBuf {
    use {
        horizon_core::nbt::{Limits, NamedTag},
        horizon_world::{
            compression::Compression,
            region::{ChunkRecord, RegionFile},
        },
    };
    let file = f
        .title
        .saves
        .join(folder)
        .join("dimensions/minecraft/overworld/entities/r.0.0.mca");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let tag = Tag::compound([
        ("DataVersion", Tag::Int(4000)),
        ("Position", Tag::IntArray(vec![0, 0])),
        ("Entities", Tag::List(vec![])),
    ]);
    let record = ChunkRecord::from_nbt(
        &NamedTag {
            name: "".into(),
            tag,
        },
        Compression::Zlib,
        1,
        Limits::default(),
    )
    .unwrap();
    RegionFile::open_writable(&file, true)
        .unwrap()
        .write(horizon_core::position::ChunkPos::new(0, 0), &record)
        .unwrap();
    file
}

fn chunk_version(file: &Path) -> i32 {
    use {horizon_core::nbt::Limits, horizon_world::region::RegionFile};
    let record = RegionFile::open(file)
        .unwrap()
        .read(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap()
        .unwrap();
    let root = record.nbt(Limits::default()).unwrap();
    match root.tag.get("DataVersion") {
        Some(Tag::Int(v)) => *v,
        _ => -1,
    }
}

fn wait_while_optimizing(f: &mut Fixture) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while matches!(f.title.mode, Mode::Optimize { .. }) {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
        f.title.poll_backup();
    }
}

#[test]
fn optimize_question_cancel_returns_to_the_edit_screen_with_its_name() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    f.click("Edit");
    let Mode::Edit { name, .. } = &mut f.title.mode else {
        panic!("edit screen")
    };
    *name = "Typed".into();
    f.click("Optimize World");
    let buttons = f.title.buttons(480.0, 262.0);
    assert_eq!(
        buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(),
        [
            "Create Backup and Optimize",
            "I Know What I'm Doing!",
            "Cancel"
        ]
    );
    f.title.message_lines.set(3);
    // BackupConfirmScreen.init: 100 + (3 + 1) * 9 under the text.
    assert_eq!(f.title.buttons(480.0, 262.0)[0].y, 136.0);
    f.click("Cancel");
    let Mode::Edit { name, .. } = &f.title.mode else {
        panic!("edit screen")
    };
    assert_eq!(name, "Typed");
}

#[test]
fn optimizing_without_a_backup_upgrades_chunks_and_returns_to_the_list() {
    let mut f = Fixture::new();
    f.world("World", "World");
    let file = old_entity_chunk(&f, "World");
    f.select();
    f.click("Edit");
    f.click("Optimize World");
    f.title.erase_check.set([100.0, 50.0, 100.0, 17.0]);
    assert_eq!(
        f.title.click(110.0, 55.0, (480.0, 262.0)),
        (Action::None, true)
    );
    assert!(matches!(
        f.title.mode,
        Mode::OptimizeConfirm {
            erase_cache: true,
            ..
        }
    ));
    f.click("I Know What I'm Doing!");
    assert!(matches!(f.title.mode, Mode::Optimize { .. }));
    // Nothing but a press stops it: no pad button either.
    assert!(
        f.title
            .buttons(427.0, 240.0)
            .iter()
            .all(|b| b.action.is_none())
    );
    // OptimizeWorldScreen ignores Escape.
    f.title.escape();
    wait_while_optimizing(&mut f);
    assert!(matches!(
        f.title.mode,
        Mode::Select {
            selected: Some(0),
            ..
        }
    ));
    assert!(f.title.optimize.is_none());
    assert_eq!(chunk_version(&file), horizon_world::WORLD_DATA_VERSION);
}

#[test]
fn optimize_refuses_a_world_locked_after_selection() {
    for action in ["Create Backup and Optimize", "I Know What I'm Doing!"] {
        let mut f = Fixture::new();
        f.world("World", "World");
        let file = old_entity_chunk(&f, "World");
        let before = fs::read(&file).unwrap();
        f.select();
        f.click("Edit");
        f.click("Optimize World");
        let _lock = crate::save::SessionLock::acquire(&f.title.saves.join("World")).unwrap();
        f.click(action);
        assert!(matches!(f.title.mode, Mode::Error { .. }));
        assert!(f.title.backup.is_none());
        assert!(f.title.optimize.is_none());
        assert_eq!(fs::read(&file).unwrap(), before);
    }
}

#[test]
fn optimizing_after_a_backup_starts_when_the_backup_is_done() {
    let mut f = Fixture::new();
    f.world("World", "World");
    let file = old_entity_chunk(&f, "World");
    let before = fs::read(&file).unwrap();
    f.select();
    f.click("Edit");
    f.click("Optimize World");
    f.click("Create Backup and Optimize");
    assert!(matches!(f.title.mode, Mode::Backup { .. }));
    let dir = f.title.saves.join("World");
    assert!(crate::save::SessionLock::is_locked(&dir));
    f.finish_backup();
    assert!(matches!(f.title.mode, Mode::Optimize { .. }));
    assert!(crate::save::SessionLock::is_locked(&dir));
    assert!(matches!(
        f.title.pending_toast,
        Some(WorldToast::Created { .. })
    ));
    let archive = fs::read_dir(f.root.join("backups"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut zip = zip::ZipArchive::new(fs::File::open(archive).unwrap()).unwrap();
    let mut saved = Vec::new();
    std::io::Read::read_to_end(
        &mut zip
            .by_name("World/dimensions/minecraft/overworld/entities/r.0.0.mca")
            .unwrap(),
        &mut saved,
    )
    .unwrap();
    assert_eq!(saved, before);
    wait_while_optimizing(&mut f);
    assert!(!crate::save::SessionLock::is_locked(&dir));
    assert_eq!(chunk_version(&file), horizon_world::WORLD_DATA_VERSION);
}

fn optimizing_world() -> Fixture {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.select();
    f.click("Edit");
    f.click("Optimize World");
    f.click("I Know What I'm Doing!");
    assert!(matches!(f.title.mode, Mode::Optimize { .. }));
    f
}

#[test]
fn cancel_stops_the_optimization() {
    let mut f = optimizing_world();
    assert_eq!(f.title.buttons(480.0, 262.0)[0].y, 65.0 + 150.0);
    f.click("Cancel");
    assert!(matches!(f.title.mode, Mode::Select { .. }));
    assert!(f.title.optimize.is_none());
    assert!(!crate::save::SessionLock::is_locked(
        &f.title.saves.join("World")
    ));
}

#[test]
fn vetoing_the_return_keeps_the_optimizer_and_lock_until_exit() {
    let mut f = optimizing_world();
    let world = f.title.saves.join("World");
    f.title.gated = true;
    f.click("Cancel");
    let (_, pending) = f.title.take_requested().expect("return to world list");
    f.title.reject_requested(pending);
    assert!(matches!(f.title.mode, Mode::Optimize { .. }));
    assert!(f.title.optimize.is_some());
    assert!(SessionLock::is_locked(&world));

    f.click("Cancel");
    let (mode, pending) = f.title.take_requested().expect("retry");
    f.title.apply_requested(mode, pending);
    assert!(f.title.optimize.is_none());
    assert!(!SessionLock::is_locked(&world));
    let Mode::Select {
        worlds,
        selected: Some(i),
    } = &f.title.mode
    else {
        panic!("expected the optimized world to be selected");
    };
    assert_eq!(worlds[*i].folder, "World");
    assert!(!worlds[*i].locked);
}

#[test]
fn a_world_that_needs_file_fixing_cannot_be_optimized() {
    let mut f = Fixture::new();
    f.world("World", "World");
    let path = f.title.saves.join("World/level.dat");
    f.select();
    f.click("Edit");
    // SelectWorldScreen only enables Edit for a world that needs no file
    // fixing (`LevelSummary.canEdit`), so the data goes stale while the
    // edit screen is open.
    let mut root = crate::save::read_dat(&path).unwrap();
    if let Some(Tag::Compound(data)) = root.get_mut("Data") {
        data.insert("DataVersion".into(), Tag::Int(3000));
    }
    crate::save::write_dat(&path, root).unwrap();
    f.click("Optimize World");
    f.click("I Know What I'm Doing!");
    // `OptimizeWorldScreen.create` returns null: `setScreen(null)`.
    assert!(matches!(f.title.mode, Mode::Main));
    assert!(f.title.optimize.is_none());
}

#[test]
fn a_finished_optimization_stamps_the_level_data() {
    let mut f = Fixture::new();
    f.world("World", "World");
    let path = f.title.saves.join("World/level.dat");
    let mut root = crate::save::read_dat(&path).unwrap();
    if let Some(Tag::Compound(data)) = root.get_mut("Data") {
        data.insert("DataVersion".into(), Tag::Int(4950));
    }
    crate::save::write_dat(&path, root).unwrap();
    f.select();
    f.click("Edit");
    f.click("Optimize World");
    f.click("I Know What I'm Doing!");
    wait_while_optimizing(&mut f);
    let root = crate::save::read_dat(&path).unwrap();
    let version = root.get("Data").and_then(|d| d.get("DataVersion"));
    assert!(matches!(version, Some(Tag::Int(v)) if *v == horizon_world::WORLD_DATA_VERSION));
}

/// `AbstractButton.extractDefaultLabel`: a label too wide for its button is
/// slid inside it, not drawn centred over the buttons beside it (`so_so`'s
/// 590 px World Type label on Create World, `hi_in`'s Join Server).
#[test]
fn a_button_label_wider_than_its_button_stays_inside_it() {
    let atlas = atlas();
    let mut b = Button {
        x: 100.0,
        y: 40.0,
        w: 100.0,
        label: "Create Backup and Load the World Anyway".into(),
        label_key: None,
        enabled: true,
        id: 40,
        agent_id: None,
        icon: None,
        trailing: None,
        action: None,
    };
    assert!(HudBatch::text_width(&atlas, &b.label) > b.w - 4.0);
    let mut batch = HudBatch::scratch([640, 480]);
    b.draw_label(&mut batch, &atlas, u32::MAX);
    assert!(!batch.vertices.is_empty());
    for v in &batch.vertices {
        assert!(
            (b.x + 2.0..=b.x + b.w - 2.0).contains(&v.pos[0])
                && (b.y..=b.y + 20.0).contains(&v.pos[1]),
            "label vertex {:?} outside the button",
            v.pos
        );
    }
    // A label that fits is centred in the button, as `centered_left` does.
    b.label = "Done".into();
    let width = HudBatch::text_width(&atlas, &b.label);
    let mut batch = HudBatch::scratch([640, 480]);
    b.draw_label(&mut batch, &atlas, u32::MAX);
    let lo = batch
        .vertices
        .iter()
        .map(|v| v.pos[0])
        .fold(f32::INFINITY, f32::min);
    assert!(
        (lo - (b.x + 2.0 + (b.w - 4.0) / 2.0 - (width / 2.0).floor())).abs() < 0.001,
        "a fitting label starts at {lo}"
    );
}

#[test]
fn the_single_biome_preset_is_customized_into_the_generator() {
    let mut f = Fixture::new();
    fs::create_dir_all(f.root.join("worldgen")).unwrap();
    fs::write(
        f.root.join("worldgen/biomes.json"),
        r#"{"minecraft:jungle":{},"minecraft:plains":{},"minecraft:badlands":{}}"#,
    )
    .unwrap();
    f.click("Singleplayer");
    let size = (480.0, 262.0);
    let labels = |f: &Fixture| -> Vec<(String, f32, f32, bool)> {
        f.title
            .buttons(size.0, size.1)
            .into_iter()
            .map(|b| (b.label, b.x, b.y, b.enabled))
            .collect()
    };
    // The World tab: World Type and Customize (PresetEditor.EDITORS has a
    // screen for the flat and the single-biome presets only).
    f.title.click(54.0 + 124.0 + 10.0, 10.0, size);
    let world = labels(&f);
    let customize = world[1].clone();
    assert!(!customize.3);
    let cycle = (world[0].1 + 10.0, world[0].2 + 10.0);
    f.title.click(cycle.0, cycle.1, size);
    assert!(labels(&f)[1].3, "flat worlds have CreateFlatWorldScreen");
    for _ in 0..3 {
        f.title.click(cycle.0, cycle.1, size);
    }
    let Mode::Create { options, .. } = &f.title.mode else {
        panic!()
    };
    assert_eq!(
        options.world_type,
        crate::save::WorldPreset::SingleBiomeSurface
    );
    assert!(labels(&f)[1].3, "single biome has CreateBuffetWorldScreen");
    // Customize opens the biome screen over the worlds' registry data.
    let (action, sound) = f.title.click(customize.1 + 10.0, customize.2 + 10.0, size);
    assert!(sound && action == Action::None);
    let Mode::CreateBuffet { buffet, .. } = &f.title.mode else {
        panic!("{:?}", f.title.mode)
    };
    // Badlands, Jungle and Plains, by name; the preset's own biome is picked.
    assert_eq!(buffet.rows().len(), 3);
    assert_eq!(buffet.selected(), Some(2));
    // A press on the list's second row (rows are 20 high from y 40).
    f.title.click(240.0, 70.0, size);
    let Mode::CreateBuffet { buffet, .. } = &f.title.mode else {
        panic!()
    };
    assert_eq!(buffet.biome, "minecraft:jungle");
    // Done hands it back to Create New World, which writes it as the
    // overworld's fixed biome source.
    let done = f
        .title
        .buttons(size.0, size.1)
        .into_iter()
        .find(|b| b.id == 80)
        .unwrap();
    assert!(done.enabled);
    f.title.click(done.x + 10.0, done.y + 10.0, size);
    let Mode::Create { options, .. } = &f.title.mode else {
        panic!("{:?}", f.title.mode)
    };
    assert_eq!(options.single_biome, "minecraft:jungle");
    let Action::Create { options, .. } = f.title.create_action() else {
        panic!()
    };
    let dir = f.root.join("single_biome");
    crate::save::write_world_gen_settings_with(
        &dir,
        1,
        options.world_gen(),
        None,
        options.single_biome(),
        None,
    )
    .unwrap();
    let settings = crate::save::world_gen_settings(&dir).unwrap();
    let generator = settings
        .get("dimensions")
        .and_then(|d| d.get("minecraft:overworld"))
        .and_then(|o| o.get("generator"))
        .cloned()
        .unwrap();
    assert_eq!(
        crate::save::text(generator.get("biome_source").and_then(|s| s.get("biome"))),
        Some("minecraft:jungle".to_owned())
    );
    assert_eq!(
        crate::save::WorldGen::read(&dir).map(|g| g.preset),
        Some(crate::save::WorldPreset::SingleBiomeSurface)
    );
    // Re-Create starts the screen on the world's own biome.
    let options = WorldOptions::of_world(
        &crate::save::Level::read(&dir).unwrap_or_default(),
        false,
        &dir,
        crate::gamerules::rule_registry(),
    );
    assert_eq!(options.single_biome, "minecraft:jungle");
}

#[test]
fn the_single_biome_screen_cancels_and_filters_without_choosing() {
    let mut f = Fixture::new();
    fs::create_dir_all(f.root.join("worldgen")).unwrap();
    fs::write(
        f.root.join("worldgen/biomes.json"),
        r#"{"minecraft:jungle":{},"minecraft:plains":{},"minecraft:badlands":{}}"#,
    )
    .unwrap();
    f.click("Singleplayer");
    let size = (480.0, 262.0);
    f.title.click(54.0 + 124.0 + 10.0, 10.0, size);
    let cycle = (labels_at(&f).0, labels_at(&f).1 + 10.0);
    for _ in 0..4 {
        f.title.click(cycle.0, cycle.1, size);
    }
    let customize = labels_at(&f).2;
    f.title.click(customize.0, customize.1, size);
    // The search box narrows the rows, and a query that hides the chosen
    // biome leaves Done disabled until a row is picked.
    f.title.click(240.0, 32.0, size);
    f.title.type_text("jung");
    let Mode::CreateBuffet { buffet, .. } = &f.title.mode else {
        panic!()
    };
    assert_eq!(buffet.rows().len(), 1);
    assert_eq!(buffet.selected(), None);
    let done = f
        .title
        .buttons(size.0, size.1)
        .into_iter()
        .find(|b| b.id == 80)
        .unwrap();
    assert!(!done.enabled);
    // Cancel keeps the preset's own biome (plains).
    let cancel = f
        .title
        .buttons(size.0, size.1)
        .into_iter()
        .find(|b| b.id == 81)
        .unwrap();
    f.title.click(cancel.x + 10.0, cancel.y + 10.0, size);
    let Mode::Create { options, .. } = &f.title.mode else {
        panic!("{:?}", f.title.mode)
    };
    assert_eq!(options.single_biome, "minecraft:plains");
}

/// The World tab's (World Type x, y; Customize centre) for a Create screen.
fn labels_at(f: &Fixture) -> (f32, f32, (f32, f32)) {
    let buttons = f.title.buttons(480.0, 262.0);
    let customize = &buttons[1];
    (
        buttons[0].x + 10.0,
        buttons[0].y,
        (customize.x + 10.0, customize.y + 10.0),
    )
}

/// A button with an icon at its right end (`SpriteIconButton.TextAndIcon`, the
/// Music & Sounds button of the Accessibility screen): `extractContents` gives
/// the label `left = x + 2` and `right = x + width - spriteWidth - 4`.
mod text_and_icon {
    use super::*;

    fn button(label: &str, icon: Option<(&'static str, f32)>) -> Button {
        Button {
            x: 30.0,
            y: 40.0,
            w: 150.0,
            label: label.into(),
            label_key: None,
            enabled: true,
            id: 0,
            agent_id: None,
            icon: None,
            trailing: icon,
            action: None,
        }
    }
    /// The x of every vertex of the label's text.
    fn xs(batch: &HudBatch) -> Vec<f32> {
        batch
            .vertices
            .iter()
            .filter(|v| v.text == 1)
            .map(|v| v.pos[0])
            .collect()
    }
    /// The first `n` letters of a text with no repeating pattern.
    fn label(n: usize) -> String {
        "Bezpostrzydnie połōnczynie Direct Connection Join Server"
            .chars()
            .take(n)
            .collect()
    }
    fn width(atlas: &HudAtlas, label: &str) -> i32 {
        HudBatch::text_width(atlas, label).ceil() as i32
    }

    /// A label that fits beside the icon but, centred on the button, would end
    /// under it (`Settings sa Aksesibilidad...` in `fil_ph`, and about 40 other
    /// languages) is moved left until it ends where the icon's room begins:
    /// `Mth.clamp(centerX, left + lineWidth / 2, right - lineWidth / 2)` in
    /// `defaultScrollingHelper`. It does not scroll. The same label in a plain
    /// button stays centred.
    #[test]
    fn a_label_that_fits_beside_the_icon_is_moved_clear_of_it() {
        let atlas = atlas();
        // A 16 px icon: `left = x + 2`, `right = x + 130`, `centerX = x + 75`.
        let (left, right, center) = (32, 30 + 130, 30 + 75);
        // The widest label that fits; `right - width / 2 < centerX` by most.
        let text = (1..60)
            .map(label)
            .rfind(|t| width(&atlas, t) <= right - left)
            .expect("a label that fits");
        let half = width(&atlas, &text) / 2;
        assert!(right - half < center, "{text}: {}", width(&atlas, &text));
        let drawn_from = |from: i32| {
            let mut batch = HudBatch::scratch([640, 480]);
            batch.text(&atlas, &text, from as f32, 46.0, u32::MAX, true);
            xs(&batch)
        };
        let draw = |b: &Button, now_ms: i64| {
            let mut batch = HudBatch::scratch([640, 480]);
            b.draw_label_at(&mut batch, &atlas, u32::MAX, now_ms);
            xs(&batch)
        };
        let b = button(&text, Some(("icon/music_notes", 16.0)));
        // Vanilla: `textX = right - width / 2`, drawn from `textX - width / 2`.
        assert!(draw(&b, 0) == drawn_from(right - half - half), "{text}");
        for now_ms in [700, 1500, 31_337] {
            assert!(draw(&b, now_ms) == draw(&b, 0), "it scrolls at {now_ms}");
        }
        let plain = button(&text, None);
        assert!(draw(&plain, 0) == drawn_from(center - half), "plain {text}");
    }

    /// A label wider than the room beside the icon scrolls inside
    /// `x + 2 ..= x + width - spriteWidth - 4`, never under the icon.
    #[test]
    fn a_label_wider_than_the_room_beside_the_icon_scrolls_clear_of_it() {
        let atlas = atlas();
        let text = label(40);
        let b = button(&text, Some(("icon/music_notes", 16.0)));
        assert!(width(&atlas, &text) > 130 - 2);
        let mut seen = std::collections::BTreeSet::new();
        for now_ms in (0..40_000).step_by(250) {
            let mut batch = HudBatch::scratch([640, 480]);
            b.draw_label_at(&mut batch, &atlas, u32::MAX, now_ms);
            let xs = xs(&batch);
            assert!(!xs.is_empty());
            for x in &xs {
                assert!(
                    (32.0..=30.0 + 150.0 - 16.0 - 4.0).contains(x),
                    "{x} at {now_ms} ms"
                );
            }
            seen.insert(xs.iter().map(|x| x.to_bits()).collect::<Vec<_>>());
        }
        assert!(seen.len() > 3, "the label hardly moves");
    }
}

/// `MenuTabBar.MenuTabButton.renderLabel`: a tab's label slides inside the
/// tab's box with a 1 px margin when it is wider than the tab (here a window
/// too narrow for the English labels), instead of running into the next tab.
#[test]
fn a_create_world_tab_label_wider_than_its_tab_stays_inside_it() {
    let mut f = Fixture::new();
    f.click("Singleplayer");
    let atlas = atlas();
    // 90 px wide: three 20 px tabs from x = 14, too narrow for "Game".
    let mut batch = HudBatch::scratch([90, 262]);
    f.title
        .draw(&atlas, &mut batch, (0.0, 100.0), true, &mut |_, _| {});
    let labels: Vec<f32> = batch
        .vertices
        .iter()
        .filter(|v| v.text == 1 && v.pos[1] < 24.0)
        .map(|v| v.pos[0])
        .collect();
    assert!(!labels.is_empty());
    let boxes: Vec<(f32, f32)> = (0..3)
        .map(|tab| {
            (
                14.0 + 20.0 * tab as f32 + 1.0,
                14.0 + 20.0 * (tab + 1) as f32 - 1.0,
            )
        })
        .collect();
    for x in &labels {
        assert!(
            boxes.iter().any(|(lo, hi)| (*lo..=*hi).contains(x)),
            "label vertex at {x} is outside every tab's box"
        );
    }
    for (tab, (lo, hi)) in boxes.iter().enumerate() {
        assert!(
            labels.iter().any(|x| (*lo..=*hi).contains(x)),
            "tab {tab} draws no label"
        );
    }
}

/// The ids native mods see for the title's screens (`Mode::id`, the screen
/// hooks' `ScreenView.id`): one per screen, stable across releases.
#[test]
fn the_title_screens_have_their_own_ids() {
    let mut f = Fixture::new();
    assert_eq!(f.title.mode.id(), "title");
    // An empty list opens Create New World (an empty list is why vanilla
    // starts one), a world in it opens the list.
    f.title.enter_singleplayer();
    assert!(matches!(f.title.mode, Mode::Create { .. }));
    assert_eq!(f.title.mode.id(), "world_create");
    f.title.escape();
    assert_eq!(f.title.mode.id(), "title");
    f.world("World", "World");
    f.select();
    assert_eq!(f.title.mode.id(), "world_select");
    f.click("Edit");
    assert_eq!(f.title.mode.id(), "world_edit");
}

/// The multiplayer screens' ids, the ones the title's `Multiplayer` mode
/// passes through.
#[test]
fn the_multiplayer_screens_have_their_own_ids() {
    use crate::multiplayer::Screen as M;
    assert_eq!(
        M::Direct {
            address: String::new()
        }
        .id(),
        "direct_connect"
    );
    assert_eq!(
        M::Edit {
            index: None,
            name: String::new(),
            address: String::new(),
            focus: 0,
            packs: None,
            save_error: false,
        }
        .id(),
        "add_server"
    );
    assert_eq!(
        M::Edit {
            index: Some(0),
            name: String::new(),
            address: String::new(),
            focus: 0,
            packs: None,
            save_error: false,
        }
        .id(),
        "edit_server"
    );
    assert_eq!(
        M::Friend {
            from_title: false,
            code: String::new(),
            relay: String::new(),
            focus: 0,
        }
        .id(),
        "friends_join"
    );
    assert_eq!(
        M::Disconnected {
            title: Default::default(),
            reason: Text::empty(),
            retry: None,
            lines: std::cell::Cell::new(1),
            back: crate::multiplayer::DisconnectBack::ServerList,
            report: None,
            bug_report: None,
        }
        .id(),
        "disconnected"
    );
}

#[test]
fn creation_rules_keep_injected_registry_and_selected_values() {
    use std::sync::Arc;
    let rule = Rule {
        name: "example:enabled".into(),
        category: "example:machines".into(),
        default: Value::Bool(true),
        min: 0,
        max: 0,
    };
    let registry =
        Arc::new(RuleRegistry::with_mod_rules(&["example:machines".into()], &[rule]).unwrap());
    let mut fixture = Fixture::new();
    fixture.title.set_rule_registry(registry.clone());
    fixture.title.enter_singleplayer();
    let Mode::Create { options, .. } = &fixture.title.mode else {
        panic!("creation")
    };
    assert!(Arc::ptr_eq(options.rules.registry(), &registry));
    assert_eq!(
        options.rules.get("example:enabled"),
        Some(Value::Bool(true))
    );
    fixture.title.close_rules(Exit::Apply(vec![(
        "example:enabled".into(),
        Value::Bool(false),
    )]));
    let Action::Create { options, .. } = fixture.title.create_action() else {
        panic!("create")
    };
    assert!(Arc::ptr_eq(options.rules.registry(), &registry));
    assert_eq!(
        options.rules.get("example:enabled"),
        Some(Value::Bool(false))
    );
    let reopened = GameRules::with_registry(registry, &[]);
    assert_eq!(reopened.get("example:enabled"), Some(Value::Bool(true)));
}

#[test]
fn recreate_rules_load_saved_values_and_default_new_rules() {
    use std::sync::Arc;
    let fixture = Fixture::new();
    let dir = fixture.root.join("world");
    let definitions = |names: &[&str]| {
        names
            .iter()
            .map(|name| Rule {
                name: format!("example:{name}"),
                category: "example:machines".into(),
                default: Value::Bool(true),
                min: 0,
                max: 0,
            })
            .collect::<Vec<_>>()
    };
    let old = Arc::new(
        RuleRegistry::with_mod_rules(&["example:machines".into()], &definitions(&["old"])).unwrap(),
    );
    let mut rules = GameRules::with_registry(old, &[]);
    rules.set("example:old", Value::Bool(false));
    rules.save(&dir).unwrap();
    let current = Arc::new(
        RuleRegistry::with_mod_rules(&["example:machines".into()], &definitions(&["old", "new"]))
            .unwrap(),
    );
    let options =
        WorldOptions::of_world(&crate::save::Level::default(), false, &dir, current.clone());
    assert!(Arc::ptr_eq(options.rules.registry(), &current));
    assert_eq!(options.rules.get("example:old"), Some(Value::Bool(false)));
    assert_eq!(options.rules.get("example:new"), Some(Value::Bool(true)));
}

#[test]
fn vanilla_creation_rules_keep_original_nbt_bytes() {
    let mut fixture = Fixture::new();
    fixture
        .title
        .set_rule_registry(std::sync::Arc::new(RuleRegistry::vanilla()));
    fixture.title.enter_singleplayer();
    let Mode::Create { options, .. } = &fixture.title.mode else {
        panic!("creation")
    };
    let encode = |rules: &GameRules| {
        horizon_core::nbt::write_named(&rules.to_nbt(), horizon_core::nbt::Limits::default())
            .unwrap()
    };
    assert_eq!(encode(&options.rules), encode(&GameRules::default()));
}

#[test]
fn late_registry_handoff_preserves_open_creation_edits() {
    let rule = Rule {
        name: "example:enabled".into(),
        category: "example:machines".into(),
        default: Value::Bool(true),
        min: 0,
        max: 0,
    };
    let registry = std::sync::Arc::new(
        RuleRegistry::with_mod_rules(&["example:machines".into()], &[rule]).unwrap(),
    );
    let mut fixture = Fixture::new();
    fixture.title.enter_singleplayer();
    fixture.title.close_rules(Exit::Apply(vec![(
        "minecraft:keep_inventory".into(),
        Value::Bool(true),
    )]));
    fixture.title.set_rule_registry(registry.clone());
    let Action::Create { options, .. } = fixture.title.create_action() else {
        panic!("creation")
    };
    assert!(std::sync::Arc::ptr_eq(options.rules.registry(), &registry));
    assert_eq!(
        options.rules.get("minecraft:keep_inventory"),
        Some(Value::Bool(true))
    );
    assert_eq!(
        options.rules.get("example:enabled"),
        Some(Value::Bool(true))
    );
}

/// `RealmsCreateWorldFlow.createWorld`: the reset screen's Generate New World tile opens
/// Create New World; its Create uploads instead of making a local world.
#[test]
fn a_realms_new_world_uploads_instead_of_creating_locally() {
    let mut f = Fixture::new();
    f.title.mode = Mode::Create {
        name: "New World".into(),
        seed: String::new(),
        creative: false,
        focus: 0,
        options: WorldOptions::default(),
    };
    f.title.realms_create = Some(realms_create_request());
    let action = f.title.create_or_upload();
    assert!(matches!(action, Action::None), "no local world is entered");
    assert!(f.title.realms_create.is_none());
    // Without the account's session the upload cannot start: the failure the service's
    // refusal would show, over the reset screen.
    let Mode::Realms(screen) = &f.title.mode else {
        panic!("the upload is a Realms screen");
    };
    assert!(matches!(
        screen.subscreen,
        crate::realms::SubScreen::Error { .. }
    ));
    assert!(!f.title.saves.join("New World").exists());
    let _ = fs::remove_dir_all(&f.root);
}

/// `CreateWorldScreen.openFresh`'s cancel for the tile: the screen the reset screen was
/// opened from (the configuration screen), not the world list.
#[test]
fn cancelling_a_realms_new_world_returns_to_the_realm() {
    let mut f = Fixture::new();
    f.title.mode = Mode::Create {
        name: "New World".into(),
        seed: String::new(),
        creative: false,
        focus: 0,
        options: WorldOptions::default(),
    };
    f.title.realms_create = Some(realms_create_request());
    f.title.cancel_create();
    let Mode::Realms(screen) = &f.title.mode else {
        panic!("the reset's Realm returns");
    };
    assert!(matches!(
        screen.subscreen,
        crate::realms::SubScreen::Configure { .. }
    ));
    let _ = fs::remove_dir_all(&f.root);
}

fn realms_create_request() -> crate::realms::CreateWorldRequest {
    crate::realms::CreateWorldRequest {
        server: crate::realms::client::RealmServer::default(),
        slot: 1,
        kind: crate::realms::ResetKind::Empty,
        creation: None,
    }
}

/// A gated transition a mod vetoes (`Cancel`) keeps the screen asking: the
/// settlement drops the requested Realms screen, so neither the request nor
/// the Create form's temp pack folder may be consumed before admission.
#[test]
fn a_vetoed_realms_cancel_keeps_the_request_and_the_create_form() {
    let mut f = Fixture::new();
    let pack_dir = f.root.join("temp-data-packs");
    fs::create_dir_all(&pack_dir).unwrap();
    f.title.mode = Mode::Create {
        name: "New World".into(),
        seed: String::new(),
        creative: false,
        focus: 0,
        options: WorldOptions {
            pack_dir: Some(pack_dir.clone()),
            ..WorldOptions::default()
        },
    };
    f.title.realms_create = Some(realms_create_request());
    f.title.gated = true;
    f.title.cancel_create();
    assert!(matches!(f.title.mode, Mode::Create { .. }));
    let (_, pending) = f.title.take_requested().expect("cancel is asked for");
    f.title.reject_requested(pending);
    assert_eq!(f.title.realms_create.as_ref().unwrap().slot, 1);
    assert!(
        pack_dir.exists(),
        "the form's temp folder survives the veto"
    );
    // Asked again and admitted, the cancel runs as before.
    f.title.gated = false;
    f.title.cancel_create();
    assert!(f.title.realms_create.is_none());
    assert!(!pack_dir.exists());
    assert!(matches!(f.title.mode, Mode::Realms(_)));
    let _ = fs::remove_dir_all(&f.root);
}

/// Same for the upload: no worker starts (no Realms screen, no error
/// subscreen) until Realms opens, and the request survives the veto.
#[test]
fn a_vetoed_realms_upload_keeps_the_request_and_starts_no_worker() {
    let mut f = Fixture::new();
    f.title.mode = Mode::Create {
        name: "New World".into(),
        seed: String::new(),
        creative: false,
        focus: 0,
        options: WorldOptions::default(),
    };
    f.title.realms_create = Some(realms_create_request());
    f.title.gated = true;
    assert!(matches!(f.title.create_or_upload(), Action::None));
    assert!(matches!(f.title.mode, Mode::Create { .. }));
    let (_, pending) = f.title.take_requested().expect("Realms is asked for");
    f.title.reject_requested(pending);
    assert_eq!(f.title.realms_create.as_ref().unwrap().slot, 1);
    // Admitted, the upload runs (and fails without a session, as above).
    f.title.gated = false;
    assert!(matches!(f.title.create_or_upload(), Action::None));
    assert!(f.title.realms_create.is_none());
    assert!(matches!(f.title.mode, Mode::Realms(_)));
    let _ = fs::remove_dir_all(&f.root);
}

/// The other direction: the tile's request is installed only once Create
/// opens, so a vetoed Realms -> Create transition leaves a later local
/// creation local.
#[test]
fn a_vetoed_realms_create_transition_installs_no_request() {
    let mut f = Fixture::new();
    f.title.create_return_to_main = true;
    f.title.gated = true;
    let world = f.title.new_world();
    f.title.set_mode_with_pending(
        world,
        Some(PendingRealmsCreate::Install(realms_create_request())),
    );
    assert!(matches!(f.title.mode, Mode::Main));
    let (_, pending) = f.title.take_requested().expect("Create is asked for");
    f.title.reject_requested(pending);
    assert!(f.title.realms_create.is_none());
    assert!(f.title.create_return_to_main);
    // Admitted (ungated), Create opens with the request installed.
    f.title.gated = false;
    let world = f.title.new_world();
    f.title.set_mode_with_pending(
        world,
        Some(PendingRealmsCreate::Install(realms_create_request())),
    );
    assert!(matches!(f.title.mode, Mode::Create { .. }));
    assert_eq!(f.title.realms_create.as_ref().unwrap().slot, 1);
    assert!(!f.title.create_return_to_main);
    let _ = fs::remove_dir_all(&f.root);
}
#[cfg(test)]
mod hidden_features {
    use super::*;
    #[test]
    fn experiments_done_preserves_hidden_selection_when_visible_switch_changes() {
        let mut f = Fixture::new();
        f.enter_create_world_for_packs();
        if let Mode::Create { options, .. } = &mut f.title.mode {
            options.data_packs = vec!["vanilla".into(), "hidden".into(), "visible".into()];
        } else {
            panic!("expected Create mode");
        }
        *f.title.experiments.borrow_mut() = Some(experiments::ExperimentsScreen::new(vec![
            experiments::Flag {
                id: "visible".into(),
                title: Text::literal("Visible"),
                description: Text::literal("Feature fixture"),
                enabled: false,
            },
        ]));
        let atlas = atlas();
        f.title.press_rules(&atlas, (100.0, 240.0), (480.0, 262.0));
        assert!(f.title.experiments.borrow().is_none());
        assert_eq!(
            f.title.creation_packs().map(|(_, ids)| ids),
            Some(vec!["vanilla".to_owned(), "hidden".to_owned()])
        );
    }
}

#[test]
fn create_world_reads_the_seed_as_java_does() {
    let mut fixture = Fixture::new();
    fixture.title.enter_singleplayer();
    for (typed, expected) in [
        // Long.parseLong takes any Unicode decimal digit.
        ("\u{ff11}\u{ff12}\u{ff13}\u{ff14}\u{ff15}", 12345),
        ("\u{0661}\u{0662}\u{0663}", 123),
        // String.trim strips ASCII spaces but keeps U+3000 and U+00A0, so those hash as
        // text: "\u{3000}123".hashCode() and "123\u{a0}".hashCode().
        (" 123 ", 123),
        ("\u{3000}123", 366_120_498),
        ("123\u{a0}", 1_509_550),
    ] {
        let Mode::Create { seed, .. } = &mut fixture.title.mode else {
            panic!("creation")
        };
        *seed = typed.into();
        let Action::Create { seed, .. } = fixture.title.create_action() else {
            panic!("create")
        };
        assert_eq!(seed, Some(expected), "{typed:?}");
    }
}

#[test]
fn native_world_list_and_rename_use_real_metadata() {
    let saves = tempfile::tempdir().unwrap();
    let world = saves.path().join("native");
    let mut level = crate::save::Level {
        name: "Native save".into(),
        ..Default::default()
    };
    level.write_new_native(&world).unwrap();
    let guard = std::fs::read(world.join("level.dat")).unwrap();
    let worlds = super::list_worlds(saves.path());
    assert_eq!(worlds.len(), 1);
    assert_eq!(worlds[0].name, "Native save");
    assert!(!worlds[0].corrupted);
    assert!(worlds[0].can_play());
    let mut title = Title::new(saves.path().to_path_buf(), saves.path(), "");
    title.begin_optimize(worlds[0].clone(), false);
    assert!(matches!(title.mode, Mode::Error { message, return_to, .. }
        if message.contains("native Horizon chunk storage") && matches!(*return_to, Mode::Main)));
    super::world_management::rename(saves.path(), "native", "Renamed").unwrap();
    assert_eq!(super::list_worlds(saves.path())[0].name, "Renamed");
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), guard);
    assert!(!world.join("level.dat_old").exists());
}

#[test]
fn native_world_conversion_journal_refuses_title_open() {
    let saves = tempfile::tempdir().unwrap();
    let world = saves.path().join("converting");
    let mut level = crate::save::Level {
        name: "Converting world".into(),
        ..Default::default()
    };
    level.write(&world).unwrap();
    std::fs::write(world.join(crate::save::CONVERT_JOURNAL), b"native\n").unwrap();

    let mut title = super::Title::new(saves.path().to_path_buf(), saves.path(), "");
    assert!(title.open_recover("converting"));
    assert!(matches!(
        &title.mode,
        super::Mode::Error { message, .. } if message.contains("re-run the conversion")
    ));

    let entry = super::list_worlds(saves.path()).pop().unwrap();
    let action = title.play(entry);
    assert!(matches!(action, super::Action::None));
    assert!(matches!(
        &title.mode,
        super::Mode::Error { message, .. } if message.contains("re-run the conversion")
    ));
}

#[test]
fn conversion_journal_refuses_world_backup_rename_and_icon_reset() {
    let saves = tempfile::tempdir().unwrap();
    let world = saves.path().join("converting");
    let mut level = crate::save::Level {
        name: "Converting world".into(),
        ..Default::default()
    };
    level.write(&world).unwrap();
    let before_level = std::fs::read(world.join("level.dat")).unwrap();
    std::fs::write(world.join("icon.png"), b"png").unwrap();
    std::fs::write(world.join(crate::save::CONVERT_JOURNAL), b"native\n").unwrap();

    let backup_err = super::world_management::backup(saves.path(), "converting")
        .unwrap_err()
        .to_string();
    assert!(backup_err.contains("re-run the conversion"), "{backup_err}");
    assert!(!super::world_management::backups_path(saves.path()).exists());

    let rename_err = super::world_management::rename(saves.path(), "converting", "Renamed")
        .unwrap_err()
        .to_string();
    assert!(rename_err.contains("re-run the conversion"), "{rename_err}");
    assert_eq!(
        std::fs::read(world.join("level.dat")).unwrap(),
        before_level
    );

    let icon_err = super::world_management::reset_icon(saves.path(), "converting")
        .unwrap_err()
        .to_string();
    assert!(icon_err.contains("re-run the conversion"), "{icon_err}");
    assert_eq!(std::fs::read(world.join("icon.png")).unwrap(), b"png");

    let _lock = crate::save::SessionLock::acquire(&world).unwrap();
    for error in [
        super::world_management::backup(saves.path(), "converting").unwrap_err(),
        super::world_management::rename(saves.path(), "converting", "Renamed").unwrap_err(),
        super::world_management::reset_icon(saves.path(), "converting").unwrap_err(),
    ] {
        assert!(error.to_string().contains("already open"), "{error}");
    }
}

#[test]
fn native_world_optimize_is_refused_before_its_backup() {
    let mut f = Fixture::new();
    crate::save::Level {
        name: "Native".into(),
        ..Default::default()
    }
    .write_new_native(&f.title.saves.join("Native"))
    .unwrap();
    f.select();
    f.click("Edit");
    f.click("Optimize World");
    f.click("Create Backup and Optimize");
    assert!(matches!(&f.title.mode, Mode::Error { message, .. }
        if message.contains("native Horizon chunk storage")));
    assert!(f.title.backup.is_none());
    assert!(f.title.optimize_after_backup.is_none());
}

#[test]
fn direct_open_of_a_corrupted_native_world_shows_whole_world_backup_guidance() {
    let saves = tempfile::tempdir().unwrap();
    let world = saves.path().join("native");
    crate::save::Level::default()
        .write_new_native(&world)
        .unwrap();
    std::fs::write(world.join(crate::save::NATIVE_LEVEL), b"not gzip").unwrap();
    let mut title = Title::new(saves.path().to_path_buf(), saves.path(), "");
    assert!(title.open_recover("native"));
    assert!(matches!(&title.mode, Mode::Error { message, .. }
        if message.contains("Restore a whole-world backup")));
}

#[test]
fn corrupted_native_world_shows_whole_world_backup_guidance() {
    let saves = tempfile::tempdir().unwrap();
    let world = saves.path().join("native");
    crate::save::Level::default()
        .write_new_native(&world)
        .unwrap();
    std::fs::write(world.join(crate::save::NATIVE_LEVEL), b"not gzip").unwrap();
    let worlds = super::list_worlds(saves.path());
    assert_eq!(worlds.len(), 1);
    assert!(worlds[0].corrupted);
    let mut title = Title::new(saves.path().to_path_buf(), saves.path(), "");
    let _ = title.play_from(worlds[0].clone(), Mode::Main);
    assert!(matches!(title.mode, Mode::Error { message, .. }
        if message.contains("Restore a whole-world backup")));
}

#[test]
fn open_refusal_names_refused_worlds_but_not_ones_the_recovery_screen_takes() {
    let saves = tempfile::tempdir().unwrap();
    let anvil = |name: &str| {
        let mut level = crate::save::Level {
            name: name.into(),
            ..Default::default()
        };
        level.write(&saves.path().join(name)).unwrap();
    };
    anvil("fine");
    anvil("broken");
    std::fs::write(saves.path().join("broken/level.dat"), b"truncated").unwrap();
    anvil("converting");
    std::fs::write(
        saves
            .path()
            .join("converting")
            .join(crate::save::CONVERT_JOURNAL),
        b"native\n",
    )
    .unwrap();
    let native = saves.path().join("native");
    crate::save::Level::default()
        .write_new_native(&native)
        .unwrap();
    std::fs::write(native.join(crate::save::NATIVE_LEVEL), b"not gzip").unwrap();

    let title = Title::new(saves.path().to_path_buf(), saves.path(), "");
    assert_eq!(title.open_refusal("fine"), None);
    assert_eq!(title.open_refusal("broken"), None);
    assert!(
        title
            .open_refusal("converting")
            .is_some_and(|why| why.contains("re-run the conversion"))
    );
    assert!(
        title
            .open_refusal("native")
            .is_some_and(|why| why.contains("Restore a whole-world backup"))
    );
}

/// A world opened by its path (a dedicated server's `level-name`, a world named on the command
/// line) is refused when it holds a link, as one opened from the list is; as vanilla's
/// `validateDirectory(levelPath, true)`, the world folder itself may be a link to a clean folder,
/// and a world not made yet passes.
#[cfg(unix)]
#[test]
fn a_world_opened_by_path_holding_a_link_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path().join("world");
    fs::create_dir_all(world.join("region")).unwrap();
    fs::write(dir.path().join("outside"), b"keep").unwrap();
    assert!(world_management::validate_world_folder(&world).is_ok());
    assert!(world_management::validate_world_folder(&dir.path().join("new")).is_ok());
    std::os::unix::fs::symlink(&world, dir.path().join("linked")).unwrap();
    assert!(world_management::validate_world_folder(&dir.path().join("linked")).is_ok());

    std::os::unix::fs::symlink(dir.path().join("outside"), world.join("region/r.0.0.mca")).unwrap();
    let why = world_management::validate_world_folder(&world)
        .unwrap_err()
        .to_string();
    assert!(why.contains("Found forbidden symlinks"), "{why}");
    assert!(world_management::validate_world_folder(&dir.path().join("linked")).is_err());
}

/// A world folder stamped `version` in its level.dat (`OptimizeWorldScreen.create` tests).
fn optimize_world(f: &Fixture, folder: &str, version: i32) {
    crate::save::write_dat(
        &f.title.saves.join(folder).join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String(folder.into())),
                ("version", Tag::Int(19133)),
                ("DataVersion", Tag::Int(version)),
                ("GameType", Tag::Int(1)),
                (
                    "WorldGenSettings",
                    Tag::compound([("seed", Tag::Long(123456))]),
                ),
                (
                    "Version",
                    Tag::compound([("Name", Tag::String("26.3".into()))]),
                ),
            ]),
        )]),
    )
    .unwrap();
}
fn optimize_entry(folder: &str) -> WorldEntry {
    WorldEntry {
        folder: folder.to_owned(),
        name: folder.to_owned(),
        game_mode: 1,
        hardcore: false,
        modified: std::time::SystemTime::now(),
        commands: true,
        version: String::new(),
        locked: false,
        corrupted: false,
        incompatible: None,
        file_fixing: false,
        downgrade: false,
        experimental: false,
        manual_conversion: false,
    }
}
fn saved_version(f: &Fixture, folder: &str) -> i32 {
    let root = crate::save::read_dat(&f.title.saves.join(folder).join("level.dat")).unwrap();
    horizon_world::datafix::files::data_version(root.get("Data").unwrap(), -1)
}

#[test]
fn optimize_stamps_level_data_when_the_run_opens() {
    let mut f = Fixture::new();
    let old = horizon_world::DATA_VERSION - 1;
    optimize_world(&f, "World", old);
    f.title.begin_optimize(optimize_entry("World"), false);
    assert!(matches!(f.title.mode, Mode::Optimize { .. }));
    assert_eq!(
        saved_version(&f, "World"),
        horizon_world::DATA_VERSION,
        "level.dat is stamped at create, before the upgrader finishes"
    );
    f.title.end_optimize();
}

#[test]
fn optimize_refuses_a_world_whose_enabled_pack_stems_do_not_load() {
    let mut f = Fixture::new();
    let old = horizon_world::DATA_VERSION - 1;
    optimize_world(&f, "World", old);
    let pack = f.title.saves.join("World/datapacks/broken");
    fs::create_dir_all(pack.join("data/minecraft/dimension")).unwrap();
    fs::write(
        pack.join("pack.mcmeta"),
        format!(
            r#"{{"pack":{{"pack_format":{},"description":"broken"}}}}"#,
            horizon_core::version::DATA_PACK_FORMAT.0
        ),
    )
    .unwrap();
    fs::write(
        pack.join("data/minecraft/dimension/broken.json"),
        "{ not json",
    )
    .unwrap();
    f.title.begin_optimize(optimize_entry("World"), false);
    assert!(matches!(f.title.mode, Mode::Main));
    assert_eq!(
        saved_version(&f, "World"),
        old,
        "a refused optimize does not stamp"
    );
}

#[test]
fn init_children_lists_title_controls_in_order_and_removals_hide_them_until_reinit() {
    let mut f = Fixture::new();
    let atlas = atlas();
    let probe = HudBatch::scratch([640, 480]);
    let (w, h) = (probe.width, probe.height);

    let children = f.title.init_children(w, h, &atlas);
    let ids: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
    let labels: Vec<&str> = children.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        ids,
        [
            "singleplayer",
            "multiplayer",
            "minecraft-realms",
            "friends",
            "language",
            "accessibility-settings",
            "options",
            "quit-game",
            "not-affiliated-with-mojang-or-microsoft",
        ]
    );
    assert_eq!(
        labels,
        [
            "menu.singleplayer",
            "menu.multiplayer",
            "menu.online",
            "gui.friends.open",
            "options.language",
            "options.accessibility",
            "menu.options",
            "menu.quit",
            "horizon.title.not_affiliated",
        ]
    );

    let options_bounds = children.iter().find(|c| c.id == "options").unwrap().bounds;
    let quit_bounds = children
        .iter()
        .find(|c| c.id == "quit-game")
        .unwrap()
        .bounds;
    let notice_bounds = children
        .iter()
        .find(|c| c.id == Title::NOTICE_CHILD_ID)
        .unwrap()
        .bounds;

    let draw_widgets = |title: &mut Title| {
        let saved = crate::widgets::take();
        let mut batch = HudBatch::scratch([640, 480]);
        title.draw(&atlas, &mut batch, (0.0, 0.0), false, &mut |_, _| {});
        crate::widgets::end_frame(1);
        let drawn = crate::widgets::last();
        crate::widgets::put(saved);
        drawn
    };

    // Removing Options... and the bottom notice hides them from drawing and
    // stops clicks on their bounds, while Quit Game remains drawn and clickable.
    f.title.set_removed_children(
        ["options".to_owned(), Title::NOTICE_CHILD_ID.to_owned()]
            .into_iter()
            .collect(),
    );
    let hidden = draw_widgets(&mut f.title);
    assert!(!hidden.iter().any(|w| w.id == Some("options")));
    assert!(!hidden.iter().any(|w| w.id == Some(Title::NOTICE_CHILD_ID)));
    assert!(hidden.iter().any(|w| w.id == Some("quit-game")));

    let center = |r: [f32; 4]| (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
    let (ox, oy) = center(options_bounds);
    let (qx, qy) = center(quit_bounds);
    let (nx, ny) = center(notice_bounds);
    assert!(matches!(f.title.click(ox, oy, (w, h)).0, Action::None));
    assert!(matches!(f.title.click(nx, ny, (w, h)).0, Action::None));
    assert!(matches!(f.title.click(qx, qy, (w, h)).0, Action::Quit));

    f.title.set_mode(Mode::Main);
    assert!(f.title.is_child_removed("options"));
    f.title.clear_removed_children();
    let restored = draw_widgets(&mut f.title);
    assert!(restored.iter().any(|w| w.id == Some("options")));
    assert!(
        restored
            .iter()
            .any(|w| w.id == Some(Title::NOTICE_CHILD_ID))
    );
    assert!(matches!(f.title.click(ox, oy, (w, h)).0, Action::Options));
    assert!(matches!(f.title.click(nx, ny, (w, h)).0, Action::Credits));
}

#[test]
fn init_children_keeps_the_removed_play_button_hidden_after_selection() {
    let mut f = Fixture::new();
    let mut world = optimize_entry("Upgrade");
    world.file_fixing = true;
    f.title.set_mode(Mode::Select {
        worlds: vec![world],
        selected: None,
    });
    let play = f.title.buttons(640.0, 480.0).remove(0);
    assert_eq!(play.agent_id, Some("play-selected-world"));
    f.title
        .set_removed_children([f.title.child_id(&play).into_owned()].into());
    let Mode::Select { selected, .. } = &mut f.title.mode else {
        unreachable!()
    };
    *selected = Some(0);
    assert!(
        f.title
            .buttons(640.0, 480.0)
            .iter()
            .all(|b| b.id != play.id)
    );
}

#[test]
fn init_children_measures_the_notice_before_its_first_draw() {
    let mut f = Fixture::new();
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        f.root.clone(),
    ))
    .unwrap();
    f.title
        .set_mode(Mode::BanNotice(crate::ban_notice::Notice::Skin));
    let mut batch = HudBatch::scratch([640, 480]);
    let children = f.title.init_children(batch.width, batch.height, &atlas);
    assert!(children[0].bounds[0] < children[1].bounds[0]);
    f.title
        .draw(&atlas, &mut batch, (0.0, 0.0), false, &mut |_, _| {});
    for (child, (x, y)) in children.iter().zip(f.title.ban_buttons.get()) {
        assert_eq!(child.bounds, [x, y, 100.0, 20.0]);
    }
}

/// `WorldSelectionList.loadLevels`: a saves folder that does not read is an error, not "no
/// worlds" and its Create New World; Escape stays and Cancel goes to the title.
#[test]
fn an_unreadable_saves_folder_opens_the_error_screen() {
    let mut f = Fixture::new();
    fs::remove_dir(&f.title.saves).unwrap();
    fs::write(&f.title.saves, "a file").unwrap();
    f.title.enter_singleplayer();
    f.title.escape();
    assert_eq!(f.title.mode.id(), "error");
    let cancel = f.title.buttons(640.0, 480.0).remove(0);
    f.title
        .click(cancel.x + 1.0, cancel.y + 1.0, (640.0, 480.0));
    assert!(matches!(f.title.mode, Mode::Main));
}
