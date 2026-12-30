//! Production borrows the frozen table directly. Test dispatches and host reads
//! must keep their snapshot alive even if a callback installs another fixture.
use super::*;

#[cfg(not(any(test, feature = "testing")))]
mod storage {
    use super::*;

    pub(crate) static INSTALLED: OnceLock<Installed> = OnceLock::new();
    pub(crate) fn installed() -> Option<&'static Installed> {
        INSTALLED.get()
    }
    pub(crate) fn installation_id() -> Option<usize> {
        installed().map(|parts| parts as *const _ as usize)
    }
    pub(crate) fn installed_keys(table: &'static Installed) -> PartsRef {
        PartsRef::Shared(&table.keys)
    }

    // no wire: borrowed host table, never a mod payload.
    // hidden: only the host reads installed tables directly.
    #[doc(hidden)]
    pub type Lookup<T> = &'static T;
    pub(crate) fn installed_field<T: ?Sized>(
        fallback: &'static T,
        select: fn(&Installed) -> &T,
    ) -> Lookup<T> {
        installed().map_or(fallback, select)
    }
    pub(crate) fn static_name(name: &'static str) -> &'static str {
        name
    }
}

#[cfg(any(test, feature = "testing"))]
mod storage {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[derive(Clone)]
    pub(crate) struct Fixture {
        epoch: usize,
        table: Arc<Installed>,
    }
    thread_local! {
        #[cfg(any(test, feature = "testing"))]
        pub(crate) static TEST_PARTS: RefCell<Option<Fixture>> = const { RefCell::new(None) };
    }
    pub(crate) fn install_fixture(table: Installed) {
        #[cfg(any(test, feature = "testing"))]
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let epoch = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("Parts epoch exhausted");
        let previous = TEST_PARTS.replace(Some(Fixture {
            epoch,
            table: Arc::new(table),
        }));
        let resolved = GAME_PARTS.with_borrow_mut(|game| game.parts.take());
        // Destructors can themselves call back into Parts.
        drop((previous, resolved));
    }
    pub(crate) fn installed() -> Option<Arc<Installed>> {
        TEST_PARTS.with_borrow(|slot| Some(slot.as_ref()?.table.clone()))
    }
    pub(crate) fn installation_id() -> Option<usize> {
        TEST_PARTS.with_borrow(|slot| Some(slot.as_ref()?.epoch))
    }
    pub(crate) fn installed_keys(table: Arc<Installed>) -> PartsRef {
        PartsRef::Fixture(Lookup(Source::Fixture(table, |table| &table.keys)))
    }

    // no wire: process-local owner and field projection, never a mod payload.
    // hidden: only the host reads installed tables directly.
    #[doc(hidden)]
    // exhaustive: construction is private to the fixture storage.
    pub struct Lookup<T: ?Sized + 'static>(Source<T>);
    enum Source<T: ?Sized + 'static> {
        Static(&'static T),
        Override(Arc<T>),
        Fixture(Arc<Installed>, fn(&Installed) -> &T),
    }
    impl<T: ?Sized> Lookup<T> {
        pub(crate) fn fixture(table: Arc<T>) -> Self {
            Self(Source::Override(table))
        }
    }
    impl<T: ?Sized> std::ops::Deref for Lookup<T> {
        type Target = T;
        fn deref(&self) -> &T {
            match &self.0 {
                Source::Static(value) => value,
                Source::Override(value) => value,
                Source::Fixture(table, select) => select(table),
            }
        }
    }
    pub(crate) fn installed_field<T: ?Sized>(
        fallback: &'static T,
        select: fn(&Installed) -> &T,
    ) -> Lookup<T> {
        Lookup(match installed() {
            Some(table) => Source::Fixture(table, select),
            None => Source::Static(fallback),
        })
    }

    // A few Copy handles (notably TicketController) and generated dispatch
    // interfaces promise a static spelling. Keep one copy per distinct escaped
    // name, never a slot, definition, handler or installation. Production
    // borrows the original spelling directly and takes no lock.
    pub(crate) fn static_name(name: &str) -> &'static str {
        #[cfg(any(test, feature = "testing"))]
        static NAMES: LazyLock<std::sync::Mutex<HashSet<&'static str>>> =
            LazyLock::new(Default::default);
        let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&known) = names.get(name) {
            return known;
        }
        let known: &'static str = Box::leak(name.into());
        names.insert(known);
        known
    }
}
pub use storage::*;
