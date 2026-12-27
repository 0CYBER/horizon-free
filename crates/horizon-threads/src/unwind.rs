//! The frame-pointer stack walker the sampler and the allocation profiler share.

/// Frames kept per stack: the interrupted pc, then return addresses innermost first.
pub const MAX_FRAMES: usize = 64;

/// The interrupted registers; `lr` is the link register on aarch64 and 0 elsewhere.
#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Regs {
    pub(crate) pc: usize,
    pub(crate) fp: usize,
    pub(crate) sp: usize,
    pub(crate) lr: usize,
}

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
impl Regs {
    /// # Safety
    /// `context` must be the live third argument of a SA_SIGINFO handler.
    pub(crate) unsafe fn interrupted(context: *mut libc::c_void) -> Self {
        // SAFETY: the OS supplies this context for the duration of the handler.
        let uc = unsafe { &*context.cast::<libc::ucontext_t>() };
        #[cfg(target_vendor = "apple")]
        // SAFETY: Darwin's signal context refers to the saved machine state.
        let m = unsafe { &(*uc.uc_mcontext).__ss };
        #[cfg(all(target_vendor = "apple", target_arch = "x86_64"))]
        {
            Self {
                pc: m.__rip as usize,
                fp: m.__rbp as usize,
                sp: m.__rsp as usize,
                lr: 0,
            }
        }
        #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
        {
            Self {
                pc: m.__pc as usize,
                fp: m.__fp as usize,
                sp: m.__sp as usize,
                lr: m.__lr as usize,
            }
        }
        #[cfg(all(not(target_vendor = "apple"), target_arch = "x86_64"))]
        {
            let g = &uc.uc_mcontext.gregs;
            Self {
                pc: g[libc::REG_RIP as usize] as usize,
                fp: g[libc::REG_RBP as usize] as usize,
                sp: g[libc::REG_RSP as usize] as usize,
                lr: 0,
            }
        }
        #[cfg(all(not(target_vendor = "apple"), target_arch = "aarch64"))]
        {
            let m = &uc.uc_mcontext;
            Self {
                pc: m.pc as usize,
                fp: m.regs[29] as usize,
                sp: m.sp as usize,
                lr: m.regs[30] as usize,
            }
        }
    }
}

/// The address range of one thread's stack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StackBounds {
    pub lo: usize,
    pub hi: usize,
}

impl StackBounds {
    /// The calling thread's stack. Allocates (glibc), so never from a signal handler: call it once per thread.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn current() -> Option<Self> {
        // SAFETY: attr is initialised by pthread_getattr_np before use and destroyed after; the outputs are plain integers.
        unsafe {
            let mut attr: libc::pthread_attr_t = std::mem::zeroed();
            if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
                return None;
            }
            let mut base = std::ptr::null_mut();
            let mut size = 0;
            let ok = libc::pthread_attr_getstack(&attr, &mut base, &mut size) == 0;
            libc::pthread_attr_destroy(&mut attr);
            (ok && size > 0).then(|| Self {
                lo: base as usize,
                hi: base as usize + size,
            })
        }
    }

    #[cfg(target_vendor = "apple")]
    pub fn current() -> Option<Self> {
        // SAFETY: both queries are for this live pthread; Darwin reports the high end.
        let (hi, size) = unsafe {
            let thread = libc::pthread_self();
            (
                libc::pthread_get_stackaddr_np(thread) as usize,
                libc::pthread_get_stacksize_np(thread),
            )
        };
        Some(Self {
            lo: hi.checked_sub(size)?,
            hi,
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    pub fn current() -> Option<Self> {
        None
    }
}

/// Writes the interrupted PC followed by return addresses, innermost first.
///
/// # Safety
///
/// Use the downward-growing x86-64 or AArch64 frame-pointer ABI: each record
/// is 16-byte aligned, with the previous FP and return PC in consecutive
/// 64-bit words. `pc`, `fp`, `sp` and the half-open stack `bounds` must
/// describe the same live snapshot. Until this call returns every record
/// followed must remain mapped, initialized and readable, with no writes,
/// exclusive borrows or overlap with `out`. For an interrupted thread this
/// means walking before it resumes, not saving its registers for later.
/// An aligned in-range integer alone does not establish a valid record;
/// omitted frame pointers or a repurposed FP register can break the chain.
/// A synthetic chain must likewise have live backing storage for every read.
pub unsafe fn walk(
    pc: usize,
    fp: usize,
    sp: usize,
    bounds: StackBounds,
    out: &mut [usize],
) -> usize {
    walk_records(pc, fp, sp, bounds, out, |fp| {
        // SAFETY: the caller guarantees readable, stable frame records. The
        // walker checks alignment, increasing links and room for both words.
        Some(unsafe { (*(fp as *const usize), *((fp + 8) as *const usize)) })
    })
}

pub(crate) fn walk_records(
    pc: usize,
    fp: usize,
    sp: usize,
    bounds: StackBounds,
    out: &mut [usize],
    mut read: impl FnMut(usize) -> Option<(usize, usize)>,
) -> usize {
    let Some(first) = out.first_mut() else {
        return 0;
    };
    *first = pc;
    let mut n = 1;
    if sp < bounds.lo || sp >= bounds.hi {
        return n;
    }
    let (mut fp, mut floor) = (fp, sp);
    while n < out.len()
        && fp.is_multiple_of(16)
        && fp >= floor
        && bounds.hi.saturating_sub(fp) >= 16
    {
        let Some((next, ret)) = read(fp) else {
            break;
        };
        if ret == 0 {
            break;
        }
        out[n] = ret;
        n += 1;
        floor = fp + 1;
        fp = next;
    }
    n
}

/// Probe a known readable record before arming explicit frame-pointer sampling.
/// A sandbox can deny process_vm_readv even for our own stack. In that case
/// use stack copies rather than counting a stream of PC-only samples.
#[cfg(target_os = "linux")]
pub(crate) fn native_reader_available() -> bool {
    #[repr(align(16))]
    struct Record([usize; 2]);
    let record = Record([0, 1]);
    let fp = record.0.as_ptr() as usize;
    let bounds = StackBounds {
        lo: fp,
        hi: fp + 16,
    };
    let regs = Regs {
        fp,
        sp: fp,
        ..Regs::default()
    };
    walk_native(regs, bounds, &mut [0; 2]) == 2
}

/// Native samples can land in code which repurposes FP, even in a build that
/// keeps frame pointers. Don't pass those integers to `walk`: let the kernel
/// read candidate records, stopping at an inaccessible word. Cache adjacent
/// records in a small fixed window to amortize the syscall on deep stacks.
#[cfg(target_os = "linux")]
pub(crate) fn walk_native(regs: Regs, bounds: StackBounds, out: &mut [usize]) -> usize {
    let mut words = [0usize; 64];
    let (mut base, mut len) = (0, 0);
    // SAFETY: getpid is async-signal-safe and takes no arguments.
    let pid = unsafe { libc::getpid() };
    walk_records(regs.pc, regs.fp, regs.sp, bounds, out, |fp| {
        if fp - base + 16 > len {
            let bytes = (bounds.hi - fp).min(std::mem::size_of_val(&words));
            let local = libc::iovec {
                iov_base: words.as_mut_ptr().cast(),
                iov_len: bytes,
            };
            let remote = libc::iovec {
                iov_base: fp as *mut libc::c_void,
                iov_len: bytes,
            };
            // SAFETY: the Linux syscall copies at most `bytes` into our live
            // array, checking the source in the kernel. No Rust load through
            // FP. The sampler's signal handler saves and restores errno.
            let copied = unsafe {
                libc::syscall(
                    libc::SYS_process_vm_readv,
                    pid,
                    &raw const local,
                    1usize,
                    &raw const remote,
                    1usize,
                    0usize,
                )
            };
            if copied < 16 {
                return None;
            }
            base = fp;
            len = copied as usize;
        }
        let at = (fp - base) / 8;
        Some((words[at], words[at + 1]))
    })
}

/// The calling thread's frame pointer register.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub fn frame_pointer() -> usize {
    let fp;
    // SAFETY: reads a register; no memory or flags touched.
    unsafe {
        std::arch::asm!("mov {}, rbp", out(reg) fp, options(nomem, nostack, preserves_flags))
    };
    fp
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn frame_pointer() -> usize {
    let fp;
    // SAFETY: reads a register; no memory or flags touched.
    unsafe {
        std::arch::asm!("mov {}, x29", out(reg) fp, options(nomem, nostack, preserves_flags))
    };
    fp
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
#[inline(always)]
pub fn frame_pointer() -> usize {
    0
}

/// The calling thread's own stack into `out`, innermost first; 0 when its bounds are unknown.
#[cfg(target_os = "linux")]
#[inline(never)]
pub fn capture_current(out: &mut [usize]) -> usize {
    let Some(bounds) = StackBounds::current() else {
        return 0;
    };
    let here = 0u8;
    walk_native(
        Regs {
            pc: capture_current as *const () as usize,
            fp: frame_pointer(),
            sp: &here as *const u8 as usize,
            lr: 0,
        },
        bounds,
        out,
    )
}

#[cfg(not(target_os = "linux"))]
pub fn capture_current(_: &mut [usize]) -> usize {
    0
}

/// Whether code built here keeps frame pointers (false under `-C force-frame-pointers=no` with optimisation).
pub fn frame_pointers_present() -> bool {
    #[inline(never)]
    fn inner(out: &mut [usize]) -> usize {
        std::hint::black_box(capture_current(out))
    }
    #[inline(never)]
    fn outer(out: &mut [usize]) -> usize {
        std::hint::black_box(inner(out))
    }
    let mut frames = [0usize; 8];
    let n = outer(&mut frames);
    let outer_at = outer as *const () as usize;
    frames[..n]
        .iter()
        .any(|&a| a > outer_at && a < outer_at + 256)
        && n >= 4
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;

    #[repr(C, align(16))]
    struct Fake([usize; 16]);

    fn fill(s: &mut Fake) -> StackBounds {
        let base = s.0.as_mut_ptr() as usize;
        (s.0[0], s.0[1], s.0[4], s.0[5], s.0[8], s.0[9]) =
            (base + 32, 0xaaa, base + 64, 0xbbb, 0, 0xccc);
        StackBounds {
            lo: base,
            hi: base + 128,
        }
    }

    fn walked(s: &Fake, b: StackBounds, sp: usize, out: usize) -> Vec<usize> {
        let mut frames = vec![0; out];
        // SAFETY: the fake stack is a live array that bounds describes.
        let n = unsafe { walk(1, s.0.as_ptr() as usize, sp, b, &mut frames) };
        frames.truncate(n);
        frames
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_walk_stops_at_an_unreadable_candidate_record() {
        let regs = Regs {
            pc: 0xabc,
            fp: 0,
            sp: 0,
            lr: 0,
        };
        let mut frames = [0; 8];
        let n = walk_native(regs, StackBounds { lo: 0, hi: 16 }, &mut frames);
        assert_eq!(&frames[..n], &[0xabc]);
    }

    #[test]
    fn walk_follows_the_chain_and_stops_at_every_bad_link() {
        let mut s = Fake([0; 16]);
        let b = fill(&mut s);
        let base = b.lo;
        assert_eq!(walked(&s, b, base, 0), []);
        assert_eq!(
            walked(
                &s,
                StackBounds {
                    lo: base,
                    hi: base + 16
                },
                base,
                8
            ),
            [1, 0xaaa]
        );
        s.0[0] = base;
        assert_eq!(walked(&s, b, base, 8), [1, 0xaaa], "a self-link");
        s.0[0] = base + 32;
        assert_eq!(walked(&s, b, base, 8), [1, 0xaaa, 0xbbb, 0xccc]);
        assert_eq!(walked(&s, b, base, 3), [1, 0xaaa, 0xbbb]);
        assert_eq!(walked(&s, b, base - 16, 8), [1], "sp outside the stack");
        s.0[4] = base;
        assert_eq!(
            walked(&s, b, base, 8),
            [1, 0xaaa, 0xbbb],
            "a link back down"
        );
        s.0[0] = base + 8;
        assert_eq!(walked(&s, b, base, 8), [1, 0xaaa], "an unaligned link");
        s.0[0] = base + 4096;
        assert_eq!(walked(&s, b, base, 8), [1, 0xaaa], "a link past the stack");
    }
}
