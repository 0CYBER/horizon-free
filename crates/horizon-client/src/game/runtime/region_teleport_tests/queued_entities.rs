//! An entity with items goes from chunk to chunk and from region to region (`save_together`) while chunks unload, saves of
//! every kind run and the writer is slow, fails or dies: it is in one stored record in the end, and never in two.
use super::*;
use horizon_client::chunk::Chunk;
use horizon_client::save::together::faults;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

type Key = (i32, i32);

/// The writer thread as the test wants it.
#[derive(Default)]
struct Disk {
    /// It stops before its next write until this is off.
    held: AtomicBool,
    /// Writes fail and take their time at random from this seed on; 0: they do not.
    seed: AtomicU64,
    /// So many writes of entities more, with 1 added, then none; 0: no end.
    left: AtomicU64,
}

fn random(state: &mut u64, below: u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 33) % below
}

impl Disk {
    /// The next `writes` writes of entities are done and none after them, as when the server dies there.
    fn stops_after(&self, writes: u64) {
        self.left.store(writes + 1, Ordering::Release);
    }
    fn goes_on(&self) {
        self.left.store(0, Ordering::Release);
    }
    fn is_over(&self) -> bool {
        let less = |left| (left > 1).then(|| left - 1);
        (self.left)
            .try_update(Ordering::AcqRel, Ordering::Acquire, less)
            .is_err_and(|left| left == 1)
    }
    fn below(root: &std::path::Path) -> Arc<Self> {
        let disk = Arc::new(Self::default());
        let this = disk.clone();
        let fault: faults::Fault = Arc::new(move |_, kind, _| {
            // One record that fails leaves the writer's own error set, as a broken disk does.
            if kind == faults::RECORD {
                return false;
            }
            if kind == "entities" && this.is_over() {
                return true;
            }
            // Not for ever, should the test fail meanwhile.
            let start = Instant::now();
            while this.held.load(Ordering::Acquire) && start.elapsed().as_secs() < 60 {
                std::thread::sleep(Duration::from_millis(1));
            }
            let was = this.seed.load(Ordering::Acquire);
            if was == 0 {
                return false;
            }
            let mut seed = was;
            let fails = random(&mut seed, 3) == 0;
            std::thread::sleep(Duration::from_micros(random(&mut seed, 4000)));
            // Another level's writer, or the end of the test, can have been faster.
            let _ = (this.seed).compare_exchange(was, seed, Ordering::AcqRel, Ordering::Relaxed);
            fails
        });
        faults::set(root, Some(fault));
        disk
    }
}

/// How often each chest cart is in the stored entity records of `chunks`.
fn stored_carts(w: &Game<'_>, chunks: &[Key]) -> BTreeMap<[i32; 4], usize> {
    stored(w, chunks, "minecraft:chest_minecart")
}

fn stored(w: &Game<'_>, chunks: &[Key], kind: &str) -> BTreeMap<[i32; 4], usize> {
    // Not through the game's own folder: that one also knows what is only queued.
    let disk = horizon_client::save::SaveDir::new(
        w.world_root.join("dimensions/minecraft/overworld"),
        horizon_client::save::LevelShape::OVERWORLD,
    );
    let mut found = BTreeMap::new();
    for &(x, z) in chunks {
        for tag in disk.load_entities(x, z) {
            if matches!(tag.get("id"), Some(horizon_core::nbt::Tag::String(id)) if *id == kind.into())
            {
                *found
                    .entry(horizon_client::entity_nbt::uuid(&tag).unwrap())
                    .or_default() += 1;
            }
        }
    }
    found
}

fn cart(w: &mut Game<'_>, uuid: [i32; 4]) -> Option<usize> {
    let of = |w: &mut Game<'_>, i: usize| w.uuid_for(w.carts[i].id);
    (0..w.carts.len()).find(|&i| of(w, i) == uuid)
}

fn put_cart(w: &mut Game<'_>, uuid: [i32; 4], to: Key) {
    let i = cart(w, uuid).unwrap();
    w.carts.update(i, |c| {
        c.position.x = f64::from(to.0 * 16 + 8);
        c.position.z = f64::from(to.1 * 16 + 8);
    });
}

fn new_cart(w: &mut Game<'_>, y: f64, at: Key) -> [i32; 4] {
    let before: Vec<u32> = w.carts.iter().map(|c| c.id).collect();
    let (x, z) = (at.0 * 16 + 8, at.1 * 16 + 8);
    let line = format!(
        "summon minecraft:chest_minecart {x} {y} {z} {{NoGravity:1b,Items:[{{Slot:0b,id:\"minecraft:diamond\",count:1}}]}}"
    );
    assert!(w.native_run_command_with_output(&line).success, "{line}");
    let id = (w.carts.iter().map(|c| c.id))
        .find(|id| !before.contains(id))
        .unwrap();
    w.uuid_for(id)
}

/// The chunk goes as when nobody is near it any more.
fn unload(w: &mut Game<'_>, key: Key) -> Arc<Chunk> {
    w.save_items_of(&[key]);
    let chunk = w.world.chunks.remove(&key).unwrap();
    w.unload_entities(std::slice::from_ref(&chunk));
    chunk
}

fn load(w: &mut Game<'_>, key: Key, chunk: Arc<Chunk>) {
    let entities = w.save.load_entities(key.0, key.1);
    w.world.chunks.insert(key, chunk);
    let entities = entities.into_iter().map(Into::into).collect();
    w.world.loaded_entities.push((key, entities));
    w.spawn_loaded_entities();
}

/// Saves until nothing is left to write, with a disk that works.
fn settled(w: &mut Game<'_>) {
    for _ in 0..40 {
        w.save_moved_items(|_, _, _| true);
        w.save.flush().unwrap();
        if w.save.settled() && !w.save.owes_records() && w.save.unwritten_entities().is_empty() {
            return;
        }
    }
    panic!(
        "something is never written: records {}, unwritten {:?}",
        w.save.owes_records(),
        w.save.unwritten_entities()
    );
}

/// Runs `test` in the region of Bravo, whose ground is `CHUNKS`, in two region files.
fn at_bravos(
    folder: &'static str,
    test: impl FnOnce(&mut Game<'_>, u32, f64, Arc<Disk>) + Send + 'static,
) {
    beside_alphas(folder, |game, conn, y, disk| {
        in_region(game, "Bravo", |w| test(w, conn, y, disk)).unwrap();
    });
}

/// As [`at_bravos`], with the whole server: Alpha has a region too.
fn beside_alphas(
    folder: &'static str,
    test: impl FnOnce(&mut Game<'_>, u32, f64, Arc<Disk>) + Send + 'static,
) {
    on_server_stack(move || {
        let mut resources = None;
        let (mut game, _bots, y) = regions_apart(&mut resources, folder, &["Alpha", "Bravo"]);
        until(&mut game, "Bravo's ground", 120, |g| {
            in_region(g, "Bravo", |w| {
                CHUNKS.iter().all(|key| w.world.chunks.contains_key(key))
            }) == Some(true)
        });
        let conn = guest_conn_in(&mut game, "Bravo");
        let root = game.world_root.clone();
        in_region(&mut game, "Bravo", |w| {
            assert!(
                w.native_run_command_with_output("difficulty peaceful")
                    .success
            );
            w.save_entities(true).unwrap();
        })
        .unwrap();
        test(&mut game, conn, y, Disk::below(&root));
        faults::set(&root, None);
    });
}

const CHUNKS: [Key; 6] = [
    (299, -1),
    (300, -1),
    (301, -1),
    (299, 0),
    (300, 0),
    (301, 0),
];
const A: Key = (301, 0);
const B: Key = (300, 0);

/// A cart rolls from A to B, and only one of the two unloads: it is in one record, wherever it went.
#[test]
#[ignore = "daily"]
fn a_cart_that_rolled_to_another_chunk_is_stored_once_when_one_of_them_unloads() {
    at_bravos("queued-unload", |w, _, y, disk| {
        for unloads in [A, B] {
            let uuid = new_cart(w, y, A);
            w.save_entities(true).unwrap();
            assert_eq!(stored_carts(w, &[A]), BTreeMap::from([(uuid, 1)]));
            put_cart(w, uuid, B);
            disk.held.store(true, Ordering::Release);
            let chunk = unload(w, unloads);
            disk.held.store(false, Ordering::Release);
            w.save.flush().unwrap();
            assert_eq!(stored_carts(w, &[A]), BTreeMap::new(), "{unloads:?}");
            assert_eq!(stored_carts(w, &[B]), BTreeMap::from([(uuid, 1)]));
            load(w, unloads, chunk);
            let at = cart(w, uuid).unwrap();
            let id = w.carts[at].id;
            w.carts.retain(|c| c.id != id);
            w.save_entities(true).unwrap();
        }
    });
}

/// A cart rolls into a chunk of the next region, in another region file. Wherever the server dies in the write that follows
/// it is in one record at most, and without that it is where it stands.
#[test]
#[ignore = "daily"]
fn a_cart_over_a_regions_border_is_stored_once() {
    beside_alphas("queued-border", |game, _, y, disk| {
        let alphas = in_region(game, "Alpha", |w| {
            let guests = &w.lan.as_ref().unwrap().hub.guests;
            let at = guests.iter().find(|g| g.name == "Alpha").unwrap().position;
            ((at[0] as i32) >> 4, (at[2] as i32) >> 4)
        })
        .unwrap();
        let all: Vec<Key> = CHUNKS.into_iter().chain([alphas]).collect();
        for stop in 0..4 {
            let uuid = in_region(game, "Bravo", |w| {
                let uuid = new_cart(w, y, A);
                w.save_entities(true).unwrap();
                put_cart(w, uuid, alphas);
                assert!(w.chunk_owned_by_other_region(alphas));
                // Whatever else is saved, it is not written into the other region's chunk.
                w.save_moved_items(|_, _, _| true);
                w.save.flush().unwrap();
                assert_eq!(stored_carts(w, &all), BTreeMap::from([(uuid, 1)]));
                assert_eq!(stored_carts(w, &[A]), BTreeMap::from([(uuid, 1)]));
                disk.stops_after(stop);
                uuid
            })
            .unwrap();
            until(game, "the cart in Alpha's region", 60, |g| {
                in_region(g, "Alpha", |w| cart(w, uuid).is_some()) == Some(true)
            });
            ticks(game, "a moment", 10);
            in_region(game, "Alpha", |w| {
                let _ = w.save.flush();
                // One write takes it out of the one file, the next puts it into the other.
                let once = BTreeMap::from([(uuid, 1)]);
                match stop {
                    0 => assert_eq!(stored_carts(w, &[A]), once),
                    1 => assert_eq!(stored_carts(w, &all), BTreeMap::new()),
                    _ => assert_eq!(stored_carts(w, &[alphas]), once),
                }
                assert!(
                    stored_carts(w, &all).len() <= 1
                        && stored_carts(w, &all).values().all(|&n| n == 1)
                );
                disk.goes_on();
                settled(w);
                assert!(w.persist.stored_items.at_rest(&w.save) || stop < 2);
                assert_eq!(stored_carts(w, &[alphas]), once, "{stop}");
                assert_eq!(stored_carts(w, &all), once, "{stop}");
                let at = cart(w, uuid).unwrap();
                let id = w.carts[at].id;
                w.carts.retain(|c| c.id != id);
                w.save_entities(true).unwrap();
            })
            .unwrap();
        }
    });
}

/// Carts roll about, chunks come and go, saves of every kind are asked for, and the disk is slow and refuses a third of
/// the writes: in the end each cart is in one record.
#[test]
#[ignore = "daily"]
fn carts_are_stored_once_whatever_moves_unloads_waits_and_fails() {
    at_bravos("queued-random", |w, _, y, disk| {
        let mut carts = Vec::new();
        for seed in 1..=60_u64 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            disk.seed.store(state | 1, Ordering::Release);
            let mut away: BTreeMap<Key, Arc<Chunk>> = BTreeMap::new();
            let mut log = Vec::new();
            for _ in 0..80 {
                let key = CHUNKS[random(&mut state, 6) as usize];
                let here = !away.contains_key(&key);
                let resident: Vec<[i32; 4]> = (carts.iter().copied())
                    .filter(|&uuid| cart(w, uuid).is_some())
                    .collect();
                let some = (!resident.is_empty())
                    .then(|| resident[random(&mut state, resident.len() as u64) as usize]);
                let what = random(&mut state, 9);
                log.push((what, key, some));
                match (what, some) {
                    (0, _) if here && carts.len() < 10 => carts.push(new_cart(w, y, key)),
                    (1..=3, Some(uuid)) if here => put_cart(w, uuid, key),
                    (4, _) if here && key != B => drop(away.insert(key, unload(w, key))),
                    (5, _) if !here => load(w, key, away.remove(&key).unwrap()),
                    (6, _) => w.save_moved_items(|_, _, _| true),
                    (7, _) => drop(w.save_entities(false)),
                    (8, _) => w.save_moved_items(|_, _, _| false),
                    _ => {}
                }
                let mut seen: Vec<_> = (0..w.carts.len())
                    .map(|i| w.uuid_for(w.carts[i].id))
                    .collect();
                seen.sort_unstable();
                assert!(
                    seen.windows(2).all(|two| two[0] != two[1]),
                    "seed {seed}: {log:?}"
                );
            }
            disk.seed.store(0, Ordering::Release);
            let _ = w.save.flush();
            for (key, chunk) in std::mem::take(&mut away) {
                load(w, key, chunk);
            }
            w.save_level(true).unwrap();
            settled(w);
            let once: BTreeMap<_, _> = carts.iter().map(|&uuid| (uuid, 1)).collect();
            assert_eq!(stored_carts(w, &CHUNKS), once, "seed {seed}: {log:?}");
            for &uuid in &carts {
                assert!(
                    cart(w, uuid).is_some(),
                    "seed {seed}: a cart is gone: {log:?}"
                );
            }
        }
    });
}

/// A donkey walks on and is emptied there, and only its new chunk unloads: it leaves its old record all the same.
#[test]
#[ignore = "daily"]
fn a_donkey_emptied_after_it_walked_on_is_in_one_record() {
    at_bravos("queued-donkey", |w, _, y, _| {
        let (x, z) = (A.0 * 16 + 8, A.1 * 16 + 8);
        let line = format!(
            "summon minecraft:donkey {x} {y} {z} {{NoAI:1b,NoGravity:1b,ChestedHorse:1b,Items:[{{Slot:0b,id:\"minecraft:diamond\",count:1}}]}}"
        );
        assert!(w.native_run_command_with_output(&line).success, "{line}");
        w.save_entities(true).unwrap();
        let once = stored(w, &[A], "minecraft:donkey");
        assert_eq!(once.len(), 1);
        let donkey = (w.mobs.iter_mut())
            .find(|m| m.extra.items.iter().any(Option::is_some))
            .unwrap();
        donkey.position.x = f64::from(B.0 * 16 + 8);
        donkey.extra.equipment = Default::default();
        donkey.extra.items.fill(None);
        donkey.extra.inventory.clear();
        unload(w, B);
        w.save.flush().unwrap();
        assert_eq!(stored(w, &[A], "minecraft:donkey"), BTreeMap::new());
        assert_eq!(stored(w, &[B], "minecraft:donkey"), once);
    });
}

/// A cart's new record cannot be written and another cart's move works: the first one is still tried again.
#[test]
#[ignore = "daily"]
fn a_move_that_works_does_not_end_the_retry_of_one_that_failed() {
    at_bravos("queued-retry", |w, _, y, _| {
        let first = new_cart(w, y, A);
        let second = new_cart(w, y, B);
        w.save_entities(true).unwrap();
        let root = w.world_root.clone();
        let fault: faults::Fault =
            Arc::new(|_, kind, region| kind == "entities" && region == (9, -1));
        faults::set(&root, Some(fault));
        put_cart(w, first, (301, -1));
        w.save_moved_items(|_, _, _| true);
        put_cart(w, second, (299, 0));
        w.save_moved_items(|_, _, _| true);
        w.save.flush().unwrap();
        assert!(!w.persist.stored_items.at_rest(&w.save));
        faults::set(&root, None);
        settled(w);
        assert!(w.persist.stored_items.at_rest(&w.save));
        let once = BTreeMap::from([(first, 1), (second, 1)]);
        assert_eq!(stored_carts(w, &CHUNKS), once);
    });
}
