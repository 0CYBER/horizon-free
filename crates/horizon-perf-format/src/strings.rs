use std::collections::{HashMap, VecDeque};

use crate::v1::{Side, StringEntry};
use crate::{Field, FieldSender};

/// Interns strings to ids from 1 (0 means "none" in `CounterDef.unit`) and hands out the new entries to append.
#[derive(Default)]
pub struct Interner {
    ids: HashMap<String, u32>,
    pending: VecDeque<(u32, String)>,
}

impl Interner {
    pub fn intern(&mut self, text: &str) -> u32 {
        if let Some(&id) = self.ids.get(text) {
            return id;
        }
        let id = self.ids.len() as u32 + 1;
        self.ids.insert(text.to_owned(), id);
        self.pending.push_back((id, text.to_owned()));
        id
    }

    /// The entries interned since the last call, in id order; a live capture appends them before their first use.
    pub fn take_new(&mut self, side: Side) -> Vec<StringEntry> {
        self.pending
            .drain(..)
            .map(|(id, text)| StringEntry {
                side: side as i32,
                id,
                text,
            })
            .collect()
    }

    /// Sends every pending string entry in id order through `tx` without blocking; returns `false` if any entry was dropped or the writer is closed.
    pub fn flush(&mut self, side: Side, tx: &FieldSender) -> bool {
        let mut all_ok = true;
        while let Some((id, text)) = self.pending.pop_front() {
            let entry = StringEntry {
                side: side as i32,
                id,
                text,
            };
            if !tx.send(Field::String(entry)) {
                all_ok = false;
            }
        }
        all_ok
    }

    /// Sends every pending string entry in id order through `tx`, waiting for channel room; returns `false` if the writer is closed.
    ///
    /// Every entry is attempted even after a failure, so entries behind a
    /// closed writer are counted as dropped definitions on `tx` instead of
    /// vanishing from the interner uncounted.
    pub fn flush_blocking(&mut self, side: Side, tx: &FieldSender) -> bool {
        let mut all_ok = true;
        while let Some((id, text)) = self.pending.pop_front() {
            let entry = StringEntry {
                side: side as i32,
                id,
                text,
            };
            if !tx.send_blocking(Field::String(entry)) {
                all_ok = false;
            }
        }
        all_ok
    }
}
