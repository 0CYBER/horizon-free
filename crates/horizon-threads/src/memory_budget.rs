//! How much of the machine's memory is left, and what the game should keep and generate because of it.
//!
//! The far terrain, the worldgen caches and the generators behind them are each bounded, but by
//! constants picked for a desktop: their sum, plus the registries, can be more than a phone-class
//! machine has. A player who teleports over never-generated terrain makes every one of them fill at
//! once and outpace what the machine can hold. This module reads how much memory is left and turns it
//! into a [`Pressure`] they all follow: retention caches shrink ([`scaled`]), speculative generation
//! (far terrain, far decoration) waits while [`Pressure::Critical`], and the allocator is asked to hand
//! the freed pages back. When the pressure passes, generation resumes and fills in what it left out.
//!
//! What is read, on Linux and Android, and the tightest of it counts:
//!
//! - the machine: `MemTotal` and `MemAvailable` of `/proc/meminfo` (what the kernel could give a new
//!   program without swapping);
//! - the control group the process runs in, when it has a memory limit (`memory.max`): the limit, less
//!   the anonymous and shared memory and swap of the group;
//! - `HORIZON_MEMORY_BUDGET_MB`, when set: that many MiB for this process's own anonymous memory and
//!   swap (`/proc/self/status`), for a machine whose real limit is not visible to it, and for tests.
//!
//! On Windows, the machine is `GlobalMemoryStatusEx`'s physical memory and what is available of it, and
//! the budget counts this process's private commit, which includes what Windows moved out of RAM and
//! pages not touched yet. Other systems are not read: the pressure there is always
//! [`Pressure::Normal`].
//!
//! The reading is cached for [`REFRESH`], so [`pressure`] is an atomic load on the caller's thread and
//! one thread in a second reads three small files (on Windows, makes two system calls).
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How much memory the game may take of what is left. Ordered: a higher value is tighter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    /// Plenty left: every cache keeps its full size.
    Normal,
    /// Less than [`TIGHT_BELOW`] of the memory left: caches keep [`Pressure::scale`] of their size.
    Tight,
    /// Less than [`CRITICAL_BELOW`] left: caches shrink to a fifth and speculative generation waits.
    Critical,
}

/// The share of memory left under which the pressure is [`Pressure::Tight`].
pub const TIGHT_BELOW: f64 = 0.15;
/// The share of memory left under which the pressure is [`Pressure::Critical`].
pub const CRITICAL_BELOW: f64 = 0.07;
/// How far above its limit the share must climb before the pressure eases a level, so a cache that
/// shrinks and frees memory does not push the pressure back up and down every second.
pub const EASE_BY: f64 = 0.03;
/// How often the memory is read again.
pub const REFRESH: Duration = Duration::from_secs(1);
/// How often the allocator is asked to hand freed pages back while the pressure lasts.
const RELEASE_EVERY: Duration = Duration::from_secs(5);

impl Pressure {
    /// The share of its full size a retention cache keeps.
    pub fn scale(self) -> f64 {
        match self {
            Self::Normal => 1.0,
            Self::Tight => 0.5,
            Self::Critical => 0.2,
        }
    }
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Normal,
            1 => Self::Tight,
            _ => Self::Critical,
        }
    }
}

/// Memory, in bytes: all there is to use and how much of it is left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub total: u64,
    pub available: u64,
}

impl Reading {
    /// The share of the memory that is left.
    pub fn free(self) -> f64 {
        if self.total == 0 {
            1.0
        } else {
            self.available as f64 / self.total as f64
        }
    }
}

/// The pressure of `reading`, from the `previous` one: a level is entered at its limit and left
/// [`EASE_BY`] above it.
pub fn classify(reading: Reading, previous: Pressure) -> Pressure {
    let free = reading.free();
    let critical = match previous {
        Pressure::Critical => CRITICAL_BELOW + EASE_BY,
        _ => CRITICAL_BELOW,
    };
    let tight = match previous {
        Pressure::Normal => TIGHT_BELOW,
        _ => TIGHT_BELOW + EASE_BY,
    };
    if free < critical {
        Pressure::Critical
    } else if free < tight {
        Pressure::Tight
    } else {
        Pressure::Normal
    }
}

/// The tighter of two readings: the one with less of its memory left.
pub fn tightest(readings: impl IntoIterator<Item = Reading>) -> Option<Reading> {
    readings
        .into_iter()
        .min_by(|a, b| a.free().total_cmp(&b.free()))
}

/// RAM in bytes for sizing a cache at creation. Even an empty control group can
/// limit what the game can hold. [`pressure`] separately follows the smallest
/// fraction free as the cache fills.
pub fn cache_ram_bytes(installed: Option<u64>) -> Option<u64> {
    #[cfg(any(target_os = "linux", target_os = "android", windows))]
    let budget = budget_mb();
    #[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
    let budget = None;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let groups = cgroups();
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let groups = [];
    cache_capacity(installed, budget, &groups)
}

fn cache_capacity(
    installed: Option<u64>,
    budget_mb: Option<u64>,
    groups: &[Reading],
) -> Option<u64> {
    installed
        .into_iter()
        .chain(budget_mb.and_then(|mb| mb.checked_mul(1 << 20)))
        .chain(groups.iter().map(|group| group.total))
        .min()
}

/// `n` scaled by the current pressure, at least `min` (and at most `n`): the size of a cache that
/// follows the pressure.
pub fn scaled(n: usize, min: usize) -> usize {
    scaled_by(n, min, pressure())
}

/// [`scaled`] for a given pressure.
pub fn scaled_by(n: usize, min: usize, pressure: Pressure) -> usize {
    ((n as f64 * pressure.scale()) as usize).max(min.min(n))
}

static STATE: AtomicU8 = AtomicU8::new(0);
/// Milliseconds after [`epoch`] of the last reading, plus one (0: never read).
static READ_AT: AtomicU64 = AtomicU64::new(0);
static RELEASED_AT: AtomicU64 = AtomicU64::new(0);
static AVAILABLE_MB: AtomicU64 = AtomicU64::new(u64::MAX);
static TOTAL_MB: AtomicU64 = AtomicU64::new(0);
static READINGS: AtomicU64 = AtomicU64::new(0);

fn epoch() -> Instant {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

fn now_ms() -> u64 {
    epoch().elapsed().as_millis() as u64 + 1
}

/// The pressure now. Reads the memory again when [`REFRESH`] has passed since it was last read; one
/// thread does, the others take the last answer.
pub fn pressure() -> Pressure {
    let now = now_ms();
    let last = READ_AT.load(Ordering::Relaxed);
    if (last == 0 || now.saturating_sub(last) >= REFRESH.as_millis() as u64)
        && READ_AT
            .compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    {
        refresh(now);
    }
    Pressure::from_u8(STATE.load(Ordering::Relaxed))
}

fn refresh(now: u64) {
    let Some(reading) = read() else {
        STATE.store(0, Ordering::Relaxed);
        return;
    };
    READINGS.fetch_add(1, Ordering::Relaxed);
    AVAILABLE_MB.store(reading.available >> 20, Ordering::Relaxed);
    TOTAL_MB.store(reading.total >> 20, Ordering::Relaxed);
    let before = Pressure::from_u8(STATE.load(Ordering::Relaxed));
    let after = classify(reading, before);
    STATE.store(after as u8, Ordering::Relaxed);
    if after != Pressure::Normal {
        let last = RELEASED_AT.load(Ordering::Relaxed);
        if (after > before || now.saturating_sub(last) >= RELEASE_EVERY.as_millis() as u64)
            && RELEASED_AT
                .compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            // The caches that follow the pressure shrink on their own threads over the next
            // frames; this asks every pool thread to give back what they free, now and again.
            crate::release_everywhere();
        }
    }
}

/// What [`pressure`] last read, for `horizon-ctl memory`.
#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub pressure: Pressure,
    /// MiB left of what the tightest limit allows; `None` before the first reading.
    pub available_mb: Option<u64>,
    pub total_mb: u64,
    /// How many times the memory has been read.
    pub readings: u64,
}

pub fn status() -> Status {
    let pressure = pressure();
    let available = AVAILABLE_MB.load(Ordering::Relaxed);
    Status {
        pressure,
        available_mb: (available != u64::MAX).then_some(available),
        total_mb: TOTAL_MB.load(Ordering::Relaxed),
        readings: READINGS.load(Ordering::Relaxed),
    }
}

/// The memory left now, the tightest of the machine, the control group and the budget variable.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn read() -> Option<Reading> {
    let mut readings = Vec::new();
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        readings.extend(meminfo(&text));
    }
    if let (Some(budget), Ok(status)) = (budget_mb(), std::fs::read_to_string("/proc/self/status"))
    {
        let used = own_footprint(&status);
        readings.push(Reading {
            total: budget << 20,
            available: (budget << 20).saturating_sub(used),
        });
    }
    readings.extend(cgroups());
    tightest(readings)
}

/// The memory left now, the tighter of the machine and the budget variable.
#[cfg(windows)]
fn read() -> Option<Reading> {
    let machine =
        crate::process_memory::machine().map(|[total, available]| Reading { total, available });
    let budget = budget_mb().and_then(|budget| {
        Some(Reading {
            total: budget << 20,
            available: (budget << 20).saturating_sub(crate::process_memory::committed()?),
        })
    });
    tightest(machine.into_iter().chain(budget))
}

#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
fn read() -> Option<Reading> {
    None
}

/// `HORIZON_MEMORY_BUDGET_MB`: the MiB this process may hold, anonymous memory and swap (on Windows,
/// its private commit).
#[cfg(any(target_os = "linux", target_os = "android", windows))]
fn budget_mb() -> Option<u64> {
    static BUDGET: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("HORIZON_MEMORY_BUDGET_MB")
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&mb| mb > 0)
    })
}

/// `MemTotal` and `MemAvailable` of a `/proc/meminfo`, in bytes.
pub fn meminfo(text: &str) -> Option<Reading> {
    let kib = |key: &str| -> Option<u64> {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
    };
    Some(Reading {
        total: kib("MemTotal")? << 10,
        available: kib("MemAvailable")? << 10,
    })
}

/// The anonymous and shared memory and the swap of a `/proc/self/status`, in bytes: what the process
/// holds that the kernel cannot drop (file-backed pages it can, so they are not counted).
pub fn own_footprint(status: &str) -> u64 {
    let kib = |key: &str| -> u64 {
        status
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
    };
    (kib("RssAnon") + kib("RssShmem") + kib("VmSwap")) << 10
}

/// The memory limit and remaining memory of each bounded group from this process to the root.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn cgroups() -> Vec<Reading> {
    let own = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let Some(path) = own.lines().find_map(|l| l.strip_prefix("0::")) else {
        return Vec::new();
    };
    let mut dir = std::path::PathBuf::from("/sys/fs/cgroup");
    dir.push(path.trim().trim_start_matches('/'));
    let mut found = Vec::new();
    loop {
        if let Some(limit) = std::fs::read_to_string(dir.join("memory.max"))
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
        {
            let stat = std::fs::read_to_string(dir.join("memory.stat")).unwrap_or_default();
            let swap = std::fs::read_to_string(dir.join("memory.swap.current"))
                .ok()
                .and_then(|t| t.trim().parse::<u64>().ok())
                .unwrap_or(0);
            found.push(Reading {
                total: limit,
                available: limit.saturating_sub(cgroup_used(&stat) + swap),
            });
        }
        // The mount root counts too: in a cgroup namespace it is the container's own group.
        if dir == std::path::Path::new("/sys/fs/cgroup") || !dir.pop() {
            break;
        }
    }
    found
}

/// The anonymous and shared memory of a cgroup's `memory.stat`, in bytes.
pub fn cgroup_used(stat: &str) -> u64 {
    let bytes = |key: &str| -> u64 {
        stat.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(' '))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    bytes("anon") + bytes("shmem")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(free_percent: u64) -> Reading {
        Reading {
            total: 1000,
            available: free_percent * 10,
        }
    }

    #[test]
    fn the_pressure_follows_the_share_of_memory_left() {
        assert_eq!(classify(reading(50), Pressure::Normal), Pressure::Normal);
        assert_eq!(classify(reading(14), Pressure::Normal), Pressure::Tight);
        assert_eq!(classify(reading(6), Pressure::Normal), Pressure::Critical);
        assert_eq!(classify(reading(0), Pressure::Normal), Pressure::Critical);
    }

    #[test]
    fn a_level_eases_only_past_its_limit_by_a_margin() {
        // Tight is left above 18 %, not at 15 %: freed memory does not flap the level.
        assert_eq!(classify(reading(16), Pressure::Tight), Pressure::Tight);
        assert_eq!(classify(reading(19), Pressure::Tight), Pressure::Normal);
        // Critical is left above 10 %, into Tight until 18 %.
        assert_eq!(classify(reading(8), Pressure::Critical), Pressure::Critical);
        assert_eq!(classify(reading(11), Pressure::Critical), Pressure::Tight);
        assert_eq!(classify(reading(40), Pressure::Critical), Pressure::Normal);
    }

    #[test]
    fn a_reading_with_no_memory_is_not_pressure() {
        let none = Reading {
            total: 0,
            available: 0,
        };
        assert_eq!(classify(none, Pressure::Normal), Pressure::Normal);
    }

    #[test]
    fn caches_shrink_with_the_pressure_and_keep_a_floor() {
        assert_eq!(scaled_by(1024, 64, Pressure::Normal), 1024);
        assert_eq!(scaled_by(1024, 64, Pressure::Tight), 512);
        assert_eq!(scaled_by(1024, 64, Pressure::Critical), 204);
        // The floor holds, and never exceeds the full size.
        assert_eq!(scaled_by(100, 64, Pressure::Critical), 64);
        assert_eq!(scaled_by(10, 64, Pressure::Critical), 10);
    }

    #[test]
    fn the_tightest_reading_decides() {
        let machine = reading(60);
        let group = reading(5);
        assert_eq!(tightest([machine, group]), Some(group));
        assert_eq!(tightest([]), None);
    }

    #[test]
    fn cache_size_follows_the_smallest_limit_even_when_a_parent_has_less_headroom() {
        let child = Reading {
            total: 4 << 30,
            available: 3 << 30,
        };
        let parent = Reading {
            total: 16 << 30,
            available: 1 << 30,
        };
        let groups = [child, parent];
        let machine = Some(64 << 30);
        assert_eq!(tightest(groups), Some(parent));
        assert_eq!(cache_capacity(machine, None, &groups), Some(4 << 30));
        assert_eq!(cache_capacity(machine, Some(2048), &groups), Some(2 << 30));
        assert_eq!(
            cache_capacity(Some(1 << 30), Some(2048), &groups),
            Some(1 << 30)
        );
        assert_eq!(cache_capacity(None, None, &[]), None);
    }

    #[test]
    fn meminfo_gives_total_and_available() {
        let text = "MemTotal:       11897256 kB\nMemFree:         210020 kB\nMemAvailable:    2379468 kB\nBuffers: 5 kB\n";
        let r = meminfo(text).unwrap();
        assert_eq!(r.total, 11897256 << 10);
        assert_eq!(r.available, 2379468 << 10);
        assert!(meminfo("MemTotal: 5 kB\n").is_none());
    }

    #[test]
    fn the_footprint_counts_what_the_kernel_cannot_drop() {
        let status = "Name:\thorizon\nVmRSS:\t 900000 kB\nRssAnon:\t 600000 kB\nRssFile:\t 280000 kB\nRssShmem:\t 20000 kB\nVmSwap:\t 100000 kB\n";
        assert_eq!(own_footprint(status), (600000 + 20000 + 100000) << 10);
        assert_eq!(own_footprint("Name:\tx\n"), 0);
    }

    #[test]
    fn a_cgroup_group_counts_anonymous_and_shared_memory() {
        let stat = "anon 1000\nfile 5000\nkernel 7\nshmem 24\nfile_mapped 3\n";
        assert_eq!(cgroup_used(stat), 1024);
    }

    #[test]
    fn the_budget_variable_and_the_machine_are_read_without_failing() {
        // On a build machine the reading exists on Linux and Windows.
        let _ = pressure();
        let status = status();
        if cfg!(any(target_os = "linux", target_os = "android", windows)) {
            assert!(status.readings >= 1);
            assert!(status.total_mb > 0);
            assert!(status.available_mb.is_some_and(|mb| mb <= status.total_mb));
        }
    }
}
