//! #20596: `general_entity_tick` for a mob whose type a mod declared from a
//! vanilla template, through the real creature pass. The fixture type
//! `mymod:citizen` is the wandering trader's mob type under the mod's id, as
//! the content loader builds a `"template": "minecraft:wandering_trader"`
//! row; its part advances a counter attachment through the `ServerHost` the
//! hook carries and records what it saw.
use super::super::*;
use crate::game::Dim;
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::chunk::Chunk;
use horizon_core::nbt::{Compound, Tag};
use mod_api::{
    AttachmentCodec, AttachmentError, AttachmentType, EntityPart, EntityTickListenedEvent,
    EntityTickPreEvent, Flow, GeneralEntityTickEvent, Holder, Hooks, Registrar, ServerHost,
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

static COUNTER: AttachmentType<i32> = AttachmentType {
    namespace: "mymod",
    name: "citizen_counter",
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

/// The pass's moments in call order: a mob's id and what it heard.
type Events = Arc<Mutex<Vec<(u32, &'static str)>>>;

/// The citizen's (and, for the vanilla row, the trader's) part: one counter
/// step through the host, the mob's `tickCount` as the hook sees it, and a
/// panic after its write on the mob `panic_on` names.
struct Citizen {
    events: Events,
    ages: Arc<Mutex<Vec<(u32, Option<i32>)>>>,
    panic_on: Arc<AtomicU32>,
    deeds: Deeds,
}

#[mod_api::horizon_part]
impl EntityPart for Citizen {
    fn general_entity_tick(
        &self,
        host: &mut dyn ServerHost,
        event: &mut GeneralEntityTickEvent<'_>,
    ) {
        let id = event.entity.id();
        let holder = Holder::Entity(id);
        let value = COUNTER.get(host, holder).unwrap() + 1;
        COUNTER.set(host, holder, value).unwrap();
        self.ages
            .lock()
            .unwrap()
            .push((id, event.entity.tick_count(host)));
        self.events.lock().unwrap().push((id, "tick"));
        for &(_, deed) in self.deeds.lock().unwrap().iter().filter(|d| d.0 == id) {
            match deed {
                Deed::Move(other, to) => {
                    assert!(host.entity(other).unwrap().teleport_to(host, to, None));
                }
                Deed::Discard(other) => assert!(host.entity(other).unwrap().discard(host)),
            }
        }
        if self.panic_on.load(Ordering::Relaxed) == id {
            panic!("citizen tick boom");
        }
    }
}

/// Attaches the part to `mymod:citizen` and to vanilla's
/// `minecraft:wandering_trader`, and listens to the global tick pair (per
/// entity for the citizen when `each`).
struct Declare {
    events: Events,
    ages: Arc<Mutex<Vec<(u32, Option<i32>)>>>,
    panic_on: Arc<AtomicU32>,
    deeds: Deeds,
    each: bool,
}

#[mod_api::__subscriptions]
impl Hooks for Declare {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        for kind in ["mymod:citizen", "minecraft:wandering_trader"] {
            r.entity_part(
                kind,
                Citizen {
                    events: self.events.clone(),
                    ages: self.ages.clone(),
                    panic_on: self.panic_on.clone(),
                    deeds: self.deeds.clone(),
                },
            );
        }
        if self.each {
            r.entity_tick_each("mymod:citizen");
        }
    }
    fn entity_tick_listened(&self, _: &mut dyn ServerHost, event: &mut EntityTickListenedEvent) {
        event.listened = true;
    }
    fn entity_tick_pre(&self, _: &mut dyn ServerHost, event: &mut EntityTickPreEvent<'_>) -> Flow {
        self.events.lock().unwrap().push((event.entity, "pre"));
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

/// What a citizen's tick also does to another mob, by the id of the citizen that does it.
type Deeds = Arc<Mutex<Vec<(u32, Deed)>>>;
#[derive(Clone, Copy)]
enum Deed {
    Move(u32, [f64; 3]),
    Discard(u32),
}

/// The test's handles into the fixture's listeners.
struct Levers {
    events: Events,
    ages: Arc<Mutex<Vec<(u32, Option<i32>)>>>,
    panic_on: Arc<AtomicU32>,
    deeds: Deeds,
}

const CITIZEN_A: u32 = 81;
const CITIZEN_B: u32 = 82;
const TRADER: u32 = 83;

/// Two idle citizens and one idle vanilla wandering trader, in that join
/// order, in an entity-ticking chunk of a server game, each counter at 40.
fn with_citizens(each: bool, test: impl FnOnce(&mut Game<'_>, Levers)) {
    let declare = Declare {
        events: Arc::default(),
        ages: Arc::default(),
        panic_on: Arc::new(AtomicU32::new(0)),
        deeds: Arc::default(),
        each,
    };
    let levers = Levers {
        events: declare.events.clone(),
        ages: declare.ages.clone(),
        panic_on: declare.panic_on.clone(),
        deeds: declare.deeds.clone(),
    };
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mymod", Box::new(declare))].into();
    let root = std::env::temp_dir().join(format!(
        "horizon-template-tick-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.world_root = root.clone();
            game.enter_level(Dim::Overworld).unwrap();
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            assert!(
                game.entity_ticking_area()(1, 0),
                "fixture chunk is not entity-ticking"
            );
            let trader = game
                .res
                .mob_types()
                .get("minecraft:wandering_trader")
                .unwrap()
                .clone();
            // The content loader's copy: the template's mob under the mod's id.
            let citizen = Arc::new(horizon_client::mobs::MobType {
                id: "mymod:citizen".to_owned(),
                ..(*trader).clone()
            });
            for (id, kind, x) in [
                (CITIZEN_A, &citizen, 1.0f64),
                (CITIZEN_B, &citizen, 3.0),
                (TRADER, &trader, 5.0),
            ] {
                let mut mob = Mob::new(id, Arc::clone(kind), Vec3::new(x, 80.0, 0.5), 0.0);
                mob.no_ai = true;
                mob.no_gravity = true;
                mob.on_ground = true;
                game.mobs.push(mob);
            }
            let _world = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            for id in [CITIZEN_A, CITIZEN_B, TRADER] {
                COUNTER.set(game, Holder::Entity(id), 40).unwrap();
            }
            test(game, levers)
        })
    });
    let _ = std::fs::remove_dir_all(&root);
}

fn counter(game: &mut Game<'_>, id: u32) -> i32 {
    COUNTER.get(game, Holder::Entity(id)).unwrap()
}

/// Each citizen hears one tick per pass, after its template's tick (its
/// `tickCount` already counts this pass), and writes through the host.
#[test]
#[ignore = "daily"]
fn a_template_mob_hears_its_own_tick_after_the_template_tick_each_pass() {
    with_citizens(false, |game, l| {
        game.tick_creature_entities().unwrap();
        assert_eq!(counter(game, CITIZEN_A), 41);
        assert_eq!(counter(game, CITIZEN_B), 41);
        game.tick_creature_entities().unwrap();
        assert_eq!(counter(game, CITIZEN_A), 42);
        assert_eq!(counter(game, CITIZEN_B), 42);
        assert_eq!(
            *l.ages.lock().unwrap(),
            [
                (CITIZEN_A, Some(1)),
                (CITIZEN_B, Some(1)),
                (CITIZEN_A, Some(2)),
                (CITIZEN_B, Some(2)),
            ]
        );
        // The mob after it sees what a citizen's tick did to another one: the trader
        // pushes the citizen moved beside it, whose own turn is over.
        let moved = |game: &Game<'_>| {
            game.mobs
                .iter()
                .find(|m| m.id == CITIZEN_A)
                .unwrap()
                .velocity
        };
        assert_eq!(moved(game).x, 0.0);
        let beside_the_trader = Deed::Move(CITIZEN_A, [4.75, 80.0, 0.5]);
        *l.deeds.lock().unwrap() = vec![(CITIZEN_B, beside_the_trader)];
        game.tick_creature_entities().unwrap();
        assert!(
            moved(game).x < 0.0,
            "the trader did not push the moved citizen"
        );
        // A mob discarded in another's tick gets no turn.
        *l.deeds.lock().unwrap() = vec![(CITIZEN_A, Deed::Discard(CITIZEN_B))];
        game.tick_creature_entities().unwrap();
        l.deeds.lock().unwrap().clear();
        assert_eq!(l.ages.lock().unwrap().last(), Some(&(CITIZEN_A, Some(4))));
        // A crowd of them: each tick makes a row or two again, not the crowd's (#32591).
        let kind = game.mobs[0].kind.clone();
        for i in 0..60 {
            let at = Vec3::new(
                1.0 + f64::from(i % 8) * 1.5,
                90.0 + f64::from(i / 8) * 3.0,
                8.5,
            );
            let mut mob = Mob::new(200 + i, Arc::clone(&kind), at, 0.0);
            mob.no_ai = true;
            mob.no_gravity = true;
            game.mobs.push(mob);
        }
        let rows = &super::super::borrowed_tick::CALLBACK_ROWS;
        rows.set(0);
        game.tick_creature_entities().unwrap();
        assert_eq!(counter(game, 259), 1, "the last of the crowd was told");
        assert!(rows.get() <= 3 * game.mobs.len(), "{} rows", rows.get());
    });
}

/// A part on a vanilla type still hears nothing from this hook: vanilla's
/// own families are #6509's.
#[test]
#[ignore = "daily"]
fn a_vanilla_mob_with_the_same_part_hears_no_tick() {
    with_citizens(false, |game, l| {
        game.tick_creature_entities().unwrap();
        assert_eq!(counter(game, TRADER), 40);
        assert!(
            !l.ages.lock().unwrap().iter().any(|(id, _)| *id == TRADER),
            "the vanilla trader heard the tick"
        );
    });
}

/// With per-entity Pre/Post asked for the type, each citizen's tick sits
/// between its own Pre and Post, in join order.
#[test]
#[ignore = "daily"]
fn a_template_mob_tick_runs_between_its_own_pre_and_post() {
    with_citizens(true, |game, l| {
        game.tick_creature_entities().unwrap();
        let events: Vec<_> = l
            .events
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|(id, _)| *id != TRADER)
            .collect();
        assert_eq!(
            events,
            [
                (CITIZEN_A, "pre"),
                (CITIZEN_A, "tick"),
                (CITIZEN_A, "post"),
                (CITIZEN_B, "pre"),
                (CITIZEN_B, "tick"),
                (CITIZEN_B, "post"),
            ]
        );
    });
}

/// A panicking part's writes roll back and the pass goes on: the next
/// citizen ticks and the mob list is whole.
#[test]
#[ignore = "daily"]
fn a_panicking_template_tick_rolls_back_and_the_pass_goes_on() {
    with_citizens(false, |game, l| {
        l.panic_on.store(CITIZEN_A, Ordering::Relaxed);
        game.tick_creature_entities().unwrap();
        assert_eq!(counter(game, CITIZEN_A), 40, "the panicking write stayed");
        assert_eq!(counter(game, CITIZEN_B), 41);
        let mut ids: Vec<_> = game.mobs.iter().map(|m| m.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, [CITIZEN_A, CITIZEN_B, TRADER]);
    });
}

/// A mob of the type copying `minecraft:mannequin`, static (immovable, invulnerable, no
/// player near), still hears its tick each pass: the static-mannequin shortcut, which skips
/// the full tick, is for types that don't hear one.
#[test]
#[ignore = "daily"]
fn a_static_mannequin_template_mob_still_hears_its_tick() {
    const MANNEQUIN: u32 = 84;
    with_citizens(false, |game, _| {
        let template = game
            .res
            .mob_types()
            .get("minecraft:mannequin")
            .unwrap()
            .clone();
        let kind = Arc::new(horizon_client::mobs::MobType {
            id: "mymod:citizen".to_owned(),
            ..(*template).clone()
        });
        let mut mob = Mob::new(MANNEQUIN, kind, Vec3::new(7.0, 80.0, 0.5), 0.0);
        mob.no_gravity = true;
        mob.on_ground = true;
        mob.invulnerable_flag = true;
        mob.extra.immovable = true;
        game.mobs.push(mob);
        COUNTER.set(game, Holder::Entity(MANNEQUIN), 40).unwrap();
        for _ in 0..4 {
            game.tick_creature_entities().unwrap();
        }
        assert!(
            game.mobs
                .iter()
                .any(|m| m.id == MANNEQUIN && m.is_static_mannequin()),
            "the fixture's mannequin is static"
        );
        assert_eq!(counter(game, MANNEQUIN), 44);
    });
}
