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
    jmath::{ceil_i32, floor_i32, floor_i64},
    random::RandomSource,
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
        Ok(Self {
            targets,
            size,
            discard,
            air: bindings.air,
            heights,
        })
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
        let mut tested_min = vec![i32::MAX; cells_xz];
        let mut tested_max = vec![i32::MIN; cells_xz];
        let mut overall = [size_xz, -1, size_xz, -1];
        for &sphere in &*data {
            if sphere[3] < 0.0 {
                continue;
            }
            let (x_lo, x_hi, z_lo, z_hi) = sphere_box(sphere, x_start, z_start, x_bound, z_bound)
                .ok_or(FeatureExecutionError::InvalidState)?;
            overall[0] = overall[0].min(x_lo.wrapping_sub(x_start));
            overall[1] = overall[1].max(x_hi.wrapping_sub(x_start));
            overall[2] = overall[2].min(z_lo.wrapping_sub(z_start));
            overall[3] = overall[3].max(z_hi.wrapping_sub(z_start));
            for x in x_lo..=x_hi {
                for z in z_lo..=z_hi {
                    let Some((y_lo, y_hi)) =
                        sphere_column_range(sphere, x, z, level_min, level_max)
                    else {
                        continue;
                    };
                    let index = ((x.wrapping_sub(x_start))
                        .wrapping_mul(size_xz)
                        .wrapping_add(z.wrapping_sub(z_start)))
                        as usize;
                    if y_lo < tested_min[index] {
                        tested_min[index] = y_lo;
                    }
                    if y_hi > tested_max[index] {
                        tested_max[index] = y_hi;
                    }
                }
            }
        }
        let mut placed = 0;
        let mut matches = TargetMemo::default();
        for x_off in overall[0]..=overall[1] {
            let x = x_start.wrapping_add(x_off);
            for z_off in overall[2]..=overall[3] {
                let index = ((x_off).wrapping_mul(size_xz).wrapping_add(z_off)) as usize;
                let lo = tested_min[index];
                if lo == i32::MAX {
                    continue;
                }
                let hi = tested_max[index];
                let z = z_start.wrapping_add(z_off);
                let can_write = world
                    .ensure_can_write([x, lo, z])
                    .map_err(FeatureExecutionError::Query)?
                    && (lo == hi
                        || world
                            .ensure_can_write([x, hi, z])
                            .map_err(FeatureExecutionError::Query)?);
                for y in lo..=hi {
                    let p = [x, y, z];
                    if !can_write
                        && !world
                            .ensure_can_write(p)
                            .map_err(FeatureExecutionError::Query)?
                    {
                        continue;
                    }
                    let Some(state) = world
                        .section_block(p)
                        .map_err(FeatureExecutionError::Query)?
                    else {
                        continue;
                    };
                    let matched = match &self.heights {
                        Some(heights) => {
                            let ranges =
                                heights.iter().enumerate().fold(0u64, |m, (i, &(lo, hi))| {
                                    m | u64::from(lo <= p[1] && p[1] <= hi) << i
                                });
                            matches.get(state, ranges, || {
                                self.targets
                                    .iter()
                                    .enumerate()
                                    .fold(0u32, |m, (i, (rule, _))| {
                                        m | u32::from(rule.test(state, p, random)) << i
                                    })
                            })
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
    // Not `f64::floor`/`ceil`: libm calls on a baseline x86-64 build, two per
    // column of every sphere.
    let y_lo = floor_i32(cy - 0.5 - dy).wrapping_add(1).max(level_min);
    let y_hi = ceil_i32(cy - 0.5 + dy).wrapping_sub(1).min(level_max);
    (y_lo <= y_hi).then_some((y_lo, y_hi))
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
    use super::sphere_column_range;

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
