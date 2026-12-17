//! A client mod's dynamic textures (`ClientRenderClientHost::create_dynamic_texture`,
//! `update_dynamic_texture`, `update_dynamic_texture_region`, `free_dynamic_texture` and
//! `dynamic_texture_budget`, vanilla's `DynamicTexture` registered in the `TextureManager`):
//! each dynamic texture owns a standalone GPU texture keyed by id, supports full and sub-region
//! updates with no atlas slot budget, and survives resource reloads until released.

/// Former atlas-page side limit. Standalone textures use the live device's maximum side.
pub const DYNAMIC_TEXTURE_MAX_SIDE: u32 = 1024;
/// Former atlas-page image budget, no longer enforced for standalone textures.
pub const DYNAMIC_TEXTURE_MOD_IMAGES: u32 = 1024;
/// Former atlas-page pixel budget, no longer enforced for standalone textures.
pub const DYNAMIC_TEXTURE_MOD_BYTES: u64 = 4 << 20;

/// Remaining texture capacity. Standalone textures report the maximum integer values
/// because there is no fixed per-mod atlas budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct DynamicTextureBudget {
    /// Images the mod may still create.
    pub images: u32,
    /// Bytes of pixels its images may still add, four a pixel.
    pub bytes: u64,
}

/// Why a dynamic texture call changed nothing. The mod's images, every other mod's and the
/// atlas are as they were before the call.
///
/// The cases are part of the calls' wire fingerprint and are fixed once published: adding,
/// renaming or reordering one refuses every wasm mod built before the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum DynamicTextureError {
    /// The id is not in a namespace owned by the calling mod (`mymod:emoji/smile` for the mod
    /// `mymod`, or its manifest's other namespaces), the id is `minecraft:`, the image is another
    /// mod's, or no mod is calling: a mod creates, updates and frees only its own images.
    NotOwned,
    /// A side is 0, or the pixels are not `width * height * 4` bytes.
    BadSize,
    /// A side is longer than the device's maximum 2D texture dimension.
    TooLarge,
    /// Kept for wire compatibility; standalone GPU textures have no atlas slot budget.
    NoSlot,
    /// Kept for wire compatibility; standalone GPU textures have no per-mod byte/image budget.
    OverBudget,
    /// `create_dynamic_texture` of an id that already names a live dynamic texture or a sprite of
    /// the GUI atlas, in either of its forms (`mymod:emoji/smile` and
    /// `mymod:gui/sprites/emoji/smile`): update it, or choose another id.
    NameTaken,
    /// `update_dynamic_texture`, `update_dynamic_texture_region` or `free_dynamic_texture` of an
    /// id that names no live dynamic texture.
    Unknown,
    /// Dynamic textures are unavailable here (a server's thread, a dedicated server, or no client
    /// renderer).
    Unavailable,
    /// `update_dynamic_texture_region` whose `origin + size` extends past the texture's bounds.
    OutOfBounds,
}

impl std::fmt::Display for DynamicTextureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotOwned => "the id is not in the calling mod's namespace",
            Self::BadSize => "a side is 0 or the pixels are not width * height * 4 bytes",
            Self::TooLarge => "a side is longer than the device's maximum 2D texture dimension",
            Self::NoSlot => "no atlas slot available",
            Self::OverBudget => "the calling mod's dynamic textures would pass its budget",
            Self::NameTaken => "the id already names an image or a GUI sprite",
            Self::Unknown => "no dynamic texture has this id",
            Self::Unavailable => "dynamic textures are unavailable here",
            Self::OutOfBounds => "the update region extends outside the texture's bounds",
        })
    }
}

impl std::error::Error for DynamicTextureError {}

impl crate::NoBackend for DynamicTextureError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}
