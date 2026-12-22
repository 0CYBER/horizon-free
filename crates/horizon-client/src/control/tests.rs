#[cfg(unix)]
#[test]
fn the_fallback_socket_folder_must_be_private() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("horizon-control-dir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    // Made 0700 when missing, and then fine to reach.
    let made = base.join("made");
    super::check_private(&made, true).unwrap();
    let mode = std::fs::metadata(&made).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    super::check_private(&made, false).unwrap();
    // One another user could enter or write: refused, made or not.
    let open = base.join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(super::check_private(&open, true).is_err());
    assert!(super::check_private(&open, false).is_err());
    // A link to a private folder, or a file: refused.
    std::os::unix::fs::symlink(&made, base.join("link")).unwrap();
    assert!(super::check_private(&base.join("link"), false).is_err());
    std::fs::write(base.join("file"), b"").unwrap();
    assert!(super::check_private(&base.join("file"), true).is_err());
    // Missing and not to be made: an error, not a folder made by whoever connects.
    assert!(super::check_private(&base.join("missing"), false).is_err());
    assert!(!base.join("missing").exists());
    let _ = std::fs::remove_dir_all(&base);
}

use super::*;
use std::time::Duration;

/// A bound Unix socket is owner-only (0600) even in a merely traversable folder, whatever
/// the process umask gave bind (0755 under a normal umask): the chmod is what keeps other
/// users out, there being no auth line on this transport.
#[cfg(unix)]
#[test]
fn a_unix_control_socket_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("hz-sock-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = dir.join("c.sock");
    let server = Server::start(&path).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // This user can still reach it.
    assert!(connect(&path).is_ok());
    drop(server);
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// An explicit socket in a world-writable folder others can rename in is refused
/// before anything is bound; the sticky bit (as on `/tmp`) is what makes a shared folder
/// safe enough, since it keeps others from removing the socket. Group-writable (a
/// group umask's 0775) is fine: the socket itself is owner-only there.
#[cfg(unix)]
#[test]
fn a_control_socket_in_a_world_writable_folder_is_refused_unless_sticky() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("hz-sock-shared-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("c.sock");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(Server::start(&path).is_err());
    assert!(!path.exists(), "a refused folder must bind nothing");
    for mode in [0o775, 0o1777] {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        let server = Server::start(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600,
            "mode {mode:04o}"
        );
        drop(server);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A client refuses a socket another user could write to (planted in a shared folder, or
/// left by an older game under a permissive umask) instead of mistaking it for the game.
#[cfg(unix)]
#[test]
fn connect_refuses_a_world_writable_socket() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("hz-sock-client-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = dir.join("c.sock");
    let _listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(connect(&path).is_err());
    // An older game's socket under a group umask (0775) is still this user's own.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o775)).unwrap();
    assert!(connect(&path).is_ok());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    if let Err(error) = connect(&path) {
        panic!("an owner-only socket of this user must connect: {error:?}");
    }
    drop(_listener);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A live socket is never unlinked for failing the trust check: `start`
/// probes liveness raw and refuses, leaving the other game's socket (and
/// its listener) exactly as it was. A crashed game's stale 0777 socket
/// refuses the probe connection and is replaced, owner-only.
#[cfg(unix)]
#[test]
fn start_refuses_a_live_socket_and_replaces_only_a_stale_one() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("hz-sock-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = dir.join("c.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(
        Server::start(&path).is_err(),
        "a live socket refuses a second start"
    );
    assert!(path.exists(), "the live socket file was not unlinked");
    assert!(
        UnixStream::connect(&path).is_ok(),
        "the live listener still answers"
    );
    drop(listener);
    // The listener is gone; its file is a stale 0777 socket: replaced.
    let server = Server::start(&path).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Dropping a server removes only the socket file it bound: a
/// replacement bound at the same path keeps its file.
#[cfg(unix)]
#[test]
fn dropping_a_server_keeps_a_replacement_socket_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("hz-sock-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = dir.join("c.sock");
    let first = Server::start(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let second = Server::start(&path).unwrap();
    drop(first);
    assert!(path.exists(), "the replacement's socket file survives");
    assert!(UnixStream::connect(&path).is_ok());
    drop(second);
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Binding never chmods through a symlink at the endpoint path: the
/// socket is made owner-only at its staging path inside the private
/// folder, and the rename replaces the symlink itself, leaving its
/// target's mode untouched.
#[cfg(unix)]
#[test]
fn binding_a_socket_never_chmods_through_a_symlink() {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    let dir = std::env::temp_dir().join(format!("hz-sock-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = dir.join("c.sock");
    let victim = dir.join("victim");
    std::fs::write(&victim, b"x").unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(&victim, &path).unwrap();
    let listener = bind_unix_private(&path).unwrap();
    assert_eq!(
        std::fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
        0o644,
        "the symlink target keeps its mode"
    );
    let meta = std::fs::symlink_metadata(&path).unwrap();
    assert!(meta.file_type().is_socket(), "the endpoint is the socket");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    drop(listener);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A listener on 127.0.0.1 as the game runs it, with the given auth timeout and cap.
fn silent_listener(timeout: Duration, max_pending: usize) -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, _requests) = mpsc::channel();
    spawn_listener(
        move || listener.accept().map(|(s, _)| s),
        sender,
        Arc::default(),
        Arc::default(),
        move |s: TcpStream| {
            let mut stream = Stream::Tcp(s);
            authenticate(&mut stream, "token", timeout).then_some(stream)
        },
        max_pending,
    )
    .unwrap();
    port
}

/// Whether the game closed the connection (end of stream or reset), rather than the read timing out.
fn closed_by_game(client: &mut TcpStream) -> bool {
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client.read(&mut [0u8; 1]).map_or_else(
        |e| {
            !matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            )
        },
        |n| n == 0,
    )
}

#[test]
fn a_connection_that_sends_nothing_is_closed_after_the_timeout() {
    let port = silent_listener(Duration::from_millis(200), 8);
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let start = std::time::Instant::now();
    assert!(closed_by_game(&mut client));
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_connection_that_drips_bytes_is_closed_at_the_deadline_of_the_whole_line() {
    // A byte every 100 ms never leaves a 300 ms gap, and never ends the line: only a deadline for
    // the whole line closes it (a fresh timeout per byte would hold it for the 3 s of dripping).
    let port = silent_listener(Duration::from_millis(300), 8);
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let mut dripping = client.try_clone().unwrap();
    let drip = std::thread::spawn(move || {
        for _ in 0..30 {
            if dripping.write_all(b"a").is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let start = std::time::Instant::now();
    assert!(closed_by_game(&mut client));
    assert!(start.elapsed() < Duration::from_millis(1500));
    drip.join().unwrap();
}

#[test]
fn connections_beyond_the_pending_cap_are_closed_at_once() {
    // Two silent clients fill the cap; with a long timeout only the cap can close the third.
    let port = silent_listener(Duration::from_secs(60), 2);
    let _held: Vec<_> = (0..2)
        .map(|_| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap())
        .collect();
    let mut third = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    assert!(closed_by_game(&mut third));
}

#[test]
fn an_authenticated_client_may_idle_past_the_timeout() {
    let port = silent_listener(Duration::from_millis(100), 8);
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    writeln!(client, "auth token").unwrap();
    let mut reply = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut reply)
        .unwrap();
    assert!(reply.contains("ok"));
    std::thread::sleep(Duration::from_millis(400));
    client
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let idle = client.read(&mut [0u8; 1]).unwrap_err();
    assert!(matches!(
        idle.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ));
}

/// The check agrees with the system at every length around its limit.
#[cfg(unix)]
#[test]
fn check_path_says_what_bind_does() {
    let dir = std::env::temp_dir().join(format!("hz-sock-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (mut fits, mut too_long) = (false, false);
    for len in 1..=150 {
        let path = dir.join("x".repeat(len));
        let bound = UnixListener::bind(&path).is_ok();
        assert_eq!(check_path(&path).is_ok(), bound, "{}", path.display());
        let _ = std::fs::remove_file(&path);
        fits |= bound;
        too_long |= !bound;
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(fits && too_long, "the lengths tried must cross the limit");
}

/// A `.json` endpoint is a file and TCP: the socket limit is not its limit.
#[test]
#[ignore = "daily"]
fn long_tcp_endpoint_opens() {
    let dir = std::env::temp_dir().join(format!("hz-long-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.json", "x".repeat(150)));
    let server = Server::start(&path);
    assert!(server.is_ok(), "{:?}", server.err());
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "daily"]
fn tcp_endpoint_round_trip() {
    let path = std::env::temp_dir().join(format!("horizon-ctl-test-{}.json", std::process::id()));
    let server = Server::start(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"tcp\""));
    let mut client = connect(&path).unwrap();
    writeln!(client, "status").unwrap();
    let request = loop {
        if let Some(r) = server.try_recv() {
            break r;
        }
        thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(request.line, "status");
    request.reply.send(r#"{"ok":true}"#.into()).unwrap();
    let mut reply = String::new();
    BufReader::new(client).read_line(&mut reply).unwrap();
    assert_eq!(reply.trim(), r#"{"ok":true}"#);
    drop(server);
    assert!(!path.exists());
}

/// A request past the limit is answered with an error and never reaches the game.
#[test]
#[ignore = "daily"]
fn a_request_longer_than_the_limit_is_refused() {
    let path = std::env::temp_dir().join(format!("horizon-ctl-long-{}.json", std::process::id()));
    let server = Server::start(&path).unwrap();
    let client = connect(&path).unwrap();
    let mut writing = client.try_clone().unwrap();
    // The server stops reading at the limit and closes: the rest may not be taken.
    let writer = thread::spawn(move || {
        let chunk = vec![b'x'; 1 << 20];
        for _ in 0..=(MAX_LINE >> 20) {
            if writing.write_all(&chunk).is_err() {
                return;
            }
        }
        let _ = writing.write_all(b"\n");
    });
    let mut reply = String::new();
    BufReader::new(client).read_line(&mut reply).unwrap();
    assert!(reply.contains("longer than"), "{reply}");
    let _ = writer.join();
    assert!(
        server.try_recv().is_none(),
        "the game was handed the request"
    );
    drop(server);
}

#[test]
#[ignore = "daily"]
fn tcp_refuses_a_wrong_token() {
    let path = std::env::temp_dir().join(format!("horizon-ctl-bad-{}.json", std::process::id()));
    let _server = Server::start(&path).unwrap();
    let (port, _) = read_endpoint(&path).unwrap();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    writeln!(stream, "auth nope").unwrap();
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).unwrap();
    assert!(reply.contains("error"));
}

#[test]
fn tokens_differ() {
    assert_ne!(random_token(), random_token());
    assert_eq!(random_token().len(), 32);
    assert!(same_token("abc", "abc") && !same_token("abc", "abd") && !same_token("a", "ab"));
}

#[test]
fn client_disconnect_marks_pending_request_cancelled() {
    use std::time::Duration;
    let path = std::env::temp_dir().join(format!("horizon-ctl-cancel-{}.json", std::process::id()));
    let server = Server::start(&path).unwrap();

    // A connected client stays uncancelled across multiple disconnect polls and gets its reply.
    let mut live = connect(&path).unwrap();
    writeln!(live, "bench 30").unwrap();
    let req_live = loop {
        if let Some(req) = server.try_recv() {
            break req;
        }
        thread::sleep(Duration::from_millis(5));
    };
    thread::sleep(DISCONNECT_POLL * 2);
    assert!(!req_live.cancelled.load(Ordering::Relaxed));
    req_live.reply.send(r#"{"ok":true}"#.to_owned()).unwrap();
    let mut reply = String::new();
    BufReader::new(live).read_line(&mut reply).unwrap();
    assert_eq!(reply.trim(), r#"{"ok":true}"#);

    // A client that disconnects mid-request flips `cancelled` automatically.
    let mut dropped = connect(&path).unwrap();
    writeln!(dropped, "bench 30").unwrap();
    let req_dropped = loop {
        if let Some(req) = server.try_recv() {
            break req;
        }
        thread::sleep(Duration::from_millis(5));
    };
    assert!(!req_dropped.cancelled.load(Ordering::Relaxed));
    drop(dropped);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !req_dropped.cancelled.load(Ordering::Relaxed) {
        assert!(
            Instant::now() < deadline,
            "disconnected client request was not marked cancelled"
        );
        thread::sleep(Duration::from_millis(10));
    }

    // So does one that sent more after the command (a blank line) before it closed.
    let mut trailing = connect(&path).unwrap();
    write!(trailing, "bench 30\n\n").unwrap();
    let req_trailing = loop {
        if let Some(req) = server.try_recv() {
            break req;
        }
        thread::sleep(Duration::from_millis(5));
    };
    drop(trailing);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !req_trailing.cancelled.load(Ordering::Relaxed) {
        assert!(
            Instant::now() < deadline,
            "a client that closed after trailing input was not marked cancelled"
        );
        thread::sleep(Duration::from_millis(10));
    }

    // A live client's next command, sent while the first runs, still arrives after it.
    let mut piped = connect(&path).unwrap();
    write!(piped, "bench 30\nstatus\n").unwrap();
    let first = loop {
        if let Some(req) = server.try_recv() {
            break req;
        }
        thread::sleep(Duration::from_millis(5));
    };
    thread::sleep(DISCONNECT_POLL * 2);
    assert!(!first.cancelled.load(Ordering::Relaxed));
    first.reply.send(r#"{"ok":true}"#.to_owned()).unwrap();
    let second = loop {
        if let Some(req) = server.try_recv() {
            break req;
        }
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(second.line, "status");
    drop(piped);
    drop(server);
}

#[test]
fn the_series_cover_every_frame_the_summary_counts() {
    let mut stats = FrameStats::default();
    for ms in [4.0, 5.0, 6.0] {
        stats.record(ms);
        stats.record_cpu(ms / 2.0);
    }
    let mut summary = stats.summary();
    assert!(summary.get("frame_ms").is_none());
    stats.add_series(&mut summary);
    assert_eq!(summary["frame_ms"], serde_json::json!([4.0, 5.0, 6.0]));
    assert_eq!(summary["cpu_ms"], serde_json::json!([2.0, 2.5, 3.0]));
    assert_eq!(summary["gpu_ms"], serde_json::json!([]));
    assert_eq!(summary["frames"], 3);
}

#[test]
fn frame_summary_reports_block_entity_cache_work() {
    let mut stats = FrameStats::default();
    stats.record(10.0);
    stats.record_cpu(5.0);
    stats.record_block_entities(StaticCacheFrameStats {
        snapshot_rebuilds: 2,
        snapshot_bytes_built: 128,
        static_bytes_uploaded: 96,
        static_entities_drawn: 4,
        dynamic_entities_drawn: 3,
        ..Default::default()
    });

    let summary = stats.summary();
    assert_eq!(summary["static_snapshot_rebuilds"], 2);
    assert_eq!(summary["static_snapshot_bytes_built"], 128);
    assert_eq!(summary["static_bytes_uploaded"], 96);
    assert_eq!(summary["static_entities_drawn"], 4);
    assert_eq!(summary["dynamic_entities_drawn"], 3);
    assert_eq!(summary["static_entities_drawn_avg_per_frame"], 4.0);
    assert_eq!(summary["dynamic_entities_drawn_avg_per_frame"], 3.0);
}

fn counts(allocs: u64, bytes: u64, frees: u64, freed: u64) -> Counts {
    Counts {
        allocs,
        bytes,
        frees,
        freed,
    }
}

#[test]
fn allocations_are_summarized_per_frame_and_per_second() {
    let mut stats = FrameStats::default();
    let start = Instant::now();
    for (i, a) in [100u64, 200, 300, 400, 1000].into_iter().enumerate() {
        // Window: 10 blocks kept; process: twice the blocks, 1 MiB per 100, 20 blocks and 1 MiB kept.
        let window = counts(a, a * 1024, a - 10, 0);
        let all = counts(
            2 * a,
            (2 * a / 100) << 20,
            2 * a - 20,
            ((2 * a / 100) - 1) << 20,
        );
        stats.record_allocs(window, all, start + Duration::from_millis(100 * i as u64));
    }
    let alloc = stats.alloc_summary();
    let window = &alloc["window_thread"];
    assert_eq!(window["allocs_per_frame"]["avg"], 400.0);
    assert_eq!(window["allocs_per_frame"]["p50"], 300.0);
    assert_eq!(window["allocs_per_frame"]["p95"], 1000.0);
    assert_eq!(window["allocs_per_frame"]["max"], 1000.0);
    assert_eq!(window["kib_per_frame"]["p50"], 300.0);
    assert_eq!(window["frees_per_frame_avg"], 390.0);
    // The first frame only starts the clock: the rates cover the four after it, 0.4 s.
    let process = &alloc["process"];
    assert_eq!(process["allocs_per_s"], 9500.0);
    assert_eq!(process["frees_per_s"], 9300.0);
    assert_eq!(process["mib_per_s"], 95.0);
    assert_eq!(process["net_mib"], 4.0);
    assert_eq!(stats.alloc_counts(), [100, 200, 300, 400, 1000]);
}

#[test]
fn one_frame_has_counts_but_no_rate() {
    let mut stats = FrameStats::default();
    stats.record_allocs(counts(5, 64, 5, 64), counts(9, 99, 9, 99), Instant::now());
    let alloc = stats.alloc_summary();
    assert_eq!(alloc["window_thread"]["allocs_per_frame"]["max"], 5.0);
    assert!(alloc["process"]["allocs_per_s"].is_null());
    assert!(FrameStats::default().alloc_summary().is_null());
}

#[test]
fn the_summary_has_alloc_only_when_the_game_counts() {
    let mut stats = FrameStats::default();
    stats.record(10.0);
    stats.record_allocs(counts(5, 64, 5, 64), Counts::default(), Instant::now());
    assert_eq!(stats.summary()["alloc"].is_null(), !ON);
    stats.reset();
    assert!(stats.alloc_counts().is_empty() && stats.alloc_summary().is_null());
}
