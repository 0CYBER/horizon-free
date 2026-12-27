//! Ore placement with ordered replacement rules and air-exposure checks.
use super::{
    DecodeError, Object,
    block_feature::{BlockReplacements, FeatureBlockBindings, decode_targets},
    density::identifier,
    feature::{FeatureError, FeatureWorld},
    feature_graph::FeatureExecutionError,
    int_range, number_text,
    placement::PlacementContext,
    required,
};
use crate::heightmap::HeightmapType;
use crate::registry::BlockStateId;
use horizon_core::{
    geometry::Direction,
    jmath::{ceil_i32, floor_i32, floor_i32_in_range, floor_i64},
    random::{LegacyRandom, RandomSource},
};

#[derive(Clone, Debug)]
pub struct ScatteredOreFeature {
    targets: BlockReplacements,
    size: i32,
    discard: f32,
    air: [BlockStateId; 3],
}
impl ScatteredOreFeature {
    pub fn from_json(json: &str, bindings: &FeatureBlockBindings<'_>) -> Result<Self, DecodeError> {
        Self::decode(json, bindings, 0, &mut 65536)
    }
    pub(crate) fn decode(
        json: &str,
        bindings: &FeatureBlockBindings<'_>,
        depth: usize,
        remaining: &mut usize,
    ) -> Result<Self, DecodeError> {
        let object: Object = serde_json::from_str(json)?;
        let kind = identifier(&serde_json::from_str::<String>(
            required(&object, "type")?.get(),
        )?)?;
        if kind != "minecraft:scattered_ore" {
            return Err(DecodeError::Field("scattered ore type"));
        }
        let targets = decode_targets(&object, bindings, depth, remaining)?;
        let size = int_range(required(&object, "size")?, "ore size", 0, 64)?;
        let discard: f32 = number_text(required(&object, "discard_chance_on_air_exposure")?)?
            .parse()
            .map_err(|_| DecodeError::Field("ore air exposure"))?;
        if !(0.0..=1.0).contains(&discard) || discard.is_sign_negative() {
            return Err(DecodeError::Field("ore air exposure"));
        }
        Ok(Self {
            targets,
            size,
            discard,
            air: bindings.air,
        })
    }
    pub fn place<W: FeatureWorld>(
        &self,
        world: &mut W,
        random: &mut impl RandomSource,
        origin: [i32; 3],
    ) -> Result<bool, FeatureError<W::Error>> {
        let count = random
            .next_int_bound(self.size + 1)
            .map_err(FeatureError::Random)?;
        for attempt in 0..count {
            let spread = attempt.min(7) as f32;
            let position = origin.map(|component| {
                let offset = (random.next_float() - random.next_float()) * spread;
                // Widen before adding 0.5 so a float just below a tie cannot
                // round up during addition. Values are bounded by +/-7.
                let offset = (f64::from(offset) + 0.5).floor() as i32;
                component.wrapping_add(offset)
            });
            let current = world.block(position).map_err(FeatureError::World)?;
            for (rule, state) in &self.targets {
                if !rule.test(current, position, random) {
                    continue;
                }
                let skip_air = self.discard <= 0.0
                    || (self.discard < 1.0 && random.next_float() >= self.discard);
                if !skip_air {
                    let mut exposed = false;
                    for direction in Direction::ALL {
                        let delta = direction.normal();
                        let neighbor = std::array::from_fn(|i| position[i].wrapping_add(delta[i]));
                        if self
                            .air
                            .contains(&world.block(neighbor).map_err(FeatureError::World)?)
                        {
                            exposed = true;
                            break;
                        }
                    }
                    if exposed {
                        // 26.4 `AbstractOreFeature.checkAirExposure`: the
                        // first matching target decides the attempt, so an
                        // air-exposed match ends it instead of falling
                        // through to later targets.
                        break;
                    }
                }
                world
                    .set_block(position, *state, 2)
                    .map_err(FeatureError::World)?;
                break;
            }
        }
        Ok(true)
    }
}

/// Vanilla `minecraft:ore`: an interpolated chain of spheres written straight
/// into chunk sections (BulkSectionAccess), bypassing block update effects.
#[derive(Clone, Debug)]
pub struct OreFeature {
    targets: BlockReplacements,
    size: i32,
    discard: f32,
    air: [BlockStateId; 3],
    /// When no target rule draws from the random source (and there are at
    /// most 32 targets): every Y range the rules test. Which targets match
    /// is then a function of the state and the ranges holding Y.
    heights: Option<Vec<(i32, i32)>>,
    /// Whether a block's state alone decides what it becomes, and air neither changes nor is
    /// placed: whole rows are then replaced at once.
    by_state: bool,
}
impl OreFeature {
    pub fn from_json(json: &str, bindings: &FeatureBlockBindings<'_>) -> Result<Self, DecodeError> {
        Self::decode(json, bindings, 0, &mut 65536)
    }
    pub(crate) fn decode(
        json: &str,
        bindings: &FeatureBlockBindings<'_>,
        depth: usize,
        remaining: &mut usize,
    ) -> Result<Self, DecodeError> {
        let object: Object = serde_json::from_str(json)?;
        let kind = identifier(&serde_json::from_str::<String>(
            required(&object, "type")?.get(),
        )?)?;
        if kind != "minecraft:ore" {
            return Err(DecodeError::Field("ore type"));
        }
        let targets = decode_targets(&object, bindings, depth, remaining)?;
        let size = int_range(required(&object, "size")?, "ore size", 0, 64)?;
        let discard: f32 = number_text(required(&object, "discard_chance_on_air_exposure")?)?
            .parse()
            .map_err(|_| DecodeError::Field("ore air exposure"))?;
        if !(0.0..=1.0).contains(&discard) || discard.is_sign_negative() {
            return Err(DecodeError::Field("ore air exposure"));
        }
        let mut heights = Vec::new();
        let pure = targets
            .iter()
            .try_for_each(|(rule, _)| rule.pure_heights(&mut heights));
        let heights =
            (pure.is_some() && targets.len() <= 32 && heights.len() <= 64).then_some(heights);
        let mut ore = Self {
            targets,
            size,
            discard,
            air: bindings.air,
            heights,
            by_state: false,
        };
        // The rules draw nothing then.
        let random = &mut LegacyRandom::new(0);
        ore.by_state = ore.discard <= 0.0
            && ore.heights.as_ref().is_some_and(Vec::is_empty)
            && (ore.air.iter()).all(|&air| ore.matching(air, [0; 3], random) == 0)
            && ore.targets.iter().all(|(_, to)| !ore.air.contains(to));
        Ok(ore)
    }
    pub fn place<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        random: &mut impl RandomSource,
        origin: [i32; 3],
    ) -> Result<bool, FeatureExecutionError<W::Error>> {
        let dir = random.next_float() * std::f32::consts::PI;
        let spread_xy = self.size as f32 / 8.0;
        let max_radius = ((self.size as f32 / 16.0 * 2.0 + 1.0) / 2.0).ceil() as i32;
        let (ox, oz) = (f64::from(origin[0]), f64::from(origin[2]));
        let spread = f64::from(spread_xy);
        // The blob's ends, needed only once a column under it is found
        // (most attempts high in To The Max's tall range find none).
        let ends = || {
            let (sin, cos) = (
                horizon_core::jmath::sin(f64::from(dir)),
                horizon_core::jmath::cos(f64::from(dir)),
            );
            [
                ox + sin * spread,
                ox - sin * spread,
                oz + cos * spread,
                oz - cos * spread,
            ]
        };
        let y0 = f64::from(
            origin[1]
                .wrapping_add(random.next_int_bound(3)?)
                .wrapping_sub(2),
        );
        let y1 = f64::from(
            origin[1]
                .wrapping_add(random.next_int_bound(3)?)
                .wrapping_sub(2),
        );
        let spread_ceil = spread.ceil() as i32;
        let x_start = origin[0].wrapping_sub(spread_ceil).wrapping_sub(max_radius);
        let y_start = origin[1].wrapping_sub(2).wrapping_sub(max_radius);
        let z_start = origin[2].wrapping_sub(spread_ceil).wrapping_sub(max_radius);
        let size_xz = 2 * (spread_ceil + max_radius);
        if let Some(found) = world
            .any_height_at_least(
                HeightmapType::OceanFloorWg,
                [x_start, z_start],
                size_xz,
                y_start,
            )
            .map_err(FeatureExecutionError::Query)?
        {
            return match found {
                true => self.do_place(world, random, ends(), [y0, y1], x_start, z_start, size_xz),
                false => Ok(false),
            };
        }
        for x in 0..size_xz {
            for z in 0..size_xz {
                let (px, pz) = (x_start.wrapping_add(x), z_start.wrapping_add(z));
                let floor = world
                    .height(HeightmapType::OceanFloorWg, px, pz)
                    .map_err(FeatureExecutionError::Query)?;
                if y_start <= floor {
                    return self.do_place(
                        world,
                        random,
                        ends(),
                        [y0, y1],
                        x_start,
                        z_start,
                        size_xz,
                    );
                }
            }
        }
        Ok(false)
    }
    fn do_place<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        random: &mut impl RandomSource,
        [x0, x1, z0, z1]: [f64; 4],
        [y0, y1]: [f64; 2],
        x_start: i32,
        z_start: i32,
        size_xz: i32,
    ) -> Result<bool, FeatureExecutionError<W::Error>> {
        let size = self.size as usize;
        // The decoder bounds the number of spheres at 64.
        let mut data_stack = [[0f64; 4]; 64];
        let data = &mut data_stack[..size];
        let mut max_radius = 0.0f64;
        for (i, entry) in data.iter_mut().enumerate() {
            let step = i as f32 / self.size as f32;
            let step64 = f64::from(step);
            let xx = x0 + step64 * (x1 - x0);
            let yy = y0 + step64 * (y1 - y0);
            let zz = z0 + step64 * (z1 - z0);
            let ss = random.next_double() * f64::from(self.size) / 16.0;
            let sine = horizon_core::geometry::trig::sin(f64::from(std::f32::consts::PI * step));
            let r = (f64::from(sine + 1.0) * ss + 1.0) / 2.0;
            if r > max_radius {
                max_radius = r;
            }
            *entry = [xx, yy, zz, r];
        }
        // 26.4 approximates each pair's centre distance as the index gap
        // times the whole segment length over the sphere count, instead of
        // measuring between the lerped centres.
        let segment = if size == 0 {
            0.0
        } else {
            let dx = x1 - x0;
            let dy = y1 - y0;
            let dz = z1 - z0;
            (dx * dx + dy * dy + dz * dz).sqrt() / self.size as f64
        };
        for i1 in 0..size.saturating_sub(1) {
            if data[i1][3] <= 0.0 {
                continue;
            }
            let r1 = data[i1][3];
            for i2 in i1 + 1..size {
                if data[i2][3] <= 0.0 {
                    continue;
                }
                let d = (i2 - i1) as f64 * segment;
                let dr = r1 - data[i2][3];
                if dr * dr > d * d {
                    if dr > 0.0 {
                        data[i2][3] = -1.0;
                    } else {
                        data[i1][3] = -1.0;
                        break;
                    }
                }
                if d > max_radius {
                    break;
                }
            }
        }
        // 26.4 first reduces every surviving sphere to a per-column Y
        // interval (the sqrt/floor/ceil form below), then tests every cell
        // in those intervals through one bulk section access: cells in the
        // gaps between spheres of a column are tested too, and the first
        // target whose rule matches decides the cell (placed, or skipped
        // when its air check fails).
        let level_min = world.min_y().map_err(FeatureExecutionError::Query)?;
        let level_max = world.max_y().map_err(FeatureExecutionError::Query)?;
        let x_bound = x_start.wrapping_add(size_xz).wrapping_sub(1);
        let z_bound = z_start.wrapping_add(size_xz).wrapping_sub(1);
        let cells_xz = (size_xz as usize)
            .checked_mul(size_xz as usize)
            .ok_or(FeatureExecutionError::WorkLimit)?;
        // The metal ores' blobs fit the stack; the large ones (dirt, granite)
        // pay for one allocation.
        let mut stack = [NO_CELLS; 128];
        let mut heap;
        let tested: &mut [(i32, i32)] = if cells_xz <= stack.len() {
            &mut stack[..cells_xz]
        } else {
            heap = vec![NO_CELLS; cells_xz];
            &mut heap
        };
        let overall = tested_columns(
            data,
            [x_start, z_start],
            [x_bound, z_bound],
            size_xz,
            [level_min, level_max],
            tested,
        )
        .ok_or(FeatureExecutionError::InvalidState)?;
        let mut placed = 0;
        let mut matches = TargetMemo::default();
        if self.by_state
            && let Some((low, rows, height)) = marked_rows(tested, size_xz)
        {
            let mut choose = |state| {
                let matched = matches.get(state, 0, || self.matching(state, [0; 3], random));
                let (_, target) = self.targets.get(matched.trailing_zeros() as usize)?;
                Some(*target)
            };
            if let Some(replaced) = world
                .replace_section_rows([x_start, low, z_start], &rows[..height], &mut choose)
                .map_err(FeatureExecutionError::Query)?
            {
                return Ok(replaced);
            }
        }
        let mut column = [BlockStateId(0); MAX_COLUMN];
        for x_off in overall[0]..=overall[1] {
            let x = x_start.wrapping_add(x_off);
            for z_off in overall[2]..=overall[3] {
                let index = ((x_off).wrapping_mul(size_xz).wrapping_add(z_off)) as usize;
                let (lo, hi) = tested[index];
                if lo == i32::MAX {
                    continue;
                }
                let z = z_start.wrapping_add(z_off);
                let can_write = world
                    .ensure_can_write([x, lo, z])
                    .map_err(FeatureExecutionError::Query)?
                    && (lo == hi
                        || world
                            .ensure_can_write([x, hi, z])
                            .map_err(FeatureExecutionError::Query)?);
                // The writes below never change what a column read this way
                // holds further up.
                let states = match column.get_mut(..=(hi - lo) as usize) {
                    Some(states) if can_write => world
                        .section_column([x, lo, z], states)
                        .map_err(FeatureExecutionError::Query)?
                        .then_some(&*states),
                    _ => None,
                };
                // Nothing here depends on Y, draws or reads a neighbour, so
                // equal blocks in a row share one test and one write.
                if let (Some(states), Some([])) = (states, self.heights.as_deref())
                    && self.discard <= 0.0
                {
                    let mut y = lo;
                    for run in states.chunk_by(|a, b| a == b) {
                        let (p, len, state) = ([x, y, z], run.len() as i32, run[0]);
                        y += len;
                        let matched = matches.get(state, 0, || self.matching(state, p, random));
                        let first = matched.trailing_zeros() as usize;
                        if let Some((_, target)) = self.targets.get(first) {
                            world
                                .set_section_run(p, len, state, *target)
                                .map_err(FeatureExecutionError::Query)?;
                            placed += len;
                        }
                    }
                    continue;
                }
                for y in lo..=hi {
                    let p = [x, y, z];
                    if !can_write
                        && !world
                            .ensure_can_write(p)
                            .map_err(FeatureExecutionError::Query)?
                    {
                        continue;
                    }
                    let state = match states {
                        Some(states) => states[(y - lo) as usize],
                        None => match world
                            .section_block(p)
                            .map_err(FeatureExecutionError::Query)?
                        {
                            Some(state) => state,
                            None => continue,
                        },
                    };
                    let matched = match &self.heights {
                        Some(heights) => {
                            let ranges =
                                heights.iter().enumerate().fold(0u64, |m, (i, &(lo, hi))| {
                                    m | u64::from(lo <= p[1] && p[1] <= hi) << i
                                });
                            matches.get(state, ranges, || self.matching(state, p, random))
                        }
                        None => u32::MAX,
                    };
                    for (i, (rule, target)) in self.targets.iter().enumerate() {
                        if self.heights.is_some() {
                            if matched >> i & 1 == 0 {
                                continue;
                            }
                        } else if !rule.test(state, p, random) {
                            continue;
                        }
                        if skip_air_check(random, self.discard) {
                            world
                                .set_section_block(p, *target)
                                .map_err(FeatureExecutionError::Query)?;
                            placed += 1;
                        } else {
                            let mut exposed = false;
                            for direction in Direction::ALL {
                                let n = direction.normal();
                                let q = std::array::from_fn(|i| p[i].wrapping_add(n[i]));
                                let neighbor = world
                                    .section_block(q)
                                    .map_err(FeatureExecutionError::Query)?
                                    .unwrap_or(self.air[0]);
                                if self.air.contains(&neighbor) {
                                    exposed = true;
                                    break;
                                }
                            }
                            if !exposed {
                                world
                                    .set_section_block(p, *target)
                                    .map_err(FeatureExecutionError::Query)?;
                                placed += 1;
                            }
                        }
                        break;
                    }
                }
            }
        }
        Ok(placed > 0)
    }
    /// The targets whose rule matches, one bit each.
    fn matching(
        &self,
        state: BlockStateId,
        position: [i32; 3],
        random: &mut impl RandomSource,
    ) -> u32 {
        self.targets
            .iter()
            .enumerate()
            .fold(0u32, |m, (i, (rule, _))| {
                m | u32::from(rule.test(state, position, random)) << i
            })
    }
}
/// The cells of `tested`, `size_xz` columns a side: the lowest Y, a row of X bits per Y from
/// there and Z, and how many Y they span. None when there are none or they don't fit.
fn marked_rows(tested: &[(i32, i32)], size_xz: i32) -> Option<(i32, [[u32; 32]; 16], usize)> {
    let low = tested.iter().map(|&(lo, _)| lo).min()?;
    let high = tested.iter().map(|&(_, hi)| hi).max()?;
    if low > high || high.wrapping_sub(low) as u32 >= 16 || size_xz > 32 {
        return None;
    }
    let mut rows = [[0u32; 32]; 16];
    for (x, column) in tested.chunks_exact(size_xz as usize).enumerate() {
        for (z, &(lo, hi)) in column.iter().enumerate() {
            if lo <= hi {
                for layer in &mut rows[(lo - low) as usize..=(hi - low) as usize] {
                    layer[z] |= 1 << x;
                }
            }
        }
    }
    Some((low, rows, (high - low + 1) as usize))
}
/// Columns up to this height are read at once (`section_column`). A blob of
/// the greatest size, 64, is lower: its ends lie at most two blocks apart in Y
/// and its spheres' radii stay below five.
const MAX_COLUMN: usize = 16;
/// The Y interval of a column no sphere reaches.
const NO_CELLS: (i32, i32) = (i32::MAX, i32::MIN);
/// Widens each column's Y interval in `tested` (X-major, `size_xz` a side from
/// `start`) to every surviving sphere's cells there: with
/// `dy = sqrt(r^2 - dx^2 - dz^2)` over cell-centre offsets, the cells whose
/// centre offset lies strictly inside `dy`, via `floor(cy - 0.5 - dy) + 1` to
/// `ceil(cy - 0.5 + dy) - 1`, clamped to the level height. Returns the X and Z offsets
/// the spheres' boxes span, or None for an empty box (`sphere_box`).
fn tested_columns(
    spheres: &[[f64; 4]],
    [x_start, z_start]: [i32; 2],
    [x_bound, z_bound]: [i32; 2],
    size_xz: i32,
    [level_min, level_max]: [i32; 2],
    tested: &mut [(i32, i32)],
) -> Option<[i32; 4]> {
    let mut overall = [size_xz, -1, size_xz, -1];
    for &sphere in spheres {
        if sphere[3] < 0.0 {
            continue;
        }
        let (x_lo, x_hi, z_lo, z_hi) = sphere_box(sphere, x_start, z_start, x_bound, z_bound)?;
        overall[0] = overall[0].min(x_lo.wrapping_sub(x_start));
        overall[1] = overall[1].max(x_hi.wrapping_sub(x_start));
        overall[2] = overall[2].min(z_lo.wrapping_sub(z_start));
        overall[3] = overall[3].max(z_hi.wrapping_sub(z_start));
        let [cx, cy, cz, r] = sphere;
        // Every bound below lies in the range of the cheap floor.
        let near = cy.abs() + r < 1.0e9;
        for x in x_lo..=x_hi {
            let dx = f64::from(x) + 0.5 - cx;
            let rem_x = r * r - dx * dx;
            if rem_x <= 0.0 {
                continue;
            }
            let row = x.wrapping_sub(x_start).wrapping_mul(size_xz);
            let first = row.wrapping_add(z_lo.wrapping_sub(z_start)) as usize;
            for (z, (lo, hi)) in (z_lo..=z_hi).zip(&mut tested[first..]) {
                let dz = f64::from(z) + 0.5 - cz;
                let rem_xz = rem_x - dz * dz;
                if rem_xz <= 0.0 {
                    continue;
                }
                let dy = rem_xz.sqrt();
                let (low, high) = (cy - 0.5 - dy, cy - 0.5 + dy);
                // Not `f64::floor`/`ceil`: libm calls on a baseline x86-64
                // build, two per column of every sphere.
                let (floor, ceil) = if near {
                    (floor_i32_in_range(low), -floor_i32_in_range(-high))
                } else {
                    (floor_i32(low), ceil_i32(high))
                };
                let y_lo = floor.wrapping_add(1).max(level_min);
                let y_hi = ceil.wrapping_sub(1).min(level_max);
                if y_lo <= y_hi {
                    *lo = y_lo.min(*lo);
                    *hi = y_hi.max(*hi);
                }
            }
        }
    }
    Some(overall)
}
/// The clamped box `doPlace` scans for one sphere `[x, y, z, r]`: the
/// floored centre-minus-radius corner raised to the blob start, and the
/// floored centre-plus-radius corner clamped into it (Java
/// `Math.clamp(long, int, int)`, which throws on an inverted range; here an
/// empty box is an invalid state). Returns `(x_lo, x_hi, z_lo, z_hi)`.
fn sphere_box(
    [cx, _, cz, r]: [f64; 4],
    x_start: i32,
    z_start: i32,
    x_bound: i32,
    z_bound: i32,
) -> Option<(i32, i32, i32, i32)> {
    let x_lo = floor_i32(cx - r).max(x_start);
    let z_lo = floor_i32(cz - r).max(z_start);
    if x_lo > x_bound || z_lo > z_bound {
        return None;
    }
    let clamp = |value: f64, min: i32, max: i32| -> i32 {
        let value = floor_i64(value);
        if value < min as i64 {
            min
        } else if value > max as i64 {
            max
        } else {
            value as i32
        }
    };
    Some((
        x_lo,
        clamp(cx + r, x_lo, x_bound),
        z_lo,
        clamp(cz + r, z_lo, z_bound),
    ))
}

/// Recent (state, Y ranges) -> matching targets of a pure-rule ore.
#[derive(Default)]
struct TargetMemo {
    entries: [(u32, u64, u32); 8],
    len: usize,
    next: usize,
    /// The last answered (state, ranges): a Z run asks for it again per cell.
    last: Option<(u32, u64, u32)>,
}
impl TargetMemo {
    fn get(&mut self, state: BlockStateId, ranges: u64, compute: impl FnOnce() -> u32) -> u32 {
        let key = (state.0, ranges);
        if let Some((s, r, v)) = self.last
            && (s, r) == key
        {
            return v;
        }
        if let Some(e) = self.entries[..self.len].iter().find(|e| (e.0, e.1) == key) {
            self.last = Some((key.0, key.1, e.2));
            return e.2;
        }
        let value = compute();
        self.entries[self.next] = (key.0, key.1, value);
        self.next = (self.next + 1) % self.entries.len();
        self.len = (self.len + 1).min(self.entries.len());
        self.last = Some((key.0, key.1, value));
        value
    }
}
fn skip_air_check(random: &mut impl RandomSource, discard: f32) -> bool {
    if discard <= 0.0 {
        true
    } else if discard >= 1.0 {
        false
    } else {
        random.next_float() >= discard
    }
}

#[cfg(test)]
mod tests {
    use super::{NO_CELLS, ceil_i32, floor_i32, sphere_box, tested_columns};

    /// The Y interval `doPlace` derives for one sphere `[cx, cy, cz, r]` at
    /// column `(x, z)`, or None when the column misses the sphere: with
    /// `dy = sqrt(r^2 - dx^2 - dz^2)` over cell-centre offsets, the cells whose
    /// centre offset lies strictly inside `dy`, via `floor(cy - 0.5 - dy) + 1`
    /// to `ceil(cy - 0.5 + dy) - 1`, clamped to the level height.
    fn sphere_column_range(
        [cx, cy, cz, r]: [f64; 4],
        x: i32,
        z: i32,
        level_min: i32,
        level_max: i32,
    ) -> Option<(i32, i32)> {
        let dx = f64::from(x) + 0.5 - cx;
        let rem_x = r * r - dx * dx;
        if rem_x <= 0.0 {
            return None;
        }
        let dz = f64::from(z) + 0.5 - cz;
        let rem_xz = rem_x - dz * dz;
        if rem_xz <= 0.0 {
            return None;
        }
        let dy = rem_xz.sqrt();
        let y_lo = floor_i32(cy - 0.5 - dy).wrapping_add(1).max(level_min);
        let y_hi = ceil_i32(cy - 0.5 + dy).wrapping_sub(1).min(level_max);
        (y_lo <= y_hi).then_some((y_lo, y_hi))
    }

    /// The interval table holds, for every column, the lowest and the highest
    /// cell of the spheres over it, and the spans their boxes cover; dropped
    /// spheres (negative radius) count for neither, and a sphere past the
    /// square is refused.
    #[test]
    fn tested_columns_hold_each_columns_extremes() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut unit = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1_u64 << 53) as f64
        };
        let mut filled = 0usize;
        for round in 0..2_000 {
            let size = [4, 8, 10, 16, 26][round % 5];
            let start = [-37 + round as i32 % 60, 11 - round as i32 % 45];
            let bound = start.map(|s| s + size - 1);
            // Heights whole and half blocks apart, and past both ends of i32.
            let height: f64 = [0.0, 0.0, 70.5, -1.5e9, 3.0e9, -3.0e9, 2_147_483_647.0][round % 7];
            let level = match height.abs() < 1.0e9 {
                true => [[-64, 319], [0, 3]][round % 2],
                false => [i32::MIN, i32::MAX],
            };
            let spheres: Vec<[f64; 4]> = (0..round % 9)
                .map(|_| {
                    let dropped = unit() < 0.2;
                    let radius = 0.5 + unit() * 4.0;
                    [
                        f64::from(start[0]) + unit() * f64::from(size),
                        height + [unit() * 12.0 - 4.0, (unit() * 8.0).floor() / 2.0][round % 2],
                        f64::from(start[1]) + unit() * f64::from(size),
                        if dropped { -1.0 } else { radius },
                    ]
                })
                .collect();
            let mut tested = vec![NO_CELLS; (size * size) as usize];
            let overall = tested_columns(&spheres, start, bound, size, level, &mut tested);
            let boxes: Vec<_> = spheres
                .iter()
                .filter(|s| s[3] >= 0.0)
                .map(|&s| {
                    let b = sphere_box(s, start[0], start[1], bound[0], bound[1]).unwrap();
                    (s, b)
                })
                .collect();
            let low = |v: Vec<i32>, from: i32| v.into_iter().min().map_or(size, |v| v - from);
            let high = |v: Vec<i32>, from: i32| v.into_iter().max().map_or(-1, |v| v - from);
            assert_eq!(
                overall,
                Some([
                    low(boxes.iter().map(|(_, b)| b.0).collect(), start[0]),
                    high(boxes.iter().map(|(_, b)| b.1).collect(), start[0]),
                    low(boxes.iter().map(|(_, b)| b.2).collect(), start[1]),
                    high(boxes.iter().map(|(_, b)| b.3).collect(), start[1]),
                ])
            );
            for x in 0..size {
                for z in 0..size {
                    let (px, pz) = (start[0] + x, start[1] + z);
                    let ranges: Vec<(i32, i32)> = boxes
                        .iter()
                        .filter(|(_, b)| (b.0..=b.1).contains(&px) && (b.2..=b.3).contains(&pz))
                        .filter_map(|&(s, _)| sphere_column_range(s, px, pz, level[0], level[1]))
                        .collect();
                    let expected = (
                        ranges.iter().map(|r| r.0).min().unwrap_or(i32::MAX),
                        ranges.iter().map(|r| r.1).max().unwrap_or(i32::MIN),
                    );
                    assert_eq!(tested[(x * size + z) as usize], expected, "{px} {pz}");
                    filled += usize::from(!ranges.is_empty());
                }
            }
        }
        assert!(filled > 10_000, "only {filled} columns");
        let mut tested = [NO_CELLS; 16];
        let outside = [[9.0, 0.0, 1.0, 1.0]];
        assert_eq!(
            tested_columns(&outside, [0, 0], [3, 3], 4, [0, 9], &mut tested),
            None
        );
    }

    /// The derived Y interval of a sphere column holds exactly the cells
    /// whose centre offset squared sums below r^2 (away from the boundary,
    /// where the sqrt/floor/ceil derivation and the direct sum can round
    /// differently), for random spheres.
    #[test]
    fn sphere_column_range_matches_the_sphere_equation() {
        // SplitMix64: any fixed spread of spheres will do.
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut unit = move || {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) >> 11) as f64 / (1_u64 << 53) as f64
        };
        let mut checked = 0usize;
        for _ in 0..20_000 {
            let r = 0.5 + unit() * 4.0;
            let sphere = [
                unit() * 40.0 - 20.0,
                unit() * 40.0 - 20.0,
                unit() * 40.0 - 20.0,
                r,
            ];
            let [cx, cy, cz] = [sphere[0], sphere[1], sphere[2]];
            for x in (cx - r - 1.0).floor() as i32..=(cx + r + 1.0).ceil() as i32 {
                for z in (cz - r - 1.0).floor() as i32..=(cz + r + 1.0).ceil() as i32 {
                    let range = sphere_column_range(sphere, x, z, i32::MIN / 2, i32::MAX / 2);
                    let dx = f64::from(x) + 0.5 - cx;
                    let dz = f64::from(z) + 0.5 - cz;
                    for y in (cy - r - 1.0).floor() as i32..=(cy + r + 1.0).ceil() as i32 {
                        let dy = f64::from(y) + 0.5 - cy;
                        let sum = dx * dx + dy * dy + dz * dz;
                        if (sum - r * r).abs() < 1e-9 {
                            continue;
                        }
                        let inside = sum < r * r;
                        let in_range = range.is_some_and(|(lo, hi)| y >= lo && y <= hi);
                        assert_eq!(in_range, inside, "sphere {sphere:?} cell ({x}, {y}, {z})");
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 100_000, "only {checked} cells");
    }
}

#[cfg(test)]
mod section_column_tests {
    use super::super::{
        anchor::WorldGenerationContext,
        feature_region::{RegionError, TerrainRegion},
        placement::PlacementQueryError,
        terrain::{TerrainBlockStates, TerrainChunk},
    };
    use super::*;
    use crate::{heightmap::HeightmapState, registry::BlockRegistry};
    use horizon_core::{nbt::Tag, position::ChunkPos, random::LegacyRandom};
    use std::collections::BTreeSet;

    const NAMES: [&str; 6] = [
        "minecraft:air",
        "minecraft:cave_air",
        "minecraft:void_air",
        "minecraft:stone",
        "minecraft:dirt",
        "minecraft:iron_ore",
    ];
    const CAVE_AIR: BlockStateId = BlockStateId(1);
    const STONE: BlockStateId = BlockStateId(3);
    const DIRT: BlockStateId = BlockStateId(4);

    #[derive(Clone, Copy)]
    struct State(u32);
    impl HeightmapState for State {
        fn is_air(self) -> bool {
            self.0 < STONE.0
        }
        fn is_air_block(self) -> bool {
            self.0 == 0
        }
        fn has_fluid(self) -> bool {
            false
        }
        fn blocks_motion_in_heightmap(self) -> bool {
            !self.is_air()
        }
        fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
            !self.is_air()
        }
    }
    struct States;
    impl TerrainBlockStates for States {
        type State = State;
        fn heightmap_state(&self, id: BlockStateId) -> State {
            State(id.0)
        }
    }
    fn registry() -> BlockRegistry {
        let states = NAMES.map(|name| Tag::compound([("id", Tag::String(name.into()))]));
        let defaults = NAMES
            .iter()
            .enumerate()
            .map(|(id, name)| ((*name).into(), Tag::Int(id as i32)))
            .collect();
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states.to_vec())),
            ("defaults", Tag::Compound(defaults)),
        ]))
        .unwrap()
    }

    /// Two by two chunks of two sections, whose columns `section_column` reads
    /// or leaves to `section_block`.
    struct World<'r> {
        region: TerrainRegion<'r, States>,
        reads_columns: bool,
        columns: [usize; 2],
        /// Runs written, those of several blocks, and those over a section border.
        runs: [usize; 3],
    }
    impl<'r> World<'r> {
        fn new(registry: &'r BlockRegistry, seed: i64, reads_columns: bool) -> Self {
            let mut random = LegacyRandom::new(seed);
            let mut chunks = Vec::new();
            for (cx, cz) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let mut chunk =
                    TerrainChunk::new(ChunkPos::new(cx, cz), 0, 32, registry, States).unwrap();
                for section in 0..2 {
                    let kind = random.next_int_bound(6).unwrap();
                    for index in 0..4096 {
                        let state = match kind {
                            0 => BlockStateId(0),
                            1 => CAVE_AIR,
                            // Two kinds of air and nothing else.
                            2 => BlockStateId(random.next_int_bound(2).unwrap() as u32),
                            3 => STONE,
                            // Few enough blocks for an ore to take the last one.
                            4 if random.next_int_bound(1500).unwrap() != 0 => CAVE_AIR,
                            4 => STONE,
                            _ => [BlockStateId(0), CAVE_AIR, STONE, STONE, DIRT]
                                [random.next_int_bound(5).unwrap() as usize],
                        };
                        let y = section * 16 + (index >> 8);
                        chunk
                            .set_block_raw(
                                cx * 16 + (index & 15),
                                y,
                                cz * 16 + (index >> 4 & 15),
                                state,
                            )
                            .unwrap();
                    }
                }
                chunks.push(chunk);
            }
            Self {
                region: TerrainRegion::new(chunks, WorldGenerationContext::new(0, 32, 0)).unwrap(),
                reads_columns,
                columns: [0; 2],
                runs: [0; 3],
            }
        }
    }
    impl FeatureWorld for World<'_> {
        type Error = RegionError;
        fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, RegionError> {
            self.region.block(position)
        }
        fn set_block(&mut self, _: [i32; 3], _: BlockStateId, _: i32) -> Result<bool, RegionError> {
            unreachable!("ores write sections")
        }
    }
    impl PlacementContext for World<'_> {
        fn generation(&self) -> WorldGenerationContext {
            WorldGenerationContext::new(0, 32, 0)
        }
        fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(0)
        }
        fn max_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(31)
        }
        fn height(&mut self, _: HeightmapType, _: i32, _: i32) -> Result<i32, PlacementQueryError> {
            Ok(32)
        }
        fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
            Ok(self.region.block(position)?)
        }
        /// Leaves some columns out, and the top of the others.
        fn ensure_can_write(&mut self, [x, y, _]: [i32; 3]) -> Result<bool, PlacementQueryError> {
            Ok(x < 20 && y < 28)
        }
        fn section_column(
            &mut self,
            [x, y, z]: [i32; 3],
            states: &mut [BlockStateId],
        ) -> Result<bool, PlacementQueryError> {
            let read = self.reads_columns
                && self
                    .region
                    .chunk(x >> 4, z >> 4)?
                    .read_column([x, y, z], states);
            self.columns[usize::from(read)] += 1;
            Ok(read)
        }
        fn set_section_block(
            &mut self,
            [x, y, z]: [i32; 3],
            state: BlockStateId,
        ) -> Result<(), PlacementQueryError> {
            self.region
                .chunk_mut(x >> 4, z >> 4)?
                .set_block_raw(x, y, z, state)
                .map_err(RegionError::from)?;
            Ok(())
        }
        fn set_section_run(
            &mut self,
            [x, y, z]: [i32; 3],
            len: i32,
            old: BlockStateId,
            state: BlockStateId,
        ) -> Result<(), PlacementQueryError> {
            self.region
                .chunk_mut(x >> 4, z >> 4)?
                .replace_run([x, y, z], len, old, state)
                .map_err(RegionError::from)?;
            self.runs[0] += 1;
            self.runs[1] += usize::from(len > 1);
            self.runs[2] += usize::from(y >> 4 != (y + len - 1) >> 4);
            Ok(())
        }
    }

    /// Reading a column at once, and writing its runs of equal blocks at once,
    /// places the same blocks, with the same draws, as block by block, also
    /// where ores fill sections that held only air and empty sections of their
    /// last block, and at the edges of the blocks that may be written.
    #[test]
    fn whole_columns_place_the_blocks_single_reads_place() {
        let registry = registry();
        let bindings = FeatureBlockBindings::new(&registry, BTreeSet::new()).unwrap();
        let block = |name: &str| {
            format!(r#"{{"predicate_type":"minecraft:block_match","block":"minecraft:{name}"}}"#)
        };
        let target = |rule: &str, state: &str| {
            format!(r#"{{"target":{rule},"state":{{"id":"minecraft:{state}"}}}}"#)
        };
        let stone = target(&block("stone"), "iron_ore");
        let airs = [
            target(&block("cave_air"), "iron_ore"),
            target(&block("air"), "dirt"),
            target(&block("stone"), "cave_air"),
        ]
        .join(",");
        let random = target(
            r#"{"predicate_type":"minecraft:random_block_match","block":"minecraft:stone","probability":0.4}"#,
            "dirt",
        );
        let heights = target(
            &format!(
                r#"{{"predicate_type":"minecraft:all_of","rules":[{{"predicate_type":"minecraft:height_match","min_inclusive":5,"max_inclusive":17}},{}]}}"#,
                block("stone")
            ),
            "iron_ore",
        );
        let ores = [
            (33, 0.0, stone.clone()),
            (64, 0.5, stone.clone()),
            (9, 1.0, stone),
            (64, 0.0, airs.clone()),
            (20, 0.25, airs),
            (40, 0.5, format!("{random},{heights}")),
            (64, 0.0, heights),
            (17, 0.0, target(&block("stone"), "cave_air")),
        ]
        .map(|(size, discard, targets)| {
            let json = format!(
                r#"{{"type":"minecraft:ore","size":{size},"discard_chance_on_air_exposure":{discard:?},"targets":[{targets}]}}"#
            );
            OreFeature::from_json(&json, &bindings).unwrap()
        });

        let mut columns = [0; 2];
        let mut runs = [0; 3];
        let mut placed = 0;
        for seed in 0..60 {
            let mut whole = World::new(&registry, seed, true);
            let mut single = World::new(&registry, seed, false);
            let mut whole_random = LegacyRandom::new(seed);
            let mut single_random = LegacyRandom::new(seed);
            for attempt in 0..24 {
                let ore = &ores[(seed as usize + attempt) % ores.len()];
                let origin = [
                    14 + (attempt as i32 & 3),
                    (attempt as i32 * 7 + seed as i32) % 34,
                    17 - (attempt as i32 >> 2 & 3),
                ];
                let result = ore.place(&mut whole, &mut whole_random, origin).unwrap();
                assert_eq!(
                    result,
                    ore.place(&mut single, &mut single_random, origin).unwrap()
                );
                assert_eq!(whole_random.next_long(), single_random.next_long());
                placed += usize::from(result);
            }
            for (a, b) in whole.region.chunks().zip(single.region.chunks()) {
                for section in 0..2 {
                    assert_eq!(
                        a.section(section).unwrap().to_nbt().unwrap(),
                        b.section(section).unwrap().to_nbt().unwrap(),
                        "seed {seed} {:?} section {section}",
                        a.position()
                    );
                }
            }
            columns = [0, 1].map(|read| columns[read] + whole.columns[read]);
            runs = [0, 1, 2].map(|kind| runs[kind] + whole.runs[kind]);
            assert_eq!(single.runs, [0; 3]);
        }
        assert!(placed > 100, "only {placed} blobs");
        assert!(columns.iter().all(|&n| n > 1_000), "{columns:?} columns");
        assert!(runs[1] > 500 && runs[2] > 20, "{runs:?} runs");
    }
}
