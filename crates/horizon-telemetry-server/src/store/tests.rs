use super::*;

#[test]
fn digests_of_different_lengths_are_never_equal() {
    // A length gap of 256 must not truncate away (stored hashes are 32 bytes today, but
    // the comparison should not rely on that).
    let short = [7u8; 32];
    let mut long = vec![7u8; 32 + 256];
    long[32..].fill(0);
    assert!(digest_eq(&short, &short));
    assert!(!digest_eq(&short, &long));
    assert!(!digest_eq(&long, &short));
}

/// A database from before `perf.slow_frames` gains the column and keeps its sessions.
#[test]
fn perf_from_before_slow_frames_gains_the_column() {
    let path = std::env::temp_dir().join(format!(
        "horizon-telemetry-slow-{}.sqlite",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE perf (
                    install BLOB NOT NULL, day INTEGER NOT NULL, version TEXT NOT NULL, system INTEGER NOT NULL,
                    render_distance INTEGER NOT NULL, simulation_distance INTEGER NOT NULL, max_fps INTEGER NOT NULL,
                    vsync INTEGER NOT NULL, fullscreen INTEGER NOT NULL, graphics TEXT NOT NULL,
                    seconds INTEGER NOT NULL, frames BLOB NOT NULL, ticks BLOB,
                    peak_ram_mb INTEGER NOT NULL, to_title_ms INTEGER, to_world_ms INTEGER
                );
                INSERT INTO perf VALUES (x'00', 1, 'v1', 1, 12, 12, 0, 0, 0, 'fancy', 60, x'00', NULL, 1, NULL, NULL);",
        )
        .unwrap();
    }
    let path_str = path.to_str().unwrap();
    let store = Store::open(path_str).unwrap();
    let old: Option<String> = store
        .db
        .query_row("SELECT slow_frames FROM perf", [], |r| r.get(0))
        .unwrap();
    assert_eq!(old, None, "the old session is kept, with none");
    drop(store);
    Store::open(path_str).unwrap(); // a second open adds nothing
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{path_str}{suffix}"));
    }
}

/// A database from before `systems.extra` opens, keeps its machines' ids and takes new ones.
#[test]
fn systems_from_before_extra_are_kept() {
    let path = std::env::temp_dir().join(format!(
        "horizon-telemetry-migrate-{}.sqlite",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE systems (
                    id INTEGER PRIMARY KEY,
                    os TEXT NOT NULL, os_version TEXT NOT NULL, arch TEXT NOT NULL, cpu TEXT NOT NULL,
                    threads INTEGER NOT NULL, ram_gb INTEGER NOT NULL,
                    gpu TEXT NOT NULL, driver TEXT NOT NULL, backend TEXT NOT NULL,
                    UNIQUE (os, os_version, arch, cpu, threads, ram_gb, gpu, driver, backend)
                );
                INSERT INTO systems VALUES (7, 'linux', 'Fedora 43', 'x86_64', 'Ryzen', 32, 32, 'RTX 4070', '570', 'Vulkan');",
        )
        .unwrap();
    }
    let path_str = path.to_str().unwrap();
    let mut store = Store::open(path_str).unwrap();
    let old: (String, String) = store
        .db
        .query_row("SELECT gpu, extra FROM systems WHERE id = 7", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(old, ("RTX 4070".to_owned(), "{}".to_owned()));
    let s = System {
        os: "linux".into(),
        gpu: "RTX 4070".into(),
        vram_mb: 12288,
        gpu_kind: "discrete".into(),
        storage: "nvme".into(),
        ..System::default()
    };
    let tx = store.db.transaction().unwrap();
    let id = system_id(&tx, &s).unwrap();
    assert_eq!(system_id(&tx, &s).unwrap(), id, "the same machine once");
    let extra: String = tx
        .query_row("SELECT extra FROM systems WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    tx.commit().unwrap();
    let back: Extra = serde_json::from_str(&extra).unwrap();
    assert_eq!((back.vram_mb, back.storage.as_str()), (12288, "nvme"));
    drop(store);
    Store::open(path_str).unwrap(); // a second open doesn't rebuild again
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{path_str}{suffix}"));
    }
}

use horizon_telemetry::payload::{Item, Perf, Settings, SlowFrames, Source};

fn install_id(n: u32) -> String {
    format!("{n:032x}")
}

fn test_system(i: usize) -> System {
    let (os, ram_gb, gpu_kind, vram_mb, storage, gpu) = match i % 5 {
        0 => (
            "linux",
            32,
            "discrete",
            16376,
            "nvme",
            "NVIDIA GeForce RTX 4080",
        ),
        1 => (
            "linux",
            32,
            "discrete",
            16376,
            "nvme",
            "NVIDIA GeForce RTX 4070",
        ),
        2 => (
            "windows",
            16,
            "discrete",
            8192,
            "ssd",
            "AMD Radeon RX 7800 XT",
        ),
        3 => ("macos", 16, "integrated", 0, "ssd", "Apple M4 Pro"),
        _ => (
            "windows",
            64,
            "discrete",
            24576,
            "nvme",
            "Intel(R) Arc A770",
        ),
    };
    System {
        os: os.into(),
        os_version: format!("os-{i}"),
        arch: "x86_64".into(),
        cpu: format!("cpu-{i}"),
        threads: 16,
        ram_gb,
        gpu: gpu.into(),
        driver: format!("driver-{i}"),
        backend: "Vulkan".into(),
        gpu_kind: gpu_kind.into(),
        vram_mb,
        storage: storage.into(),
        ..System::default()
    }
}

fn slow_entries(n: u32, day: u32) -> Vec<SlowFrames> {
    let x = n * 3 + day;
    let mut entries = Vec::new();
    if x.is_multiple_of(2) {
        entries.push(SlowFrames {
            span: "render.upload".into(),
            frames: 1 + x % 4,
            frame_max_ms: 300.0 + (x % 5) as f32 * 100.0,
            span_max_ms: 150.0 + (x % 3) as f32 * 10.0,
        });
    }
    if n.is_multiple_of(3) {
        entries.push(SlowFrames {
            span: "tick".into(),
            frames: 2,
            frame_max_ms: 400.0 + day as f32,
            span_max_ms: 250.0 + day as f32,
        });
    }
    if x.is_multiple_of(5) {
        entries.push(SlowFrames {
            span: String::new(),
            frames: 1,
            frame_max_ms: 260.0,
            span_max_ms: 100.0,
        });
    }
    entries
}

fn perf_item(
    version: &str,
    system: System,
    seconds: u32,
    p50: f32,
    p99: f32,
    slow_frames: Vec<SlowFrames>,
) -> Item {
    Item::new(
        Source::Game,
        version,
        Payload::Perf(Perf {
            system,
            settings: Settings {
                render_distance: 12,
                ..Settings::default()
            },
            seconds,
            frames: Summary {
                count: 1000,
                p50_ms: p50,
                p95_ms: p99,
                p99_ms: p99,
                max_ms: p99 + 10.0,
                buckets: vec![1; BUCKETS],
            },
            slow_frames,
            ..Perf::default()
        }),
    )
}

fn insert_dataset(store: &mut Store, base: u32) {
    for day in 0..4 {
        for n in 0..9u32 {
            if (n + day * 3) % 5 == 4 {
                continue;
            }
            let version = if n == 4 { "v2026.10.16" } else { "v2026.10.15" };
            let item = perf_item(
                version,
                test_system((n % 5) as usize),
                60 * (1 + (n + day) % 5),
                8.0 + ((n * 3 + day) % 17) as f32 / 2.0,
                20.0 + ((n * 5 + day) % 23) as f32 / 2.0,
                slow_entries(n, day),
            );
            let mut batch = Batch::new(&install_id(n), vec![item]);
            batch.delete_hash = horizon_telemetry::consent::delete_hash_hex(&format!("secret-{n}"));
            store.insert(&batch, base + day).unwrap();
        }
    }
}

/// The old raw-row breakdown computation, kept as the oracle for the daily table.
fn raw_breakdowns(store: &Store, from: u32, to: u32) -> serde_json::Value {
    #[derive(Default)]
    struct Cell {
        installs: HashSet<Vec<u8>>,
        sessions: u64,
        seconds: u64,
        p50_sum: f64,
        p99_sum: f64,
    }
    let mut cells: [HashMap<&'static str, Cell>; 5] = Default::default();
    let mut q = store
        .db
        .prepare(
            "SELECT perf.install, perf.seconds, perf.frames, systems.os, systems.ram_gb, systems.extra
                 FROM perf JOIN systems ON systems.id = perf.system WHERE perf.day BETWEEN ?1 AND ?2",
        )
        .unwrap();
    let mut rows = q.query([from, to]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let Some(frames) = unpack(&r.get::<_, Vec<u8>>(2).unwrap()) else {
            continue;
        };
        let extra: Extra =
            serde_json::from_str(&r.get::<_, String>(5).unwrap()).unwrap_or_default();
        let system = System {
            os: r.get(3).unwrap(),
            ram_gb: r.get(4).unwrap(),
            gpu_kind: extra.gpu_kind,
            vram_mb: extra.vram_mb,
            storage: extra.storage,
            ..System::default()
        };
        let install: Vec<u8> = r.get(0).unwrap();
        let seconds: u64 = r.get(1).unwrap();
        for (dim, class) in crate::classes::of_system(&system).into_iter().enumerate() {
            let Some(class) = class else { continue };
            let c = cells[dim].entry(class).or_default();
            c.installs.insert(install.clone());
            c.sessions += 1;
            c.seconds += seconds;
            c.p50_sum += f64::from(frames.p50_ms);
            c.p99_sum += f64::from(frames.p99_ms);
        }
    }
    let mut out = serde_json::Map::new();
    for (dim, by_class) in crate::classes::DIMENSIONS.iter().zip(cells) {
        let mut list: Vec<(&str, Cell)> = by_class
            .into_iter()
            .filter(|(_, c)| c.installs.len() >= crate::summary::MIN_INSTALLS)
            .collect();
        list.sort_by(|a, b| {
            b.1.installs
                .len()
                .cmp(&a.1.installs.len())
                .then(a.0.cmp(b.0))
        });
        if list.is_empty() {
            continue;
        }
        let avg = |sum: f64, n: u64| (sum / n as f64 * 10.0).round() / 10.0;
        out.insert(
            dim.to_string(),
            list.into_iter()
                .map(|(class, c)| {
                    serde_json::json!({
                        "class": class, "installs": c.installs.len(), "sessions": c.sessions,
                        "hours": (c.seconds as f64 / 360.0).round() / 10.0,
                        "p50_ms": avg(c.p50_sum, c.sessions), "p99_ms": avg(c.p99_sum, c.sessions),
                    })
                })
                .collect(),
        );
    }
    serde_json::Value::Object(out)
}

/// The old raw-row slow-frame computation, kept as the oracle for the daily table.
fn raw_slow_frames(store: &Store, from: u32, to: u32, k: u64) -> serde_json::Value {
    #[derive(Default)]
    struct Step {
        frames: u64,
        sessions: u64,
        installs: HashSet<Vec<u8>>,
        frame_max_ms: f32,
        span_max_ms: f32,
    }
    let mut steps: HashMap<(String, String), Step> = HashMap::new();
    let mut q = store
        .db
        .prepare(
            "SELECT install, version, slow_frames FROM perf
                 WHERE day BETWEEN ?1 AND ?2 AND slow_frames IS NOT NULL",
        )
        .unwrap();
    let mut rows = q.query([from, to]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let install: Vec<u8> = r.get(0).unwrap();
        let version: String = r.get(1).unwrap();
        let list: Vec<SlowFrames> =
            serde_json::from_str(&r.get::<_, String>(2).unwrap()).unwrap_or_default();
        for entry in list {
            let step = steps.entry((version.clone(), entry.span)).or_default();
            step.frames += u64::from(entry.frames);
            step.sessions += 1;
            step.installs.insert(install.clone());
            step.frame_max_ms = step.frame_max_ms.max(entry.frame_max_ms);
            step.span_max_ms = step.span_max_ms.max(entry.span_max_ms);
        }
    }
    let mut out: Vec<((String, String), Step)> = steps
        .into_iter()
        .filter(|(_, s)| s.installs.len() as u64 >= k)
        .collect();
    out.sort_by(|a, b| b.1.frames.cmp(&a.1.frames).then(a.0.cmp(&b.0)));
    let round = |ms: f32| (f64::from(ms) * 10.0).round() / 10.0;
    out.into_iter()
        .map(|((version, span), s)| {
            serde_json::json!({
                "version": version, "span": span, "frames": s.frames, "sessions": s.sessions,
                "installs": s.installs.len(), "frame_max_ms": round(s.frame_max_ms),
                "span_max_ms": round(s.span_max_ms),
            })
        })
        .collect()
}

fn check_matches_raw(store: &mut Store, from: u32, to: u32, k: u64, context: &str) {
    let totals = store.aggregate(from, to, k).unwrap();
    assert_eq!(
        totals["breakdowns"],
        raw_breakdowns(store, from, to),
        "breakdowns {context} {from}..={to}"
    );
    assert_eq!(
        totals["slow_frames"],
        raw_slow_frames(store, from, to, k),
        "slow_frames k={k} {context} {from}..={to}"
    );
}

fn scratch_db(name: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("store-test-db");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}-{}.sqlite", std::process::id()));
    remove_db(&path);
    path
}

fn remove_db(path: &std::path::Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[test]
fn daily_summaries_match_raw_rows_across_windows_k_and_empty_data() {
    let base = 20_750;
    let mut store = Store::open(":memory:").unwrap();
    // Empty database: exact empty shapes.
    for k in [0, 1, 5] {
        let totals = store.aggregate(base, base + 4, k).unwrap();
        assert_eq!(totals["breakdowns"], serde_json::json!({}));
        assert_eq!(totals["slow_frames"], serde_json::json!([]));
        assert_eq!(totals["groups"], serde_json::json!([]));
        assert_eq!(totals["totals"]["sessions"], 0);
        assert_eq!(totals["totals"]["hours"], 0.0);
        check_matches_raw(&mut store, base, base + 4, k, "empty");
    }

    insert_dataset(&mut store, base);
    for (from, to, k) in [
        (base, base, 1),
        (base, base, 3),
        (base + 1, base + 2, 2),
        (base, base + 3, 0),
        (base, base + 3, 1),
        (base, base + 3, 2),
        (base, base + 3, 3),
        (base, base + 3, 4),
        (base, base + 3, 100),
        (base + 3, base + 3, 1),
        (base + 4, base + 5, 1),
        (base + 10, base + 20, 1),
    ] {
        check_matches_raw(&mut store, from, to, k, "dataset");
    }

    let totals = store.aggregate(base, base + 3, 1).unwrap();
    let list = |dim: &str| -> Vec<(String, u64)> {
        totals["breakdowns"][dim]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["class"].as_str().unwrap().to_owned(),
                    c["installs"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    // Distinct installs across days, sorted by installs then class; below MIN_INSTALLS hidden.
    assert_eq!(
        list("ram"),
        vec![("16 GB".to_owned(), 4), ("32 GB".to_owned(), 4)]
    );
    assert_eq!(list("vram"), vec![("16 GB".to_owned(), 4)]);
    assert_eq!(
        list("storage"),
        vec![("nvme".to_owned(), 5), ("ssd".to_owned(), 4)]
    );
    assert_eq!(
        list("os"),
        vec![("linux".to_owned(), 4), ("windows".to_owned(), 3)]
    );
    assert_eq!(list("gpu_kind"), vec![("discrete".to_owned(), 7)]);

    let slow = totals["slow_frames"].as_array().unwrap();
    let tick = slow
        .iter()
        .find(|s| s["version"] == "v2026.10.15" && s["span"] == "tick")
        .unwrap();
    assert_eq!(
        tick,
        &serde_json::json!({
            "version": "v2026.10.15", "span": "tick", "frames": 18, "sessions": 9,
            "installs": 3, "frame_max_ms": 403.0, "span_max_ms": 253.0,
        })
    );
    let strict = store.aggregate(base, base + 3, 4).unwrap();
    assert!(
        !strict["slow_frames"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["span"] == "tick"),
        "the tick span has only 3 installs"
    );
}

#[test]
fn daily_summaries_follow_dirty_days_deletions_and_expiry() {
    let base = 20_760;
    let mut store = Store::open(":memory:").unwrap();
    insert_dataset(&mut store, base);
    check_matches_raw(&mut store, base, base + 3, 1, "initial");
    let before = store.aggregate(base, base + 3, 1).unwrap();

    // Later writes on an already-built day mark it dirty again; new sessions and new installs
    // both show up on the next aggregate.
    let item = perf_item(
        "v2026.10.15",
        test_system(0),
        360,
        7.0,
        19.0,
        vec![SlowFrames {
            span: "render.upload".into(),
            frames: 5,
            frame_max_ms: 999.0,
            span_max_ms: 500.0,
        }],
    );
    let mut added = Batch::new(&install_id(100), vec![item.clone()]);
    added.delete_hash = horizon_telemetry::consent::delete_hash_hex("secret-100");
    store.insert(&added, base + 1).unwrap();
    let mut existing = Batch::new(&install_id(0), vec![item]);
    existing.delete_hash = horizon_telemetry::consent::delete_hash_hex("secret-0");
    store.insert(&existing, base + 1).unwrap();
    for k in [1, 2, 3, 4, 8] {
        check_matches_raw(&mut store, base, base + 3, k, "after dirty insert");
    }
    let after = store.aggregate(base, base + 3, 1).unwrap();
    assert_ne!(before["breakdowns"], after["breakdowns"]);
    assert_ne!(before["slow_frames"], after["slow_frames"]);

    // Deleting an install rebuilds the days it touched.
    let key = install_key(&install_id(0)).unwrap();
    let digest = horizon_telemetry::consent::delete_digest("secret-0");
    assert!(matches!(
        store.delete_install(&key, Some(&digest)).unwrap(),
        Deleted::Gone(n) if n > 0
    ));
    let after_delete = store.aggregate(base, base + 3, 1).unwrap();
    assert_ne!(after["breakdowns"], after_delete["breakdowns"]);
    check_matches_raw(&mut store, base, base + 3, 1, "after deletion");
    check_matches_raw(&mut store, base, base + 3, 3, "after deletion");

    // Expiring raw rows keeps the group totals (`perf_daily`) but drops the breakdown and
    // slow-frame summaries for those days, exactly as the old raw-row queries did.
    assert!(store.expire(base + 2).unwrap() > 0);
    let after_expire = store.aggregate(base, base + 3, 1).unwrap();
    assert_eq!(after_expire["groups"], after_delete["groups"]);
    assert_eq!(after_expire["totals"], after_delete["totals"]);
    check_matches_raw(&mut store, base, base + 3, 1, "after expiry");
    let expired = store.aggregate(base, base + 1, 1).unwrap();
    assert_eq!(expired["breakdowns"], serde_json::json!({}));
    assert_eq!(expired["slow_frames"], serde_json::json!([]));
    assert_ne!(expired["groups"], serde_json::json!([]));
    let empty_window = store.aggregate(base + 10, base + 20, 1).unwrap();
    assert_eq!(empty_window["breakdowns"], serde_json::json!({}));
    assert_eq!(empty_window["slow_frames"], serde_json::json!([]));
    assert_eq!(empty_window["groups"], serde_json::json!([]));
    assert_eq!(empty_window["totals"]["sessions"], 0);
}

#[test]
fn expiry_rolls_back_raw_rows_when_a_summary_delete_fails() {
    let base = 20_765;
    let mut store = Store::open(":memory:").unwrap();
    insert_dataset(&mut store, base);
    store.rebuild_dirty().unwrap();
    store
        .db
        .execute_batch(
            "CREATE TRIGGER fail_slow_delete BEFORE DELETE ON perf_slow_frames_daily
                 BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
    assert!(store.expire(base + 2).is_err());
    let perf_rows: i64 = store
        .db
        .query_row("SELECT count(*) FROM perf", [], |r| r.get(0))
        .unwrap();
    let breakdown_rows: i64 = store
        .db
        .query_row("SELECT count(*) FROM perf_breakdown_daily", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(perf_rows > 0, "raw rows stay when a summary delete fails");
    assert!(
        breakdown_rows > 0,
        "earlier summary deletes roll back with the raw rows"
    );
    store
        .db
        .execute_batch("DROP TRIGGER fail_slow_delete;")
        .unwrap();
    assert!(store.expire(base + 2).unwrap() > 0);
    check_matches_raw(&mut store, base, base + 3, 1, "after retried expiry");
}

fn legacy_perf_db(path: &std::path::Path, daily_tables: &str) -> Connection {
    let db = Connection::open(path).unwrap();
    let schema = "CREATE TABLE systems (
                    id INTEGER PRIMARY KEY,
                    os TEXT NOT NULL, os_version TEXT NOT NULL, arch TEXT NOT NULL, cpu TEXT NOT NULL,
                    threads INTEGER NOT NULL, ram_gb INTEGER NOT NULL,
                    gpu TEXT NOT NULL, driver TEXT NOT NULL, backend TEXT NOT NULL, extra TEXT NOT NULL DEFAULT '{}',
                    UNIQUE (os, os_version, arch, cpu, threads, ram_gb, gpu, driver, backend, extra)
                );
                CREATE TABLE perf (
                    install BLOB NOT NULL, day INTEGER NOT NULL, version TEXT NOT NULL, system INTEGER NOT NULL,
                    render_distance INTEGER NOT NULL, simulation_distance INTEGER NOT NULL, max_fps INTEGER NOT NULL,
                    vsync INTEGER NOT NULL, fullscreen INTEGER NOT NULL, graphics TEXT NOT NULL,
                    seconds INTEGER NOT NULL, frames BLOB NOT NULL, ticks BLOB,
                    peak_ram_mb INTEGER NOT NULL, to_title_ms INTEGER, to_world_ms INTEGER, slow_frames TEXT
                );";
    db.execute_batch(&[schema, daily_tables].concat()).unwrap();
    let system = test_system(0);
    let extra = serde_json::to_string(&Extra::of(&system)).unwrap();
    db.execute(
            "INSERT INTO systems (id, os, os_version, arch, cpu, threads, ram_gb, gpu, driver, backend, extra)
                 VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                system.os,
                system.os_version,
                system.arch,
                system.cpu,
                system.threads,
                system.ram_gb,
                system.gpu,
                system.driver,
                system.backend,
                extra,
            ],
        )
        .unwrap();
    db
}

fn legacy_summary(n: u32) -> Summary {
    Summary {
        count: 100,
        p50_ms: 9.0 + n as f32,
        p95_ms: 15.0,
        p99_ms: 21.0,
        max_ms: 30.0,
        buckets: vec![1; BUCKETS],
    }
}

#[test]
fn existing_database_gains_daily_breakdown_and_slow_frame_days() {
    let base = 20_770;
    let path = scratch_db("migrate-daily");
    {
        let db = legacy_perf_db(&path, "");
        for n in 0..3u32 {
            let summary = legacy_summary(n);
            let slow = serde_json::to_string(&vec![SlowFrames {
                span: "render.upload".into(),
                frames: 2 + n,
                frame_max_ms: 400.0 + n as f32,
                span_max_ms: 250.0,
            }])
            .unwrap();
            db.execute(
                "INSERT INTO perf (install, day, version, system, render_distance,
                     simulation_distance, max_fps, vsync, fullscreen, graphics, seconds, frames, ticks,
                     peak_ram_mb, to_title_ms, to_world_ms, slow_frames)
                     VALUES (?1, ?2, ?3, 1, ?4, 0, 0, 0, 0, 'fancy', ?5, ?6, NULL, 0, NULL, NULL, ?7)",
                params![
                    install_key(&install_id(n)).unwrap(),
                    base,
                    "v2026.10.15",
                    12,
                    360,
                    pack(&summary),
                    slow,
                ],
            )
            .unwrap();
        }
    }
    let path_str = path.to_str().unwrap();
    {
        let mut store = Store::open(path_str).unwrap();
        let dirty: i64 = store
            .db
            .query_row("SELECT count(*) FROM dirty WHERE day = ?1", [base], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(dirty, 1, "the migration queues existing raw days once");
        let totals = store.aggregate(base, base, 1).unwrap();
        assert_eq!(totals["breakdowns"]["ram"][0]["installs"], 3);
        let slow = &totals["slow_frames"][0];
        assert_eq!(
            (slow["span"].as_str(), slow["frames"].as_u64()),
            (Some("render.upload"), Some(9))
        );
        assert_eq!(slow["installs"], 3);
        assert_eq!(slow["sessions"], 3);
        check_matches_raw(&mut store, base, base, 1, "migrated");
    }
    {
        let store = Store::open(path_str).unwrap();
        let dirty: i64 = store
            .db
            .query_row("SELECT count(*) FROM dirty", [], |r| r.get(0))
            .unwrap();
        assert_eq!(dirty, 0, "a second open does not queue rebuilds again");
        let daily: i64 = store
            .db
            .query_row("SELECT count(*) FROM perf_breakdown_daily", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(daily > 0);
    }
    remove_db(&path);
}

/// A previous interrupted open left the new tables but neither the migration marker nor the
/// dirty days. The next open must still queue the historical days, once.
#[test]
fn daily_breakdown_migration_recovers_after_tables_were_left_without_the_marker() {
    let base = 20_770;
    let path = scratch_db("migrate-daily-partial");
    {
        let db = legacy_perf_db(
            &path,
            "
                CREATE TABLE perf_breakdown_daily (
                    day INTEGER NOT NULL, dim INTEGER NOT NULL, class TEXT NOT NULL,
                    sessions INTEGER NOT NULL, seconds INTEGER NOT NULL,
                    p50_sum REAL NOT NULL, p99_sum REAL NOT NULL, installs BLOB NOT NULL,
                    PRIMARY KEY (day, dim, class)
                ) WITHOUT ROWID;
                CREATE TABLE perf_slow_frames_daily (
                    day INTEGER NOT NULL, version TEXT NOT NULL, span TEXT NOT NULL,
                    frames INTEGER NOT NULL, sessions INTEGER NOT NULL,
                    frame_max_ms REAL NOT NULL, span_max_ms REAL NOT NULL, installs BLOB NOT NULL,
                    PRIMARY KEY (day, version, span)
                ) WITHOUT ROWID;",
        );
        for n in 0..3u32 {
            let summary = legacy_summary(n);
            db.execute(
                "INSERT INTO perf (install, day, version, system, render_distance,
                     simulation_distance, max_fps, vsync, fullscreen, graphics, seconds, frames, ticks,
                     peak_ram_mb, to_title_ms, to_world_ms, slow_frames)
                     VALUES (?1, ?2, 'v2026.10.15', 1, 12, 0, 0, 0, 0, 'fancy', 360, ?3, NULL, 0,
                             NULL, NULL, NULL)",
                params![install_key(&install_id(n)).unwrap(), base, pack(&summary)],
            )
            .unwrap();
        }
    }
    let path_str = path.to_str().unwrap();
    {
        let mut store = Store::open(path_str).unwrap();
        let dirty: i64 = store
            .db
            .query_row("SELECT count(*) FROM dirty WHERE day = ?1", [base], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            dirty, 1,
            "the interrupted migration is queued on the next open"
        );
        let totals = store.aggregate(base, base, 1).unwrap();
        assert_eq!(totals["breakdowns"]["ram"][0]["installs"], 3);
        check_matches_raw(&mut store, base, base, 1, "recovered migration");
    }
    {
        let store = Store::open(path_str).unwrap();
        let dirty: i64 = store
            .db
            .query_row("SELECT count(*) FROM dirty", [], |r| r.get(0))
            .unwrap();
        assert_eq!(dirty, 0, "the recovered migration is marked complete");
    }
    remove_db(&path);
}

/// The oldest supported schema (no `slow_frames` column, no `systems.extra`) upgrades through
/// both migrations and seeds the daily breakdowns on the same open.
#[test]
fn oldest_database_gains_slow_frames_extra_and_daily_summaries() {
    let base = 20_792;
    let path = scratch_db("oldest-schema");
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE systems (
                    id INTEGER PRIMARY KEY,
                    os TEXT NOT NULL, os_version TEXT NOT NULL, arch TEXT NOT NULL, cpu TEXT NOT NULL,
                    threads INTEGER NOT NULL, ram_gb INTEGER NOT NULL,
                    gpu TEXT NOT NULL, driver TEXT NOT NULL, backend TEXT NOT NULL,
                    UNIQUE (os, os_version, arch, cpu, threads, ram_gb, gpu, driver, backend)
                );
                CREATE TABLE perf (
                    install BLOB NOT NULL, day INTEGER NOT NULL, version TEXT NOT NULL, system INTEGER NOT NULL,
                    render_distance INTEGER NOT NULL, simulation_distance INTEGER NOT NULL, max_fps INTEGER NOT NULL,
                    vsync INTEGER NOT NULL, fullscreen INTEGER NOT NULL, graphics TEXT NOT NULL,
                    seconds INTEGER NOT NULL, frames BLOB NOT NULL, ticks BLOB,
                    peak_ram_mb INTEGER NOT NULL, to_title_ms INTEGER, to_world_ms INTEGER
                );
                INSERT INTO systems VALUES
                    (1, 'linux', 'Fedora 43', 'x86_64', 'Ryzen', 32, 32, 'RTX 4070', '570', 'Vulkan');",
        )
        .unwrap();
        let summary = Summary {
            count: 100,
            p50_ms: 9.0,
            p95_ms: 15.0,
            p99_ms: 21.0,
            max_ms: 30.0,
            buckets: vec![1; BUCKETS],
        };
        for n in 0..3u32 {
            db.execute(
                "INSERT INTO perf (install, day, version, system, render_distance,
                     simulation_distance, max_fps, vsync, fullscreen, graphics, seconds, frames, ticks,
                     peak_ram_mb, to_title_ms, to_world_ms)
                     VALUES (?1, ?2, 'v2026.10.15', 1, 12, 0, 0, 0, 0, 'fancy', 360, ?3, NULL, 0,
                             NULL, NULL)",
                params![install_key(&install_id(n)).unwrap(), base, pack(&summary)],
            )
            .unwrap();
        }
    }
    let mut store = Store::open(path.to_str().unwrap()).unwrap();
    let totals = store.aggregate(base, base, 1).unwrap();
    assert_eq!(totals["slow_frames"], serde_json::json!([]));
    assert_eq!(totals["breakdowns"]["ram"][0]["class"], "32 GB");
    assert_eq!(totals["breakdowns"]["ram"][0]["installs"], 3);
    check_matches_raw(&mut store, base, base, 1, "oldest schema upgrade");
    remove_db(&path);
}

fn summary_installs(store: &Store) -> HashSet<Vec<u8>> {
    let mut out = HashSet::new();
    let mut q = store
        .db
        .prepare(
            "SELECT installs FROM perf_breakdown_daily
                 UNION ALL SELECT installs FROM perf_slow_frames_daily",
        )
        .unwrap();
    let mut rows = q.query([]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let blob: Vec<u8> = r.get(0).unwrap();
        unpack_installs_into(&blob, &mut out);
    }
    out
}

/// Deleting an install rebuilds only the days its raw rows touch; a failing pending rebuild
/// on an unrelated day must not block the erasure, and that day stays queued for its retry.
#[test]
fn delete_install_does_not_wait_on_unrelated_dirty_days() {
    let base = 20_820;
    let mut store = Store::open(":memory:").unwrap();
    insert_dataset(&mut store, base);
    store.rebuild_dirty().unwrap();
    let unrelated_day = base + 10;
    let other_key = install_key(&install_id(99)).unwrap();
    store
        .db
        .execute(
            "INSERT INTO perf (install, day, version, system, render_distance,
                 simulation_distance, max_fps, vsync, fullscreen, graphics, seconds, frames, ticks,
                 peak_ram_mb, to_title_ms, to_world_ms, slow_frames)
                 SELECT ?1, ?2, version, system, render_distance, simulation_distance, max_fps,
                        vsync, fullscreen, graphics, seconds, frames, ticks, peak_ram_mb,
                        to_title_ms, to_world_ms, slow_frames
                 FROM perf WHERE day = ?3 LIMIT 1",
            params![other_key, unrelated_day, base],
        )
        .unwrap();
    let pending: i64 = store
        .db
        .query_row(
            "SELECT count(*) FROM perf_summary_dirty WHERE day = ?1",
            [unrelated_day],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 1, "the unrelated raw insert queued its day");
    store
        .db
        .execute_batch(&format!(
            "CREATE TRIGGER fail_unrelated_day BEFORE INSERT ON perf_breakdown_daily
                 WHEN NEW.day = {unrelated_day}
                 BEGIN SELECT RAISE(ABORT, 'unrelated day fault'); END;"
        ))
        .unwrap();

    let key = install_key(&install_id(0)).unwrap();
    let digest = horizon_telemetry::consent::delete_digest("secret-0");
    assert!(matches!(
        store.delete_install(&key, Some(&digest)).unwrap(),
        Deleted::Gone(n) if n > 0
    ));
    assert_eq!(store.newest_day(&key).unwrap(), None);
    assert!(!summary_installs(&store).contains(&key));
    let pending: i64 = store
        .db
        .query_row(
            "SELECT count(*) FROM perf_summary_dirty WHERE day = ?1",
            [unrelated_day],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 1, "the unrelated pending day stays queued");

    store
        .db
        .execute_batch("DROP TRIGGER fail_unrelated_day;")
        .unwrap();
    store.rebuild_dirty().unwrap();
    check_matches_raw(&mut store, base, base + 3, 1, "after scoped delete");
    check_matches_raw(
        &mut store,
        unrelated_day,
        unrelated_day,
        1,
        "after unrelated retry",
    );
}

/// A failed summary rebuild during deletion rolls back the raw delete and proof too, so the
/// install stays deletable and never reports success before its IDs leave the summaries.
#[test]
fn failed_delete_rebuild_rolls_back_rows_proof_and_summaries() {
    let base = 20_780;
    let mut store = Store::open(":memory:").unwrap();
    insert_dataset(&mut store, base);
    store.rebuild_dirty().unwrap();
    let key = install_key(&install_id(0)).unwrap();
    let digest = horizon_telemetry::consent::delete_digest("secret-0");
    assert!(summary_installs(&store).contains(&key));
    let newest = store.newest_day(&key).unwrap();
    assert!(newest.is_some());

    store
        .db
        .execute_batch(
            "CREATE TRIGGER fail_breakdown_insert BEFORE INSERT ON perf_breakdown_daily
                 BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
    assert!(store.delete_install(&key, Some(&digest)).is_err());
    assert_eq!(
        store.newest_day(&key).unwrap(),
        newest,
        "the raw rows roll back with the failed rebuild"
    );
    let secret: Option<Vec<u8>> = store
        .db
        .query_row(
            "SELECT hash FROM install_secrets WHERE install = ?1",
            [&key],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    assert!(secret.is_some(), "the proof is kept to retry the deletion");
    assert!(
        summary_installs(&store).contains(&key),
        "the old summaries are restored"
    );
    let dirty: i64 = store
        .db
        .query_row("SELECT count(*) FROM dirty", [], |r| r.get(0))
        .unwrap();
    assert_eq!(dirty, 0, "the rolled-back delete leaves no dirty day");

    store
        .db
        .execute_batch("DROP TRIGGER fail_breakdown_insert;")
        .unwrap();
    assert!(matches!(
        store.delete_install(&key, Some(&digest)).unwrap(),
        Deleted::Gone(n) if n > 0
    ));
    assert_eq!(store.newest_day(&key).unwrap(), None);
    assert!(!summary_installs(&store).contains(&key));
    check_matches_raw(&mut store, base, base + 3, 1, "after retried delete");
}

/// A failed day rebuild keeps the dirty marker and the previous day's summaries intact for
/// the next retry.
#[test]
fn failed_rebuild_keeps_dirty_and_old_day_until_retry() {
    let base = 20_785;
    let mut store = Store::open(":memory:").unwrap();
    insert_dataset(&mut store, base);
    store.rebuild_dirty().unwrap();
    let old_day_sessions: i64 = store
        .db
        .query_row(
            "SELECT coalesce(sum(sessions), 0) FROM perf_breakdown_daily WHERE day = ?1",
            [base + 1],
            |r| r.get(0),
        )
        .unwrap();
    let item = perf_item(
        "v2026.10.15",
        test_system(0),
        360,
        7.0,
        19.0,
        vec![SlowFrames {
            span: "render.upload".into(),
            frames: 5,
            frame_max_ms: 999.0,
            span_max_ms: 500.0,
        }],
    );
    let mut batch = Batch::new(&install_id(100), vec![item]);
    batch.delete_hash = horizon_telemetry::consent::delete_hash_hex("secret-100");
    store.insert(&batch, base + 1).unwrap();

    store
        .db
        .execute_batch(
            "CREATE TRIGGER fail_breakdown_insert BEFORE INSERT ON perf_breakdown_daily
                 BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
    assert!(store.aggregate(base, base + 3, 1).is_err());
    let dirty: i64 = store
        .db
        .query_row(
            "SELECT count(*) FROM dirty WHERE day = ?1",
            [base + 1],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(dirty, 1, "the dirty day survives a failed rebuild");
    let kept_day_sessions: i64 = store
        .db
        .query_row(
            "SELECT coalesce(sum(sessions), 0) FROM perf_breakdown_daily WHERE day = ?1",
            [base + 1],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        kept_day_sessions, old_day_sessions,
        "the failed rebuild rolls back its summary delete"
    );

    store
        .db
        .execute_batch("DROP TRIGGER fail_breakdown_insert;")
        .unwrap();
    check_matches_raw(&mut store, base, base + 3, 1, "after retried rebuild");
    assert!(summary_installs(&store).contains(&install_key(&install_id(100)).unwrap()));
    let dirty: i64 = store
        .db
        .query_row("SELECT count(*) FROM dirty", [], |r| r.get(0))
        .unwrap();
    assert_eq!(dirty, 0);
}

/// A rollback that leaves the marker but drops a summary table must seed every retained day
/// again on open, and orphan days from raw expiry must be pruned.
#[test]
fn partial_rollback_reseeds_missing_table_and_prunes_orphans() {
    let base = 20_790;
    let path = scratch_db("partial-rollback");
    {
        let mut store = Store::open(path.to_str().unwrap()).unwrap();
        insert_dataset(&mut store, base);
        store.rebuild_dirty().unwrap();
        store
            .db
            .execute_batch("DROP TABLE perf_slow_frames_daily;")
            .unwrap();
        let orphan = install_key(&install_id(77)).unwrap();
        store
            .db
            .execute(
                "INSERT INTO perf_breakdown_daily
                     (day, dim, class, sessions, seconds, p50_sum, p99_sum, installs)
                     VALUES (?1, 0, '32 GB', 1, 60, 8.0, 20.0, ?2)",
                params![base - 5, pack_installs(&HashSet::from([orphan]))],
            )
            .unwrap();
    }
    let mut store = Store::open(path.to_str().unwrap()).unwrap();
    let dirty: i64 = store
        .db
        .query_row("SELECT count(*) FROM dirty", [], |r| r.get(0))
        .unwrap();
    assert_eq!(dirty, 4, "all retained days are queued once");
    let orphan_rows: i64 = store
        .db
        .query_row(
            "SELECT count(*) FROM perf_breakdown_daily WHERE day = ?1",
            [base - 5],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(orphan_rows, 0, "days with no raw rows are pruned on open");
    check_matches_raw(&mut store, base, base + 3, 1, "after partial rollback");
    let slow_rows: i64 = store
        .db
        .query_row("SELECT count(*) FROM perf_slow_frames_daily", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(slow_rows > 0, "the dropped table is rebuilt");
    remove_db(&path);
}

/// A rollback that leaves the summary tables, triggers and marker but loses only
/// `perf_summary_dirty` must still seed every retained day again: the old build's changes
/// cannot be tracked in a table it recreated empty.
#[test]
fn partial_rollback_missing_summary_dirty_table_reseeds_retained_days() {
    let base = 20_810;
    let path = scratch_db("partial-rollback-dirty");
    {
        let mut store = Store::open(path.to_str().unwrap()).unwrap();
        insert_dataset(&mut store, base);
        store.rebuild_dirty().unwrap();
        let key99 = install_key(&install_id(99)).unwrap();
        let slow = serde_json::to_string(&vec![SlowFrames {
            span: "tick".into(),
            frames: 7,
            frame_max_ms: 450.0,
            span_max_ms: 280.0,
        }])
        .unwrap();
        store
            .db
            .execute(
                "INSERT INTO perf (install, day, version, system, render_distance,
                     simulation_distance, max_fps, vsync, fullscreen, graphics, seconds, frames,
                     ticks, peak_ram_mb, to_title_ms, to_world_ms, slow_frames)
                     SELECT ?1, ?2, version, system, render_distance, simulation_distance, max_fps,
                            vsync, fullscreen, graphics, seconds, frames, ticks, peak_ram_mb,
                            to_title_ms, to_world_ms, ?3
                     FROM perf WHERE day = ?4 LIMIT 1",
                params![key99, base + 1, slow, base],
            )
            .unwrap();
        // The old build consumed the shared marker, then only the dirty table was lost.
        store
            .db
            .execute("DELETE FROM perf_summary_dirty", [])
            .unwrap();
        store
            .db
            .execute_batch("DROP TABLE perf_summary_dirty;")
            .unwrap();
    }
    let mut store = Store::open(path.to_str().unwrap()).unwrap();
    let dirty: i64 = store
        .db
        .query_row("SELECT count(*) FROM dirty", [], |r| r.get(0))
        .unwrap();
    assert_eq!(dirty, 4, "all retained days are queued once");
    check_matches_raw(
        &mut store,
        base,
        base + 3,
        1,
        "after missing dirty table rollback",
    );
    remove_db(&path);
}

/// The documented manual rollback drops both `perf` triggers before their summary tables,
/// so an older build's raw deletes keep working after the rollback.
#[test]
fn documented_rollback_drops_triggers_before_summary_tables() {
    let base = 20_815;
    let mut store = Store::open(":memory:").unwrap();
    insert_dataset(&mut store, base);
    store.rebuild_dirty().unwrap();
    store
        .db
        .execute_batch(
            "DROP TRIGGER perf_summary_insert;
                 DROP TRIGGER perf_summary_delete;
                 DROP TABLE perf_breakdown_daily;
                 DROP TABLE perf_slow_frames_daily;
                 DROP TABLE perf_summary_dirty;
                 DELETE FROM schema_migrations WHERE name = 'perf_breakdown_daily_v1';",
        )
        .unwrap();
    let removed = store
        .db
        .execute("DELETE FROM perf WHERE day = ?1", [base])
        .unwrap();
    assert!(
        removed > 0,
        "an older build can still delete raw rows after rollback"
    );
}

/// Raw writes, deletes and expiry from a build that predates these tables are reconciled by
/// the next aggregate, and a rollback deletion removes that day's install copies at once.
#[test]
fn older_build_writes_and_deletes_are_reconciled_without_leaking_install_ids() {
    let base = 20_795;
    let mut store = Store::open(":memory:").unwrap();
    insert_dataset(&mut store, base);
    store.rebuild_dirty().unwrap();
    check_matches_raw(&mut store, base, base + 3, 1, "before rollback writes");

    // Direct raw insert, as the old build's ingest does; its own rebuild clears shared dirty.
    let key99 = install_key(&install_id(99)).unwrap();
    let slow = serde_json::to_string(&vec![SlowFrames {
        span: "tick".into(),
        frames: 7,
        frame_max_ms: 450.0,
        span_max_ms: 280.0,
    }])
    .unwrap();
    store
        .db
        .execute(
            "INSERT INTO perf (install, day, version, system, render_distance,
                 simulation_distance, max_fps, vsync, fullscreen, graphics, seconds, frames, ticks,
                 peak_ram_mb, to_title_ms, to_world_ms, slow_frames)
                 SELECT ?1, ?2, version, system, render_distance, simulation_distance, max_fps,
                        vsync, fullscreen, graphics, seconds, frames, ticks, peak_ram_mb,
                        to_title_ms, to_world_ms, ?3
                 FROM perf WHERE day = ?4 LIMIT 1",
            params![key99, base + 1, slow, base],
        )
        .unwrap();
    store.db.execute("DELETE FROM dirty", []).unwrap();
    check_matches_raw(&mut store, base, base + 3, 1, "old build insert");
    assert!(summary_installs(&store).contains(&key99));

    // Direct raw delete as the old build's authorized deletion; its summary copy must leave
    // immediately even before the new build runs the rebuild.
    let key0 = install_key(&install_id(0)).unwrap();
    let deleted = store
        .db
        .execute("DELETE FROM perf WHERE install = ?1", [&key0])
        .unwrap();
    assert!(deleted > 0);
    store
        .db
        .execute("DELETE FROM install_secrets WHERE install = ?1", [&key0])
        .unwrap();
    store.db.execute("DELETE FROM dirty", []).unwrap();
    assert!(
        !summary_installs(&store).contains(&key0),
        "the delete trigger drops the day's copies before rollback ends"
    );
    check_matches_raw(&mut store, base, base + 3, 1, "old build delete");
    assert!(!summary_installs(&store).contains(&key0));
    assert!(summary_installs(&store).contains(&key99));

    // Direct raw expiry as the old build's upkeep deletes the day's summaries at once too.
    store
        .db
        .execute("DELETE FROM perf WHERE day = ?1", [base])
        .unwrap();
    let expired_rows: i64 = store
        .db
        .query_row(
            "SELECT (SELECT count(*) FROM perf_breakdown_daily WHERE day = ?1)
                      + (SELECT count(*) FROM perf_slow_frames_daily WHERE day = ?1)",
            [base],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        expired_rows, 0,
        "rollback expiry leaves no summary for the day"
    );
    check_matches_raw(&mut store, base, base + 3, 1, "old build expiry");
    let pending: i64 = store
        .db
        .query_row("SELECT count(*) FROM perf_summary_dirty", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pending, 0, "the rebuild consumed the rollback markers");
}
