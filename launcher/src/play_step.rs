//! The step Play is on before the game's process exists, as the start's threads say it. Checking
//! the assets, updating registry mods, reading the sign-in, a pack's carried mods and the Java
//! jars can take minutes on a modded instance, and the window said only "Starting".
use horizon_launcher::backend::{self, Msg};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

/// Says the start's step: a line on stderr, so a terminal run shows where Play stops (#12179),
/// and `shown` to the window's label and Console.
pub(crate) fn say(tx: &Sender<Msg>, stderr: &str, shown: String) {
    backend::play_step(stderr);
    let _ = tx.send(Msg::PlayStep(shown));
}

/// A start's steps, timed two ways at once: each step holds a [`backend::PlayStepTimer`], so
/// stderr gets its start line and its timed done/failed line (#23001), and each [`Steps::say`]
/// ends the step before it and sends its time ([`Msg::PlayTime`]), which the window records as
/// `launcher.play.<name>_ms`.
pub(crate) struct Steps<'a> {
    tx: &'a Sender<Msg>,
    on: Option<(&'static str, Instant, backend::PlayStepTimer)>,
}

impl<'a> Steps<'a> {
    pub(crate) fn new(tx: &'a Sender<Msg>) -> Self {
        Self { tx, on: None }
    }

    /// Starts step `name`: ends the step before it, says this one on stderr (through its
    /// timer) and to the window.
    pub(crate) fn say(&mut self, name: &'static str, stderr: &str, shown: String) {
        self.end();
        let timer = backend::PlayStepTimer::start(stderr);
        let _ = self.tx.send(Msg::PlayStep(shown));
        self.on = Some((name, Instant::now(), timer));
    }

    /// Starts step `name` for stderr and metrics timing without emitting a duplicate UI line.
    pub(crate) fn time(&mut self, name: &'static str, stderr: &str) {
        self.end();
        let timer = backend::PlayStepTimer::start(stderr);
        self.on = Some((name, Instant::now(), timer));
    }

    /// Ends the step in progress, if any: its timer logs the done line, and its time goes to
    /// the window.
    pub(crate) fn end(&mut self) {
        if let Some((name, began, timer)) = self.on.take() {
            timer.done();
            let _ = self.tx.send(Msg::PlayTime(name, began.elapsed()));
        }
    }

    /// Ends the step in progress with a short static note on its done line (main's
    /// `done_with`): offline sign-in, an up-to-date registry.
    pub(crate) fn end_with(&mut self, detail: &str) {
        if let Some((name, began, timer)) = self.on.take() {
            timer.done_with(detail);
            let _ = self.tx.send(Msg::PlayTime(name, began.elapsed()));
        }
    }

    /// Ends the step in progress as failed, category only on stderr; its time still goes to
    /// the window.
    pub(crate) fn fail(&mut self, category: backend::PlayStepFailure) {
        if let Some((name, began, timer)) = self.on.take() {
            timer.failed(category);
            let _ = self.tx.send(Msg::PlayTime(name, began.elapsed()));
        }
    }
}

/// What wakes the window's message loop at once rather than at its next tick.
pub(crate) fn waker() -> &'static tokio::sync::Notify {
    static WAKE: OnceLock<tokio::sync::Notify> = OnceLock::new();
    WAKE.get_or_init(tokio::sync::Notify::new)
}

/// Sends `message` and wakes the window to read it: for what a start waits on (its end, a
/// consent), which the window's 80 ms tick would otherwise delay.
pub(crate) fn send_now(tx: &Sender<Msg>, message: Msg) -> bool {
    let sent = tx.send(message).is_ok();
    waker().notify_one();
    sent
}

/// The Stop of the start under way (one at a time: `Launcher::can_start`).
static STARTING: Mutex<Weak<AtomicBool>> = Mutex::new(Weak::new());

/// Makes `stop` the Stop that [`stop_on_quit`] sets.
pub(crate) fn track(stop: &Arc<AtomicBool>) {
    *STARTING.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(stop);
}

/// Closing the window stops the start under way: a game whose run folder is still being set up,
/// or that has not answered yet, is not started once the window is gone (`backend::start_game`,
/// `backend::stop_start`). One already started keeps running, as a game does when the launcher
/// closes.
pub(crate) fn stop_on_quit() {
    let starting = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(stop) = starting.upgrade() {
        backend::stop_start(&stop);
    }
}

/// The step the start in progress said last.
#[derive(Default)]
pub(crate) struct PlayStep(Option<String>);

impl PlayStep {
    /// A step a start said, while one is `starting`: the line for the Console. One arriving
    /// after its start ended is dropped.
    pub(crate) fn said(&mut self, starting: bool, step: String) -> Option<String> {
        starting.then(|| {
            self.0 = Some(step.clone());
            step
        })
    }

    /// After the window's messages: with no start in progress (the game started, or the start
    /// failed or was refused), no step.
    pub(crate) fn settle(&mut self, starting: bool) {
        if !starting {
            self.0 = None;
        }
    }

    pub(crate) fn now(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    /// Closing the window sets the Stop of the start under way, which `backend::start_game`
    /// reads once the run folder is set up; a start that ended (its Stop dropped) is left alone.
    #[test]
    fn closing_the_window_stops_the_start_under_way() {
        let stop = Arc::new(AtomicBool::new(false));
        track(&stop);
        stop_on_quit();
        assert!(stop.load(Ordering::Relaxed));
        drop(stop);
        stop_on_quit();
    }

    /// The steps a start's thread says reach the window in their order, each shown as it arrives
    /// and kept for the Console, each timed once it ends, and the step clears when the start
    /// ends; one said after the end is dropped.
    #[test]
    fn steps_reach_the_window_in_order_and_clear_when_the_start_ends() {
        let (tx, rx) = std::sync::mpsc::channel();
        let steps = [
            "Checking the game's assets…",
            "Reading the sign-in…",
            "Preparing Java jars…",
        ];
        let names = ["assets", "sign_in", "jars"];
        std::thread::spawn(move || {
            let mut timed = Steps::new(&tx);
            for (name, step) in names.into_iter().zip(steps) {
                timed.say(name, "a step", step.to_owned());
            }
            timed.end();
            send_now(
                &tx,
                Msg::JarClient {
                    run: None,
                    started: Box::new(Err("refused".into())),
                    found: Box::default(),
                },
            );
            say(&tx, "late", "Too late…".to_owned());
        })
        .join()
        .unwrap();

        let mut step = PlayStep::default();
        let (mut starting, mut shown, mut console) = (true, Vec::new(), Vec::new());
        let mut times = Vec::new();
        for message in rx.try_iter() {
            match message {
                Msg::PlayTime(name, _) => {
                    times.push(name);
                    continue;
                }
                Msg::PlayStep(said) => console.extend(step.said(starting, said)),
                Msg::JarClient { .. } => starting = false,
                _ => panic!("another message"),
            }
            step.settle(starting);
            shown.push(step.now().map(str::to_owned));
        }
        assert_eq!(console, steps);
        assert_eq!(times, names, "every step timed once, in order");
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(
            shown,
            [some(steps[0]), some(steps[1]), some(steps[2]), None, None]
        );
    }
}
