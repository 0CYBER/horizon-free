//! Models the game keeps for a client mod (`DrawClientHost::keep_model`, `free_model`, and
//! `BlockEntityDrawContext::kept_model`): a `ModelPart` tree handed over once and drawn by a
//! small handle with a pose for each part, so a wasm mod does not send the whole tree as JSON in
//! each draw. A mod keeps a tree it built, one from `bake_layer`, or one of its registered
//! layers. The game keeps each tree under an id in the mod's namespace, within a budget per mod,
//! as it keeps a mod's dynamic textures. API @API:model_layers@.

use super::model_layers::PartPose;

/// The most parts one kept tree has, the root included ([`KeptModelError::TooManyParts`]); also
/// the most overrides one `kept_model` draw takes.
pub const KEPT_MODEL_MAX_PARTS: u32 = 256;
/// The most faces one kept tree has, all parts together ([`KeptModelError::TooManyPolygons`]).
pub const KEPT_MODEL_MAX_POLYGONS: u32 = 8192;
/// The most trees one mod keeps at once ([`KeptModelError::OverBudget`]).
pub const KEPT_MODEL_MOD_MODELS: u32 = 256;
/// The most faces all the trees of one mod hold together ([`KeptModelError::OverBudget`]).
pub const KEPT_MODEL_MOD_POLYGONS: u32 = 65_536;

/// A kept tree: its handle, and how many parts it has (the root counts as one), so a draw's
/// override index is below `parts`. The game answers it from `keep_model`; keep it and draw by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct KeptModel {
    /// The handle; never 0, and never given to another tree in the same game session.
    pub handle: u32,
    /// How many parts the tree has, the root included.
    pub parts: u32,
}

impl KeptModel {
    /// A handle `handle` to a tree of `parts` parts.
    pub const fn new(handle: u32, parts: u32) -> Self {
        Self { handle, parts }
    }
}

/// One part's pose and visibility for one `kept_model` draw. `index` is the part's place in the
/// kept tree, as [`ModelPart::part_index`](super::model_layers::ModelPart::part_index) gives it:
/// the root is 0, then each part in depth-first order of `children()`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PartOverride {
    /// The part's index in the kept tree.
    pub index: u32,
    /// Its pose for this draw, as `ModelPart::load_pose` sets it.
    pub pose: PartPose,
    /// False draws neither the part nor its children in this draw.
    pub visible: bool,
}

impl PartOverride {
    /// Part `index` drawn at `pose`, shown when `visible`.
    pub const fn new(index: u32, pose: PartPose, visible: bool) -> Self {
        Self {
            index,
            pose,
            visible,
        }
    }
}

/// Why a kept-model call changed nothing. The mod's kept models, and every other mod's, are as
/// they were before the call.
///
/// The cases are part of the calls' wire fingerprint and are fixed once published: adding,
/// renaming or reordering one refuses every wasm mod built before the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum KeptModelError {
    /// The id is not in a namespace owned by the calling mod (its id, or its manifest's other
    /// namespaces), the id is `minecraft:`, the model is another mod's, or no mod is calling.
    NotOwned,
    /// The tree has more than [`KEPT_MODEL_MAX_PARTS`] parts.
    TooManyParts,
    /// The tree has more than [`KEPT_MODEL_MAX_POLYGONS`] faces.
    TooManyPolygons,
    /// A pose, scale or vertex number of the tree is not finite.
    NotFinite,
    /// The mod would keep more than [`KEPT_MODEL_MOD_MODELS`] trees or
    /// [`KEPT_MODEL_MOD_POLYGONS`] faces: free some first.
    OverBudget,
    /// `free_model` of an id that names no kept model.
    Unknown,
    /// Nothing draws here: a server, or a game without a client.
    Unavailable,
}

impl std::fmt::Display for KeptModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotOwned => "the id is not in the calling mod's namespace",
            Self::TooManyParts => "the tree has more than KEPT_MODEL_MAX_PARTS parts",
            Self::TooManyPolygons => "the tree has more than KEPT_MODEL_MAX_POLYGONS faces",
            Self::NotFinite => "a number of the tree is not finite",
            Self::OverBudget => "the calling mod's kept models would pass its budget",
            Self::Unknown => "no kept model has this id",
            Self::Unavailable => "no client keeps models here",
        })
    }
}

impl std::error::Error for KeptModelError {}

impl crate::NoBackend for KeptModelError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}
