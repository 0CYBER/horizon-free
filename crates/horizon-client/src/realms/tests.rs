use super::*;

fn loaded_players_screen() -> Screen {
    let mut realm = server(7, None);
    realm.players = ["Ada", "Bea"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| PlayerInfo {
            name: name.into(),
            uuid: Some(format!("{:032x}", i + 1)),
            ..Default::default()
        })
        .collect();
    let mut screen = listed(vec![realm.clone()]);
    screen.subscreen = configure_screen(realm.clone(), ConfigureTab::Players);
    if let SubScreen::Configure {
        detail,
        subscription,
        tier,
        regions,
        players_scroll,
        ..
    } = &mut screen.subscreen
    {
        *detail = Some(Ok(realm));
        *subscription = Some(Ok(Subscription::default()));
        *tier = Some(Ok(RealmTierConfiguration::default()));
        *regions = Some(Ok(Vec::new()));
        players_scroll.amount = 18.0;
    }
    screen
}

#[test]
fn cancelling_removal_returns_to_the_original_players_page() {
    for escape in [false, true] {
        let mut screen = loaded_players_screen();
        let _ = screen.click_player_action(PlayerAction::Remove(2));
        assert!(
            matches!(&screen.subscreen, SubScreen::Popup(Popup::Uninvite { player, .. }) if player.name == "Bea")
        );
        if escape {
            assert!(!screen.escape());
        } else {
            let _ = screen.click(Some(51), 0.0, 0.0, (800.0, 300.0));
        }
        assert!(matches!(&screen.subscreen, SubScreen::Configure {
            tab: ConfigureTab::Players, detail: Some(Ok(detail)), players_scroll, detail_job: None, ..
        } if detail.players.len() == 2 && players_scroll.amount == 18.0));
    }
}

fn failed_request_start<T>() -> Job<Result<T, RealmsError>> {
    request_job(Err(std::io::Error::other("worker unavailable")))
}

#[test]
fn invite_code_list_failure_restores_the_saved_players_page() {
    for escape in [false, true] {
        for failure in [
            failed_request_start(),
            Arc::new(Mutex::new(Some(Err(RealmsError::Timeout)))),
        ] {
            check_list_failure(failure, escape);
        }
    }

    fn check_list_failure(failure: Job<Result<Vec<InviteCode>, RealmsError>>, escape: bool) {
        let mut screen = loaded_players_screen();
        let parent = std::mem::replace(&mut screen.subscreen, SubScreen::Main);
        screen.players_parent = Some(Box::new(parent));
        screen.subscreen = SubScreen::InviteCodes {
            server: server(7, None),
            codes: None,
            list_job: Some(failure),
            job: None,
            error: None,
            selected: None,
        };
        let _ = screen.poll();
        assert!(matches!(screen.subscreen, SubScreen::Error { .. }));
        assert!(screen.players_parent.is_none());
        if escape {
            assert!(!screen.escape());
        } else {
            let _ = screen.click(Some(91), 0.0, 0.0, (800.0, 300.0));
        }
        assert!(screen.players_ready());
        assert!(matches!(&screen.subscreen, SubScreen::Configure {
            tab: ConfigureTab::Players, detail: Some(Ok(detail)), players_scroll,
            detail_job: None, subscription_job: None, tier_job: None, regions_job: None, ..
        } if detail.players.len() == 2 && players_scroll.amount == 18.0));
    }
}

#[test]
fn invite_code_action_start_failure_releases_navigation_and_preserves_selection() {
    for escape in [false, true] {
        let mut screen = loaded_players_screen();
        let parent = std::mem::replace(&mut screen.subscreen, SubScreen::Main);
        screen.players_parent = Some(Box::new(parent));
        screen.subscreen = SubScreen::InviteCodes {
            server: server(7, None),
            codes: Some(Ok(vec![InviteCode {
                code: "keep".into(),
                ..Default::default()
            }])),
            list_job: None,
            job: Some(failed_request_start()),
            error: None,
            selected: Some(0),
        };
        let _ = screen.poll();
        assert!(matches!(screen.subscreen, SubScreen::Error { .. }));
        assert!(!screen.escape());
        assert!(matches!(&screen.subscreen, SubScreen::InviteCodes {
            codes: Some(Ok(codes)), selected: Some(0), job: None, ..
        } if codes[0].code == "keep"));
        if escape {
            assert!(!screen.escape());
        } else {
            let _ = screen.click(Some(161), 0.0, 0.0, (800.0, 300.0));
        }
        assert!(screen.players_ready());
    }
}

#[test]
fn invite_code_edit_start_failure_restores_unsaved_changes() {
    let mut screen = loaded_players_screen();
    screen.subscreen = SubScreen::EditCode {
        server: server(7, None),
        code: InviteCode::default(),
        active: true,
        expiration: 2,
        job: Some(failed_request_start()),
        error: None,
    };
    let _ = screen.poll();
    assert!(matches!(screen.subscreen, SubScreen::Error { .. }));
    assert!(!screen.escape());
    assert!(matches!(
        screen.subscreen,
        SubScreen::EditCode {
            active: true,
            expiration: 2,
            job: None,
            ..
        }
    ));
}

#[test]
fn confirmed_removal_updates_the_parent_without_waiting_for_the_request() {
    let mut screen = loaded_players_screen();
    let _ = screen.click_player_action(PlayerAction::Remove(2));
    let SubScreen::Popup(Popup::Uninvite { player, parent }) = screen.subscreen.clone() else {
        panic!("removal asks first");
    };
    assert!(
        matches!(&*parent, SubScreen::Configure { detail: Some(Ok(detail)), .. } if detail.players.len() == 2)
    );
    let mut requested = Vec::new();
    screen.confirm_player_removal(&player, *parent, |realm, uuid| {
        requested.push((realm, uuid))
    });
    assert_eq!(requested, [(7, 2)]);
    assert!(matches!(&screen.subscreen, SubScreen::Configure {
        tab: ConfigureTab::Players, server, detail: Some(Ok(detail)), detail_job: None, ..
    } if detail.players.len() == 1 && player_uuid(&detail.players[0]) == Some(1) && detail.players == server.players));
}

#[test]
fn players_consumes_operator_and_invite_answers_without_reloading_the_parent() {
    let mut screen = loaded_players_screen();
    for result in [
        Ok(client::Ops {
            ops: vec!["Bea".into(), "ada".into()],
        }),
        Err(RealmsError::Timeout),
    ] {
        let SubScreen::Configure { member_job, .. } = &mut screen.subscreen else {
            unreachable!()
        };
        *member_job = Some(Arc::new(Mutex::new(Some(result))));
        let _ = screen.poll();
        assert!(
            matches!(&screen.subscreen, SubScreen::Configure { server, detail: Some(Ok(detail)), detail_job: None, error: None, .. }
            if !detail.players[0].operator && detail.players[1].operator && detail.players == server.players)
        );
    }
    let size = (800.0, 300.0);
    let _ = screen.click(Some(67), 0.0, 0.0, size);
    assert!(matches!(screen.subscreen, SubScreen::Invite { .. }));
    assert!(!screen.escape());
    let _ = screen.click(Some(67), 0.0, 0.0, size);
    let SubScreen::Invite { job, .. } = &mut screen.subscreen else {
        unreachable!()
    };
    let invited = vec![PlayerInfo {
        name: "New member".into(),
        ..Default::default()
    }];
    *job = Some(Arc::new(Mutex::new(Some(Ok(invited.clone())))));
    let _ = screen.poll();
    assert!(matches!(&screen.subscreen, SubScreen::Configure {
        tab: ConfigureTab::Players, server, detail: Some(Ok(detail)), detail_job: None, players_scroll, ..
    } if server.players == invited && detail.players == invited && players_scroll.amount == 18.0));
}

fn server(id: i64, owner_uuid: Option<&str>) -> RealmServer {
    RealmServer {
        id,
        name: "Friends".into(),
        state: "OPEN".into(),
        owner_uuid: owner_uuid.map(str::to_owned),
        active_slot: 1,
        ..Default::default()
    }
}

pub(super) fn listed(servers: Vec<RealmServer>) -> Screen {
    Screen {
        state: FetchState::Loaded(servers),
        subscreen: SubScreen::Main,
        selected: Some(0),
        joining: None,
        leaving: None,
        last_click: None,
        saves: None,
        news_link: None,
        news_job: None,
        news_unread: false,
        pending_invites: 0,
        pending_invites_job: None,
        join_width: std::cell::Cell::new(90.0),
        pdp_row: None,
        list_clicked: false,
        link_buttons: std::cell::Cell::new([(0.0, 0.0); 3]),
        terms_link: std::cell::Cell::new([0.0; 4]),
        notifications: Vec::new(),
        notifications_job: None,
        handled_seen: Vec::new(),
        dismiss_job: None,
        notice_rects: std::cell::Cell::new([[0.0; 4]; 2]),
        notice_height: std::cell::Cell::new(0.0),
        notice_buttons: std::cell::Cell::new([[0.0; 4]; 2]),
        popup_buttons: std::cell::Cell::new([[0.0; 4]; 2]),
        main_scroll: crate::ui::Scroll::default(),
        subscription_buttons: std::cell::Cell::new((0.0, 0.0)),
        players_list: players_list::PlayersList::default(),
        players_parent: None,
        backup_row_buttons: std::cell::RefCell::new(Vec::new()),
        settings_scroll: crate::ui::Scroll::default(),
        settings_slider: None,
        other_slider: None,
        after_save: None,
        configure_changed: false,
        pending_saves: Vec::new(),
        redirect_to_pdp: false,
        template_link_rect: std::cell::Cell::new([0.0; 4]),
        trial: false,
        trial_job: None,
        live_players: std::collections::HashMap::new(),
        live_job: None,
        last_list_refresh: Instant::now(),
        last_pending_refresh: Instant::now(),
        last_news_refresh: Instant::now(),
        region_screen_requested: false,
        template_images: std::cell::RefCell::new(std::collections::HashMap::new()),
        world_icons: std::cell::RefCell::new(std::collections::HashMap::new()),
        skin_workers: SkinWorkers {
            profiles: std::sync::Arc::new(std::sync::Mutex::new(crate::skins::Resolver::new())),
            downloads: std::sync::Arc::new(std::sync::Mutex::new(crate::skins::Downloader::new(
                std::env::temp_dir().join("horizon-test-skins"),
            ))),
        },
        skin_faces: std::cell::RefCell::new(std::collections::HashMap::new()),
    }
}

fn notice(uuid: &str) -> RealmsNotification {
    RealmsNotification {
        uuid: uuid.to_owned(),
        dismissable: true,
        seen: false,
        kind: "visitUrl".into(),
        url: Some("https://realms.example/notice".into()),
        button_text: None,
        message: None,
        title: None,
        image: None,
        url_button: None,
    }
}

/// `RealmsMainScreen`: a notification alone makes the list, and the first `visitUrl` is
/// its entry; it is answered seen once (`handledSeenNotifications`).
#[test]
fn the_lists_first_visit_url_is_answered_seen_once() {
    let mut screen = listed(Vec::new());
    screen.notifications = vec![notice("a"), notice("b")];
    assert_eq!(screen.layout_state(), LayoutState::List);
    screen.mark_notifications_seen();
    assert_eq!(screen.handled_seen, vec!["a".to_owned()]);
    screen.mark_notifications_seen();
    assert_eq!(screen.handled_seen, vec!["a".to_owned()], "once");
    // An infoPopup is not the list's entry.
    let mut info = notice("c");
    info.kind = "infoPopup".into();
    screen.notifications = vec![info];
    assert!(screen.notice().is_none());
}

/// `RealmsMainScreen.dismissNotification`: a dismissable entry leaves at once; without a
/// session no request goes out.
#[test]
fn dismissing_a_notification_takes_it_off_the_list() {
    let mut screen = listed(Vec::new());
    screen.notifications = vec![notice("a")];
    screen.dismiss_notification("a");
    assert!(screen.notifications.is_empty());
    assert!(screen.dismiss_job.is_none());
}

#[test]
fn join_addresses_need_a_host_and_a_numeric_port() {
    for good in [
        "1.2.3.4:25565",
        "eu-west.realms.example:30001",
        "[2001:db8::1]:25565",
        " a.b:1 ",
    ] {
        assert_eq!(
            connect_address(good).as_deref(),
            Some(good.trim()),
            "{good}"
        );
    }
    for bad in [
        "",
        ":25565",
        "1.2.3.4",
        "1.2.3.4:",
        "1.2.3.4:http",
        "1.2.3.4:65536",
        "1.2.3.4:0",
        "1.2.3.4:-1",
        "https://1.2.3.4:25565",
        "tcp://host:25565",
        "user@host:25565",
        "host/path:25565",
        "2001:db8::1:25565",
        "[]:25565",
        "host name:25565",
    ] {
        assert_eq!(connect_address(bad), None, "{bad:?}");
    }
}

#[test]
fn leave_asks_first_and_cancel_leaves_nothing() {
    const ME: u128 = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    let theirs = server(7, Some("fedcba9876543210fedcba9876543210"));
    // Our own Realm: no question, nothing to leave.
    let mut screen = listed(vec![server(7, Some("0123456789abcdef0123456789abcdef"))]);
    screen.leave_clicked(Some(ME));
    assert!(matches!(screen.subscreen, SubScreen::Main));

    // Someone else's: the first click only asks.
    let mut screen = listed(vec![theirs.clone()]);
    screen.leave_clicked(Some(ME));
    assert!(matches!(&screen.subscreen, SubScreen::Popup(Popup::Leave(s)) if *s == theirs));
    assert!(screen.leaving.is_none());
    let ids: Vec<u8> = screen.buttons(800.0, 600.0).iter().map(|b| b.5).collect();
    assert_eq!(ids, [50, 51]);

    // Cancel goes back with nothing sent and the Realm still selected.
    let _ = screen.click(Some(51), 0.0, 0.0, (800.0, 600.0));
    assert!(matches!(screen.subscreen, SubScreen::Main));
    assert!(screen.leaving.is_none());
    assert_eq!(screen.selected, Some(0));

    // Escape closes the question too.
    screen.leave_clicked(Some(ME));
    assert!(!screen.escape());
    assert!(matches!(screen.subscreen, SubScreen::Main));
    assert!(screen.leaving.is_none());

    // Signed out: no question at all.
    screen.leave_clicked(None);
    assert!(matches!(screen.subscreen, SubScreen::Main));
}

#[test]
fn the_pack_question_connects_only_after_continue_with_the_pack_queued() {
    let pack = RealmsPack {
        address: "9.8.7.6:25565".into(),
        id: 5,
        url: "https://packs.test/p.zip".into(),
        hash: "0".repeat(40),
    };
    let mut screen = listed(vec![]);
    screen.subscreen = SubScreen::Popup(Popup::ResourcePack { pack: pack.clone() });
    let _ = screen.click(Some(51), 0.0, 0.0, (800.0, 600.0));
    assert!(matches!(screen.subscreen, SubScreen::Main));

    screen.subscreen = SubScreen::Popup(Popup::ResourcePack { pack: pack.clone() });
    let outcome = screen.click(Some(50), 0.0, 0.0, (800.0, 600.0));
    assert!(matches!(outcome, Outcome::Connect(ref a) if a == "9.8.7.6:25565"));
    assert_eq!(take_pending_pack("other:1"), None);
    // A taken pack is gone, whatever the address.
    assert_eq!(take_pending_pack("9.8.7.6:25565"), None);

    screen.subscreen = SubScreen::Popup(Popup::ResourcePack { pack: pack.clone() });
    let _ = screen.click(Some(50), 0.0, 0.0, (800.0, 600.0));
    assert_eq!(take_pending_pack("9.8.7.6:25565"), Some(pack));
}

#[test]
fn a_join_answer_becomes_a_checked_connect_or_the_pack_question() {
    let mut screen = listed(vec![server(7, None)]);
    let answer = |address: &str, pack: bool| RealmAddress {
        address: Some(address.into()),
        resource_pack_url: pack.then(|| "https://packs.test/p.zip".into()),
        resource_pack_hash: pack.then(|| "ab".repeat(20)),
    };
    let start = |screen: &mut Screen, result: Result<RealmAddress, RealmsError>| {
        let job = Arc::new(Mutex::new(Some(result)));
        screen.joining = Some((job, Arc::new(AtomicBool::new(false))));
        screen.subscreen = SubScreen::Connecting {
            server: server(7, None),
            error: None,
            last: Box::new(SubScreen::Main),
        };
        screen.poll()
    };
    assert!(
        matches!(start(&mut screen, Ok(answer("1.2.3.4:25565", false))), Outcome::Connect(a) if a == "1.2.3.4:25565")
    );
    assert!(matches!(screen.subscreen, SubScreen::Main));

    assert!(matches!(
        start(&mut screen, Ok(answer("http://evil:25565", false))),
        Outcome::None
    ));
    // `LongRunningTask.error` replaces the connecting screen with the generic error
    // screen; its OK returns to the list.
    assert!(matches!(
        screen.subscreen,
        SubScreen::Error { ref next, .. } if matches!(**next, SubScreen::Main)
    ));

    assert!(matches!(
        start(&mut screen, Ok(answer("1.2.3.4:25565", true))),
        Outcome::None
    ));
    match &screen.subscreen {
        SubScreen::Popup(Popup::ResourcePack { pack }) => {
            assert_eq!(pack.address, "1.2.3.4:25565");
            assert_eq!(pack.id, pack_id(&server(7, None)));
        }
        other => panic!("{other:?}"),
    }

    assert!(matches!(
        start(&mut screen, Err(RealmsError::Timeout)),
        Outcome::None
    ));
    // `LongRunningTask.error` replaces the connecting screen with the generic error
    // screen; its OK returns to the list.
    assert!(matches!(
        screen.subscreen,
        SubScreen::Error { ref next, .. } if matches!(**next, SubScreen::Main)
    ));
}

/// `GetServerDetailsTask`: a 6002 answer shows `RealmsTermsScreen`, and Disagree
/// returns to the screen the join started from.
#[test]
fn a_6002_join_shows_the_terms_and_disagree_goes_back() {
    let mut screen = listed(vec![server(7, None)]);
    let job = Arc::new(Mutex::new(Some(Err(RealmsError::Service {
        status: 400,
        code: Some(6002),
        reason: None,
        message: None,
    }))));
    screen.joining = Some((job, Arc::new(AtomicBool::new(false))));
    screen.subscreen = SubScreen::Connecting {
        server: server(7, None),
        error: None,
        last: Box::new(SubScreen::Main),
    };
    assert!(matches!(screen.poll(), Outcome::None));
    assert!(matches!(screen.subscreen, SubScreen::Terms { .. }));
    // `RealmsTermsScreen.init`: Agree and Disagree are 23 and 24; Disagree is the
    // screen the join started from.
    let buttons = screen.buttons(800.0, 600.0);
    assert!(buttons.iter().any(|b| b.5 == 23));
    assert!(buttons.iter().any(|b| b.5 == 24));
    assert!(matches!(
        screen.click(Some(24), 0.0, 0.0, (800.0, 600.0)),
        Outcome::None
    ));
    assert!(matches!(screen.subscreen, SubScreen::Main));
}

#[test]
fn cancelling_a_join_aborts_its_worker() {
    let mut screen = listed(vec![server(7, None)]);
    let aborted = Arc::new(AtomicBool::new(false));
    screen.joining = Some((Arc::new(Mutex::new(None)), Arc::clone(&aborted)));
    screen.subscreen = SubScreen::Connecting {
        server: server(7, None),
        error: None,
        last: Box::new(SubScreen::Main),
    };
    let _ = screen.click(Some(52), 0.0, 0.0, (800.0, 600.0));
    assert!(aborted.load(Ordering::Relaxed));
    assert!(screen.joining.is_none());
    assert!(matches!(screen.subscreen, SubScreen::Main));
}

#[test]
fn pack_ids_are_javas_name_uuids() {
    // UUID.nameUUIDFromBytes("realms:Friends:1"): MD5 with the version-3 bits,
    // computed outside Rust.
    assert_eq!(
        horizon_protocol::crypto::uuid_string(pack_id(&server(7, None))),
        "9b833ced-6630-3283-b4a6-778948c32b5f"
    );
}

#[test]
fn without_a_session_nothing_is_requested() {
    let screen = Screen::new();
    assert!(matches!(screen.state, FetchState::Unauthenticated));
    let buttons = screen.buttons(800.0, 600.0);
    let enabled = |id| buttons.iter().find(|b| b.5 == id).map(|b| b.4);
    assert_eq!(enabled(14), Some(false), "Join Realm");
    assert_eq!(enabled(15), Some(false), "invites");
}

/// `InviteCodeExpiration.closestTo`: an existing expiration reads back as the choice
/// nearest to the time left.
#[test]
fn an_expiration_reads_back_as_the_closest_choice() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert_eq!(closest_expiration(now + 30 * 60 * 1000), 0);
    assert_eq!(closest_expiration(now + 60 * 60 * 1000), 1);
    assert_eq!(closest_expiration(now + 6 * 24 * 60 * 60 * 1000), 5);
    // A week is the longest timed choice: anything further reads back as it. (The
    // "never" row is the fallback for a code with no expiration, not a nearest.)
    assert_eq!(closest_expiration(now + 30 * 24 * 60 * 60 * 1000), 5);
}

/// `RealmsSettingsTab.updateData`: the draft starts from the Realm's own name,
/// description and region preference; a Realm without one is automatic by owner
/// (`RegionSelectionPreferenceDto.DEFAULT`), and only a manual choice sends its region.
#[test]
fn the_settings_draft_starts_from_the_realm() {
    let server: RealmServer = serde_json::from_str(
            r#"{"id":7,"name":"Mine","motd":"Hello",
                "regionSelectionPreference":{"regionSelectionPreference":2,"preferredRegion":"EastUs2"}}"#,
        )
        .unwrap();
    let mut draft = SettingsDraft::of(&server);
    assert_eq!(
        (draft.name.as_str(), draft.description.as_str()),
        ("Mine", "Hello")
    );
    assert_eq!(
        (draft.preference, draft.region.as_deref()),
        (2, Some("EastUs2"))
    );
    draft.preference = client::AUTOMATIC_PLAYER;
    assert_eq!(draft.preference_dto().preferred_region, None);
    let bare = SettingsDraft::of(&RealmServer::default());
    assert_eq!((bare.preference, bare.region), (1, None));
}

/// `EditBox.setValue` on refill: a server name or description past the fields'
/// 32 UTF-16 units opens (and therefore saves) truncated to the prefix that
/// fits, a character straddling the cut dropped whole.
#[test]
fn a_long_realm_name_and_description_open_truncated_to_the_field_limit() {
    let server: RealmServer = serde_json::from_str(&format!(
        r#"{{"id":7,"name":"{}😀","motd":"{}😀x"}}"#,
        "a".repeat(31),
        "b".repeat(30)
    ))
    .unwrap();
    let draft = SettingsDraft::of(&server);
    assert_eq!(draft.name, "a".repeat(31));
    assert_eq!(draft.description, format!("{}😀", "b".repeat(30)));
    let longer: RealmServer = serde_json::from_str(&format!(
        r#"{{"id":7,"name":"{}","motd":"{}"}}"#,
        "n".repeat(40),
        "d".repeat(40)
    ))
    .unwrap();
    let draft = SettingsDraft::of(&longer);
    assert_eq!(draft.name, "n".repeat(32));
    assert_eq!(draft.description, "d".repeat(32));
}

/// `ScrollableLayout`'s scissor: the region and open/close buttons live inside the
/// scroll view, so one below it must not be drawn (nor clickable) outside the tab.
#[test]
fn the_settings_buttons_leave_the_scroll_view() {
    let mut screen = listed(vec![server(7, None)]);
    let server = server(7, None);
    screen.subscreen = SubScreen::Configure {
        server: server.clone(),
        tab: ConfigureTab::Settings,
        subscription: None,
        subscription_job: None,
        detail: None,
        detail_job: None,
        deleting: None,
        switching_slot: None,
        member_job: None,
        settings: Some(SettingsDraft::of(&server)),
        players_scroll: crate::ui::Scroll::default(),
        tier: None,
        tier_job: None,
        regions: None,
        regions_job: None,
        saving: None,
        error: None,
        job: None,
    };
    let ids = |h: f32| -> Vec<u8> { screen.buttons(800.0, h).into_iter().map(|b| b.5).collect() };
    // 230 tall: the toggle (row 5) is past the 24..h-33 view, the region button is in.
    let short = ids(230.0);
    assert!(short.contains(&89));
    assert!(!short.contains(&30), "{short:?}");
    // Tall enough for the whole column: both are offered.
    let tall = ids(400.0);
    assert!(tall.contains(&89) && tall.contains(&30), "{tall:?}");
}

/// `RealmsWorldOptions.getSlotName`: the player's name, else the empty marker, else
/// "World N" by the slot.
#[test]
fn a_slot_without_a_name_says_world_n_or_empty() {
    let options = RealmWorldOptions::default();
    assert_eq!(
        slot_name(&options, 3),
        crate::lang::tr("mco.configure.world.slot", &[&3])
    );
    let empty = RealmWorldOptions {
        empty: true,
        ..Default::default()
    };
    assert_eq!(
        slot_name(&empty, 2),
        crate::lang::get("mco.configure.world.slot.empty")
    );
    let named = RealmWorldOptions {
        slot_name: "Base".into(),
        ..Default::default()
    };
    assert_eq!(slot_name(&named, 1), "Base");
}

/// `RealmsWorldsTab`: the active slot is 80 square, the others 50, 16 apart, centred.
#[test]
fn the_slot_buttons_give_the_active_slot_eighty_pixels() {
    let boxes = slot_boxes(427.0, 2);
    // 80 + 50*3 + 16*3 = 278 wide, centred on 427 starts at 74.
    assert_eq!(boxes[0], (74.0, 50.0, 1));
    assert_eq!(boxes[1].0, 140.0);
    assert_eq!(boxes[1].1, 80.0);
    assert_eq!(boxes[1].2, 2);
    assert_eq!(boxes[3].1, 50.0);
}

/// `RealmsWorldSlotButton.State`'s texture order: the minigame's image (or
/// `isles.png`), the empty frame, the slot's template image, the panoramas.
#[test]
fn the_slot_picture_follows_vanillas_order() {
    assert_eq!(
        slot_picture(4, true, Some("img")),
        SlotPicture::Image("img")
    );
    assert_eq!(slot_picture(4, true, None), SlotPicture::Preset);
    assert_eq!(slot_picture(4, false, None), SlotPicture::Preset);
    assert_eq!(slot_picture(2, true, Some("img")), SlotPicture::Empty);
    assert_eq!(
        slot_picture(2, false, Some("img")),
        SlotPicture::Image("img")
    );
    assert_eq!(
        slot_picture(1, false, None),
        SlotPicture::Panorama("panorama_0")
    );
    assert_eq!(
        slot_picture(2, false, None),
        SlotPicture::Panorama("panorama_2")
    );
    assert_eq!(
        slot_picture(3, false, None),
        SlotPicture::Panorama("panorama_3")
    );
}

/// `RealmsSelectWorldTemplateScreen`'s empty message: vanilla passes `"%link"` as the
/// translation's `%s` argument, so only that line carries the link.
#[test]
fn the_empty_template_message_links_one_line() {
    let lines = template_none_lines("Oops.\nPlease check back,\n%s.", "submit something");
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], ("Oops.".into(), None, String::new()));
    assert_eq!(lines[1], ("Please check back,".into(), None, String::new()));
    assert_eq!(
        lines[2],
        ("".into(), Some("submit something".into()), ".".into())
    );
    // The Chinese translation's third line is `%s。`.
    let zh = template_none_lines("抱歉。\n请稍后再来，\n%s。", "提交内容");
    assert_eq!(zh[2], ("".into(), Some("提交内容".into()), "。".into()));
}

/// `RealmsInviteScreen.onInvite`: a blank name and one already invited are refused
/// before any request.
#[test]
fn inviting_an_empty_or_duplicate_name_asks_nothing() {
    let mut screen = Screen {
        state: FetchState::Loaded(vec![server(7, None)]),
        subscreen: SubScreen::Invite {
            server: server(7, None),
            players: vec![PlayerInfo {
                name: "Alex".into(),
                uuid: Some("01234567-89ab-cdef-0123-456789abcdef".into()),
                ..Default::default()
            }],
            name: "  ".into(),
            job: None,
            error: None,
        },
        selected: Some(0),
        joining: None,
        leaving: None,
        last_click: None,
        saves: None,
        news_link: None,
        news_job: None,
        news_unread: false,
        pending_invites: 0,
        pending_invites_job: None,
        join_width: std::cell::Cell::new(90.0),
        pdp_row: None,
        list_clicked: false,
        link_buttons: std::cell::Cell::new([(0.0, 0.0); 3]),
        terms_link: std::cell::Cell::new([0.0; 4]),
        notifications: Vec::new(),
        notifications_job: None,
        handled_seen: Vec::new(),
        dismiss_job: None,
        notice_rects: std::cell::Cell::new([[0.0; 4]; 2]),
        notice_height: std::cell::Cell::new(0.0),
        notice_buttons: std::cell::Cell::new([[0.0; 4]; 2]),
        popup_buttons: std::cell::Cell::new([[0.0; 4]; 2]),
        main_scroll: crate::ui::Scroll::default(),
        subscription_buttons: std::cell::Cell::new((0.0, 0.0)),
        players_list: players_list::PlayersList::default(),
        players_parent: None,
        backup_row_buttons: std::cell::RefCell::new(Vec::new()),
        settings_scroll: crate::ui::Scroll::default(),
        settings_slider: None,
        other_slider: None,
        after_save: None,
        configure_changed: false,
        pending_saves: Vec::new(),
        redirect_to_pdp: false,
        template_link_rect: std::cell::Cell::new([0.0; 4]),
        trial: false,
        trial_job: None,
        live_players: std::collections::HashMap::new(),
        live_job: None,
        last_list_refresh: Instant::now(),
        last_pending_refresh: Instant::now(),
        last_news_refresh: Instant::now(),
        region_screen_requested: false,
        template_images: std::cell::RefCell::new(std::collections::HashMap::new()),
        world_icons: std::cell::RefCell::new(std::collections::HashMap::new()),
        skin_workers: SkinWorkers {
            profiles: std::sync::Arc::new(std::sync::Mutex::new(crate::skins::Resolver::new())),
            downloads: std::sync::Arc::new(std::sync::Mutex::new(crate::skins::Downloader::new(
                std::env::temp_dir().join("horizon-test-skins"),
            ))),
        },
        skin_faces: std::cell::RefCell::new(std::collections::HashMap::new()),
    };
    screen.invite_clicked();
    let SubScreen::Invite { error, job, .. } = &screen.subscreen else {
        panic!("still the invite screen");
    };
    assert!(job.is_none(), "a blank name asks the service nothing");
    assert_eq!(
        error.as_deref(),
        Some(crate::lang::get("mco.configure.world.players.error").as_str())
    );

    if let SubScreen::Invite { name, error, .. } = &mut screen.subscreen {
        *name = "ALEX".into();
        *error = None;
    }
    screen.invite_clicked();
    let SubScreen::Invite { error, job, .. } = &screen.subscreen else {
        panic!("still the invite screen");
    };
    assert!(job.is_none(), "a duplicate name asks the service nothing");
    assert_eq!(
        error.as_deref(),
        Some(crate::lang::get("mco.configure.world.players.invite.duplicate").as_str())
    );

    // `RealmsInviteScreen.onInvite` compares the field whole: " Alex "
    // is no duplicate of Alex (the invite itself would trim it).
    if let SubScreen::Invite { name, error, .. } = &mut screen.subscreen {
        *name = " Alex ".into();
        *error = None;
    }
    screen.invite_clicked();
    let SubScreen::Invite { error, .. } = &screen.subscreen else {
        panic!("still the invite screen");
    };
    assert_eq!(error.as_deref(), None, "a padded name is no duplicate");

    // Java `equalsIgnoreCase` is Unicode simple case mapping, not ASCII:
    // `ſ` folds to `s` and the Kelvin sign to `k`, but `ß` is no `ss`.
    assert!(Screen::equals_ignore_case("\u{017F}am", "SAM"));
    assert!(Screen::equals_ignore_case("\u{212A}", "k"));
    assert!(!Screen::equals_ignore_case("ß", "ss"));
    assert!(Screen::equals_ignore_case("ß", "ß"));
}

/// `RealmsConfigureWorldScreen.saveSettings`: `StringUtil.isBlank(desc)
/// ? "" : desc`.
#[test]
fn a_blank_description_saves_empty_and_any_other_verbatim() {
    assert_eq!(Screen::saved_description("   "), "");
    assert_eq!(Screen::saved_description(""), "");
    assert_eq!(Screen::saved_description("\t\n"), "");
    assert_eq!(Screen::saved_description(" hi "), " hi ");
}

/// `RealmsConfigureWorldScreen.onClose`: a changed state resets the main
/// list at once (`RealmsMainScreen.resetScreen`); an unchanged one leaves
/// it (and its selection) standing until the poll.
#[test]
fn closing_a_changed_configure_screen_resets_the_list() {
    let mut screen = listed(vec![server(7, None)]);
    screen.configure_changed = true;
    screen.back_to_list();
    assert!(matches!(screen.subscreen, SubScreen::Main));
    assert_eq!(screen.selected, None, "resetScreen clears the selection");
    assert!(
        matches!(screen.state, FetchState::Unauthenticated),
        "the reset reads the list again (no client in tests)"
    );
    assert!(!screen.configure_changed);

    let mut screen = listed(vec![server(7, None)]);
    screen.back_to_list();
    assert_eq!(
        screen.selected,
        Some(0),
        "an unchanged screen keeps the list as it was"
    );
    assert!(matches!(screen.state, FetchState::Loaded(_)));
}

/// A settings save still in flight at close (`saveSettings` is synchronous
/// in vanilla) is retained: closing does not refresh ahead of it, and the
/// list reads again when it lands.
#[test]
fn a_save_in_flight_at_close_refreshes_the_list_when_it_lands() {
    let mut screen = listed(vec![server(7, None)]);
    let job = Arc::new(Mutex::new(None));
    screen.subscreen = configure_screen(server(7, None), ConfigureTab::Settings);
    if let SubScreen::Configure { saving, .. } = &mut screen.subscreen {
        *saving = Some(job.clone());
    }
    // The save was started for Play (`save_then`); closing abandons that
    // action, so it cannot fire on a later, unrelated settings save.
    screen.after_save = Some(AfterSave::Play(server(7, None)));
    screen.back_to_list();
    assert!(
        screen.after_save.is_none(),
        "closing drops the abandoned save's queued action"
    );
    assert!(matches!(screen.subscreen, SubScreen::Main));
    assert_eq!(
        screen.selected,
        Some(0),
        "no immediate read races the save still in flight"
    );
    assert!(
        !screen.pending_saves.is_empty(),
        "the in-flight save is retained across the close"
    );

    *job.lock().expect("the save job") = Some(Ok(()));
    let _ = screen.poll();
    assert!(screen.pending_saves.is_empty(), "the landed save is spent");
    assert!(
        matches!(screen.state, FetchState::Unauthenticated),
        "the landed save reads the list again (no client in tests)"
    );
}

/// A finished member job on the players tab (op/deop/uninvite) is no
/// `stateChanged`: closing keeps the list standing. The worlds tab's
/// slot switch marks the screen at click time instead.
#[test]
fn member_actions_alone_do_not_reset_the_list() {
    let configure = |member_job| SubScreen::Configure {
        server: server(7, None),
        tab: ConfigureTab::Players,
        subscription: None,
        subscription_job: None,
        detail: None,
        detail_job: None,
        deleting: None,
        switching_slot: None,
        member_job,
        settings: None,
        players_scroll: crate::ui::Scroll::default(),
        tier: None,
        tier_job: None,
        regions: None,
        regions_job: None,
        saving: None,
        error: None,
        job: None,
    };
    let done = Arc::new(Mutex::new(Some(Ok(client::Ops { ops: Vec::new() }))));

    let mut screen = listed(vec![server(7, None)]);
    screen.subscreen = configure(Some(done));
    screen.poll();
    assert!(
        !screen.configure_changed,
        "op/uninvite never call stateChanged"
    );
    screen.back_to_list();
    assert_eq!(screen.selected, Some(0));
    assert!(matches!(screen.state, FetchState::Loaded(_)));
}

/// `templateSelectionCallback` calls `stateChanged()`: a finished
/// minigame switch marks the screen changed, so closing resets the list
/// (its name/type are the template's now, not the list copy's).
#[test]
fn a_minigame_switch_marks_the_configure_screen_changed() {
    let mut screen = listed(vec![server(7, None)]);
    screen.subscreen = SubScreen::TemplateList {
        server: server(7, None),
        slot: 1,
        kind: ResetKind::Reset,
        creation: None,
        group: None,
        templates: Vec::new(),
        selected: None,
        scroll: crate::ui::Scroll::default(),
        job: None,
        select: Some(RunningTask {
            job: Arc::new(Mutex::new(Some(Ok(())))),
            title: Arc::new(Mutex::new(String::new())),
            abort: Arc::new(AtomicBool::new(false)),
        }),
        icons: std::cell::RefCell::new(Vec::new()),
        error: None,
    };
    screen.poll();
    assert!(screen.configure_changed);
    assert!(matches!(&screen.subscreen, SubScreen::Configure { .. }));
    screen.back_to_list();
    assert_eq!(screen.selected, None, "close resets the list at once");
}

#[test]
fn join_realm_button_navigates_to_join_code_screen() {
    let mut screen = listed(vec![]);
    let _ = screen.click(Some(14), 0.0, 0.0, (800.0, 600.0));
    assert!(matches!(screen.subscreen, SubScreen::JoinCode { .. }));
    let btns = screen.buttons(800.0, 600.0);
    let join_btn = btns.iter().find(|b| b.5 == 20).expect("Join button exists");
    assert!(!join_btn.4, "Join is off while the code is empty");
    assert!(!screen.escape());
    assert!(matches!(screen.subscreen, SubScreen::Main));
}

/// `RealmsConfigureWorldScreen`'s `MenuTabBar`: Worlds, Players, Subscription,
/// Settings, and an expired Realm's settings tab is off.
#[test]
fn configure_tabs_follow_the_vanilla_order_and_expiry() {
    assert_eq!(
        ConfigureTab::ALL,
        [
            ConfigureTab::Worlds,
            ConfigureTab::Players,
            ConfigureTab::Subscription,
            ConfigureTab::Settings,
        ]
    );
    for tab in ConfigureTab::ALL {
        assert!(tab.enabled(false), "{}", tab.title());
    }
    assert!(!ConfigureTab::Settings.enabled(true));
    for tab in [
        ConfigureTab::Worlds,
        ConfigureTab::Players,
        ConfigureTab::Subscription,
    ] {
        assert!(tab.enabled(true), "{}", tab.title());
    }
}

/// `MenuTabBar.builder(this, width)`: at most 400 wide, centred, four even tabs.
#[test]
fn the_tab_bar_is_centred_and_four_tabs_wide() {
    // 854x480 at GUI scale 2 is 427x240: 372 inner width, 28 from the left, 94 a tab.
    assert_eq!(tab_geometry(427.0), (28.0, 94.0));
    // A window narrower than 400 keeps its own width less the bar's margins:
    // 272 inner width over four tabs, 14 from the left.
    assert_eq!(tab_geometry(300.0), (14.0, 68.0));
}

/// `RealmsWorldsTab`'s four slot buttons: the active slot is 80 square, the others 50,
/// spaced 16 and centred (`GridLayout.spacing(16)`).
fn slot_boxes(w: f32, active_slot: i32) -> [(f32, f32, i32); 4] {
    let sizes: [f32; 4] = std::array::from_fn(|i| {
        if i as i32 + 1 == active_slot {
            80.0
        } else {
            50.0
        }
    });
    let total: f32 = sizes.iter().sum::<f32>() + 16.0 * 3.0;
    let mut x = ((w - total) / 2.0).floor();
    std::array::from_fn(|i| {
        let at = (x, sizes[i], i as i32 + 1);
        x += sizes[i] + 16.0;
        at
    })
}

/// `RealmsSubscriptionTab.daysLeftPresentation`, compared with the same translations
/// so the check reads in any language.
#[test]
fn days_left_says_what_vanilla_says() {
    let t = crate::lang::get;
    assert_eq!(
        days_left_text(-1, true),
        t("mco.configure.world.subscription.expired")
    );
    let less = t("mco.configure.world.subscription.less_than_a_day");
    assert_eq!(days_left_text(0, false), less);
    assert_eq!(days_left_text(1, false), less);
    assert_eq!(
        days_left_text(45, false),
        crate::lang::tr(
            "mco.configure.world.subscription.remaining.months.days",
            &[&1, &15]
        )
    );
    assert_eq!(
        days_left_text(60, false),
        crate::lang::tr("mco.configure.world.subscription.remaining.months", &[&2])
    );
    assert_eq!(
        days_left_text(5, false),
        crate::lang::tr("mco.configure.world.subscription.remaining.days", &[&5])
    );
    // An expired Realm still shows its remaining time while it has some.
    assert_eq!(
        days_left_text(60, true),
        crate::lang::tr("mco.configure.world.subscription.remaining.months", &[&2])
    );
}

/// An unreadable start date says nothing rather than a wrong date.
#[test]
fn an_unreadable_start_date_is_empty() {
    assert_eq!(start_date_text(i64::MAX), "");
}
/// `RealmsSettingsTab.save`: only a distance the player changed, and only when the tier
/// answer names the range, is sent.
#[test]
fn a_distance_is_saved_only_when_it_differs_from_the_service() {
    let range = RealmTierRange {
        min: 2,
        max: 16,
        default_value: 8,
        current: Some(10),
    };
    assert_eq!(changed_distance(Some(10), Some(&range)), None);
    assert_eq!(changed_distance(Some(12), Some(&range)), Some(12));
    // No tier answer: the slider was never usable, so nothing goes out.
    assert_eq!(changed_distance(Some(12), None), None);
    assert_eq!(changed_distance(None, Some(&range)), None);
    // A range without `current` compares against its default (`currentOrDefault`).
    let default = RealmTierRange {
        current: None,
        ..range
    };
    assert_eq!(changed_distance(Some(8), Some(&default)), None);
    assert_eq!(changed_distance(Some(9), Some(&default)), Some(9));
}

/// `ConfirmLinkScreen`: Open in Browser, Copy to Clipboard and Cancel, 100 wide each,
/// and every answer — Escape's no included — returns to the screen that asked.
#[test]
fn a_link_asks_three_ways_and_returns_to_its_parent() {
    let mut screen = listed(Vec::new());
    // The product page asks (its news button, `RealmsHeader.openNews`).
    screen.click(Some(13), 0.0, 0.0, (854.0, 480.0));
    let url = "https://realms.example/news".to_owned();
    screen.news_link = Some(url.clone());
    screen.click(Some(16), 0.0, 0.0, (854.0, 480.0));
    assert!(matches!(
        &screen.subscreen,
        SubScreen::Popup(Popup::OpenLink { .. })
    ));
    let answers: Vec<(u8, f32)> = screen
        .buttons(854.0, 480.0)
        .iter()
        .map(|b| (b.5, b.2))
        .collect();
    assert_eq!(answers, vec![(53, 100.0), (54, 100.0), (55, 100.0)]);
    // Cancel returns to the product page.
    screen.click(Some(55), 0.0, 0.0, (854.0, 480.0));
    assert!(screen.pdp_list());
    // Copy answers the link and returns there too.
    screen.click(Some(16), 0.0, 0.0, (854.0, 480.0));
    match screen.click(Some(54), 0.0, 0.0, (854.0, 480.0)) {
        Outcome::Copy(copied) => assert_eq!(copied, url),
        _ => panic!("the copy answer"),
    }
    assert!(screen.pdp_list());
    // So does Open.
    screen.click(Some(16), 0.0, 0.0, (854.0, 480.0));
    match screen.click(Some(53), 0.0, 0.0, (854.0, 480.0)) {
        Outcome::OpenUri(opened) => assert_eq!(opened, url),
        _ => panic!("the open answer"),
    }
    assert!(screen.pdp_list());
    // Escape is the no button.
    screen.click(Some(16), 0.0, 0.0, (854.0, 480.0));
    assert!(!screen.escape());
    assert!(screen.pdp_list());
}

/// `ObjectSelectionList.nextFocusPath`: the arrows move through the product page's
/// rows, the first one taking the end it heads to (`nextEntry`'s null start).
#[test]
fn the_pdp_rows_take_the_arrows_at_their_ends() {
    let mut screen = listed(Vec::new());
    screen.click(Some(13), 0.0, 0.0, (854.0, 480.0));
    assert!(screen.pdp_arrow(false));
    assert_eq!(screen.pdp_row, Some(0));
    assert!(screen.pdp_arrow(false));
    assert_eq!(screen.pdp_row, Some(1));
    assert!(screen.pdp_arrow(true));
    assert_eq!(screen.pdp_row, Some(0));
    // The ends hold.
    assert!(screen.pdp_arrow(true));
    assert_eq!(screen.pdp_row, Some(0));
    screen.pdp_row = None;
    assert!(screen.pdp_arrow(true));
    assert_eq!(screen.pdp_row, Some(pdp_entries().len() - 1));
    // Another screen has no product page.
    screen.subscreen = SubScreen::Main;
    assert!(!screen.pdp_arrow(false));
}

/// `RealmsPdpScreen.AbstractPdpEntry.getNarration`: the title and its descriptions,
/// the trial's only when the service says a trial is available (`PdpList`'s header).
#[test]
fn the_pdp_rows_narrate_their_lines() {
    let description = crate::lang::get("mco.pdp.friends.description");
    assert!(pdp_row_lines(1, false).contains(&description));
    let trial = crate::lang::get("mco.pdp.trial.description");
    assert!(!pdp_row_lines(0, false).contains(&trial));
    assert!(pdp_row_lines(0, true).contains(&trial));
}

/// `RealmsResetWorldScreen.init`'s grid: 60-wide tiles, 16 padding a side, the spacer row.
#[test]
fn the_reset_tiles_are_three_columns_with_vanillas_spacer() {
    // The 154-tall grid sits at min(63, h - 187): 56 belongs to a 243-tall screen.
    assert_eq!(reset_content_y(243.0), 56.0);
    assert_eq!(reset_content_y(480.0), 63.0);
    assert_eq!(reset_tile(200.0, 56.0, 0), (78.0, 56.0));
    assert_eq!(reset_tile(200.0, 56.0, 2), (262.0, 56.0));
    assert_eq!(reset_tile(200.0, 56.0, 3), (78.0, 141.0));
    assert_eq!(reset_tile(200.0, 56.0, 5), (262.0, 141.0));
}

#[test]
fn the_template_groups_are_vanillas_four_in_its_order() {
    let types: Vec<&str> = TemplateGroup::ALL.iter().map(|g| g.world_type()).collect();
    assert_eq!(
        types,
        ["NORMAL", "ADVENTUREMAP", "EXPERIENCE", "INSPIRATION"]
    );
    let titles: Vec<&str> = TemplateGroup::ALL.iter().map(|g| g.title()).collect();
    assert_eq!(
        titles,
        [
            "mco.reset.world.template",
            "mco.reset.world.adventure",
            "mco.reset.world.experience",
            "mco.reset.world.inspiration"
        ]
    );
}

/// `RealmsResetWorldScreen`'s Generate New World tile: `RealmsCreateWorldFlow` gets
/// the Realm, slot and reset kind to upload into.
#[test]
fn the_generate_tile_asks_for_the_create_world_screen() {
    for (size, (tx, ty)) in [
        ((854.0, 480.0), (305.0, 63.0)),
        ((400.0, 243.0), (78.0, 56.0)),
    ] {
        for kind in [ResetKind::Reset, ResetKind::Empty, ResetKind::NewRealm] {
            let creation = (kind == ResetKind::NewRealm)
                .then(|| ("Realm name".to_owned(), "Description".to_owned()));
            let mut screen = listed(vec![server(7, None)]);
            screen.subscreen = SubScreen::ResetWorld {
                server: server(7, None),
                slot: 2,
                kind,
                creation: creation.clone(),
                templates: None,
                job: None,
                reset: None,
                error: None,
            };
            for (hit, (x, y)) in [
                (Some(70), (0.0, 0.0)),
                (None, (tx, ty)),
                (None, (tx + 30.0, ty + 34.0)),
                (None, (tx + 59.5, ty + 68.5)),
            ] {
                match screen.click(hit, x, y, size) {
                    Outcome::CreateWorld(request) => {
                        assert_eq!((request.server.id, request.slot), (7, 2));
                        assert_eq!(request.kind, kind);
                        assert_eq!(request.creation, creation);
                    }
                    _ => panic!("the Generate New World tile asks for Create World"),
                }
            }
            for (dx, dy) in [(-1.0, 0.0), (60.0, 0.0), (0.0, -1.0), (0.0, 69.0)] {
                assert!(matches!(
                    screen.click(None, tx + dx, ty + dy, size),
                    Outcome::None
                ));
            }
            let abort = Arc::new(AtomicBool::new(false));
            if let SubScreen::ResetWorld { reset, .. } = &mut screen.subscreen {
                *reset = Some(RunningTask {
                    job: Arc::new(Mutex::new(None)),
                    title: Arc::new(Mutex::new(String::new())),
                    abort: Arc::clone(&abort),
                });
            }
            for hit in [
                None,
                Some(70),
                Some(71),
                Some(72),
                Some(73),
                Some(74),
                Some(75),
            ] {
                assert!(matches!(screen.click(hit, tx, ty, size), Outcome::None));
                assert!(matches!(
                    screen.subscreen,
                    SubScreen::ResetWorld { reset: Some(_), .. }
                ));
                assert!(!abort.load(Ordering::Relaxed));
            }
        }
    }
}

#[test]
fn reset_frames_register_focus_and_dispatch_through_the_title() {
    // Isolate the widget registry, narration and frame counter from other tests.
    std::thread::spawn(|| {
        use crate::gamepad::{Button, focus_step_rect};
        use crate::title::{Action, Mode, Title};
        use crate::widgets::{self, Kind};

        let resources = std::path::Path::new("/nonexistent/realms-reset-frame-assets");
        let mut atlas = HudAtlas::build(
            &horizon_assets::resource_source::ResourceSource::directory(resources.to_path_buf()),
        )
        .unwrap();
        atlas.sprites.insert(
            "gui/sprites/widget/slot_frame".into(),
            crate::hud::Rect {
                u0: 0.125,
                v0: 0.25,
                u1: 0.375,
                v1: 0.5,
                w: 60,
                h: 60,
            },
        );
        widgets::set_narrating(true);
        let mut frame = 0;
        let mut draw = |title: &Title, size: [u32; 2]| {
            // Seed at scale 1, then set logical GUI bounds without changing global GUI_SCALE.
            let mut batch = HudBatch::new(
                [1, 1],
                crate::hud::GuiScale {
                    requested: 1,
                    unicode: false,
                },
            );
            let logical = (size[0] as f32, size[1] as f32);
            (batch.width, batch.height) = logical;
            assert_eq!(batch.scale, 1.0);
            // Title.draw begins the narration screen and records the real controls.
            title.draw(&atlas, &mut batch, (-1.0, -1.0), true, &mut |_, _| {});
            frame += 1;
            widgets::end_frame(frame);
            batch
        };
        for (size, left, top) in [([854, 480], 305.0, 63.0), ([400, 243], 78.0, 56.0)] {
            let mut screen = listed(vec![server(7, None)]);
            screen.subscreen = SubScreen::ResetWorld {
                server: server(7, None),
                slot: 2,
                kind: ResetKind::Reset,
                creation: None,
                templates: None,
                job: None,
                reset: None,
                error: None,
            };
            let mut title = Title::new(PathBuf::new(), resources, "");
            title.mode = Mode::Realms(screen.clone());
            widgets::set_narration_focus(None);
            let plain = draw(&title, size);
            let (w, h) = (size[0] as f32, size[1] as f32);
            let expected = [
                [left, top, 60.0, 69.0],
                [left + 92.0, top, 60.0, 69.0],
                [left + 184.0, top, 60.0, 69.0],
                [left, top + 85.0, 60.0, 69.0],
                [left + 92.0, top + 85.0, 60.0, 69.0],
                [left + 184.0, top + 85.0, 60.0, 69.0],
                [w / 2.0 - 75.0, h - 27.0, 150.0, 20.0],
            ];
            let registered = widgets::last_labelled();
            let rects: Vec<_> = registered.iter().map(|b| [b.x, b.y, b.w, b.h]).collect();
            assert_eq!(
                rects.as_slice(),
                expected.as_slice(),
                "no 20px tile proxies"
            );
            for (b, key) in registered.iter().zip([
                "mco.reset.world.generate",
                "mco.upload.select.world.title",
                "mco.reset.world.template",
                "mco.reset.world.adventure",
                "mco.reset.world.experience",
                "mco.reset.world.inspiration",
                "gui.back",
            ]) {
                assert_eq!(b.label, crate::lang::get(key));
                assert!(b.enabled && b.kind == Kind::Button);
            }
            let targets = widgets::last_targets();
            assert_eq!(
                targets.iter().map(|t| t.rect).collect::<Vec<_>>(),
                expected[..6]
            );
            assert!(targets.iter().all(|t| t.kind == Kind::Button));
            assert_eq!(
                focus_step_rect([0.0, -1.0, w, 1.0], Button::DPadDown, &rects),
                Some(0)
            );
            assert_eq!(
                focus_step_rect([0.0, h, w, 1.0], Button::DPadUp, &rects),
                Some(6)
            );
            for (from, direction, to) in [
                (0, Button::DPadRight, 1),
                (1, Button::DPadRight, 2),
                (0, Button::DPadDown, 3),
                (1, Button::DPadDown, 4),
                (2, Button::DPadDown, 5),
                (3, Button::DPadRight, 4),
                (5, Button::DPadUp, 2),
                (4, Button::DPadDown, 6),
            ] {
                assert_eq!(focus_step_rect(rects[from], direction, &rects), Some(to));
            }
            let frame_color = |batch: &HudBatch| {
                batch
                    .vertices
                    .iter()
                    .find(|v| v.pos == [left, top] && v.uv == [0.125, 0.25])
                    .expect("the Generate frame was actually drawn")
                    .color
            };
            assert_eq!(frame_color(&plain), u32::MAX);
            widgets::set_narration_focus(Some(rects[0]));
            assert_eq!(frame_color(&draw(&title, size)), 0xFF8E_8E8E);
            assert!(widgets::take_last_narration().items[0].focused);
            let [x, y, bw, bh] = targets[0].rect;
            let center = (x + bw / 2.0, y + bh / 2.0);
            title.focused_button = Some(76);
            assert_eq!(
                title.click(center.0, center.1, (w, h)),
                (Action::None, true)
            );
            assert!(matches!(title.mode, Mode::Create { .. }));
            assert_eq!(title.focused_button, None);
            assert!(title.has_caret_field());
            let before = title.focused_field().unwrap().1.clone();
            title.type_text(" "); // The title's EditBox.charTyped/insertText path.
            assert_eq!(*title.focused_field().unwrap().1, format!("{before} "));

            let abort = Arc::new(AtomicBool::new(false));
            if let SubScreen::ResetWorld { reset, .. } = &mut screen.subscreen {
                *reset = Some(RunningTask {
                    job: Arc::new(Mutex::new(None)),
                    title: Arc::new(Mutex::new(String::new())),
                    abort: Arc::clone(&abort),
                });
            }
            title.mode = Mode::Realms(screen);
            draw(&title, size);
            assert!(widgets::last_targets().is_empty());
            let busy = widgets::last_labelled();
            assert_eq!(busy.len(), 1);
            assert_eq!(busy[0].label, crate::lang::get("gui.cancel"));
            assert_eq!(
                title.click(center.0, center.1, (w, h)),
                (Action::None, false)
            );
            assert!(matches!(
                title.mode,
                Mode::Realms(Screen {
                    subscreen: SubScreen::ResetWorld { reset: Some(_), .. },
                    ..
                })
            ));
            assert!(!abort.load(Ordering::Relaxed));
        }
    })
    .join()
    .unwrap();
}

#[test]
fn upload_picker_excludes_mcregion_but_keeps_anvil() {
    use horizon_core::nbt::Tag;
    let saves = tempfile::tempdir().unwrap();
    for (folder, version) in [("Old", 19132), ("Anvil", 19133)] {
        crate::save::write_dat(
            &saves.path().join(folder).join("level.dat"),
            Tag::compound([(
                "Data",
                Tag::compound([
                    ("version", Tag::Int(version)),
                    ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ]),
            )]),
        )
        .unwrap();
    }
    let mut screen = listed(vec![server(7, None)]);
    screen.saves = Some(saves.path().to_owned());
    screen.open_upload_select(server(7, None), 1, ResetKind::Reset, None);
    let SubScreen::UploadSelect { worlds, .. } = screen.subscreen else {
        panic!("expected upload picker");
    };
    for (folder, version) in [("Old", 19132), ("Anvil", 19133)] {
        let eligible = worlds.iter().any(|world| world.folder == folder);
        println!("storage-upload {version} {eligible}");
    }
    assert_eq!(worlds.len(), 1);
    assert_eq!(worlds[0].folder, "Anvil");
}

/// `RealmsCreateWorldFlow.createTemporaryWorldFolder`: level.dat without
/// `singleplayer_uuid`, the world generation and game rules, and no player file or
/// weather/clocks (the Realm's server makes those on its own).
#[test]
fn a_generated_upload_world_carries_only_what_the_realm_needs() {
    let mut level = crate::save::Level {
        name: "New World".into(),
        seed: 4242,
        day_time: 0,
        health: 20.0,
        food: 20,
        saturation: 5.0,
        ..Default::default()
    };
    level.difficulty = "normal".into();
    level.enabled_features = vec!["minecraft:vanilla".into()].into();
    level.data_packs = Some((vec!["vanilla".into()], Vec::new()));
    let world = CreatedWorld {
        level,
        world_gen: crate::save::WorldGen::default(),
        flat_settings: None,
        dimensions: None,
        single_biome: None,
        data_packs: (vec!["vanilla".into()], Vec::new()),
        pack_dir: None,
    };
    let dir = create_temporary_world(&world).unwrap();
    let data = crate::save::read_dat(&dir.join("level.dat")).unwrap();
    let level = data.get("Data").expect("the level's data");
    assert_eq!(
        crate::save::text(level.get("LevelName")).as_deref(),
        Some("New World")
    );
    assert!(level.get("singleplayer_uuid").is_none());
    assert!(!dir.join("players").exists());
    assert!(dir.join("data/minecraft/world_gen_settings.dat").is_file());
    assert!(dir.join("data/minecraft/game_rules.dat").is_file());
    assert!(!dir.join("data/minecraft/weather.dat").exists());
    assert!(!dir.join("data/minecraft/world_clocks.dat").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `WorldTemplatePaginatedList.isLastPage`: page*size >= total, all three set.
#[test]
fn a_template_page_knows_when_it_is_the_last() {
    assert!(!last_template_page(1, 10, 11));
    assert!(last_template_page(2, 10, 11));
    assert!(last_template_page(1, 10, 10));
    assert!(!last_template_page(1, 10, 0));
    assert!(!last_template_page(0, 10, 10));
}

/// `RealmsWorldsTab.switchToMinigame`'s list returns to the Worlds tab when cancelled
/// (Back and Escape); a reset screen's template list still cancels back to the reset
/// screen.
#[test]
fn leaving_the_minigame_template_list_returns_to_the_worlds_tab() {
    let mut screen = listed(vec![server(7, None)]);
    let template_list = |group: Option<TemplateGroup>| SubScreen::TemplateList {
        server: server(7, None),
        slot: 1,
        kind: ResetKind::Reset,
        creation: None,
        group,
        templates: Vec::new(),
        selected: None,
        scroll: crate::ui::Scroll::default(),
        job: None,
        select: None,
        icons: std::cell::RefCell::new(Vec::new()),
        error: None,
    };
    screen.subscreen = template_list(None);
    let _ = screen.click(Some(78), 0.0, 0.0, (800.0, 600.0));
    assert!(matches!(
        &screen.subscreen,
        SubScreen::Configure {
            tab: ConfigureTab::Worlds,
            ..
        }
    ));
    screen.subscreen = template_list(None);
    assert!(!screen.escape());
    assert!(matches!(
        &screen.subscreen,
        SubScreen::Configure {
            tab: ConfigureTab::Worlds,
            ..
        }
    ));
    screen.subscreen = template_list(Some(TemplateGroup::ALL[0]));
    let _ = screen.click(Some(78), 0.0, 0.0, (800.0, 600.0));
    assert!(matches!(&screen.subscreen, SubScreen::ResetWorld { .. }));
}

fn backups_screen(server: RealmServer, list: Vec<Backup>) -> Screen {
    let mut screen = listed(vec![server.clone()]);
    screen.subscreen = SubScreen::Backups {
        server,
        slot_id: 1,
        backups: Some(Ok(list)),
        list_job: None,
        restore_job: None,
        download_task: None,
        selected: None,
        scroll: crate::ui::Scroll::default(),
    };
    screen
}

fn download_screen(size_job: Option<Job<u64>>) -> Screen {
    let mut screen = listed(vec![server(7, None)]);
    screen.subscreen = SubScreen::DownloadLatest {
        server: server(7, None),
        slot_id: 1,
        download: WorldDownload::default(),
        world_name: "Friends".into(),
        size_job,
        progress: Arc::new(download::DownloadProgress::default()),
        job: None,
        error: None,
        done: false,
        started: Instant::now(),
        speed: std::cell::Cell::new((0, Instant::now(), 0)),
    };
    screen
}

/// `RealmsUtil.convertToAgePresentationFromInstant`: the backup's age is the wall
/// clock's distance, not the animation clock's (`just now` for every row was wrong).
#[test]
fn a_backups_age_is_wall_clock_time() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert_eq!(
        age_presentation(now - 2 * 3_600_000),
        crate::lang::tr("mco.time.hoursAgo", &[&2i64 as &dyn std::fmt::Display])
    );
    assert_eq!(
        age_presentation(now - 3 * 86_400_000),
        crate::lang::tr("mco.time.daysAgo", &[&3i64 as &dyn std::fmt::Display])
    );
}

/// `RealmsBackupScreen.init`: Download Latest starts disabled and turns on with a
/// non-empty list; its click asks first (`downloadClicked`'s `infoPopupScreen`).
#[test]
fn the_download_button_needs_a_backup_and_asks_first() {
    let empty = backups_screen(server(7, None), Vec::new());
    let button = |screen: &Screen| {
        screen
            .buttons(800.0, 600.0)
            .into_iter()
            .find(|b| b.5 == 192)
            .expect("the download button")
    };
    assert!(!button(&empty).4);
    let mut full = backups_screen(server(7, None), vec![Backup::default()]);
    assert!(button(&full).4);
    // A click opens the info question over the list.
    full.click(Some(192), 0.0, 0.0, (800.0, 600.0));
    assert!(matches!(
        &full.subscreen,
        SubScreen::Popup(Popup::DownloadLatest { .. })
    ));
    // Cancel returns to a freshly read list.
    full.click(Some(51), 0.0, 0.0, (800.0, 600.0));
    assert!(matches!(
        &full.subscreen,
        SubScreen::Backups { backups: None, .. }
    ));
}

/// `checkDownloadSize`: a link of 5 GiB or more asks with
/// `warningAcknowledgePopupScreen` before any download starts.
#[test]
fn a_five_gigabyte_world_asks_before_downloading() {
    let answered: Job<u64> = Arc::new(Mutex::new(Some(download::SIZE_LIMIT)));
    let mut screen = download_screen(Some(answered));
    let _ = screen.poll();
    assert!(matches!(
        &screen.subscreen,
        SubScreen::Popup(Popup::DownloadOversized { .. })
    ));
    // OK starts the download; without a saves folder that fails at once.
    let _ = screen.click(Some(194), 0.0, 0.0, (800.0, 600.0));
    let SubScreen::DownloadLatest { error, done, .. } = &screen.subscreen else {
        panic!("the download screen");
    };
    assert!(*done);
    assert!(error.is_some());
}

/// `RealmsDownloadLatestWorldScreen`: the worker's answer turns Cancel into Done, and
/// Done returns to the backup list.
#[test]
fn a_finished_download_offers_done() {
    let mut screen = download_screen(None);
    if let SubScreen::DownloadLatest { job, .. } = &mut screen.subscreen {
        let answered: Job<Result<(), download::DownloadError>> = Arc::new(Mutex::new(Some(Ok(()))));
        *job = Some(answered);
    }
    let _ = screen.poll();
    let buttons = screen.buttons(800.0, 600.0);
    let done = buttons
        .iter()
        .find(|b| b.5 == 195)
        .expect("the footer button");
    assert_eq!(done.3, crate::lang::get("gui.done"));
    let _ = screen.click(Some(195), 0.0, 0.0, (800.0, 600.0));
    assert!(matches!(
        &screen.subscreen,
        SubScreen::Backups { backups: None, .. }
    ));
}

#[test]
fn backup_details_restore_the_scrolled_selection_on_back_and_escape() {
    // The last pair of row buttons fits in the title's u8 namespace (254, 255).
    let size = (800.0, 300.0);
    let mut list = vec![Backup::default(); 29];
    list[22].metadata.insert("gameMode".into(), "1".into());
    let mut screen = backups_screen(server(7, None), list);
    let offset = 21.0 * ROW_HEIGHT;
    if let SubScreen::Backups { scroll, .. } = &mut screen.subscreen {
        scroll.amount = offset;
    }
    screen.click(None, 400.0, 42.0, size);
    for escape in [false, true] {
        screen.click(Some(254), 400.0, 78.0, size);
        let SubScreen::BackupInfo { backup, .. } = &screen.subscreen else {
            panic!("Changes must open the visible backup, not select its row");
        };
        assert_eq!(backup.change_list["gameMode"], "1");
        if escape {
            assert!(!screen.escape());
        } else {
            screen.click(Some(191), 0.0, 0.0, size);
        }
        assert!(matches!(
            &screen.subscreen,
            SubScreen::Backups { selected: Some(21), scroll, .. } if scroll.amount == offset
        ));
    }
}

/// `RestoreTask.abortTask`: the task screen's Cancel stops the worker and returns to
/// the Worlds tab.
#[test]
fn cancelling_a_restore_aborts_its_worker() {
    let mut screen = backups_screen(server(7, None), vec![Backup::default()]);
    let abort = Arc::new(AtomicBool::new(false));
    let job: Job<Result<(), RealmsError>> = Arc::new(Mutex::new(None));
    if let SubScreen::Backups { restore_job, .. } = &mut screen.subscreen {
        *restore_job = Some(RestoreTask {
            job,
            abort: Arc::clone(&abort),
        });
    }
    let size = (800.0, 600.0);
    // The task replaces its parent. Neither a row nor a stale controller target
    // can open another screen or change selection behind Cancel.
    screen.click(None, 400.0, 42.0, size);
    screen.click(Some(192), 0.0, 0.0, size);
    assert!(matches!(
        screen.subscreen,
        SubScreen::Backups { selected: None, .. }
    ));
    assert!(!screen.list_stop());
    let buttons = screen.buttons(size.0, size.1);
    let [cancel] = buttons.as_slice() else {
        panic!("only Cancel should take focus");
    };
    assert!(cancel.4);
    screen.click(Some(cancel.5), 0.0, 0.0, size);
    assert!(abort.load(Ordering::Relaxed));
    assert!(matches!(
        &screen.subscreen,
        SubScreen::Configure {
            tab: ConfigureTab::Worlds,
            ..
        }
    ));
}

/// Transfer percentages and byte sizes round decimal midpoints half-up like Java's
/// `String.format(Locale.ROOT, ...)`.
#[test]
fn transfer_captions_round_decimal_midpoints_half_up() {
    assert_eq!(transfer_percent(0.0125), "1.3");
    assert_eq!(human_readable(512), "512 B");
    assert_eq!(human_readable(2560), "3 KB");
    assert_eq!(human_readable(1_342_177_280), "1.3 GB");
}

/// `AbstractSliderButton.onRelease` plays the down sound on every release of a
/// held slider: the settings distance sliders and the slot-options /
/// edit-code sliders report the release, and a release holding nothing is silent.
#[test]
fn releasing_a_held_realms_slider_reports_the_click_once() {
    let mut screen = listed(Vec::new());
    assert!(!screen.release(), "nothing held, no click");

    screen.settings_slider = Some(0);
    assert!(screen.release(), "the render-distance slider clicks");
    assert_eq!(screen.settings_slider, None);
    assert!(!screen.release(), "already released");

    screen.other_slider = Some(1);
    assert!(screen.release(), "the spawn-protection slider clicks");
    assert_eq!(screen.other_slider, None);

    screen.other_slider = Some(2);
    assert!(screen.release(), "the expiration slider clicks");

    // `Title::release` forwards the held-slider report to its caller (the
    // game plays the click), and stays silent when nothing is held.
    let mut title = crate::title::Title::new(
        std::path::PathBuf::new(),
        std::path::Path::new("/nonexistent/horizon-test-resources"),
        "",
    );
    let mut held = listed(Vec::new());
    held.settings_slider = Some(0);
    title.mode = crate::title::Mode::Realms(held);
    assert!(title.release(), "the title forwards the held slider");
    assert!(!title.release(), "nothing held through the title, no click");
}
