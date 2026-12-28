//! A list of `&'static` values registered before the game runs and fixed when it starts: what
//! [`crate::register`], [`crate::settings::register`] and the other registries keep. Each one is
//! a `static`.
use std::sync::{Mutex, OnceLock};

use crate::TooLate;

pub(crate) struct Registry<T: ?Sized + 'static> {
    /// Registered before the list is sealed; None from the moment it is.
    pending: Mutex<Option<Vec<&'static T>>>,
    /// The list the engine reads, fixed the first time it reads it.
    sealed: OnceLock<Box<[&'static T]>>,
}

impl<T: ?Sized + 'static> Registry<T> {
    pub(crate) const fn new() -> Self {
        Self {
            pending: Mutex::new(Some(Vec::new())),
            sealed: OnceLock::new(),
        }
    }

    pub(crate) fn register(&self, value: &'static T) -> Result<(), TooLate> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        // `all` takes the list under the lock, so a value is in it or refused, never lost in between.
        pending.as_mut().ok_or(TooLate)?.push(value);
        Ok(())
    }

    fn take(&self) -> Box<[&'static T]> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.take().unwrap_or_default().into_boxed_slice()
    }

    /// The registered values in registration order, sealing the list on the first call. Once
    /// sealed, one atomic load.
    pub(crate) fn all(&'static self) -> &'static [&'static T] {
        self.sealed.get_or_init(|| self.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Between the list being taken and it being published, a registration is too late already.
    #[test]
    fn a_registration_while_the_list_is_being_sealed_is_refused() {
        static LIST: Registry<u8> = Registry::new();
        LIST.register(&1).unwrap();
        let sealed = LIST.sealed.get_or_init(|| {
            let list = LIST.take();
            assert!(LIST.register(&2).is_err());
            list
        });
        assert_eq!(**sealed, [&1]);
        assert_eq!(LIST.all(), [&1]);
        assert!(LIST.register(&3).is_err());
    }
}
