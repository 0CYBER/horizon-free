//! Baseline and cache probe for the scoreboard sidebar rebuild (#32384): the
//! per-rebuild cost of the production functions `sidebar_contents` +
//! `sidebar_draws` on a representative board (15 visible rows, 200 hidden
//! `#` holders, team prefix/suffix/colour, blank and styled number formats,
//! legacy `§` codes). Counting global allocator deltas + wall time per rep,
//! split between the contents (text build) half and the draws (shape/emit)
//! half, plus an FNV-1a fold of the draws' Debug representation as a
//! determinism guard (identical on every rep and every build; matching folds
//! support draw-sequence equivalence, not pixel-identical frames). The font
//! is a synthetic metrics-only space-provider font, so the probe needs no
//! game resources; it understates real glyph shaping in the draws half.
//!
//! `--cache` measures the shipping `SidebarCache` path instead: hit frames
//! (board unchanged) and a churn control that mutates one shown score per rep
//! so every call misses. The churn control keeps the visible output unchanged
//! (Player00 keeps its blank format and the first row), so it bounds the
//! rebuild-plus-validation cost of a miss rather than a worst-case re-render.
//! Objective selection, hook dispatch, settings lookup and painting live in
//! the game crate and are outside this probe's scope.
//!
//! `cargo run --release -p horizon-client-render --example sidebar_rebuild_probe [-- --reps N] [--json] [--cache]`

use horizon_assets::resource_source::Resource;
use horizon_client_render::font::Font;
use horizon_client_render::hud_overlays::{SidebarCache, sidebar_contents, sidebar_draws};
use horizon_client_render::resource_source::ResourceSource;
use horizon_client_render::scoreboard::{
    CollisionRule, NumberFormat, Objective, RenderType, Scoreboard, Visibility,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A metrics font whose advances vary per character (same construction as
/// `font_layout_bench`: a `§` code costs one space advance when drawn).
fn synthetic_font() -> Font {
    let mut advances = serde_json::Map::new();
    for (lo, hi) in [
        (0x20u32, 0x7eu32),
        (0x590, 0x5ff),
        (0x600, 0x6ff),
        (0xfb50, 0xfeff),
    ] {
        for cp in lo..=hi {
            let c = char::from_u32(cp).unwrap();
            advances.insert(c.to_string(), serde_json::json!(4.0 + (cp % 7) as f64));
        }
    }
    advances.insert("§".into(), serde_json::json!(4.0));
    let advances = serde_json::Value::Object(advances).to_string();
    let def = format!(r#"{{"providers":[{{"type":"space","advances":{advances}}}]}}"#);
    let mut files = BTreeMap::new();
    files.insert(
        "assets/minecraft/font/default.json".to_string(),
        Resource::bytes(def.into_bytes()),
    );
    Font::metrics(&ResourceSource::indexed(files))
}

/// The representative board: one sidebar objective, 15 visible holders
/// (some with display names, blank/styled formats, team membership) and 200
/// hidden `#` holders so the O(H) holder scan is exercised.
fn build_board() -> Scoreboard {
    let mut board = Scoreboard::default();
    assert!(board.add_objective(
        "sidebar",
        "dummy",
        serde_json::json!({"text": "§lSkills §7Board"}),
        RenderType::Integer,
        false,
        None,
    ));
    for i in 0..15u32 {
        let owner = format!("Player{i:02}");
        let score = board.score_mut(&owner, "sidebar");
        score.value = 1000 - (i as i32) * 37;
        score.locked = false;
        if i % 3 == 0 {
            score.display = Some(serde_json::json!({"text": format!("§bNick{i}")}));
        }
        if i % 4 == 0 {
            score.number_format = Some(NumberFormat::Blank);
        } else if i % 4 == 1 {
            score.number_format = Some(NumberFormat::Styled(
                serde_json::json!({"color": "gold", "bold": true}),
            ));
        }
    }
    for i in 0..200u32 {
        board.score_mut(&format!("#hidden{i:03}"), "sidebar").value = i as i32;
    }
    {
        let team = board.add_team("red");
        team.display_name = serde_json::json!({"text": "Red"});
        team.color = Some("red".to_string());
        team.prefix = serde_json::json!({"text": "§c[R] "});
        team.suffix = serde_json::json!({"text": " §7x"});
        team.allow_friendly_fire = false;
        team.see_friendly_invisibles = false;
        team.nametag_visibility = Visibility::Always;
        team.death_message_visibility = Visibility::HideForOtherTeams;
        team.collision_rule = CollisionRule::PushOwnTeam;
    }
    for i in 0..5u32 {
        assert!(board.add_to_team(&format!("Player{i:02}"), "red"));
    }
    board
}

fn fnv(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
}

fn median(v: &[Duration]) -> Duration {
    let mut sorted = v.to_vec();
    sorted.sort_unstable();
    sorted[sorted.len() / 2]
}

fn mean(v: &[Duration]) -> Duration {
    v.iter().copied().sum::<Duration>() / v.len() as u32
}

/// The matched "after" arm: the shipping `SidebarCache` path. Hit frames keep
/// the board unchanged; the churn control mutates one shown score per rep so
/// every call misses, bounding the non-regression cost of a miss. The hit
/// fold must equal the uncached baseline fold (matching Debug representations).
fn measure_cache(board: &Scoreboard, objective: &Objective, font: &Font, reps: usize, json: bool) {
    const BACKGROUND: u32 = 0xC0000000;
    const HEADER: u32 = 0x40000000;
    const LANG: u64 = 1;
    let mut cache = SidebarCache::default();
    let first = cache.draws(board, objective, font, 854, 480, BACKGROUND, HEADER, LANG);
    let mut hit_times = Vec::with_capacity(reps);
    let mut hit_allocs = Vec::with_capacity(reps);
    let mut hash = 0xcbf29ce484222325u64;
    for _ in 0..reps {
        let a0 = ALLOCS.load(Ordering::Relaxed);
        let t0 = Instant::now();
        let draws = cache.draws(board, objective, font, 854, 480, BACKGROUND, HEADER, LANG);
        hit_times.push(t0.elapsed());
        hit_allocs.push(ALLOCS.load(Ordering::Relaxed) - a0);
        fnv(&mut hash, format!("{draws:?}").as_bytes());
    }
    let same_arc = std::sync::Arc::ptr_eq(
        &first,
        &cache.draws(board, objective, font, 854, 480, BACKGROUND, HEADER, LANG),
    );
    // Churn control: one shown score changes every rep, so every call misses.
    let mut churn_board = build_board();
    let mut churn = SidebarCache::default();
    let mut miss_times = Vec::with_capacity(reps);
    let mut miss_allocs = Vec::with_capacity(reps);
    for i in 0..reps {
        churn_board.score_mut("Player00", "sidebar").value = 1000 + i as i32;
        let objective = churn_board.objective("sidebar").expect("sidebar objective");
        let a0 = ALLOCS.load(Ordering::Relaxed);
        let t0 = Instant::now();
        let _ = churn.draws(
            &churn_board,
            objective,
            font,
            854,
            480,
            BACKGROUND,
            HEADER,
            LANG,
        );
        miss_times.push(t0.elapsed());
        miss_allocs.push(ALLOCS.load(Ordering::Relaxed) - a0);
    }
    let hit_allocs_mean = hit_allocs.iter().sum::<u64>() as f64 / reps as f64;
    let miss_allocs_mean = miss_allocs.iter().sum::<u64>() as f64 / reps as f64;
    if json {
        println!(
            "{{\"mode\":\"cache\",\"reps\":{reps},\"hit_median_ns\":{},\"hit_mean_ns\":{},\"hit_allocs_per_rep\":{hit_allocs_mean:.1},\"miss_median_ns\":{},\"miss_mean_ns\":{},\"miss_allocs_per_rep\":{miss_allocs_mean:.1},\"same_arc\":{same_arc},\"fnv\":\"{hash:016x}\"}}",
            median(&hit_times).as_nanos(),
            mean(&hit_times).as_nanos(),
            median(&miss_times).as_nanos(),
            mean(&miss_times).as_nanos(),
        );
    } else {
        println!(
            "cache: hit median={:?} mean={:?} allocs/rep={hit_allocs_mean:.1} | miss(churn) median={:?} mean={:?} allocs/rep={miss_allocs_mean:.1} | same_arc={same_arc} fnv={hash:016x}",
            median(&hit_times),
            mean(&hit_times),
            median(&miss_times),
            mean(&miss_times),
        );
    }
}

fn main() {
    let mut reps = 2000usize;
    let mut json = false;
    let mut cache_mode = false;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--reps" => {
                reps = args[i + 1].parse().expect("--reps needs a number");
                i += 1;
            }
            "--json" => json = true,
            "--cache" => cache_mode = true,
            other => panic!("unknown arg {other}"),
        }
        i += 1;
    }

    let board = build_board();
    let objective = board.objective("sidebar").expect("sidebar objective");
    let font = synthetic_font();
    const BACKGROUND: u32 = 0xC0000000;
    const HEADER: u32 = 0x40000000;

    // Warm-up: lazy statics and one-time caches must not land in the deltas.
    for _ in 0..64 {
        let contents = sidebar_contents(&board, objective);
        let _ = sidebar_draws(854, 480, contents, &font, BACKGROUND, HEADER);
    }

    if cache_mode {
        measure_cache(&board, objective, &font, reps, json);
        return;
    }

    let mut contents_times = Vec::with_capacity(reps);
    let mut draws_times = Vec::with_capacity(reps);
    let mut contents_allocs = Vec::with_capacity(reps);
    let mut draws_allocs = Vec::with_capacity(reps);
    let mut hash = 0xcbf29ce484222325u64;
    for _ in 0..reps {
        let a0 = ALLOCS.load(Ordering::Relaxed);
        let t0 = Instant::now();
        let contents = sidebar_contents(&board, objective);
        let t1 = Instant::now();
        let a_mid = ALLOCS.load(Ordering::Relaxed);
        let draws = sidebar_draws(854, 480, contents, &font, BACKGROUND, HEADER);
        let t2 = Instant::now();
        let a1 = ALLOCS.load(Ordering::Relaxed);
        contents_times.push(t1 - t0);
        draws_times.push(t2 - t1);
        contents_allocs.push(a_mid - a0);
        draws_allocs.push(a1 - a_mid);
        // Fold outside the timed regions; Debug is deterministic for these types.
        fnv(&mut hash, format!("{draws:?}").as_bytes());
    }

    let contents_allocs_mean = contents_allocs.iter().sum::<u64>() as f64 / reps as f64;
    let draws_allocs_mean = draws_allocs.iter().sum::<u64>() as f64 / reps as f64;
    let total: Vec<Duration> = contents_times
        .iter()
        .copied()
        .zip(draws_times.iter().copied())
        .map(|(a, b)| a + b)
        .collect();
    let total_median = median(&total);
    if json {
        println!(
            "{{\"reps\":{reps},\"contents_median_ns\":{},\"contents_mean_ns\":{},\"draws_median_ns\":{},\"draws_mean_ns\":{},\"total_median_ns\":{},\"contents_allocs_per_rep\":{contents_allocs_mean:.1},\"draws_allocs_per_rep\":{draws_allocs_mean:.1},\"fnv\":\"{hash:016x}\"}}",
            median(&contents_times).as_nanos(),
            mean(&contents_times).as_nanos(),
            median(&draws_times).as_nanos(),
            mean(&draws_times).as_nanos(),
            total_median.as_nanos(),
        );
    } else {
        println!(
            "reps={reps} contents: median={:?} mean={:?} allocs/rep={contents_allocs_mean:.1} | draws: median={:?} mean={:?} allocs/rep={draws_allocs_mean:.1} | total median={total_median:?} fnv={hash:016x}",
            median(&contents_times),
            mean(&contents_times),
            median(&draws_times),
            mean(&draws_times),
        );
    }
}
