//! The delayed tasks mods scheduled in the running world (`schedule_task`, `schedule_entity_task`,
//! `schedule_chunk_task`): one queue counted in the global tick's ticks, owned by the world's lifecycle and
//! dropped with it. With regions on (docs/hosting.md), every game of the server shares it: a global task runs
//! on the server's thread, an entity's in whichever game holds the entity when it comes due, a chunk's in the
//! game that owns the chunk then.

use super::Dim;
use mod_api::{MAX_PENDING_TASKS, ScheduleError, TaskId};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

/// Where a task runs when it comes due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TaskPlace {
    /// The global tick: the server's thread, at the start of its tick.
    Global,
    /// The game that holds the entity with this UUID, at the start of its tick.
    Entity(u128),
    /// The game that owns this chunk of the level, at the start of its tick.
    Chunk(Dim, (i32, i32)),
}

/// Ticks past its due tick an entity's task waits for a game that holds the entity before it is dropped: the
/// entity left the server, died, or sits in a level nobody ticks. Five seconds, as the regions' own entity tasks.
pub(super) const ENTITY_TASK_WAIT: u64 = 100;

/// What a due task hands back: its id, the owning mod's `[mod] id` and the mod's token.
pub(super) type DueTask = (TaskId, &'static str, u64);

/// Runs every item `next` yields through `run`, even when one run panics: the other items still
/// run, and the first panic comes back for the caller to put back in flight once it has restored
/// its own state. `state` is passed to both so each may borrow the whole of it in turn.
pub(super) fn run_all<S, T>(
    state: &mut S,
    next: fn(&mut S) -> Option<T>,
    run: fn(&mut S, T),
) -> Option<Box<dyn std::any::Any + Send>> {
    let mut panic = None;
    while let Some(item) = next(state) {
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut *state, item)));
        if let Err(payload) = result {
            panic.get_or_insert(payload);
        }
    }
    panic
}

#[derive(Default)]
pub(super) struct ScheduledTasks {
    /// Ticks advanced since the world opened.
    now: u64,
    next_id: u64,
    /// Waiting tasks by due tick, then id (the order they were scheduled).
    queue: BTreeMap<(u64, u64), (&'static str, u64, TaskPlace)>,
    /// Each waiting task's due tick, to find it again on cancel.
    due: HashMap<u64, u64>,
    /// How many tasks each mod has waiting.
    pending: HashMap<&'static str, usize>,
}

impl ScheduledTasks {
    /// A task for `owner` due `delay_ticks` ticks from now (0 counts as 1: never this tick).
    pub(super) fn schedule(
        &mut self,
        owner: Option<&'static str>,
        delay_ticks: u32,
        token: u64,
    ) -> Result<TaskId, ScheduleError> {
        self.schedule_at(owner, delay_ticks, token, TaskPlace::Global)
    }

    /// [`Self::schedule`] for a task that runs at `place`.
    pub(super) fn schedule_at(
        &mut self,
        owner: Option<&'static str>,
        delay_ticks: u32,
        token: u64,
        place: TaskPlace,
    ) -> Result<TaskId, ScheduleError> {
        let owner = owner.ok_or(ScheduleError::NotInMod)?;
        let waiting = self.pending.entry(owner).or_insert(0);
        if *waiting >= MAX_PENDING_TASKS {
            return Err(ScheduleError::TooMany);
        }
        *waiting += 1;
        self.next_id += 1;
        let id = self.next_id;
        let due = self.now.saturating_add(u64::from(delay_ticks.max(1)));
        self.queue.insert((due, id), (owner, token, place));
        self.due.insert(id, due);
        Ok(TaskId(id))
    }

    /// Withdraw `id` if `owner` scheduled it and it is still waiting.
    pub(super) fn cancel(&mut self, owner: Option<&'static str>, id: TaskId) -> bool {
        let Some(&due) = self.due.get(&id.0) else {
            return false;
        };
        if self.queue.get(&(due, id.0)).map(|task| task.0) != owner || owner.is_none() {
            return false;
        }
        self.remove(due, id.0);
        true
    }

    /// A server tick starts: "now" moves to it, before any hook of the tick runs, so a task
    /// scheduled by one is measured from this tick and never fires in it.
    pub(super) fn begin_tick(&mut self) {
        self.now += 1;
    }

    /// The next task due by now, in the order they were scheduled, taken off the queue. One at a
    /// time, so a task whose hook panics leaves the rest queued. A task scheduled while others
    /// run is due on a later tick.
    pub(super) fn pop_due(&mut self) -> Option<DueTask> {
        self.pop_due_where(|place| *place == TaskPlace::Global)
    }

    /// [`Self::pop_due`] among the tasks whose place `take` says the asking game holds.
    pub(super) fn pop_due_where(&mut self, take: impl Fn(&TaskPlace) -> bool) -> Option<DueTask> {
        let (due, id) = self
            .queue
            .range(..=(self.now, u64::MAX))
            .find(|(_, task)| take(&task.2))
            .map(|(&key, _)| key)?;
        let (owner, token, _) = self.queue.remove(&(due, id))?;
        self.due.remove(&id);
        if let Some(waiting) = self.pending.get_mut(owner) {
            *waiting -= 1;
        }
        Some((TaskId(id), owner, token))
    }

    /// Whether any task is due that is not the global tick's: a region game looks for its own only then.
    pub(super) fn has_placed_due(&self) -> bool {
        self.queue
            .range(..=(self.now, u64::MAX))
            .any(|(_, task)| task.2 != TaskPlace::Global)
    }

    /// Drops the entity tasks [`ENTITY_TASK_WAIT`] ticks past their due tick: no game held their entity.
    pub(super) fn drop_unheld(&mut self) {
        let limit = self.now.saturating_sub(ENTITY_TASK_WAIT);
        let stale: Vec<(u64, u64)> = self
            .queue
            .range(..(limit, 0))
            .filter(|(_, task)| matches!(task.2, TaskPlace::Entity(_)))
            .map(|(&key, _)| key)
            .collect();
        for (due, id) in stale {
            self.remove(due, id);
        }
    }

    /// The world closed or opened: nothing carries over.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn remove(&mut self, due: u64, id: u64) {
        if let Some((owner, ..)) = self.queue.remove(&(due, id))
            && let Some(waiting) = self.pending.get_mut(owner)
        {
            *waiting -= 1;
        }
        self.due.remove(&id);
    }
}

/// The queue as every game of a server holds it: a region game shares the server game's (`share_world_from`).
#[derive(Clone, Default)]
pub(super) struct SharedTasks(Arc<Mutex<ScheduledTasks>>);

impl SharedTasks {
    pub(super) fn lock(&self) -> MutexGuard<'_, ScheduledTasks> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(super) fn schedule(
        &self,
        owner: Option<&'static str>,
        delay_ticks: u32,
        token: u64,
    ) -> Result<TaskId, ScheduleError> {
        self.lock().schedule(owner, delay_ticks, token)
    }
    pub(super) fn schedule_at(
        &self,
        owner: Option<&'static str>,
        delay_ticks: u32,
        token: u64,
        place: TaskPlace,
    ) -> Result<TaskId, ScheduleError> {
        self.lock().schedule_at(owner, delay_ticks, token, place)
    }
    pub(super) fn cancel(&self, owner: Option<&'static str>, id: TaskId) -> bool {
        self.lock().cancel(owner, id)
    }
    pub(super) fn begin_tick(&self) {
        self.lock().begin_tick();
    }
    pub(super) fn pop_due(&self) -> Option<DueTask> {
        self.lock().pop_due()
    }
    pub(super) fn pop_due_where(&self, take: impl Fn(&TaskPlace) -> bool) -> Option<DueTask> {
        self.lock().pop_due_where(take)
    }
    pub(super) fn has_placed_due(&self) -> bool {
        self.lock().has_placed_due()
    }
    pub(super) fn drop_unheld(&self) {
        self.lock().drop_unheld();
    }
    pub(super) fn clear(&self) {
        self.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Option<&str> = Some("a");
    const B: Option<&str> = Some("b");

    /// One tick: "now" moves, then every due task comes out.
    fn advance(tasks: &mut ScheduledTasks) -> Vec<DueTask> {
        tasks.begin_tick();
        std::iter::from_fn(|| tasks.pop_due()).collect()
    }

    fn ids(due: &[DueTask]) -> Vec<(u64, u64)> {
        due.iter().map(|d| (d.0.0, d.2)).collect()
    }

    #[test]
    fn tasks_run_after_their_delay_in_the_order_they_were_scheduled() {
        let mut tasks = ScheduledTasks::default();
        tasks.schedule(A, 2, 20).unwrap();
        tasks.schedule(A, 1, 10).unwrap();
        tasks.schedule(B, 2, 21).unwrap();
        tasks.schedule(B, 0, 0).unwrap();
        assert_eq!(ids(&advance(&mut tasks)), [(2, 10), (4, 0)]);
        assert_eq!(ids(&advance(&mut tasks)), [(1, 20), (3, 21)]);
        assert!(advance(&mut tasks).is_empty());
    }

    #[test]
    fn a_task_scheduled_while_others_run_is_due_on_a_later_tick() {
        let mut tasks = ScheduledTasks::default();
        tasks.schedule(A, 1, 1).unwrap();
        tasks.begin_tick();
        assert!(tasks.pop_due().is_some());
        tasks.schedule(A, 0, 2).unwrap();
        assert!(tasks.pop_due().is_none());
        assert_eq!(ids(&advance(&mut tasks)), [(2, 2)]);
    }

    #[test]
    fn a_task_scheduled_from_the_tick_start_hook_waits_for_a_later_tick() {
        // The lifecycle moves "now" before the start hook runs, so the hook schedules from the new
        // tick: delay 0 and 1 fire on the next tick, delay N on the Nth after the current one.
        let mut tasks = ScheduledTasks::default();
        tasks.begin_tick();
        tasks.schedule(A, 0, 100).unwrap();
        tasks.schedule(A, 1, 101).unwrap();
        tasks.schedule(A, 3, 103).unwrap();
        assert!(tasks.pop_due().is_none());
        assert_eq!(ids(&advance(&mut tasks)), [(1, 100), (2, 101)]);
        assert!(advance(&mut tasks).is_empty());
        assert_eq!(ids(&advance(&mut tasks)), [(3, 103)]);
    }

    #[test]
    fn only_the_owner_cancels_a_waiting_task() {
        let mut tasks = ScheduledTasks::default();
        let id = tasks.schedule(A, 3, 1).unwrap();
        assert!(!tasks.cancel(B, id));
        assert!(!tasks.cancel(None, id));
        assert!(tasks.cancel(A, id));
        assert!(!tasks.cancel(A, id));
        assert!(!tasks.cancel(A, TaskId(99)));
        for _ in 0..3 {
            assert!(advance(&mut tasks).is_empty());
        }
        let fired = tasks.schedule(A, 1, 2).unwrap();
        assert_eq!(advance(&mut tasks).len(), 1);
        assert!(!tasks.cancel(A, fired));
    }

    #[test]
    fn a_mod_outside_its_hooks_cannot_schedule_and_one_mod_is_capped() {
        let mut tasks = ScheduledTasks::default();
        assert_eq!(tasks.schedule(None, 1, 0), Err(ScheduleError::NotInMod));
        for token in 0..MAX_PENDING_TASKS as u64 {
            tasks.schedule(A, 5, token).unwrap();
        }
        assert_eq!(tasks.schedule(A, 5, 0), Err(ScheduleError::TooMany));
        assert!(tasks.schedule(B, 5, 0).is_ok());
        // A fired or cancelled task frees its place.
        for _ in 0..5 {
            advance(&mut tasks);
        }
        assert!(tasks.schedule(A, 1, 0).is_ok());
    }

    #[test]
    fn the_largest_delay_does_not_wrap() {
        let mut tasks = ScheduledTasks::default();
        tasks.schedule(A, u32::MAX, 1).unwrap();
        assert!(advance(&mut tasks).is_empty());
    }

    #[test]
    fn a_placed_task_runs_only_where_its_place_is_held_and_an_unheld_entitys_is_dropped() {
        let mut tasks = ScheduledTasks::default();
        let alex = TaskPlace::Entity(7);
        let chunk = TaskPlace::Chunk(Dim::Nether, (3, -2));
        tasks.schedule_at(A, 1, 1, alex).unwrap();
        tasks.schedule_at(A, 1, 2, chunk).unwrap();
        tasks.schedule(A, 1, 3).unwrap();
        tasks.begin_tick();
        // The global tick takes only its own; a game that holds the chunk takes the chunk's.
        assert_eq!(tasks.pop_due().map(|t| t.2), Some(3));
        assert!(tasks.pop_due().is_none());
        assert!(tasks.has_placed_due());
        assert_eq!(tasks.pop_due_where(|p| *p == chunk).map(|t| t.2), Some(2));
        // Nobody holds Alex: the task waits, then is dropped.
        for _ in 0..ENTITY_TASK_WAIT {
            tasks.begin_tick();
            tasks.drop_unheld();
        }
        assert!(tasks.has_placed_due());
        tasks.begin_tick();
        tasks.drop_unheld();
        assert!(!tasks.has_placed_due());
        assert!(tasks.pop_due_where(|_| true).is_none());
    }

    #[test]
    fn closing_the_world_drops_every_task() {
        let mut tasks = ScheduledTasks::default();
        tasks.schedule(A, 1, 1).unwrap();
        tasks.clear();
        assert!(advance(&mut tasks).is_empty());
        assert_eq!(tasks.schedule(A, 1, 2).unwrap(), TaskId(1));
    }

    #[test]
    fn a_panicking_task_does_not_drop_the_others() {
        let mut state = (ScheduledTasks::default(), Vec::<u64>::new());
        state.0.schedule(A, 1, 1).unwrap();
        state.0.schedule(A, 1, 2).unwrap();
        state.0.schedule(B, 1, 3).unwrap();
        state.0.begin_tick();
        let panic = run_all(
            &mut state,
            |s| s.0.pop_due(),
            |s, task| {
                if task.2 == 1 {
                    panic!("the first task fails");
                }
                s.1.push(task.2);
            },
        );
        assert!(panic.is_some(), "the panic comes back to the caller");
        assert_eq!(state.1, [2, 3]);
        assert!(state.0.pop_due().is_none());
    }
}
