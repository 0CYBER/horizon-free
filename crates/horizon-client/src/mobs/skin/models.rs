use super::*;
use crate::mobs::anim;

impl SkinModels {
    /// Select the original per-part rotation arithmetic when reuse is disabled.
    /// The caller can change this between frames without rebuilding the model store.
    pub fn set_rotation_cache_enabled(&mut self, enabled: bool) {
        self.rotation_cache_disabled = !enabled;
    }

    /// Starts a frame: drops the models nothing else holds (their vertices
    /// stay in the store until it restarts), restarts the store when it grew
    /// too large or the renderer's (`stored`, its size) is out of step.
    pub fn begin(&mut self, frame: &mut SkinFrame, stored: u32) {
        if self.vertices > STORE_LIMIT || stored + frame.new_model.len() as u32 != self.vertices {
            self.restart(frame);
        }
        self.stored
            .retain(|_, (model, _)| Arc::strong_count(model) > 1);
        self.items
            .retain(|_, (model, _)| Arc::strong_count(model) > 1);
        frame.clear_draws();
    }

    pub fn restart(&mut self, frame: &mut SkinFrame) {
        self.stored.clear();
        self.items.clear();
        self.vertices = 0;
        self.generation += 1;
        frame.new_model.clear();
        frame.base = 0;
        frame.reset = true;
    }

    /// Stores a fixed mesh (an item frame's model): its first vertex and count, good until
    /// [`Self::generation`] changes.
    pub fn append(
        &mut self,
        frame: &mut SkinFrame,
        vertices: impl IntoIterator<Item = SkinVertex>,
    ) -> (u32, u32) {
        let (first, before) = (self.vertices, frame.new_model.len());
        frame.new_model.extend(vertices);
        let count = (frame.new_model.len() - before) as u32;
        self.vertices += count;
        (first, count)
    }

    /// Changes when the store restarts, which [`Retained`] draws don't outlive.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Returns the precomputed `Poses` reset table for `model` when it is
    /// already stored on the GPU, avoiding tree traversal and part-name hashing.
    #[inline]
    pub(crate) fn cached_default_poses(
        &self,
        model: &Arc<Part>,
    ) -> Option<(u64, &[u64], &[[f32; 9]])> {
        let key = Arc::as_ptr(model) as usize;
        let (_, stored) = self.stored.get(&key)?;
        let stored = stored.as_ref()?;
        Some((stored.table_id, &stored.default_keys, &stored.default_poses))
    }

    pub(super) fn entry(
        &mut self,
        model: &Arc<Part>,
        frame: &mut SkinFrame,
    ) -> Option<(&Stored, &mut Rotations)> {
        let key = Arc::as_ptr(model) as usize;
        let vertices = &mut self.vertices;
        let (_, stored) = self.stored.entry(key).or_insert_with(|| {
            // The renderer appends `new_model` to its store in order, so a
            // model's first vertex is the store's size when it is added.
            let before = frame.new_model.len();
            let stored = flatten(model, *vertices, &mut frame.new_model);
            *vertices += (frame.new_model.len() - before) as u32;
            (model.clone(), stored)
        });
        Some((stored.as_ref()?, &mut self.rotations))
    }

    /// An item model's runs, stored on first sight; `None` when it has no
    /// quads, or one that glows (`light_emission`) or is forced translucent.
    pub fn item(
        &mut self,
        model: &Arc<BakedItemModel>,
        frame: &mut SkinFrame,
    ) -> Option<&StoredItem> {
        let key = Arc::as_ptr(model) as usize;
        let vertices = &mut self.vertices;
        let (_, stored) = self.items.entry(key).or_insert_with(|| {
            let before = frame.new_model.len();
            let stored = flatten_item(model, *vertices, &mut frame.new_model).map(|s| (s, None));
            *vertices += (frame.new_model.len() - before) as u32;
            (model.clone(), stored)
        });
        stored.as_ref().map(|(s, _)| s)
    }

    /// [`Self::item`], also rejecting models whose sprites have translucent pixels
    /// and caching that answer once per stored model so repeated copies skip the
    /// sprite-table mutex.
    pub fn item_opaque(
        &mut self,
        model: &Arc<BakedItemModel>,
        frame: &mut SkinFrame,
        is_translucent: impl Fn(&str) -> bool,
    ) -> Option<&StoredItem> {
        let key = Arc::as_ptr(model) as usize;
        let vertices = &mut self.vertices;
        let (_, stored) = self.items.entry(key).or_insert_with(|| {
            let before = frame.new_model.len();
            let stored = flatten_item(model, *vertices, &mut frame.new_model).map(|s| (s, None));
            *vertices += (frame.new_model.len() - before) as u32;
            (model.clone(), stored)
        });
        let (stored, translucent) = stored.as_mut()?;
        let has_translucent = *translucent.get_or_insert_with(|| {
            stored
                .runs
                .iter()
                .any(|run| is_translucent(&model.quads[run.quad].material.sprite))
        });
        (!has_translucent).then_some(&*stored)
    }
}

/// The model's quads as `item_render::submit_quads` reads them, appended to
/// `out` (part 0, the layer's pose); `None` when a quad glows or is forced
/// translucent (another material).
fn flatten_item(
    model: &BakedItemModel,
    first: u32,
    out: &mut Vec<SkinVertex>,
) -> Option<StoredItem> {
    use horizon_assets::model::Direction as D;
    let other =
        |q: &horizon_assets::bake::ModelQuad| q.light_emission != 0 || q.material.force_translucent;
    if model.quads.is_empty() || model.quads.iter().any(other) {
        return None;
    }
    let mut runs: Vec<ItemRun> = Vec::new();
    let mut lo = glam::Vec3::INFINITY;
    let mut hi = glam::Vec3::NEG_INFINITY;
    for (i, q) in model.quads.iter().enumerate() {
        let vertex = first + 4 * i as u32;
        match runs.last_mut() {
            Some(run)
                if model.quads[run.quad].material.sprite == q.material.sprite
                    && run.tint_index == q.tint_index =>
            {
                run.count += 4;
            }
            _ => runs.push(ItemRun {
                first: vertex,
                count: 4,
                quad: i,
                tint_index: q.tint_index,
            }),
        }
        let axis = match q.facing {
            D::East => 0,
            D::Up => 1,
            D::South => 2,
            D::West => 3,
            D::Down => 4,
            D::North => 5,
        };
        for (pos, uv) in q.positions.iter().zip(q.uv) {
            lo = lo.min(glam::Vec3::from_array(*pos));
            hi = hi.max(glam::Vec3::from_array(*pos));
            out.push(SkinVertex {
                pos: *pos,
                uv,
                axis,
                part: 0,
            });
        }
    }
    Some(StoredItem {
        runs,
        bounds: (lo, hi),
    })
}

/// The model's vertices in pre-order (a part's polygons, then its children),
/// appended to `out`; `None` when a polygon does not face an axis.
fn flatten(model: &Part, first: u32, out: &mut Vec<SkinVertex>) -> Option<Stored> {
    let start = out.len();
    let mut parts = Vec::new();
    let mut bounds = Vec::new();
    let mut default_keys = Vec::new();
    let mut default_poses = Vec::new();
    fn walk(
        part: &Part,
        start: usize,
        out: &mut Vec<SkinVertex>,
        parts: &mut Vec<StoredPart>,
        bounds: &mut Vec<Option<(glam::Vec3, glam::Vec3)>>,
        default_keys: &mut Vec<u64>,
        default_poses: &mut Vec<[f32; 9]>,
    ) -> bool {
        let index = parts.len();
        let own = (out.len() - start) as u32;
        let k = anim::key(&part.name);
        let slot = match default_keys.iter().position(|&x| x == k) {
            Some(pos) => pos,
            None => {
                let pos = default_keys.len();
                default_keys.push(k);
                default_poses.push(part.pose);
                pos
            }
        };
        parts.push(StoredPart {
            first: own,
            count: 0,
            end: 0,
            key: k,
            slot: u16::try_from(slot).unwrap_or(u16::MAX),
            pose: part.pose,
        });
        bounds.push(None);
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for poly in &part.polygons {
            let Some(axis) = axis(poly.normal) else {
                return false;
            };
            for v in poly.vertices {
                let pos = (glam::Vec3::new(v[0], v[1], v[2]) / 16.0).to_array();
                for a in 0..3 {
                    lo[a] = lo[a].min(pos[a]);
                    hi[a] = hi[a].max(pos[a]);
                }
                out.push(SkinVertex {
                    pos,
                    uv: [v[3], v[4]],
                    axis,
                    part: index as u32,
                });
            }
        }
        parts[index].count = (out.len() - start) as u32 - own;
        if !part.polygons.is_empty() {
            let lo = glam::Vec3::from_array(lo);
            let hi = glam::Vec3::from_array(hi);
            bounds[index] = Some(((lo + hi) * 0.5, (hi - lo) * 0.5));
        }
        for child in &part.children {
            if !walk(
                child,
                start,
                out,
                parts,
                bounds,
                default_keys,
                default_poses,
            ) {
                return false;
            }
        }
        parts[index].end = parts.len() as u32;
        true
    }
    if !walk(
        model,
        start,
        out,
        &mut parts,
        &mut bounds,
        &mut default_keys,
        &mut default_poses,
    ) {
        out.truncate(start);
        return None;
    }
    let table_id = if default_keys.len() <= u16::MAX as usize {
        NEXT_STORED_TABLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    } else {
        0
    };
    let arms = ["right_arm", "left_arm"].map(|name| {
        let key = anim::key(name);
        let arm = parts.iter().position(|p| p.key == key)?;
        let parent = parts[..arm].iter().rposition(|p| p.end > arm as u32)?;
        Some((arm as u32, parent as u32))
    });
    Some(Stored {
        first,
        creeper: creeper::Rig::new(&parts, &bounds),
        table_id,
        parts,
        arms,
        default_keys,
        default_poses,
        bounds,
        cull: has_cull(model),
    })
}

/// Whether the model's polygons cull back faces (all or none, set per model).
fn has_cull(part: &Part) -> bool {
    part.polygons.iter().any(|p| p.cull_back) || part.children.iter().any(has_cull)
}

/// 0..2 for +x, +y, +z, 3..5 for -x, -y, -z; `None` for any other normal.
fn axis(n: [f32; 3]) -> Option<u32> {
    let mut found = None;
    for (a, &c) in n.iter().enumerate() {
        if c == 1.0 || c == -1.0 {
            if found.is_some() {
                return None;
            }
            found = Some(a as u32 + if c < 0.0 { 3 } else { 0 });
        } else if c != 0.0 {
            return None;
        }
    }
    found
}
