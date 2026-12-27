//! Linux: a per-thread CPU-time POSIX timer signals SIGPROF to its own thread.

use std::io;
use std::sync::OnceLock;

#[derive(Default)]
pub struct Target {
    tid: libc::c_int,
    // Stored as `usize` because musl defines `pthread_t` as `*mut c_void`, which is not Send/Sync.
    pthread: usize,
}

pub struct Timer(libc::timer_t);

// SAFETY: a timer id is a kernel handle, usable and deletable from any thread.
unsafe impl Send for Timer {}

impl Target {
    pub fn current() -> Option<Self> {
        // SAFETY: gettid takes no arguments; pthread_self is always valid for the calling thread.
        let (tid, pthread) = unsafe {
            (
                libc::syscall(libc::SYS_gettid) as libc::c_int,
                libc::pthread_self() as usize,
            )
        };
        Some(Self { tid, pthread })
    }
}

pub fn arm(target: &Target, hz: u32) -> io::Result<Timer> {
    rt_time_allows_cpu_timers()?;
    arm_clock(target, hz, None)
}

/// Whether a thread CPU-clock timer can fire without the kernel killing the process.
///
/// Each time one fires, the kernel compares the thread's real-time runtime with RLIMIT_RTTIME
/// (`check_thread_timers`) and is satisfied only while that runtime is below the limit. A thread
/// that is not real-time has a runtime of 0, so a soft limit of 0 sends SIGXCPU and a hard limit of
/// 0 sends SIGKILL at the first sample. PipeWire's `module-rt` leaves both at 0 when it cannot get
/// real-time scheduling (no rtkit): `/profiler start` then killed the game with no crash report.
fn rt_time_allows_cpu_timers() -> io::Result<()> {
    let mut limit = libc::rlimit {
        rlim_cur: libc::RLIM_INFINITY,
        rlim_max: libc::RLIM_INFINITY,
    };
    // SAFETY: limit is a live out-pointer.
    if unsafe { libc::getrlimit(libc::RLIMIT_RTTIME, &mut limit) } != 0 {
        return Ok(());
    }
    if limit.rlim_cur == 0 || limit.rlim_max == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "RLIMIT_RTTIME is 0 (left so by the audio system's real-time module), \
             so a CPU timer would kill the game",
        ));
    }
    Ok(())
}

/// A timer on the monotonic clock, signalling SIGRTMIN: it queues, so it never merges with a CPU-time SIGPROF.
pub fn arm_wall(target: &Target, hz: u32) -> io::Result<Timer> {
    arm_clock(target, hz, Some(libc::CLOCK_MONOTONIC))
}

fn arm_clock(target: &Target, hz: u32, wall: Option<libc::clockid_t>) -> io::Result<Timer> {
    let period = 1_000_000_000 / u64::from(hz.max(1));
    let tick = libc::timespec {
        tv_sec: (period / 1_000_000_000) as _,
        tv_nsec: (period % 1_000_000_000) as _,
    };
    // SAFETY: all-zero is a valid sigevent/itimerspec; the out-pointers are live locals; the registry lock keeps the pthread alive.
    unsafe {
        let mut clock = wall.unwrap_or(0);
        if wall.is_none() {
            let rc = libc::pthread_getcpuclockid(target.pthread as libc::pthread_t, &mut clock);
            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc));
            }
        }
        let mut event: libc::sigevent = std::mem::zeroed();
        event.sigev_notify = libc::SIGEV_THREAD_ID;
        event.sigev_signo = if wall.is_some() {
            libc::SIGRTMIN()
        } else {
            libc::SIGPROF
        };
        event.sigev_notify_thread_id = target.tid;
        let mut id = std::ptr::null_mut();
        if libc::timer_create(clock, &mut event, &mut id) != 0 {
            return Err(io::Error::last_os_error());
        }
        let spec = libc::itimerspec {
            it_interval: tick,
            it_value: tick,
        };
        if libc::timer_settime(id, 0, &spec, std::ptr::null_mut()) != 0 {
            let e = io::Error::last_os_error();
            libc::timer_delete(id);
            return Err(e);
        }
        Ok(Timer(id))
    }
}

pub fn disarm(timer: Timer) {
    // SAFETY: the id came from timer_create and is deleted once (the caller took it out of its slot).
    unsafe { libc::timer_delete(timer.0) };
}

/// The calling thread's CPU clock; clock_gettime is async-signal-safe.
pub fn thread_cpu_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is a live out-pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// The kernel's scheduler ticks a second (its `CONFIG_HZ`): the coarse clock advances once a tick, and its
/// resolution is that step.
#[cfg(any(test, feature = "sampling-test-support"))]
pub(super) fn tick_hz() -> io::Result<f64> {
    let mut step = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: step is a live out-pointer.
    if unsafe { libc::clock_getres(libc::CLOCK_MONOTONIC_COARSE, &mut step) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let ns = step.tv_sec as f64 * 1e9 + step.tv_nsec as f64;
    Ok(1e9 / ns)
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
extern "C" fn handler(signal: libc::c_int, _: *mut libc::siginfo_t, uc: *mut libc::c_void) {
    // SAFETY: errno is thread-local; saving it keeps the interrupted code's value (async-signal-safe practice).
    let errno = unsafe { *libc::__errno_location() };
    // SAFETY: the kernel passes a valid ucontext_t to an SA_SIGINFO handler.
    let regs = unsafe { super::Regs::interrupted(uc) };
    super::on_sample(regs, signal != libc::SIGPROF);
    // SAFETY: restores the value saved above.
    unsafe { *libc::__errno_location() = errno };
}

/// Installs SIGPROF's handler once and leaves it (inert when nothing is armed): a signal queued before a stop must not kill the process.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub fn install_handler() -> io::Result<()> {
    static INSTALLED: OnceLock<Result<(), i32>> = OnceLock::new();
    let result = INSTALLED.get_or_init(|| {
        // SAFETY: a zeroed sigaction is filled in before use; the handler touches only thread-locals, atomics and the ring.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handler as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            // Each handler blocks the other signal, so the two never nest on one ring.
            libc::sigaddset(&mut action.sa_mask, libc::SIGPROF);
            libc::sigaddset(&mut action.sa_mask, libc::SIGRTMIN());
            for signal in [libc::SIGPROF, libc::SIGRTMIN()] {
                if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                    return Err(io::Error::last_os_error()
                        .raw_os_error()
                        .unwrap_or(libc::EINVAL));
                }
            }
            Ok(())
        }
    });
    result.map_err(io::Error::from_raw_os_error)
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub fn install_handler() -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
