//! Deterministic in-process bench for the launcher update-check path (Phase 0, bench-only):
//! `cargo run --release --manifest-path launcher/Cargo.toml --example launcher_update_bench -- --json --repeats 7`
//! (`--small` shrinks every fixture for callgrind). All fixtures are generated in-code from a
//! fixed seed: no network, no wall clock, no user dirs.
//!
//! Phases timed on the large fixture: GitHub-style releases JSON parse, signed-dist
//! `Releases` parse (`horizon_release_sign::dist`), version-sort, per-platform asset
//! filtering, latest/stable/launcher selection, serialization of the selection, and the
//! GitHub-mods update check. A canonical pass over every scenario feeds a deterministic
//! (FNV-1a) output hash; the process exits non-zero if the hash differs across repeats.
//!
//! Known reachability gaps (bench through the public API instead): `backend`'s
//! `game_releases_with`/`parse_releases`/`launcher_releases_in` and
//! `release_selection::by_tag` are private and their modules are not re-exported, and
//! `mods_project.rs` is a binary-crate UI module (also being edited by an open PR), so the
//! bench builds `Release` values from the public primitives those functions use
//! (`Tag::file`, `dist::fill`, `nightly::version_of`, `compare_versions`) and times the
//! public selectors on them. The fixture platform is pinned to `PLATFORMS[0]`
//! (linux/x86_64) so results do not depend on the host.

use horizon_launcher::backend::{self, InstallCause, Release, PLATFORMS};
use horizon_launcher::{github_mods, nightly};
use horizon_release_sign::dist::{self, Releases};
use serde_json::{json, Value};
use std::hint::black_box;
use std::time::Instant;

const SEED: u64 = 0x5eed_1a2b_3c4d;
const PRIMARY: usize = 0; // PLATFORMS[PRIMARY]: linux/x86_64 game + launcher assets.

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn hex(&mut self, len: usize) -> String {
        const H: &[u8; 16] = b"0123456789abcdef";
        (0..len)
            .map(|_| H[(self.next() & 0xf) as usize] as char)
            .collect()
    }
    fn size(&mut self) -> u64 {
        1_000_000 + self.below(480_000_000)
    }
}

#[derive(Clone)]
struct Spec {
    tag: String,
    title: String,
    assets: Vec<(String, String, u64)>, // name, sha256, size
    prerelease: bool,
}

fn spec(rng: &mut Rng, tag: String, title: String, names: &[String], prerelease: bool) -> Spec {
    Spec {
        tag,
        title,
        assets: names
            .iter()
            .map(|n| (n.clone(), rng.hex(64), rng.size()))
            .collect(),
        prerelease,
    }
}

fn game_asset_names(include_primary: bool, extra_unknown: usize) -> Vec<String> {
    let mut names: Vec<String> = PLATFORMS.iter().map(|p| p.2.to_owned()).collect();
    if !include_primary {
        names.retain(|n| Some(n.as_str()) != Some(PLATFORMS[PRIMARY].2));
    }
    names.push("SHA256SUMS".into());
    names.push("SHA256SUMS.v2.sig".into());
    names.push("SHA256SUMS.sig".into());
    for i in 0..extra_unknown {
        names.push(format!(
            "horizon-future-asset-{i}-{:x}",
            (extra_unknown * 4099 + i * 131) % (1 << 20)
        ));
    }
    // Rotate deterministically so the wanted asset is not always first (Tag::file scans).
    if names.len() > 1 {
        let k = (names.len() * 7 + 3) % names.len();
        names.rotate_left(k);
    }
    names
}

fn launcher_asset_names(include_primary: bool) -> Vec<String> {
    let mut names: Vec<String> = PLATFORMS.iter().map(|p| p.3.to_owned()).collect();
    if !include_primary {
        names.retain(|n| Some(n.as_str()) != Some(PLATFORMS[PRIMARY].3));
    }
    names.push("SHA256SUMS".into());
    names.push("SHA256SUMS.v2.sig".into());
    let k = (names.len() * 7 + 3) % names.len();
    names.rotate_left(k);
    names
}

fn large_specs(rng: &mut Rng, n: usize) -> Vec<Spec> {
    let mut specs = Vec::with_capacity(n + 6);
    for i in 0..n as u64 {
        let with_primary = i % 7 != 6; // every 7th tag offers no build for this platform
        match i % 10 {
            0 => {
                let (mo, day) = (1 + i % 12, 1 + i % 28);
                let commit = rng.hex(7);
                let tag = format!("nightly-2026-{mo:02}-{day:02}-{commit}");
                let title = format!("Nightly 2026-{mo:02}-{day:02} · {commit}");
                specs.push(spec(
                    rng,
                    tag,
                    title,
                    &game_asset_names(with_primary, 3),
                    true,
                ));
            }
            1 => specs.push(spec(
                rng,
                // Three components: a two-component tag lands in the legacy Before02
                // ordering and always compares below the source-build `launcher@0.2.0`.
                format!("launcher@0.2.{i}"),
                format!("Launcher 0.2.{i}"),
                &launcher_asset_names(with_primary),
                false,
            )),
            2 => {
                let commit = rng.hex(7);
                let names = vec![
                    format!("horizon-sdk-{commit}.tar.gz"),
                    "surface.json".into(),
                    format!("horizon-sdk-api-{commit}.tar.gz"),
                    "horizon-weird-codec.tar.zst".into(),
                ];
                specs.push(spec(
                    rng,
                    format!("sdk-{commit}"),
                    "sdk".into(),
                    &names,
                    false,
                ));
            }
            3 => specs.push(spec(
                rng,
                format!("v0.3.0-rc.{}.1", i % 5),
                format!("Horizon 0.3.0 rc{}", i % 5),
                &game_asset_names(with_primary, 1),
                true,
            )),
            4 => specs.push(spec(
                rng,
                format!("v2026.10.{}.{}", 1 + i % 28, i % 9),
                format!("Horizon 2026.10.{}", i % 28),
                &game_asset_names(with_primary, 0),
                false,
            )),
            5 => specs.push(spec(
                rng,
                format!("horizon-mixins@{}.0", i),
                "mixins tool".into(),
                &["horizon-mixins.jar".to_owned(), "SHA256SUMS".into()],
                false,
            )),
            _ => specs.push(spec(
                rng,
                format!("v0.2.{}", 100 + i),
                format!("Horizon 0.2.{}", 100 + i),
                &game_asset_names(with_primary, 2),
                false,
            )),
        }
    }
    // Deliberate ties: equal-comparing versions, duplicate tags, same-day nightlies.
    for (tag, size_pad) in [
        ("v1.2.3", 0u64),
        ("v1.2.3", 1),
        ("v1.2", 2),
        ("v1.2.0", 3),
        ("v1.2.3.0", 4),
    ] {
        let _ = size_pad;
        specs.push(spec(
            rng,
            tag.into(),
            format!("Horizon {tag} (tie)"),
            &game_asset_names(true, 0),
            false,
        ));
    }
    specs
}

fn huge_specs(rng: &mut Rng, assets_each: usize) -> Vec<Spec> {
    (0..6)
        .map(|i| {
            let mut names: Vec<String> = (0..assets_each)
                .map(|j| format!("filler-{j}.dat"))
                .collect();
            if i % 2 == 0 {
                names.push(PLATFORMS[PRIMARY].2.to_owned()); // wanted asset last: worst scan
            }
            spec(
                rng,
                format!("v0.4.{i}"),
                format!("Horizon 0.4.{i}"),
                &names,
                false,
            )
        })
        .collect()
}

fn tied_specs(rng: &mut Rng) -> Vec<Spec> {
    let mut specs = Vec::new();
    for tag in ["v1.2.3", "v1.2.3", "v1.2", "v1.2.0", "v1.2.3.0"] {
        specs.push(spec(
            rng,
            tag.into(),
            format!("Horizon {tag}"),
            &game_asset_names(true, 0),
            false,
        ));
    }
    for commit in ["aaaaaaa", "bbbbbbb", "aaaaaaa"] {
        specs.push(spec(
            rng,
            format!("nightly-2026-11-10-{commit}"),
            format!("Nightly 2026-11-10 · {commit}"),
            &game_asset_names(true, 0),
            true,
        ));
    }
    for _ in 0..2 {
        specs.push(spec(
            rng,
            "launcher@0.2.5".into(),
            "Launcher 0.2.5".into(),
            &launcher_asset_names(true),
            false,
        ));
    }
    specs
}

fn nightlies_no_primary_specs(rng: &mut Rng) -> Vec<Spec> {
    let mut specs = Vec::new();
    for i in 0..8u64 {
        let commit = rng.hex(7);
        // Nightlies with no build for the pinned platform (all prerelease), plus rc
        // tags, which production leaves installable (`prerelease: false`).
        let mut names: Vec<String> = PLATFORMS
            .iter()
            .map(|p| p.2.to_owned())
            .filter(|n| n != PLATFORMS[PRIMARY].2)
            .collect();
        names.push("SHA256SUMS".into());
        specs.push(spec(
            rng,
            format!("nightly-2026-12-{:02}-{commit}", 1 + i),
            format!("Nightly 2026-12-{:02} · {commit}", 1 + i),
            &names,
            true,
        ));
    }
    for i in 0..4u64 {
        specs.push(spec(
            rng,
            format!("v0.3.0-rc.{i}"),
            format!("Horizon 0.3.0 rc{i}"),
            &game_asset_names(true, 0),
            true,
        ));
    }
    specs
}

fn unknown_specs(rng: &mut Rng) -> Vec<Spec> {
    let names = |salt: u64| {
        vec![
            "horizon-futureos-x86_64.tar.gz".to_owned(),
            "horizon-sdk-9999999.tar.zst".to_owned(),
            "horizon-linux-x86_64.tar.gz.sha256".to_owned(),
            format!("blob-{:x}.bin", salt.wrapping_mul(0x2545_f491)),
        ]
    };
    vec![
        spec(
            rng,
            "v9.9.9".into(),
            "Future 9.9.9".into(),
            &names(1),
            false,
        ),
        spec(rng, "sdk-9999999".into(), "sdk".into(), &names(2), false),
        spec(
            rng,
            "launcher@0.9.9".into(),
            "Future launcher".into(),
            &names(3),
            false,
        ),
        spec(
            rng,
            "nightly-2027-01-01-ccccccc".into(),
            "Nightly 2027-01-01 · ccccccc".into(),
            &names(4),
            true,
        ),
    ]
}

struct Fixture {
    name: &'static str,
    github_json: String,
    dist_json: String,
    dist: Releases,
    game: Vec<Release>,
    launcher: Vec<Release>,
    installed: Vec<String>,
    github_assets: usize,
}

/// Builds the untimed fixture: JSON texts, the parsed dist list, and `Release` values built
/// from the public primitives `parse_releases`/`game_releases_with` use (see module docs).
fn build_releases(dist: &Releases, asset_name: &str, game: bool) -> Vec<Release> {
    let keep = |tag: &str| {
        if game {
            backend::is_game_tag(tag) || horizon_release_sign::is_nightly(tag)
        } else {
            backend::launcher_version(tag).is_some()
        }
    };
    let mut out: Vec<Release> = dist
        .tags
        .iter()
        .filter(|t| keep(&t.tag))
        .map(|t| Release {
            tag: t.tag.clone(),
            name: t.title.clone(),
            body: String::new(),
            date: nightly::date_of(&t.tag).unwrap_or_default().to_owned(),
            time: String::new(),
            asset: t.file(asset_name).and_then(|f| {
                let base = dist.bases.first()?;
                Some((dist::fill(base, &t.tag, &f.name), f.size))
            }),
            prerelease: false,
            nightly: None,
            minecraft: None,
        })
        .collect();
    out.sort_by(|a, b| backend::compare_versions(&b.tag, &a.tag));
    if game {
        for r in &mut out {
            if horizon_release_sign::is_nightly(&r.tag) {
                let version = nightly::version_of(r);
                r.nightly = Some(std::mem::replace(&mut r.tag, version));
            }
        }
        let rank = |r: &Release| {
            let tag = r.nightly.as_deref().unwrap_or(&r.tag);
            dist.tags.iter().position(|t| t.tag == tag)
        };
        out.sort_by(|a, b| {
            backend::compare_versions(&b.tag, &a.tag).then_with(|| rank(a).cmp(&rank(b)))
        });
        let mut current = true;
        for r in out.iter_mut().filter(|r| r.nightly.is_some()) {
            r.prerelease = r.asset.is_none() || !std::mem::take(&mut current);
        }
        // Production sets no other prerelease flags: `parse_releases` leaves
        // non-nightly releases (including `-rc.` tags) at `prerelease: false`.
    }
    out
}

fn build_fixture(name: &'static str, specs: Vec<Spec>, installed: Vec<String>) -> Fixture {
    let github: Vec<Value> = specs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            json!({
                "tag_name": s.tag,
                "name": s.title,
                "draft": false,
                "prerelease": s.prerelease,
                "published_at": format!("2026-{:02}-{:02}T12:00:00Z", 1 + i % 12, 1 + i % 28),
                "assets": s.assets.iter().map(|(n, sha, size)| json!({
                    "name": n,
                    "size": size,
                    "digest": format!("sha256:{sha}"),
                    "content_type": "application/octet-stream",
                    "browser_download_url": format!("https://example.invalid/dl/{}/{n}", s.tag),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let dist_value = json!({
        "tags": specs.iter().map(|s| json!({
            "tag": s.tag,
            "title": s.title,
            "sums": "0".repeat(64),
            "files": s.assets.iter().map(|(n, sha, size)| json!({
                "name": n, "sha256": sha, "size": size,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "objects": {},
        "links": null,
        "bases": ["https://dl.example/{tag}/{file}"],
    });
    let dist: Releases = serde_json::from_value(dist_value.clone()).expect("dist fixture parses");
    Fixture {
        name,
        github_json: serde_json::to_string(&github).unwrap(),
        dist_json: serde_json::to_string(&dist_value).unwrap(),
        github_assets: specs.iter().map(|s| s.assets.len()).sum(),
        game: build_releases(&dist, PLATFORMS[PRIMARY].2, true),
        launcher: build_releases(&dist, PLATFORMS[PRIMARY].3, false),
        dist,
        installed,
    }
}

struct Summary {
    json: Value,
    hash_input: String,
}

fn tag_of(r: &Option<Release>) -> Value {
    r.as_ref().map_or(Value::Null, |r| json!(r.tag))
}
fn tags_of(rs: &[Release]) -> Vec<String> {
    rs.iter().map(|r| r.tag.clone()).collect()
}

fn canonical(f: &Fixture, mods_updates: &[String]) -> Summary {
    let mut sorted: Vec<&str> = f.dist.tags.iter().map(|t| t.tag.as_str()).collect();
    sorted.sort_by(|a, b| backend::compare_versions(b, a));
    let mut asset_hits = Vec::new();
    for (_, _, game_asset, launcher_asset) in PLATFORMS {
        let (mut gh, mut gs, mut lh) = (0u64, 0u64, 0u64);
        for t in &f.dist.tags {
            if let Some(file) = t.file(game_asset) {
                gh += 1;
                gs += file.size;
            }
            if t.file(launcher_asset).is_some() {
                lh += 1;
            }
        }
        asset_hits.push(json!({"game_hits": gh, "game_bytes": gs, "launcher_hits": lh}));
    }
    let installable = backend::installable_updates(&f.game);
    let serialized = serde_json::to_vec(&installable).unwrap();
    let stable = nightly::stable_builds(&f.game);
    let selected = f.installed.first().map(String::as_str);
    let after_update = backend::select_after_update(selected, &f.installed);
    let newest_installed = f
        .installed
        .first()
        .cloned()
        .unwrap_or_else(|| "v0.0.0".into());
    let before: Vec<String> = f.installed.iter().skip(1).cloned().collect();
    let selection = backend::selection_after_install(
        selected,
        selected,
        &newest_installed,
        &before,
        &f.installed,
        InstallCause {
            update: true,
            instance: None,
        },
    );
    let launcher_sorted: Vec<String> = {
        let mut t: Vec<&str> = f
            .dist
            .tags
            .iter()
            .map(|t| t.tag.as_str())
            .filter(|t| backend::launcher_version(t).is_some())
            .collect();
        t.sort_by(|a, b| backend::compare_launcher_versions(b, a));
        t.iter().map(|s| s.to_string()).collect()
    };
    let mut hash_input = format!(
        "{}|tags={}|github_assets={}|sorted={}|launcher_sorted={}|hits={}|latest={}|installable={}|stable={}|stable_target={}|horizon={}|launcher_update={}|after={:?}|selection={:?}|mods_updates={}|ser_len={}|",
        f.name,
        f.dist.tags.len(),
        f.github_assets,
        sorted.join(","),
        launcher_sorted.join(","),
        asset_hits
            .iter()
            .map(|h| format!("{}:{}:{}", h["game_hits"], h["game_bytes"], h["launcher_hits"]))
            .collect::<Vec<_>>()
            .join(","),
        backend::latest(&f.game).map_or("", |r| &r.tag),
        tags_of(&installable).join(","),
        stable.iter().map(|s| s.tag.clone()).collect::<Vec<_>>().join(","),
        nightly::stable_target(&f.game).as_ref().map_or("", |r| r.tag.as_str()),
        tag_of(&backend::horizon_update(&f.game, &f.installed)),
        tag_of(&backend::launcher_update(&f.launcher)),
        after_update,
        selection,
        mods_updates.join(","),
        serialized.len(),
    );
    // The serialized selection bytes themselves are part of the output identity.
    hash_input.push_str(&String::from_utf8_lossy(&serialized));
    Summary {
        hash_input,
        json: json!({
            "name": f.name,
            "dist_tags": f.dist.tags.len(),
            "github_assets": f.github_assets,
            "game_releases": f.game.len(),
            "launcher_releases": f.launcher.len(),
            "sorted_head": sorted.iter().take(5).copied().collect::<Vec<_>>(),
            "sorted_tail": sorted.iter().rev().take(3).copied().collect::<Vec<_>>(),
            "asset_hits": asset_hits,
            "latest": backend::latest(&f.game).map(|r| r.tag.clone()),
            "installable_count": installable.len(),
            "stable": stable.iter().map(|s| s.tag.clone()).collect::<Vec<_>>(),
            "stable_target": nightly::stable_target(&f.game).map(|r| r.tag.clone()),
            "horizon_update": backend::horizon_update(&f.game, &f.installed).map(|r| r.tag),
            "launcher_update": backend::launcher_update(&f.launcher).map(|r| r.tag),
            "select_after_update": after_update,
            "selection_after_install": selection,
        }),
    }
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= b as u64;
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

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
    for (d, &s) in scratch.iter_mut().zip(samples) {
        *d = (s - middle).abs();
    }
    let mad = median(&mut scratch);
    let ratio = if middle != 0.0 {
        Some(mad / middle.abs())
    } else if mad == 0.0 {
        Some(0.0)
    } else {
        None
    };
    json!({"samples": samples, "median": middle, "mad": mad, "mad_over_median": ratio})
}

struct ModsFixture {
    origins_json: String,
    resolved: Vec<github_mods::Resolved>,
}

fn mods_fixture(rng: &mut Rng, n: usize) -> ModsFixture {
    let mut origins = Vec::with_capacity(n);
    let mut resolved = Vec::with_capacity(n);
    for i in 0..n {
        let commit = rng.hex(40);
        let from_release = i % 2 == 0;
        let tag = from_release.then(|| format!("v1.{}.0", i % 7));
        origins.push(json!({
            "id": format!("mod-{i}"),
            "version": format!("1.{i}.0"),
            "owner": format!("owner{}", i % 5),
            "repo": format!("repo-{i}"),
            "tag": tag,
            "commit": commit,
            "sha256": rng.hex(64),
        }));
        resolved.push(github_mods::Resolved {
            owner: format!("owner{}", i % 5),
            repo: format!("repo-{i}"),
            tag: (i % 3 != 0).then(|| format!("v1.{}.1", i % 7)),
            commit: if i % 4 == 0 {
                rng.hex(40)
            } else {
                commit.clone()
            },
            assets: Vec::new(),
        });
    }
    ModsFixture {
        origins_json: serde_json::to_string(&origins).unwrap(),
        resolved,
    }
}

fn mods_updates(m: &ModsFixture) -> Vec<String> {
    let origins: Vec<github_mods::Origin> =
        serde_json::from_str(&m.origins_json).expect("origins parse");
    origins
        .iter()
        .zip(&m.resolved)
        .filter(|(o, r)| github_mods::is_update(o, r))
        .map(|(o, _)| o.id.clone())
        .collect()
}

fn main() {
    let mut json_out = false;
    let mut small = false;
    let mut repeats = 7usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json_out = true,
            "--small" => small = true,
            "--repeats" => {
                repeats = args
                    .next()
                    .and_then(|a| a.parse().ok())
                    .filter(|&n| n > 0)
                    .expect("--repeats requires a positive integer");
            }
            "--help" | "-h" => {
                println!("usage: launcher_update_bench [--json] [--repeats N] [--small]");
                return;
            }
            _ => {
                eprintln!("unknown argument {arg}");
                std::process::exit(2);
            }
        }
    }

    let large_n = if small { 20 } else { 200 };
    let huge_each = if small { 40 } else { 600 };
    let mods_n = if small { 6 } else { 48 };

    let mut rng = Rng(SEED);
    let large_specs = large_specs(&mut rng, large_n);
    let large_installed = vec![
        "nightly-2026-11-10-aaaaaaa".to_owned(),
        "v0.2.97".to_owned(),
        "v0.2.90".to_owned(),
    ];
    let fixtures = vec![
        build_fixture("large", large_specs, large_installed),
        build_fixture("empty", Vec::new(), Vec::new()),
        build_fixture(
            "nightlies_no_primary_rc_installable",
            nightlies_no_primary_specs(&mut rng),
            vec!["v0.2.97".into()],
        ),
        build_fixture(
            "huge_asset_lists",
            huge_specs(&mut rng, huge_each),
            vec!["v0.4.0".into()],
        ),
        build_fixture(
            "tied_versions",
            tied_specs(&mut rng),
            vec!["nightly-2026-11-10-aaaaaaa".into(), "v1.2.3".into()],
        ),
        build_fixture(
            "unknown_asset_kinds",
            unknown_specs(&mut rng),
            vec!["v0.2.97".into()],
        ),
    ];
    let large = &fixtures[0];
    let mods = mods_fixture(&mut Rng(SEED ^ 0x51ab), mods_n);

    // Timed phases on the large fixture. Inner iteration counts keep very fast phases
    // measurable; samples are ns/op. Canonical outputs are computed separately below.
    let phase_names = [
        "parse_github_json",
        "parse_dist_json",
        "version_sort",
        "asset_filter",
        "selection",
        "serialize_selection",
        "mods_update_check",
    ];
    let inner: [u64; 7] = [1, 1, 10, 1, 20, 5, 1];
    let mut samples: Vec<Vec<f64>> = vec![Vec::with_capacity(repeats); phase_names.len()];
    let installable_large = backend::installable_updates(&large.game);
    let mut hashes: Vec<String> = Vec::with_capacity(repeats);

    for _ in 0..repeats {
        // parse_github_json
        let t = Instant::now();
        let v: Value = serde_json::from_str(&large.github_json).unwrap();
        black_box(v.as_array().map(|a| a.len()));
        samples[0].push(t.elapsed().as_secs_f64() * 1e9 / inner[0] as f64);

        // parse_dist_json
        let t = Instant::now();
        let parsed: Releases = serde_json::from_str(&large.dist_json).unwrap();
        black_box(parsed.tags.len());
        samples[1].push(t.elapsed().as_secs_f64() * 1e9 / inner[1] as f64);

        // version_sort (game order + launcher-tag order, the production comparators)
        let t = Instant::now();
        for _ in 0..inner[2] {
            let mut tags: Vec<&str> = large.dist.tags.iter().map(|x| x.tag.as_str()).collect();
            tags.sort_by(|a, b| backend::compare_versions(b, a));
            black_box(tags.first());
            let mut ltags: Vec<&str> = large
                .dist
                .tags
                .iter()
                .map(|x| x.tag.as_str())
                .filter(|x| backend::launcher_version(x).is_some())
                .collect();
            ltags.sort_by(|a, b| backend::compare_launcher_versions(b, a));
            black_box(ltags.first());
        }
        samples[2].push(t.elapsed().as_secs_f64() * 1e9 / inner[2] as f64);

        // asset_filter: Tag::file per platform per tag (the parse_releases lookup).
        let t = Instant::now();
        for _ in 0..inner[3] {
            let mut hits = 0u64;
            for tag in &large.dist.tags {
                for p in PLATFORMS {
                    if let Some(f) = tag.file(p.2) {
                        hits += f.size;
                    }
                    if let Some(f) = tag.file(p.3) {
                        hits += f.size;
                    }
                }
            }
            black_box(hits);
        }
        samples[3].push(t.elapsed().as_secs_f64() * 1e9 / inner[3] as f64);

        // selection: every public selector on the large fixture + mods is_update.
        let t = Instant::now();
        for _ in 0..inner[4] {
            black_box(backend::latest(&large.game).map(|r| r.tag.as_str()));
            black_box(backend::installable_updates(&large.game).len());
            black_box(backend::horizon_update(&large.game, &large.installed).map(|r| r.tag));
            black_box(backend::launcher_update(&large.launcher).map(|r| r.tag));
            black_box(nightly::stable_builds(&large.game).len());
            black_box(nightly::stable_target(&large.game).map(|r| r.tag));
            black_box(backend::select_after_update(
                large.installed.first().map(String::as_str),
                &large.installed,
            ));
            black_box(backend::selection_after_install(
                large.installed.first().map(String::as_str),
                large.installed.first().map(String::as_str),
                &large.installed[0],
                &large.installed[1..],
                &large.installed,
                InstallCause {
                    update: true,
                    instance: None,
                },
            ));
        }
        samples[4].push(t.elapsed().as_secs_f64() * 1e9 / inner[4] as f64);

        // serialize_selection
        let t = Instant::now();
        for _ in 0..inner[5] {
            black_box(serde_json::to_string(&installable_large).unwrap().len());
        }
        samples[5].push(t.elapsed().as_secs_f64() * 1e9 / inner[5] as f64);

        // mods_update_check: parse origins JSON + is_update against resolved.
        let t = Instant::now();
        for _ in 0..inner[6] {
            black_box(mods_updates(&mods).len());
        }
        samples[6].push(t.elapsed().as_secs_f64() * 1e9 / inner[6] as f64);

        // Canonical pass over every scenario -> output hash for this repeat.
        let updates = mods_updates(&mods);
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for f in &fixtures {
            let s = canonical(f, &updates);
            fnv(&mut hash, s.hash_input.as_bytes());
        }
        fnv(&mut hash, updates.join(",").as_bytes());
        hashes.push(format!("{hash:016x}"));
    }

    let stable_hash = hashes.iter().all(|h| h == &hashes[0]);
    let updates = mods_updates(&mods);
    let summaries: Vec<Value> = fixtures
        .iter()
        .map(|f| canonical(f, &updates).json)
        .collect();
    let phases: serde_json::Map<String, Value> = phase_names
        .iter()
        .zip(&samples)
        .map(|(name, s)| (name.to_string(), stats(s)))
        .collect();

    let report = json!({
        "benchmark": "launcher_update",
        "unit": "ns/op",
        "small": small,
        "repeats": repeats,
        "inner_iterations": phase_names.iter().zip(inner).map(|(n, i)| (n.to_string(), json!(i))).collect::<serde_json::Map<_, _>>(),
        "output_hash": hashes[0],
        "repeat_hashes": hashes,
        "hash_stable_across_repeats": stable_hash,
        "fixture": {
            "seed": format!("{SEED:#x}"),
            "pinned_platform": PLATFORMS[PRIMARY],
            "large_tags": large_n + 5,
            "huge_assets_each": huge_each,
            "mods_origins": mods_n,
            "scenarios": fixtures.iter().map(|f| f.name).collect::<Vec<_>>(),
        },
        "phases": phases,
        "scenarios": summaries,
        "mods": {"origins": mods_n, "updates": updates.len(), "update_ids": updates},
        "notes": [
            "game_releases_with/parse_releases/by_tag are private (backend.rs/release_selection.rs modules not re-exported); Release values are built from public primitives and public selectors are timed.",
            "mods_project.rs is binary-crate UI (open PR edits it); mods coverage uses public github_mods Origin/Resolved/is_update instead.",
            "Fixture platform pinned to PLATFORMS[0] (linux/x86_64); production uses the host platform.",
        ],
    });

    if json_out {
        println!("{report}");
    } else {
        println!("Launcher update-check baseline (ns/op; {repeats} repeats; small={small})");
        for (name, s) in phase_names.iter().zip(&samples) {
            let st = stats(s);
            println!(
                "{name:>22}: median {:.2}, MAD {:.2}, MAD/median {:.2}%",
                st["median"].as_f64().unwrap(),
                st["mad"].as_f64().unwrap(),
                st["mad_over_median"].as_f64().unwrap_or(0.0) * 100.0,
            );
        }
        println!(
            "output_hash: {} (stable across repeats: {stable_hash})",
            hashes[0]
        );
        for s in &summaries {
            println!(
                "{}: tags={} latest={:?} horizon_update={:?} launcher_update={:?} installable={}",
                s["name"],
                s["dist_tags"],
                s["latest"],
                s["horizon_update"],
                s["launcher_update"],
                s["installable_count"],
            );
        }
        println!("mods: {} origins, {} updates", mods_n, updates.len());
    }

    if !stable_hash {
        eprintln!("output hash differs across repeats: {hashes:?}");
        std::process::exit(1);
    }
}
