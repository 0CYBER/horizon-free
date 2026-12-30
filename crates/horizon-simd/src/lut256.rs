//! Safe, outer-dispatched 256-entry packed-nibble `u8` LUT kernel for 16-lane Perlin noise.
//!
//! On x86-64 CPUs supporting `AVX-512F + AVX-512BW + AVX-512VBMI`, evaluates all 64
//! `perm_grad_pair[(r + cell_z) & 255]` lookups per 16-lane chunk in 4 ZMM instructions
//! (`vpermi2b` × 2 + bit-7 mask select) and feeds the 8 corners directly into `vpermps` without
//! `vpinsrb`, `vpmovzxbd`, or stack store-forwarding stalls.
//!
//! Arithmetic preserves strict IEEE-754 separate multiply/add order (no FMA) so outputs remain
//! 100% bit-identical to scalar Rust and vanilla Java.

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use crate::x86::lut256 as x86_impl;

/// Pre-verified dispatch proof for AVX-512VBMI 16-lane Perlin kernels.
#[derive(Clone, Copy, Debug)]
pub struct PerlinVbmiDispatch {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    _private: (),
}

impl PerlinVbmiDispatch {
    /// Returns `Some` when the CPU and OS support `AVX-512F + AVX-512BW + AVX-512VBMI`
    /// (cached; callers gate on `S::ISA == Isa::Avx512F`).
    #[inline]
    pub fn try_new() -> Option<Self> {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            x86_impl::is_supported().then_some(Self { _private: () })
        }
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        {
            None
        }
    }

    /// Evaluates a full `(size_x, size_z, size_y)` volume (including any trailing `size_y % 16`
    /// samples via a masked ZMM pass) using `perm_grad_pair[z] = perm_grad[z] | (perm_grad[z + 1] << 4)`,
    /// keeping the 256-byte permutation table and `y_grads` resident in ZMM registers across the
    /// entire volume. Requires `size_y >= 16`.
    #[expect(
        clippy::too_many_arguments,
        reason = "Perlin kernel inputs stay flat on the hot path"
    )]
    #[inline]
    pub fn add_full_volume_16(
        self,
        perm_grad_pair: &[u8; 256],
        y_grads: &[f32; 16],
        buffer: &mut [f32],
        size_x: usize,
        size_y: usize,
        size_z: usize,
        offsets: &[f32],
        fades: &[f32],
        x_dx: &[f32],
        x_fade: &[f32],
        z_cell: &[i32],
        z_dz: &[f32],
        z_fade: &[f32],
        xy_perm: &[[u8; 4]],
        amplitude: f32,
    ) {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            x86_impl::add_full_volume_16(
                perm_grad_pair,
                y_grads,
                buffer,
                size_x,
                size_y,
                size_z,
                offsets,
                fades,
                x_dx,
                x_fade,
                z_cell,
                z_dz,
                z_fade,
                xy_perm,
                amplitude,
            );
        }
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        {
            let _ = (
                perm_grad_pair,
                y_grads,
                buffer,
                size_x,
                size_y,
                size_z,
                offsets,
                fades,
                x_dx,
                x_fade,
                z_cell,
                z_dz,
                z_fade,
                xy_perm,
                amplitude,
            );
        }
    }

    /// Evaluates one `x` slice's masked columns (`z in 0..size_z`) inside a single
    /// AVX-512VBMI thunk using masked ZMM stores so every unset bit in `needed` stays
    /// bit-for-bit untouched. Requires `16 <= size_y <= 64`.
    #[expect(
        clippy::too_many_arguments,
        reason = "Perlin kernel inputs stay flat on the hot path"
    )]
    #[inline]
    pub fn add_masked_x_slice_16(
        self,
        perm_grad_pair: &[u8; 256],
        y_grads: &[f32; 16],
        buffer: &mut [f32],
        size_y: usize,
        size_z: usize,
        offsets: &[f32],
        fades: &[f32],
        dx: f32,
        fade_x: f32,
        z_cell: &[i32],
        z_dz: &[f32],
        z_fade: &[f32],
        xy_perm: &[[u8; 4]],
        needed_x: &[u64],
        valid_mask: u64,
        amplitude: f32,
    ) {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            x86_impl::add_masked_x_slice_16(
                perm_grad_pair,
                y_grads,
                buffer,
                size_y,
                size_z,
                offsets,
                fades,
                dx,
                fade_x,
                z_cell,
                z_dz,
                z_fade,
                xy_perm,
                needed_x,
                valid_mask,
                amplitude,
            );
        }
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        {
            let _ = (
                perm_grad_pair,
                y_grads,
                buffer,
                size_y,
                size_z,
                offsets,
                fades,
                dx,
                fade_x,
                z_cell,
                z_dz,
                z_fade,
                xy_perm,
                needed_x,
                valid_mask,
                amplitude,
            );
        }
    }

    /// Evaluates a full 2D `surface` plane (`size_y == 1`) with `xy_rows` stored contiguously
    /// along X, using AVX-512VBMI 16-lane lookups across X rows.
    ///
    /// Processes `x = 0, 16, ...` up to `(size_x / 16) * 16` per Z row and returns the aligned
    /// prefix length processed.
    #[expect(
        clippy::too_many_arguments,
        reason = "Perlin kernel inputs stay flat on the hot path"
    )]
    #[inline]
    pub fn add_surface_2d_16(
        self,
        perm_grad_pair: &[u8; 256],
        y_grads: &[f32; 16],
        buffer: &mut [f32],
        size_x: usize,
        size_z: usize,
        dy: f32,
        dy1: f32,
        fade_y: f32,
        x_dx: &[f32],
        x_fade: &[f32],
        xy_rows: &[[u8; 4]],
        z_cell: &[i32],
        z_dz: &[f32],
        z_fade: &[f32],
        amplitude: f32,
    ) -> usize {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            x86_impl::add_surface_2d_16(
                perm_grad_pair,
                y_grads,
                buffer,
                size_x,
                size_z,
                dy,
                dy1,
                fade_y,
                x_dx,
                x_fade,
                xy_rows,
                z_cell,
                z_dz,
                z_fade,
                amplitude,
            )
        }
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        {
            let _ = (
                perm_grad_pair,
                y_grads,
                buffer,
                size_x,
                size_z,
                dy,
                dy1,
                fade_y,
                x_dx,
                x_fade,
                xy_rows,
                z_cell,
                z_dz,
                z_fade,
                amplitude,
            );
            0
        }
    }
}
