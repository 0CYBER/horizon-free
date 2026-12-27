//! HID enumeration runs the calling thread's CFRunLoop. Keep SDL entirely on
//! its worker, and never require that worker to make progress for a frame.
use super::{
    GilrsInfo, Model, PadState, RETRY_DELAY, Seen, SteamSdl, is_steam_physical, is_switch_2,
    replay_samples,
};
use gilrs::GamepadId;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_millis(1);
// Listing HID devices can take a while. Past this, a held button counts as let go.
const STALE: Duration = Duration::from_millis(500);
type Job = Box<dyn FnOnce(&mut Option<SteamSdl>, &mut Option<Instant>) + Send>;
static WORKER: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();

fn worker() -> &'static mpsc::SyncSender<Job> {
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Job>(1);
        std::thread::Builder::new()
            .name("steam-sdl".into())
            .spawn(move || {
                let mut reader = None;
                let mut failed_at = None;
                while let Ok(job) = rx.recv() {
                    job(&mut reader, &mut failed_at);
                }
            })
            .expect("spawn steam-sdl thread");
        tx
    })
}

// Only rumble still needs individual calls. Don't queue a pulse behind a
// stalled read, or start a stale one after the caller has given up.
pub(super) fn with_sdl<R: Default + Send + 'static>(
    f: impl FnOnce(&mut Option<SteamSdl>, &mut Option<Instant>) -> R + Send + 'static,
) -> R {
    if FRAMES.with_borrow(|frames| frames.pending.is_some() || !frames.changes.ids.is_empty()) {
        return R::default();
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let start = Instant::now();
    let job: Job = Box::new(move |reader, failed_at| {
        if start.elapsed() < WAIT {
            let _ = tx.send(f(reader, failed_at));
        }
    });
    if worker().try_send(job).is_err() {
        return R::default();
    }
    rx.recv_timeout(WAIT).unwrap_or_default()
}

// Dropping SDL restores the Steam controller's mouse and keyboard mode.
// The save on exit must still run if the worker has stopped responding.
pub(in super::super) fn close() {
    let Some(jobs) = WORKER.get() else {
        return;
    };
    FRAMES.set(Frames::default());
    let (tx, rx) = mpsc::sync_channel(1);
    let job: Job = Box::new(move |reader, _| {
        *reader = None;
        let _ = tx.send(());
    });
    if jobs.try_send(job).is_err() || rx.recv_timeout(Duration::from_secs(1)).is_err() {
        log::warn!("SDL did not close; quitting without it");
    }
}

#[derive(Default)]
struct Snapshot {
    mapped: HashMap<GamepadId, (Model, PadState, Vec<PadState>)>,
    solo: Option<(PadState, Vec<PadState>, String, u16, u16)>,
}

// A gilrs hotplug can invalidate both a cached pairing and one in flight.
// Keep unrelated pads' samples, even if a different device reconnects.
#[derive(Clone, Default)]
struct Changes {
    ids: HashSet<GamepadId>,
    added: HashSet<Model>,
}

impl Changes {
    fn invalidate(&self, snapshot: &mut Snapshot) {
        if let Some((_, _, _, vendor, product)) = snapshot.solo.as_ref() {
            let model = (Some(*vendor), Some(*product));
            if self.added.contains(&model)
                || snapshot
                    .mapped
                    .iter()
                    .any(|(id, (m, ..))| *m == model && self.ids.contains(id))
            {
                snapshot.solo = None;
            }
        }
        snapshot
            .mapped
            .retain(|id, (model, ..)| !self.ids.contains(id) && !self.added.contains(model));
    }
}

#[derive(Default)]
struct Frames {
    last: Snapshot,
    /// When `last` was read.
    read: Option<Instant>,
    /// The poll in flight. Its reply says when it was read.
    pending: Option<mpsc::Receiver<(Instant, Snapshot)>>,
    changes: Changes,
}

thread_local! {
    static FRAMES: RefCell<Frames> = RefCell::default();
}

impl Frames {
    fn poll(&mut self, gilrs: Option<&gilrs::Gilrs>) {
        // A held button stays down during a stall. A tap plays only once.
        for (_, _, samples) in self.last.mapped.values_mut() {
            samples.clear();
        }
        if let Some((_, samples, ..)) = &mut self.last.solo {
            samples.clear();
        }
        let mut wait = Duration::ZERO;
        if self.pending.is_none() {
            let targets: Vec<_> = gilrs
                .into_iter()
                .flat_map(|g| g.gamepads())
                .filter_map(|(id, pad)| {
                    let (v, p) = (pad.vendor_id(), pad.product_id());
                    (is_steam_physical(v, p) || is_switch_2(v, p)).then_some((id, (v, p)))
                })
                .collect();
            let changes = self.changes.clone();
            let (tx, rx) = mpsc::sync_channel(1);
            let job: Job = Box::new(move |reader, failed_at| {
                if reader.is_none() && failed_at.is_none_or(|at| at.elapsed() >= RETRY_DELAY) {
                    *reader = SteamSdl::open();
                    *failed_at = reader.is_none().then(Instant::now);
                }
                let snapshot = reader
                    .as_mut()
                    .map(|sdl| sdl.snapshot(targets, changes))
                    .unwrap_or_default();
                let _ = tx.send((Instant::now(), snapshot));
            });
            if worker().try_send(job).is_err() {
                return;
            }
            self.changes = Changes::default();
            self.pending = Some(rx);
            wait = WAIT;
        }
        // Never start the next pump (which clears SDL's history) before
        // consuming the previous reply, even if it missed its frame.
        match self.pending.as_ref().unwrap().recv_timeout(wait) {
            Ok((read, mut snapshot)) => {
                self.changes.invalidate(&mut snapshot);
                self.last = snapshot;
                self.read = Some(read);
                self.pending = None;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => *self = Self::default(),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    /// Lets go of buttons read too long ago, whatever holds up the next read.
    /// With no state of SDL's left, gilrs reads the pad again.
    fn expire(&mut self) {
        if self.read.is_some_and(|read| read.elapsed() >= STALE) {
            self.last = Snapshot::default();
        }
    }
}

impl SteamSdl {
    fn snapshot(&mut self, targets: Vec<(GamepadId, Model)>, changes: Changes) -> Snapshot {
        self.pump();
        if !changes.ids.is_empty() {
            self.topology_changed();
            for id in changes.ids {
                self.pads.remove(&id);
                self.targets.remove(&id);
                self.reported.remove(&id);
            }
            self.pads.retain(|_, (_, pad, _)| {
                !changes.added.contains(&(pad.vendor_id(), pad.product_id()))
            });
        }
        let gilrs = GilrsInfo {
            models: targets.iter().map(|&(_, model)| model).collect(),
        };
        let mut mapped = HashMap::new();
        for (id, model) in targets {
            if let Some(live) = self.state_for(&gilrs, id, model.0, model.1) {
                let key = self.pads[&id].0;
                mapped.insert(id, (model, live, self.histories[&key].samples.clone()));
            }
        }
        Snapshot {
            mapped,
            solo: self.state_any(),
        }
    }
}

pub(in super::super) fn pump(gilrs: Option<&gilrs::Gilrs>) {
    FRAMES.with_borrow_mut(|frames| {
        frames.poll(gilrs);
        frames.expire();
    });
}

pub(in super::super) fn forget(id: GamepadId) {
    FRAMES.with_borrow_mut(|frames| {
        frames.changes.ids.insert(id);
        frames.changes.invalidate(&mut frames.last);
    });
}

pub(in super::super) fn connected(id: GamepadId, pad: &gilrs::Gamepad) {
    FRAMES.with_borrow_mut(|frames| {
        frames.changes.ids.insert(id);
        frames
            .changes
            .added
            .insert((pad.vendor_id(), pad.product_id()));
        frames.changes.invalidate(&mut frames.last);
    });
}

pub(in super::super) fn mapped(id: GamepadId) -> bool {
    FRAMES.with_borrow(|frames| frames.last.mapped.contains_key(&id))
}

pub(in super::super) fn replay(
    id: GamepadId,
    seen: &mut Seen,
    peaks: &mut [[f32; 2]; 2],
    common: Option<PadState>,
) {
    FRAMES.with_borrow(|frames| {
        if let Some((_, _, samples)) = frames.last.mapped.get(&id) {
            replay_samples(samples, seen, peaks, common);
        }
    });
}

pub(in super::super) fn state_for(
    _: &gilrs::Gilrs,
    id: GamepadId,
    vendor: Option<u16>,
    product: Option<u16>,
) -> Option<PadState> {
    FRAMES.with_borrow(|frames| {
        let (model, live, _) = frames.last.mapped.get(&id)?;
        (*model == (vendor, product)).then_some(*live)
    })
}

pub(in super::super) fn state_any(
    seen: &mut Seen,
    peaks: &mut [[f32; 2]; 2],
) -> Option<(PadState, String, u16, u16)> {
    FRAMES.with_borrow(|frames| {
        let (live, samples, name, vendor, product) = frames.last.solo.as_ref()?;
        replay_samples(samples, seen, peaks, None);
        Some((*live, name.clone(), *vendor, *product))
    })
}

#[test]
fn stalled_sdl_worker_does_not_block_pump() {
    // Bootstrap the real channel. The worker can't proceed until the frame
    // returns, just like a connect callback holding SDL's joystick lock.
    with_sdl(|_, _| ());
    let (started, ready) = mpsc::channel();
    let (release, stalled) = mpsc::channel();
    WORKER
        .get()
        .unwrap()
        .send(Box::new(move |_, _| {
            started.send(()).unwrap();
            let _ = stalled.recv_timeout(Duration::from_secs(2));
        }))
        .unwrap();
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    pump(None);
    release
        .send(())
        .expect("pump waited for the stalled worker");
}

#[test]
fn late_steam_tap_replays_once_while_the_next_poll_stalls() {
    use horizon_client::gamepad::{Button, Taps};
    let neutral = PadState::default();
    let mut down = neutral;
    down.set(Button::South, true);
    let mut taps = Taps::default();
    taps.read(&Seen::default(), &neutral, 0.5);
    let (tx, rx) = mpsc::channel();
    FRAMES.with_borrow_mut(|frames| frames.pending = Some(rx));
    pump(None);
    let late = Snapshot {
        solo: Some((neutral, vec![down, neutral], "Steam".into(), 0x28de, 0x1302)),
        ..Snapshot::default()
    };
    tx.send((Instant::now(), late)).unwrap();
    pump(None);
    let read = |taps: &mut Taps| {
        let mut seen = Seen::default();
        let (live, ..) = state_any(&mut seen, &mut [[0.0; 2]; 2]).unwrap();
        taps.read(&seen, &live, 0.5)
    };
    assert_eq!(read(&mut taps), down);
    let (_tx, rx) = mpsc::channel();
    FRAMES.with_borrow_mut(|frames| frames.pending = Some(rx));
    // Taps forces a release on the first read after a tap. Another
    // stalled frame would press it again if we reused the samples.
    for _ in 0..2 {
        pump(None);
        assert_eq!(read(&mut taps), neutral);
    }
}

#[test]
fn a_held_button_is_let_go_when_its_state_is_too_old() {
    use horizon_client::gamepad::Button;
    let mut down = PadState::default();
    down.set(Button::South, true);
    let held = || Snapshot {
        solo: Some((down, Vec::new(), "Steam".into(), 0x28de, 0x1302)),
        ..Snapshot::default()
    };
    let live = || state_any(&mut Seen::default(), &mut [[0.0; 2]; 2]).map(|(live, ..)| live);
    let long_ago = Instant::now().checked_sub(STALE).unwrap();
    // Leaves `down` held since `read`, with a poll in flight.
    let stall = |read| {
        let (tx, rx) = mpsc::channel();
        FRAMES.with_borrow_mut(|frames| {
            frames.last = held();
            frames.read = Some(read);
            frames.pending = Some(rx);
        });
        tx
    };
    let _tx = stall(Instant::now());
    pump(None);
    assert_eq!(live(), Some(down), "a short stall keeps the button down");
    let tx = stall(long_ago);
    pump(None);
    assert_eq!(live(), None, "no reply for too long");
    // A slow poll still counts once it answers.
    tx.send((Instant::now(), held())).unwrap();
    pump(None);
    assert_eq!(live(), Some(down));
    // The game was held up, and this was read long before it could look.
    let tx = stall(Instant::now());
    tx.send((long_ago, held())).unwrap();
    pump(None);
    assert_eq!(live(), None, "an old reply");
}
