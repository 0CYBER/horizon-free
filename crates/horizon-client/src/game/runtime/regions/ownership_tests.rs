//! Ownership and chunk-claim unit tests for region partitioning.

use super::*;
use horizon_core::nbt::Tag;

thread_local! {
    static MEANWHILE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// Where another thread could get in between two steps of this one: runs what a test set for it.
pub(super) fn meanwhile() {
    if let Some(other) = MEANWHILE.with(|m| m.borrow_mut().take()) {
        other();
    }
}

pub(super) fn set_meanwhile(other: impl FnOnce() + 'static) {
    MEANWHILE.with(|m| *m.borrow_mut() = Some(Box::new(other)));
}

/// A section its owner gives up just as another region claims it is a vacant one, which the server may have
/// loaded a chunk of.
#[test]
fn a_section_released_while_another_region_claims_it_waits_for_the_server_too() {
    let shared = Arc::new(SetShared::default());
    assert_eq!(shared.claim(1, (0, 0), Kind::View), Claim::Held);
    shared.set_server_held(std::iter::empty());
    assert!(!shared.server_holds((1, 1)));
    let other = Arc::clone(&shared);
    set_meanwhile(move || other.map.release(1, (0, 0)));
    assert_eq!(shared.claim(2, (0, 0), Kind::View), Claim::Held);
    assert!(shared.server_holds((1, 1)), "the server has not answered");
    shared.set_server_held(std::iter::empty());
    assert!(!shared.server_holds((1, 1)));
}

/// Regions that claim while the server answers: whatever the server had said before a claim, the claimer
/// waits for the answer after it.
#[test]
fn no_claim_is_answered_by_what_the_server_said_before_it() {
    let shared = Arc::new(SetShared::default());
    // The answer that is being worked out as the claim comes: it looked at the chunks before.
    let other = Arc::clone(&shared);
    let chunks = [(1, 1)].into_iter().inspect(move |_| {
        assert_eq!(other.claim(1, (0, 0), Kind::View), Claim::Held);
    });
    shared.set_server_held(chunks);
    assert!(shared.server_holds((1, 1)) && shared.server_holds((2, 2)));
    shared.set_server_held(std::iter::empty());
    assert!(!shared.server_holds((1, 1)));
}

/// A region that claims ground nobody owns reads no chunk of it before the server has said which it holds:
/// the server may have loaded one since it last did.
#[test]
fn a_claimed_chunk_is_the_servers_until_it_answers() {
    let shared = SetShared::default();
    let (held, free) = ((1, 1), (2, 2));
    shared.set_server_held([held].into_iter());
    assert!(!shared.server_holds(held), "nobody claimed it");
    assert_eq!(shared.claim(1, (0, 0), Kind::View), Claim::Held);
    assert!(shared.server_holds(held) && shared.server_holds(free));
    shared.set_server_held([held].into_iter());
    assert!(shared.server_holds(held) && !shared.server_holds(free));
    // The owner claims it again: the answer stands.
    assert_eq!(shared.claim(1, (0, 0), Kind::Ticking), Claim::Held);
    assert!(!shared.server_holds(free));
    shared.set_server_held(std::iter::empty());
    assert!(!shared.server_holds(held));
}

/// A region that claims a chunk's section just as the server unloads the chunk: its entities are saved with it.
#[test]
#[ignore = "daily"]
fn entities_of_a_chunk_claimed_while_it_unloads_are_saved_with_it() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let key = (0, 0);
        let shared = Arc::new(SetShared::default());
        let set = ResidentSet {
            games: Vec::new(),
            lent: Default::default(),
            shared: Arc::clone(&shared),
        };
        game.regions.resident.insert(game.dim, set);
        let pos = [5.5f64, 65.0, 5.5].map(|v| Tag::Double(v.to_bits()));
        let stand = Tag::compound([
            ("id", Tag::String("minecraft:armor_stand".into())),
            ("UUID", Tag::IntArray(vec![26, 12, 22, 1])),
            ("Pos", Tag::List(pos.into())),
        ]);
        game.world.queue_entity_nbt(key, vec![stand]);
        game.spawn_loaded_entities();
        assert_eq!(game.armor_stands.len(), 1);

        set_meanwhile(move || {
            assert_eq!(shared.claim(1, (0, 0), Kind::View), Claim::Held);
        });
        assert!(
            !game.chunk_owned_by_other_region(key),
            "the server has it, so it saves it"
        );
        let saved = game.entity_chunks(&[key].into_iter().collect(), true);
        let records: usize = saved.iter().map(|(_, tags)| tags.len()).sum();
        assert_eq!((records, game.armor_stands.len()), (1, 0));
        game.regions.resident.clear();
    });
}

/// The save of a level whose chunk (1, 0) a region changes: 7 before, 42 after. Its first read waits.
struct Rewritten {
    saved: AtomicU32,
    reads: AtomicUsize,
    closed: AtomicBool,
}
impl horizon_client::streaming::ChunkGenerator for Rewritten {
    type Worker = ();
    fn worker(&self) {}
    fn proto(&self, _: &mut (), _: i32, _: i32) -> horizon_client::streaming::Proto {
        unreachable!("every chunk is saved")
    }
    fn finish(&self, _: horizon_client::streaming::Proto) -> horizon_client::chunk::Chunk {
        unreachable!("every chunk is saved")
    }
    fn load(&self, x: i32, z: i32) -> Option<horizon_client::chunk::Chunk> {
        let mut chunk = horizon_client::chunk::Chunk::empty(x, z);
        (chunk.lit, chunk.light_loaded) = (true, true);
        if (x, z) == (1, 0) {
            chunk.set(0, 64, 0, self.saved.load(Ordering::SeqCst));
            self.reads.fetch_add(1, Ordering::SeqCst);
            let start = std::time::Instant::now();
            while self.closed.load(Ordering::SeqCst) && start.elapsed().as_secs() < 30 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        Some(chunk)
    }
}

/// The server reads a chunk of vacant ground, a region claims, changes and saves it, the level's regions come
/// home and it is split anew: ground vacant in the new split is not ground that stayed vacant.
#[test]
#[ignore = "daily"]
fn a_read_from_before_the_level_landed_is_not_used_after_it_split_again() {
    use horizon_client::{streaming::Streaming, world::World};
    crate::game::native_entity_refs::tests::with_game(|game| {
        let save = Arc::new(Rewritten {
            saved: AtomicU32::new(7),
            reads: AtomicUsize::new(0),
            closed: AtomicBool::new(true),
        });
        let mut streaming = Streaming::new(Arc::clone(&save), game.pack.context.clone(), 2);
        streaming.mesh = false;
        streaming.radius = 0;
        streaming.center = (1, 0);
        let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
        let start = std::time::Instant::now();
        let mut run = |streaming: &mut Streaming, until: &dyn Fn(&World) -> bool| {
            while !until(&world) {
                assert!(start.elapsed().as_secs() < 25, "the chunk never came");
                let _ = streaming.update(&mut world);
                streaming.wait(std::time::Duration::from_millis(5));
            }
            world.block(16, 64, 0).0
        };

        let first = Arc::new(SetShared::default());
        streaming.set_own(Some(SetShared::vacant_ground(&first)));
        run(&mut streaming, &|_| save.reads.load(Ordering::SeqCst) == 1);
        assert_eq!(first.claim(1, (0, 0), Kind::View), Claim::Held);
        save.saved.store(42, Ordering::SeqCst);
        first.map.release_all(1);
        streaming.set_own(None);
        drop(first);

        let second = Arc::new(SetShared::default());
        streaming.set_own(Some(SetShared::vacant_ground(&second)));
        save.closed.store(false, Ordering::SeqCst);
        let got = run(&mut streaming, &|w| w.chunks.contains_key(&(1, 0)));
        assert_eq!(got, 42, "what the region saved");
        assert_eq!(save.reads.load(Ordering::SeqCst), 2);
    });
}

/// `level_delete_chunks` skips chunks owned by any other resident region, held by the server,
/// lent to a resident region, or in a section this region is leaving.
#[test]
fn chunk_owned_elsewhere_protects_other_regions_and_server_held_chunks() {
    let shared = Arc::new(SetShared::default());
    let sec_a = (0 >> SECTION_SHIFT, 0 >> SECTION_SHIFT);
    let sec_b = (64 >> SECTION_SHIFT, 0 >> SECTION_SHIFT);
    shared.map.claim(1, sec_a, Kind::Ticking);
    shared.map.claim(2, sec_b, Kind::Ticking);
    shared.set_server_held([(1, 1)].into_iter());

    let empty_leaving = FxHashSet::default();
    let link_a = RegionLink {
        id: 1,
        shared: Arc::clone(&shared),
        spares: Arc::new(Spares::default()),
        ids: Arc::new(AtomicU64::new(2)),
        pool: Arc::new(AtomicU32::new(1)),
    };
    assert!(
        is_chunk_owned_elsewhere(Some(&link_a), &empty_leaving, None, (64, 0)),
        "region A must not delete region B's chunk"
    );
    assert!(
        is_chunk_owned_elsewhere(Some(&link_a), &empty_leaving, None, (1, 1)),
        "region A must not delete a chunk still held by the server"
    );
    assert!(
        !is_chunk_owned_elsewhere(Some(&link_a), &empty_leaving, None, (0, 0)),
        "region A may delete its own unloaded chunk"
    );

    shared.set_server_held(std::iter::empty());
    assert!(
        !is_chunk_owned_elsewhere(Some(&link_a), &empty_leaving, None, (1, 1)),
        "the region may delete the chunk after the server releases it"
    );

    let mut leaving = FxHashSet::default();
    leaving.insert(sec_a);
    assert!(
        is_chunk_owned_elsewhere(Some(&link_a), &leaving, None, (0, 0)),
        "region A must not delete a chunk in a section it is leaving"
    );

    let mut lent = horizon_client::fast_hash::FxHashSet::default();
    lent.insert((128, 0));
    let resident = ResidentSet {
        games: Vec::new(),
        lent: Arc::new(lent),
        shared: Arc::clone(&shared),
    };
    assert!(
        is_chunk_owned_elsewhere(None, &empty_leaving, Some(&resident), (64, 0)),
        "server must not delete a resident region's chunk"
    );
    assert!(
        is_chunk_owned_elsewhere(None, &empty_leaving, Some(&resident), (128, 0)),
        "server must not delete a lent chunk"
    );
    assert!(
        !is_chunk_owned_elsewhere(None, &empty_leaving, Some(&resident), (256, 0)),
        "server may delete an unowned, unloaded chunk"
    );
}
