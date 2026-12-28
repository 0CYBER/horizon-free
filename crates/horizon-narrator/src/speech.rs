//! `com.mojang.text2speech.Narrator`: the platform's speech, opened and driven
//! on a thread of its own so the game never waits on it.
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(test, target_os = "linux"))]
mod linux_split;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod windows;

/// A platform's speech (`NarratorWindows`, `NarratorMac`, `NarratorLinux`),
/// used only on the thread that opened it.
pub trait Speech {
    /// `say`: `interrupt` drops what is queued and cuts off what is being said.
    fn say(&mut self, message: &str, interrupt: bool, volume: f32);
    /// `clear`: drops what is queued and stops speaking.
    fn clear(&mut self);
    /// Keep waiting messages here until the platform can speak the next one.
    fn ready(&mut self) -> bool {
        true
    }
}

/// `Narrator.getNarrator`: the platform's speech, or why there is none
/// (`Narrator.EMPTY`).
fn open(_queue: &Arc<Queue>) -> Result<Box<dyn Speech>, String> {
    #[cfg(windows)]
    return windows::Sapi::open().map(|s| Box::new(s) as Box<dyn Speech>);
    #[cfg(target_os = "macos")]
    return mac::Synthesizer::open().map(|s| Box::new(s) as Box<dyn Speech>);
    #[cfg(target_os = "linux")]
    return linux::Flite::open(Arc::clone(_queue)).map(|s| Box::new(s) as Box<dyn Speech>);
    #[allow(unreachable_code)]
    Err(format!("Unsupported platform {}", std::env::consts::OS))
}

/// Speech that is there but makes no sound (`HORIZON_NO_AUDIO`).
struct Silent;
impl Speech for Silent {
    fn say(&mut self, _: &str, _: bool, _: f32) {}
    fn clear(&mut self) {}
}

enum Command {
    Say(String, bool, f32),
    Clear,
    Stop,
}

impl Command {
    fn interrupts(&self) -> bool {
        !matches!(self, Self::Say(_, false, _))
    }
}

/// The only backlog, even on platforms that offer their own speech queue.
/// The worker releases the lock before calling into the platform.
#[derive(Default)]
struct Queue {
    pending: Mutex<VecDeque<Command>>,
    wake: Condvar,
}

impl Queue {
    fn send(&self, command: Command) {
        const MAX_PENDING: usize = 32;
        let mut pending = self.pending.lock().unwrap();
        if command.interrupts() {
            pending.clear();
        } else if pending.len() == MAX_PENDING {
            // Evict the oldest ordinary message, preserving a pending stop or announcement.
            let oldest = usize::from(pending[0].interrupts());
            pending.remove(oldest);
        }
        pending.push_back(command);
        if pending.len() == 1 {
            self.wake.notify_one();
        }
    }

    #[cfg(target_os = "linux")]
    fn interrupted(&self) -> bool {
        self.pending
            .lock()
            .unwrap()
            .front()
            .is_some_and(Command::interrupts)
    }

    fn next(&self, ready: bool) -> Option<Command> {
        let pending = self.pending.lock().unwrap();
        let (mut pending, timeout) = self
            .wake
            .wait_timeout_while(pending, Duration::from_millis(50), |pending| {
                pending
                    .front()
                    .is_none_or(|command| !ready && !command.interrupts())
            })
            .unwrap();
        if timeout.timed_out() {
            return None;
        }
        pending.pop_front()
    }
}

/// The game's handle on the speech thread.
pub(crate) struct Thread {
    commands: Arc<Queue>,
    /// Whether the speech opened, until [`super::Sink::active`] first asks.
    opened: Option<Receiver<bool>>,
    active: bool,
}

impl Thread {
    pub(crate) fn spawn(silent: bool) -> Thread {
        Self::spawn_with(move |queue| {
            if silent {
                Ok(Box::new(Silent))
            } else {
                open(queue)
            }
        })
    }

    fn spawn_with(
        open: impl FnOnce(&Arc<Queue>) -> Result<Box<dyn Speech>, String> + Send + 'static,
    ) -> Thread {
        let commands = Arc::new(Queue::default());
        let receive = Arc::clone(&commands);
        let (opened, ready) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("Narrator".into())
            .spawn(move || run(open(&receive), &opened, &receive));
        if let Err(e) = spawned {
            log::error!("Error while loading the narrator: {e}");
        }
        Thread {
            commands,
            opened: Some(ready),
            active: false,
        }
    }
}

fn run(speech: Result<Box<dyn Speech>, String>, opened: &Sender<bool>, commands: &Queue) {
    let mut speech = match speech {
        Ok(speech) => speech,
        Err(e) => {
            log::error!("Error while loading the narrator: {e}");
            let _ = opened.send(false);
            return;
        }
    };
    let _ = opened.send(true);
    loop {
        match commands.next(speech.ready()) {
            Some(Command::Say(message, interrupt, volume)) => {
                speech.say(&message, interrupt, volume)
            }
            Some(Command::Clear) => speech.clear(),
            Some(Command::Stop) => {
                speech.clear();
                return;
            }
            None => {}
        }
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        self.commands.send(Command::Stop);
    }
}

impl super::Sink for Thread {
    fn say(&mut self, message: &str, interrupt: bool, volume: f32) {
        self.commands
            .send(Command::Say(message.to_owned(), interrupt, volume));
    }
    fn clear(&mut self) {
        self.commands.send(Command::Clear);
    }
    /// Waits for the speech to open the first time it is asked (vanilla opens
    /// it in `Minecraft`'s constructor, before anything asks).
    fn active(&mut self) -> bool {
        if let Some(opened) = self.opened.take() {
            self.active = opened.recv().unwrap_or(false);
        }
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameNarrator, Status};

    struct Voice {
        heard: Sender<String>,
        resume: Receiver<()>,
    }

    impl Speech for Voice {
        fn say(&mut self, message: &str, _: bool, _: f32) {
            let _ = self.heard.send(message.to_owned());
            if message == "playing" {
                self.resume.recv().unwrap();
            }
        }

        fn clear(&mut self) {
            let _ = self.heard.send("stopped".into());
        }
    }

    fn next(output: &Receiver<String>) -> String {
        output.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    fn paused() -> (GameNarrator, Sender<()>, Receiver<String>) {
        let (heard, output) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let thread = Thread::spawn_with(move |_| {
            Ok(Box::new(Voice {
                heard,
                resume: wait,
            }))
        });
        let mut narrator = GameNarrator::with_sink(Box::new(thread));
        narrator.set_status(Status::All);
        narrator.say_chat_queued("playing");
        assert_eq!(next(&output), "playing");
        for i in 0..100 {
            narrator.say_system_chat_queued(&i.to_string());
        }
        (narrator, resume, output)
    }

    #[test]
    fn clear_discards_waiting_chat_but_keeps_later_speech() {
        let (mut narrator, resume, output) = paused();
        narrator.clear();
        narrator.say_chat_queued("after");
        resume.send(()).unwrap();
        assert_eq!(next(&output), "stopped");
        assert_eq!(next(&output), "after");
    }

    #[test]
    fn turning_off_interrupts_even_without_an_explicit_clear() {
        let (mut narrator, resume, output) = paused();
        narrator.update_status(Status::Off, "off");
        resume.send(()).unwrap();
        assert_eq!(next(&output), "off");
    }

    #[test]
    fn a_slow_voice_keeps_only_recent_chat_in_order() {
        let (_narrator, resume, output) = paused();
        resume.send(()).unwrap();
        for i in 68..100 {
            assert_eq!(next(&output), i.to_string());
        }
    }
}
