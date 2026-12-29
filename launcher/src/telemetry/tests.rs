use super::*;

/// The official server's count through its SRV record, from the live server (network):
/// `cargo test --lib official_count -- --ignored`. Its port 25565 is another server.
#[test]
#[ignore = "asks the live official server"]
fn official_count_follows_the_srv_record() {
    let (host, port) =
        horizon_platform::protocol::server_redirect(crate::server_list::OFFICIAL_ADDRESS, 25565);
    assert_eq!(
        (host.trim_end_matches('.'), port),
        ("play.playhorizon.dev", 24454)
    );
    assert!(official_players(crate::server_list::OFFICIAL_ADDRESS).is_some());
    assert_eq!(official_players(""), None);
}

#[test]
fn the_stats_page_is_on_the_website() {
    assert_eq!(
        stats_url("https://playhorizon.dev").as_deref(),
        Some("https://playhorizon.dev/stats")
    );
    assert_eq!(
        stats_url("https://example.org/horizon/").as_deref(),
        Some("https://example.org/horizon/stats")
    );
    assert_eq!(stats_url(""), None);
    assert_eq!(stats_url("javascript:alert(1)"), None);
}

#[test]
fn kinds_are_named_in_plain_words_or_short() {
    let names = |n: &[&str]| parse_kinds(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(
        names(&["performance", "crash"]).unwrap(),
        [Kind::Perf, Kind::Crash]
    );
    assert_eq!(names(&["all"]).unwrap(), Kind::ALL);
    assert!(names(&["everything"]).is_err());
}

/// "View what would be sent" and `data show` list every hardware field.
#[test]
fn the_example_shows_every_hardware_field() {
    let json = serde_json::to_string(&with_example_gpu(System::detect())).unwrap();
    let fields = "os os_version arch cpu threads cores cpu_base_mhz cpu_boost_mhz ram_gb gpu \
            gpu_vendor gpu_kind vram_mb driver backend storage width height refresh_hz scale power form";
    for field in fields.split_whitespace() {
        assert!(
            json.contains(&format!("\"{field}\":")),
            "{field} missing from {json}"
        );
    }
}

#[test]
fn a_copied_crash_report_keeps_diagnostics_and_hides_private_details() {
    let report = "---- Horizon Crash Report ----\n\
            Description: Render thread failed\n\
            -- System Details --\n\
            Details:\n\tServer: private.example.invalid:25565\n\tGraphics: Fixture GPU\n\tPlayer: FixturePlayer\n\
            -- Last 2 log lines --\n\
            [Render/INFO]: [CHAT] FixturePlayer wrote a message\n\
            [Render/INFO]: Joining private.example.invalid:25565 as a 26.3 server";

    assert_eq!(
        report_log(report, &Scrubber::bare().term("FixturePlayer")),
        "---- Horizon Crash Report ----\n\
             Description: Render thread failed\n\
             -- System Details --\n\
             Details:\n\tServer: <server>\n\tGraphics: Fixture GPU\n\tPlayer: <private>\n\
             -- Last 2 log lines --\n\
             [Render/INFO]: Joining <server> as a 26.3 server"
    );
}

#[test]
fn a_copied_report_hides_worlds_from_the_crashed_instance() {
    let root = tempfile::tempdir().unwrap();
    let default = root.path().join("default");
    let crashed = root.path().join("crashed");
    std::fs::create_dir_all(default.join("saves/DefaultWorld")).unwrap();
    std::fs::create_dir_all(crashed.join("saves/FixtureCastle")).unwrap();
    let report = "Failed to load datapacks for FixtureCastle";

    assert_eq!(report_log(report, &scrubber_for_home(&default)), report);
    assert_eq!(
        report_log(report, &scrubber_for_home(&crashed)),
        "Failed to load datapacks for <private>"
    );
    assert_eq!(scrub_crash_report_for_home(report, &default), report);
    assert_eq!(
        scrub_crash_report_for_home(report, &crashed),
        "Failed to load datapacks for <private>"
    );
}

#[test]
fn a_report_log_hides_resource_pack_download_details() {
    let log = "[10:00:00] [Download/ERROR]: Horizon: failed to download https://pack.example.invalid/pack.zip?fixture=one: request failed\n\
            [10:00:01] [Download/ERROR]: Horizon: failed to log download of https://pack.example.invalid/pack.zip?fixture=two: disk full\n\
            [10:00:02] [Render thread/INFO]: Reloading resource packs";

    assert_eq!(
        report_log(log, &Scrubber::bare()),
        "[10:00:00] [Download/ERROR]: Horizon: failed to download <server>\n\
             [10:00:01] [Download/ERROR]: Horizon: failed to log download of <server>\n\
             [10:00:02] [Render thread/INFO]: Reloading resource packs"
    );
}

/// The lines the game writes when it joins a server, and a failed lookup, name the address
/// as the player typed it: a host name no pattern of the scrubber finds.
#[test]
fn a_crash_report_masks_its_server_field_and_named_hosts() {
    let report = "-- Connection --\nDetails:\n\tServer: my-private-smp.example.com:25565\n\
            [10:00:00] [Server Connector #1/INFO]: Connecting to my-private-smp.example.com, 25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by my-private-smp.example.com";
    let scrubbed = scrub_crash_report_with(report, &Scrubber::bare());
    assert!(scrubbed.contains("\tServer: <server>"), "{scrubbed}");
    assert!(
        !scrubbed.contains("my-private-smp.example.com"),
        "{scrubbed}"
    );
}

#[test]
fn a_copied_crash_report_keeps_no_chat_lines() {
    let report = "-- Connection --\nDetails:\n\tServer: mc.example.net:25565\n\
            [10:00:00] [Render thread/INFO]: [CHAT] hello from mc.example.net\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: no route";
    let scrubbed = scrub_crash_report_with(report, &Scrubber::bare());
    assert!(!scrubbed.contains("[CHAT]"), "{scrubbed}");
    assert!(scrubbed.contains("no route"), "{scrubbed}");
}

#[test]
fn a_crash_report_harvests_its_server_field_host_without_a_connecting_line() {
    let report = "-- Connection --\nDetails:\n\tServer: MC.Example.Net:25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by mc.example.net";
    let scrubbed = scrub_crash_report_with(report, &Scrubber::bare());
    assert!(scrubbed.contains("\tServer: <server>"), "{scrubbed}");
    assert!(
        !scrubbed.to_lowercase().contains("mc.example.net"),
        "{scrubbed}"
    );
}

#[test]
fn a_report_log_hides_a_named_host_in_any_case() {
    let log = "[10:00:00] [Server Connector #1/INFO]: Connecting to MC.Example.Net, 25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by mc.example.net\n\
            [10:00:02] [Render thread/INFO]: Horizon: disconnected: kicked by MC.EXAMPLE.NET";
    let scrubbed = report_log(log, &Scrubber::bare());
    assert!(
        !scrubbed.to_lowercase().contains("mc.example.net"),
        "{scrubbed}"
    );
}

#[test]
fn a_report_log_hides_a_host_named_only_outside_the_kept_tail() {
    let body = "[10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by mc.example.net";
    let wide = "[09:00:00] [Server Connector #1/INFO]: Connecting to mc.example.net, 25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by mc.example.net";
    let scrubbed = report_log_harvesting(body, wide, &Scrubber::bare());
    assert!(
        !scrubbed.to_lowercase().contains("mc.example.net"),
        "{scrubbed}"
    );
    assert!(scrubbed.contains("kicked by"), "{scrubbed}");
}

#[test]
fn scrubber_for_home_hides_saved_server_hosts() {
    let root = tempfile::tempdir().unwrap();
    let mut list = crate::server_list::List::load(root.path());
    list.add("Private SMP", "secret-smp.example.net:25565")
        .unwrap();
    list.add("Home", "pi:25565").unwrap();
    list.save(root.path()).unwrap();
    assert_eq!(
        scrubber_for_home(root.path()).scrub("connection to pi timed out, ping"),
        "connection to <private> timed out, ping"
    );
    let scrubbed = report_log(
        "[10:00:01] [Render thread/INFO]: Horizon: disconnected: kicked by SECRET-SMP.example.net",
        &scrubber_for_home(root.path()),
    );
    assert!(
        !scrubbed.to_lowercase().contains("secret-smp.example.net"),
        "{scrubbed}"
    );
    assert!(scrubbed.contains("kicked by <private>"), "{scrubbed}");
}

#[test]
fn an_ipv6_connecting_line_does_not_mangle_log_separators() {
    let log = "[10:00:00] [Server Connector #1/INFO]: Connecting to ::1, 25565\n\
            [10:00:01] [Render thread/INFO]: Horizon: disconnected: no route";
    assert_eq!(
        report_log(log, &Scrubber::bare()),
        "[10:00:00] [Server Connector #1/INFO]: Connecting to <server>, 25565\n\
             [10:00:01] [Render thread/INFO]: Horizon: disconnected: no route"
    );
}

#[test]
fn a_report_log_keeps_the_lines_but_not_the_server_names() {
    let log = "[10:00:00] [Server Connector #1/INFO]: Connecting to my-private-smp.example.com, 25565\n\
            [10:00:01] [Render thread/INFO]: Joining my-private-smp.example.com:25565 as a 1.20.4 server\n\
            [10:00:02] [Render thread/INFO]: Horizon: could not join server: Unknown host my-private-smp.example.com: failed to lookup\n\
            [10:00:03] [Render thread/INFO]: Horizon: reconnecting to my-private-smp.example.com in 5 s\n\
            [10:00:04] [Render thread/INFO]: [CHAT] <Ana> my-private-smp.example.com\n\
            [10:00:05] [Render thread/INFO]: Horizon: disconnected: Invalid server address: my-private-smp.example.com:99999\n\
            [10:00:06] [Render thread/INFO]: Horizon: disconnected: Connection to my-private-smp.example.com:25565 timed out\n\
            [10:00:07] [Render thread/INFO]: Horizon: older_server ping failed for my-private-smp.example.com: timed out\n\
            [10:00:08] [Render thread/INFO]: Horizon: older_server ping for my-private-smp.example.com returned no valid protocol number\n\
            [10:00:09] [Render thread/INFO]: Reloading resource packs\n";
    let kept = report_log(log, &Scrubber::bare());
    assert!(!kept.contains("example.com"), "{kept}");
    assert!(!kept.contains("CHAT"), "{kept}");
    for line in [
        "Connecting to <server>, 25565",
        "Joining <server> as a 1.20.4 server",
        "could not join server: Unknown host <server>: failed to lookup",
        "reconnecting to <server> in 5 s",
        "disconnected: Invalid server address: <server>",
        "disconnected: Connection to <private>:25565 timed out",
        "older_server ping failed for <server>: timed out",
        "older_server ping for <server> returned no valid protocol number",
        "Reloading resource packs",
    ] {
        assert!(kept.contains(line), "{line} missing from {kept}");
    }
}

/// A benchmark report is scrubbed in its strings — keys and values, paths, mail,
/// addresses, accounts — while its numbers and plain strings stay as written.
#[test]
fn a_benchmark_report_is_scrubbed_in_its_strings() {
    let dir = temp_home("benchmark-report");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("report.json");
    std::fs::write(
        &path,
        r#"{"note":"at /home/someuser999/save, mail ana.b@example.org from 192.168.1.20:25565 uuid 069a79f4-44e9-4726-a5be-fca90e38aaf5","seed":"12345","nested":{"k":[1,"vulkan"]},"/home/someuser999":1}"#,
    )
    .unwrap();
    let item = benchmark_report_with(&path, &Scrubber::bare()).unwrap();
    let Payload::Benchmark(report) = item.payload else {
        panic!("a benchmark item");
    };
    assert_eq!(
        report,
        serde_json::json!({
            "note": "at /home/<user>/save, mail <email> from <ip> uuid <uuid>",
            "seed": "12345",
            "nested": {"k": [1, "vulkan"]},
            "/home/<user>": 1,
        })
    );
    std::fs::write(&path, "[1, 2]").unwrap();
    assert!(benchmark_report_with(&path, &Scrubber::bare())
        .unwrap_err()
        .contains("a benchmark report is a JSON object"));
    std::fs::write(&path, "not json").unwrap();
    assert!(benchmark_report_with(&path, &Scrubber::bare())
        .unwrap_err()
        .contains("not a JSON report"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn every_kind_has_a_switch() {
    assert!(Kind::ALL.iter().all(|&k| !label(k).is_empty()));
}

/// The help names what the reports hold beyond the summaries: a perf report's slow
/// frames by their longest step, and a crash report's stack, thread, version, the
/// native mod it names, and the full machine record.
#[test]
fn the_help_describes_slow_frames_and_the_full_crash_record() {
    let what = |kind: Kind| SWITCHES.iter().find(|s| s.0 == kind).map_or("", |s| s.3);
    let perf = what(Kind::Perf);
    for needle in ["slow frames", "250 ms", "step"] {
        assert!(perf.contains(needle), "{needle:?} missing from: {perf}");
    }
    let crash = what(Kind::Crash);
    for needle in ["version", "stack", "thread", "native mod", "machine record"] {
        assert!(crash.contains(needle), "{needle:?} missing from: {crash}");
    }
    for assurance in ["No log", "no world or server", "no user name in paths"] {
        assert!(
            crash.contains(assurance),
            "{assurance:?} missing from: {crash}"
        );
    }
}

/// With sending turned off the server can't be asked, so "Delete my data" keeps the install's
/// ID, as when the server can't be reached: what was sent under it can still be deleted. Only
/// a deletion the server answered gives the install a new ID.
#[test]
fn deleting_with_sending_off_keeps_the_id_to_ask_again() {
    let home = std::env::temp_dir().join(format!(
        "horizon-launcher-delete-my-data-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    let mut consent = Consent::load(&home);
    consent.answer(Choices::ALL);
    consent.save(&home).unwrap();
    let id = consent.install_id.clone();
    let off = delete_my_data_in(&home, None, |_, _, _| panic!("the server isn't asked"));
    assert!(off.unwrap_err().contains("HORIZON_TELEMETRY_URL=off"));
    assert_eq!(Consent::load(&home).install_id, id);
    let secret = consent.delete_secret.clone();
    let asked = std::cell::Cell::new(false);
    let said = delete_my_data_in(
        &home,
        Some("https://example.org".into()),
        |_, from, proof| {
            asked.set(from == id && proof == secret && !proof.is_empty());
            // No batch can leave until the install has its new ID.
            let lock = std::fs::File::open(horizon_telemetry::dir(&home).join("upload.lock"));
            assert!(lock.unwrap().try_lock().is_err());
            Ok(())
        },
    )
    .unwrap();
    assert!(asked.get() && said.contains("deleted everything"), "{said}");
    assert_ne!(Consent::load(&home).install_id, id);
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_deletion_that_cannot_be_locked_does_not_ask_the_server() {
    let home = std::env::temp_dir().join(format!(
        "horizon-launcher-delete-unlocked-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    let mut consent = Consent::load(&home);
    consent.answer(Choices::ALL);
    consent.save(&home).unwrap();
    let item = Item::new(Source::Launcher, "0.1.5", Payload::Crash(Crash::default()));
    assert!(outbox::push(&home, &item).unwrap());
    let refused = |why: &str| {
        let error = delete_my_data_in(&home, Some("https://example.org".into()), |_, _, _| {
            panic!("the server isn't asked")
        })
        .unwrap_err();
        assert!(error.contains(why), "{error}");
        assert_eq!(Consent::load(&home), consent);
        assert_eq!(outbox::pending(&home).len(), 1);
    };
    // While a batch is out it doesn't wait: the window would stand still.
    let batch = upload::hold(&home).unwrap();
    refused("Reports are being sent right now");
    drop(batch);
    // A folder in the lock file's place can't be locked.
    let lock = horizon_telemetry::dir(&home).join("upload.lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    refused("could not be paused");
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_refused_deletion_keeps_the_id_and_the_waiting_items() {
    let home = std::env::temp_dir().join(format!(
        "horizon-launcher-delete-refused-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    let mut consent = Consent::load(&home);
    consent.answer(Choices::ALL);
    consent.save(&home).unwrap();
    let id = consent.install_id.clone();
    let item = Item::new(Source::Launcher, "0.1.5", Payload::Crash(Crash::default()));
    assert!(outbox::push(&home, &item).unwrap());
    let refused = delete_my_data_in(&home, Some("https://example.org".into()), |_, _, _| {
        Err(
            "the server refused this deletion (403): no valid delete secret is \
                     registered for this install"
                .into(),
        )
    })
    .unwrap_err();
    assert!(refused.contains("refused"), "{refused}");
    assert!(
        !refused.contains("could not be reached"),
        "a refusal is not a connection failure: {refused}"
    );
    assert_eq!(Consent::load(&home).install_id, id);
    assert_eq!(outbox::pending(&home).len(), 1, "still waiting to be sent");
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn deleting_a_legacy_install_presents_a_minted_persisted_secret() {
    let home = std::env::temp_dir().join(format!(
        "horizon-launcher-delete-legacy-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    let mut consent = Consent::load(&home);
    consent.answer(Choices::ALL);
    consent.delete_secret.clear();
    consent.save(&home).unwrap();
    let id = consent.install_id.clone();
    let at_delete = home.clone();
    let presented = std::cell::Cell::new(String::new());
    let persisted = std::cell::Cell::new(false);
    let said = delete_my_data_in(
        &home,
        Some("https://example.org".into()),
        |_, from, proof| {
            persisted.set(Consent::load(&at_delete).delete_secret == proof);
            presented.set(proof.to_owned());
            assert_eq!(from, id);
            Ok(())
        },
    )
    .unwrap();
    assert!(said.contains("deleted everything"), "{said}");
    let presented = presented.take();
    assert!(
        horizon_telemetry::consent::is_delete_secret(&presented),
        "a legacy install mints a real secret: {presented}"
    );
    assert!(persisted.get(), "the presented secret was saved first");
    std::fs::remove_dir_all(&home).unwrap();
}

/// A legacy install whose freshly minted secret cannot be saved keeps its ID and
/// waiting items, and the server is never asked with a secret this machine may not
/// retain (no upload would ever register its hash).
#[cfg(unix)]
#[test]
fn deleting_a_legacy_install_with_an_unsavable_secret_asks_nothing() {
    use std::os::unix::fs::PermissionsExt;

    let home = std::env::temp_dir().join(format!(
        "horizon-launcher-delete-unsaved-secret-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    let mut consent = Consent::load(&home);
    consent.answer(Choices::ALL);
    consent.delete_secret.clear();
    consent.save(&home).unwrap();
    let id = consent.install_id.clone();
    let item = Item::new(Source::Launcher, "0.1.5", Payload::Crash(Crash::default()));
    assert!(outbox::push(&home, &item).unwrap());
    let dir = horizon_telemetry::dir(&home);
    // The lock can still be taken: the secret alone can't be saved.
    drop(upload::hold(&home).unwrap());
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let asked = std::cell::Cell::new(false);
    let refused = delete_my_data_in(&home, Some("https://example.org".into()), |_, _, _| {
        asked.set(true);
        Ok(())
    })
    .unwrap_err();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(refused.contains("could not be saved"), "{refused}");
    assert!(!asked.get(), "an unsaved secret is never presented");
    assert_eq!(Consent::load(&home).install_id, id);
    assert_eq!(outbox::pending(&home).len(), 1, "still waiting to be sent");
    std::fs::remove_dir_all(&home).unwrap();
}

/// An empty main home of its own under the system's temporary folder.
fn temp_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("horizon-launcher-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    home
}

fn answer_all(home: &Path) {
    let mut consent = Consent::load(home);
    consent.answer(Choices::ALL);
    consent.save(home).unwrap();
}

/// Keeps `item` in the profile at `main/<rel>` (as a game played from there would) and
/// returns that profile home.
fn seed_profile(main: &Path, rel: &str, item: &Item) -> PathBuf {
    let profile = main.join(rel);
    answer_all(&profile);
    assert!(outbox::push(&profile, item).unwrap());
    profile
}

fn crash() -> Item {
    Item::new(Source::Game, "v1", Payload::Crash(Crash::default()))
}

#[test]
fn reports_waiting_in_profiles_count_as_waiting_and_move_to_the_main_outbox_on_send() {
    let main = temp_home("profile-gather");
    answer_all(&main);
    let port = seed_profile(&main, "ports/small/home", &crash());
    let pack = seed_profile(&main, "horizon-packs/cozy/home", &crash());
    let instance = seed_profile(&main, "instances/quiet", &crash());
    assert_eq!(
        status_in(&main)["waiting"],
        3,
        "all three profiles are waiting"
    );
    gather_profile_outboxes(&main);
    assert!(outbox::pending(&port).is_empty(), "the port copy is gone");
    assert!(outbox::pending(&pack).is_empty(), "the pack copy is gone");
    assert!(
        outbox::pending(&instance).is_empty(),
        "the instance copy is gone"
    );
    assert_eq!(
        outbox::pending(&main).len(),
        3,
        "all three moved to the main outbox"
    );
    assert_eq!(status_in(&main)["waiting"], 3, "still waiting, now in main");
    std::fs::remove_dir_all(&main).unwrap();
}

#[test]
fn a_profile_report_over_the_main_daily_cap_stays_in_its_profile() {
    let main = temp_home("profile-cap");
    answer_all(&main);
    for _ in 0..Kind::Crash.daily_cap() {
        assert!(outbox::push(&main, &crash()).unwrap());
    }
    let port = seed_profile(&main, "ports/small/home", &crash());
    gather_profile_outboxes(&main);
    assert_eq!(
        outbox::pending(&port).len(),
        1,
        "over today's cap, it waits for a later send"
    );
    assert_eq!(
        outbox::pending(&main).len(),
        Kind::Crash.daily_cap() as usize
    );
    std::fs::remove_dir_all(&main).unwrap();
}

#[test]
fn gathering_drops_profile_reports_the_main_answer_refuses() {
    let main = temp_home("profile-refused");
    let mut consent = Consent::load(&main);
    consent.answer(Choices::NONE);
    consent.save(&main).unwrap();
    let port = seed_profile(&main, "ports/small/home", &crash());
    gather_profile_outboxes(&main);
    assert!(outbox::pending(&port).is_empty(), "refused, so dropped");
    assert!(outbox::pending(&main).is_empty(), "and never kept in main");
    std::fs::remove_dir_all(&main).unwrap();
}

#[test]
fn turning_a_kind_off_also_drops_it_from_profile_outboxes() {
    let main = temp_home("profile-answer");
    answer_all(&main);
    let port = seed_profile(&main, "ports/small/home", &crash());
    let bug = Item::new(
        Source::Launcher,
        "0.1.5",
        Payload::Bug(Bug {
            text: "a bug".into(),
            ..Bug::default()
        }),
    );
    assert!(outbox::push(&port, &bug).unwrap());
    answer_in(
        &main,
        Choices {
            crashes: true,
            ..Choices::NONE
        },
    )
    .unwrap();
    let waiting: Vec<Kind> = outbox::pending(&port)
        .iter()
        .map(|(_, i)| i.kind())
        .collect();
    assert_eq!(
        waiting,
        [Kind::Crash],
        "the bug report went, the crash stayed"
    );
    std::fs::remove_dir_all(&main).unwrap();
}

#[test]
fn deleting_my_data_clears_profile_outboxes_only_when_the_deletion_happens() {
    let main = temp_home("profile-delete");
    answer_all(&main);
    assert!(outbox::push(&main, &crash()).unwrap());
    let port = seed_profile(&main, "ports/small/home", &crash());
    let refused = delete_my_data_in(&main, Some("https://example.org".into()), |_, _, _| {
        Err("the server refused this deletion (403): no valid delete secret is registered".into())
    })
    .unwrap_err();
    assert!(refused.contains("refused"), "{refused}");
    assert_eq!(
        outbox::pending(&port).len(),
        1,
        "a refused deletion keeps waiting items"
    );
    let said =
        delete_my_data_in(&main, Some("https://example.org".into()), |_, _, _| Ok(())).unwrap();
    assert!(said.contains("deleted everything"), "{said}");
    assert!(
        outbox::pending(&port).is_empty(),
        "the profile copy went too"
    );
    assert!(outbox::pending(&main).is_empty());
    std::fs::remove_dir_all(&main).unwrap();
}

#[test]
fn deleting_with_sending_off_also_clears_profile_outboxes() {
    let main = temp_home("profile-delete-off");
    answer_all(&main);
    let port = seed_profile(&main, "ports/small/home", &crash());
    let off =
        delete_my_data_in(&main, None, |_, _, _| panic!("the server isn't asked")).unwrap_err();
    assert!(off.contains("HORIZON_TELEMETRY_URL=off"), "{off}");
    assert!(
        outbox::pending(&port).is_empty(),
        "nothing is left waiting anywhere"
    );
    std::fs::remove_dir_all(&main).unwrap();
}

/// A profile whose `telemetry` folder, or the `outbox` in it, is a link is skipped
/// entirely: following it could count, gather or delete files outside the profile.
#[cfg(unix)]
#[test]
fn profiles_with_linked_telemetry_folders_are_skipped_and_their_targets_untouched() {
    use std::os::unix::fs::symlink;

    let main = temp_home("profile-linked");
    answer_all(&main);
    let outside = temp_home("profile-linked-outside");
    // Two outside outboxes, each holding one waiting item and one other file.
    let mut targets = Vec::new();
    for name in ["linked-telemetry", "linked-outbox"] {
        let outbox = outside.join(name).join("outbox");
        std::fs::create_dir_all(&outbox).unwrap();
        std::fs::write(
            outbox.join("000001-crash-x.json"),
            serde_json::to_vec(&crash()).unwrap(),
        )
        .unwrap();
        std::fs::write(outbox.join("keep.txt"), b"keep").unwrap();
        targets.push(outbox);
    }
    // ports/<slug>/home with its whole telemetry folder linked outside.
    let linked_telemetry = main.join("ports/linked-telemetry/home");
    std::fs::create_dir_all(&linked_telemetry).unwrap();
    symlink(
        outside.join("linked-telemetry"),
        linked_telemetry.join("telemetry"),
    )
    .unwrap();
    // ports/<slug>/home with only its outbox linked outside.
    let linked_outbox = main.join("ports/linked-outbox/home");
    std::fs::create_dir_all(linked_outbox.join("telemetry")).unwrap();
    symlink(
        outside.join("linked-outbox/outbox"),
        linked_outbox.join("telemetry/outbox"),
    )
    .unwrap();

    assert_eq!(waiting_in(&main), 0, "linked profiles are not counted");
    gather_profile_outboxes(&main);
    assert!(outbox::pending(&main).is_empty(), "nothing was gathered");
    let said =
        delete_my_data_in(&main, Some("https://example.org".into()), |_, _, _| Ok(())).unwrap();
    assert!(said.contains("deleted everything"), "{said}");
    for outbox in &targets {
        assert!(
            outbox.join("000001-crash-x.json").is_file(),
            "the outside item is untouched: {}",
            outbox.display()
        );
        assert_eq!(
            std::fs::read(outbox.join("keep.txt")).unwrap(),
            b"keep",
            "nothing outside the profile was deleted"
        );
    }
    std::fs::remove_dir_all(&main).unwrap();
    std::fs::remove_dir_all(&outside).unwrap();
}

#[test]
fn another_launcher_cannot_save_an_answer_during_deletion() {
    let home = temp_home("concurrent-answer");
    answer_all(&home);
    let old = Consent::load(&home);
    delete_my_data_in(&home, Some("mock".into()), |_, _, _| {
        assert!(answer_in(&home, Choices::NONE).is_err());
        Ok(())
    })
    .unwrap();
    let fresh = answer_in(&home, Choices::NONE).unwrap();
    assert_ne!(fresh.install_id, old.install_id);
    assert_ne!(fresh.delete_secret, old.delete_secret);
    assert_eq!(Consent::load(&home), fresh);
    std::fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn confirmed_deletion_survives_a_failed_local_write() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("failed-rotation");
    answer_all(&home);
    let old = Consent::load(&home);
    let dir = horizon_telemetry::dir(&home);
    let result = delete_my_data_in(&home, Some("mock".into()), |_, id, _| {
        assert_eq!(id, old.install_id);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        Ok(())
    });
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err());
    let saved = Consent::load(&home);
    assert_ne!(saved.install_id, old.install_id);
    assert!(!saved.allows(Kind::Crash));
    delete_my_data_in(&home, Some("mock".into()), |_, _, _| Ok(())).unwrap();
    let fresh = Consent::load(&home);
    assert!(fresh.allows(Kind::Crash));
    assert_ne!(fresh.install_id, old.install_id);
    assert_ne!(fresh.delete_secret, old.delete_secret);
    std::fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn an_interrupted_deletion_can_be_retried_after_changing_choices() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("interrupted-delete");
    answer_all(&home);
    let old = Consent::load(&home);
    let dir = horizon_telemetry::dir(&home);
    let result = delete_my_data_in(&home, Some("mock".into()), |_, _, _| {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        Err("offline".into())
    });
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err());
    let choices = Choices {
        crashes: true,
        ..Choices::NONE
    };
    let saved = answer_in(&home, choices).unwrap();
    assert!(!saved.allows(Kind::Crash));
    let mut retried = false;
    delete_my_data_in(&home, Some("mock".into()), |_, id, secret| {
        assert_eq!(id, old.install_id);
        assert_eq!(secret, old.delete_secret);
        retried = true;
        Ok(())
    })
    .unwrap();
    assert!(retried);
    let fresh = Consent::load(&home);
    assert_eq!(fresh.choices, choices);
    assert!(fresh.allows(Kind::Crash));
    assert_ne!(fresh.install_id, old.install_id);
    assert_ne!(fresh.delete_secret, old.delete_secret);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn refused_pending_deletion_does_not_suggest_reactivating_the_install() {
    let home = temp_home("pending-refused");
    answer_all(&home);
    let mut pending = Consent::load(&home);
    pending.pending_delete = std::mem::take(&mut pending.install_id);
    pending.save(&home).unwrap();
    let error = delete_my_data_in(&home, Some("mock".into()), |_, _, _| {
        Err("the server refused this deletion (403): no valid delete secret is registered".into())
    })
    .unwrap_err();
    assert!(error.contains("403"));
    assert!(!error.contains("once an upload"), "{error}");
    assert_eq!(Consent::load(&home), pending);
    std::fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn unreadable_consent_preserves_an_interrupted_deletion() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("unreadable-delete");
    answer_all(&home);
    let mut pending = Consent::load(&home);
    pending.pending_delete = std::mem::take(&mut pending.install_id);
    pending.save(&home).unwrap();
    let path = Consent::path(&home);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let retry = delete_my_data_in(&home, Some("mock".into()), |_, _, _| {
        panic!("unreadable proof")
    });
    let answer = answer_in(&home, Choices::ALL);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(retry.is_err());
    assert!(answer.is_err());
    assert_eq!(Consent::load(&home), pending);
    std::fs::remove_dir_all(home).unwrap();
}
