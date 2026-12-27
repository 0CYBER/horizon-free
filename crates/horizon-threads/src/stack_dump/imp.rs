//! One emergency snapshot at a time. A dedicated worker unwinds and symbolizes the copy.

use std::cell::Cell;
use std::fmt::Write;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering::*};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::{Duration, Instant};

use super::NoStack;
use crate::unwind::{MAX_FRAMES, Regs, StackBounds};

struct Entry {
    key: usize,
    thread: usize,
    bounds: StackBounds,
}

static LIVE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

struct Registration(Cell<usize>);

impl Drop for Registration {
    fn drop(&mut self) {
        retire(self.0.get());
    }
}

thread_local! {
    static LOCAL: Registration = const { Registration(Cell::new(0)) };
}

pub(super) fn register() -> usize {
    // Starting a thread can itself need the loader lock. Do it before a hang.
    LazyLock::force(&FORMATTER);
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    LOCAL
        .try_with(|local| {
            // SAFETY: the calling thread is live, and LOCAL is already initialized.
            let thread = unsafe { libc::pthread_self() } as usize;
            let bounds = StackBounds::current().unwrap_or_default();
            let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            let key = local.0.get();
            if live.iter().any(|entry| entry.key == key) {
                return key;
            }
            // Never reuse a key, even if the OS recycles a pthread address.
            let Ok(key) = NEXT.try_update(Relaxed, Relaxed, |n| n.checked_add(1)) else {
                return 0;
            };
            live.push(Entry {
                key,
                thread,
                bounds,
            });
            local.0.set(key);
            key
        })
        .unwrap_or(0)
}

pub(super) fn retire(key: usize) {
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = live.iter().position(|entry| entry.key == key) {
        live.swap_remove(at);
    }
}

const SIGNAL: libc::c_int = libc::SIGURG;
const STACK_BYTES: usize = 128 * 1024;
const IDLE: usize = 0;
const WRITING: usize = 1;

// TARGET publishes the requested pthread and the preconfigured socket. Only that
// thread may claim it. While WRITING, even a timed-out request retains both ends
// of the socket. A subsequent request gets a fresh pair, never stale bytes.
static REQUEST: Mutex<Option<(UnixStream, UnixStream)>> = Mutex::new(None);
static TARGET: AtomicUsize = AtomicUsize::new(IDLE);
static FD: AtomicI32 = AtomicI32::new(-1);
static LO: AtomicUsize = AtomicUsize::new(0);
static HI: AtomicUsize = AtomicUsize::new(0);
static PC: AtomicUsize = AtomicUsize::new(0);
static SP: AtomicUsize = AtomicUsize::new(0);
static FP: AtomicUsize = AtomicUsize::new(0);
static LR: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);

extern "C" fn on_signal(_: libc::c_int, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // SAFETY: pthread_self is async-signal-safe. A stray or late signal on a
    // different thread must not consume the live request.
    let thread = unsafe { libc::pthread_self() } as usize;
    if thread <= WRITING
        || TARGET
            .compare_exchange(thread, WRITING, Acquire, Relaxed)
            .is_err()
    {
        return;
    }
    // SAFETY: SA_SIGINFO supplies the interrupted context, live only here.
    let regs = unsafe { Regs::interrupted(context) };
    PC.store(regs.pc, Relaxed);
    SP.store(regs.sp, Relaxed);
    FP.store(regs.fp, Relaxed);
    LR.store(regs.lr, Relaxed);
    let mut bytes = 0;
    let hi = HI.load(Relaxed);
    if (LO.load(Relaxed)..hi).contains(&regs.sp) {
        // SAFETY: save this thread's errno across async-signal-safe write. The
        // kernel copies a bounded prefix of the interrupted stack into a private
        // nonblocking socket. No Rust references to arbitrary stack words, no
        // allocator, locks or unwinder. An inaccessible page may truncate it.
        unsafe {
            #[cfg(target_os = "linux")]
            let errno = libc::__errno_location();
            #[cfg(target_os = "android")]
            let errno = libc::__errno();
            #[cfg(target_vendor = "apple")]
            let errno = libc::__error();
            let saved = *errno;
            let n = libc::write(
                FD.load(Relaxed),
                regs.sp as *const libc::c_void,
                STACK_BYTES.min(hi - regs.sp),
            );
            *errno = saved;
            bytes = n.max(0) as usize;
        }
    }
    BYTES.store(bytes, Relaxed);
    TARGET.store(IDLE, Release);
}

static INSTALLED: LazyLock<bool> = LazyLock::new(|| {
    // SAFETY: initialized mask and SA_SIGINFO match the handler's signature.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_signal as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART | libc::SA_SIGINFO;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(SIGNAL, &action, std::ptr::null_mut()) == 0
    }
});

fn snapshot(key: usize, wait: Duration) -> Result<(Regs, Vec<u8>), NoStack> {
    let started = Instant::now();
    let mut request = REQUEST.try_lock().map_err(|_| NoStack::NoAnswer)?;
    if TARGET.load(Acquire) != IDLE {
        return Err(NoStack::NoAnswer);
    }
    let live = LIVE.try_lock().map_err(|_| NoStack::NoAnswer)?;
    let entry = live
        .iter()
        .find(|e| e.key == key)
        .ok_or(NoStack::NoAnswer)?;
    let thread = entry.thread;
    if thread <= WRITING || !*INSTALLED {
        return Err(NoStack::Unsupported);
    }
    let pair = UnixStream::pair().map_err(|_| NoStack::NoAnswer)?;
    pair.0
        .set_nonblocking(true)
        .map_err(|_| NoStack::NoAnswer)?;
    pair.1
        .set_nonblocking(true)
        .map_err(|_| NoStack::NoAnswer)?;
    let (reader, writer) = request.insert(pair);
    FD.store(writer.as_raw_fd(), Relaxed);
    LO.store(entry.bounds.lo, Relaxed);
    HI.store(entry.bounds.hi, Relaxed);
    TARGET.store(thread, Release);
    // SAFETY: the TLS destructor and explicit retirement must remove this entry
    // under LIVE before thread exit. Keep the lock through delivery, not the wait.
    let sent = unsafe { libc::pthread_kill(thread as libc::pthread_t, SIGNAL) } == 0;
    drop(live);
    while TARGET.load(Acquire) != IDLE {
        let left = wait.saturating_sub(started.elapsed());
        if !sent || left.is_zero() {
            let _ = TARGET.compare_exchange(thread, IDLE, Relaxed, Relaxed);
            return Err(NoStack::NoAnswer);
        }
        std::thread::sleep(left.min(Duration::from_millis(2)));
    }
    let regs = Regs {
        pc: PC.load(Relaxed),
        fp: FP.load(Relaxed),
        sp: SP.load(Relaxed),
        lr: LR.load(Relaxed),
    };
    let mut stack = vec![0; BYTES.load(Relaxed)];
    reader
        .read_exact(&mut stack)
        .map_err(|_| NoStack::NoAnswer)?;
    *request = None;
    Ok((regs, stack))
}

type Job = Box<dyn FnOnce() + Send>;
static FORMATTER: LazyLock<Option<mpsc::SyncSender<Job>>> = LazyLock::new(|| {
    // At most one blocked formatter and one pending job, even if the loader never recovers.
    let (tx, rx) = mpsc::sync_channel::<Job>(1);
    std::thread::Builder::new()
        .name("watchdog-symbols".into())
        .spawn(move || {
            for job in rx {
                job();
            }
        })
        .ok()?;
    Some(tx)
});

pub(super) fn stack(key: usize, wait: Duration) -> Result<String, NoStack> {
    stack_with(key, wait, format_stack)
}

fn stack_with(
    key: usize,
    wait: Duration,
    format: impl FnOnce(Regs, Vec<u8>) -> String + Send + 'static,
) -> Result<String, NoStack> {
    let started = Instant::now();
    let (regs, stack) = snapshot(key, wait)?;
    let (tx, rx) = mpsc::channel();
    FORMATTER
        .as_ref()
        .ok_or(NoStack::Unsupported)?
        .try_send(Box::new(move || {
            if started.elapsed() < wait {
                let _ = tx.send(format(regs, stack));
            }
        }))
        .map_err(|_| NoStack::NoAnswer)?;
    rx.recv_timeout(wait.saturating_sub(started.elapsed()))
        .map_err(|_| NoStack::NoAnswer)
}

#[test]
fn a_blocked_formatter_does_not_hold_the_watchdog() {
    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = register();
    let (entered, started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let before = Instant::now();
    let result = stack_with(key, Duration::from_millis(100), move |_, _| {
        entered.send(()).unwrap();
        let _ = blocked.recv_timeout(Duration::from_secs(5));
        String::new()
    });
    let _ = release.send(());
    assert!(started.try_recv().is_ok());
    assert_eq!(result, Err(NoStack::NoAnswer));
    assert!(before.elapsed() < Duration::from_secs(2));
}

fn format_stack(regs: Regs, stack: Vec<u8>) -> String {
    let mut frames = [0; MAX_FRAMES];
    let depth = unwind(&regs, &stack, &mut frames);
    for pc in &mut frames[1..depth] {
        *pc = pc.saturating_sub(1);
    }
    format_frames(&frames[..depth])
}

#[cfg(not(target_vendor = "apple"))]
fn unwind(regs: &Regs, stack: &[u8], frames: &mut [usize]) -> usize {
    let mut unwinder = crate::eh::StackUnwinder::new();
    unwinder.refresh();
    frames[0] = regs.pc;
    unwinder.unwind(regs, stack, frames).max(1)
}

#[cfg(not(target_vendor = "apple"))]
fn format_frames(frames: &[usize]) -> String {
    let symbols = crate::symbols::symbolize(frames.iter().map(|&pc| pc as u64));
    let mut text = String::new();
    let mut i = 0;
    for &pc in frames {
        let names = symbols.frames(pc as u64);
        if names.is_empty() {
            let _ = writeln!(text, "{i:4}: {pc:#x}");
            i += 1;
        }
        for sym in names {
            let _ = writeln!(text, "{i:4}: {}", sym.name);
            if let Some(file) = &sym.file {
                let _ = writeln!(text, "             at {file}:{}", sym.line);
            }
            i += 1;
        }
    }
    text
}

#[cfg(target_vendor = "apple")]
fn unwind(regs: &Regs, stack: &[u8], frames: &mut [usize]) -> usize {
    // Darwin keeps frame records. Decode only complete records from the copy,
    // never dereference a frame pointer after the watched thread resumes.
    let bounds = StackBounds {
        lo: regs.sp,
        hi: regs.sp.saturating_add(stack.len()),
    };
    let mut n = crate::unwind::walk_records(regs.pc, regs.fp, regs.sp, bounds, frames, |fp| {
        let record = stack.get(fp - regs.sp..)?.get(..16)?;
        let next = usize::from_ne_bytes(record[..8].try_into().ok()?);
        let ret = usize::from_ne_bytes(record[8..].try_into().ok()?);
        Some((next, ret))
    });
    if cfg!(target_arch = "aarch64") {
        // Strip pointer authentication bits on arm64e. A leaf may omit its
        // frame record, leaving its caller only in the link register.
        const ADDRESS: usize = 0x0000_ffff_ffff_ffff;
        for pc in &mut frames[..n] {
            *pc &= ADDRESS;
        }
        let lr = regs.lr & ADDRESS;
        // A non-leaf's live LR can still point just past its own last call.
        // Only recover a missing caller when LR belongs to a different function
        // and isn't already represented by the first saved return address.
        if lr != 0
            && (n == 1 || frames[1] != lr)
            && let (Some(current), Some(caller)) =
                (function_start(frames[0]), function_start(lr - 1))
            && current != caller
        {
            n = (n + 1).min(frames.len());
            frames.copy_within(1..n - 1, 2);
            frames[1] = lr;
        }
    }
    n
}

#[cfg(target_vendor = "apple")]
fn function_start(pc: usize) -> Option<usize> {
    // SAFETY: dladdr initializes the local result on success. Only compare addresses.
    unsafe {
        let mut info = std::mem::zeroed();
        (libc::dladdr(pc as *const _, &mut info) != 0 && !info.dli_saddr.is_null())
            .then_some(info.dli_saddr as usize)
    }
}

#[cfg(target_vendor = "apple")]
fn format_frames(frames: &[usize]) -> String {
    let mut text = String::new();
    for (i, &pc) in frames.iter().enumerate() {
        // SAFETY: dladdr writes the local info and returns a NUL-terminated
        // symbol name on a match in the running image.
        unsafe {
            let mut info = std::mem::zeroed();
            if libc::dladdr(pc as *const _, &mut info) != 0 && !info.dli_sname.is_null() {
                let name = std::ffi::CStr::from_ptr(info.dli_sname).to_string_lossy();
                let _ = writeln!(text, "{i:4}: {:#}", rustc_demangle::demangle(&name));
            } else {
                let _ = writeln!(text, "{i:4}: {pc:#x}");
            }
        }
    }
    text
}
