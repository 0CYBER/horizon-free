//! Quadtree tile addressing, zoom-cone aiming, and LOD tile planning.
use super::*;
use crate::{
    chunk::MIN_Y,
    fast_hash::{FxHashMap, FxHashSet},
};
use std::sync::Arc;

/// Baseline zoom boost cap when the narrowed field of view is still moderate
/// (`> 22°`, e.g. 1.5–3× zoom from a 70°–110° view): cells three times smaller,
/// keeping wide cones conservative.
pub(super) const BASE_ZOOM_BOOST: i32 = 3;
/// Highest boost allowed for a very narrow zoomed field of view (`<= 10°`, such
/// as a spyglass at 70° FOV, `7°`). Cells split up to six times smaller inside
/// the 3D cone (and `boost` is floored to never exceed actual magnification).
/// Because the cone is narrowed in 3D, looking steeply up or down adds no
/// distant horizon tiles; horizontal tile growth is bounded by the narrowed
/// cone and verified in `lod::tests::the_plan_is_finer_ahead_and_untouched_behind`.
pub(super) const MAX_ZOOM_BOOST: i32 = 6;
/// Yaw and pitch are rounded to this many degrees before they reach the plan,
/// so nudging the mouse does not rebuild the quadtree every frame. The cone is
/// widened by as much, so rounding never swings it off a tile being looked at
/// (worst-case spherical error from rounding both axes is `step * sqrt(2) / 2`,
/// about 2.12°).
pub(super) const ZOOM_ANGLE_STEP: f32 = 3.0;
/// Vertical quantization step (in blocks) for the zoom camera's Y inside
/// `Lod::update`. `ZoomAim::covers` widens the tile height range downward by
/// this much so any camera height within `[q, q + ZOOM_Y_STEP)` stays covered.
pub(super) const ZOOM_Y_STEP: i32 = 16;
/// Fixed-point scale for [`ZoomAim`]'s quantized unit direction and cosine.
/// Ten-thousandths keep narrow spyglass cones (`3°–10°`) sharply resolved.
pub(super) const ZOOM_SCALE: f32 = 10_000.0;

/// Returns the maximum zoom boost permitted for a given zoomed field of view.
///
/// Moderate zooms keep [`BASE_ZOOM_BOOST`] so wider cones never spike tile
/// counts; tighter cones let the boost scale up to [`MAX_ZOOM_BOOST`].
pub(super) fn zoom_boost_cap(fov_degrees: f32) -> i32 {
    if fov_degrees <= 10.0 {
        MAX_ZOOM_BOOST
    } else if fov_degrees <= 15.0 {
        5
    } else if fov_degrees <= 22.0 {
        4
    } else {
        BASE_ZOOM_BOOST
    }
}

/// Where a zoomed view asks for finer far tiles (the `lodZoomDetail` extra).
///
/// `Plan::visit`'s falloff keeps a tile's cells roughly the same size on
/// screen, which silently assumes the field of view never changes. A spyglass
/// (`SpyglassItem`, a tenth of it) or the zoom mod breaks that: the same tile
/// covers many times more pixels, so its cells look as coarse as a tile ten
/// times nearer would. This asks the tiles inside the 3D `yaw + pitch` zoom
/// cone to split further.
///
/// Only those: lifting the whole circle would ask for about a hundred times
/// the tiles, which is gigabytes of vertices. The cone is the narrowed view's,
/// and [`zoom_boost_cap`] scales the cap up only as the field of view narrows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZoomAim {
    /// The 3D view direction `(x, y, z)`, in ten-thousandths of a unit vector.
    dir: [i32; 3],
    /// The cosine of the cone's half-angle, in ten-thousandths.
    cos_half: i32,
    /// How many times further than the unzoomed plan a tile inside the cone
    /// may split. Two or more; [`ZoomAim::new`] gives `None` for less.
    pub(super) boost: i32,
}

impl ZoomAim {
    /// `yaw` and `pitch` are the camera angles in degrees (Minecraft's
    /// convention: yaw 0 looks toward `+z`, pitch `-90` straight up, `+90`
    /// straight down). `fov_degrees` is the zoomed field of view and
    /// `magnification` how many times the view is magnified (1 when it is not).
    /// `None` when the zoom is too slight to be worth replanning for or any
    /// input is non-finite.
    pub fn new(yaw: f32, pitch: f32, fov_degrees: f32, magnification: f32) -> Option<Self> {
        if !yaw.is_finite()
            || !pitch.is_finite()
            || !magnification.is_finite()
            || !fov_degrees.is_finite()
            || fov_degrees <= 0.0
        {
            return None;
        }
        let cap = zoom_boost_cap(fov_degrees);
        // Floor (with a tiny tolerance for float division like `base / (base / k)`)
        // so the boost never exceeds the actual magnification.
        let boost = ((magnification + 1e-3).floor() as i64).clamp(1, i64::from(cap)) as i32;
        if boost < 2 {
            return None;
        }
        // Half the field of view spans the screen's height; three quarters of
        // it approaches the corners, and the rounding step is added on top.
        let half = (fov_degrees * 0.75 + ZOOM_ANGLE_STEP).clamp(ZOOM_ANGLE_STEP, 90.0);
        let yaw_rad = ((yaw / ZOOM_ANGLE_STEP).round() * ZOOM_ANGLE_STEP).to_radians();
        let pitch_q = ((pitch.clamp(-90.0, 90.0) / ZOOM_ANGLE_STEP).round() * ZOOM_ANGLE_STEP)
            .clamp(-90.0, 90.0);
        let pitch_rad = pitch_q.to_radians();
        let cos_pitch = pitch_rad.cos();
        // Match `horizon_world::view_direction::view_vector`: yaw 0 -> +z,
        // yaw -90 -> +x, pitch -90 -> +y, pitch +90 -> -y.
        let scale = |v: f32| (v * ZOOM_SCALE).round() as i32;
        Some(Self {
            dir: [
                scale(-yaw_rad.sin() * cos_pitch),
                scale(-pitch_rad.sin()),
                scale(yaw_rad.cos() * cos_pitch),
            ],
            cos_half: scale(half.to_radians().cos()),
            boost,
        })
    }
    /// Whether the 3D cone reaches `key`'s world-height column relative to
    /// `camera` (`[x, y, z]` in blocks), so the zoom magnifies it.
    ///
    /// Horizontally, the tile's bounding circle widens the horizontal azimuth
    /// cosine to its conservative maximum (`max_cos_h`). Vertically, the tile
    /// spans `[MIN_Y, MIN_Y + crate::chunk::HEIGHT]` rather than an inflated
    /// 3D bounding sphere, and we maximize `(r * h_proj + y * dy) / hypot(r, y)`
    /// over `[r_min, r_max] × [y0, y1]` (ray-vs-rectangle hit or 4 corners).
    /// This guarantees no false negatives while culling distant tiles strictly
    /// above or below the aimed ray.
    pub(super) fn covers(&self, key: TileKey, camera: [i32; 3]) -> bool {
        let [ox, _, oz] = key.origin();
        let size = key.size();
        // Widen to i64 before adding `size`: a level 22 tile is 67 million
        // blocks wide, so the sum at the far edge of the world overflows i32.
        let (x0, z0, size64) = (i64::from(ox), i64::from(oz), i64::from(size));
        let (x1, z1) = (x0 + size64, z0 + size64);
        let (cam_x, cam_y, cam_z) = (
            i64::from(camera[0]),
            i64::from(camera[1]),
            i64::from(camera[2]),
        );
        // Widen downward by `ZOOM_Y_STEP` because `Lod::update` floors the
        // camera Y to a section boundary (`q`), so the true camera Y may lie
        // anywhere in `[q, q + ZOOM_Y_STEP)`.
        let (world_min_y, world_max_y) = (
            i64::from(MIN_Y) - i64::from(ZOOM_Y_STEP),
            i64::from(MIN_Y + crate::chunk::HEIGHT),
        );
        // The camera stands inside the tile's 3D world-height box: it fills the
        // view whichever way the player faces.
        if (x0..x1).contains(&cam_x)
            && (z0..z1).contains(&cam_z)
            && (world_min_y..=world_max_y).contains(&cam_y)
        {
            return true;
        }
        let inv = f64::from(ZOOM_SCALE);
        let (mut dx, mut dy, mut dz) = (
            f64::from(self.dir[0]) / inv,
            f64::from(self.dir[1]) / inv,
            f64::from(self.dir[2]) / inv,
        );
        let d_len = (dx * dx + dy * dy + dz * dz).sqrt();
        if d_len > 0.0 {
            dx /= d_len;
            dy /= d_len;
            dz /= d_len;
        } else {
            return true;
        }
        let gap_x = (x0 - cam_x).max(cam_x - x1).max(0) as f64;
        let gap_z = (z0 - cam_z).max(cam_z - z1).max(0) as f64;
        let r_min = (gap_x * gap_x + gap_z * gap_z).sqrt();
        let far_x = (x0 - cam_x).abs().max((x1 - cam_x).abs()) as f64;
        let far_z = (z0 - cam_z).abs().max((z1 - cam_z).abs()) as f64;
        let r_max = (far_x * far_x + far_z * far_z).sqrt();
        let y0 = (world_min_y - cam_y) as f64;
        let y1 = (world_max_y - cam_y) as f64;

        let d_h = (dx * dx + dz * dz).sqrt();
        let h_proj = if d_h == 0.0 {
            0.0
        } else {
            let half = size64 as f64 * 0.5;
            let cx = (x0 - cam_x) as f64 + half;
            let cz = (z0 - cam_z) as f64 + half;
            let distance = (cx * cx + cz * cz).sqrt();
            let radius = half * std::f64::consts::SQRT_2;
            let max_cos_h = if distance <= radius {
                1.0
            } else {
                let cos_h = ((cx * dx + cz * dz) / (distance * d_h)).clamp(-1.0, 1.0);
                let sin_h = (1.0 - cos_h * cos_h).max(0.0).sqrt();
                let radius_sin = (radius / distance).min(1.0);
                let radius_cos = (1.0 - radius_sin * radius_sin).max(0.0).sqrt();
                if cos_h >= radius_cos {
                    // The horizontal ray passes through the tile's bounding circle.
                    1.0
                } else {
                    cos_h * radius_cos + sin_h * radius_sin
                }
            };
            max_cos_h * d_h
        };

        let cos_half = f64::from(self.cos_half) / inv;
        Self::max_dot_on_rect(r_min, r_max, y0, y1, h_proj, dy) >= cos_half
    }

    /// Maximizes `(r * h_proj + y * dy) / hypot(r, y)` over the 2D radial/height
    /// rectangle `[r_min, r_max] × [y0, y1]` (where `r_min >= 0`).
    pub(super) fn max_dot_on_rect(
        r_min: f64,
        r_max: f64,
        y0: f64,
        y1: f64,
        h_proj: f64,
        dy: f64,
    ) -> f64 {
        let v_len = (h_proj * h_proj + dy * dy).sqrt();
        if v_len == 0.0 {
            return 0.0;
        }
        // Does the ray `t * (h_proj, dy)` (`t >= 0`) hit the rectangle?
        let (tr0, tr1) = if h_proj > 0.0 {
            (r_min / h_proj, r_max / h_proj)
        } else if h_proj == 0.0 && r_min <= 0.0 {
            (0.0, f64::INFINITY)
        } else {
            (1.0, 0.0)
        };
        let (ty0, ty1) = if dy > 0.0 {
            (y0 / dy, y1 / dy)
        } else if dy < 0.0 {
            (y1 / dy, y0 / dy)
        } else if y0 <= 0.0 && 0.0 <= y1 {
            (0.0, f64::INFINITY)
        } else {
            (1.0, 0.0)
        };
        if tr0.max(ty0).max(0.0) <= tr1.min(ty1) {
            return v_len;
        }
        // Otherwise the maximum angle cosine occurs at one of the four corners.
        let mut best = -1.0_f64;
        for r in [r_min, r_max] {
            for y in [y0, y1] {
                let norm = (r * r + y * y).sqrt();
                if norm == 0.0 {
                    return 1.0;
                }
                let dot = (r * h_proj + y * dy) / norm;
                if dot > best {
                    best = dot;
                }
            }
        }
        best
    }
}

/// The coarsest tile level: `Plan` roots cover at most `MAX_CHUNKS` chunks
/// around (a level-22 tile is 67 million blocks wide: the whole world).
pub(crate) const MAX_LEVEL: u8 = 22;
/// Tiles this far from the camera (1024 chunks, as far as far terrain went
/// before it covered the world) are planned with `WORLD_SPLIT`.
pub(super) const WORLD_START: i32 = 1024 * 16;
/// How many tile widths away from the camera a tile of the world-wide terrain
/// splits (`Plan::visit`: cells then span about 1/48 of the distance).
pub(super) const WORLD_SPLIT: i32 = 3;
/// A split tile stays split until its distance passes the threshold by this
/// ratio (`Plan::visit`): 1 / 0.95.
pub(super) const RETURN: (i64, i64) = (20, 19);
/// The farthest `Plan` reaches, in chunks.
pub const MAX_CHUNKS: u32 = 1 << 22;

/// Clears the detail bits of a tile's cells whose chunk lies in `area`, but
/// for the chunks `kept` (seen in the world): `request_detail` asks for them
/// again.
pub(super) fn forget_detail(
    key: TileKey,
    area: [i32; 4],
    mask: &mut [u64; 4],
    kept: impl Fn((i32, i32)) -> bool,
) {
    let [ox, _, oz] = key.origin();
    let stride = key.size() / 16;
    for index in 0..256 {
        let chunk = (
            (ox + (index as i32 % 16) * stride).div_euclid(16),
            (oz + (index as i32 / 16) * stride).div_euclid(16),
        );
        let fine = TileKey {
            x: chunk.0,
            z: chunk.1,
            level: 0,
        };
        if fine.overlaps(area) && !kept(chunk) {
            mask[index / 64] &= !(1 << (index % 64));
        }
    }
}
/// The tiles over `chunk` to sample again once their source keeps it
/// (`Lod::resample_over`): those whose sample is still being taken, maybe
/// from before, and those of cells wider than a chunk sampled empty there,
/// which a chunk's own detail can't fill (`apply_detail`). The others hold
/// it once `finish_detail` applies it.
pub(super) fn resampled_over(
    ready: &FxHashMap<TileKey, Arc<TileColumns>>,
    pending: &FxHashSet<TileKey>,
    (cx, cz): (i32, i32),
) -> Vec<TileKey> {
    (1..=MAX_LEVEL)
        .filter_map(|level| {
            let size = 16 << level;
            let key = TileKey {
                x: (cx * 16).div_euclid(size),
                z: (cz * 16).div_euclid(size),
                level,
            };
            let resample = match ready.get(&key) {
                None => pending.contains(&key),
                Some(samples) => {
                    let stride = size / CELLS as i32;
                    let [ox, _, oz] = key.origin();
                    let cell = (cz * 16 - oz) / stride * CELLS as i32 + (cx * 16 - ox) / stride;
                    stride > 16
                        && (pending.contains(&key)
                            || ((cell as usize) < samples.len()
                                && samples.is_empty_column(cell as usize)))
                }
            };
            resample.then_some(key)
        })
        .collect()
}
/// [`Lod::surface`] over `ready`: the finest tile over (x, z) whose cell
/// there holds a surface; a coarser tile answers where the finer ones are
/// not sampled or sampled empty.
pub(super) fn surface_in(
    ready: &FxHashMap<TileKey, Arc<TileColumns>>,
    x: i32,
    z: i32,
) -> Option<Surface> {
    (0..=MAX_LEVEL).find_map(|level| {
        let size = 16 << level;
        let key = TileKey {
            x: x.div_euclid(size),
            z: z.div_euclid(size),
            level,
        };
        let columns = ready.get(&key).filter(|c| c.len() == CELLS * CELLS)?;
        let cell = size / CELLS as i32;
        let (cx, cz) = ((x - key.x * size) / cell, (z - key.z * size) / cell);
        columns.surface(cz as usize * CELLS + cx as usize)
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileKey {
    pub x: i32,
    pub z: i32,
    pub level: u8,
}
impl TileKey {
    pub fn size(self) -> i32 {
        16 << self.level
    }
    pub fn origin(self) -> [i32; 3] {
        [self.x * self.size(), 0, self.z * self.size()]
    }
    pub(crate) fn parent(self) -> Self {
        Self {
            x: self.x.div_euclid(2),
            z: self.z.div_euclid(2),
            level: self.level + 1,
        }
    }
    pub(super) fn children(self) -> [Self; 4] {
        std::array::from_fn(|i| Self {
            x: self.x * 2 + (i & 1) as i32,
            z: self.z * 2 + (i >> 1) as i32,
            level: self.level - 1,
        })
    }
    /// The squared horizontal distance from `camera` to the tile's nearest point.
    pub(super) fn reach(self, camera: [i32; 2]) -> i64 {
        let [x, _, z] = self.origin();
        let gap = |c: i32, lo: i32| i64::from((lo - c).max(c - lo - self.size()).max(0));
        gap(camera[0], x).pow(2) + gap(camera[1], z).pow(2)
    }
    /// Whether the tile covers any of the blocks `[x0, z0, x1, z1)`.
    pub(super) fn overlaps(self, [x0, z0, x1, z1]: [i32; 4]) -> bool {
        let [ox, _, oz] = self.origin();
        let size = self.size();
        ox < x1 && oz < z1 && ox + size > x0 && oz + size > z0
    }
    /// Whether new data for `area` drawn in cells `widths` wide changes the
    /// tile's samples: its cells are that wide, and it covers `area` or the
    /// blocks around it a cell's depth reads (a block around a chunk, the
    /// next cells' middles past one).
    pub(super) fn refreshed_by(self, area: [i32; 4], widths: (i32, i32)) -> bool {
        let cell = self.size() / CELLS as i32;
        (widths.0..=widths.1).contains(&cell) && self.overlaps(Self::around(area, cell))
    }
    pub(super) fn around([x0, z0, x1, z1]: [i32; 4], cell: i32) -> [i32; 4] {
        let m = if cell <= 16 { 1 } else { cell };
        [x0 - m, z0 - m, x1 + m, z1 + m]
    }
    pub(super) fn distance(self, camera: [i32; 2]) -> i32 {
        let [x, _, z] = self.origin();
        (x - camera[0])
            .max(camera[0] - x - self.size())
            .max(z - camera[1])
            .max(camera[1] - z - self.size())
            .max(0)
    }
}
#[derive(Default)]
pub(super) struct Plan {
    pub(super) roots: Vec<TileKey>,
    pub(super) nodes: Arc<FxHashSet<TileKey>>,
    pub(super) split: Arc<FxHashSet<TileKey>>,
    /// `nodes` by level: children (level - 1) come before their parents when
    /// selection is rebuilt, without sorting the whole set.
    pub(super) by_level: [Vec<TileKey>; MAX_LEVEL as usize + 1],
    pub(super) elevation: i32,
    pub(super) camera: [i32; 2],
    /// The squared distance within which no coarser tile stands in for
    /// missing detail (`stands_in`): the seam with the near chunks waits
    /// for its own tiles instead of showing broad boxes beside them.
    pub(super) near: i64,
    /// The squared distance within which planned tiles load before the
    /// coarse backdrop (`wanted_tiles`).
    pub(super) first: i64,
    /// Where a zoomed view asks for finer tiles and the camera's Y when it was
    /// planned ([`ZoomAim`]).
    pub(super) aim: Option<(ZoomAim, i32)>,
}
/// Chunks past the render distance where only planned tiles are drawn (two
/// past the last near chunk, `streaming::in_view_distance`), and where they
/// load first.
pub(super) const SEAM_CHUNKS: i32 = 3;
pub(super) const FIRST_CHUNKS: i32 = 4;
pub(super) struct PlanVisit<'a> {
    pub(super) camera: [i32; 2],
    pub(super) detail: i32,
    pub(super) range: i32,
    pub(super) previous: &'a Plan,
    pub(super) reduced: bool,
    pub(super) nodes: FxHashSet<TileKey>,
    pub(super) split: FxHashSet<TileKey>,
}
impl Plan {
    #[cfg(test)]
    pub(super) fn new(camera: [i32; 2], detail: i32, distance: u32) -> Self {
        Self::with_previous(camera, detail, distance, &Self::default(), 0, false, None)
    }
    /// `reduced`: Reduced far detail (`graphics::FarDetail`), each level from
    /// half the distance.
    pub(super) fn with_previous(
        camera: [i32; 2],
        detail: i32,
        distance: u32,
        previous: &Self,
        elevation: i32,
        reduced: bool,
        aim: Option<(ZoomAim, i32)>,
    ) -> Self {
        let range = distance.min(MAX_CHUNKS) as i32 * 16;
        let mut level = 0;
        while (16 << level) < range {
            level += 1;
        }
        let size = 16 << level;
        let mut result = Self {
            elevation,
            camera,
            near: i64::from((detail + SEAM_CHUNKS) * 16).pow(2),
            first: i64::from((detail + FIRST_CHUNKS) * 16).pow(2),
            aim,
            ..Self::default()
        };
        let mut visit = PlanVisit {
            camera,
            detail,
            range,
            previous,
            reduced,
            nodes: FxHashSet::default(),
            split: FxHashSet::default(),
        };
        for z in (camera[1] - range).div_euclid(size)..=(camera[1] + range).div_euclid(size) {
            for x in (camera[0] - range).div_euclid(size)..=(camera[0] + range).div_euclid(size) {
                let key = TileKey { x, z, level };
                result.roots.push(key);
                result.visit(key, &mut visit);
            }
        }
        result.nodes = Arc::new(visit.nodes);
        result.split = Arc::new(visit.split);
        result
    }
    pub(super) fn visit(&mut self, key: TileKey, state: &mut PlanVisit<'_>) {
        // The range is a circle, as the renderer's: a tile leaves it, and
        // fades out (gfx/lod.rs), as the player moves.
        if key.reach(state.camera) > i64::from(state.range) * i64::from(state.range) {
            return;
        }
        if state.nodes.insert(key) {
            self.by_level[key.level as usize].push(key);
        }
        // Keep distant cells small on screen; finest tiles retain individual
        // blocks. Reduced keeps them twice as large (a quarter of the cells).
        let held = state.previous.split.contains(&key);
        let split = if held { 10 } else { 8 };
        // Beyond the old 1024-chunk limit the cells are as large as `reduced`'s:
        // the whole world is 22 levels, not all of them worth full cells.
        let world = key.distance(state.camera) >= WORLD_START;
        // A zoomed view magnifies the tiles its cone covers, so those split
        // further; every other tile keeps the plan it would have had
        // ([`ZoomAim`]). The world-wide threshold is boosted too: the horizon is
        // where a spyglass shows the coarsest cells of all.
        let boost = match self.aim {
            Some((aim, camera_y))
                if aim.covers(key, [state.camera[0], camera_y, state.camera[1]]) =>
            {
                i64::from(aim.boost)
            }
            _ => 1,
        };
        let threshold = i64::from(key.size())
            * i64::from(if world {
                WORLD_SPLIT
            } else if state.reduced {
                split / 2
            } else {
                split
            })
            * boost;
        // The 8 to 10 band above is wide already. The ring of full detail
        // around the camera and the world-wide threshold have none: a tile
        // split last plan stays split until it is 5% past them, or it
        // flickered between two levels as the camera moved a block to and
        // fro across the line.
        let hold = |bound: i64| {
            if held {
                bound * RETURN.0 / RETURN.1
            } else {
                bound
            }
        };
        let distance = i64::from(key.distance(state.camera));
        if key.level > 0
            && (distance < hold(i64::from(state.detail) * 16 + 16)
                || distance.max(i64::from(self.elevation))
                    < if world { hold(threshold) } else { threshold })
        {
            state.split.insert(key);
            for child in key.children() {
                self.visit(child, state);
            }
        }
    }
    #[cfg(test)]
    pub(super) fn select(
        &self,
        key: TileKey,
        ready: &FxHashMap<TileKey, impl Sized>,
        out: &mut Vec<TileKey>,
    ) -> bool {
        if !self.nodes.contains(&key) {
            return true;
        }
        if self.split.contains(&key) {
            // Visit every child: a missing sibling must not hide ready detail.
            let complete = key
                .children()
                .into_iter()
                .map(|child| self.select(child, ready, out))
                .fold(true, |complete, child| complete & child);
            if complete {
                return true;
            }
            if ready.contains_key(&key) && self.stands_in(key) {
                // Its mesh is clipped around every selected finer tile.
                out.push(key);
                return true;
            }
            false
        } else if ready.contains_key(&key) {
            out.push(key);
            true
        } else {
            false
        }
    }
    /// Whether a split tile may draw for its missing children: only away
    /// from the near chunks, where its cells are small on screen.
    pub(super) fn stands_in(&self, key: TileKey) -> bool {
        key.reach(self.camera) >= self.near
    }
    /// The coarse tile sampled to cover `leaf` while it loads: two levels
    /// up (16 times fewer tiles, each as cheap as a leaf to sample), one
    /// where that would reach the seam, none beside it.
    pub(super) fn backdrop(&self, leaf: TileKey) -> Option<TileKey> {
        let mut backdrop = None;
        let mut key = leaf;
        for _ in 0..2 {
            key = key.parent();
            if !self.nodes.contains(&key) || !self.stands_in(key) {
                break;
            }
            backdrop = Some(key);
        }
        backdrop
    }
    /// The finest planned leaf tile covering chunk column `(x, z)`, or `None`
    /// if the column is outside the far plan (including under a split node
    /// whose child there is out of range).
    pub(super) fn planned_leaf(&self, (x, z): (i32, i32)) -> Option<TileKey> {
        (0..=MAX_LEVEL)
            .map(|level| TileKey {
                x: (x * 16).div_euclid(16 << level),
                z: (z * 16).div_euclid(16 << level),
                level,
            })
            .find(|key| self.nodes.contains(key))
            .filter(|key| !self.split.contains(key))
    }
    /// Whether chunk column `column` lies under a planned leaf tile that can
    /// consume a chunk summary (levels `0..=4`, where cell width is at most a
    /// chunk).
    pub(super) fn needs_summary(&self, column: (i32, i32)) -> bool {
        self.planned_leaf(column).is_some_and(|key| key.level <= 4)
    }
    /// Whether chunk column (x, z) is drawn by the tile planned there (ready;
    /// at level 0, also `filled`) rather than by a coarser ancestor standing
    /// in for it, or is past the far terrain.
    pub(super) fn replaces(
        &self,
        column: (i32, i32),
        ready: &FxHashMap<TileKey, impl Sized>,
        filled: impl Fn(TileKey) -> bool,
    ) -> bool {
        let Some(key) = self.planned_leaf(column) else {
            return true;
        };
        ready.contains_key(&key) && (key.level > 0 || filled(key))
    }
}
/// The tiles to sample, `Wanted`'s order best first. First the planned
/// tiles at the seam with the near chunks, nearest first: coarse tiles
/// there cost a far tile's work for broad boxes that fine tiles replace
/// moments later. Then a coarse backdrop (`Plan::backdrop`) out to the
/// horizon, then every other planned tile nearest first, each replacing its
/// part of the backdrop: the horizon fills in early and sharpens from the
/// player outward, whichever way they look.
/// A tile `ready` and `stale` (`Lod::refresh`) is wanted again, its old
/// samples drawn meanwhile: it needs no backdrop.
pub(super) fn wanted_tiles(
    plan: &Plan,
    ready: &FxHashMap<TileKey, impl Sized>,
    stale: &FxHashSet<TileKey>,
    camera: [i32; 2],
) -> impl Iterator<Item = Wanted> {
    let sampled = |key: &TileKey| ready.contains_key(key) && !stale.contains(key);
    let wanted = |class, key: TileKey| Wanted {
        class,
        distance: i64::from(key.distance(camera)),
        x: key.x,
        z: key.z,
        level: key.level,
    };
    let mut backdrop = FxHashSet::default();
    let mut tiles: Vec<_> = plan
        .nodes
        .iter()
        .filter(|key| !plan.split.contains(key) && !sampled(key))
        .map(|&key| {
            if !ready.contains_key(&key)
                && let Some(coarse) = plan.backdrop(key)
                && !sampled(&coarse)
            {
                backdrop.insert(coarse);
            }
            let first = key.reach(camera) < plan.first;
            wanted(if first { SEAM } else { REST }, key)
        })
        .collect();
    tiles.extend(backdrop.into_iter().map(|key| wanted(BACKDROP, key)));
    tiles.into_iter()
}
/// `Wanted::class`es, best first.
pub(super) const SEAM: u8 = 0;
pub(super) const BACKDROP: u8 = 1;
pub(super) const REST: u8 = 2;

/// The columns of a tile's `detail_masks` entry that have their detail.
pub(super) fn detail_count(mask: &[u64; 4]) -> usize {
    mask.iter().map(|bits| bits.count_ones() as usize).sum()
}

/// Whether `key` overlaps any chunk column in `covered`, rejecting tiles
/// outside `bounds` in O(1) and probing the intersected chunk rectangle when
/// smaller than `covered`.
pub(super) fn tile_overlaps_covered(
    key: TileKey,
    covered: &FxHashSet<(i32, i32)>,
    bounds: Option<[i32; 4]>,
) -> bool {
    if covered.is_empty() {
        return false;
    }
    let [ox, _, oz] = key.origin();
    let size = key.size();
    if let Some([bx0, bz0, bx1, bz1]) = bounds {
        if !(ox < bx1 && oz < bz1 && ox + size > bx0 && oz + size > bz0) {
            return false;
        }
        let cx0 = ox.max(bx0).div_euclid(16);
        let cz0 = oz.max(bz0).div_euclid(16);
        let cx1 = ((ox + size).min(bx1) - 1).div_euclid(16) + 1;
        let cz1 = ((oz + size).min(bz1) - 1).div_euclid(16) + 1;
        let area = i64::from(cx1 - cx0) * i64::from(cz1 - cz0);
        if area <= covered.len() as i64 {
            for cz in cz0..cz1 {
                for cx in cx0..cx1 {
                    if covered.contains(&(cx, cz)) {
                        return true;
                    }
                }
            }
            return false;
        }
    }
    covered.iter().any(|&(cx, cz)| {
        let x = cx * 16;
        let z = cz * 16;
        x < ox + size && x + 16 > ox && z < oz + size && z + 16 > oz
    })
}
/// Fine retiring stand-ins need actual column detail before `Plan::replaces`
/// can release their normal meshes. The caller keeps the usual detail-request
/// budget and waits for the replacement mesh before changing cutout.
/// `summarizing`: columns whose own summary is on its way, which completes
/// their detail without a request.
pub(super) fn retiring_detail<'a>(
    plan: &'a Plan,
    retiring: &'a FxHashSet<(i32, i32)>,
    summarizing: impl Fn((i32, i32)) -> bool + 'a,
    masks: &'a FxHashMap<TileKey, [u64; 4]>,
) -> impl Iterator<Item = TileKey> + 'a {
    retiring.iter().filter_map(move |&(x, z)| {
        let key = TileKey { x, z, level: 0 };
        (plan.nodes.contains(&key)
            && masks.get(&key) != Some(&[u64::MAX; 4])
            && !summarizing((x, z)))
        .then_some(key)
    })
}
