//! arismoko/horizon#792 stage 4: the general rows' tick pass through the game fixture. The
//! fixture part advances a per-row counter attachment (arismoko/horizon#796: the sole
//! per-entity store) and records the callback trace; the tests pin the
//! acceptance matrix's ordering, residency and containment rows against the
//! pass's own contract, with the vanilla orderings cited where they hold.
use super::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_core::nbt::{Compound, Tag};
use mod_api::{
    AttachmentCodec, AttachmentError, AttachmentType, EntityPart, EntityTickListenedEvent,
    EntityTickPreEvent, Flow, GeneralEntityCategory, GeneralEntityTickEvent, GeneralSavePolicy,
    Holder, Hooks, Registrar, ServerHost,
};
use std::sync::{Arc, Mutex};

/// The fixture counter: an attachment with a codec, so a saved row resumes
/// its count and a quarantined record keeps it in its bytes.
static COUNTER: AttachmentType<i32> = AttachmentType {
    namespace: "mymod",
    name: "counter",
    default: || 0,
    codec: Some(AttachmentCodec {
        encode: |n| Ok([("n".into(), Tag::Int(*n))].into()),
        decode: |tag: &Compound| match tag.get(&"n".into()) {
            Some(Tag::Int(n)) => Ok(*n),
            _ => Err(AttachmentError::Decode),
        },
    }),
    copy_on_death: false,
    sync: false,
};

/// What the part saw, in call order: each row's id.
type Trace = Arc<Mutex<Vec<u32>>>;

/// The whole pass's global pair and ticks, in call order: a row's id and
/// which moment it heard — the flat rider order and the cancel rules are
/// asserted against this.
type Events = Arc<Mutex<Vec<(u32, &'static str)>>>;

/// What a listener does from inside one row's callback: the liveness tests'
/// mid-pass removals and dismounts, armed by the test before the tick.
enum OnTick {
    Nothing,
    /// From this row's callback, queue the named row's removal
    /// (`entity_remove`: it stays in the list until the sweep).
    Remove(u32),
    /// From this row's callback, take the named row off its vehicle.
    Dismount(u32),
    /// Move the next sibling, then read the current passenger list.
    MoveSibling(u32, u32, u32, u32),
    /// From this row's callback, queue the named row's removal, and arm
    /// [`OnTick::Explode`] for the next row's callback.
    RemoveThenExplode(u32),
    /// From this row's callback, set off a blast, whose end runs the removal
    /// sweep inside the walk.
    Explode,
    /// From this row's callback, send the named row's tree to the Nether,
    /// recording whether the call answered true.
    TeleportAcross(u32, Arc<Mutex<Option<bool>>>),
    MoveAndDiscard {
        root: u32,
        rider: u32,
        victim: u32,
    },
    KillWithCommand(u32),
    /// From the first named row's callback, queue the second named row's
    /// removal; other rows' callbacks leave it armed.
    RemoveWhen(u32, u32),
}

/// The fixture part: `test:counter` of the acceptance matrix. It carries no
/// per-instance state — two rows of one type share this one part, and their
/// counters live apart in their attachments.
struct Counter {
    trace: Trace,
    events: Events,
    /// Panics on this row's first tick only, after its write: the
    /// containment row's failing subscriber (0 arms nothing — a test sets
    /// its target once its rows have ids).
    panic_on: Arc<std::sync::atomic::AtomicU32>,
    /// What the row's callback does to another row before it records itself.
    action: Arc<Mutex<OnTick>>,
    fired: std::sync::atomic::AtomicBool,
}

#[mod_api::horizon_part]
impl EntityPart for Counter {
    fn general_entity_tick(
        &self,
        host: &mut dyn ServerHost,
        event: &mut GeneralEntityTickEvent<'_>,
    ) {
        let holder = Holder::Entity(event.entity.id());
        let value = COUNTER.get(host, holder).unwrap() + 1;
        COUNTER.set(host, holder, value).unwrap();
        if self.panicking_on() == Some(event.entity.id())
            && !self.fired.swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            panic!("general entity tick boom");
        }
        let action = std::mem::replace(&mut *self.action.lock().unwrap(), OnTick::Nothing);
        let other = |id: u32| mod_api::EntityRef::new(event.entity.epoch(), id);
        match action {
            OnTick::Nothing => {}
            OnTick::Remove(id) => {
                assert!(other(id).discard(host));
            }
            OnTick::Dismount(id) => {
                assert!(other(id).stop_riding(host));
            }
            OnTick::MoveSibling(id, from, to, last) => {
                assert!(other(id).start_riding(host, other(to), true));
                assert_eq!(
                    other(from).passengers(host).unwrap(),
                    [event.entity, other(last)]
                );
                assert_eq!(other(to).passengers(host).unwrap(), [other(id)]);
            }
            OnTick::RemoveThenExplode(id) => {
                assert!(other(id).discard(host));
                *self.action.lock().unwrap() = OnTick::Explode;
            }
            OnTick::Explode => {
                let level = event.entity.level(host).unwrap();
                let none = mod_api::ExplosionInteraction::None;
                let settings = mod_api::ExplosionSettings::default();
                let blast = [8.5, 64.0, 8.5];
                level
                    .explode(host, None, blast, 1.0, false, none, settings)
                    .unwrap();
            }
            OnTick::TeleportAcross(id, answered) => {
                let moved = other(id).teleport_to_level(
                    host,
                    "minecraft:the_nether",
                    [8.5, 100.0, 8.5],
                    None,
                );
                *answered.lock().unwrap() = Some(moved);
            }
            OnTick::MoveAndDiscard {
                root,
                rider,
                victim,
            } => {
                let root = other(root);
                assert_eq!(root.kind(host).unwrap().id(host), "mymod:robot");
                assert!(root.teleport_to(host, [4.5, 68.0, 3.5], Some([50.0, 0.0])));
                assert_eq!(other(rider).position(host), Some([4.5, 70.0, 3.5]));
                assert_eq!(other(rider).rotation(host), Some([50.0, 0.0]));
                assert!(root.move_by(host, [1, 0, 0]));
                assert!(root.set_rotation(host, 65.0, -20.0));
                assert!(other(victim).discard(host));
                assert!(!other(victim).teleport_to(host, [0.0; 3], None));
                assert!(!other(victim).set_rotation(host, 0.0, 0.0));
                assert_eq!(other(victim).kind(host), None);
            }
            OnTick::KillWithCommand(victim) => {
                let victim = other(victim);
                let level = mod_api::PermissionLevel::from_level(2);
                assert!(victim.run_command(host, "kill @s", level));
                assert!(host.entity(victim.id()).is_none());
                assert!(!victim.run_command(host, "tp @s 6 65 6", level));
                assert!(!victim.discard(host));
            }
            OnTick::RemoveWhen(on, victim) => {
                if on == event.entity.id() {
                    assert!(other(victim).discard(host));
                } else {
                    *self.action.lock().unwrap() = OnTick::RemoveWhen(on, victim);
                }
            }
        }
        self.events
            .lock()
            .unwrap()
            .push((event.entity.id(), "tick"));
        self.trace.lock().unwrap().push(event.entity.id());
    }
}

impl Counter {
    fn panicking_on(&self) -> Option<u32> {
        let target = self.panic_on.load(std::sync::atomic::Ordering::Relaxed);
        (target != 0).then_some(target)
    }
}

/// Declares the two fixture types and attaches the counter part to
/// `mymod:robot`; `ghost` stays part-free for the zero-callback rows. The
/// same mod listens to the entity tick gates, records the global pair into
/// the events log, cancels the row named by `cancel_on` when armed, and
/// queues the removal of `pre_victim` from `pre_on`'s own Pre.
struct Declare {
    trace: Trace,
    events: Events,
    panic_on: Arc<std::sync::atomic::AtomicU32>,
    action: Arc<Mutex<OnTick>>,
    cancel_on: Arc<std::sync::atomic::AtomicU32>,
    pre_on: Arc<std::sync::atomic::AtomicU32>,
    pre_victim: Arc<std::sync::atomic::AtomicU32>,
}

#[mod_api::__subscriptions]
impl Hooks for Declare {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        for (path, save) in [("robot", true), ("ghost", false)] {
            r.declare_general_entity(
                path,
                GeneralEntityCategory::Misc,
                0.8,
                1.9,
                if save {
                    GeneralSavePolicy::Save
                } else {
                    GeneralSavePolicy::NoSave
                },
                true,
                8,
                3,
                1,
                &[],
            )
            .unwrap();
        }
        r.entity_part(
            "mymod:robot",
            Counter {
                trace: self.trace.clone(),
                events: self.events.clone(),
                panic_on: self.panic_on.clone(),
                action: self.action.clone(),
                fired: std::sync::atomic::AtomicBool::new(false),
            },
        );
    }
    fn entity_tick_listened(&self, _: &mut dyn ServerHost, event: &mut EntityTickListenedEvent) {
        event.listened = true;
    }
    fn entity_tick_pre(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EntityTickPreEvent<'_>,
    ) -> Flow {
        self.events.lock().unwrap().push((event.entity, "pre"));
        if self.pre_on.load(std::sync::atomic::Ordering::Relaxed) == event.entity {
            let victim = self.pre_victim.load(std::sync::atomic::Ordering::Relaxed);
            let victim = host
                .entity(victim)
                .expect("the victim is a live row at the remover's Pre");
            assert!(victim.discard(host));
        }
        if self.cancel_on.load(std::sync::atomic::Ordering::Relaxed) == event.entity {
            return Flow::Cancel;
        }
        Flow::Continue
    }
    fn entity_tick_post(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::EntityTickPostEvent<'_>,
    ) {
        self.events.lock().unwrap().push((event.entity, "post"));
    }
}

/// A counter fixture game. The registration phase is scoped around the whole
/// fixture: the harness re-runs the mods' `register` while the game builds,
/// and a general type is only declared while that phase is current. The
/// runtime initializes before the scope: a scope entered before the platform
/// installs its instrumentation writes a fallback nobody reads, and the
/// declaration then refuses as frozen.
fn with_counter(test: impl FnOnce(&mut Game<'_>, Levers)) {
    let declare = Declare {
        trace: Arc::default(),
        events: Arc::default(),
        panic_on: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        action: Arc::new(Mutex::new(OnTick::Nothing)),
        cancel_on: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        pre_on: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        pre_victim: Arc::new(std::sync::atomic::AtomicU32::new(0)),
    };
    let levers = Levers {
        trace: declare.trace.clone(),
        events: declare.events.clone(),
        panic_on: declare.panic_on.clone(),
        action: declare.action.clone(),
        cancel_on: declare.cancel_on.clone(),
        pre_on: declare.pre_on.clone(),
        pre_victim: declare.pre_victim.clone(),
    };
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mymod", Box::new(declare))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            // The fixture speaks as a server, as the vehicle boundary tests
            // make theirs: attachment writes and the entity tick gates answer
            // only an authoritative game.
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(crate::game::Dim::Overworld);
            game.build_registries();
            game.reset_entity_residency();
            // The registration phase ends before the test's own ticks: a
            // part's writes are storage writes, which only a world's phases
            // take, as the server's own tick runs in World.
            let _world = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            test(game, levers)
        })
    });
}

/// The test's handles into the fixture's listeners.
struct Levers {
    trace: Trace,
    events: Events,
    panic_on: Arc<std::sync::atomic::AtomicU32>,
    action: Arc<Mutex<OnTick>>,
    cancel_on: Arc<std::sync::atomic::AtomicU32>,
    pre_on: Arc<std::sync::atomic::AtomicU32>,
    pre_victim: Arc<std::sync::atomic::AtomicU32>,
}

/// One record's save tag at `at`, the format `to_tag` writes.
fn record_at(type_key: &str, uuid: [i32; 4], at: [f64; 3], riders: Vec<Tag>) -> Tag {
    let mut tag = GeneralEntityRecord {
        position: at,
        velocity: [0.0; 3],
        rotation: [0.0, 90.0],
        on_ground: false,
        uuid,
        custom_name: None,
        custom_name_visible: false,
        envelope: GeneralTypeEnvelope {
            type_key: type_key.to_owned(),
            payload_version: 3,
            payload_bytes: Vec::new(),
        },
        passengers: Vec::new(),
        base: Default::default(),
    }
    .to_tag();
    if let (Tag::Compound(map), false) = (&mut tag, riders.is_empty()) {
        map.insert(format::PASSENGERS.into(), Tag::List(riders));
    }
    tag
}

/// Spawns one tree of `mymod:robot` records and answers its root's row id.
fn spawn_tree(game: &mut Game<'_>, root: [i32; 4], at: [f64; 3], riders: Vec<Tag>) -> u32 {
    game.load_listed(
        "mymod:robot",
        None,
        None,
        record_at("mymod:robot", root, at, riders),
    )
    .unwrap();
    game.resident_entities
        .general
        .rows
        .iter()
        .find(|row| row.uuid == root)
        .unwrap()
        .id
}

/// The rows' ids in storage order.
fn row_ids(game: &Game<'_>) -> Vec<u32> {
    game.resident_entities
        .general
        .rows
        .iter()
        .map(|row| row.id)
        .collect()
}

/// One entity phase over the current level: what `tick_world` does between
/// its ordered runs, driven by hand. The spawn chunks tick with nobody
/// watching, as vanilla's do (`tickets.update(None)`).
fn tick(game: &mut Game<'_>) {
    game.tickets.update(None);
    game.begin_ordered_ticks();
    game.tick_general().unwrap();
}

/// A row's counter, read through the same host surface the part writes.
fn counter(game: &mut Game<'_>, id: u32) -> i32 {
    COUNTER.get(game, Holder::Entity(id)).unwrap()
}

/// One robot row, its counter already at `value`.
fn seeded_row(game: &mut Game<'_>, uuid: [i32; 4], value: i32) -> u32 {
    let id = spawn_tree(game, uuid, [0.5, 64.0, 0.5], Vec::new());
    COUNTER.set(game, Holder::Entity(id), value).unwrap();
    id
}

#[test]
#[ignore = "daily"]
fn a_part_can_move_a_tree_and_discard_a_later_row_without_skipping_its_neighbors() {
    with_counter(|game, l| {
        let first = seeded_row(game, [1, 2, 3, 4], 0);
        let child = record_at("mymod:robot", [9; 4], [0.5, 66.0, 0.5], Vec::new());
        let root = spawn_tree(game, [2; 4], [0.5, 64.0, 0.5], vec![child]);
        let rider = row_ids(game)[2];
        let victim = seeded_row(game, [3; 4], 0);
        let last = seeded_row(game, [4; 4], 0);
        *l.action.lock().unwrap() = OnTick::MoveAndDiscard {
            root,
            rider,
            victim,
        };
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [first, root, rider, last]);
        let vehicle = game.entity(root).unwrap();
        let child = game.entity(rider).unwrap();
        assert_eq!(vehicle.position(game), Some([5.5, 68.0, 3.5]));
        assert_eq!(vehicle.rotation(game), Some([65.0, -20.0]));
        assert_eq!(child.vehicle(game), Some(vehicle));
        let [x, y, z] = child.position(game).unwrap();
        assert_eq!([x, z], [5.5, 3.5]);
        assert!((y - 69.9).abs() < 1e-6);
        assert!(game.entity(victim).is_none());
        game.native_removals_flush();
        assert_eq!(row_ids(game), [first, root, rider, last]);
    });
}

#[test]
#[ignore = "daily"]
fn a_part_command_kills_a_not_yet_ticked_row_and_hides_it_before_commit() {
    with_counter(|game, l| {
        game.lan_acting = Some(12);
        game.lan_acting_entity = Some(12);
        game.lan_acting_uuid = Some(12);
        game.lan_acting_name = Some("Alex".into());
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5))
                .unwrap(),
        );
        crate::game::native_entity_refs::tests::bind_acting_guest(game);
        let first = seeded_row(game, [1; 4], 0);
        let victim = seeded_row(game, [2; 4], 0);
        let last = seeded_row(game, [3; 4], 0);
        *l.action.lock().unwrap() = OnTick::KillWithCommand(victim);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [first, last]);
        game.native_removals_flush();
        assert_eq!(row_ids(game), [first, last]);
        assert_eq!(counter(game, last), 1);
    });
}

/// One tick of `test:counter` (the matrix's single row): 40 becomes 41.
#[test]
#[ignore = "daily"]
fn counter_advances_one_per_tick() {
    with_counter(|game, l| {
        let id = seeded_row(game, [1, 2, 3, 4], 40);
        assert_eq!(counter(game, id), 40);
        tick(game);
        assert_eq!(counter(game, id), 41);
        assert_eq!(*l.trace.lock().unwrap(), [id]);
    });
}

/// Two instances of one type: the part is shared, their counters are not.
#[test]
#[ignore = "daily"]
fn two_rows_share_the_part_but_not_their_counters() {
    with_counter(|game, l| {
        let first = seeded_row(game, [1, 2, 3, 4], 40);
        let second = seeded_row(game, [5, 6, 7, 8], 7);
        tick(game);
        assert_eq!((counter(game, first), counter(game, second)), (41, 8));
        assert_eq!(*l.trace.lock().unwrap(), [first, second]);
    });
}

/// A branching tree three generations deep (root, two children, a
/// grandchild under the first): one phase gives each row its 1, in
/// `tickNonPassenger`'s order — the root, then its rider subtree depth-first
/// (`tickPassenger` recurses before the next rider), a rider never a root.
#[test]
#[ignore = "daily"]
fn parent_ticks_before_its_depth_first_rider_subtree() {
    with_counter(|game, l| {
        let grandchild = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
        let rider = record_at(
            "mymod:robot",
            [9, 9, 9, 9],
            [0.5, 64.0, 0.5],
            vec![grandchild],
        );
        let sibling = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider, sibling]);
        let ids = row_ids(game);
        let (rider_id, grandchild_id, sibling_id) = (ids[1], ids[2], ids[3]);
        #[cfg(feature = "state-digest")]
        {
            game.state_dispatch = Some(Default::default());
        }
        tick(game);
        assert_eq!(
            *l.trace.lock().unwrap(),
            [root, rider_id, grandchild_id, sibling_id]
        );
        #[cfg(feature = "state-digest")]
        assert_eq!(
            serde_json::Value::Array(game.state_dispatch.take().unwrap().into_inner()),
            serde_json::json!([
                {"type":"mymod:robot","uuid":"00000001-0000-0002-0000-000300000004","passenger":false},
                {"type":"mymod:robot","uuid":"00000009-0000-0009-0000-000900000009","passenger":true},
                {"type":"mymod:robot","uuid":"00000008-0000-0008-0000-000800000008","passenger":true},
                {"type":"mymod:robot","uuid":"00000007-0000-0007-0000-000700000007","passenger":true}
            ])
        );
        for id in ids {
            assert_eq!(counter(game, id), 1);
        }
    });
}

/// The join-cutoff row: a row that joins during the tick's span (here at or
/// above `begin_ordered_ticks`' `born` cutoff — a mod's own spawn path,
/// which stage 4 does not ship, joins exactly there) first ticks the next
/// phase, the vanilla tick list's passive swap.
#[test]
#[ignore = "daily"]
fn a_row_joined_during_the_tick_span_ticks_the_next_phase() {
    with_counter(|game, l| {
        let first = seeded_row(game, [1, 2, 3, 4], 40);
        game.tickets.update(None);
        game.begin_ordered_ticks();
        let late = spawn_tree(game, [5, 6, 7, 8], [0.5, 64.0, 0.5], Vec::new());
        game.tick_general().unwrap();
        assert_eq!(*l.trace.lock().unwrap(), [first]);
        assert_eq!(counter(game, late), 0);
        l.trace.lock().unwrap().clear();
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [first, late]);
        assert_eq!(counter(game, late), 1);
    });
}

/// A shrunken row list leaves no stale rider link: removing the last rider
/// of a two-rider tree (the sweep's effect, reproduced by taking the row
/// out of the list) leaves the first rider's sibling chain pointing past
/// the list's end unless the index's buffers are cleared before the
/// rebuild — the next pass would walk off it. Without the panic, the root
/// and the remaining rider each tick once.
#[test]
#[ignore = "daily"]
fn a_removed_last_rider_leaves_no_stale_index_link() {
    with_counter(|game, l| {
        let first = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
        let second = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![first, second]);
        let ids = row_ids(game);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [root, ids[1], ids[2]]);
        l.trace.lock().unwrap().clear();
        // The sweep took the last-joined rider out of the list.
        let gone = game
            .resident_entities
            .general
            .rows
            .iter()
            .position(|row| row.id == ids[2])
            .unwrap();
        game.resident_entities.general.rows.remove(gone);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [root, ids[1]]);
    });
}

/// The same shrink with the tree's only rider: the root's own first-child
/// link pointed at the removed place, and a reused buffer keeps it.
#[test]
#[ignore = "daily"]
fn a_removed_only_rider_leaves_no_stale_index_link() {
    with_counter(|game, l| {
        let rider = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider]);
        let ids = row_ids(game);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [root, ids[1]]);
        l.trace.lock().unwrap().clear();
        let gone = game
            .resident_entities
            .general
            .rows
            .iter()
            .position(|row| row.id == ids[1])
            .unwrap();
        game.resident_entities.general.rows.remove(gone);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [root]);
    });
}

/// A row a listener discarded from an earlier row's callback gets no
/// callback of its own: `entity_remove` queues the removal and invalidates
/// the handle, and the row stays in the list until the sweep — the walk
/// re-checks liveness at every step, so it ticks nothing more.
#[test]
#[ignore = "daily"]
fn a_listener_discarded_row_gets_no_callback() {
    with_counter(|game, l| {
        let first = seeded_row(game, [1, 2, 3, 4], 0);
        let second = seeded_row(game, [5, 6, 7, 8], 0);
        *l.action.lock().unwrap() = OnTick::Remove(second);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [first]);
        // Still in the list — no sweep has run — but its removal is queued.
        assert_eq!(game.resident_entities.general.rows.len(), 2);
        assert!(
            game.persist
                .removals
                .contains(&crate::game::commands::Target::General(second))
        );
        assert_eq!(counter(game, second), 0, "no callback ran for it");
    });
}

/// A discarded row is gone once the removal sweep runs (horizon-rust/horizon#21592):
/// out of the rows the natural mob cap counts, its handle stale, no record
/// saved with its chunk, and nothing ticks.
#[test]
#[ignore = "daily"]
fn a_discarded_row_leaves_at_the_sweep() {
    with_counter(|game, l| {
        let id = seeded_row(game, [1, 2, 3, 4], 0);
        assert!(game.entity(id).unwrap().discard(game));
        game.native_removals_flush();
        assert!(game.persist.removals.is_empty());
        assert!(row_ids(game).is_empty(), "the cap counts no row");
        assert!(game.entity(id).is_none());
        assert!(COUNTER.get(game, Holder::Entity(id)).is_err());
        assert!(game.persist.uuids.get(&id).is_none());
        let chunks = game.entity_chunks(&HashSet::from([(0, 0)]), true);
        assert!(chunks.iter().all(|(_, records)| records.is_empty()));
        tick(game);
        assert!(l.trace.lock().unwrap().is_empty(), "nothing ticked");
    });
}

/// A general row riding a discarded row gets off at the discard: after the
/// sweep it ticks as a root and saves with its chunk.
#[test]
#[ignore = "daily"]
fn a_discarded_vehicles_general_rider_walks_and_saves_as_a_root() {
    with_counter(|game, l| {
        let rider = record_at("mymod:robot", [5, 6, 7, 8], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider]);
        let rider = row_ids(game)[1];
        assert!(game.entity(root).unwrap().discard(game));
        game.native_removals_flush();
        assert_eq!(row_ids(game), [rider]);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [rider]);
        let chunks = game.entity_chunks(&HashSet::from([(0, 0)]), true);
        let records: Vec<_> = chunks.into_iter().flat_map(|(_, r)| r).collect();
        assert_eq!(records.len(), 1, "the rider saves as its own root");
    });
}

/// A sweep set off from inside the walk (here a later row's blast) leaves
/// the discarded row queued: the walk, which reads rows by place, neither
/// panics nor skips a row, and a later sweep takes it out.
#[test]
#[ignore = "daily"]
fn a_sweep_inside_the_walk_defers_the_row_until_after_it() {
    with_counter(|game, l| {
        let first = seeded_row(game, [1, 2, 3, 4], 0);
        let second = seeded_row(game, [5, 6, 7, 8], 0);
        let third = seeded_row(game, [9, 9, 9, 9], 0);
        let fourth = seeded_row(game, [3, 3, 3, 3], 0);
        // The blast needs its chunk loaded.
        if !game.world.chunks.contains_key(&(0, 0)) {
            let chunk = horizon_client::chunk::Chunk::empty(0, 0);
            game.world.chunks.insert((0, 0), Arc::new(chunk));
        }
        *l.action.lock().unwrap() = OnTick::RemoveThenExplode(third);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [first, second, fourth]);
        assert_eq!(row_ids(game), [first, second, third, fourth]);
        game.native_removals_flush();
        assert_eq!(row_ids(game), [first, second, fourth]);
    });
}

/// A general rider gets off at its vehicle's discard, before any sweep:
/// vanilla's `setRemoved` stops every passenger riding straight away, so
/// the rider is a root again while the discarded row still waits in the
/// list, and it ticks as a root in that same pass instead of missing it.
#[test]
#[ignore = "daily"]
fn a_general_rider_gets_off_at_the_discard_before_the_sweep() {
    with_counter(|game, l| {
        let rider = record_at("mymod:robot", [5, 6, 7, 8], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider]);
        let rider = row_ids(game)[1];
        assert!(game.entity(root).unwrap().discard(game));
        // No sweep has run: the discarded row is still listed, its removal
        // queued, and the rider already rides nothing.
        assert_eq!(row_ids(game), [root, rider]);
        assert_eq!(
            game.resident_entities.general.rows[1].mount, None,
            "the rider got off at the discard"
        );
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [rider], "it ticked as a root");
    });
}

/// A rider that discards its vehicle from its own callback advances
/// exactly once: it gets off at the discard, and the root walk reaching
/// its place afterwards does not tick it again as the root it now is.
#[test]
#[ignore = "daily"]
fn a_rider_discarding_its_vehicle_advances_exactly_once() {
    with_counter(|game, l| {
        let rider = record_at("mymod:robot", [5, 6, 7, 8], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider]);
        let rider = row_ids(game)[1];
        *l.action.lock().unwrap() = OnTick::RemoveWhen(rider, root);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [root, rider]);
        assert_eq!(counter(game, rider), 1, "the rider advanced once");
        assert_eq!(
            game.resident_entities.general.rows[1].mount, None,
            "the rider got off at the discard"
        );
    });
}

/// A vehicle that discards itself before its rider is processed: the
/// rider gets off at the discard and still ticks once in that pass, as a
/// root when the walk reaches it.
#[test]
#[ignore = "daily"]
fn a_rider_whose_vehicle_discards_itself_still_ticks_once() {
    with_counter(|game, l| {
        let rider = record_at("mymod:robot", [5, 6, 7, 8], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider]);
        let rider = row_ids(game)[1];
        *l.action.lock().unwrap() = OnTick::Remove(root);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [root, rider]);
        assert_eq!(counter(game, rider), 1, "the rider advanced once");
        assert_eq!(
            game.resident_entities.general.rows[1].mount, None,
            "the rider got off at the discard"
        );
    });
}

/// A cross-level tree teleport from inside the walk refuses instead of
/// shrinking the rows under it: the call answers false, every row stays
/// and ticks, and the same teleport succeeds once the walk is over.
#[test]
#[ignore = "daily"]
fn a_cross_level_teleport_inside_the_walk_refuses_until_after_it() {
    with_counter(|game, l| {
        let first = seeded_row(game, [1, 2, 3, 4], 0);
        let rider = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [5, 6, 7, 8], [0.5, 64.0, 0.5], vec![rider]);
        let rider = row_ids(game)[2];
        let answered = Arc::new(Mutex::new(None));
        *l.action.lock().unwrap() = OnTick::TeleportAcross(root, answered.clone());
        tick(game);
        assert_eq!(*answered.lock().unwrap(), Some(false), "the call refused");
        assert_eq!(row_ids(game), [first, root, rider], "nothing moved");
        assert_eq!(*l.trace.lock().unwrap(), [first, root, rider]);
        assert!(
            game.teleport_general_tree_across(root, crate::game::Dim::Nether, [8.5, 100.0, 8.5])
                .unwrap(),
            "the same teleport succeeds after the walk"
        );
        assert_eq!(row_ids(game), [first]);
    });
}

/// A rider a listener discarded from its vehicle's callback does not tick.
/// Its own rider got off at the discard (`Entity.setRemoved`), so the level's
/// walk ticks that one as a root, once, after the tree.
#[test]
#[ignore = "daily"]
fn a_listener_discarded_rider_leaves_its_own_rider_a_root() {
    with_counter(|game, l| {
        let grandchild = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
        let rider = record_at(
            "mymod:robot",
            [9, 9, 9, 9],
            [0.5, 64.0, 0.5],
            vec![grandchild],
        );
        let sibling = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider, sibling]);
        let ids = row_ids(game);
        *l.action.lock().unwrap() = OnTick::Remove(ids[1]);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [root, ids[3], ids[2]]);
    });
}

/// A rider a listener took off its vehicle mid-pass walks as a root from
/// this same pass: the vehicle's subtree no longer holds it (the edge's
/// mount check), and the root walk reaches its place after the vehicle.
#[test]
#[ignore = "daily"]
fn a_listener_dismounted_rider_walks_as_a_root_after() {
    with_counter(|game, l| {
        let first = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
        let second = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![first, second]);
        let ids = row_ids(game);
        *l.action.lock().unwrap() = OnTick::Dismount(ids[1]);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [root, ids[2], ids[1]]);
        assert_eq!(
            game.resident_entities.general.rows[1].mount, None,
            "the rider got off"
        );
    });
}

/// A row discarded from another row's Pre never reaches its own: no
/// bookkeeping, no Pre of its own, no callback.
#[test]
#[ignore = "daily"]
fn a_row_discarded_from_an_earlier_pre_ticks_nothing() {
    with_counter(|game, l| {
        let first = seeded_row(game, [1, 2, 3, 4], 0);
        let second = seeded_row(game, [5, 6, 7, 8], 0);
        l.pre_on.store(first, std::sync::atomic::Ordering::Relaxed);
        l.pre_victim
            .store(second, std::sync::atomic::Ordering::Relaxed);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [first]);
        assert_eq!(counter(game, second), 0);
    });
}

/// The re-entry oracle: vanilla's `EntityTickList.add` appends to the active
/// map's end, and a level's entities re-enter ticking through the section
/// callbacks when their chunk loads again, so a row that left and returned
/// ticks after a row that joined later and never left. Horizon's join order
/// is that insertion order (Ari's arismoko/horizon#792 ruling); the row's fresh admission on
/// reload is its re-entry.
#[test]
#[ignore = "daily"]
fn a_reloaded_row_reenters_ticking_behind_later_joins() {
    with_counter(|game, l| {
        let early = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], Vec::new());
        let late = spawn_tree(game, [5, 6, 7, 8], [1024.5, 64.0, 0.5], Vec::new());
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [early, late]);
        // The early row's chunk unloads (the later row's stays loaded).
        let mut chunks = game.entity_chunks(&HashSet::from([(0, 0)]), true);
        let (_, mut records) = chunks.remove(0);
        assert_eq!(records.len(), 1);
        l.trace.lock().unwrap().clear();
        // It loads back into a fresh join, behind the row that never left.
        game.load_listed("mymod:robot", None, None, records.remove(0))
            .unwrap();
        let rows = &game.resident_entities.general.rows;
        let reloaded = rows.iter().find(|row| row.uuid == [1, 2, 3, 4]).unwrap();
        let (early_id, early_join) = (reloaded.id, reloaded.join);
        let late_join = rows
            .iter()
            .find(|row| row.uuid == [5, 6, 7, 8])
            .unwrap()
            .join;
        assert!(
            late_join < early_join,
            "the reloaded row rejoined at the end"
        );
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [late, early_id]);
    });
}

/// The save row: a row saved at 41 loads back with its counter and ticks 42
/// from the next phase; its old handle — the id is spent, never reused
/// (`next_entity` only rises) — no longer reaches the row.
#[test]
#[ignore = "daily"]
fn a_reloaded_row_resumes_the_counter_and_refuses_its_old_handle() {
    with_counter(|game, _| {
        let old = seeded_row(game, [1, 2, 3, 4], 41);
        let mut chunks = game.entity_chunks(&HashSet::from([(0, 0)]), true);
        let (_, mut records) = chunks.remove(0);
        game.load_listed("mymod:robot", None, None, records.remove(0))
            .unwrap();
        let rows = &game.resident_entities.general.rows;
        let fresh = rows[0].id;
        assert_ne!(fresh, old);
        assert_eq!(counter(game, fresh), 41);
        assert!(COUNTER.get(game, Holder::Entity(old)).is_err());
        tick(game);
        assert_eq!(counter(game, fresh), 42);
    });
}

/// The parking row: a parked level's rows persist untouched — the pass only
/// runs for the level in place — and the first tick after it returns gives
/// the next count.
#[test]
#[ignore = "daily"]
fn a_parked_level_holds_the_counter_until_it_returns() {
    with_counter(|game, l| {
        let id = seeded_row(game, [1, 2, 3, 4], 41);
        game.enter_level(crate::game::Dim::Nether).unwrap();
        for _ in 0..10 {
            tick(game);
        }
        assert!(l.trace.lock().unwrap().is_empty(), "nothing ticked");
        // The row's counter reads through its own level's routing, so read it
        // once its level is back in place: ten parked ticks left it, and the
        // first tick after the return takes it.
        game.enter_level(crate::game::Dim::Overworld).unwrap();
        assert_eq!(counter(game, id), 41, "the parked level's rows do not tick");
        tick(game);
        assert_eq!(counter(game, id), 42);
    });
}

/// The containment row: a native panic in a row's tick rolls the row's
/// writes back (the counter keeps its value), the later row ticks on, and
/// the panicking row's own next tick proceeds. A subscriber is not
/// auto-disabled.
#[test]
#[ignore = "daily"]
fn a_panicking_row_rolls_back_and_the_next_tick_proceeds() {
    with_counter(|game, l| {
        let first = seeded_row(game, [1, 2, 3, 4], 41);
        let second = seeded_row(game, [5, 6, 7, 8], 7);
        l.panic_on
            .store(first, std::sync::atomic::Ordering::Relaxed);
        tick(game);
        assert_eq!(
            *l.trace.lock().unwrap(),
            [second],
            "only the later row ticked"
        );
        assert_eq!(counter(game, first), 41, "the panic rolled the write back");
        assert_eq!(counter(game, second), 8);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [second, first, second]);
        assert_eq!(counter(game, first), 42);
    });
}

#[test]
#[ignore = "daily"]
fn general_rider_reversed_boarding_survives_index_refresh_and_reload() {
    with_counter(|game, l| {
        let kind = game.res.mob_types().get("minecraft:camel").unwrap().clone();
        let id = game.take_entity_id();
        game.mobs.push(horizon_client::mobs::Mob::new(
            id,
            kind,
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        ));
        let camel = game.entity(id).unwrap();
        let mut riders = [1, 2, 3].map(|n| seeded_row(game, [0, 0, 0, n], 10 * n));
        riders.swap(1, 2);
        for rider in riders {
            assert!(game.entity_start_riding(game.entity(rider).unwrap(), camel, true));
        }
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), riders);
        let mut chunks = game.entity_chunks(&HashSet::from([(0, 0)]), true);
        let (_, mut records) = chunks.pop().unwrap();
        assert_eq!(records.len(), 1);
        let id = game.load_mob(records.pop().unwrap(), None).unwrap();
        let camel = game.entity(id).unwrap();
        let passengers = game.entity_passengers(camel).unwrap();
        let restored: Vec<_> = passengers.iter().map(|p| p.id()).collect();
        l.trace.lock().unwrap().clear();
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), restored);
        assert_eq!(
            restored
                .iter()
                .map(|&id| counter(game, id))
                .collect::<Vec<_>>(),
            [12, 32, 22]
        );

        let to = game.take_entity_id();
        let kind = game
            .res
            .mob_types()
            .get("minecraft:happy_ghast")
            .unwrap()
            .clone();
        game.mobs
            .push(horizon_client::mobs::Mob::new(to, kind, Vec3::ZERO, 0.0));
        *l.action.lock().unwrap() = OnTick::MoveSibling(restored[1], id, to, restored[2]);
        l.trace.lock().unwrap().clear();
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [restored[0], restored[2]]);
        assert_eq!(game.entity_vehicle(passengers[1]), game.entity(to));
        assert_eq!(counter(game, restored[2]), 23);
    });
}

/// The ruling's flat order: the vehicle's Pre, tick and Post, then each
/// passenger's own triple, then that passenger's passengers, depth first —
/// a branching three-generation tree spells its whole pass out.
#[test]
#[ignore = "daily"]
fn every_row_gets_its_pre_tick_post_in_the_flat_rider_order() {
    with_counter(|game, l| {
        let grandchild = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
        let rider = record_at(
            "mymod:robot",
            [9, 9, 9, 9],
            [0.5, 64.0, 0.5],
            vec![grandchild],
        );
        let sibling = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider, sibling]);
        let ids = row_ids(game);
        tick(game);
        assert_eq!(
            *l.events.lock().unwrap(),
            [
                (root, "pre"),
                (root, "tick"),
                (root, "post"),
                (ids[1], "pre"),
                (ids[1], "tick"),
                (ids[1], "post"),
                (ids[2], "pre"),
                (ids[2], "tick"),
                (ids[2], "post"),
                (ids[3], "pre"),
                (ids[3], "tick"),
                (ids[3], "post"),
            ]
        );
    });
}

/// The ruling's cancel rules, the vehicle's side: a canceled vehicle Pre
/// skips only the vehicle — no bookkeeping, no tick, no Post — and its
/// passengers still ride their own ticks.
#[test]
#[ignore = "daily"]
fn a_canceled_vehicle_pre_still_ticks_its_passengers() {
    with_counter(|game, l| {
        let rider = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider]);
        let rider_id = row_ids(game)[1];
        tick(game);
        // Accepted root and rider ticks each advanced their counter once.
        let epoch = game.native_lifecycle.epoch().unwrap();
        for (id, age) in [(root, 1), (rider_id, 1)] {
            assert_eq!(
                mod_api::EntityRef::new(epoch, id).tick_count(game),
                Some(age)
            );
        }
        l.events.lock().unwrap().clear();
        l.cancel_on
            .store(root, std::sync::atomic::Ordering::Relaxed);
        tick(game);
        assert_eq!(
            *l.events.lock().unwrap(),
            [
                (root, "pre"),
                (rider_id, "pre"),
                (rider_id, "tick"),
                (rider_id, "post"),
            ]
        );
        // The canceled vehicle's own tick counter stood still; its passenger ticked.
        let epoch = game.native_lifecycle.epoch().unwrap();
        for (id, age) in [(root, 1), (rider_id, 2)] {
            assert_eq!(
                mod_api::EntityRef::new(epoch, id).tick_count(game),
                Some(age)
            );
        }
        l.cancel_on.store(0, std::sync::atomic::Ordering::Relaxed);
    });
}

/// The ruling's cancel rules, the passenger's side: a canceled passenger
/// Pre skips only its entity tick and its Post — it still follows its
/// vehicle, the bookkeeping runs, and its own passengers still tick. A
/// stack of three covers the depth.
#[test]
#[ignore = "daily"]
fn a_canceled_passenger_still_follows_and_his_passengers_tick() {
    with_counter(|game, l| {
        let bottom = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
        let middle = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], vec![bottom]);
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![middle]);
        let ids = row_ids(game);
        // Start the root at the wrap point: its counter must wrap like vanilla's int.
        game.resident_entities
            .general
            .rows
            .iter_mut()
            .find(|row| row.id == root)
            .unwrap()
            .age = i32::MAX as u32;
        tick(game);
        // The accepted root tick wrapped MAX to MIN; both riders advanced once.
        let epoch = game.native_lifecycle.epoch().unwrap();
        for (id, age) in [(root, i32::MIN), (ids[1], 1), (ids[2], 1)] {
            assert_eq!(
                mod_api::EntityRef::new(epoch, id).tick_count(game),
                Some(age)
            );
        }
        l.events.lock().unwrap().clear();
        l.cancel_on
            .store(ids[1], std::sync::atomic::Ordering::Relaxed);
        tick(game);
        assert_eq!(
            *l.events.lock().unwrap(),
            [
                (root, "pre"),
                (root, "tick"),
                (root, "post"),
                (ids[1], "pre"),
                (ids[2], "pre"),
                (ids[2], "tick"),
                (ids[2], "post"),
            ]
        );
        // The canceled passenger's bookkeeping (including `tick_count`) still ran;
        // only its own tick callback and Post were skipped.
        let epoch = game.native_lifecycle.epoch().unwrap();
        for (id, age) in [(root, i32::MIN + 1), (ids[1], 2), (ids[2], 2)] {
            assert_eq!(
                mod_api::EntityRef::new(epoch, id).tick_count(game),
                Some(age)
            );
        }
        // The canceled passenger still follows its vehicle: its bookkeeping
        // ran, and only its own counter stood still.
        assert_eq!(counter(game, ids[1]), 1);
        assert_eq!(counter(game, root), 2);
        assert_eq!(counter(game, ids[2]), 2);
        l.cancel_on.store(0, std::sync::atomic::Ordering::Relaxed);
    });
}

/// A rider removed in its own Pre — the removal the liveness re-check
/// exists for: it neither ticks nor walks its descendants, however its Pre
/// ended. A stack of three covers the depth: the middle rider's own Pre
/// discards it, and the bottom row, off its vehicle (`Entity.setRemoved`),
/// ticks once as a root of the level's walk.
#[test]
#[ignore = "daily"]
fn a_rider_removed_in_its_own_pre_leaves_its_rider_a_root() {
    with_counter(|game, l| {
        let bottom = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
        let middle = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], vec![bottom]);
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![middle]);
        let ids = row_ids(game);
        tick(game);
        l.events.lock().unwrap().clear();
        // The middle rider's own Pre discards it.
        l.pre_on.store(ids[1], std::sync::atomic::Ordering::Relaxed);
        l.pre_victim
            .store(ids[1], std::sync::atomic::Ordering::Relaxed);
        tick(game);
        assert_eq!(
            *l.events.lock().unwrap(),
            [
                (root, "pre"),
                (root, "tick"),
                (root, "post"),
                (ids[1], "pre"),
                (ids[2], "pre"),
                (ids[2], "tick"),
                (ids[2], "post"),
            ],
            "the removed rider does not tick, its rider ticks as a root"
        );
        assert_eq!(counter(game, ids[1]), 1);
        assert_eq!(counter(game, ids[2]), 2, "the rider ticked once");
        assert_eq!(counter(game, root), 2);
    });
}

/// The same removal with the Pre also canceled: the liveness re-check runs
/// after a canceled Pre too — the cancel skips the rider's tick and Post,
/// not the check — so a rider that removed itself in its canceled Pre
/// leaves its own rider a root, and a live one keeps the ruling's follow.
#[test]
#[ignore = "daily"]
fn a_rider_removed_in_its_own_canceled_pre_leaves_its_rider_a_root() {
    with_counter(|game, l| {
        let bottom = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
        let middle = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], vec![bottom]);
        let root = spawn_tree(game, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![middle]);
        let ids = row_ids(game);
        tick(game);
        l.events.lock().unwrap().clear();
        // The middle rider's own Pre discards it and cancels itself.
        l.cancel_on
            .store(ids[1], std::sync::atomic::Ordering::Relaxed);
        l.pre_on.store(ids[1], std::sync::atomic::Ordering::Relaxed);
        l.pre_victim
            .store(ids[1], std::sync::atomic::Ordering::Relaxed);
        tick(game);
        assert_eq!(
            *l.events.lock().unwrap(),
            [
                (root, "pre"),
                (root, "tick"),
                (root, "post"),
                (ids[1], "pre"),
                (ids[2], "pre"),
                (ids[2], "tick"),
                (ids[2], "post"),
            ]
        );
        assert_eq!(counter(game, ids[2]), 2, "the rider ticked once");
        assert_eq!(counter(game, root), 2);
        l.cancel_on.store(0, std::sync::atomic::Ordering::Relaxed);
    });
}

/// The zero-callback row, with riders: five hundred two-row trees of a
/// type no part subscribes to cost the pass one walk and no callback — no
/// call, no event, no type lookup (the slot resolved without subscribers
/// before the walk began) — and each tree costs its one edge through the
/// rider index, not a scan of the rows. A stable pass allocates nothing:
/// the index's buffers hold their capacity across ticks.
#[test]
#[ignore = "daily"]
fn five_hundred_part_free_trees_walk_each_edge_once_and_allocate_nothing() {
    with_counter(|game, l| {
        for index in 0..500u32 {
            let rider = record_at(
                "mymod:ghost",
                [index as i32, 1, 0, 0],
                [0.5, 64.0, 0.5],
                Vec::new(),
            );
            game.load_listed(
                "mymod:ghost",
                None,
                None,
                record_at(
                    "mymod:ghost",
                    [index as i32, 0, 0, 0],
                    [0.5, 64.0, 0.5],
                    vec![rider],
                ),
            )
            .unwrap();
        }
        assert_eq!(game.resident_entities.general.rows.len(), 1000);
        tick(game);
        assert!(l.trace.lock().unwrap().is_empty());
        // The second pass over unchanged rows reuses the index buffers:
        // their capacity does not grow, which is the allocation the walk
        // itself would have to make.
        let capacity = game
            .resident_entities
            .general
            .riders
            .borrow()
            .first_child
            .capacity();
        tick(game);
        assert_eq!(
            game.resident_entities
                .general
                .riders
                .borrow()
                .first_child
                .capacity(),
            capacity,
            "a stable pass allocates nothing"
        );
        assert_eq!(game.resident_entities.general.rows.len(), 1000);
    });
}

/// arismoko/horizon#3458's first uncovered test, on the tick's own fixture: a row of a
/// missing mod quarantines byte for byte, survives a second save unchanged,
/// and reinstating the mod restores the row with its counter — 41 resumed,
/// 42 on the next tick.
#[test]
#[ignore = "daily"]
fn quarantine_then_reinstall_restores_the_counter() {
    // With the mod: spawn at 41 and save the record out.
    let mut saved = None;
    with_counter(|game, _| {
        let id = seeded_row(game, [1, 2, 3, 4], 41);
        tick(game);
        assert_eq!(counter(game, id), 42);
        let mut chunks = game.entity_chunks(&HashSet::from([(0, 0)]), true);
        let (_, mut records) = chunks.remove(0);
        saved = Some(records.remove(0));
    });
    let saved = saved.unwrap();
    // Without it: the record quarantines (its namespace belongs to no
    // loaded package), and a save of that chunk writes the very same bytes
    // back.
    with_game(|game| {
        game.others.clear();
        game.spawn_loaded_entity((0, 0), saved.clone(), None);
        assert_eq!(game.others.len(), 1);
        let mut chunks = game.entity_chunks(&HashSet::from([(0, 0)]), false);
        let (_, mut records) = chunks.remove(0);
        assert_eq!(records.remove(0), saved, "the second save keeps the bytes");
    });
    // With the mod again: the row returns as itself, counter and all.
    with_counter(|game, l| {
        game.load_listed("mymod:robot", None, None, saved).unwrap();
        let rows = &game.resident_entities.general.rows;
        let id = rows[0].id;
        assert_eq!(rows[0].uuid, [1, 2, 3, 4]);
        assert_eq!(counter(game, id), 42);
        tick(game);
        assert_eq!(*l.trace.lock().unwrap(), [id]);
        assert_eq!(counter(game, id), 43);
    });
}

/// arismoko/horizon#3458's second uncovered test: a summon's insertion of a general type —
/// the path `/summon` drives, `spawn_entity_from_nbt` — answers a target
/// whose network id and position read back (a general row's network id is
/// its own id, until stage 5's tracking gives it a connection-local one).
/// The command's own argument parser still names only vanilla entity types;
/// feeding it the declared general types is the negotiation's follow-up.
#[test]
#[ignore = "daily"]
fn summon_answers_a_target_with_a_network_id() {
    with_counter(|game, _| {
        let mut tag = record_at("mymod:robot", [1, 2, 3, 4], [0.5, 64.0, 0.5], Vec::new());
        if let Tag::Compound(map) = &mut tag {
            map.insert("id".into(), Tag::String("mymod:robot".into()));
        }
        let target = game.spawn_entity_from_nbt(tag).unwrap();
        let rows = &game.resident_entities.general.rows;
        assert_eq!(rows.len(), 1);
        let id = rows[0].id;
        assert_eq!(target, crate::game::commands::Target::General(id));
        assert_eq!(
            game.network_entity_id(crate::game::commands::Target::General(id)),
            Some(id as i32)
        );
        assert_eq!(
            game.target_position(crate::game::commands::Target::General(id)),
            Some([0.5, 64.0, 0.5])
        );
    });
}
