//! A live server's anti-dupe store, counted and timed: what its ledger holds and what a checkpoint
//! of it costs the server thread (the snapshot copy) and the writer (encoding and publishing).
//!
//! ```sh
//! ANTIDUPE_STORE=/path/to/world cargo test -p horizon-antidupe --lib store_probe -- --nocapture
//! ```
//!
//! The world folder holds `horizon-antidupe/`; it is copied first, as the open writes. Does nothing
//! without `ANTIDUPE_STORE`.

use super::*;
use std::time::Instant;

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn place_kind(place: &PlaceKey) -> &'static str {
    match place {
        PlaceKey::Player(_) => "player",
        PlaceKey::Chunk(..) => "chunk",
        PlaceKey::EntityChunk(..) => "entity chunk",
        PlaceKey::Mod(_) => "mod",
        PlaceKey::Entity(_) => "entity",
        PlaceKey::Nested(_) => "nested",
    }
}

fn home_kind(home: &LocationKey) -> &'static str {
    match home {
        LocationKey::PlayerSlot(..) => "player slot",
        LocationKey::EnderChest(..) => "ender chest",
        LocationKey::Block(..) => "block",
        LocationKey::Entity(..) => "entity",
        LocationKey::Nested(..) => "nested",
    }
}

#[test]
fn a_live_store_counted_and_timed() {
    let Ok(store) = std::env::var("ANTIDUPE_STORE") else {
        return;
    };
    let scratch = std::env::temp_dir().join(format!("antidupe-store-probe-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    copy_dir(
        &Path::new(&store).join("horizon-antidupe"),
        &scratch.join("horizon-antidupe"),
    );
    let config = crate::parse_section(
        "[antidupe]\nenabled = true\ntrack = \"valuables\"\nmode = \"alert\"\ncheckpoint_mb = 32\nlog = \"\"\n",
    )
    .unwrap();
    let started = Instant::now();
    let ledger = Ledger::open(config.clone(), &scratch).unwrap();
    println!("open: {:?}", started.elapsed());
    let mut inner = ledger.inner.lock().unwrap();
    let state = &inner.state;
    let mut kinds = BTreeMap::<(bool, &str, &str, String), usize>::new();
    let mut items = BTreeMap::<(bool, Arc<str>), usize>::new();
    for (id, entry) in &state.active {
        let source = state
            .sources
            .get(id)
            .map_or_else(|| "none".to_owned(), |s| format!("{s:?}"));
        let missed = entry.missed();
        *kinds
            .entry((
                missed,
                place_kind(&entry.place),
                home_kind(&entry.home),
                source,
            ))
            .or_default() += 1;
        *items.entry((missed, entry.item.clone())).or_default() += 1;
    }
    let sealed_ids: usize = state.sealed_places.iter().map(|(_, s)| s.ids.len()).sum();
    println!(
        "active {} (missing {}), minted {}, sources {}, terminal {}, departed {}, held {}, \
         sealed places {} ({sealed_ids} ids), pending {}, homes {}",
        state.active.len(),
        state.active.values().filter(|e| e.missed()).count(),
        state.minted.len(),
        state.sources.len(),
        state.terminal.len(),
        state.departed.len(),
        state.held.len(),
        state.sealed_places.len(),
        state.pending_collisions.len(),
        state.homes.len(),
    );
    println!("missed, place, home, mint source: entries");
    for ((missed, place, home, source), n) in &kinds {
        println!("  {missed:5} {place:12} {home:11} {source:12} {n}");
    }
    let mut top: Vec<_> = items.into_iter().collect();
    top.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    println!("top items (missed, item): entries");
    for ((missed, item), n) in top.iter().take(15) {
        println!("  {missed:5} {item} {n}");
    }
    macro_rules! timed {
        ($($field:ident),*) => {$({
            let started = Instant::now();
            let copy = state.$field.clone();
            let copied = started.elapsed();
            drop(copy);
            println!("  copy of {}: {copied:?}", stringify!($field));
        })*};
    }
    timed!(
        held,
        active,
        minted,
        sources,
        terminal,
        departed,
        sealed_places,
        pending_collisions
    );
    for round in 0..3 {
        let started = Instant::now();
        let copy = state.for_checkpoint();
        let copied = started.elapsed();
        let started = Instant::now();
        drop(copy);
        println!(
            "round {round}: snapshot copy {copied:?}, drop {:?}",
            started.elapsed()
        );
    }
    // The sweep a save runs, an hour of ticks after the latest miss on record.
    let latest = (inner.state.active.values())
        .filter_map(|entry| entry.missing_since_tick.filter(|_| entry.missed()))
        .max()
        .unwrap_or(0);
    inner.last_tick = latest + LOST_AFTER;
    let (before, started) = (inner.state.active.len(), Instant::now());
    inner.retire_lost();
    println!(
        "retire_lost: active {before} -> {} (missing {}) in {:?}",
        inner.state.active.len(),
        inner.state.active.values().filter(|e| e.missed()).count(),
        started.elapsed()
    );
    let started = Instant::now();
    drop(inner.state.for_checkpoint());
    println!("snapshot copy after the sweep: {:?}", started.elapsed());
    inner.ship_with(true);
    let Inner { state, writer, .. } = &mut *inner;
    let (queued, whole) = writer.checkpoint_shadow(state, false).unwrap();
    println!("shadow checkpoint: enqueue {queued:?}, total (enqueue, encode, publish) {whole:?}");
    drop(inner);
    drop(ledger);
    let snapshot = scratch.join("horizon-antidupe/snapshot.bin");
    println!(
        "snapshot after the checkpoint: {} bytes",
        fs::metadata(&snapshot).unwrap().len()
    );
    let started = Instant::now();
    let reopened = Ledger::open(config, &scratch).unwrap();
    println!("reopen from it: {:?}", started.elapsed());
    drop(reopened);
    let _ = fs::remove_dir_all(&scratch);
}
