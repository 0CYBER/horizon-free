//! The models the game keeps for client mods (`DrawClientHost::keep_model` and `free_model`):
//! each a `ModelPart` tree in a flat form, a part before the parts under it, owned by the mod
//! that kept it, within the limits of `mod_api::KEPT_MODEL_*`. Pure: no texture and no GPU data,
//! so a resource reload, a new renderer, or leaving a world does not touch it
//! (`native_kept_models` draws them).
use mod_api::{
    Identifier, KEPT_MODEL_MAX_PARTS, KEPT_MODEL_MAX_POLYGONS, KEPT_MODEL_MOD_MODELS,
    KEPT_MODEL_MOD_POLYGONS, KeptModel, KeptModelError, ModelPart, PartPose,
};
use std::collections::HashMap;

/// One part of a kept tree.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeptPart {
    /// Its pose when it was kept.
    pub(crate) pose: PartPose,
    pub(crate) visible: bool,
    pub(crate) skip_draw: bool,
    /// Its faces in the tree's `polygons`.
    pub(crate) polygons: std::ops::Range<u32>,
    /// The index past its last descendant: its subtree is `index..end`.
    pub(crate) end: u32,
    /// How deep it is: the root is 0.
    pub(crate) depth: u32,
}

/// A kept face: corners in blocks (texels / 16, as `ModelPart.render` divides them) and their
/// texture coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct KeptPolygon {
    pub(crate) corners: [[f32; 3]; 4],
    pub(crate) uv: [[f32; 2]; 4],
}

/// A kept tree in depth-first order (`ModelPart::part_index`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KeptTree {
    pub(crate) parts: Vec<KeptPart>,
    pub(crate) polygons: Vec<KeptPolygon>,
}

impl KeptTree {
    /// `part` flattened; refused past the limits of one tree, or for a number that is not finite.
    pub(crate) fn flatten(part: &ModelPart) -> Result<Self, KeptModelError> {
        if part_count_up_to(part, KEPT_MODEL_MAX_PARTS) > KEPT_MODEL_MAX_PARTS {
            return Err(KeptModelError::TooManyParts);
        }
        let mut tree = Self::default();
        tree.add(part, 0)?;
        Ok(tree)
    }

    fn add(&mut self, part: &ModelPart, depth: u32) -> Result<(), KeptModelError> {
        let pose = part.store_pose();
        if !pose_finite(&pose) {
            return Err(KeptModelError::NotFinite);
        }
        if self.polygons.len() + part.polygons.len() > KEPT_MODEL_MAX_POLYGONS as usize {
            return Err(KeptModelError::TooManyPolygons);
        }
        let first = self.polygons.len() as u32;
        for polygon in &part.polygons {
            let corners = polygon.vertices.map(|v| v.pos.map(|c| c / 16.0));
            let uv = polygon.vertices.map(|v| [v.u, v.v]);
            if !corners
                .iter()
                .flatten()
                .chain(uv.iter().flatten())
                .all(|c| c.is_finite())
            {
                return Err(KeptModelError::NotFinite);
            }
            self.polygons.push(KeptPolygon { corners, uv });
        }
        let index = self.parts.len();
        self.parts.push(KeptPart {
            pose,
            visible: part.visible,
            skip_draw: part.skip_draw,
            polygons: first..self.polygons.len() as u32,
            end: 0,
            depth,
        });
        for (_, child) in part.children() {
            self.add(child, depth + 1)?;
        }
        self.parts[index].end = self.parts.len() as u32;
        Ok(())
    }
}

/// How many parts `part` has, itself included, stopping as soon as the count passes `limit`:
/// an explicit stack, so a tree deeper than the call stack answers (over `limit`, refused by
/// the caller) instead of overflowing it during the count, before the part limit can refuse
/// it. Exact up to `limit`. This bounds only the count: `add` above still recurses, but only
/// over at most `KEPT_MODEL_MAX_PARTS` parts once this has passed.
fn part_count_up_to(part: &ModelPart, limit: u32) -> u32 {
    let mut count = 0u32;
    let mut stack = vec![part];
    while let Some(part) = stack.pop() {
        count += 1;
        if count > limit {
            return count;
        }
        stack.extend(part.children().map(|(_, child)| child));
    }
    count
}

/// Whether every number of `pose` is finite.
pub(crate) fn pose_finite(pose: &PartPose) -> bool {
    [
        pose.x,
        pose.y,
        pose.z,
        pose.x_rot,
        pose.y_rot,
        pose.z_rot,
        pose.x_scale,
        pose.y_scale,
        pose.z_scale,
    ]
    .iter()
    .all(|n| n.is_finite())
}

struct Entry {
    owner: Box<str>,
    tree: KeptTree,
}

/// Every client mod's kept models, by handle.
#[derive(Default)]
pub(crate) struct KeptModels {
    by_handle: HashMap<u32, Entry>,
    /// Handles by id, `namespace:path`.
    by_id: HashMap<String, u32>,
    /// The last handle given; handles start at 1 and are never given again.
    last: u32,
}

impl KeptModels {
    /// Mod `owner` (none outside a mod's call) keeps `part` under `id`: the same handle as
    /// before for an id it kept already.
    pub(crate) fn keep(
        &mut self,
        owner: Option<&str>,
        id: &Identifier,
        part: &ModelPart,
    ) -> Result<KeptModel, KeptModelError> {
        let owner = owned(owner, id)?;
        let key = id.to_string();
        let old = self.by_id.get(&key).copied();
        if let Some(handle) = old
            && self.by_handle[&handle].owner.as_ref() != owner
        {
            return Err(KeptModelError::NotOwned);
        }
        let tree = KeptTree::flatten(part)?;
        let (models, polygons) = self.held(owner, old);
        if models + 1 > KEPT_MODEL_MOD_MODELS as usize
            || polygons + tree.polygons.len() > KEPT_MODEL_MOD_POLYGONS as usize
        {
            return Err(KeptModelError::OverBudget);
        }
        let parts = tree.parts.len() as u32;
        let handle = match old {
            Some(handle) => handle,
            None => {
                self.last = self
                    .last
                    .checked_add(1)
                    .ok_or(KeptModelError::OverBudget)?;
                self.last
            }
        };
        self.by_id.insert(key, handle);
        self.by_handle.insert(
            handle,
            Entry {
                owner: owner.into(),
                tree,
            },
        );
        Ok(KeptModel::new(handle, parts))
    }

    /// Mod `owner` frees its model `id`.
    pub(crate) fn free(
        &mut self,
        owner: Option<&str>,
        id: &Identifier,
    ) -> Result<(), KeptModelError> {
        let owner = owned(owner, id)?;
        let key = id.to_string();
        let handle = *self.by_id.get(&key).ok_or(KeptModelError::Unknown)?;
        if self.by_handle[&handle].owner.as_ref() != owner {
            return Err(KeptModelError::NotOwned);
        }
        self.by_id.remove(&key);
        self.by_handle.remove(&handle);
        Ok(())
    }

    /// The tree of `handle`, if it is kept.
    pub(crate) fn tree(&self, handle: u32) -> Option<&KeptTree> {
        self.by_handle.get(&handle).map(|entry| &entry.tree)
    }

    /// How many models and faces `owner` holds, leaving out the model of handle `but`.
    fn held(&self, owner: &str, but: Option<u32>) -> (usize, usize) {
        self.by_handle
            .iter()
            .filter(|(handle, entry)| entry.owner.as_ref() == owner && Some(**handle) != but)
            .fold((0, 0), |(models, polygons), (_, entry)| {
                (models + 1, polygons + entry.tree.polygons.len())
            })
    }
}

fn owned<'a>(owner: Option<&'a str>, id: &Identifier) -> Result<&'a str, KeptModelError> {
    owner
        .filter(|owner| {
            id.namespace() != "minecraft"
                && mod_api::__private::owns_namespace(owner, id.namespace())
        })
        .ok_or(KeptModelError::NotOwned)
}
