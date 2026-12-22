use crate::{Isa, Simd, private};

/// Always-available scalar reference token (1×`f32`).
#[derive(Clone, Copy, Debug, Default)]
pub struct ScalarToken;

impl private::Sealed for ScalarToken {}

impl Simd for ScalarToken {
    const ISA: Isa = Isa::Scalar;
    const F32_LANES: usize = 1;
    const HAS_FAST_LUT16: bool = false;

    type F32 = f32;
    type U32 = u32;
    type Mask32 = bool;
    type Lut16F32 = [f32; 16];

    #[inline(always)]
    fn splat_f32(self, value: f32) -> f32 {
        value
    }
    #[inline(always)]
    fn splat_u32(self, value: u32) -> u32 {
        value
    }
    #[inline(always)]
    fn add_u32(self, a: u32, b: u32) -> u32 {
        a.wrapping_add(b)
    }
    #[inline(always)]
    fn add_mask_u32(self, acc: u32, mask: bool) -> u32 {
        acc.wrapping_add(u32::from(mask))
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> f32 {
        slice[0]
    }
    #[inline(always)]
    fn load_repeat4_f32(self, slice: &[f32]) -> f32 {
        slice[0]
    }
    #[inline(always)]
    fn load_repeat8_f32(self, slice: &[f32]) -> f32 {
        slice[0]
    }
    #[inline(always)]
    fn store_f32(self, slice: &mut [f32], value: f32) {
        slice[0] = value;
    }
    #[inline(always)]
    fn add_f32(self, a: f32, b: f32) -> f32 {
        a + b
    }
    #[inline(always)]
    fn sub_f32(self, a: f32, b: f32) -> f32 {
        a - b
    }
    #[inline(always)]
    fn mul_f32(self, a: f32, b: f32) -> f32 {
        a * b
    }
    #[inline(always)]
    fn div_f32(self, a: f32, b: f32) -> f32 {
        a / b
    }
    #[inline(always)]
    fn abs_f32(self, a: f32) -> f32 {
        a.abs()
    }
    #[inline(always)]
    fn neg_f32(self, a: f32) -> f32 {
        -a
    }
    #[inline(always)]
    fn cmp_lt_f32(self, a: f32, b: f32) -> bool {
        a < b
    }
    #[inline(always)]
    fn cmp_le_f32(self, a: f32, b: f32) -> bool {
        a <= b
    }
    #[inline(always)]
    fn cmp_gt_f32(self, a: f32, b: f32) -> bool {
        a > b
    }
    #[inline(always)]
    fn cmp_ge_f32(self, a: f32, b: f32) -> bool {
        a >= b
    }
    #[inline(always)]
    fn cmp_eq_f32(self, a: f32, b: f32) -> bool {
        a == b
    }
    #[inline(always)]
    fn mask_and(self, a: bool, b: bool) -> bool {
        a & b
    }
    #[inline(always)]
    fn mask_or(self, a: bool, b: bool) -> bool {
        a | b
    }
    #[inline(always)]
    fn mask_not(self, a: bool) -> bool {
        !a
    }
    #[inline(always)]
    fn mask_bitmask(self, m: bool) -> u32 {
        u32::from(m)
    }
    #[inline(always)]
    fn mask_any(self, m: bool) -> bool {
        m
    }
    #[inline(always)]
    fn mask_all(self, m: bool) -> bool {
        m
    }
    #[inline(always)]
    fn select_f32(self, mask: bool, when_true: f32, when_false: f32) -> f32 {
        if mask { when_true } else { when_false }
    }
    #[inline(always)]
    fn prepare_lut16_f32(self, table: &[f32; 16]) -> [f32; 16] {
        *table
    }
    #[inline(always)]
    fn lookup_lut16_u8(self, lut: &[f32; 16], idx: &[u8]) -> f32 {
        lut[(idx[0] & 15) as usize]
    }
    #[inline(always)]
    fn lookup_lut16_u32(self, lut: &[f32; 16], idx: u32) -> f32 {
        lut[(idx & 15) as usize]
    }
}
