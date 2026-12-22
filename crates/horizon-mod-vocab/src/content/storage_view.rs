//! Live views over a [`ResourceHandler`]'s indices, as Fabric's `StorageView` and
//! `Storage.iterator()` walk a storage without knowing its index layout. A view is an index
//! plus the handler it came from, nothing copied: every read asks the handler again, so a view
//! kept across a write reads the new contents, and a view of an index the handler no longer
//! has reads empty exactly as the handler answers for that index. No view holds the host, so
//! extraction between reads is ordinary use, not a hazard the type must guard.
//!
//! Filtering to the non-empty views is the one eager step ([`non_empty_views`]): deciding
//! emptiness needs the host, and a lazy filtering iterator would have to hold the host across
//! the caller's extraction. The scan runs once, up front, and hands back views the caller then
//! reads and extracts through with the host free. The collected views are still live, not
//! snapshots of what the scan saw.
use crate::{ResourceHandler, ServerHost, StorageSlot, Transaction};
use std::marker::PhantomData;

/// One index of a handler, read live: what it holds now, how much, and extraction from that
/// index, as Fabric's `StorageView`. A blank view (nothing held) has no capacity answer:
/// [`capacity`](StorageView::capacity) is `None`, and no bound for what a blank index could
/// hold is claimed, since capacity here is asked about a resource and a blank index holds
/// none to ask about.
// no wire: a mod-side view over a handler it borrows; never crosses the boundary.
// exhaustive: its fields are private, so mods cannot build or destructure it
#[derive(Clone, Copy)]
pub struct StorageView<'a, R, H: ?Sized> {
    handler: &'a H,
    index: usize,
    resource: PhantomData<fn() -> R>,
}

impl<'a, R, H: ResourceHandler<R> + ?Sized> StorageView<'a, R, H> {
    /// The index this view reads.
    pub fn index(&self) -> usize {
        self.index
    }
    /// What the index holds now, if anything.
    pub fn resource(&self, host: &mut dyn ServerHost) -> Option<R> {
        self.handler.resource(host, self.index)
    }
    /// How much of it the index holds now.
    pub fn amount(&self, host: &mut dyn ServerHost) -> u32 {
        self.handler.amount(host, self.index)
    }
    /// How much of what the index holds it holds when it holds that, or `None` when the
    /// index is blank: a blank view claims no capacity bound.
    pub fn capacity(&self, host: &mut dyn ServerHost) -> Option<u32> {
        let resource = self.handler.resource(host, self.index)?;
        Some(self.handler.capacity(host, self.index, &resource))
    }
    /// Whether the index holds nothing now: no resource, or a resource at amount 0.
    pub fn is_empty(&self, host: &mut dyn ServerHost) -> bool {
        self.handler.resource(host, self.index).is_none()
            || self.handler.amount(host, self.index) == 0
    }
    /// The backing-slot identity of the index, when the handler reports one.
    pub fn backing(&self, host: &mut dyn ServerHost) -> Option<StorageSlot> {
        self.handler.backing(host, self.index)
    }
    /// Takes up to `amount` of whatever the index holds now out of it, in transaction `tx`:
    /// how much came out, 0 from a blank index. The resource is read at call time, so this
    /// extracts what is there, not what an earlier read saw.
    pub fn extract(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u32) -> u32 {
        match self.handler.resource(host, self.index) {
            Some(resource) => self.handler.extract(host, tx, self.index, &resource, amount),
            None => 0,
        }
    }
}

/// Every index of a handler as a view, in index order, as Fabric's `Storage.iterator()`. The
/// indices are fixed when [`storage_views`] runs, from the handler's size then; the views
/// themselves are live. The iterator holds no host, so the caller reads and extracts through
/// each view with the host in hand between steps.
// no wire: a mod-side iterator over a handler it borrows; never crosses the boundary.
// exhaustive: its fields are private, so mods cannot build or destructure it
#[derive(Clone)]
pub struct StorageViews<'a, R, H: ?Sized> {
    handler: &'a H,
    next: usize,
    end: usize,
    resource: PhantomData<fn() -> R>,
}

impl<'a, R, H: ?Sized> Iterator for StorageViews<'a, R, H> {
    type Item = StorageView<'a, R, H>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.end {
            return None;
        }
        let index = self.next;
        self.next += 1;
        Some(StorageView {
            handler: self.handler,
            index,
            resource: PhantomData,
        })
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.end - self.next;
        (left, Some(left))
    }
}

impl<R, H: ?Sized> ExactSizeIterator for StorageViews<'_, R, H> {}

/// Index `index` of `handler` as a live view, whether or not the handler has that index: a
/// view past the end reads blank, as the handler answers there.
pub fn storage_view<R, H: ResourceHandler<R> + ?Sized>(
    handler: &H,
    index: usize,
) -> StorageView<'_, R, H> {
    StorageView {
        handler,
        index,
        resource: PhantomData,
    }
}

/// Every index of `handler` as a live view, in index order. The count is the handler's size
/// at this call; the views read live after it.
pub fn storage_views<'a, R, H: ResourceHandler<R> + ?Sized>(
    host: &mut dyn ServerHost,
    handler: &'a H,
) -> StorageViews<'a, R, H> {
    StorageViews {
        handler,
        next: 0,
        end: handler.size(host),
        resource: PhantomData,
    }
}

/// The non-empty indices of `handler` as live views, in index order, as Fabric's
/// `nonEmptyViews`: an eager scan, because deciding emptiness needs the host and the caller
/// must be free to extract through the views afterwards. The views are live, so one emptied
/// after the scan reads blank; scan again for a fresh set.
pub fn non_empty_views<'a, R, H: ResourceHandler<R> + ?Sized>(
    host: &mut dyn ServerHost,
    handler: &'a H,
) -> Vec<StorageView<'a, R, H>> {
    storage_views(host, handler)
        .filter(|view| !view.is_empty(host))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;
    use crate::HostTransaction;
    use std::cell::RefCell;

    /// Slots of `(resource, amount)`, capacity 10 in range, as a handler a mod might expose.
    struct Slots {
        slots: RefCell<Vec<Option<(u32, u32)>>>,
    }

    impl Slots {
        fn seeded(slots: Vec<Option<(u32, u32)>>) -> Self {
            Self {
                slots: RefCell::new(slots),
            }
        }
    }

    impl ResourceHandler<u32> for Slots {
        fn size(&self, _host: &mut dyn ServerHost) -> usize {
            self.slots.borrow().len()
        }
        fn resource(&self, _host: &mut dyn ServerHost, index: usize) -> Option<u32> {
            self.slots.borrow().get(index).copied().flatten().map(|(r, _)| r)
        }
        fn amount(&self, _host: &mut dyn ServerHost, index: usize) -> u32 {
            self.slots
                .borrow()
                .get(index)
                .copied()
                .flatten()
                .map_or(0, |(_, amount)| amount)
        }
        fn capacity(&self, _host: &mut dyn ServerHost, index: usize, _resource: &u32) -> u32 {
            if index < self.slots.borrow().len() {
                10
            } else {
                0
            }
        }
        fn insert(
            &self,
            _host: &mut dyn ServerHost,
            _tx: &Transaction,
            index: usize,
            resource: &u32,
            amount: u32,
        ) -> u32 {
            let mut slots = self.slots.borrow_mut();
            let Some(slot) = slots.get_mut(index) else {
                return 0;
            };
            match slot {
                Some((held, have)) if held == resource => {
                    let went = amount.min(10 - *have);
                    *have += went;
                    went
                }
                Some(_) => 0,
                None => {
                    let went = amount.min(10);
                    *slot = Some((*resource, went));
                    went
                }
            }
        }
        fn extract(
            &self,
            _host: &mut dyn ServerHost,
            _tx: &Transaction,
            index: usize,
            resource: &u32,
            amount: u32,
        ) -> u32 {
            let mut slots = self.slots.borrow_mut();
            let Some(slot) = slots.get_mut(index) else {
                return 0;
            };
            match slot {
                Some((held, have)) if held == resource => {
                    let came = amount.min(*have);
                    *have -= came;
                    if *have == 0 {
                        *slot = None;
                    }
                    came
                }
                _ => 0,
            }
        }
    }

    fn seeded() -> Slots {
        Slots::seeded(vec![Some((7, 3)), None, Some((9, 1)), Some((7, 0))])
    }

    #[test]
    fn views_walk_every_index_in_order() {
        let mut host = FakeHost::new();
        let slots = seeded();
        let views: Vec<_> = storage_views(&mut host, &slots).collect();
        assert_eq!(views.len(), 4);
        assert_eq!(
            views.iter().map(|view| view.index()).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert_eq!(
            views
                .iter()
                .map(|view| view.resource(&mut host))
                .collect::<Vec<_>>(),
            [Some(7), None, Some(9), Some(7)]
        );
        assert_eq!(
            views
                .iter()
                .map(|view| view.amount(&mut host))
                .collect::<Vec<_>>(),
            [3, 0, 1, 0]
        );
        assert_eq!(
            views
                .iter()
                .map(|view| view.capacity(&mut host))
                .collect::<Vec<_>>(),
            [Some(10), None, Some(10), Some(10)]
        );
        assert_eq!(
            views
                .iter()
                .map(|view| view.is_empty(&mut host))
                .collect::<Vec<_>>(),
            [false, true, false, true]
        );
        assert_eq!(storage_views(&mut host, &slots).len(), 4);

        let empty = Slots::seeded(vec![]);
        assert_eq!(storage_views(&mut host, &empty).len(), 0);
        assert_eq!(storage_views(&mut host, &empty).count(), 0);
    }

    #[test]
    fn non_empty_views_scans_eagerly_and_stays_live() {
        let mut host = FakeHost::new();
        let slots = seeded();
        let views = non_empty_views(&mut host, &slots);
        assert_eq!(
            views.iter().map(|view| view.index()).collect::<Vec<_>>(),
            [0, 2]
        );

        host.transaction(|host, tx| {
            assert_eq!(slots.insert(host, tx, 1, &5, 2), 2);
            assert_eq!(slots.extract(host, tx, 0, &7, 3), 3);
            Ok::<_, ()>(())
        })
        .unwrap();

        // The collected view of index 0 is live, so it reads blank after the extraction.
        assert_eq!(views[0].resource(&mut host), None);
        assert!(views[0].is_empty(&mut host));
        assert_eq!(views[0].capacity(&mut host), None);
        // A fresh scan filters on the new contents.
        assert_eq!(
            non_empty_views(&mut host, &slots)
                .iter()
                .map(|view| view.index())
                .collect::<Vec<_>>(),
            [1, 2]
        );

        let empty = Slots::seeded(vec![]);
        assert!(non_empty_views(&mut host, &empty).is_empty());
    }

    #[test]
    fn a_view_extracts_what_it_holds_now() {
        let mut host = FakeHost::new();
        let slots = Slots::seeded(vec![Some((7, 3)), None]);
        let view = storage_view(&slots, 0);
        let blank = storage_view(&slots, 1);

        let came = host
            .transaction(|host, tx| Ok::<_, ()>(view.extract(host, tx, 2)))
            .unwrap();
        assert_eq!(came, 2);
        assert_eq!(view.amount(&mut host), 1);

        let came = host
            .transaction(|host, tx| Ok::<_, ()>(view.extract(host, tx, 5)))
            .unwrap();
        assert_eq!(came, 1);
        assert_eq!(view.resource(&mut host), None);
        assert!(view.is_empty(&mut host));

        let came = host
            .transaction(|host, tx| Ok::<_, ()>(blank.extract(host, tx, 5)))
            .unwrap();
        assert_eq!(came, 0);
    }

    #[test]
    fn a_view_past_the_end_reads_blank() {
        let mut host = FakeHost::new();
        let slots = Slots::seeded(vec![Some((7, 3)), None]);
        let past = storage_view(&slots, 9);
        assert_eq!(past.index(), 9);
        assert_eq!(past.resource(&mut host), None);
        assert_eq!(past.amount(&mut host), 0);
        assert_eq!(past.capacity(&mut host), None);
        assert!(past.is_empty(&mut host));
        assert_eq!(past.backing(&mut host), None);
        let came = host
            .transaction(|host, tx| Ok::<_, ()>(past.extract(host, tx, 5)))
            .unwrap();
        assert_eq!(came, 0);

        // A view is not a snapshot: a later write shows through it.
        let view = storage_view(&slots, 0);
        assert_eq!(view.amount(&mut host), 3);
        host.transaction(|host, tx| {
            assert_eq!(slots.insert(host, tx, 0, &7, 4), 4);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(view.amount(&mut host), 7);
    }
}
