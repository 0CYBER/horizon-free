use crate::Position;
use std::{
    collections::{HashMap, HashSet},
    sync::{Condvar, Mutex},
};

#[derive(Default)]
struct State {
    readers: HashMap<Position, usize>,
    writing: HashSet<Position>,
}

#[derive(Default)]
pub(super) struct Positions {
    state: Mutex<State>,
    changed: Condvar,
    #[cfg(test)]
    waiting: Mutex<Option<(Position, std::sync::mpsc::Sender<()>)>>,
}

impl Positions {
    #[cfg(test)]
    pub(super) fn observe_wait(&self, position: Position, signal: std::sync::mpsc::Sender<()>) {
        *self.waiting.lock().unwrap() = Some((position, signal));
    }

    pub(super) fn read(&self, position: Position) -> Read<'_> {
        let state = self.state.lock().unwrap();
        let mut state = self
            .changed
            .wait_while(state, |state| {
                let blocked = state.writing.contains(&position);
                #[cfg(test)]
                if blocked {
                    let mut waiting = self.waiting.lock().unwrap();
                    if waiting.as_ref().is_some_and(|(key, _)| *key == position) {
                        let (_, signal) = waiting.take().unwrap();
                        let _ = signal.send(());
                    }
                }
                blocked
            })
            .unwrap();
        *state.readers.entry(position).or_default() += 1;
        Read {
            gate: self,
            position,
        }
    }

    pub(super) fn write(&self, positions: impl Iterator<Item = Position>) -> Write<'_> {
        let mut state = self.state.lock().unwrap();
        debug_assert!(state.writing.is_empty());
        state.writing.extend(positions);
        drop(
            self.changed
                .wait_while(state, |state| {
                    state
                        .writing
                        .iter()
                        .any(|position| state.readers.contains_key(position))
                })
                .unwrap(),
        );
        Write(self)
    }
}

pub(super) struct Read<'a> {
    gate: &'a Positions,
    position: Position,
}

impl Drop for Read<'_> {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap();
        let count = state.readers.get_mut(&self.position).unwrap();
        *count -= 1;
        if *count == 0 {
            state.readers.remove(&self.position);
            if state.writing.contains(&self.position) {
                self.gate.changed.notify_all();
            }
        }
    }
}

pub(super) struct Write<'a>(&'a Positions);

impl Drop for Write<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().writing.clear();
        self.0.changed.notify_all();
    }
}
