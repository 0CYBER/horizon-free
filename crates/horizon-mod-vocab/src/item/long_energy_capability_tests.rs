use super::*;
use crate::prelude::BlockEntitiesHost;
use crate::{BlockEntityRef, Compound, HostTransaction, Tag, testing::FakeHost};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// A mod's own 64-bit buffer of a capacity, shared with the test to read back, recording the
/// last amount it was asked to move.
#[derive(Clone)]
struct Buffer {
    held: Arc<AtomicU64>,
    asked: Arc<AtomicU64>,
    capacity: u64,
}
impl Buffer {
    fn new(held: u64, capacity: u64) -> Self {
        Self {
            held: Arc::new(AtomicU64::new(held)),
            asked: Arc::new(AtomicU64::new(0)),
            capacity,
        }
    }
    fn held(&self) -> u64 {
        self.held.load(Ordering::Relaxed)
    }
    fn asked(&self) -> u64 {
        self.asked.load(Ordering::Relaxed)
    }
}
impl LongEnergyHandler for Buffer {
    fn amount(&self, _: &mut dyn ServerHost) -> u64 {
        self.held()
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u64 {
        self.capacity
    }
    fn insert(&self, _: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
        self.asked.store(amount, Ordering::Relaxed);
        let went = amount.min(self.capacity - self.held());
        self.held.fetch_add(went, Ordering::Relaxed);
        went
    }
    fn extract(&self, _: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
        self.asked.store(amount, Ordering::Relaxed);
        let came = amount.min(self.held());
        self.held.fetch_sub(came, Ordering::Relaxed);
        came
    }
}

/// A 32-bit handler that takes and gives whatever it is asked, recording the last request.
#[derive(Clone, Default)]
struct Narrow(Arc<AtomicU64>);
impl EnergyHandler for Narrow {
    fn amount(&self, _: &mut dyn ServerHost) -> u32 {
        7
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u32 {
        u32::MAX
    }
    fn insert(&self, _: &mut dyn ServerHost, _: &Transaction, amount: u32) -> u32 {
        self.0.store(u64::from(amount), Ordering::Relaxed);
        amount
    }
    fn extract(&self, _: &mut dyn ServerHost, _: &Transaction, amount: u32) -> u32 {
        self.0.store(u64::from(amount), Ordering::Relaxed);
        amount
    }
}

fn capability(handler: impl LongEnergyHandler + 'static) -> Capability<dyn LongEnergyHandler> {
    Capability {
        handler: Box::new(handler),
        owner: None,
    }
}

const PAST_U32: u64 = u32::MAX as u64 + 5;

#[test]
fn a_widened_handler_reads_exactly_and_moves_at_most_u32_max_a_call() {
    let narrow = Narrow::default();
    let wide = WideningEnergyHandler::new(Box::new(narrow.clone()));
    let mut fake = FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    assert_eq!(
        (wide.amount(host), wide.capacity(host)),
        (7, u64::from(u32::MAX))
    );
    let went = host.transaction(|host, tx| Ok::<_, ()>(wide.insert(host, tx, PAST_U32)));
    assert_eq!(went, Ok(u64::from(u32::MAX)));
    assert_eq!(narrow.0.load(Ordering::Relaxed), u64::from(u32::MAX));
    let came = host.transaction(|host, tx| Ok::<_, ()>(wide.extract(host, tx, 40)));
    assert_eq!(came, Ok(40));
    assert_eq!(narrow.0.load(Ordering::Relaxed), 40);
}

#[test]
fn a_clamped_handler_saturates_its_readings_and_moves_exactly() {
    let buffer = Buffer::new(PAST_U32, u64::MAX);
    let clamped = ClampingEnergyHandler::new(Box::new(buffer.clone()));
    let mut fake = FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    assert_eq!(
        (clamped.amount(host), clamped.capacity(host)),
        (u32::MAX, u32::MAX)
    );
    let came = host.transaction(|host, tx| Ok::<_, ()>(clamped.extract(host, tx, u32::MAX)));
    assert_eq!(came, Ok(u32::MAX));
    assert_eq!((buffer.asked(), buffer.held()), (u64::from(u32::MAX), 5));
    let went = host.transaction(|host, tx| Ok::<_, ()>(clamped.insert(host, tx, 12)));
    assert_eq!(went, Ok(12));
    assert_eq!((buffer.asked(), buffer.held()), (12, 17));
}

/// A handler that writes a journaled block entity, then answers one more than it was asked.
struct Overanswering(BlockEntityRef);
impl LongEnergyHandler for Overanswering {
    fn amount(&self, _: &mut dyn ServerHost) -> u64 {
        0
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u64 {
        u64::MAX
    }
    fn insert(&self, host: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
        let written: Compound = [("energy".into(), Tag::Int(9))].into_iter().collect();
        assert_eq!(self.0.merge_data(host, written), Ok(true));
        amount + 1
    }
    fn extract(&self, _: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
        amount + 1
    }
}

#[test]
fn a_clamped_overanswer_to_a_u32_max_request_is_rolled_back_and_reads_zero() {
    let mut fake = FakeHost::new();
    let level = fake.level.level();
    fake.level.block_entity([0, 64, 0]);
    let battery = fake.block_entity(level, [0, 64, 0]).unwrap();
    let clamped = ClampingEnergyHandler::new(Box::new(Overanswering(battery)));
    let host: &mut dyn ServerHost = &mut fake;
    let went = host.transaction(|host, tx| Ok::<_, ()>(clamped.insert(host, tx, u32::MAX)));
    assert_eq!(went, Ok(0));
    assert_eq!(battery.data(&fake), Some(Compound::new()));
    let host: &mut dyn ServerHost = &mut fake;
    let came = host.transaction(|host, tx| Ok::<_, ()>(clamped.extract(host, tx, u32::MAX)));
    assert_eq!(came, Ok(0));
    // Below `u32::MAX` the answer is the caller's to check, so it shows.
    let went = host.transaction(|host, tx| Ok::<_, ()>(clamped.insert(host, tx, 5)));
    assert_eq!(went, Ok(6));
    let came = host.transaction(|host, tx| Ok::<_, ()>(clamped.extract(host, tx, 5)));
    assert_eq!(came, Ok(6));
}

/// A handler that writes a journaled block entity and answers honestly.
struct JournaledWrite(BlockEntityRef);
impl LongEnergyHandler for JournaledWrite {
    fn amount(&self, _: &mut dyn ServerHost) -> u64 {
        0
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u64 {
        u64::MAX
    }
    fn insert(&self, host: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
        let written: Compound = [("energy".into(), Tag::Int(9))].into_iter().collect();
        assert_eq!(self.0.merge_data(host, written), Ok(true));
        amount
    }
    fn extract(&self, host: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
        let written: Compound = [("energy".into(), Tag::Int(9))].into_iter().collect();
        assert_eq!(self.0.merge_data(host, written), Ok(true));
        amount
    }
}

#[test]
fn a_clamped_u32_max_call_refuses_a_stale_or_outer_transaction() {
    let mut fake = FakeHost::new();
    let level = fake.level.level();
    fake.level.block_entity([0, 64, 0]);
    let battery = fake.block_entity(level, [0, 64, 0]).unwrap();
    let clamped = ClampingEnergyHandler::new(Box::new(JournaledWrite(battery)));
    let host: &mut dyn ServerHost = &mut fake;
    // Retain a transaction token past its closure, as a mod can via `transaction_current()`.
    let stale = host
        .transaction(|host, _| Ok::<_, ()>(host.transaction_current().unwrap()))
        .unwrap();
    assert_eq!(clamped.insert(host, &stale, u32::MAX), 0);
    assert_eq!(clamped.extract(host, &stale, u32::MAX), 0);
    // Inside another transaction, the stale token must still be refused.
    let stale_inside =
        host.transaction(|host, _| Ok::<_, ()>(clamped.insert(host, &stale, u32::MAX)));
    assert_eq!(stale_inside, Ok(0));
    // An outer open token must not be redirected into a nested transaction.
    let outer_inside = host.transaction(|host, outer| {
        host.transaction(|host, _| Ok::<_, ()>(clamped.insert(host, outer, u32::MAX)))
    });
    assert_eq!(outer_inside, Ok(0));
    assert_eq!(battery.data(&fake), Some(Compound::new()));
}

#[test]
fn a_limiting_long_handler_passes_at_most_its_limit_per_call() {
    let buffer = Buffer::new(0, u64::MAX);
    let limited = LimitingLongEnergyHandler::new(Box::new(buffer.clone()), PAST_U32, 0);
    let mut fake = FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    let went = host.transaction(|host, tx| Ok::<_, ()>(limited.insert(host, tx, u64::MAX)));
    assert_eq!(went, Ok(PAST_U32));
    assert_eq!(buffer.held(), PAST_U32);
    let came = host.transaction(|host, tx| Ok::<_, ()>(limited.extract(host, tx, 5)));
    assert_eq!(came, Ok(0));
}

#[test]
fn a_long_move_carries_more_than_u32_max_in_one_call() {
    let buffer = Buffer::new(0, PAST_U32);
    let source = capability(InfiniteLongEnergyHandler);
    let target = capability(buffer.clone());
    let mut fake = FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    // The buffer isn't journaled, so ask only what it takes: a partial take would be undone and
    // retried, and the retry would find it already full.
    let moved = host.transaction(|host, tx| move_long_energy(host, &source, &target, PAST_U32, tx));
    assert_eq!(moved, Ok(PAST_U32));
    assert_eq!(buffer.held(), PAST_U32);
    assert!(target.is_full(host));
    let voided = host.transaction(|host, tx| {
        move_long_energy(
            host,
            &target,
            &capability(VoidingLongEnergyHandler),
            u64::MAX,
            tx,
        )
    });
    assert_eq!(voided, Ok(PAST_U32));
    assert_eq!(buffer.held(), 0);
}

#[test]
fn the_long_comparator_reads_vanillas_steps_without_overflowing_at_u64_max() {
    let mut fake = FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    let signal = |host: &mut dyn ServerHost, held, capacity| {
        capability(Buffer::new(held, capacity)).comparator_signal(host)
    };
    assert_eq!(signal(&mut *host, 0, u64::MAX), 0);
    assert_eq!(signal(&mut *host, u64::MAX, u64::MAX), 15);
    // 1 + floor(14 * (u64::MAX / 2) / u64::MAX).
    assert_eq!(signal(&mut *host, u64::MAX / 2, u64::MAX), 7);
    assert_eq!(signal(&mut *host, 50, 100), 8);
}

#[test]
fn each_energy_key_names_its_twin_and_no_other_capability_has_one() {
    for (narrow, wide) in [
        (ENERGY.name, ENERGY_LONG.name),
        (ITEM_ENERGY.name, ITEM_ENERGY_LONG.name),
        (ENTITY_ENERGY.name, ENTITY_ENERGY_LONG.name),
    ] {
        assert_eq!(energy_twin(narrow), Some(wide));
        assert_eq!(energy_twin(wide), Some(narrow));
    }
    assert_eq!(energy_twin(crate::ITEMS.name), None);
}

#[test]
fn energy_moves_refuse_closed_and_outer_transactions() {
    let mut fake = FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    let buffer = Buffer::new(0, 10);
    let source = capability(InfiniteLongEnergyHandler);
    let target = capability(buffer.clone());
    let narrow = || -> Capability<dyn EnergyHandler> {
        Capability {
            handler: Box::new(Narrow::default()),
            owner: None,
        }
    };
    let attempt = |host: &mut dyn ServerHost, tx: &Transaction| {
        let long = move_long_energy(host, &source, &target, 1, tx);
        let short = crate::move_energy(host, &narrow(), &narrow(), 1, tx);
        assert_eq!((long, short), (Ok(0), Ok(0)));
        assert_eq!(buffer.held(), 0);
    };
    let stale = host
        .transaction(|host, _| Ok::<_, ()>(host.transaction_current().unwrap()))
        .unwrap();
    attempt(host, &stale);
    host.transaction(|host, outer| {
        host.transaction(|host, _| {
            attempt(host, outer);
            Ok::<_, ()>(())
        })
    })
    .unwrap();
}
