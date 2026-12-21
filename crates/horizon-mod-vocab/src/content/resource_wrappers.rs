//! Wrapper adapters over a [`ResourceHandler`]: restricted views a mod hands out instead of
//! its whole handler, as Fabric's `InsertionOnlyStorage` and `ExtractionOnlyStorage` wrap a
//! storage. A wrapper delegates exactly, reads and the direction it allows alike, and refuses
//! the direction it restricts with 0 in any transaction; there is no simulate flag to pass
//! through, since simulation here is a transaction the caller aborts, and the wrapper hands
//! the transaction it was given to the handler inside unchanged. A wrapper never extends what
//! the handler inside allows: it does not reconfigure it either, so
//! [`set_max_stack_size`](ResourceHandler::set_max_stack_size) is refused. Wrappers compose:
//! over each other, and over a boxed handler, which is itself a handler.
use crate::{ResourceHandler, ServerHost, StorageSlot, Transaction};

/// A handler that only takes in: inserts and reads delegate, extraction always answers 0,
/// as Fabric's `InsertionOnlyStorage`. A machine exposing only insertion to pipes wraps its
/// handler in this and keeps extraction internal.
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: its fields are private, so mods cannot build or destructure it
#[derive(Clone)]
pub struct InsertionOnly<H> {
    handler: H,
}

impl<H> InsertionOnly<H> {
    /// `handler`, reachable for insertion and reads only.
    pub fn new(handler: H) -> Self {
        Self { handler }
    }
    /// The handler inside, unrestricted again.
    pub fn into_inner(self) -> H {
        self.handler
    }
}

impl<R, H: ResourceHandler<R>> ResourceHandler<R> for InsertionOnly<H> {
    fn backing(&self, host: &mut dyn ServerHost, index: usize) -> Option<StorageSlot> {
        self.handler.backing(host, index)
    }
    fn size(&self, host: &mut dyn ServerHost) -> usize {
        self.handler.size(host)
    }
    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<R> {
        self.handler.resource(host, index)
    }
    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        self.handler.amount(host, index)
    }
    fn capacity(&self, host: &mut dyn ServerHost, index: usize, resource: &R) -> u32 {
        self.handler.capacity(host, index, resource)
    }
    fn is_valid(&self, host: &mut dyn ServerHost, index: usize, resource: &R) -> bool {
        self.handler.is_valid(host, index, resource)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &R,
        amount: u32,
    ) -> u32 {
        self.handler.insert(host, tx, index, resource, amount)
    }
    fn extract(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _index: usize,
        _resource: &R,
        _amount: u32,
    ) -> u32 {
        0
    }
    fn insert_any(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &R,
        amount: u32,
    ) -> u32 {
        self.handler.insert_any(host, tx, resource, amount)
    }
    fn extract_any(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _resource: &R,
        _amount: u32,
    ) -> u32 {
        0
    }
}

/// A handler that only gives out: extraction and reads delegate, insertion always answers 0
/// and nothing is valid to insert, as Fabric's `ExtractionOnlyStorage`. Capacity still
/// delegates: it is the physical limit of an index, not permission to insert.
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: its fields are private, so mods cannot build or destructure it
#[derive(Clone)]
pub struct ExtractionOnly<H> {
    handler: H,
}

impl<H> ExtractionOnly<H> {
    /// `handler`, reachable for extraction and reads only.
    pub fn new(handler: H) -> Self {
        Self { handler }
    }
    /// The handler inside, unrestricted again.
    pub fn into_inner(self) -> H {
        self.handler
    }
}

impl<R, H: ResourceHandler<R>> ResourceHandler<R> for ExtractionOnly<H> {
    fn backing(&self, host: &mut dyn ServerHost, index: usize) -> Option<StorageSlot> {
        self.handler.backing(host, index)
    }
    fn size(&self, host: &mut dyn ServerHost) -> usize {
        self.handler.size(host)
    }
    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<R> {
        self.handler.resource(host, index)
    }
    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        self.handler.amount(host, index)
    }
    fn capacity(&self, host: &mut dyn ServerHost, index: usize, resource: &R) -> u32 {
        self.handler.capacity(host, index, resource)
    }
    fn is_valid(&self, _host: &mut dyn ServerHost, _index: usize, _resource: &R) -> bool {
        false
    }
    fn insert(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _index: usize,
        _resource: &R,
        _amount: u32,
    ) -> u32 {
        0
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &R,
        amount: u32,
    ) -> u32 {
        self.handler.extract(host, tx, index, resource, amount)
    }
    fn insert_any(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _resource: &R,
        _amount: u32,
    ) -> u32 {
        0
    }
    fn extract_any(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &R,
        amount: u32,
    ) -> u32 {
        self.handler.extract_any(host, tx, resource, amount)
    }
}

/// One index of a handler as a handler of size 1: index 0 here is `index` inside, and every
/// other index is empty, invalid and immovable. A tank exposing one slot of a larger handler
/// wraps it in this. `insert_any` and `extract_any` reach that one index only, never the
/// handler's other indices.
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: its fields are private, so mods cannot build or destructure it
#[derive(Clone)]
pub struct SingleIndex<H> {
    handler: H,
    index: usize,
}

impl<H> SingleIndex<H> {
    /// Index `index` of `handler`, as a handler of size 1. An `index` the handler does not
    /// have makes an empty handler: reads answer nothing and writes move nothing, exactly as
    /// the handler inside answers for that index.
    pub fn new(handler: H, index: usize) -> Self {
        Self { handler, index }
    }
    /// The index inside this view exposes.
    pub fn index(&self) -> usize {
        self.index
    }
    /// The handler inside, unrestricted again.
    pub fn into_inner(self) -> H {
        self.handler
    }
    /// The index inside that `index` here maps to: only 0 maps anywhere.
    fn at(&self, index: usize) -> Option<usize> {
        (index == 0).then_some(self.index)
    }
}

impl<R, H: ResourceHandler<R>> ResourceHandler<R> for SingleIndex<H> {
    fn backing(&self, host: &mut dyn ServerHost, index: usize) -> Option<StorageSlot> {
        self.handler.backing(host, self.at(index)?)
    }
    fn size(&self, _host: &mut dyn ServerHost) -> usize {
        1
    }
    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<R> {
        self.handler.resource(host, self.at(index)?)
    }
    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        self.at(index)
            .map_or(0, |index| self.handler.amount(host, index))
    }
    fn capacity(&self, host: &mut dyn ServerHost, index: usize, resource: &R) -> u32 {
        self.at(index)
            .map_or(0, |index| self.handler.capacity(host, index, resource))
    }
    fn is_valid(&self, host: &mut dyn ServerHost, index: usize, resource: &R) -> bool {
        self.at(index)
            .is_some_and(|index| self.handler.is_valid(host, index, resource))
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &R,
        amount: u32,
    ) -> u32 {
        self.at(index)
            .map_or(0, |index| self.handler.insert(host, tx, index, resource, amount))
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &R,
        amount: u32,
    ) -> u32 {
        self.at(index).map_or(0, |index| {
            self.handler.extract(host, tx, index, resource, amount)
        })
    }
    fn insert_any(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &R,
        amount: u32,
    ) -> u32 {
        self.handler.insert(host, tx, self.index, resource, amount)
    }
    fn extract_any(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &R,
        amount: u32,
    ) -> u32 {
        self.handler.extract(host, tx, self.index, resource, amount)
    }
}

/// A boxed handler is a handler, delegating every call including
/// [`set_max_stack_size`](ResourceHandler::set_max_stack_size): what lets a wrapper wrap a
/// `Box<dyn ResourceHandler<R>>` from a capability lookup, and a wrapper be boxed as one.
impl<R, H: ResourceHandler<R> + ?Sized> ResourceHandler<R> for Box<H> {
    fn set_max_stack_size(&self, host: &mut dyn ServerHost, tx: &Transaction, limit: u32) -> bool {
        (**self).set_max_stack_size(host, tx, limit)
    }
    fn backing(&self, host: &mut dyn ServerHost, index: usize) -> Option<StorageSlot> {
        (**self).backing(host, index)
    }
    fn size(&self, host: &mut dyn ServerHost) -> usize {
        (**self).size(host)
    }
    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<R> {
        (**self).resource(host, index)
    }
    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        (**self).amount(host, index)
    }
    fn capacity(&self, host: &mut dyn ServerHost, index: usize, resource: &R) -> u32 {
        (**self).capacity(host, index, resource)
    }
    fn is_valid(&self, host: &mut dyn ServerHost, index: usize, resource: &R) -> bool {
        (**self).is_valid(host, index, resource)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &R,
        amount: u32,
    ) -> u32 {
        (**self).insert(host, tx, index, resource, amount)
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &R,
        amount: u32,
    ) -> u32 {
        (**self).extract(host, tx, index, resource, amount)
    }
    fn insert_any(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &R,
        amount: u32,
    ) -> u32 {
        (**self).insert_any(host, tx, resource, amount)
    }
    fn extract_any(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &R,
        amount: u32,
    ) -> u32 {
        (**self).extract_any(host, tx, resource, amount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::entities::EntitiesHost;
    use crate::{HostTransaction, testing::FakeHost};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    struct State {
        slots: RefCell<Vec<Option<(u32, u32)>>>,
        max_stack_set: Cell<bool>,
    }

    #[derive(Clone)]
    struct Slots {
        state: Rc<State>,
    }

    impl Slots {
        fn new(slots: Vec<Option<(u32, u32)>>) -> Self {
            Self {
                state: Rc::new(State {
                    slots: RefCell::new(slots),
                    max_stack_set: Cell::new(false),
                }),
            }
        }

        fn max_stack_set(&self) -> bool {
            self.state.max_stack_set.get()
        }

        fn amounts(&self) -> Vec<u32> {
            self.state
                .slots
                .borrow()
                .iter()
                .map(|slot| slot.map_or(0, |(_, amount)| amount))
                .collect()
        }

        fn insert_at(&self, index: usize, resource: u32, amount: u32) -> u32 {
            let mut slots = self.state.slots.borrow_mut();
            let Some(slot) = slots.get_mut(index) else {
                return 0;
            };
            match slot {
                Some((held, held_amount)) if *held == resource => {
                    let room = 10u32.saturating_sub(*held_amount);
                    let went = amount.min(room);
                    *held_amount += went;
                    went
                }
                None => {
                    let went = amount.min(10);
                    *slot = Some((resource, went));
                    went
                }
                Some(_) => 0,
            }
        }

        fn extract_at(&self, index: usize, resource: u32, amount: u32) -> u32 {
            let mut slots = self.state.slots.borrow_mut();
            let Some(slot) = slots.get_mut(index) else {
                return 0;
            };
            match slot {
                Some((held, held_amount)) if *held == resource => {
                    let came = amount.min(*held_amount);
                    *held_amount -= came;
                    if *held_amount == 0 {
                        *slot = None;
                    }
                    came
                }
                _ => 0,
            }
        }
    }

    impl ResourceHandler<u32> for Slots {
        fn set_max_stack_size(
            &self,
            _host: &mut dyn ServerHost,
            _tx: &Transaction,
            _limit: u32,
        ) -> bool {
            self.state.max_stack_set.set(true);
            true
        }
        fn backing(&self, host: &mut dyn ServerHost, index: usize) -> Option<StorageSlot> {
            if index >= self.state.slots.borrow().len() {
                return None;
            }
            Some(StorageSlot {
                level: host.level("minecraft:overworld").unwrap(),
                pos: [1, 2, 3],
                slot: index,
            })
        }
        fn size(&self, _host: &mut dyn ServerHost) -> usize {
            self.state.slots.borrow().len()
        }
        fn resource(&self, _host: &mut dyn ServerHost, index: usize) -> Option<u32> {
            self.state
                .slots
                .borrow()
                .get(index)
                .and_then(|slot| slot.map(|(resource, _)| resource))
        }
        fn amount(&self, _host: &mut dyn ServerHost, index: usize) -> u32 {
            self.state
                .slots
                .borrow()
                .get(index)
                .and_then(|slot| slot.map(|(_, amount)| amount))
                .unwrap_or(0)
        }
        fn capacity(&self, _host: &mut dyn ServerHost, index: usize, _resource: &u32) -> u32 {
            if index < self.state.slots.borrow().len() {
                10
            } else {
                0
            }
        }
        fn is_valid(&self, _host: &mut dyn ServerHost, index: usize, resource: &u32) -> bool {
            index < self.state.slots.borrow().len() && *resource != 99
        }
        fn insert(
            &self,
            _host: &mut dyn ServerHost,
            _tx: &Transaction,
            index: usize,
            resource: &u32,
            amount: u32,
        ) -> u32 {
            self.insert_at(index, *resource, amount)
        }
        fn extract(
            &self,
            _host: &mut dyn ServerHost,
            _tx: &Transaction,
            index: usize,
            resource: &u32,
            amount: u32,
        ) -> u32 {
            self.extract_at(index, *resource, amount)
        }
        fn insert_any(
            &self,
            _host: &mut dyn ServerHost,
            _tx: &Transaction,
            resource: &u32,
            amount: u32,
        ) -> u32 {
            let mut went = 0;
            let len = self.state.slots.borrow().len();
            for index in (0..len).rev() {
                if went >= amount {
                    break;
                }
                went += self.insert_at(index, *resource, amount - went);
            }
            went
        }
        fn extract_any(
            &self,
            _host: &mut dyn ServerHost,
            _tx: &Transaction,
            resource: &u32,
            amount: u32,
        ) -> u32 {
            let mut came = 0;
            let len = self.state.slots.borrow().len();
            for index in (0..len).rev() {
                if came >= amount {
                    break;
                }
                came += self.extract_at(index, *resource, amount - came);
            }
            came
        }
    }

    #[test]
    fn insertion_only_inserts_and_refuses_extraction() {
        let mut host = FakeHost::new();
        let slots = Slots::new(vec![Some((7, 4)), Some((7, 5)), None]);
        let view = InsertionOnly::new(slots.clone());

        assert_eq!(view.size(&mut host), 3);
        assert_eq!(view.resource(&mut host, 0), Some(7));
        assert_eq!(view.amount(&mut host, 0), 4);
        assert_eq!(view.capacity(&mut host, 1, &7), 10);
        assert!(view.is_valid(&mut host, 1, &7));
        assert_eq!(
            view.backing(&mut host, 2),
            Some(StorageSlot {
                level: host.level("minecraft:overworld").unwrap(),
                pos: [1, 2, 3],
                slot: 2,
            })
        );

        let capped = host.transaction(|host, tx| Ok::<_, ()>(view.insert(host, tx, 1, &7, 15)));
        assert_eq!(capped, Ok(5));
        assert_eq!(slots.amounts(), vec![4, 10, 0]);

        let filled = host.transaction(|host, tx| Ok::<_, ()>(view.insert_any(host, tx, &7, 12)));
        assert_eq!(filled, Ok(12));
        assert_eq!(slots.amounts(), vec![6, 10, 10]);
        assert_eq!(view.amount(&mut host, 2), 10);
        assert_eq!(view.amount(&mut host, 1), 10);

        let before = slots.amounts();
        let refused = host.transaction(|host, tx| {
            let direct = view.extract(host, tx, 0, &7, 4);
            let any = view.extract_any(host, tx, &7, 4);
            assert_eq!(direct, 0);
            assert_eq!(any, 0);
            Err::<(), _>(())
        });
        assert_eq!(refused, Err(()));
        assert_eq!(slots.amounts(), before);

        let max = host.transaction(|host, tx| Ok::<_, ()>(view.set_max_stack_size(host, tx, 16)));
        assert_eq!(max, Ok(false));
        assert!(!slots.max_stack_set());
    }

    #[test]
    fn extraction_only_extracts_and_refuses_insertion() {
        let mut host = FakeHost::new();
        let slots = Slots::new(vec![Some((7, 5)), None, Some((7, 6)), Some((8, 2))]);
        let view = ExtractionOnly::new(slots.clone());

        assert_eq!(view.size(&mut host), 4);
        assert_eq!(view.resource(&mut host, 0), Some(7));
        assert_eq!(view.amount(&mut host, 2), 6);
        assert_eq!(view.capacity(&mut host, 1, &7), 10);
        assert!(!view.is_valid(&mut host, 1, &7));

        let before = slots.amounts();
        let refused = host.transaction(|host, tx| {
            let direct = view.insert(host, tx, 0, &7, 5);
            let any = view.insert_any(host, tx, &7, 5);
            assert_eq!(direct, 0);
            assert_eq!(any, 0);
            Ok::<_, ()>(())
        });
        assert_eq!(refused, Ok(()));
        assert_eq!(slots.amounts(), before);

        let took = host.transaction(|host, tx| {
            let same = view.extract(host, tx, 0, &7, 2);
            let other = view.extract(host, tx, 3, &7, 2);
            assert_eq!(same, 2);
            assert_eq!(other, 0);
            Ok::<_, ()>(same + other)
        });
        assert_eq!(took, Ok(2));
        assert_eq!(slots.amounts(), vec![3, 0, 6, 2]);

        let drained = host.transaction(|host, tx| Ok::<_, ()>(view.extract_any(host, tx, &7, 4)));
        assert_eq!(drained, Ok(4));
        assert_eq!(slots.amounts(), vec![3, 0, 2, 2]);

        let rest = host.transaction(|host, tx| Ok::<_, ()>(view.extract_any(host, tx, &7, 10)));
        assert_eq!(rest, Ok(5));
        assert_eq!(slots.amounts(), vec![0, 0, 0, 2]);

        let max = host.transaction(|host, tx| Ok::<_, ()>(view.set_max_stack_size(host, tx, 16)));
        assert_eq!(max, Ok(false));
        assert!(!slots.max_stack_set());
    }

    #[test]
    fn single_index_maps_one_index() {
        let mut host = FakeHost::new();
        let slots = Slots::new(vec![None, Some((7, 10)), Some((8, 1))]);
        let view = SingleIndex::new(slots.clone(), 1);

        assert_eq!(view.size(&mut host), 1);
        assert_eq!(view.index(), 1);
        assert_eq!(view.resource(&mut host, 0), Some(7));
        assert_eq!(view.amount(&mut host, 0), 10);
        assert_eq!(view.capacity(&mut host, 0, &7), 10);
        assert!(!view.is_valid(&mut host, 0, &99));
        assert_eq!(
            view.backing(&mut host, 0),
            Some(StorageSlot {
                level: host.level("minecraft:overworld").unwrap(),
                pos: [1, 2, 3],
                slot: 1,
            })
        );

        assert_eq!(view.resource(&mut host, 1), None);
        assert_eq!(view.amount(&mut host, 1), 0);
        assert_eq!(view.capacity(&mut host, 1, &7), 0);
        assert!(!view.is_valid(&mut host, 1, &7));
        assert_eq!(view.backing(&mut host, 1), None);
        let out_of_range = host.transaction(|host, tx| {
            let inserted = view.insert(host, tx, 1, &7, 5);
            let extracted = view.extract(host, tx, 1, &7, 5);
            assert_eq!(inserted, 0);
            assert_eq!(extracted, 0);
            Ok::<_, ()>(())
        });
        assert_eq!(out_of_range, Ok(()));

        let filled = host.transaction(|host, tx| Ok::<_, ()>(view.insert_any(host, tx, &9, 5)));
        assert_eq!(filled, Ok(0));
        assert_eq!(slots.amounts(), vec![0, 10, 1]);

        let drained = host.transaction(|host, tx| Ok::<_, ()>(view.extract_any(host, tx, &7, 10)));
        assert_eq!(drained, Ok(10));
        assert_eq!(slots.amounts(), vec![0, 0, 1]);

        let inserted = host.transaction(|host, tx| Ok::<_, ()>(view.insert(host, tx, 0, &9, 4)));
        assert_eq!(inserted, Ok(4));
        assert_eq!(slots.amounts(), vec![0, 4, 1]);

        let inner = view.into_inner();
        assert_eq!(inner.resource(&mut host, 0), None);
        assert_eq!(inner.resource(&mut host, 1), Some(9));
        assert_eq!(inner.amount(&mut host, 1), 4);
        assert_eq!(inner.resource(&mut host, 2), Some(8));
        assert_eq!(inner.amount(&mut host, 2), 1);
    }

    #[test]
    fn wrappers_compose_over_a_boxed_handler() {
        let mut host = FakeHost::new();

        let inner = Slots::new(vec![None, None]);
        let boxed: Box<dyn ResourceHandler<u32>> = Box::new(inner.clone());
        let insertion = InsertionOnly::new(boxed);
        let inserted = host.transaction(|host, tx| Ok::<_, ()>(insertion.insert(host, tx, 0, &7, 5)));
        assert_eq!(inserted, Ok(5));
        assert_eq!(inner.amount(&mut host, 0), 5);
        let extracted = host.transaction(|host, tx| {
            let direct = insertion.extract(host, tx, 0, &7, 5);
            let any = insertion.extract_any(host, tx, &7, 5);
            assert_eq!(direct, 0);
            assert_eq!(any, 0);
            Ok::<_, ()>(())
        });
        assert_eq!(extracted, Ok(()));
        assert_eq!(inner.amount(&mut host, 0), 5);

        let extract_slots = Slots::new(vec![Some((7, 4))]);
        let extraction: Box<dyn ResourceHandler<u32>> =
            Box::new(ExtractionOnly::new(extract_slots.clone()));
        let took = host.transaction(|host, tx| Ok::<_, ()>(extraction.extract(host, tx, 0, &7, 2)));
        assert_eq!(took, Ok(2));
        assert_eq!(extract_slots.amount(&mut host, 0), 2);
        let refused = host.transaction(|host, tx| {
            let inserted = extraction.insert(host, tx, 0, &7, 5);
            let any = extraction.insert_any(host, tx, &7, 5);
            assert_eq!(inserted, 0);
            assert_eq!(any, 0);
            Ok::<_, ()>(())
        });
        assert_eq!(refused, Ok(()));
        assert_eq!(extract_slots.amount(&mut host, 0), 2);

        let plain_slots = Slots::new(vec![None]);
        let plain: Box<dyn ResourceHandler<u32>> = Box::new(plain_slots.clone());
        let set = host.transaction(|host, tx| Ok::<_, ()>(plain.set_max_stack_size(host, tx, 16)));
        assert_eq!(set, Ok(true));
        assert!(plain_slots.max_stack_set());

        let nested_slots = Slots::new(vec![None, None]);
        let nested = SingleIndex::new(InsertionOnly::new(nested_slots.clone()), 1);
        let landed = host.transaction(|host, tx| Ok::<_, ()>(nested.insert_any(host, tx, &7, 5)));
        assert_eq!(landed, Ok(5));
        assert_eq!(nested.amount(&mut host, 0), 5);
        assert_eq!(nested_slots.amount(&mut host, 0), 0);
        assert_eq!(nested_slots.amount(&mut host, 1), 5);
        let refused = host.transaction(|host, tx| {
            let any = nested.extract_any(host, tx, &7, 5);
            assert_eq!(any, 0);
            Ok::<_, ()>(())
        });
        assert_eq!(refused, Ok(()));
        assert_eq!(nested_slots.amount(&mut host, 1), 5);
    }
}
