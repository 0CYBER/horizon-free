use super::install::{
    current_offers, go_back_question, goes_forward, install_asking, offer_after,
    pack_install_notice,
};
use super::view::world_picker_folder;
use super::*;

#[test]
fn only_a_short_line_passes_as_a_toast() {
    assert!(toasts("Installed Sodium"));
    assert!(!toasts("Updated Sodium\nCouldn't update Iris: offline"));
    assert!(!toasts(&"Installed Sodium, Iris, Lithium and ".repeat(4)));
}

#[gpui::test]
fn same_named_worlds_keep_distinct_data_pack_destinations(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        let first = Path::new("saves").join("New World");
        let second = Path::new("saves").join("New World (1)");
        mods.worlds = vec![
            (first.clone(), "New World".into()),
            (second.clone(), "New World".into()),
        ];

        mods.world = Some(second.clone());
        let (path, name) = mods.selected_world().expect("selected world");
        assert_eq!(path, &second);
        assert_eq!(name, "New World");
        assert_ne!(world_picker_folder(&first), world_picker_folder(path));
        assert!(world_picker_folder(path).contains("New World (1)"));
    });
}

fn offer(number: &str, back: bool) -> installed::Offer {
    installed::Offer {
        number: number.into(),
        back,
        held_by: None,
    }
}

#[test]
fn a_mod_only_goes_back_to_the_version_the_player_agreed_to() {
    let app = horizon_entry("app", "2.0.0");
    let run = |yes: bool| {
        let asked = std::cell::RefCell::new(Vec::new());
        let ask = |old: &installed::Entry, to: &str| {
            asked.borrow_mut().push(go_back_question(old, to));
            yes
        };
        let done = install_asking(None, &ask, &|refusal| match refusal(&app, "1.4.0") {
            Some(why) => Err(why),
            None => Ok(vec![horizon_entry("app", "1.4.0")]),
        });
        let asked = asked.into_inner();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("2.0.0") && asked[0].contains("1.4.0"));
        done
    };
    assert!(run(false).is_err());
    assert_eq!(run(true).unwrap()[0].version, "1.4.0");
}

#[test]
fn update_all_leaves_out_a_step_back_and_a_held_version() {
    let offered = named_version("1.0.0");
    for (installed, label, all) in [
        ("2.0.0", "Install 1.0.0 for this Horizon version", false),
        ("0.9.0", "Update to 1.0.0", true),
    ] {
        let entry = horizon_entry("app", installed);
        let offer = installed::Offer::new(&entry, &offered);
        assert_eq!(offer.label(), label);
        let updates = HashMap::from([((SourceId::Horizon, "app".to_owned()), offer)]);
        assert_eq!(goes_forward(&updates, &entry), all, "{installed}");
    }
    let entry = java_entry("sodium");
    let updates = HashMap::from([((entry.source, entry.project.clone()), held_offer())]);
    assert!(!goes_forward(&updates, &entry));
}

fn java_entry(id: &str) -> installed::Entry {
    let mut entry = horizon_entry(id, "1");
    entry.source = SourceId::Modrinth;
    entry.file = format!("mods/{id}.jar");
    entry.title = id.into();
    entry
}

fn held_offer() -> installed::Offer {
    installed::Offer {
        held_by: Some("Iris".into()),
        ..offer("1", false)
    }
}

#[gpui::test]
fn removing_a_holder_clears_the_cached_note_before_the_next_check(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.java = Some(Target {
            minecraft: "1.21.1".into(),
            loader: Some("fabric".into()),
        });
        let sodium = java_entry("sodium");
        let mut iris = java_entry("Iris");
        iris.pinned_deps.insert("sodium".into(), "1".into());
        mods.installed = vec![sodium.clone(), iris];
        mods.updates
            .insert((sodium.source, sodium.project.clone()), held_offer());
        let check = mods.update_check;
        mods.apply_installed(Ok(installed::Installed {
            entries: mods.installed.clone(),
        }));
        assert!(mods.held_label(&sodium).is_some());
        assert!(!mods.update_pending);

        mods.apply_installed(Ok(installed::Installed {
            entries: vec![sodium.clone()],
        }));
        assert!(mods.held_label(&sodium).is_none());
        assert!(mods.update_pending);
        assert_ne!(mods.update_check, check);
    });
}

#[gpui::test]
fn an_open_launcher_looks_for_updates_again_once_the_last_check_is_old(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        let app = horizon_entry("app", "1.0.0");
        let key = (app.source, app.project.clone());
        mods.updates.insert(key.clone(), offer("1.1.0", false));
        mods.recheck_stale_updates();
        assert!(!mods.update_pending);

        mods.update_checked = Instant::now().checked_sub(horizon::FRESH).unwrap();
        mods.recheck_stale_updates();
        assert!(mods.update_pending);
        assert!(
            mods.update_offer(&key).is_some(),
            "the button doesn't blink"
        );

        mods.update_pending = false;
        mods.recheck_stale_updates();
        assert!(!mods.update_pending, "once, not on every draw");
    });
}

#[test]
fn an_offer_stays_while_its_site_cannot_be_asked() {
    let shown = || Some(offer("1.1.0", false));
    let failed = || Err("offline".to_string());
    assert_eq!(offer_after(SourceId::Modrinth, failed(), shown()), shown());
    assert_eq!(offer_after(SourceId::Modrinth, Ok(None), shown()), None);
    // A mod the registry took down is not offered any more.
    assert_eq!(offer_after(SourceId::Horizon, failed(), shown()), None);
}

#[gpui::test]
fn a_notice_of_a_waiting_update_looks_for_it_again(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "HORIZON_WAITING_UPDATE_TEST";
    if std::env::var_os(CHILD).is_none() {
        crate::launcher_messages::tests::run_status_test(
            "mods_page::tests::a_notice_of_a_waiting_update_looks_for_it_again",
            CHILD,
            "Player",
        );
        return;
    }
    let (launcher, cx) = cx.add_window_view(Launcher::new);
    cx.run_until_parked();
    let window = cx.update(|window, _| window.window_handle());
    launcher.update(cx, |this, cx| {
        let check = this.mods.update_check;
        let line = "App 1.1.0 waits for you".to_string();
        this.mods.tx.send(Event::AutoUpdated(vec![line])).unwrap();
        this.mods_tick(window, cx);
        assert_ne!(this.mods.update_check, check);

        // The registry list is read after the check is asked for: the next one counts from the
        // answer, or it would still find that list fresh.
        let (asked, check) = (this.mods.update_checked, this.mods.update_check);
        let none = Event::Updates(check, HashMap::new());
        this.mods.tx.send(none).unwrap();
        this.mods_tick(window, cx);
        assert!(this.mods.update_checked > asked);
    });
}

#[gpui::test]
fn enabling_either_end_of_a_pin_warns_but_leaves_both_on(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::create_dir(home.join("mods")).unwrap();
        let mut iris = java_entry("Iris");
        iris.pinned_deps.insert("Sodium".into(), "old-id".into());
        let sodium = java_entry("Sodium");
        let list = installed::Installed {
            entries: vec![iris.clone(), sodium.clone()],
        };
        list.save(home).unwrap();
        for entry in &list.entries {
            std::fs::write(home.join(&entry.file), []).unwrap();
        }
        mods.updates
            .insert((sodium.source, sodium.project.clone()), held_offer());
        for entry in [&iris, &sodium] {
            mods.switch_java(home, entry, false);
            assert!(mods.held_label(&sodium).is_none());
            mods.switch_java(home, entry, true);
            assert!(java_instance::is_on(home, entry));
            assert_eq!(
                mods.message.as_ref().unwrap().as_deref().unwrap(),
                "Iris needs a different version of Sodium. 1 is installed."
            );
        }
    });
}

fn horizon_entry(id: &str, version: &str) -> installed::Entry {
    serde_json::from_value(serde_json::json!({
        "source": "horizon", "kind": "mod", "project": id, "slug": id,
        "title": "App", "version": version, "number": version,
        "file": format!("horizon-mods/{id}.hmod"), "checksum": "", "page": ""
    }))
    .unwrap()
}

fn named_version(number: &str) -> browser::Version {
    browser::Version {
        id: number.into(),
        number: number.into(),
        published: String::new(),
        game_versions: Vec::new(),
        loaders: Vec::new(),
        files: Vec::new(),
        required: Vec::new(),
        optional: Vec::new(),
        dependencies: Vec::new(),
        pinned: Vec::new(),
        blocked: None,
    }
}

#[test]
fn stale_discovery_keeps_only_offers_for_the_still_installed_versions() {
    let entries = ["updated", "unchanged"].map(|id| {
        serde_json::json!({
                "source": "modrinth", "kind": "resource-pack", "project": id, "slug": id,
                "title": id, "version": if id == "updated" { "v2" } else { "v1" },
                "number": "1", "file": format!("resourcepacks/{id}.zip"), "checksum": "", "page": ""
        })
    });
    let installed: installed::Installed =
        serde_json::from_value(serde_json::json!({ "entries": entries })).unwrap();
    let found = ["updated", "unchanged", "removed"]
        .into_iter()
        .map(|id| {
            (
                (SourceId::Modrinth, id.into()),
                UpdateOffer {
                    installed_version: "v1".into(),
                    offer: offer("2", false),
                },
            )
        })
        .collect();
    assert_eq!(
        current_offers(found, &installed),
        HashMap::from([((SourceId::Modrinth, "unchanged".into()), offer("2", false))])
    );
}

#[test]
fn modrinth_shader_install_names_the_shader_packs_menu() {
    let shader = pack_install_notice(PackKind::Shader, SourceId::Modrinth, "Example");
    assert!(shader.contains("Options > Video Settings > Shaders > Shader Packs"));
    let resource = pack_install_notice(PackKind::ResourcePack, SourceId::Modrinth, "Example");
    assert!(resource.contains("Options > Resource Packs"));
}

fn project(kind: PackKind, source: SourceId) -> Project {
    named_project(kind, source, "example", "Example")
}

fn named_project(kind: PackKind, source: SourceId, id: &str, title: &str) -> Project {
    Project {
        source,
        id: id.into(),
        slug: id.into(),
        title: title.into(),
        summary: String::new(),
        author: String::new(),
        downloads: 0,
        page: String::new(),
        icon: None,
        license: String::new(),
        kind,
        game_versions: Vec::new(),
        loaders: Vec::new(),
        built_for: None,
        blocked: None,
    }
}

#[gpui::test]
fn unfiltered_registry_keeps_blocked_mods_without_offering_install(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.source = SourceId::Horizon;
        mods.set_kind(PackKind::Mod);
        let mut app = project(PackKind::Mod, SourceId::Horizon);
        app.blocked = Some("Requires Core Lib ^2: Taken down: withdrawn".into());
        mods.results.push(app);
        assert!(mods.shown().is_empty());
        mods.browse.filters.works_on = false;
        assert_eq!(mods.shown(), [0]);
        let app = &mods.results[0];
        assert!(!mods.checking(app));
        assert_eq!(mods.support(app).reason(), app.blocked.as_deref());
    });
}

#[gpui::test]
fn shader_filter_can_reveal_other_apis_only_in_the_registry(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.set_kind(PackKind::Shader);
        let mut shader = project(PackKind::Shader, SourceId::Horizon);
        shader.blocked = Some("Needs another shader API".into());
        mods.results.push(shader);
        assert!(mods.can_filter_build());
        assert!(mods.new_query().filters.works_on);
        assert!(mods.shown().is_empty());
        mods.browse.filters.works_on = false;
        assert_eq!(mods.shown(), [0]);
        assert!(!mods.support(&mods.results[0]).installable());
        mods.source = SourceId::Modrinth;
        assert!(!mods.can_filter_build());
        assert!(mods.shown().is_empty());
    });
}

#[gpui::test]
fn a_project_asked_for_by_name_stays_listed_when_it_doesnt_run(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.set_kind(PackKind::ResourcePack);
        assert_eq!(mods.source(), SourceId::Modrinth);
        let mut p = project(mods.kind, mods.source());
        p.blocked = Some("Incompatible".into());
        for (text, listed) in [("pvc-plus", false), ("#", false), ("#pvc-plus", true)] {
            mods.text.set(text.into());
            mods.start_search(false);
            mods.results = vec![p.clone()];
            assert_eq!(mods.shown().len(), usize::from(listed), "{text}");
        }
        assert!(!mods.support(&p).installable());
        // Typing on doesn't change what the results came from.
        mods.text.set("something else".into());
        assert_eq!(mods.shown(), [0]);
    });
}

#[gpui::test]
fn cleared_resource_pack_search_scans_with_the_submitted_filters(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.set_kind(PackKind::ResourcePack);
        assert_eq!(mods.source(), SourceId::Modrinth);
        mods.text.set("stone".into());
        mods.browse.filters.categories.push("realistic".into());
        mods.start_search(false);
        let mut rejected = project(mods.kind, mods.source());
        rejected.blocked = Some("Incompatible".into());
        mods.results = vec![rejected.clone(); PAGE];
        mods.next_offset = Some(PAGE);
        assert_eq!(mods.next_default_page(), None);

        mods.text.set(String::new());
        mods.start_search(true);
        assert_eq!(mods.next_default_page(), Some(PAGE));
        let submitted = mods.begin_page(PAGE).unwrap();
        mods.text.set("unsubmitted edit".into());
        mods.error = Some("connection interrupted".into());
        let offset = mods.submitted.as_ref().unwrap().offset;
        assert_eq!(mods.begin_page(offset), Some(submitted.clone()));
        assert!(submitted.text.is_empty());
        assert_eq!(submitted.filters.categories, ["realistic"]);
        assert!(mods.error.is_none() && mods.searching);

        mods.results.resize(2 * PAGE, rejected.clone());
        mods.next_offset = Some(2 * PAGE);
        assert_eq!(mods.next_default_page(), Some(2 * PAGE));
        mods.results.resize(DEFAULT_SCAN_PAGES * PAGE, rejected);
        mods.next_offset = Some(DEFAULT_SCAN_PAGES * PAGE);
        assert_eq!(mods.next_default_page(), None);
        assert_eq!(mods.next_offset, Some(DEFAULT_SCAN_PAGES * PAGE));
        mods.results.truncate(PAGE);
        mods.next_offset = Some(2 * PAGE);
        mods.results.push(project(mods.kind, mods.source()));
        assert_eq!(mods.next_default_page(), None);
        mods.reset_browse_context();
        assert!(mods.begin_page(PAGE).is_none());
    });
}

#[gpui::test]
fn pack_scan_respects_show_everything_and_instance_routing(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        for kind in [PackKind::DataPack, PackKind::ResourcePack] {
            mods.set_kind(kind);
            mods.submitted = Some(mods.new_query());
            assert!(mods.filtered_pack_defaults());
            mods.toggle_everything();
            mods.submitted = Some(mods.new_query());
            assert!(!mods.filtered_pack_defaults());
        }
        for kind in [PackKind::Mod, PackKind::Shader, PackKind::Modpack] {
            mods.set_kind(kind);
            mods.submitted = Some(mods.new_query());
            assert!(!mods.filtered_pack_defaults());
        }
        mods.set_kind(PackKind::ResourcePack);
        mods.set_target(
            Some("java".into()),
            None,
            Some(Target {
                minecraft: "1.21.1".into(),
                loader: Some("fabric".into()),
            }),
        );
        mods.submitted = Some(mods.new_query());
        assert!(!mods.filtered_pack_defaults());
    });
}

#[gpui::test]
fn a_registry_gap_stays_visible_but_cannot_be_installed_while_checking_or_unchecked(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        let mut p = project(PackKind::Mod, SourceId::Horizon);
        p.loaders.push(horizon::LOADER.into());
        p.game_versions.push(browser::GAME.into());
        mods.results.push(p.clone());
        assert_eq!(mods.shown(), [0]);
        assert!(mods.checking(&p));
        assert!(!mods.support(&p).installable());
        assert_eq!(mods.fit_label(&p), Some("Checking"));
        mods.about.insert(p.id.clone(), None);
        assert!(!mods.checking(&p));
        assert!(!mods.support(&p).installable());
        assert_eq!(mods.fit_label(&p), Some("Unchecked"));
        assert_eq!(mods.shown(), [0]);
        let old = Arc::downgrade(&mods.discovery);
        mods.set_target(Some("other".into()), None, None);
        assert!(old.upgrade().is_none());
        assert!(mods.checking(&p));
    });
}

#[gpui::test]
fn a_check_of_an_earlier_page_request_cannot_replace_the_new_offers(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        let p = project(PackKind::Mod, SourceId::Horizon);
        mods.results.push(p.clone());
        mods.submitted = Some(mods.new_query());
        mods.begin_page(0).unwrap();
        let slow = Arc::downgrade(&mods.discovery);
        mods.found_about(&slow, p.id.clone(), None);
        assert!(!mods.checking(&p));

        // The same page again, as when the game's description arrives, and over another page.
        for pages in [&[0][..], &[PAGE, 0]] {
            for offset in pages {
                mods.begin_page(*offset).unwrap();
                assert!(mods.checking(&p), "the old answer is gone");
            }
            mods.found_about(&slow, p.id.clone(), None);
            assert!(mods.checking(&p), "and the old check can't bring it back");
            let new = Arc::downgrade(&mods.discovery);
            mods.found_about(&new, p.id.clone(), None);
            assert!(!mods.checking(&p));
        }
    });
}

#[gpui::test]
fn late_palette_results_cannot_replace_the_reopened_or_retargeted_commands(
    cx: &mut gpui::TestAppContext,
) {
    use crate::glass_palette::Palette;
    cx.update(|cx| {
        let result = || vec![project(PackKind::Mod, SourceId::Horizon)];
        let stale = Palette::new(cx.focus_handle()).begin_mods("example");
        let mut palette = Palette::new(cx.focus_handle());
        let current = palette.begin_mods("example");
        assert!(palette.accept_mods(&current, result()));
        assert!(!palette.accept_mods(&stale, Vec::new()));
        assert_eq!(palette.mods[0].title, "Example");
        palette.reset_mods();
        assert!(!palette.accept_mods(&current, result()));
        assert!(palette.mods.is_empty());
        let old = palette.begin_mods("example");
        palette.begin_mods("other");
        assert!(!palette.accept_mods(&old, result()));
        assert!(palette.mods.is_empty());
    });
}

#[gpui::test]
fn palette_install_is_independent_of_the_active_pack_tab(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.set_kind(PackKind::ResourcePack);
        let registry_mod = Box::new(project(PackKind::Mod, SourceId::Horizon));
        let browse = InstallRequest::Browse(registry_mod.clone());
        let palette = InstallRequest::Palette(registry_mod);
        assert_eq!(mods.source(), SourceId::Modrinth);
        assert_eq!(mods.install_kind(&browse), None);
        let kind = mods.install_kind(&palette).unwrap();
        let (source, _) = palette.item();
        assert!(can_install_in(kind, source, None));

        let java = Target {
            minecraft: "1.21.1".into(),
            loader: Some("fabric".into()),
        };
        assert!(!can_install_in(kind, source, Some(&java)));
    });
}

#[gpui::test]
fn changing_build_on_the_same_instance_refreshes_the_registry(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.set_target(Some("home".into()), None, None);
        for kind in [PackKind::Mod, PackKind::Shader] {
            mods.set_kind(kind);
            mods.set_build(Some("build-a".into()));
            mods.text.set("glow".into());
            mods.browse.filters.tags = vec!["bright".into()];
            mods.submitted = Some(mods.new_query());
            mods.begin_page(PAGE).unwrap();
            let mut row = project(kind, SourceId::Horizon);
            row.loaders.push(horizon::LOADER.into());
            row.game_versions.push(browser::GAME.into());
            mods.results.push(row);
            mods.about.insert("example".into(), None);
            mods.next_offset = Some(2 * PAGE);
            assert!(mods.picked_project().is_some());
            let search = mods.search;
            mods.set_build(Some("build-a".into()));
            assert!(mods.asked && !mods.results.is_empty());

            mods.set_build(Some("build-b".into()));
            assert!(!mods.asked);
            assert_ne!(mods.search, search);
            assert!(mods.submitted.is_none() && !mods.searching && mods.about.is_empty());
            assert!(mods.results.is_empty() && mods.next_offset.is_none());
            mods.searched = true;
            assert!(mods.picked_project().is_none());
            let next = mods.new_query();
            assert_eq!(next.offset, 0);
            assert_eq!(next.text, "glow");
            assert_eq!(next.filters.tags, ["bright"]);
        }
    });
}

#[gpui::test]
fn empty_results_after_switching_instances_drop_the_cached_card(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.set_target(Some("horizon".into()), Some(PathBuf::from("horizon")), None);
        mods.set_kind(PackKind::Shader);
        mods.source = SourceId::Modrinth;
        let mut project = project(PackKind::Shader, SourceId::Modrinth);
        project.loaders.push("iris".into());
        mods.results.push(project);
        mods.searched = true;
        assert!(mods.picked_project().is_some());
        mods.results.clear();
        assert!(mods.picked_project().is_some());

        let java = Target {
            minecraft: "1.21.1".into(),
            loader: Some("fabric".into()),
        };
        mods.set_target(
            Some("fabric".into()),
            Some(PathBuf::from("fabric")),
            Some(java.clone()),
        );
        mods.searched = true;
        assert!(mods.picked_project().is_none());
        assert!(mods.shown.is_none());
        assert!(!can_install_in(
            PackKind::Shader,
            SourceId::Modrinth,
            Some(&java)
        ));
        assert!(can_install_in(
            PackKind::ResourcePack,
            SourceId::Modrinth,
            Some(&java)
        ));
        assert!(can_install_in(PackKind::Shader, SourceId::Modrinth, None));
    });
}

#[gpui::test]
fn pack_tabs_show_source_controls_for_the_right_context(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        let java = Target {
            minecraft: "1.21.1".into(),
            loader: Some("fabric".into()),
        };
        for (kind, default, switch, everything, java_source) in [
            (
                PackKind::Mod,
                SourceId::Horizon,
                false,
                false,
                SourceId::Modrinth,
            ),
            (
                PackKind::Modpack,
                SourceId::Horizon,
                false,
                false,
                SourceId::Horizon,
            ),
            (
                PackKind::ResourcePack,
                SourceId::Modrinth,
                true,
                true,
                SourceId::Modrinth,
            ),
            (
                PackKind::Shader,
                SourceId::Horizon,
                true,
                false,
                SourceId::Horizon,
            ),
            (
                PackKind::DataPack,
                SourceId::Modrinth,
                true,
                true,
                SourceId::Horizon,
            ),
        ] {
            assert_eq!(source_for(kind), default);
            mods.kind = kind;
            for picked in [SourceId::Horizon, SourceId::Modrinth] {
                mods.source = picked;
                mods.java = None;
                assert_eq!(mods.source(), if switch { picked } else { default });
                assert_eq!(
                    switches(kind, mods.java.is_some()),
                    switch,
                    "{kind:?} {picked:?}"
                );
                assert_eq!(
                    mods.can_show_everything(),
                    everything && picked == SourceId::Modrinth,
                    "{kind:?} {picked:?}"
                );

                mods.java = Some(java.clone());
                assert_eq!(mods.source(), java_source);
                assert!(
                    !switches(kind, mods.java.is_some()),
                    "Java {kind:?} {picked:?}"
                );
                assert!(!mods.can_show_everything(), "Java {kind:?} {picked:?}");
            }
        }
    });
}

#[gpui::test]
fn resetting_browse_keeps_the_drawer_open_and_clears_filters(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.browse.show_filters = true;
        mods.browse.filters.categories.push("decoration".into());

        mods.reset_browse_context();

        assert!(mods.browse.show_filters);
        assert_eq!(mods.browse.filters.picked(), 0);
    });
}

#[gpui::test]
fn turning_off_show_everything_removes_filters_that_become_unavailable(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        for kind in [PackKind::ResourcePack, PackKind::DataPack] {
            mods.kind = kind;
            mods.everything = true;
            let filters = &mut mods.browse.filters;
            filters.game_version = Some("1.21.1".into());
            filters.categories = vec!["decoration".into()];
            if kind == PackKind::ResourcePack {
                filters.categories.push("modded".into());
            }

            mods.toggle_everything();

            assert!(!mods.everything);
            let filters = &mods.browse.filters;
            assert_eq!(filters.game_version, None);
            assert!(!filters.other_version());
            assert_eq!(filters.categories, ["decoration"]);
            assert_eq!(filters.picked(), 1);
        }
    });
}

#[test]
fn counts_and_checksums_read_short() {
    assert_eq!(count(999), "999");
    assert_eq!(count(1_500), "1.5k");
    assert_eq!(count(51_404_735), "51.4M");
    let sum = format!("SHA-512:{}", "ab".repeat(64));
    assert_eq!(short_sum(&sum), "SHA-512 abababababab…abababab");
    assert_eq!(short_sum("SHA-1:abcd"), "SHA-1:abcd");
}

#[test]
fn show_everything_lists_what_doesnt_run() {
    let project = |id: &str| Project {
        game_versions: vec!["26.3".into()],
        loaders: vec!["fabric".into()],
        ..named_project(PackKind::Mod, SourceId::Modrinth, id, id)
    };
    let results: Vec<Project> = ["fabric-api", "ferrite-core", "sodium", "fresh"]
        .into_iter()
        .map(project)
        .collect();
    // The verdicts the jar checks gave; `fresh` is still being checked.
    let support = |p: &Project| match p.id.as_str() {
        "fabric-api" | "sodium" => Support::No("Uses mixins.".into()),
        "ferrite-core" => Support::Works,
        _ => Support::Partial("Checking its jar…".into()),
    };
    assert_eq!(shown(&results, false, support), [1, 3]);
    assert_eq!(shown(&results, true, support), [0, 1, 2, 3]);
}

#[gpui::test]
fn java_instance_hides_horizon_shaders_unless_show_everything_is_on(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        let shader = Project {
            source: SourceId::Horizon,
            id: "aurora".into(),
            slug: "aurora".into(),
            title: "Aurora".into(),
            summary: String::new(),
            author: String::new(),
            downloads: 0,
            page: String::new(),
            icon: None,
            license: String::new(),
            kind: PackKind::Shader,
            game_versions: vec!["26.3".into()],
            loaders: vec!["horizon".into()],
            built_for: None,
            blocked: None,
        };
        mods.kind = PackKind::Shader;
        mods.results = vec![shader];
        mods.java = Some(Target {
            minecraft: "1.21.1".into(),
            loader: Some("fabric".into()),
        });
        assert!(mods.shown().is_empty());
        mods.everything = true;
        assert_eq!(mods.shown(), [0]);
    });
}

#[test]
fn pagination_windowing_and_totals() {
    use PageItem::{Ellipsis as E, Page as P};

    assert_eq!(total_pages(None, PAGE), None);
    assert_eq!(total_pages(Some(0), PAGE), Some(1));
    assert_eq!(total_pages(Some(20), PAGE), Some(1));
    assert_eq!(total_pages(Some(21), PAGE), Some(2));
    assert_eq!(total_pages(Some(234), PAGE), Some(12));

    assert_eq!(page_items(0, 0), vec![]);
    assert_eq!(page_items(0, 1), vec![P(0)]);
    assert_eq!(
        page_items(2, 7),
        vec![P(0), P(1), P(2), P(3), P(4), P(5), P(6)]
    );
    // Near start (12 pages, 0-indexed 0..=11)
    assert_eq!(page_items(0, 12), vec![P(0), P(1), P(2), P(3), E, P(11)]);
    assert_eq!(page_items(2, 12), vec![P(0), P(1), P(2), P(3), E, P(11)]);
    // Page 4 (index 3): no degenerate ellipsis for single page 2
    assert_eq!(
        page_items(3, 12),
        vec![P(0), P(1), P(2), P(3), P(4), E, P(11)]
    );
    // Middle: `1 … 4 [5] 6 … 12` (0-indexed: `0 … 3 [4] 5 … 11`)
    assert_eq!(page_items(4, 12), vec![P(0), E, P(3), P(4), P(5), E, P(11)]);
    // Page 9 (index 8): no degenerate ellipsis for single page 11
    assert_eq!(
        page_items(8, 12),
        vec![P(0), E, P(7), P(8), P(9), P(10), P(11)]
    );
    // Near end
    assert_eq!(page_items(11, 12), vec![P(0), E, P(8), P(9), P(10), P(11)]);

    assert_eq!(
        pagination_indicator(0, Some(12), Some(234)),
        "Page 1 of 12 (234)"
    );
    assert_eq!(pagination_indicator(2, None, None), "Page 3");
}

#[gpui::test]
fn explicit_page_choice_does_not_auto_scan_past_empty_page(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut mods = Mods::new(cx);
        mods.kind = PackKind::ResourcePack;
        mods.source = SourceId::Modrinth;

        let compatible = Project {
            game_versions: vec!["26.3".into()],
            loaders: vec!["minecraft".into()],
            ..named_project(
                PackKind::ResourcePack,
                SourceId::Modrinth,
                "faithful",
                "Faithful",
            )
        };

        // Fresh default search on page 1 (offset 0) with no compatible results
        // auto-scans forward to page 2 (offset PAGE).
        mods.start_search(false);
        let (next, _) = mods.finish_page(
            0,
            browser::SearchPage {
                projects: Vec::new(),
                next_offset: Some(PAGE),
                total: Some(PAGE * 2),
            },
        );
        assert_eq!(next, Some(PAGE));

        // Page 2 has compatible results, ending the auto-scan.
        let (next, _) = mods.finish_page(
            PAGE,
            browser::SearchPage {
                projects: vec![compatible],
                next_offset: None,
                total: Some(PAGE * 2),
            },
        );
        assert_eq!(next, None);
        assert_eq!(mods.page, 1);

        // Explicitly choosing Previous (page 1 / offset 0) must stay on page 1
        // even when its response is empty, instead of bouncing back to page 2.
        let offset = mods.select_page(0);
        assert_eq!(offset, 0);
        let (next, _) = mods.finish_page(
            offset,
            browser::SearchPage {
                projects: Vec::new(),
                next_offset: Some(PAGE),
                total: Some(PAGE * 2),
            },
        );
        assert_eq!(next, None);
        assert_eq!(mods.page, 0);
    });
}
