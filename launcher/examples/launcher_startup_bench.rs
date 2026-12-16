//! Deterministic in-process baseline for launcher startup-path work:
//! `cargo run --release --manifest-path launcher/Cargo.toml --example launcher_startup_bench -- --json --repeats 7`
//!
//! Fixed-seed synthetic fixtures only: no network, no wall-clock inputs, no
//! real user directories. The fixture tree is created in a run-owned
//! `lbench-fixture-<pid>` subdirectory of `LAB_BENCH_DIR` (or of the working
//! directory) and removed after the run unless `--keep-fixture` is passed;
//! a directory is only ever deleted when it carries this bench's marker
//! file, so an env-named container is never cleared. `HORIZON_HOME` and
//! `HORIZON_LAUNCHER_HOME` are pointed inside it before any launcher code
//! that resolves folders from the environment runs. `--small` shrinks every
//! fixture ~10x so the binary stays usable under callgrind.
//!
//! Every phase is hashed (FNV-1a over its sorted/deterministic outputs);
//! repeats within one run must agree or the process exits non-zero. Hashes
//! never cover absolute fixture paths or filesystem timestamps, so identical
//! fixtures hash identically across runs and machines.

use horizon_launcher::backend::Settings;
use horizon_launcher::i18n::{tr_in, Language};
use horizon_launcher::minecraft_versions::Versions;
use horizon_launcher::{instances, servers, worlds};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const SEED: u64 = 0x9e37_79b9_7f4a_7c15;

// --- deterministic RNG (xorshift64*) ---------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn word(&mut self) -> &'static str {
        const WORDS: [&str; 16] = [
            "alpha", "bravo", "cedar", "delta", "ember", "fjord", "garnet", "harbor", "iron",
            "juniper", "keel", "lumen", "mesa", "north", "onyx", "prism",
        ];
        WORDS[self.below(WORDS.len())]
    }

    fn hex(&mut self, len: usize) -> String {
        const DIGITS: &[u8] = b"0123456789abcdef";
        (0..len).map(|_| DIGITS[self.below(16)] as char).collect()
    }
}

// --- FNV-1a output hashing ---------------------------------------------------

struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 ^= 0xff; // field separator, so concatenations cannot alias
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }

    fn text(&mut self, s: &str) {
        self.feed(s.as_bytes());
    }

    fn num(&mut self, n: u64) {
        self.feed(&n.to_le_bytes());
    }

    fn hex(self) -> String {
        format!("{:016x}", self.0)
    }
}

// --- house stats (palette_bench pattern: median + MAD, all samples kept) ----

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let high = values.len() / 2;
    if values.len().is_multiple_of(2) {
        values[high - 1].midpoint(values[high])
    } else {
        values[high]
    }
}

fn stats(samples: &[f64]) -> Value {
    assert!(
        !samples.is_empty(),
        "benchmark must record at least one sample"
    );
    let mut scratch = samples.to_vec();
    let middle = median(&mut scratch);
    for (deviation, &sample) in scratch.iter_mut().zip(samples) {
        *deviation = (sample - middle).abs();
    }
    let mad = median(&mut scratch);
    let ratio = if middle != 0.0 {
        Some(mad / middle.abs())
    } else if mad == 0.0 {
        Some(0.0)
    } else {
        None
    };
    json!({
        "samples": samples,
        "median": middle,
        "mad": mad,
        "mad_over_median": ratio,
    })
}

struct Phase {
    name: &'static str,
    ops_per_sample: u64,
    samples: Vec<f64>,
    hash: String,
    verified: bool,
}

/// Runs `f` (which returns its FNV hash) `repeats` times; the hash must not
/// change between repeats.
fn timed<F: FnMut() -> u64>(name: &'static str, ops: u64, repeats: usize, mut f: F) -> Phase {
    let mut samples = Vec::with_capacity(repeats);
    let mut hash: Option<u64> = None;
    let mut verified = true;
    for _ in 0..repeats {
        let timer = Instant::now();
        let got = black_box(f());
        samples.push(timer.elapsed().as_secs_f64() * 1e9 / ops as f64);
        black_box(got);
        match hash {
            None => hash = Some(got),
            Some(want) if want != got => verified = false,
            _ => {}
        }
    }
    Phase {
        name,
        ops_per_sample: ops,
        samples,
        hash: format!("{:016x}", hash.expect("repeats > 0")),
        verified,
    }
}

// --- fixture sizes -----------------------------------------------------------

struct Sizes {
    instances: usize,
    worlds: usize,
    servers: usize,
    accounts: usize,
    locales: usize,
    keys_per_locale: usize,
    versions: usize,
    consent_mods: usize,
    theme_accents: usize,
    settings_inner: u64,
    config_inner: u64,
    versions_inner: u64,
    synthetic_inner: u64,
    real_inner: u64,
}

impl Sizes {
    fn new(small: bool) -> Self {
        if small {
            Self {
                instances: 12,
                worlds: 24,
                servers: 6,
                accounts: 4,
                locales: 2,
                keys_per_locale: 200,
                versions: 80,
                consent_mods: 30,
                theme_accents: 3,
                settings_inner: 2,
                config_inner: 2,
                versions_inner: 2,
                synthetic_inner: 1,
                real_inner: 5,
            }
        } else {
            Self {
                instances: 120,
                worlds: 240,
                servers: 60,
                accounts: 40,
                locales: 6,
                keys_per_locale: 2000,
                versions: 800,
                consent_mods: 300,
                theme_accents: 28,
                settings_inner: 20,
                config_inner: 20,
                versions_inner: 20,
                synthetic_inner: 3,
                real_inner: 50,
            }
        }
    }
}

// --- minimal plain-NBT encoder for synthetic level.dat ------------------------

fn nbt_named(out: &mut Vec<u8>, tag: u8, name: &str) {
    out.push(tag);
    out.extend((name.len() as u16).to_be_bytes());
    out.extend(name.as_bytes());
}

fn nbt_string(out: &mut Vec<u8>, name: &str, value: &str) {
    nbt_named(out, 8, name);
    out.extend((value.len() as u16).to_be_bytes());
    out.extend(value.as_bytes());
}

fn level_dat(i: usize, backup: bool) -> Vec<u8> {
    let mut out = Vec::new();
    nbt_named(&mut out, 10, ""); // root compound
    nbt_named(&mut out, 10, "Data");
    nbt_string(&mut out, "LevelName", &format!("Bench World {i}"));
    nbt_named(&mut out, 4, "LastPlayed"); // long
    out.extend((1_700_000_000_000i64 + (i as i64) * 60_000).to_be_bytes());
    nbt_named(&mut out, 3, "GameType"); // int
    out.extend(((i % 4) as i32).to_be_bytes());
    nbt_named(&mut out, 10, "Version");
    nbt_string(&mut out, "Name", "26.3");
    out.push(0); // end Version
    out.push(0); // end Data
                 // fml.LoadingModList: (i % 5) {ModId, ModVersion}
    nbt_named(&mut out, 10, "fml");
    nbt_named(&mut out, 9, "LoadingModList"); // list of compound
    out.push(10);
    let mods = if backup { i % 5 + 1 } else { i % 5 };
    out.extend((mods as u32).to_be_bytes());
    for m in 0..mods {
        nbt_string(&mut out, "ModId", &format!("benchmod{m}"));
        nbt_string(&mut out, "ModVersion", &format!("1.{m}.0"));
        out.push(0);
    }
    out.push(0); // end fml
    out.push(0); // end root
    out
}

// --- fixture ------------------------------------------------------------------

struct Fixture {
    root: PathBuf,
    game_home: PathBuf,
    settings_text: String,
    config_text: String,
    versions_text: String,
    catalog_texts: Vec<String>,
    catalog_keys: Vec<String>,
    expected: Expected,
}

#[derive(Default)]
struct Expected {
    settings_consents: usize,
    settings_accents: usize,
    config_instances: usize,
    config_servers: usize,
    config_accounts: usize,
    instances: usize,
    worlds: usize,
    servers: usize,
    versions: usize,
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("fixture path has a parent"))
        .expect("create fixture dir");
    std::fs::write(path, bytes).expect("write fixture file");
}

fn slug(i: usize) -> String {
    format!("bench-{i:04}")
}

fn create_fixture(root: &Path, s: &Sizes) -> Fixture {
    let game_home = root.join("game");
    let data_dir = root.join("launcher-data");
    let mut rng = Rng(SEED);
    let mut expected = Expected::default();

    // settings.json content: the real Settings type, serialized once.
    let mut consents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for i in 0..s.consent_mods {
        let mut digests = BTreeSet::new();
        for _ in 0..2 {
            digests.insert(rng.hex(64));
        }
        consents.insert(format!("bench-mod-{i:04}"), digests);
    }
    let mut accents: BTreeMap<String, horizon_launcher::themes::Accent> = BTreeMap::new();
    for i in 0..s.theme_accents {
        accents.insert(
            format!("bench-theme-{i:02}"),
            horizon_launcher::themes::Accent::ALL[i % horizon_launcher::themes::Accent::ALL.len()],
        );
    }
    let settings = Settings {
        selected: Some("v2026.10.01".into()),
        following: Some("v2026.10.01".into()),
        instance_versions_migrated: true,
        instance: Some(slug(0)),
        game_args: "--width 854 --height 480 bench".into(),
        proxy: Some("http://127.0.0.1:7890".into()),
        welcomed: true,
        native_mod_consents: consents,
        theme_accents: accents,
        glass: Some(6.0),
        blur: Some(24.0),
        language: Some(Language::French),
        ..Settings::default()
    };
    expected.settings_consents = settings.native_mod_consents.len();
    expected.settings_accents = settings.theme_accents.len();
    let settings_text = serde_json::to_string_pretty(&settings).expect("settings serialize");

    // Own instance folders + instances.json (Store shape).
    let mut store = serde_json::Map::new();
    store.insert(
        "horizon".into(),
        json!({"name": "Horizon", "played_secs": 3600, "last_played": 1_700_000_000u64}),
    );
    for i in 0..s.instances {
        std::fs::create_dir_all(game_home.join("instances").join(slug(i)))
            .expect("instance folder");
        let mut meta = json!({
            "name": format!("Bench Instance {i}"),
            "group": format!("group-{}", i % 7),
            "version": format!("v2026.10.{:02}", 1 + i % 28),
            "channel": if i % 3 == 0 { "stable" } else { "nightly" },
            "played_secs": (i as u64) * 137,
            "last_played": 1_700_000_000u64 + (i as u64) * 3600,
        });
        if i % 3 == 0 {
            meta["java"] = json!({
                "minecraft": format!("1.21.{}", i % 5),
                "memory_mb": 4096,
                "jvm_args": "-Xms512M bench",
            });
        }
        store.insert(slug(i), meta);
    }
    expected.instances = s.instances;
    write(
        &data_dir.join("instances.json"),
        serde_json::to_string_pretty(&json!({"instances": store}))
            .expect("instances serialize")
            .as_bytes(),
    );

    // Worlds under the default instance home: saves/<folder>/level.dat (+_old).
    for i in 0..s.worlds {
        let dir = game_home.join("saves").join(format!("world-{i:04}"));
        write(&dir.join("level.dat"), &level_dat(i, false));
        if i % 4 == 0 {
            write(&dir.join("level.dat_old"), &level_dat(i, true));
        }
        if i % 3 == 0 {
            write(&dir.join("icon.png"), b"bench-icon");
        }
        let blob = vec![(i % 251) as u8; ((i % 13) + 1) * 1024];
        write(&dir.join("region").join("r.0.0.mca"), &blob);
    }
    expected.worlds = s.worlds;

    // Servers: folders on this machine, a few remote (host set, no folder read).
    let mut server_entries = Vec::new();
    for i in 0..s.servers {
        let dir = root.join("servers").join(format!("srv-{i:03}"));
        std::fs::create_dir_all(&dir).expect("server folder");
        let mut entry = json!({
            "name": format!("Bench Server {i}"),
            "dir": dir.to_string_lossy(),
        });
        if i % 7 == 0 {
            entry["host"] = format!("bench-host-{i}").into();
        }
        server_entries.push(entry);
    }
    expected.servers = s.servers;
    write(
        &data_dir.join("servers.json"),
        serde_json::to_string(&server_entries)
            .expect("servers serialize")
            .as_bytes(),
    );

    // Combined synthetic config document: instances + servers + accounts.
    let accounts: Vec<Value> = (0..s.accounts)
        .map(|i| {
            json!({
                "uuid": format!(
                    "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
                    rng.next() as u32, rng.below(0x10000), rng.below(0x10000),
                    rng.below(0x10000), rng.next() & 0xffff_ffff_ffff
                ),
                "name": format!("{}-player-{i}", rng.word()),
                "created_at": 1_600_000_000u64 + (i as u64) * 86_400,
                "last_used": 1_700_000_000u64 + (i as u64) * 3600,
                "owns_game": i % 4 != 0,
            })
        })
        .collect();
    let config = json!({
        "instances": store.values().take(s.instances).collect::<Vec<_>>(),
        "servers": server_entries,
        "accounts": accounts,
    });
    expected.config_instances = config["instances"]
        .as_array()
        .expect("instances array")
        .len();
    expected.config_servers = config["servers"].as_array().expect("servers array").len();
    expected.config_accounts = config["accounts"].as_array().expect("accounts array").len();
    let config_text = serde_json::to_string_pretty(&config).expect("config serialize");

    // Mojang-style version manifest.
    let kinds = ["release", "snapshot", "old_beta", "old_alpha"];
    let versions: Vec<Value> = (0..s.versions)
        .map(|i| {
            json!({
                "id": format!("bench-ver-{i:04}"),
                "type": kinds[i % kinds.len()],
                "url": format!("https://example.invalid/v1/packages/{i:04}/bench.json"),
                "sha1": rng.hex(40),
                "releaseTime": format!("2026-{:02}-{:02}T00:00:00+00:00", 1 + i % 12, 1 + i % 28),
            })
        })
        .collect();
    expected.versions = s.versions;
    let manifest = json!({
        "latest": {"release": "bench-ver-0000", "snapshot": "bench-ver-0001"},
        "versions": versions,
    });
    let versions_text = serde_json::to_string(&manifest).expect("manifest serialize");

    // Synthetic i18n catalogs: HashMap<String,String> JSON texts, like the
    // tables i18n builds from lang/<code>.json, plus the lookup key subset.
    let prefixes = [
        "trad-alpha",
        "trad-bravo",
        "trad-cedar",
        "trad-delta",
        "trad-ember",
        "trad-fjord",
    ];
    let mut catalog_texts = Vec::new();
    let mut catalog_keys = Vec::new();
    for (locale, prefix) in prefixes.iter().take(s.locales).enumerate() {
        let mut table: HashMap<String, String> = HashMap::new();
        for k in 0..s.keys_per_locale {
            let key = format!("Bench string {locale} number {k} with {{name}} hole");
            let value = format!("{prefix}-{k}-{}-{}", rng.word(), "x".repeat(k % 5));
            if k % 9 == 0 {
                catalog_keys.push(key.clone());
            }
            table.insert(key, value);
        }
        catalog_texts.push(serde_json::to_string(&table).expect("catalog serialize"));
    }

    Fixture {
        root: root.to_path_buf(),
        game_home,
        settings_text,
        config_text,
        versions_text,
        catalog_texts,
        catalog_keys,
        expected,
    }
}

fn epoch_secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// --- main ---------------------------------------------------------------------

const REAL_LOCALES: [Language; 6] = [
    Language::English,
    Language::French,
    Language::German,
    Language::Chinese,
    Language::Japanese,
    Language::Spanish,
];

const REAL_KEYS: [&str; 10] = [
    "Play",
    "Settings",
    "Instances",
    "Worlds",
    "Servers",
    "Cancel",
    "Save",
    "Delete",
    "bench-missing-key-1",
    "bench-missing-key-2",
];

fn main() -> std::process::ExitCode {
    let mut json_out = false;
    let mut repeats = 7usize;
    let mut small = false;
    let mut keep_fixture = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json_out = true,
            "--small" => small = true,
            "--keep-fixture" => keep_fixture = true,
            "--repeats" => {
                repeats = args
                    .next()
                    .and_then(|a| a.parse().ok())
                    .filter(|&n| n > 0)
                    .expect("--repeats requires a positive integer");
            }
            _ => panic!("unknown argument {arg}"),
        }
    }

    let sizes = Sizes::new(small);
    // `LAB_BENCH_DIR` names a container, never the fixture itself: the run
    // owns only the `lbench-fixture-<pid>` subdirectory created inside it.
    let (container, from_env) = match std::env::var_os("LAB_BENCH_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => (PathBuf::from(dir), true),
        None => (std::env::current_dir().expect("current dir"), false),
    };
    // Claim the fixture directory atomically with `create_dir` and retry
    // with a suffix on collision: a name left by an earlier run (e.g. one
    // saved with `--keep-fixture` whose PID was later reused) is never
    // deleted or entered. The marker then identifies this run's directory
    // for the end-of-run cleanup.
    std::fs::create_dir_all(&container).expect("create fixture container");
    let pid = std::process::id();
    let mut attempt = 0u32;
    let root = loop {
        let name = if attempt == 0 {
            format!("lbench-fixture-{pid}")
        } else {
            format!("lbench-fixture-{pid}-{attempt}")
        };
        let candidate = container.join(name);
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                attempt += 1;
                if attempt > 100 {
                    panic!("no free fixture directory under {}", container.display());
                }
            }
            Err(e) => panic!("create fixture root {}: {e}", candidate.display()),
        }
    };
    let marker = root.join(".launcher-startup-bench-fixture");
    std::fs::write(&marker, "launcher_startup_bench fixture\n").expect("write fixture marker");

    // Isolation: every folder-resolving launcher call below reads these.
    std::env::set_var("HORIZON_LAUNCHER_HOME", root.join("launcher-data"));
    std::env::set_var("HORIZON_HOME", root.join("game"));
    std::env::set_var("XDG_DATA_HOME", root.join("xdg-data"));
    std::env::set_var("XDG_CONFIG_HOME", root.join("xdg-config"));
    std::env::set_var("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1");
    std::env::set_var("HORIZON_NO_AUDIO", "1");

    let fixture = create_fixture(&root, &sizes);
    let expected = &fixture.expected;

    // The real catalogs load once per process (a OnceLock in i18n); warm them
    // here so the lookup phase measures lookups, not that one-time parse.
    for lang in REAL_LOCALES {
        black_box(tr_in(lang, "Play"));
    }

    let mut phases: Vec<Phase> = Vec::new();

    phases.push(timed(
        "settings_roundtrip",
        sizes.settings_inner,
        repeats,
        || {
            let mut h = Fnv::new();
            for _ in 0..sizes.settings_inner {
                let s = Settings::parse(&fixture.settings_text);
                assert_eq!(s.native_mod_consents.len(), expected.settings_consents);
                assert_eq!(s.theme_accents.len(), expected.settings_accents);
                assert_eq!(s.selected.as_deref(), Some("v2026.10.01"));
                let out = serde_json::to_string(&s).expect("settings serialize");
                h.text(&out);
            }
            h.0
        },
    ));

    phases.push(timed(
        "config_roundtrip",
        sizes.config_inner,
        repeats,
        || {
            let mut h = Fnv::new();
            for _ in 0..sizes.config_inner {
                let mut v: Value =
                    serde_json::from_str(&fixture.config_text).expect("config parse");
                // The fixture root differs per run and machine, and each server's
                // `dir` names a folder under it: hash the folder name only, as
                // `servers_scan` does, or the hash changes with the scratch path.
                if let Some(servers) = v["servers"].as_array_mut() {
                    for entry in servers {
                        if let Some(dir) = entry.get("dir").and_then(Value::as_str) {
                            let base = Path::new(dir)
                                .file_name()
                                .map_or("", |n| n.to_str().unwrap_or(""))
                                .to_string();
                            entry["dir"] = json!(base);
                        }
                    }
                }
                assert_eq!(
                    v["instances"].as_array().expect("instances").len(),
                    expected.config_instances
                );
                assert_eq!(
                    v["servers"].as_array().expect("servers").len(),
                    expected.config_servers
                );
                assert_eq!(
                    v["accounts"].as_array().expect("accounts").len(),
                    expected.config_accounts
                );
                h.text(&serde_json::to_string(&v).expect("config serialize"));
            }
            h.0
        },
    ));

    phases.push(timed("instances_scan", 1, repeats, || {
        let mut list = instances::list();
        assert_eq!(
            list.len(),
            expected.instances + 1,
            "default + own instances"
        );
        list.sort_by(|a, b| a.id.cmp(&b.id));
        let mut h = Fnv::new();
        for inst in &list {
            h.text(&inst.id);
            h.text(&inst.name);
            h.text(inst.group.as_deref().unwrap_or(""));
            h.text(inst.version.as_deref().unwrap_or(""));
            h.text(&format!("{:?}", inst.channel));
            h.num(inst.played.as_secs());
            h.num(inst.last_played.map_or(0, epoch_secs));
            h.text(inst.java.as_ref().map_or("", |j| &j.minecraft));
        }
        h.0
    }));

    phases.push(timed("worlds_scan", 1, repeats, || {
        let list = worlds::list(&fixture.game_home);
        assert_eq!(list.len(), expected.worlds);
        let mut h = Fnv::new();
        for w in &list {
            h.text(&w.folder);
            h.text(&w.name);
            h.text(w.mode);
            h.text(w.version.as_deref().unwrap_or(""));
            h.num(epoch_secs(w.last_played));
            h.num(w.size);
            h.text(&w.mods.join(","));
        }
        h.0
    }));

    phases.push(timed("servers_scan", 1, repeats, || {
        let list = servers::list();
        assert_eq!(list.len(), expected.servers);
        let mut h = Fnv::new();
        for e in &list {
            h.text(&e.name);
            h.text(e.dir.file_name().map_or("", |n| n.to_str().unwrap_or("")));
            h.text(e.host.as_deref().unwrap_or(""));
        }
        h.0
    }));

    phases.push(timed(
        "versions_parse",
        sizes.versions_inner,
        repeats,
        || {
            let mut h = Fnv::new();
            for _ in 0..sizes.versions_inner {
                let vs = Versions::parse(&fixture.versions_text).expect("versions parse");
                assert_eq!(vs.all.len(), expected.versions);
                assert_eq!(vs.find("latest").expect("latest").id, "bench-ver-0000");
                h.text(&vs.latest_release);
                h.text(&vs.latest_snapshot);
                for v in &vs.all {
                    h.text(&v.id);
                    h.text(&format!("{:?}", v.kind));
                    h.text(&v.sha1);
                    h.text(&v.released);
                }
            }
            h.0
        },
    ));

    let synthetic_ops = sizes.synthetic_inner * fixture.catalog_texts.len() as u64;
    phases.push(timed(
        "i18n_synthetic_load_lookup",
        synthetic_ops,
        repeats,
        || {
            let mut h = Fnv::new();
            for _ in 0..sizes.synthetic_inner {
                for text in &fixture.catalog_texts {
                    let table: HashMap<String, String> =
                        serde_json::from_str(text).expect("catalog parse");
                    for key in &fixture.catalog_keys {
                        h.text(key);
                        h.text(table.get(key).map_or("", String::as_str));
                    }
                }
            }
            h.0
        },
    ));

    let real_ops = sizes.real_inner * REAL_LOCALES.len() as u64 * REAL_KEYS.len() as u64;
    phases.push(timed("i18n_real_lookup", real_ops, repeats, || {
        let mut h = Fnv::new();
        for _ in 0..sizes.real_inner {
            for lang in REAL_LOCALES {
                for key in REAL_KEYS {
                    h.text(key);
                    h.text(tr_in(lang, key));
                }
            }
        }
        h.0
    }));

    let verified = phases.iter().all(|p| p.verified);
    let mut combined = Fnv::new();
    for p in &phases {
        combined.text(p.name);
        combined.text(&p.hash);
    }
    let output_hash = combined.hex();

    if json_out {
        let phase_json: Vec<Value> = phases
            .iter()
            .map(|p| {
                json!({
                    "name": p.name,
                    "ops_per_sample": p.ops_per_sample,
                    "hash": p.hash,
                    "hash_verified": p.verified,
                    "stats": stats(&p.samples),
                })
            })
            .collect();
        println!(
            "{}",
            json!({
                "benchmark": "launcher_startup",
                "unit": "ns/op",
                "repeats": repeats,
                "small": small,
                "fixture": {
                    "instances": sizes.instances,
                    "worlds": sizes.worlds,
                    "servers": sizes.servers,
                    "accounts": sizes.accounts,
                    "synthetic_locales": sizes.locales,
                    "synthetic_keys_per_locale": sizes.keys_per_locale,
                    "versions": sizes.versions,
                    "consent_mods": sizes.consent_mods,
                    "theme_accents": sizes.theme_accents,
                    "settings_json_bytes": fixture.settings_text.len(),
                    "config_json_bytes": fixture.config_text.len(),
                    "versions_json_bytes": fixture.versions_text.len(),
                    "catalog_json_bytes":
                        fixture.catalog_texts.iter().map(String::len).sum::<usize>(),
                    "root_from_lab_bench_dir": from_env,
                    "real_i18n_tables_warmed_before_timing": true,
                },
                "phases": phase_json,
                "output_hash": output_hash,
                "hash_verified": verified,
            })
        );
    } else {
        println!(
            "Launcher startup baseline (ns/op; {repeats} repeats; small={small}; instances={} worlds={} servers={} versions={})",
            sizes.instances, sizes.worlds, sizes.servers, sizes.versions
        );
        for p in &phases {
            let st = stats(&p.samples);
            println!(
                "{:>26}: median {:>10.2}, MAD {:>10.2}, MAD/median {:>6.2}%",
                p.name,
                st["median"].as_f64().unwrap(),
                st["mad"].as_f64().unwrap(),
                st["mad_over_median"].as_f64().unwrap_or(f64::NAN) * 100.0,
            );
        }
        println!("output_hash: {output_hash} (verified: {verified})");
    }

    if !keep_fixture {
        // Delete only a directory this run created and marked (see `root`
        // above); anything else is left alone with a warning.
        if fixture
            .root
            .join(".launcher-startup-bench-fixture")
            .is_file()
        {
            let _ = std::fs::remove_dir_all(&fixture.root);
        } else {
            eprintln!(
                "launcher_startup_bench: not deleting {} (marker missing)",
                fixture.root.display()
            );
        }
    }

    if verified {
        std::process::ExitCode::SUCCESS
    } else {
        eprintln!("launcher_startup_bench: output hash changed across repeats");
        std::process::ExitCode::FAILURE
    }
}
