//! Scheduling hints for the game's threads and its allocator: the few OS calls
//! that the other crates, which forbid unsafe code, can't make themselves.

pub mod alloc_count;
#[cfg(feature = "test-allocation-probe")]
pub mod allocation_probe;
pub mod allocator_stats;
/// The game window's boot screen, before wgpu's first frame paints over it.
#[cfg(target_os = "windows")]
pub mod boot_paint;
pub mod callgrind;
#[cfg(target_os = "macos")]
pub mod file_acl;
#[cfg(windows)]
pub mod file_publish;
pub mod heap_census;
#[cfg(target_os = "linux")]
pub mod heap_sample;
pub mod jobs;
#[cfg(windows)]
pub mod process_job;
pub mod process_memory;
#[cfg(target_os = "linux")]
pub mod profile;
#[cfg(target_os = "linux")]
pub mod sampler;
pub mod server_core;
pub mod sizing;
pub mod stack_dump;
/// Alt+Space and a bare Alt never open the window's system menu, as in GLFW.
#[cfg(target_os = "windows")]
pub mod system_menu;
#[cfg(feature = "test-game-dir")]
pub mod test_game_dir;
pub mod unwind;
pub mod work;

use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

/// The worker threads the machine offers this process: `available_parallelism`'s
/// answer (its share of the cores — CPU affinity, a container's quota), resolved
/// once, since it doesn't change under a run and asking again on a later path
/// can only disagree with the pools already started. `HORIZON_WORKER_THREADS`
/// sets it instead, to cap every pool on a machine whose OS reports more cores
/// than a run should take; a value that isn't a positive number is ignored.
/// Each pool keeps its own share of the count (the streaming pool all but one,
/// far decoration a third of it).
pub fn worker_count() -> usize {
    static COUNT: OnceLock<usize> = OnceLock::new();
    *COUNT.get_or_init(|| {
        parse_worker_count(std::env::var("HORIZON_WORKER_THREADS").ok())
            .unwrap_or_else(|| available_parallelism().map_or(1, |n| n.get()))
    })
}

/// The CPUs this process may use, for sizing a pool: `std::thread::available_parallelism`,
/// except while the server thread holds a core of its own ([`server_core`]), when the calling
/// thread's own mask is narrower than the process's (the server thread's is that core alone,
/// the threads moved off it have the rest): then the whole set the reservation was taken from.
pub fn available_parallelism() -> std::io::Result<std::num::NonZeroUsize> {
    server_core::whole_set().map_or_else(std::thread::available_parallelism, Ok)
}

/// `HORIZON_SERIAL_TICK=all`: every [`par_chunks_mut`] keeps its chunks on the
/// calling thread, in order — the serial reference a parallel phase of the
/// tick is checked against, tick by tick (#8158).
pub fn serial_tick_all() -> bool {
    static ALL: OnceLock<bool> = OnceLock::new();
    *ALL.get_or_init(|| {
        std::env::var("HORIZON_SERIAL_TICK").is_ok_and(|v| v.eq_ignore_ascii_case("all"))
    })
}

/// Runs `f` over `items` in chunks of `chunk`, in place. Helper threads take
/// the next chunk as they finish one under a scope, the calling thread working
/// too; a helper the system refuses to start leaves its chunks to the others,
/// and the calling thread does all of it at worst (the region writer's
/// `share_out` shape). A chunk runs on whatever thread takes it, so `f` must
/// not depend on the order; nothing is shared out while one chunk is the
/// whole slice, or while [`serial_tick_all`] holds the tick serial. The
/// thread-locals the tick relies on do not follow a helper: set them in `f`,
/// as `block_contact::in_level` wraps a level's own.
pub fn par_chunks_mut<T: Send>(items: &mut [T], chunk: usize, f: impl Fn(&mut [T]) + Send + Sync) {
    par_chunks_mut_with(items, chunk, f, !serial_tick_all());
}

/// [`par_chunks_mut`] with whether the work is shared out (its test).
pub fn par_chunks_mut_with<T: Send>(
    items: &mut [T],
    chunk: usize,
    f: impl Fn(&mut [T]) + Send + Sync,
    parallel: bool,
) {
    let chunk = chunk.max(1);
    let count = items.len().div_ceil(chunk);
    if !parallel || count < 2 {
        for slice in items.chunks_mut(chunk) {
            f(slice);
        }
        return;
    }
    // A helper takes a chunk whole, so no thread sees another's half of one;
    // the lock is only held while a chunk is taken, never while it runs.
    let pending: std::sync::Mutex<Vec<&mut [T]>> =
        std::sync::Mutex::new(items.chunks_mut(chunk).collect());
    let work = || {
        while let Some(slice) = pending.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            f(slice);
        }
    };
    std::thread::scope(|scope| {
        let helpers = worker_count().saturating_sub(1).clamp(1, count - 1);
        let threads: Vec<_> = (0..helpers)
            .filter_map(|_| {
                horizon_guest_stack::builder()
                    .spawn_scoped(scope, || {
                        server_core::leave_reserved();
                        work()
                    })
                    .ok()
            })
            .collect();
        work();
        for t in threads {
            t.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
        }
    });
}

#[cfg(test)]
mod par_chunks_tests {
    use super::par_chunks_mut_with;

    /// Every item is visited exactly once, in parallel and on the caller
    /// alone: each adds one to itself, whatever thread its chunk ran on.
    #[test]
    fn every_item_runs_once_shared_out_or_not() {
        for parallel in [true, false] {
            let mut items: Vec<usize> = (0..10_000).collect();
            par_chunks_mut_with(
                &mut items,
                16,
                |chunk| {
                    for i in chunk {
                        *i += 1;
                    }
                },
                parallel,
            );
            assert_eq!(items, (1..=10_000).collect::<Vec<_>>(), "{parallel}");
        }
    }

    /// A slice one chunk long never starts a helper, whichever way it is
    /// asked for.
    #[test]
    fn one_chunk_stays_whole() {
        let mut items = vec![0usize; 3];
        par_chunks_mut_with(
            &mut items,
            16,
            |chunk| {
                assert_eq!(chunk.len(), 3);
                for i in chunk {
                    *i = 7;
                }
            },
            true,
        );
        assert_eq!(items, vec![7, 7, 7]);
    }
}

/// The chunk worker pool's automatic size (`jobs::default_threads`, Graphics > Worker
/// threads on Auto): every core but one, as vanilla's `Util.maxAllowedExecutorThreads`,
/// counting on Apple silicon only its performance cores. Its efficiency cores are slower,
/// and workers there kept the render and server threads waiting for a performance core: on
/// a base M4 (4 performance and 6 efficiency cores) a fast flight's p99 frame went from
/// 20 ms with 9 workers to 7 ms with 3 (#11294).
pub fn default_workers() -> usize {
    workers_for(worker_count(), performance_cores)
}

/// The cores this process has for its pools: [`worker_count`]'s share, narrowed to
/// the performance cores where the machine tells them apart (its efficiency cores
/// don't carry a worker, see [`default_workers`]).
pub(crate) fn usable_cores() -> usize {
    usable_cores_for(worker_count(), performance_cores)
}

/// [`usable_cores`] for `cores` cores, of which `performance` (asked only here, the
/// sysctl) are performance cores where the machine tells them apart (`None` elsewhere).
fn usable_cores_for(cores: usize, performance: impl FnOnce() -> Option<usize>) -> usize {
    let fast = performance().filter(|&n| n > 0).unwrap_or(cores);
    cores.min(fast)
}

/// [`default_workers`] for `cores` cores, of which `performance` (asked only here, the
/// sysctl) are performance cores where the machine tells them apart (`None` elsewhere):
/// one less than the smaller count, at least 1.
fn workers_for(cores: usize, performance: impl FnOnce() -> Option<usize>) -> usize {
    usable_cores_for(cores, performance)
        .saturating_sub(1)
        .max(1)
}

/// The machine's performance cores:
/// - on Apple silicon via `hw.perflevel0.physicalcpu`
/// - on Linux by comparing max frequencies in `/sys/devices/system/cpu/cpu*/cpufreq/cpuinfo_max_freq`
///   (Intel Alder Lake, Raptor Lake, Meteor Lake, big.LITTLE ARM)
#[cfg(target_vendor = "apple")]
fn performance_cores() -> Option<usize> {
    let mut count: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: a NUL-terminated name; `count` and `size` are live locals of the size passed.
    let read = unsafe {
        libc::sysctlbyname(
            c"hw.perflevel0.physicalcpu".as_ptr(),
            (&raw mut count).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (read == 0 && count > 0).then_some(count as usize)
}

#[cfg(target_os = "linux")]
fn performance_cores() -> Option<usize> {
    // Read max frequencies across CPUs from sysfs
    let mut max_freq = 0u64;
    let mut freqs = Vec::new();
    let mut cpu_idx = 0;
    loop {
        let path = format!("/sys/devices/system/cpu/cpu{cpu_idx}/cpufreq/cpuinfo_max_freq");
        match std::fs::read_to_string(path) {
            Ok(content) => {
                if let Ok(freq) = content.trim().parse::<u64>() {
                    max_freq = max_freq.max(freq);
                    freqs.push(freq);
                }
                cpu_idx += 1;
            }
            Err(_) => break,
        }
    }

    if freqs.is_empty() {
        return None;
    }

    // Check if there is frequency disparity indicating asymmetric cores (hybrid architecture)
    let min_freq = *freqs.iter().min()?;
    if min_freq < max_freq {
        // Count performance cores (within 5% of max frequency)
        let threshold = max_freq.saturating_sub(max_freq / 20);
        let p_threads = freqs.iter().filter(|&&f| f >= threshold).count();
        if p_threads > 0 && p_threads < freqs.len() {
            return Some(p_threads);
        }
    }
    None
}

#[cfg(windows)]
fn performance_cores() -> Option<usize> {
    use windows_sys::Win32::System::SystemInformation::{
        CpuSetInformation, GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
    };

    let mut length = 0u32;
    // SAFETY: probing the required buffer size with a null pointer is documented.
    unsafe {
        GetSystemCpuSetInformation(
            std::ptr::null_mut(),
            0,
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if length == 0 {
        return None;
    }

    let mut buf = vec![0u8; length as usize];
    // SAFETY: `buf` has `length` bytes; `length` receives the bytes written.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            buf.as_mut_ptr().cast(),
            length,
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        return None;
    }

    let mut classes = Vec::new();
    let mut offset = 0usize;
    let total_len = length as usize;
    while offset + 8 <= total_len {
        // SAFETY: `offset + 8 <= total_len`, reading header Size and Type fields.
        let size = unsafe { buf.as_ptr().add(offset).cast::<u32>().read_unaligned() } as usize;
        if size < 8 || offset + size > total_len {
            break;
        }
        // SAFETY: `offset + 8 <= total_len`.
        let kind = unsafe { buf.as_ptr().add(offset + 4).cast::<i32>().read_unaligned() };
        if kind == CpuSetInformation && size >= std::mem::size_of::<SYSTEM_CPU_SET_INFORMATION>() {
            // SAFETY: size is checked to cover `SYSTEM_CPU_SET_INFORMATION`.
            let info = unsafe {
                buf.as_ptr()
                    .add(offset)
                    .cast::<SYSTEM_CPU_SET_INFORMATION>()
                    .read_unaligned()
            };
            // SAFETY: `kind == CpuSetInformation` selects the `CpuSet` union variant.
            let eff = unsafe { info.Anonymous.CpuSet.EfficiencyClass };
            classes.push(eff);
        }
        offset += size;
    }

    let min_eff = *classes.iter().min()?;
    let max_eff = *classes.iter().max()?;
    if min_eff < max_eff {
        let p_threads = classes.iter().filter(|&&e| e == max_eff).count();
        if p_threads > 0 && p_threads < classes.len() {
            return Some(p_threads);
        }
    }
    None
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux", windows)))]
fn performance_cores() -> Option<usize> {
    None
}

/// `Some(n)` when `value` names a positive count (`" 4 "` counts; `"0"`,
/// `"lots"`, a missing variable don't).
fn parse_worker_count(value: Option<String>) -> Option<usize> {
    value?.trim().parse().ok().filter(|&n| n > 0)
}

/// `true` only for `1` (`" 1 "` counts): `HORIZON_DECODER_PRIORITY` off where
/// a run doesn't ask for it, and off for a value someone mistyped.
fn parse_decoder_priority(value: Option<String>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Ask the OS to run the calling thread ahead of the process's other
/// threads, as vanilla's `MinecraftServer.spin` does for its server thread
/// (`Thread.setPriority(8)` when there are more than four processors), so
/// world generation and chunk encoding on every other core don't hold a tick
/// back (the client asks the same for its render thread, so they don't hold
/// a frame back either): user-interactive quality of service on macOS,
/// above-normal priority on Windows. Nothing elsewhere: Linux lets an
/// unprivileged thread lower its priority but not raise it (and the JVM
/// leaves it there too). Whether the OS took it.
pub fn favour_current() -> bool {
    if available_parallelism().map_or(1, |n| n.get()) <= 4 {
        return false;
    }
    favour()
}

#[cfg(target_vendor = "apple")]
fn favour() -> bool {
    // SAFETY: sets the calling thread's own QoS class; no pointers.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0) == 0
    }
}

#[cfg(windows)]
fn favour() -> bool {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    // SAFETY: GetCurrentThread's pseudo handle needs no closing.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) != 0 }
}

#[cfg(not(any(target_vendor = "apple", windows)))]
fn favour() -> bool {
    false
}

/// Called by a chunk decoder thread as it starts (the `ChunkDecoder` worker,
/// up to four): the calling thread stays at the ordinary priority, below the
/// one that ticks and draws a frame, as a decoder should. `HORIZON_DECODER_PRIORITY=1`
/// gives the old raise back for an A/B run ([`favour_current`]); a value read
/// once, like [`worker_count`]. Whether the OS took a raise it still asked for.
pub fn chunk_decoder_current() -> bool {
    static SWITCH: OnceLock<bool> = OnceLock::new();
    let asked = *SWITCH
        .get_or_init(|| parse_decoder_priority(std::env::var("HORIZON_DECODER_PRIORITY").ok()));
    asked && favour_current()
}

/// The CPU time the calling thread has used, where only an OS call gives it
/// precisely. Windows counts it exactly only in cycles of the time-stamp
/// counter (`QueryThreadCycleTime`; `GetThreadTimes` moves in scheduler ticks
/// of ~15.6 ms), so the counter's rate is measured once against the wall
/// clock and cycles convert to time. `None` elsewhere: unix callers read
/// `CLOCK_THREAD_CPUTIME_ID` themselves.
#[cfg(all(windows, target_arch = "x86_64"))]
pub fn thread_cpu() -> Option<std::time::Duration> {
    use std::{
        sync::OnceLock,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::System::{
        Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime,
    };
    // Time-stamp counter cycles per nanosecond.
    static RATE: OnceLock<f64> = OnceLock::new();
    let rate = *RATE.get_or_init(|| {
        // SAFETY: RDTSC has no preconditions on x86_64.
        let tsc = || unsafe { core::arch::x86_64::_rdtsc() };
        let (wall, start) = (Instant::now(), tsc());
        std::thread::sleep(Duration::from_millis(20));
        (tsc() - start) as f64 / wall.elapsed().as_nanos() as f64
    });
    let mut cycles = 0;
    // SAFETY: GetCurrentThread's pseudo handle needs no closing; a valid out pointer.
    if unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) } == 0 {
        return None;
    }
    Some(Duration::from_nanos((cycles as f64 / rate) as u64))
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub fn thread_cpu() -> Option<std::time::Duration> {
    None
}

/// Clones the file or the whole folder `from` as `to`, which must not exist, in one call
/// that shares the data (APFS `clonefile`, folders included). `Unsupported` where there is
/// no such call: the caller copies the files itself.
pub fn clone_tree(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = |p: &std::path::Path| {
            std::ffi::CString::new(p.as_os_str().as_bytes())
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
        };
        let (from, to) = (path(from)?, path(to)?);
        // SAFETY: both paths are NUL-terminated strings that outlive the call.
        if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            return Ok(());
        }
        Err(std::io::Error::last_os_error())
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = (from, to);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// Set once as the game starts, before its helper threads do: they then go
/// behind the server thread and the render thread (`behind_server`).
static HELPERS_BEHIND: AtomicBool = AtomicBool::new(false);

/// How many nice levels a helper thread goes below the process on Linux and Android.
#[cfg(any(target_os = "linux", target_os = "android"))]
const BEHIND: i32 = 10;

/// From now on, the helper threads that call `behind_server` as they start
/// go behind the server thread (a dedicated server's or single player's)
/// and the render thread. Call it before they start.
pub fn put_helpers_behind() {
    HELPERS_BEHIND.store(true, Ordering::Relaxed);
}

/// Called by a helper thread as it starts (world generation, lighting and
/// meshing, a connection's packet writer): work no tick or frame waits for.
/// Once `put_helpers_behind` was called, the helper lowers itself instead,
/// which an unprivileged thread may: on Linux and Android, where the server and
/// render threads can't be raised (`favour_current`), 10 nice levels below
/// the process, or, where nice runs out (a game started under nice 10 or
/// more), the idle class, which runs the thread only when no ordinary thread
/// wants its core; on macOS and Windows the same one-step lowering as
/// [`far_terrain_current`] (utility quality of service, below-normal priority).
/// A tick or a frame then gets a core when it starts instead
/// of waiting behind them. Nothing elsewhere. Whether the OS took it.
pub fn behind_server() -> bool {
    // Avoid the server core when this thread's existing selection permits it.
    server_core::leave_reserved();
    HELPERS_BEHIND.load(Ordering::Relaxed) && behind()
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn idle_sched_param() -> libc::sched_param {
    // SAFETY: `sched_param` is a plain C struct; zero-init also covers musl's extra fields.
    let mut param: libc::sched_param = unsafe { std::mem::zeroed() };
    param.sched_priority = 0;
    param
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn behind() -> bool {
    // SAFETY: these read and set the calling thread's own nice value or
    // policy (who 0, pid 0 is the calling thread on Linux and Android); `param` lives
    // across the call.
    unsafe {
        let nice = libc::getpriority(libc::PRIO_PROCESS as _, 0);
        if nice + BEHIND <= 19 {
            libc::setpriority(libc::PRIO_PROCESS as _, 0, nice + BEHIND) == 0
        } else {
            let param = idle_sched_param();
            libc::sched_setscheduler(0, libc::SCHED_IDLE, &param) == 0
        }
    }
}

#[cfg(any(target_vendor = "apple", windows))]
fn behind() -> bool {
    far()
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    windows
)))]
fn behind() -> bool {
    false
}

/// Sleeps for `duration` using a high-resolution waitable timer on Windows
/// (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) so frame pacing does not suffer
/// from the default 15.6 ms system timer tick. Falls back to `std::thread::sleep`
/// on non-Windows platforms or if the timer API is unavailable.
pub fn sleep_high_res(duration: std::time::Duration) {
    if duration.is_zero() {
        return;
    }
    #[cfg(windows)]
    {
        if windows_high_res_sleep(duration) {
            return;
        }
    }
    std::thread::sleep(duration);
}

#[cfg(windows)]
fn windows_high_res_sleep(duration: std::time::Duration) -> bool {
    use std::cell::Cell;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
        TIMER_ALL_ACCESS, WaitForSingleObject,
    };

    struct TimerHandle(Cell<HANDLE>);
    impl Drop for TimerHandle {
        fn drop(&mut self) {
            let h = self.0.get();
            if !h.is_null() {
                // SAFETY: `h` was created by `CreateWaitableTimerExW` and is valid.
                unsafe { CloseHandle(h) };
            }
        }
    }

    thread_local! {
        static TIMER: TimerHandle = const { TimerHandle(Cell::new(std::ptr::null_mut())) };
    }

    TIMER.with(|cell| {
        let mut handle = cell.0.get();
        if handle.is_null() {
            // SAFETY: creating an unnamed, auto-reset high-resolution waitable timer.
            handle = unsafe {
                CreateWaitableTimerExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                )
            };
            if handle.is_null() {
                return false;
            }
            cell.0.set(handle);
        }

        // 100-ns intervals, negative = relative due time.
        let ticks = (duration.as_nanos() / 100).clamp(1, i64::MAX as u128) as i64;
        let due_time = -ticks;
        // SAFETY: `handle` is a valid waitable timer and `due_time` points to a local i64.
        let ok = unsafe { SetWaitableTimer(handle, &due_time, 0, None, std::ptr::null(), 0) };
        if ok == 0 {
            return false;
        }
        // SAFETY: waiting on our own thread-local timer handle.
        unsafe { WaitForSingleObject(handle, INFINITE) == WAIT_OBJECT_0 }
    })
}

/// Physical RAM size in bytes via Win32 (`GlobalMemoryStatusEx`), avoiding process spawns.
#[cfg(windows)]
pub fn physical_ram_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    // SAFETY: `MEMORYSTATUSEX` is a plain Win32 struct; `dwLength` is initialized below.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `status` is properly initialized with `dwLength`.
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 && status.ullTotalPhys > 0 {
        Some(status.ullTotalPhys)
    } else {
        None
    }
}

#[cfg(not(windows))]
pub fn physical_ram_bytes() -> Option<u64> {
    None
}

/// Physical CPU core count via Win32 (`GetLogicalProcessorInformationEx`), avoiding process spawns.
#[cfg(windows)]
pub fn physical_core_count() -> Option<u16> {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };

    let mut length = 0u32;
    // SAFETY: probing required buffer size with null pointer is documented.
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut length)
    };
    if length == 0 {
        return None;
    }

    let mut buf = vec![0u8; length as usize];
    // SAFETY: `buf` has `length` bytes; `length` receives the bytes written.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            buf.as_mut_ptr()
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(),
            &mut length,
        )
    };
    if ok == 0 {
        return None;
    }

    let mut count = 0u16;
    let mut offset = 0usize;
    let total_len = length as usize;
    while offset + 8 <= total_len {
        // SAFETY: `offset + 8 <= total_len`; `Size` is the second u32 in the header.
        let size = unsafe { buf.as_ptr().add(offset + 4).cast::<u32>().read_unaligned() } as usize;
        if size < 8 || offset + size > total_len {
            break;
        }
        count = count.saturating_add(1);
        offset += size;
    }
    (count > 0).then_some(count)
}

#[cfg(not(windows))]
pub fn physical_core_count() -> Option<u16> {
    None
}

/// Called by a far terrain thread as it starts (sampling, meshing and decorating
/// distant tiles): work the near chunks, the ticks and the frames must never
/// wait behind. On Linux and Android that is `behind_server`. On macOS and
/// Windows the thread lowers itself one step, unconditionally (whereas
/// `behind_server` does the same only once `put_helpers_behind` was called):
/// utility quality of service on macOS (background would throttle it to a
/// crawl on battery) and below-normal priority on Windows, so the helpers that
/// mesh and light the chunks around the player go first. Whether the OS took it.
pub fn far_terrain_current() -> bool {
    far()
}

#[cfg(not(any(target_vendor = "apple", windows)))]
fn far() -> bool {
    behind_server()
}

#[cfg(target_vendor = "apple")]
fn far() -> bool {
    // SAFETY: sets the calling thread's own QoS class; no pointers.
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) == 0 }
}

#[cfg(windows)]
fn far() -> bool {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: GetCurrentThread's pseudo handle needs no closing.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) != 0 }
}

/// For a far terrain thread that `far_terrain_current` lowered: behind the
/// near terrain while it loads (`behind`), and back to the default once it
/// is in. Kept at utility quality of service for good, macOS ran the far
/// terrain on the efficiency cores long after the near chunks were in, and
/// it took minutes to settle. On Linux and Android an unprivileged thread
/// can't raise its priority again: it stays behind (`behind_server`), as it
/// always has there, and this changes nothing. On Windows it stays below
/// normal for good too: back at normal, the far threads stood level with the
/// game's other helpers and the rest of the desktop, the suspected cause of a
/// world entry freezing a 16-thread PC (#19952). Whether the OS took it.
#[cfg(target_vendor = "apple")]
pub fn far_terrain_behind(behind: bool) -> bool {
    // Both set the class outright: calling again is harmless.
    if behind { far() } else { far_back() }
}

#[cfg(not(target_vendor = "apple"))]
pub fn far_terrain_behind(_behind: bool) -> bool {
    false
}

#[cfg(target_vendor = "apple")]
fn far_back() -> bool {
    // SAFETY: sets the calling thread's own QoS class; no pointers.
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_DEFAULT, 0) == 0 }
}

/// Puts a thread [`favour_current`] raised back at the default priority, the
/// one a new thread has on Windows (the default quality of service on macOS):
/// for the tick's helpers, which take the render thread's priority only while
/// frames can share them. Nothing elsewhere, where nothing was raised. Whether
/// the OS took it.
#[cfg(target_vendor = "apple")]
pub fn unfavour_current() -> bool {
    far_back()
}

#[cfg(windows)]
pub fn unfavour_current() -> bool {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_NORMAL,
    };
    // SAFETY: GetCurrentThread's pseudo handle needs no closing.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) != 0 }
}

#[cfg(not(any(target_vendor = "apple", windows)))]
pub fn unfavour_current() -> bool {
    false
}

/// Run the calling thread only on a core nothing else wants: work that may
/// take seconds and that nothing waits for yet (the stronghold rings while a
/// world opens). The idle class on Linux, background quality of service on
/// macOS, idle priority on Windows. Whether the OS took it.
pub fn idle_current() -> bool {
    idle()
}

#[cfg(target_os = "linux")]
fn idle() -> bool {
    let param = idle_sched_param();
    // SAFETY: sets the calling thread's own policy (pid 0); `param` lives
    // across the call.
    unsafe { libc::sched_setscheduler(0, libc::SCHED_IDLE, &param) == 0 }
}

#[cfg(target_vendor = "apple")]
fn idle() -> bool {
    // SAFETY: sets the calling thread's own QoS class; no pointers.
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_BACKGROUND, 0) == 0 }
}

#[cfg(windows)]
fn idle() -> bool {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE,
    };
    // SAFETY: GetCurrentThread's pseudo handle needs no closing.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE) != 0 }
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple", windows)))]
fn idle() -> bool {
    false
}

/// How many stop requests (Ctrl-C, SIGTERM, SIGHUP) arrived since `catch_stop_signals`.
pub fn stop_requests() -> u32 {
    STOP_REQUESTS.load(std::sync::atomic::Ordering::SeqCst)
}

static STOP_REQUESTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Count stop requests from outside instead of dying on them: vanilla's "Client Shutdown Thread"
/// (`Main.java`) halts the integrated server when the JVM shuts down, and the JVM does that on
/// these signals, so a killed game still saves. The caller's event loop turns the first request
/// into a normal quit; a second one (the save is stuck) ends the process at once.
#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
pub fn catch_stop_signals() {
    extern "C" fn handle(_: libc::c_int) {
        if STOP_REQUESTS.fetch_add(1, Ordering::SeqCst) >= 1 {
            // SAFETY: _exit is async-signal-safe; 130 is the shell's code for a Ctrl-C death.
            unsafe { libc::_exit(130) }
        }
    }
    let handler = handle as extern "C" fn(libc::c_int);
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only touches an atomic and calls _exit, both async-signal-safe.
        unsafe {
            // A signal ignored from the start stays ignored, as the JVM leaves it (`nohup`'s SIGHUP:
            // a server started that way outlives its terminal).
            if libc::signal(signal, handler as libc::sighandler_t) == libc::SIG_IGN {
                libc::signal(signal, libc::SIG_IGN);
            }
        }
    }
}

/// Windows and the other systems keep their default: a closed window is a `CloseRequested`.
#[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
pub fn catch_stop_signals() {}

/// The game's global allocator (`#[global_allocator]` in `horizon-client`'s library).
/// World generation, meshing and the tick allocate and free small blocks on
/// every worker at once; the system heaps serialise them (Windows' heap was
/// 16% of a chunk's generation time), mimalloc keeps a heap per thread.
/// On Linux it samples allocations while a capture runs (`heap_sample`).
#[cfg(all(target_os = "linux", not(feature = "test-allocation-count")))]
pub type Allocator = heap_sample::SamplingAllocator;
#[cfg(all(not(target_os = "linux"), not(feature = "test-allocation-count")))]
pub type Allocator = mimalloc::MiMalloc;
/// The game's mimalloc allocator.
#[cfg(not(feature = "test-allocation-count"))]
pub const ALLOCATOR: Allocator = Allocator {};

/// The game's global allocator: the census, else counting mimalloc, else [`Allocator`].
#[cfg(feature = "alloc-census")]
pub type GameAllocator = heap_census::CensusAllocator;
#[cfg(all(feature = "alloc-count", not(feature = "alloc-census")))]
pub type GameAllocator = alloc_count::CountingAllocator;
#[cfg(not(any(feature = "alloc-count", feature = "alloc-census")))]
pub type GameAllocator = Allocator;
/// The value of [`GameAllocator`].
pub const GAME_ALLOCATOR: GameAllocator = GameAllocator {};

#[cfg(feature = "test-allocation-count")]
pub mod allocation_count;
#[cfg(feature = "test-allocation-count")]
pub use allocation_count::{ALLOCATOR, Allocator};

/// The global allocator of a build with the `alloc-census` feature: live
/// heap bytes by startup step and thread, for `horizon-ctl memory`.
pub use heap_census::CensusAllocator;
/// Whether this build counts the heap by tag (feature `alloc-census`).
pub const HEAP_CENSUS: bool = cfg!(feature = "alloc-census");
/// Tag the calling thread's allocations `name` while the guard lives, in a
/// build that counts the heap ([`HEAP_CENSUS`]); nothing otherwise.
#[inline]
pub fn heap_tag(name: &'static str) -> Option<heap_census::Tag> {
    HEAP_CENSUS.then(|| heap_census::tag(name))
}

/// `mi_option_purge_delay` in mimalloc.h (index 15 in v2 and v3); the bindings
/// don't name it.
const PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;
/// `mi_option_page_commit_on_demand` in mimalloc.h (index 40 in v3): commit a page's memory as its
/// blocks are touched instead of all of it when the page is made.
const PAGE_COMMIT_ON_DEMAND: libmimalloc_sys::mi_option_t = 40;
/// `mi_option_allow_thp` in mimalloc.h (index 43 in v3); unnamed in the bindings too.
#[cfg(target_os = "linux")]
const ALLOW_THP: libmimalloc_sys::mi_option_t = 43;

/// Set the allocator up, first thing in `main`: free pages go back to the OS
/// at once instead of a second later. With mimalloc's delay the game held a
/// quarter more memory than with the system heap; without it a few percent,
/// and generation keeps most of its speed-up.
///
/// It also commits a page's memory as its blocks are used rather than whole when the page is made.
/// A page of the larger size classes is up to 512 KiB and a heap that grows by a block or two into
/// each new class otherwise pays for the whole page: after a render distance cycle (#19332) the
/// committed memory no thread has touched was 622 MB in the arenas with eager commit and 133 MB
/// with this, and the process's own committed bytes at the same resident set fell by about 500 MB.
/// What it costs is a page fault per block first touched; on the game's flight benchmark at
/// render distance 128, median frame time was unchanged (15.29 against 15.44 ms with eager
/// commit), and filling the view took 123 s against 122 s on this machine.
///
/// On Linux it also turns transparent huge pages off for the process.
/// mimalloc asks for them on its arenas (`MADV_HUGEPAGE`, so `madvise` systems
/// give them too), and a 2 MiB huge page stays resident whole while one
/// 64 KiB mimalloc page in it is used: in a world at render distance 12 the
/// game held 200 MiB more that way, at the same load time and frame rate.
pub fn configure_allocator() {
    // SAFETY: sets integer options, which mimalloc reads at each purge and each new page.
    unsafe {
        libmimalloc_sys::mi_option_set(PURGE_DELAY, 0);
        libmimalloc_sys::mi_option_set(PAGE_COMMIT_ON_DEMAND, 1);
    }
    #[cfg(target_os = "linux")]
    // SAFETY: an integer option mimalloc reads at each new mapping, and a prctl
    // that only sets this process's flag; the kernel reads it on each page fault,
    // so the arenas mapped before `main` take small pages from now on too.
    unsafe {
        libmimalloc_sys::mi_option_set(ALLOW_THP, 0);
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
}

/// The bytes the allocator has committed now and at its peak (mimalloc's
/// process info), for `horizon-ctl memory`.
pub fn allocator_commit() -> (usize, usize) {
    let mut info = [0usize; 8];
    let [
        elapsed,
        user,
        system,
        rss,
        peak_rss,
        commit,
        peak_commit,
        faults,
    ] = &mut info;
    // SAFETY: writes eight integers through pointers to them.
    unsafe {
        libmimalloc_sys::mi_process_info(
            elapsed,
            user,
            system,
            rss,
            peak_rss,
            commit,
            peak_commit,
            faults,
        );
    }
    (info[5], info[6])
}

/// Bumped by [`release_everywhere`]: each pool thread compares it with the
/// value it saw last ([`release_asked`]).
/// The names of the threads that called [`release_free_memory`], for tests.
#[cfg(test)]
static RELEASED_BY: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

static RELEASE_ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How often a pool thread with nothing to do looks at [`release_asked`].
pub const RELEASE_POLL: std::time::Duration = std::time::Duration::from_secs(5);

/// Ask every pool thread to give back the memory its heap holds free, and
/// give back this thread's now. mimalloc returns a page that one thread freed
/// into another's heap only when the owning thread collects: the chunks a
/// server unloads were mostly made on the workers, encoded on the chunk
/// encoders and read on the network threads, which then sleep. Each of them
/// calls [`release_free_memory`] within [`RELEASE_POLL`].
pub fn release_everywhere() {
    RELEASE_ASKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    release_free_memory();
}

/// [`RELEASE_ASKED`] for a pool thread to start from: a release asked before
/// it started is not its own.
pub fn release_seen() -> u64 {
    RELEASE_ASKED.load(std::sync::atomic::Ordering::SeqCst)
}

/// For a pool thread between jobs: whether [`release_everywhere`] was asked
/// since `seen`, which it updates. The thread then calls
/// [`release_free_memory`].
pub fn release_asked(seen: &mut u64) -> bool {
    let now = release_seen();
    std::mem::replace(seen, now) != now
}

/// A long-lived thread that answers [`release_everywhere`], as [`release_summary`] reports it: which
/// thread, and the ask it last answered.
struct Answer {
    thread: std::thread::ThreadId,
    name: String,
    answered: u64,
}

static ANSWERS: std::sync::Mutex<Vec<Answer>> = std::sync::Mutex::new(Vec::new());

/// A thread's own view of [`ANSWERS`]: the ask it last answered, and the id it registered under,
/// kept here because `std::thread::current` may no longer be usable in a thread-local destructor.
struct AnswerWatched {
    answered: Option<u64>,
    thread: Option<std::thread::ThreadId>,
}

impl Drop for AnswerWatched {
    fn drop(&mut self) {
        if let Some(thread) = self.thread {
            ANSWERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|entry| entry.thread != thread);
        }
    }
}

thread_local! {
    /// The ask this thread last answered, for [`release_if_asked`]: `None` until its first call, as
    /// an ask nobody saw is not this thread's. When the thread exits, its destructor forgets the
    /// entry in [`ANSWERS`] so [`release_summary`] does not list exited workers as silent.
    static ASK_ANSWERED: std::cell::RefCell<AnswerWatched> =
        const { std::cell::RefCell::new(AnswerWatched { answered: None, thread: None }) };
}

fn record_answer(ask: u64) {
    let current = std::thread::current();
    let thread = current.id();
    let mut answers = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
    match answers.iter_mut().find(|entry| entry.thread == thread) {
        Some(entry) => entry.answered = ask,
        None => answers.push(Answer {
            thread,
            name: current.name().unwrap_or("unnamed").to_owned(),
            answered: ask,
        }),
    }
}

/// For a long-lived thread between jobs: give back this thread's free pages if
/// [`release_everywhere`] was asked since its last call, and say whether it was. mimalloc collects
/// only the calling thread's heap, so a thread that never calls this keeps them however long it
/// idles: call it once per loop, or on a wait's timeout, and its heap follows the settle too.
///
/// The first call registers the thread for [`release_summary`] and answers nothing: an ask made
/// before the thread looked is not its own.
pub fn release_if_asked() -> bool {
    answer_ask(release_seen())
}

/// [`release_if_asked`] for the ask `ask` (the value [`release_seen`] returned): the thread answers
/// it unless it answered it already, or it is the thread's first look.
fn answer_ask(ask: u64) -> bool {
    let asked = ASK_ANSWERED.with(|watched| {
        let mut watched = watched.borrow_mut();
        match watched.answered {
            Some(seen) if seen == ask => false,
            Some(_) => {
                watched.answered = Some(ask);
                true
            }
            None => {
                watched.answered = Some(ask);
                watched.thread = Some(std::thread::current().id());
                record_answer(ask);
                false
            }
        }
    });
    if asked {
        record_answer(ask);
        release_free_memory();
    }
    asked
}

/// What a settle can put in the log, one line: the allocator's pages, its address space and commit,
/// what it has given back, and which threads answered the last [`release_everywhere`] ask. A thread
/// that never answers is one whose heap keeps the peak's pages, which `mi_collect` cannot reach
/// from another thread.
pub fn release_summary() -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let ask = release_seen();
    // A thread answers within `RELEASE_POLL` of an ask, so at the ask itself most have not yet:
    // the count for the ask before it is what says whether the wiring reaches them.
    let (watchers, now, previous, stale) = {
        let answers = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
        let now = answers.iter().filter(|entry| entry.answered == ask).count();
        let previous = answers
            .iter()
            .filter(|entry| entry.answered + 1 >= ask)
            .count();
        let mut stale: Vec<&str> = answers
            .iter()
            .filter(|entry| entry.answered + 1 < ask)
            .map(|entry| entry.name.as_str())
            .collect();
        stale.sort_unstable();
        stale.dedup();
        (answers.len(), now, previous, stale.join(", "))
    };
    let (commit, peak) = allocator_commit();
    let resident = process_memory::resident_bytes();
    let arenas = allocator_stats::arenas();
    let allocator = match arenas {
        Some(arenas) => format!(
            "resident {:.0} MB, arenas reserved {:.0} MB of {} arenas, committed {:.0} MB, \
             purged {:.0} MB since start",
            resident.map_or(0.0, |bytes| bytes as f64 / MB),
            arenas.reserved as f64 / MB,
            arenas.count,
            arenas.committed as f64 / MB,
            arenas.purged as f64 / MB,
        ),
        None => "no allocator statistics".to_owned(),
    };
    let stale = if stale.is_empty() {
        String::new()
    } else {
        format!("; silent for two asks: {stale}")
    };
    format!(
        "Horizon: release ask {ask}, answered by {now} of {watchers} watchers now and {previous} \
         within a poll{stale}; commit {:.0} MB (peak {:.0} MB), {allocator}",
        commit as f64 / MB,
        peak as f64 / MB,
    )
}

/// Give back to the OS the memory the allocator holds free, after something
/// large was dropped: mimalloc's free pages, then the system heap's, which
/// native libraries still use: glibc keeps freed pages in the arena of the
/// thread that allocated them, and macOS in its zones until memory runs short.
pub fn release_free_memory() {
    #[cfg(test)]
    RELEASED_BY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(std::thread::current().name().unwrap_or_default().to_owned());
    // SAFETY: frees only pages no allocation uses (this thread's heap, shared arenas).
    unsafe {
        libmimalloc_sys::mi_collect(true);
    }
    release();
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn release() {
    // SAFETY: returns free heap pages of every arena to the OS; no live
    // allocation moves.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(target_vendor = "apple")]
fn release() {
    unsafe extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: a null zone means every zone and a goal of 0 as much as it can;
    // it frees only pages no allocation uses.
    unsafe {
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

#[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_vendor = "apple")))]
fn release() {}

/// The REPARSE_DATA_BUFFER of a mount point naming `name` (UTF-16, `\??\` prefixed). The length
/// fields are 16 bits: a name too long for them is an error, so the caller copies instead.
#[cfg(windows)]
fn mount_point_buffer(name: &[u16]) -> std::io::Result<Vec<u8>> {
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    let too_long = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
    let name_bytes = u16::try_from(name.len() * 2).map_err(|_| too_long())?;
    // Substitute name, its NUL, then an empty print name and its NUL.
    let print_offset = name_bytes.checked_add(2).ok_or_else(too_long)?;
    let data_len = name_bytes.checked_add(12).ok_or_else(too_long)?;
    let mut buffer = Vec::with_capacity(16 + name.len() * 2 + 4);
    buffer.extend(IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer.extend(data_len.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(name_bytes.to_le_bytes());
    buffer.extend(print_offset.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(name.iter().flat_map(|c| c.to_le_bytes()));
    buffer.extend([0; 4]);
    Ok(buffer)
}

/// A directory junction, which Windows creates without privileges (a directory symlink needs
/// developer mode): the resource pack overlay links its untouched directories with them.
#[cfg(windows)]
pub fn junction(target: &std::path::Path, at: &std::path::Path) -> std::io::Result<()> {
    // What `mklink /J` does, without its ~100 ms `cmd` process per directory: an empty
    // directory given a mount point reparse point (REPARSE_DATA_BUFFER) naming the target.
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    let target = std::path::absolute(target)?;
    let target = target.as_os_str().to_string_lossy();
    let target = target.strip_prefix(r"\\?\").unwrap_or(&target);
    let name: Vec<u16> = std::ffi::OsStr::new(&format!(r"\??\{target}"))
        .encode_wide()
        .collect();
    let buffer = mount_point_buffer(&name)?;
    std::fs::create_dir(at)?;
    let set = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(at)
        .and_then(|dir| {
            let mut returned = 0;
            // SAFETY: a live directory handle, and `buffer` outlives the call.
            let ok = unsafe {
                windows_sys::Win32::System::IO::DeviceIoControl(
                    dir.as_raw_handle(),
                    FSCTL_SET_REPARSE_POINT,
                    buffer.as_ptr().cast(),
                    buffer.len() as u32,
                    std::ptr::null_mut(),
                    0,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    if set.is_err() {
        let _ = std::fs::remove_dir(at);
    }
    set
}

/// Keep this process's standard handles out of the processes it starts. Windows hands a child
/// every inheritable handle of its parent, not only the three standard handles it is given
/// (CreateProcessW with bInheritHandles, as `std::process::Command` starts it). horizon-ctl's own
/// standard handles are inheritable when its caller gave it pipes (a script that reads its output,
/// an MCP client), so the game it launches would hold the caller's pipe open for its whole life and
/// the caller, waiting for the end of horizon-ctl's output, would wait until the game quits. A
/// child given `Stdio::inherit()` still gets them: `Command` duplicates the handles it passes.
/// Unix needs none of this: a child's 0-2 are replaced and the rest are close-on-exec.
#[cfg(windows)]
pub fn keep_stdio_from_children() {
    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle has no preconditions; SetHandleInformation only gets a handle this
        // process holds, and when it fails (no console, a pseudo-handle) the handle stays as it was.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// A thread answers an ask once, and only when it looks: the first look registers it and answers
    /// nothing, and an ask it already answered is not answered again. Asks are passed in, not read
    /// from the process-wide counter, which other tests in this binary bump. A thread that exits is
    /// forgotten by `release_summary` instead of being listed as silent.
    #[test]
    fn a_release_ask_is_answered_once_and_only_by_a_thread_that_looks() {
        let id = std::thread::current().id();
        let registered = || {
            super::ANSWERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|entry| entry.thread == id)
                .map(|entry| entry.answered)
        };
        assert!(
            !super::answer_ask(100),
            "the first look registers the thread, it does not answer an ask made before it looked"
        );
        assert_eq!(registered(), Some(100));
        assert!(
            !super::answer_ask(100),
            "no ask since the one it registered at"
        );
        assert!(
            super::answer_ask(101),
            "an ask since it last looked is answered"
        );
        assert_eq!(registered(), Some(101));
        assert!(!super::answer_ask(101), "and answered once");
        assert!(super::answer_ask(102));
        assert_eq!(registered(), Some(102));
    }

    /// A worker that exits drops out of the summary's watchers and its silence: it answered ask 0,
    /// and the asks have since moved on by several, so without the exit it would be listed silent.
    #[test]
    fn an_exited_thread_is_forgotten_by_the_release_summary() {
        std::thread::Builder::new()
            .name("test-exited-watcher".into())
            .spawn(|| {
                assert!(!super::answer_ask(0), "the first look registers at ask 0");
            })
            .unwrap()
            .join()
            .unwrap();
        // Asks only grow (other tests may add more): at least five since the exited thread's.
        super::RELEASE_ASKED.fetch_add(5, std::sync::atomic::Ordering::SeqCst);
        let summary = super::release_summary();
        assert!(summary.contains("watchers"), "{summary}");
        assert!(
            !summary.contains("test-exited-watcher"),
            "an exited thread is forgotten and not reported as silent: {summary}"
        );
    }

    /// Without `HORIZON_WORKER_THREADS`, the count is the machine's.
    #[test]
    fn worker_count_defaults_to_the_machine() {
        let _test = super::server_core::RESERVATION_TEST.lock().unwrap();
        if std::env::var_os("HORIZON_WORKER_THREADS").is_some() {
            return;
        }
        assert_eq!(super::worker_count(), machine());
    }

    /// The machine's count as std sees it from a thread with the main thread's CPUs. libtest
    /// starts each test on a new thread from its main thread: one started while another test's
    /// reservation had moved that main thread off the reserved core inherits the narrower mask,
    /// and lives too short for the keeper to see it. The main thread is given back, so its mask
    /// is the machine's again once that test ends (this test holds the same lock).
    fn machine() -> usize {
        std::thread::spawn(|| {
            #[cfg(target_os = "linux")]
            // SAFETY: a zeroed cpu_set_t is the empty set; the size passed is its own, and the
            // mask set is the main thread's, on this short-lived thread only.
            unsafe {
                let mut set: libc::cpu_set_t = std::mem::zeroed();
                let size = std::mem::size_of::<libc::cpu_set_t>();
                if libc::sched_getaffinity(libc::getpid(), size, &mut set) == 0 {
                    libc::sched_setaffinity(0, size, &set);
                }
            }
            std::thread::available_parallelism().map_or(1, |n| n.get())
        })
        .join()
        .unwrap()
    }

    /// The pool leaves a core, counting only the performance cores where the machine has them.
    #[test]
    fn default_workers_count_performance_cores() {
        use super::workers_for;
        // Apple silicon: base M4 (4 + 6), M1 (4 + 4), M4 Pro (10 + 4).
        assert_eq!(workers_for(10, || Some(4)), 3);
        assert_eq!(workers_for(8, || Some(4)), 3);
        assert_eq!(workers_for(14, || Some(10)), 9);
        // HORIZON_WORKER_THREADS below the performance cores still caps the pool.
        assert_eq!(workers_for(4, || Some(10)), 3);
        // Everywhere else (and a sysctl that answers nothing): every core but one, as before.
        assert_eq!(workers_for(12, || None), 11);
        assert_eq!(workers_for(14, || Some(0)), 13);
        // Never fewer than one worker.
        assert_eq!(workers_for(1, || None), 1);
        assert_eq!(workers_for(2, || Some(1)), 1);
    }

    /// Platforms without asymmetric core detection are unchanged: the count is the one the pool always had.
    /// Windows has detection too (hybrid CPUs report `Some`), so it goes with Apple/Linux above.
    #[test]
    fn default_workers_are_unchanged_on_uniform_systems() {
        let before = super::worker_count().saturating_sub(1).max(1);
        if cfg!(any(target_vendor = "apple", target_os = "linux", windows)) {
            assert!((1..=before).contains(&super::default_workers()));
        } else {
            assert_eq!(super::performance_cores(), None);
            assert_eq!(super::default_workers(), before);
        }
    }

    /// Only a positive number overrides the machine's count.
    #[test]
    fn worker_count_override_parses() {
        for (value, parsed) in [
            (None, None),
            (Some("4"), Some(4)),
            (Some(" 4 "), Some(4)),
            (Some("0"), None),
            (Some("-2"), None),
            (Some("lots"), None),
            (Some(""), None),
        ] {
            assert_eq!(super::parse_worker_count(value.map(String::from)), parsed);
        }
    }

    /// After it, this process's standard output is no longer handed to the processes it starts.
    #[cfg(windows)]
    #[test]
    fn standard_handles_stay_out_of_children() {
        use windows_sys::Win32::Foundation::{
            GetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};
        super::keep_stdio_from_children();
        // SAFETY: reads the flags of this process's own standard output handle.
        unsafe {
            let handle = GetStdHandle(STD_OUTPUT_HANDLE);
            let mut flags = 0;
            if !handle.is_null()
                && handle != INVALID_HANDLE_VALUE
                && GetHandleInformation(handle, &mut flags) != 0
            {
                assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
            }
        }
    }

    /// The hint holds on the platforms that take it.
    #[test]
    fn favouring_a_thread_takes_where_the_os_allows_it() {
        let took = std::thread::spawn(super::favour).join().unwrap();
        assert_eq!(took, cfg!(any(target_vendor = "apple", windows)));
        #[cfg(target_vendor = "apple")]
        std::thread::spawn(|| {
            assert!(super::favour());
            let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
            let mut relative = 0;
            // SAFETY: reads the calling thread's own QoS class into locals.
            let read = unsafe {
                libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut relative)
            };
            assert_eq!(read, 0);
            assert!(matches!(
                class,
                libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE
            ));
        })
        .join()
        .unwrap();
    }

    /// Only `1` asks for the decoders to be raised again: a run asks, a
    /// mistyped or missing value leaves them below the frame.
    #[test]
    fn decoder_priority_switch_parses() {
        for (value, on) in [
            (None, false),
            (Some("1"), true),
            (Some(" 1 "), true),
            (Some("0"), false),
            (Some("true"), false),
            (Some("2"), false),
            (Some(""), false),
        ] {
            assert_eq!(super::parse_decoder_priority(value.map(String::from)), on);
        }
    }

    /// What #18241 is about: the thread a chunk decoder runs on stays at the
    /// ordinary priority the pools' helpers have, while a thread that asks for
    /// the raise the frame asks for goes above it — the control half, since
    /// `favour_current` asks for nothing on a machine of four cores or fewer
    /// and the first half alone would then pass without proving anything. A
    /// run that starts with `HORIZON_DECODER_PRIORITY=1` has to raise the
    /// decoder again instead, which checks the switch the same way.
    #[cfg(windows)]
    #[test]
    fn a_decoder_thread_stays_below_the_frame() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
            THREAD_PRIORITY_NORMAL,
        };
        if std::thread::available_parallelism().map_or(1, |n| n.get()) <= 4 {
            return;
        }
        // A run started with `HORIZON_DECODER_PRIORITY=1` asks for the old
        // raise: the same measurement then has to show it, which is the A/B.
        // Read here, not through the switch the code under test reads.
        let asked = std::env::var("HORIZON_DECODER_PRIORITY").is_ok_and(|v| v.trim() == "1");
        let priority = |call: fn() -> bool| {
            std::thread::spawn(move || {
                call();
                // SAFETY: reads the priority of the thread it runs on; the
                // pseudo handle needs no closing.
                unsafe { GetThreadPriority(GetCurrentThread()) }
            })
            .join()
            .unwrap()
        };
        let decoder = priority(super::chunk_decoder_current);
        let frame = priority(super::favour_current);
        assert_eq!(
            decoder,
            if asked {
                THREAD_PRIORITY_ABOVE_NORMAL
            } else {
                THREAD_PRIORITY_NORMAL
            }
        );
        assert_eq!(frame, THREAD_PRIORITY_ABOVE_NORMAL);
    }

    /// A thread `favour_current` raised goes back to the ordinary priority a
    /// new thread has: a tick helper once frames stop sharing it.
    #[cfg(windows)]
    #[test]
    fn an_unfavoured_thread_is_back_at_the_ordinary_priority() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_NORMAL,
        };
        let priority = std::thread::spawn(|| {
            super::favour_current();
            assert!(super::unfavour_current());
            // SAFETY: reads the priority of the thread it runs on; the
            // pseudo handle needs no closing.
            unsafe { GetThreadPriority(GetCurrentThread()) }
        })
        .join()
        .unwrap();
        assert_eq!(priority, THREAD_PRIORITY_NORMAL);
    }

    /// #19952: on Windows a far terrain thread stays below normal priority
    /// once the near terrain is in, so the frame, the near terrain and the
    /// desktop keep going first however many far threads there are.
    #[cfg(windows)]
    #[test]
    fn a_far_terrain_thread_stays_below_normal_once_near_terrain_is_in() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        let priority = std::thread::spawn(|| {
            assert!(super::far_terrain_current());
            super::far_terrain_behind(false);
            // SAFETY: reads the priority of the thread it runs on; the
            // pseudo handle needs no closing.
            unsafe { GetThreadPriority(GetCurrentThread()) }
        })
        .join()
        .unwrap();
        assert_eq!(priority, THREAD_PRIORITY_BELOW_NORMAL);
    }

    /// A helper goes behind only once a dedicated server asks for it, and
    /// then, on Linux and Android, 10 nice levels below the process or in the idle class.
    #[test]
    fn helpers_go_behind_only_when_asked() {
        assert!(!std::thread::spawn(super::behind_server).join().unwrap());
        super::put_helpers_behind();
        #[cfg(any(target_os = "linux", target_os = "android"))]
        std::thread::spawn(|| {
            // SAFETY: reads the calling thread's own nice value.
            let before = unsafe { libc::getpriority(libc::PRIO_PROCESS as _, 0) };
            assert!(super::behind_server());
            // SAFETY: reads the calling thread's own nice value and policy.
            let (after, policy) = unsafe {
                (
                    libc::getpriority(libc::PRIO_PROCESS as _, 0),
                    libc::sched_getscheduler(0),
                )
            };
            if before + super::BEHIND <= 19 {
                assert_eq!(after, before + super::BEHIND);
            } else {
                assert_eq!(policy, libc::SCHED_IDLE);
            }
        })
        .join()
        .unwrap();
        #[cfg(any(target_vendor = "apple", windows))]
        assert!(std::thread::spawn(super::behind_server).join().unwrap());
        #[cfg(not(any(
            target_os = "linux",
            target_os = "android",
            target_vendor = "apple",
            windows
        )))]
        assert!(!std::thread::spawn(super::behind_server).join().unwrap());
    }

    /// The idle hint holds on the three platforms.
    #[test]
    fn idling_a_thread_takes() {
        let took = std::thread::spawn(super::idle_current).join().unwrap();
        assert_eq!(
            took,
            cfg!(any(target_os = "linux", target_vendor = "apple", windows))
        );
        #[cfg(target_os = "linux")]
        std::thread::spawn(|| {
            assert!(super::idle_current());
            // SAFETY: reads the calling thread's own policy.
            assert_eq!(unsafe { libc::sched_getscheduler(0) }, libc::SCHED_IDLE);
        })
        .join()
        .unwrap();
    }

    /// The option set is the purge delay: mimalloc v3's default for it is
    /// 1000 ms, and it is 0 once configured. Configured, a Linux process also
    /// takes no transparent huge pages, whatever the system's setting.
    ///
    /// The allocator's options are the process's, and libtest runs tests in
    /// parallel: this must stay the only test here that configures it, or the
    /// default read first sees another test's setting.
    #[test]
    fn configuring_the_allocator_purges_at_once() {
        // SAFETY: reads and sets one integer option.
        let get = || unsafe { libmimalloc_sys::mi_option_get(super::PURGE_DELAY) };
        if std::env::var_os("MIMALLOC_PURGE_DELAY").is_none() {
            assert_eq!(get(), 1000);
        }
        super::configure_allocator();
        assert_eq!(get(), 0);
        #[cfg(target_os = "linux")]
        {
            // SAFETY: reads this process's flag.
            assert_eq!(
                unsafe { libc::prctl(libc::PR_GET_THP_DISABLE, 0, 0, 0, 0) },
                1
            );
            // SAFETY: reads one integer option.
            assert_eq!(
                unsafe { libmimalloc_sys::mi_option_get(super::ALLOW_THP) },
                0
            );
        }
    }
}

#[cfg(all(test, windows))]
mod junction_tests {
    #[test]
    fn mount_point_buffer_layout() {
        let name: Vec<u16> = r"\??\C:\a".encode_utf16().collect();
        let bytes = u16::try_from(name.len() * 2).unwrap();
        let buffer = super::mount_point_buffer(&name).unwrap();
        assert_eq!(buffer[..4], 0xA000_0003u32.to_le_bytes());
        assert_eq!(buffer[4..6], (bytes + 12).to_le_bytes());
        assert_eq!(buffer[8..10], 0u16.to_le_bytes());
        assert_eq!(buffer[10..12], bytes.to_le_bytes());
        assert_eq!(buffer[12..14], (bytes + 2).to_le_bytes());
        assert_eq!(buffer.len(), 16 + usize::from(bytes) + 4);
        // Past the 8-byte header, the length field counts the rest of the buffer.
        assert_eq!(usize::from(bytes) + 12, buffer.len() - 8);
    }

    #[test]
    fn names_too_long_for_the_length_fields_are_errors() {
        // 32764 units is 65528 bytes: the name fits, its length field sums do not.
        let name = vec![b'a' as u16; 32_764];
        assert!(super::mount_point_buffer(&name).is_err());
        assert!(super::mount_point_buffer(&vec![0; 32_768]).is_err());
        assert!(super::mount_point_buffer(&[0; 100]).is_ok());
    }
}

#[cfg(test)]
mod low_end_platform_tests {
    #[test]
    fn sleep_high_res_zero_and_short_complete() {
        super::sleep_high_res(std::time::Duration::ZERO);
        let start = std::time::Instant::now();
        super::sleep_high_res(std::time::Duration::from_millis(2));
        // Should not stall for 15.6 ms+ on modern Windows, and must always return cleanly.
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn behind_server_does_not_panic() {
        let _ = super::behind_server();
    }

    #[cfg(windows)]
    #[test]
    fn windows_ram_and_physical_cores_are_non_zero() {
        assert!(super::physical_ram_bytes().is_some_and(|b| b > 0));
        assert!(super::physical_core_count().is_some_and(|c| c > 0));
        // `performance_cores()` returns `Some` on hybrid CPUs and `None` on homogeneous CPUs; either must not panic.
        let _ = super::performance_cores();
    }
}
