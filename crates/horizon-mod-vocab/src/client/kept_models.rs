//! Models the game keeps for a client mod (`DrawClientHost::keep_model`, `keep_model_parts`,
//! `free_model`, and `BlockEntityDrawContext::kept_model`): a `ModelPart` tree handed over once
//! and drawn by a small handle with a pose for each part, so a wasm mod does not send the whole
//! tree as JSON in each draw. A mod keeps a tree it built, one from `bake_layer`, or one of its
//! registered layers; a tree too deeply jointed for `ModelPart`'s JSON goes as a flat list of
//! [`KeptModelPart`]s naming their parents. The game keeps each tree under an id in the mod's
//! namespace, within a budget per mod, as it keeps a mod's dynamic textures.
//! API @API:model_layers@.

use super::model_layers::{ModelPart, ModelPolygon, PartPose};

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
/// the root is 0, then each part in depth-first order of `children()`. For a model kept with
/// `keep_model_parts` it is the part's place in that list.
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

/// One part of a tree kept as a flat list (`DrawClientHost::keep_model_parts`): a `ModelPart`
/// that names its parent by place in the list instead of holding its children, so the list
/// crosses to the game however deep the joints go.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct KeptModelPart {
    /// The parent's place in the list, before this part's own; `None` for the root, which is
    /// the first part and the only one without a parent.
    pub parent: Option<u32>,
    /// Where it sits in its parent.
    pub pose: PartPose,
    /// False draws neither it nor the parts under it.
    pub visible: bool,
    /// True draws the parts under it but not its own faces (`skipDraw`).
    pub skip_draw: bool,
    /// Its boxes' faces, in texels in its own frame.
    pub polygons: Vec<ModelPolygon>,
}

impl KeptModelPart {
    /// A visible, drawn part under `parent` at `pose` with `polygons`.
    pub fn new(parent: Option<u32>, pose: PartPose, polygons: Vec<ModelPolygon>) -> Self {
        Self {
            parent,
            pose,
            visible: true,
            skip_draw: false,
            polygons,
        }
    }

    /// `tree` as a flat list, each part at its current pose, in depth-first order of
    /// `children()`: a part's place in the list is its
    /// [`ModelPart::part_index`](super::model_layers::ModelPart::part_index).
    pub fn from_tree(tree: &ModelPart) -> Vec<Self> {
        let mut parts = Vec::new();
        let mut pending = vec![(tree, None)];
        while let Some((part, parent)) = pending.pop() {
            let index = parts.len() as u32;
            parts.push(Self {
                parent,
                pose: part.store_pose(),
                visible: part.visible,
                skip_draw: part.skip_draw,
                polygons: part.polygons.clone(),
            });
            let first = pending.len();
            pending.extend(part.children().map(|(_, child)| (child, Some(index))));
            pending[first..].reverse();
        }
        parts
    }
}

/// Why `keep_model_parts` kept nothing. The mod's kept models, and every other mod's, are as
/// they were before the call.
///
/// The cases are part of the call's wire fingerprint and are fixed once published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum KeptModelPartsError {
    /// The list is not one tree: the part at `part` is a first part with a parent, or a later
    /// one without a parent or whose parent does not come before it. An empty list answers
    /// this with `part` 0.
    BadParent {
        /// The part's place in the list.
        part: u32,
    },
    /// Refused as `keep_model` refuses.
    Kept(KeptModelError),
}

impl From<KeptModelError> for KeptModelPartsError {
    fn from(error: KeptModelError) -> Self {
        Self::Kept(error)
    }
}

impl std::fmt::Display for KeptModelPartsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadParent { part } => write!(f, "part {part} has no valid parent"),
            Self::Kept(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for KeptModelPartsError {}

impl crate::NoBackend for KeptModelPartsError {
    fn no_backend() -> Self {
        Self::Kept(KeptModelError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Reader, WireError, Writer};

    /// A chain of `joints` parts, each the named child of the one before.
    fn chain(joints: u32) -> ModelPart {
        let mut tree = ModelPart::new(vec![], vec![], PartPose::ZERO);
        for n in 1..joints {
            let pose = PartPose::offset(n as f32, 0.0, 0.0);
            tree = ModelPart::new(vec![], vec![(format!("joint{n}"), tree)], pose);
        }
        tree
    }

    /// Issue #31203: twelve joints are too deep for a `ModelPart`'s JSON, but 256 cross as a
    /// list.
    #[test]
    fn a_chain_too_deep_for_model_part_crosses_as_a_part_list() {
        let mut out = Writer::new();
        out.put(&chain(12));
        assert_eq!(out.error(), Some(WireError::Depth));
        let parts = KeptModelPart::from_tree(&chain(KEPT_MODEL_MAX_PARTS));
        let mut out = Writer::new();
        out.put(&parts);
        assert_eq!(out.error(), None);
        assert_eq!(Reader::decode::<Vec<KeptModelPart>>(out.bytes()), Ok(parts));
    }

    #[test]
    fn from_tree_lists_parts_at_their_part_index() {
        let leaf = |x| ModelPart::new(vec![], vec![], PartPose::offset(x, 0.0, 0.0));
        let arm = ModelPart::new(
            vec![],
            vec![("hand".into(), leaf(2.0))],
            PartPose::offset(1.0, 0.0, 0.0),
        );
        let tree = ModelPart::new(
            vec![],
            vec![("arm".into(), arm), ("head".into(), leaf(3.0))],
            PartPose::ZERO,
        );
        let parts = KeptModelPart::from_tree(&tree);
        let listed: Vec<_> = parts.iter().map(|p| (p.parent, p.pose.x)).collect();
        assert_eq!(
            listed,
            [(None, 0.0), (Some(0), 1.0), (Some(1), 2.0), (Some(0), 3.0)]
        );
        assert_eq!(tree.part_index("arm/hand"), Some(2));
        assert_eq!(tree.part_index("head"), Some(3));
    }
}
