//! Compute shaders beside the renderer: whole jobs of the game (terrain, light, saves) that a GPU does
//! as the CPU would, bit for bit. They run on a Vulkan device of their own and its compute-only queues, so
//! the game's rendering keeps its queue, and any graphics API can draw meanwhile.
//!
//! [`spirv::Module`] finishes a shader for the game's data, [`Program`] says what is run over which
//! buffers, and [`Kit`] runs it. A GPU that can't do the arithmetic exactly is refused ([`Gpu::get`]); one
//! that nobody has seen do a program yet has to prove it first ([`Kit::proven`]).
#[cfg(any(target_os = "linux", windows))]
mod gpu;
#[cfg(any(target_os = "linux", windows))]
mod kit;
mod program;
mod proof;
mod sample;
pub use proof::ProgramProof;
pub use sample::{is_sampled, sampled_of};
pub mod spirv;
use std::sync::atomic::AtomicU32;
#[cfg(not(any(target_os = "linux", windows)))]
mod unsupported;

#[cfg(any(target_os = "linux", windows))]
pub use gpu::Gpu;
#[cfg(any(target_os = "linux", windows))]
pub use kit::{Frame, Kit};
pub use program::{Groups, Memory, Program, Step};
#[cfg(not(any(target_os = "linux", windows)))]
pub use unsupported::{Frame, Gpu, Kit};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Whether the game may do `stage` (`terrain`, `light` or `saves`) on the GPU: all of them, but for a
/// developer who lists some in `HORIZON_GPU_STAGES`, to see what each is worth.
pub fn does(stage: &str) -> bool {
    std::env::var("HORIZON_GPU_STAGES").map_or(true, |stages| stages.split(',').any(|s| s == stage))
}

/// Copies into (or out of) mapped memory in one go: a relaxed access a word is never vectorized, and
/// a batch's blocks are megabytes of them. `to` is as long as `from`.
pub fn store(to: &[AtomicU32], from: &[u32]) {
    assert_eq!(to.len(), from.len());
    #[cfg(target_arch = "x86_64")]
    // SAFETY: both are `from.len()` words, and an `AtomicU32` is a word that may be written through a
    // shared reference. Assembly may do what a row of relaxed stores does, so a racing access is no
    // worse here than with those. The direction flag is clear, as the ABI has it.
    unsafe {
        std::arch::asm!("rep movsd", inout("rcx") from.len() => _, inout("rsi") from.as_ptr() => _,
            inout("rdi") to.as_ptr() => _, options(nostack, preserves_flags));
    }
    #[cfg(not(target_arch = "x86_64"))]
    for (to, &from) in to.iter().zip(from) {
        to.store(from, std::sync::atomic::Ordering::Relaxed);
    }
}
