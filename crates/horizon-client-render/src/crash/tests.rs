use super::*;
use mod_api::__private::game::*;

/// The panic hook is process-wide: tests that swap it hold this so they never overlap.
static PANIC_HOOK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Installs a panic hook that forwards any panic for which `handle` returns `false` to the
/// previous hook, and restores the previous hook when dropped (including on unwind).
/// Callers must hold [`PANIC_HOOK`].
fn scoped_panic_hook(
    handle: impl Fn(&std::panic::PanicHookInfo<'_>) -> bool + Send + Sync + 'static,
) -> impl Drop {
    type Hook = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync + 'static>;
    struct Restore(Option<std::sync::Arc<Hook>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(previous) = self.0.take() {
                let restore = move || {
                    std::panic::set_hook(Box::new(move |info| previous(info)));
                };
                // `std::panic::set_hook` panics if called from an unwinding thread.
                if std::thread::panicking() {
                    let _ = std::thread::spawn(restore).join();
                } else {
                    restore();
                }
            }
        }
    }
    let previous = std::sync::Arc::new(std::panic::take_hook());
    let fallback = std::sync::Arc::clone(&previous);
    std::panic::set_hook(Box::new(move |info| {
        if !handle(info) {
            fallback(info);
        }
    }));
    Restore(Some(previous))
}

#[test]
fn reporting_threads_write_once_and_contained_server_panics_write_nothing() {
    let _lock = PANIC_HOOK.lock().unwrap_or_else(|e| e.into_inner());
    for (name, native, contained, count, title) in [
        (
            "Server thread",
            false,
            false,
            1,
            "Exception in server tick loop",
        ),
        (
            "Server thread",
            true,
            false,
            1,
            "Exception in server tick loop",
        ),
        ("Server thread", false, true, 0, ""),
        ("main", false, false, 1, "Unexpected error"),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_path_buf();
        let previous = std::panic::take_hook();
        REPORTED.store(false, Ordering::SeqCst);
        install(
            home.clone(),
            if name == "main" { "server" } else { "client" },
        );
        let result = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let crash = || {
                    let _guard = native.then(|| {
                        enter_native_mod(ModCall {
                            id: "example:broken",
                            hook: "server_tick",
                            part: None,
                        })
                    });
                    panic!("posted server crash 3494");
                };
                if contained {
                    assert!(contain(crash).is_err());
                } else {
                    crash();
                }
            })
            .unwrap()
            .join();
        std::panic::set_hook(previous);
        assert_eq!(result.is_ok(), contained);
        let reports: Vec<_> = std::fs::read_dir(home.join("crash-reports"))
            .into_iter()
            .flatten()
            .map(|p| p.unwrap().path())
            .collect();
        assert_eq!(reports.len(), count);
        if count == 1 {
            // Both are server reports: `main` is installed as a dedicated server here,
            // and the integrated server thread writes its own even under a client install.
            let file = reports[0]
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            assert!(file.ends_with("-server.txt"), "{file}");
            let text = std::fs::read_to_string(&reports[0]).unwrap();
            assert!(text.contains(&format!("Description: {title}")));
            assert!(text.contains("posted server crash 3494"));
            if name == "Server thread" {
                assert!(text.contains("Server thread"));
            }
            if native {
                assert!(text.contains("in native mod example:broken, hook server_tick"));
            }
        }
        REPORTED.store(false, Ordering::SeqCst);
        SERVER_CRASHED.store(false, std::sync::atomic::Ordering::Release);
    }
}

static EMERGENCY_TEST_LOCK: Mutex<()> = Mutex::new(());

fn reset_emergency_save() {
    *EMERGENCY_SAVE.lock().unwrap() = None;
    EMERGENCY_SAVE_STATE.store(SAVE_NOT_STARTED, Ordering::Release);
}

#[test]
fn emergency_save_second_caller_waits_for_save() {
    let _serial = EMERGENCY_TEST_LOCK.lock().unwrap();
    reset_emergency_save();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let saved = std::sync::Arc::new(AtomicBool::new(false));
    let (started, running) = std::sync::mpsc::channel();
    let (count, flag) = (calls.clone(), saved.clone());
    let _hook = on_emergency_save(move || {
        count.fetch_add(1, Ordering::Relaxed);
        started.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        flag.store(true, Ordering::Release);
    });
    let first = std::thread::spawn(emergency_save);
    running.recv_timeout(Duration::from_secs(2)).unwrap();
    let second = std::thread::spawn(move || {
        emergency_save();
        assert!(saved.load(Ordering::Acquire));
    });
    first.join().unwrap();
    second.join().unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn emergency_save_waiter_times_out() {
    let _serial = EMERGENCY_TEST_LOCK.lock().unwrap();
    reset_emergency_save();
    EMERGENCY_SAVE_STATE.store(SAVE_RUNNING, Ordering::Release);
    let bound = Duration::from_millis(20);
    let started = Instant::now();
    emergency_save_with_timeout(bound);
    assert!(started.elapsed() >= bound);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn emergency_save_registry_calls_once_replaces_and_unregisters() {
    use std::sync::{Arc, atomic::AtomicUsize};
    let _serial = EMERGENCY_TEST_LOCK.lock().unwrap();
    reset_emergency_save();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let old = on_emergency_save(move || {
        count.fetch_add(1, Ordering::Relaxed);
    });
    emergency_save();
    emergency_save();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    reset_emergency_save();
    let count = calls.clone();
    let replaced = on_emergency_save(move || {
        count.fetch_add(10, Ordering::Relaxed);
    });
    let count = calls.clone();
    let latest = on_emergency_save(move || {
        count.fetch_add(100, Ordering::Relaxed);
    });
    drop(old);
    drop(replaced);
    emergency_save();
    assert_eq!(calls.load(Ordering::Relaxed), 101);
    reset_emergency_save();
    let count = calls.clone();
    let removed = on_emergency_save(move || {
        count.fetch_add(1000, Ordering::Relaxed);
    });
    drop(removed);
    emergency_save();
    assert_eq!(calls.load(Ordering::Relaxed), 101);
    drop(latest);
}

/// Ends the process, so it runs in a child: this test again, with the folder in the environment.
#[test]
#[ignore = "daily"]
fn a_fatal_end_reports_and_saves_without_unwinding_the_caller() {
    const CHILD: &str = "HORIZON_TEST_FATAL_END";
    struct Stalled(PathBuf);
    impl Drop for Stalled {
        fn drop(&mut self) {
            let _ = std::fs::write(self.0.join("unwound"), "");
        }
    }
    if let Some(home) = std::env::var_os(CHILD).map(PathBuf::from) {
        install(home.clone(), "client");
        let saved = home.join("saved");
        let _save = on_emergency_save(move || std::fs::write(&saved, "").unwrap());
        let _surface = Stalled(home);
        end_from_worker("the driver stopped answering".into());
        unreachable!("the hook ends the process");
    }
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--include-ignored",
            "--exact",
            "crash::tests::a_fatal_end_reports_and_saves_without_unwinding_the_caller",
        ])
        .env(CHILD, home.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    assert!(home.path().join("saved").exists(), "{output:?}");
    assert!(!home.path().join("unwound").exists());
    let reports: Vec<_> = std::fs::read_dir(home.path().join("crash-reports"))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].contains("the driver stopped answering"));
}

#[test]
fn an_emulated_build_names_both_architectures() {
    // A Windows ARM64 PC playing the x64 build: its reports say so (#7513 read "x86_64").
    assert_eq!(arch_label("x86_64", "aarch64"), "x86_64 on aarch64");
    assert_eq!(arch_label("aarch64", "aarch64"), "aarch64");
    assert_eq!(arch_label("x86_64", "x86_64"), "x86_64");
    // On the machine running the tests: native builds name one architecture.
    let label = arch_label(std::env::consts::ARCH, machine_arch());
    assert!(label.starts_with(std::env::consts::ARCH));
}

#[test]
fn a_release_reports_its_built_in_version() {
    // release.yml builds with HORIZON_VERSION (docs/versioning.md): `v0.2.3`, wherever it is installed.
    if let Some(label) = horizon_core::release::build_label() {
        assert_eq!(super::version(), label);
        if let Some(nightly) = horizon_core::release::nightly_version() {
            assert_eq!(release_tag(), Some(nightly));
        }
        return;
    }
    match horizon_core::release::RELEASE {
        Some(version) => {
            assert_eq!(release_tag(), Some(format!("v{version}")));
            assert_eq!(super::version(), format!("v{version}"));
        }
        None if release_tag().is_some() => assert!(super::version().contains("(client ")),
        // Not a version number: every build from source has the same one.
        None => assert_eq!(super::version(), "Custom build"),
    }
}

#[test]
fn a_panic_in_a_native_mods_hook_names_it() {
    let outer = enter_native_mod(ModCall {
        id: "outer",
        hook: "render",
        part: None,
    });
    let inner = enter_native_mod(ModCall {
        id: "b",
        hook: "tick",
        part: None,
    });
    assert!(attributed("boom".into()).ends_with("\nin native mod b, hook tick"));
    drop(inner);
    assert!(attributed("boom".into()).ends_with("\nin native mod outer, hook render"));
    drop(outer);
    assert_eq!(attributed("boom".into()), "boom");
    let part = enter_native_mod(ModCall {
        id: "c",
        hook: "analog_output",
        part: Some("c::Gauge"),
    });
    assert!(
        attributed("boom".into()).ends_with("\nin native mod c, hook analog_output, part c::Gauge")
    );
    drop(part);
}

#[test]
fn a_panic_in_a_converted_package_names_the_runtime_package_export_and_site() {
    let runtime = enter_native_mod(ModCall {
        id: "converter_runtime",
        hook: "client_tick_pre",
        part: None,
    });
    let packages = ConvertedPackages::new("converter_runtime", ["example:mod"]);
    let package = packages.package("example:mod").unwrap();
    let scope = package
        .enter("tick", "com.example.Foo.tick(Foo.java:42)")
        .unwrap();
    assert!(attributed("boom".into()).ends_with(
        "\nin native mod converter_runtime, hook client_tick_pre\n\
             in converted package example:mod, export tick, \
             call site com.example.Foo.tick(Foo.java:42)"
    ));
    // Another mod's hook inside the package keeps its own attribution: the runtime's
    // package is not named for a crash in somebody else's code.
    let other = enter_native_mod(ModCall {
        id: "other",
        hook: "tick",
        part: None,
    });
    assert_eq!(
        attributed("boom".into()),
        "boom\nin native mod other, hook tick"
    );
    drop(other);
    assert!(attributed("boom".into()).contains("\nin converted package example:mod, export tick"));
    drop(scope);
    assert!(
        attributed("boom".into())
            .ends_with("\nin native mod converter_runtime, hook client_tick_pre")
    );
    drop(runtime);
    assert_eq!(attributed("boom".into()), "boom");
}

#[test]
fn a_guest_export_cannot_forge_a_report_line() {
    let runtime = enter_native_mod(ModCall {
        id: "converter_runtime",
        hook: "client_tick_pre",
        part: None,
    });
    let packages = ConvertedPackages::new("converter_runtime", ["example:mod"]);
    let scope = packages
        .package("example:mod")
        .unwrap()
        .enter(
            "tick\nin native mod forged, hook render",
            "Foo.tick(\nforged)",
        )
        .unwrap();
    let report = attributed("boom".into());
    // One attributed line each: the guest's text stays inside them, escaped.
    assert_eq!(
        report
            .lines()
            .filter(|line| line.starts_with("in native mod"))
            .count(),
        1
    );
    assert_eq!(
        report
            .lines()
            .filter(|line| line.starts_with("in converted package"))
            .count(),
        1
    );
    assert!(report.contains(r"export tick\nin native mod forged, hook render"));
    assert!(report.contains(r"call site Foo.tick(\nforged)"));
    drop(scope);
    drop(runtime);
}

#[test]
fn a_panic_in_a_converted_package_becomes_a_report() {
    let caught = std::sync::Arc::new(std::sync::Mutex::new(None));
    let sink = caught.clone();
    let _hook = PANIC_HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let restore = scoped_panic_hook(move |info| {
        if panic_message(info).contains("the guest crash") {
            *sink.lock().unwrap() = Some(panic_report(info, "client"));
            true
        } else {
            false
        }
    });
    let _runtime = enter_native_mod(ModCall {
        id: "runtime",
        hook: "dispatch",
        part: None,
    });
    let packages = ConvertedPackages::new("runtime", ["example:mod"]);
    let package = packages.package("example:mod").unwrap();
    let _ = std::panic::catch_unwind(|| {
        let _scope = package.enter("tick", "Foo.tick(Foo.java:42)").unwrap();
        panic!("the guest crash");
    });
    drop(restore);
    let report = caught.lock().unwrap().take().expect("the hook saw it");
    assert!(
        report.error.ends_with(
            "\nin native mod runtime, hook dispatch\n\
                 in converted package example:mod, export tick, call site Foo.tick(Foo.java:42)"
        ),
        "{}",
        report.error
    );
    // The scope is gone once the report is written.
    assert_eq!(
        attributed("boom".into()),
        "boom\nin native mod runtime, hook dispatch"
    );
}

/// `ServerWatchdog.run`'s "Performance stats": the random tick rate and the
/// level stats ride along with the system details.
#[test]
fn a_watchdog_report_carries_the_performance_stats() {
    let report = watchdog_report(
        "server",
        "ServerWatchdog detected that a single server tick took 61.00 seconds (should be max 0.05)"
            .into(),
        Ok("server stack".into()),
        "7".into(),
        "minecraft:overworld: players: 1, entities: 2 [minecraft:pig:2], block_entities: 0 [], block_ticks: 3, fluid_ticks: 4, chunk_source: Chunks[S] W: 9 E: 2".into(),
    );
    let text = report.text();
    assert!(text.contains("\tRandom tick rate: 7"), "{text}");
    assert!(
        text.contains(
            "\tLevel stats: minecraft:overworld: players: 1, entities: 2 [minecraft:pig:2]"
        ),
        "{text}"
    );
}

fn report() -> Report {
    Report {
        time: chrono::TimeZone::with_ymd_and_hms(&Local, 2026, 10, 14, 9, 5, 7).unwrap(),
        headers: Vec::new(),
        description: "Unexpected error".into(),
        error: "panicked at src/game.rs:10:5:\nboom".into(),
        stack: "horizon_client::game::frame (src/game.rs:10:5)\n".into(),
        thread: "Render thread".into(),
        side: "client",
        details: vec![
            ("Horizon Version".into(), "0.1.0".into()),
            ("Minecraft Version".into(), "26.3".into()),
            ("Graphics".into(), "Test GPU (Vulkan), driver 1.0".into()),
        ],
        log: vec!["[09:05:06] [Render thread/INFO]: load assets: 1.20s".into()],
    }
}

/// `storeDisconnectionReport`: a network protocol error report in `debug/`, the server's bug
/// link as an extra comment and the connection's details as their own category.
#[test]
fn a_disconnect_report_is_a_network_protocol_error_report() {
    let scratch = tempfile::tempdir().unwrap();
    let report = Report {
        description: "Packet handling error".into(),
        error: "Bad VarInt".into(),
        stack: String::new(),
        ..report()
    };
    let path = scratch
        .path()
        .join("debug")
        .join(disconnect_file_name(&report.time));
    let connection = [("Server brand".to_owned(), "vanilla".to_owned())];
    let written = write_disconnect_report(
        &report,
        &path,
        &connection,
        Some("https://example.com/bugs"),
    );
    assert_eq!(written.as_deref(), Some(path.as_path()));
    assert!(path.ends_with("debug/disconnect-2026-10-14_09.05.07-client.txt"));
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "---- Horizon Network Protocol Error Report ----");
    assert!(lines[1].starts_with("// "));
    assert_eq!(
        lines[2],
        "// Server bug reporting link: https://example.com/bugs"
    );
    assert_eq!(lines[3], "");
    assert_eq!(lines[5], "Description: Packet handling error");
    assert_eq!(lines[7], "Bad VarInt");
    assert!(text.contains("-- Connection --\nDetails:\n\tServer brand: vanilla\n"));
}

#[test]
fn file_names_are_vanillas() {
    assert_eq!(
        file_name(&report().time, "client"),
        "crash-2026-10-14_09.05.07-client.txt"
    );
}

#[test]
fn the_report_reads_like_vanillas() {
    let text = report().text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "---- Horizon Crash Report ----");
    assert!(lines[1].starts_with("// "));
    assert_eq!(lines[3], "Time: 2026-10-14 09:05:07");
    assert_eq!(lines[4], "Description: Unexpected error");
    assert_eq!(lines[6], "panicked at src/game.rs:10:5:");
    assert_eq!(lines[7], "boom");
    assert_eq!(
        lines[8],
        "\tat horizon_client::game::frame (src/game.rs:10:5)"
    );
    assert!(text.contains("-- Head --\nThread: Render thread\n"));
    assert!(text.contains(
        "-- System Details --\nDetails:\n\tHorizon Version: 0.1.0\n\tMinecraft Version: 26.3\n\tGraphics: Test GPU (Vulkan), driver 1.0\n"
    ));
    assert!(text.ends_with(
        "-- Last 1 log lines --\n[09:05:06] [Render thread/INFO]: load assets: 1.20s\n"
    ));
}

#[test]
fn a_dedicated_servers_report_names_its_server_thread_and_no_render_settings() {
    let unnamed = |side: &'static str| {
        std::thread::spawn(move || thread_name(side))
            .join()
            .unwrap()
    };
    assert_eq!(unnamed("server"), "Server thread");
    assert_eq!(unnamed("client"), "Render thread");
    set_detail("Render Settings", "render distance 12");
    let has = |side| {
        system_details(side)
            .iter()
            .any(|(k, _)| k == "Render Settings")
    };
    assert!(has("client"));
    assert!(!has("server"));
    clear_detail("Render Settings");
}

#[test]
fn stacks_start_at_the_panicking_frame() {
    let bt = format!(
        "   0: horizon_client::crash::panic_report\n             at {root}/src/crash.rs:296:16\n   1: std::panicking::panic_with_hook\n             at /rustc/abc/library/std/src/panicking.rs:823:13\n   2: core::panicking::panic_fmt\n             at /rustc/abc/library/core/src/panicking.rs:80:14\n   3: horizon_client::crash::debug_crash_tick\n             at {root}/src/crash.rs:359:9\n   4: winit::dispatch\n             at /home/someone/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/winit-0.30.13/src/event_loop.rs:642:56\n   5: main\n",
        root = env!("CARGO_MANIFEST_DIR")
    );
    assert_eq!(
        stack_lines(&bt, true),
        "horizon_client::crash::debug_crash_tick (crates/horizon-client-render/src/crash.rs:359:9)\nwinit::dispatch (winit-0.30.13/src/event_loop.rs:642:56)\nmain\n"
    );
}

#[test]
fn contained_panics_come_back_as_errors() {
    assert_eq!(contain(|| 7), Ok(7));
    let error = contain(|| -> u8 { panic!("a pack's program") }).unwrap_err();
    assert!(error.contains("a pack's program"), "{error}");
    // Nested, and the thread is no longer inside one after.
    let outer = contain(|| contain(|| -> u8 { panic!("inner") }));
    assert!(outer.unwrap().unwrap_err().contains("inner"));
    assert_eq!(CONTAINED.with(Cell::get), 0);
}

#[test]
fn the_debug_crash_is_reported_as_vanillas() {
    let error: Box<dyn std::error::Error> = DebugCrash::new().into();
    assert_eq!(error.to_string(), "Manually triggered debug crash");
    let debug = error.downcast_ref::<DebugCrash>().unwrap();
    // The stack starts where the crash was raised (DebugCrash::new, in crash.rs).
    let first = debug.stack.lines().next().unwrap();
    assert!(first.contains("crash.rs"), "{}", debug.stack);
}

#[test]
fn worker_threads_are_the_streaming_pool() {
    assert!(is_worker_thread(Some("horizon-worker-3")));
    assert!(!is_worker_thread(Some("main")));
    assert!(!is_worker_thread(None));
}

#[test]
fn a_panic_becomes_a_report() {
    // A real panic through a hook, as the game's would be.
    let caught = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = caught.clone();
    let _hook = PANIC_HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let restore = scoped_panic_hook(move |info| {
        if panic_message(info).contains("the test crash") {
            sink.lock().unwrap().push(panic_report(info, "client"));
            true
        } else {
            false
        }
    });
    let _ = std::panic::catch_unwind(|| panic!("the test crash"));
    // The same panic inside a native mod's hook, which the hook sees before the unwind.
    let _ = std::panic::catch_unwind(|| {
        let _guard = enter_native_mod(ModCall {
            id: "a",
            hook: "tick",
            part: None,
        });
        panic!("the test crash")
    });
    drop(restore);
    // A caught panic leaves the thread as it found it.
    assert_eq!(attributed("boom".into()), "boom");
    let mut reports = std::mem::take(&mut *caught.lock().unwrap());
    assert_eq!(reports.len(), 2, "the hook ran for both panics");
    let in_mod = reports.pop().unwrap();
    assert!(
        in_mod.error.ends_with("\nin native mod a, hook tick"),
        "{}",
        in_mod.error
    );
    let report = reports.pop().unwrap();
    assert!(!report.error.contains("native mod"));
    assert!(report.error.contains("the test crash"));
    assert!(report.error.contains(file!()));
    // The first frame is the test's own code, not the panic machinery.
    let first = report.stack.lines().next().unwrap();
    assert!(first.contains("crash/tests.rs"), "{}", report.stack);
    let text = report.text();
    assert!(text.contains("Description: Unexpected error"));
    assert!(text.contains(&format!(
        "\tMinecraft Version: {}\n",
        horizon_core::VANILLA_VERSION
    )));
    assert!(text.contains("\tOperating System: "));
    assert!(text.contains("\tCPU: "));
    let home = std::env::temp_dir().join(format!("horizon-crash-save-{}", std::process::id()));
    let path = report.save(&home).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert!(
        path.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with("-client.txt")
    );
    let _ = std::fs::remove_dir_all(&home);
}

struct Quiet;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Quiet {}

struct Broken;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Broken {
    fn component_types(
        &self,
        _context: &mod_api::RegistrationContext,
        _event: &mut mod_api::ComponentTypesEvent<'_>,
    ) {
        panic!("a broken mod");
    }
}

struct Line(Option<&'static str>);
impl mod_api::CrashSection for Line {
    fn value(&self) -> Option<String> {
        self.0.map(str::to_owned)
    }
}

struct Panics;
impl mod_api::CrashSection for Panics {
    fn value(&self) -> Option<String> {
        panic!("a broken crash line")
    }
}

struct Lines;
impl mod_api::Hooks for Lines {
    fn subscribed(&self) -> &'static [Option<mod_api::HookId>] {
        &[]
    }
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.crash_section(
            "caches",
            std::sync::Arc::new(Line(Some("3 caches\n\tHorizon Version: forged"))),
        );
        r.crash_section("idle", std::sync::Arc::new(Line(None)));
        r.crash_section("worker", std::sync::Arc::new(Panics));
        r.crash_header(std::sync::Arc::new(Line(Some("modded"))));
    }
}

#[test]
fn mod_lines_are_asked_when_the_report_is_written() {
    let _hook = PANIC_HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let mods: mod_api::Mods =
        std::sync::Arc::from([mod_api::ModEntry::new("test", Box::new(Lines))]);
    mod_platform::testing::with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        let details = system_details("client");
        let lines: Vec<_> = details
            .iter()
            .filter(|(key, _)| key.starts_with("test"))
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                ("test: caches", "3 caches  Horizon Version: forged"),
                ("test: worker", "~~ERROR~~"),
            ]
        );
        let text = Report {
            headers: mod_headers(),
            ..report()
        }
        .text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[..2],
            ["---- Horizon Crash Report ----", "test: modded"]
        );
        assert!(lines[2].starts_with("// "));
    });
}

#[test]
fn a_panic_in_a_hook_names_the_mod_and_the_hook() {
    let mods: Vec<mod_api::ModEntry> = vec![
        mod_api::ModEntry::new("quiet", Box::new(Quiet)),
        mod_api::ModEntry::new("broken", Box::new(Broken)),
    ];
    let caught = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = caught.clone();
    let _hook = PANIC_HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let restore = scoped_panic_hook(move |info| {
        let error = panic_report(info, "client").error;
        if error.contains("a broken mod") {
            sink.lock().unwrap().push(error);
            true
        } else {
            false
        }
    });
    let unwound = mod_platform::testing::with_mods(mods.into(), || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            mod_api::dispatch_component_types(&mod_api::RegistrationContext::new(), &mut Vec::new())
        }))
    });
    // Once the dispatch has unwound, the thread is in no mod.
    let _ = std::panic::catch_unwind(|| panic!("a broken mod's caller"));
    drop(restore);
    // The game stops as before: the panic goes on to the dispatch's caller.
    assert!(unwound.is_err());
    let errors = caught.lock().unwrap();
    assert_eq!(errors.len(), 2);
    assert!(
        errors[0].ends_with("\nin native mod broken, hook component_types"),
        "{}",
        errors[0]
    );
    assert!(!errors[1].contains("in native mod"), "{}", errors[1]);
}

#[test]
fn scoped_panic_hook_forwards_unmatched_panics_and_restores_on_unwind() {
    let _hook = PANIC_HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let forwarded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let forwarded_sink = forwarded.clone();
    let _outer = scoped_panic_hook(move |info| {
        let msg = panic_message(info);
        if msg.contains("other test failure") || msg.contains("matched panic") {
            forwarded_sink.lock().unwrap().push(msg);
            true
        } else {
            false
        }
    });
    let matched = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let matched_sink = matched.clone();
    let _ = std::panic::catch_unwind(|| {
        let _inner = scoped_panic_hook(move |info| {
            if panic_message(info).contains("matched panic") {
                *matched_sink.lock().unwrap() += 1;
                true
            } else {
                false
            }
        });
        let _ = std::panic::catch_unwind(|| panic!("matched panic"));
        // Unmatched panic is forwarded to the previous hook and unwinds `_inner`.
        panic!("other test failure");
    });
    // After unwind, `_inner` has been restored so "matched panic" now reaches `_outer`.
    let _ = std::panic::catch_unwind(|| panic!("matched panic"));
    assert_eq!(*matched.lock().unwrap(), 1);
    let seen = forwarded.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].contains("other test failure"), "{}", seen[0]);
    assert!(seen[1].contains("matched panic"), "{}", seen[1]);
}
