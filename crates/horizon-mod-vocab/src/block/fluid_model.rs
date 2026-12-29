//! Client world-fluid model declarations.
/// Atlas sprites and tint to use for a world fluid during this resource load. Vanilla's
/// `minecraft:water` and `minecraft:lava` can be named too: there every absent field keeps vanilla's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct FluidModel {
    /// Canonical world fluid registry name.
    pub fluid: String,
    /// Surface-at-rest sprite; absent keeps the content look.
    pub still: Option<String>,
    /// Flowing and side sprite; absent uses the still sprite, or keeps vanilla's for vanilla's fluid.
    pub flowing: Option<String>,
    /// Side sprite against glass or leaves; absent uses the flowing sprite, or keeps vanilla's.
    pub overlay: Option<String>,
    /// `0xRRGGBB` multiplied over the sprites; absent keeps the content look's tint.
    #[wire(since = 8, absent = None)]
    pub tint: Option<u32>,
}
