//! Waiting for another thread without leaving the messages it sends unanswered.
//!
//! On Windows `vkQueuePresentKHR` may send the window a message and return only once the window's
//! thread has answered it (Vulkan specification, "Win32 Platform"). A thread that owns the window
//! and blocks until that present is done, without answering, waits forever.

use std::sync::atomic::{AtomicBool, Ordering};

/// Set by one thread when it is done, waited for by the thread that owns the window.
pub struct Signal {
    done: AtomicBool,
    #[cfg(windows)]
    event: Event,
}

/// Sets its [`Signal`] when dropped, so a thread that panics sets it too.
pub struct SetOnDrop<'a>(pub &'a Signal);

impl Drop for SetOnDrop<'_> {
    fn drop(&mut self) {
        self.0.set();
    }
}

impl Signal {
    /// A signal that is set. `None` where Windows gives no event to wait for: do the work on the
    /// window's own thread then.
    pub fn new() -> Option<Self> {
        Some(Self {
            done: AtomicBool::new(true),
            #[cfg(windows)]
            event: Event::new()?,
        })
    }

    /// Before the other thread is given its work.
    pub fn reset(&self) {
        self.done.store(false, Ordering::Release);
        #[cfg(windows)]
        self.event.reset();
    }

    pub fn set(&self) {
        self.done.store(true, Ordering::Release);
        #[cfg(windows)]
        self.event.set();
    }

    /// On Windows, returns once the signal is set, and answers what other threads send this
    /// thread's windows until then. Posted messages, input among them, stay in the queue.
    /// Only `done` ends the wait, so an event that can't be waited for, set or reset makes it
    /// slower but neither ends it early nor keeps it from ending.
    /// Elsewhere it returns at once: block on the work after it.
    pub fn answer_until_set(&self) {
        #[cfg(windows)]
        while !self.done.load(Ordering::Acquire) {
            let waited = self.event.wait_and_answer();
            if !waited && !self.done.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
}

#[cfg(windows)]
use windows::Event;

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_NOREMOVE, PM_QS_SENDMESSAGE,
        PeekMessageW, QS_SENDMESSAGE,
    };

    /// The longest wait before the caller looks at `done` again, in case setting the event failed.
    const CHECK_MS: u32 = 10;

    /// A manual-reset event.
    pub(super) struct Event(pub(super) HANDLE);

    // SAFETY: an event's handle may be used from any thread.
    unsafe impl Send for Event {}
    // SAFETY: as above; the calls on it need no exclusive access.
    unsafe impl Sync for Event {}

    impl Event {
        pub(super) fn new() -> Option<Self> {
            // SAFETY: no security attributes and no name.
            let handle = unsafe { CreateEventW(std::ptr::null(), 1, 1, std::ptr::null()) };
            (!handle.is_null()).then_some(Self(handle))
        }

        pub(super) fn set(&self) {
            // SAFETY: the handle is open until `drop`.
            unsafe { SetEvent(self.0) };
        }

        pub(super) fn reset(&self) {
            // SAFETY: the handle is open until `drop`.
            unsafe { ResetEvent(self.0) };
        }

        /// Waits up to [`CHECK_MS`] for the event or a message sent to this thread, and answers
        /// sent messages. False where it did not wait: Windows could not, or the event is set.
        pub(super) fn wait_and_answer(&self) -> bool {
            // SAFETY: one open handle; `message` is written before it is read, which it is not.
            unsafe {
                let woken = MsgWaitForMultipleObjectsEx(
                    1,
                    &self.0,
                    CHECK_MS,
                    QS_SENDMESSAGE,
                    MWMO_INPUTAVAILABLE,
                );
                // Delivers what was sent and takes nothing off the queue.
                let mut message: MSG = std::mem::zeroed();
                let only_sent = PM_NOREMOVE | PM_QS_SENDMESSAGE;
                PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, only_sent);
                woken != WAIT_FAILED && woken != WAIT_OBJECT_0
            }
        }
    }

    impl Drop for Event {
        fn drop(&mut self) {
            // SAFETY: the handle is this event's own and is not used again.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::{
        CREATE_EVENT_INITIAL_SET, CREATE_EVENT_MANUAL_RESET, CreateEventExW,
        SYNCHRONIZATION_SYNCHRONIZE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE, PostMessageW, SendMessageW, WM_APP,
        WM_GETTEXTLENGTH,
    };

    /// Runs `body` with a window of its thread; fails instead of hanging.
    fn with_window(body: impl FnOnce(HWND) + Send + 'static) {
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let title: Vec<u16> = "seven77\0".encode_utf16().collect();
            // SAFETY: a system class, null-terminated strings, destroyed by its own thread.
            unsafe {
                let window = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                assert!(!window.is_null());
                body(window);
                DestroyWindow(window);
            }
            done.send(()).unwrap();
        });
        finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the window's thread never came back");
    }

    /// Waits `rounds` times for a thread that sends this thread's window a message and needs the
    /// answer before it sets the signal.
    fn answers_a_sender(signal: Signal, rounds: u32) {
        with_window(move |window| {
            let signal = Arc::new(signal);
            for _ in 0..rounds {
                signal.reset();
                let (its, at) = (Arc::clone(&signal), window as isize);
                let sender = std::thread::spawn(move || {
                    let _set = SetOnDrop(&its);
                    // SAFETY: the window lives until this thread is joined.
                    unsafe { SendMessageW(at as HWND, WM_GETTEXTLENGTH, 0, 0) }
                });
                signal.answer_until_set();
                // A wait that gave up would hang here, answering nothing.
                assert_eq!(sender.join().unwrap(), 7);
            }
        });
    }

    #[test]
    fn a_message_sent_by_the_awaited_thread_is_answered() {
        answers_a_sender(Signal::new().unwrap(), 100);
    }

    #[test]
    fn a_sender_is_answered_where_windows_cannot_wait() {
        // No handle at all: waiting, setting and resetting all fail.
        let event = Event(std::ptr::null_mut());
        assert!(!event.wait_and_answer());
        let done = AtomicBool::new(true);
        answers_a_sender(Signal { done, event }, 10);
    }

    #[test]
    fn a_sender_is_answered_where_the_event_cannot_be_set_or_reset() {
        for state in [0, CREATE_EVENT_INITIAL_SET] {
            // A handle that may be waited for but not changed.
            // SAFETY: no security attributes and no name.
            let handle = unsafe {
                CreateEventExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    CREATE_EVENT_MANUAL_RESET | state,
                    SYNCHRONIZATION_SYNCHRONIZE,
                )
            };
            assert!(!handle.is_null());
            let event = Event(handle);
            let done = AtomicBool::new(true);
            answers_a_sender(Signal { done, event }, 10);
        }
    }

    #[test]
    fn posted_messages_wait_and_a_panicking_thread_sets_the_signal() {
        with_window(|window| {
            let signal = Arc::new(Signal::new().unwrap());
            signal.reset();
            // SAFETY: the window is this thread's.
            unsafe { PostMessageW(window, WM_APP, 0, 0) };
            let its = Arc::clone(&signal);
            let worker = std::thread::spawn(move || {
                let _set = SetOnDrop(&its);
                std::thread::sleep(Duration::from_millis(20));
                std::panic::resume_unwind(Box::new(()));
            });
            signal.answer_until_set();
            assert!(worker.join().is_err());
            use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW};
            // SAFETY: `message` is written by the call.
            let message = unsafe {
                let mut message: MSG = std::mem::zeroed();
                assert_ne!(
                    PeekMessageW(&mut message, window, WM_APP, WM_APP, PM_REMOVE),
                    0
                );
                message
            };
            assert_eq!(message.message, WM_APP);
        });
    }
}
