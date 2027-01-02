//! The surface rules as shader code: `rule` of `walk.comp`, which is asked for every solid block.
use crate::{
    Error,
    density::Graph,
    world::{Palette, gradients},
};
use horizon_core::noise::Noise;
use horizon_gpu_compute::spirv::{Body, Id, Module};
use horizon_world::worldgen::{
    anchor::WorldGenerationContext,
    generator::gpu::{Level, Parts},
    material_condition::{MaterialCondition, MaterialRule},
};
use std::{collections::BTreeMap, sync::Arc};

/// The answer that no rule has one.
const NONE: u32 = 255;
/// What the rules' and the carvers' heights count from.
pub const fn context(level: Level) -> WorldGenerationContext {
    WorldGenerationContext::new(level.min_y, level.noise_height, level.sea_level)
}

/// The surface's 2D noises that `walk.comp` itself asks for, in its order (`K_SURFACE` and so on), and what
/// X and Z are scaled by.
const COLUMN_NOISES: [(&str, f64); 9] = [
    ("minecraft:surface", 1.0),
    ("minecraft:surface_secondary", 1.0),
    ("minecraft:clay_bands_offset", 1.0),
    ("minecraft:badlands_surface", 1.0),
    ("minecraft:badlands_pillar", 0.2),
    ("minecraft:badlands_pillar_roof", 0.75),
    ("minecraft:iceberg_surface", 1.0),
    ("minecraft:iceberg_pillar", 1.28),
    ("minecraft:iceberg_pillar_roof", 1.17),
];
/// The most layers of a noise that `noises.comp` has room for.
const MOST_LAYERS: u32 = 12;

/// The closest `f32` that isn't below (or above) `value`: comparing `f32`s with it decides as the CPU's
/// `f64`s do.
fn bound(value: f64, up: bool) -> f32 {
    let value = value.clamp(-f64::from(f32::MAX), f64::from(f32::MAX));
    let near = value as f32;
    if up && f64::from(near) < value {
        near.next_up()
    } else if !up && f64::from(near) > value {
        near.next_down()
    } else {
        near
    }
}

pub struct Rules<'g, 'a> {
    graph: &'g mut Graph<'a>,
    parts: &'g Parts<'a>,
    palette: &'g mut Palette,
    /// The names, rows and scales of the noises that are sampled once a column.
    pub columns: Vec<(&'a str, [u32; 2], f64)>,
    /// The 3D noise that each biome's rules ask for.
    solid: BTreeMap<u32, (&'a str, [u32; 2])>,
    /// The biomes that the rule being written is for.
    here: Vec<u32>,
    /// The blocks of `vein`'s answers.
    pub veins: Vec<u32>,
}
impl<'g, 'a> Rules<'g, 'a> {
    pub fn new(
        graph: &'g mut Graph<'a>,
        parts: &'g Parts<'a>,
        palette: &'g mut Palette,
        veins: Vec<u32>,
    ) -> Result<Self, Error> {
        let mut rules = Self {
            graph,
            parts,
            palette,
            columns: Vec::new(),
            solid: BTreeMap::new(),
            here: Vec::new(),
            veins,
        };
        for (name, scale) in COLUMN_NOISES {
            rules.column_noise(name, scale)?;
        }
        Ok(rules)
    }
    fn noise(&mut self, name: &str) -> Result<(&'a str, [u32; 2]), Error> {
        let (name, noise): (&'a String, &'a Arc<dyn Noise>) =
            (self.parts.noises.get_key_value(name)).ok_or_else(|| format!("no noise {name}"))?;
        Ok((name, self.graph.rows_of(noise, [1.0; 2], false)?))
    }
    fn column_noise(&mut self, name: &str, scale: f64) -> Result<u32, Error> {
        let known = self.columns.iter().position(|(n, ..)| *n == name);
        if let Some(k) = known {
            return if self.columns[k].2 == scale {
                Ok(k as u32)
            } else {
                Err(format!("{name} at two scales").into())
            };
        }
        let (name, rows) = self.noise(name)?;
        if rows[1] > MOST_LAYERS {
            return Err(format!("{name} has too many layers").into());
        }
        self.columns.push((name, rows, scale));
        Ok(self.columns.len() as u32 - 1)
    }

    /// Writes `rule` and `solid_noise_rows`.
    pub fn write(&mut self, module: &mut Module) -> Result<(), Error> {
        let rule = self.parts.rule;
        module.define("rule", |body, _| -> Result<_, Error> {
            self.rule(body, rule)?;
            Ok(Some(body.uint(NONE)))
        })?;
        module.define("solid_noise_rows", |body, _| -> Result<_, Error> {
            for (biome, (_, rows)) in &self.solid {
                let biome = body.uint(*biome);
                let here = body.call("is_biome", &[biome])?;
                body.when(here, |body| -> Result<_, Error> {
                    let rows = body.uvec2(*rows);
                    body.give(rows);
                    Ok(())
                })?;
            }
            Ok(Some(body.uvec2([0; 2])))
        })
    }
    fn rule(&mut self, body: &mut Body<'_>, rule: &MaterialRule) -> Result<(), Error> {
        match rule {
            MaterialRule::Reference(rule) => self.rule(body, rule)?,
            MaterialRule::Sequence(rules) => {
                for rule in rules {
                    if body.over() {
                        break;
                    }
                    self.rule(body, rule)?;
                }
            }
            MaterialRule::Block(block) => {
                let block = body.uint(self.palette.number(*block));
                body.give(block);
            }
            MaterialRule::Bandlands => {
                let band = body.call("band", &[])?;
                body.give(band);
            }
            MaterialRule::OreVein { ore, .. } => {
                // `blocks.comp` has decided it.
                let ore = self.palette.number(*ore);
                let first = [1, 4].into_iter().find(|&k| self.veins[k] == ore);
                let first = body.uint(first.ok_or("an unknown ore vein")? as u32);
                let found = body.call("is_vein", &[first])?;
                body.when(found, |body| -> Result<_, Error> {
                    let block = body.call("vein_block", &[])?;
                    body.give(block);
                    Ok(())
                })?;
            }
            MaterialRule::Condition { if_true, then_run } => {
                let test = self.condition(body, if_true)?;
                let outer = self.here.clone();
                if let Some(names) = biomes(if_true) {
                    self.here = self.ids(names);
                }
                body.when(test, |body| self.rule(body, then_run))?;
                self.here = outer;
            }
        }
        Ok(())
    }
    /// The biomes of these names that the level's data has.
    fn ids(&self, names: &[String]) -> Vec<u32> {
        let id = |name: &String| self.parts.data.biome_id(name).map(|id| id.0);
        names.iter().filter_map(id).collect()
    }
    fn condition(
        &mut self,
        body: &mut Body<'_>,
        condition: &MaterialCondition,
    ) -> Result<Id, Error> {
        if let Some(names) = biomes(condition) {
            let mut any = body.bool(false);
            for (i, id) in self.ids(names).into_iter().enumerate() {
                let id = body.uint(id);
                let here = body.call("is_biome", &[id])?;
                any = if i == 0 { here } else { body.or(any, here) };
            }
            return Ok(any);
        }
        Ok(match condition {
            MaterialCondition::Reference(named) => self.condition(body, named.value())?,
            MaterialCondition::Not(inner) => {
                let inner = self.condition(body, inner)?;
                body.not(inner)
            }
            MaterialCondition::Hole => body.call("is_hole", &[])?,
            MaterialCondition::Steep => body.call("is_steep", &[])?,
            MaterialCondition::AbovePreliminarySurface => {
                body.call("above_preliminary_surface", &[])?
            }
            MaterialCondition::NoiseThreshold {
                noise,
                min,
                max,
                is_3d,
            } => {
                let range = [bound(*min, true), bound(*max, false)].map(|v| body.float(v));
                if *is_3d {
                    let noise = self.noise(noise)?;
                    if self.here.is_empty() {
                        return Err("a 3D noise outside of a biome's rules".into());
                    }
                    for biome in &self.here {
                        if self
                            .solid
                            .insert(*biome, noise)
                            .is_some_and(|old| old != noise)
                        {
                            return Err("a biome with two 3D noises".into());
                        }
                    }
                    body.call("solid_noise_between", &range)?
                } else {
                    let k = body.uint(self.column_noise(noise, 1.0)?);
                    body.call("noise_between", &[k, range[0], range[1]])?
                }
            }
            MaterialCondition::VerticalGradient {
                random_name,
                true_at_and_below,
                false_at_and_above,
            } => {
                let names = gradients(self.parts.level);
                let name = match names.iter().position(|name| name == random_name) {
                    Some(0) => "first_gradient",
                    Some(_) => "second_gradient",
                    None => return Err(format!("no random for {random_name}").into()),
                };
                let range = [true_at_and_below, false_at_and_above]
                    .map(|anchor| body.int(anchor.resolve(context(self.parts.level))));
                body.call(name, &range)?
            }
            MaterialCondition::YAbove {
                anchor,
                surface_depth_multiplier,
                add_stone_depth,
            } => {
                let [anchor, times] = [
                    anchor.resolve(context(self.parts.level)),
                    *surface_depth_multiplier,
                ]
                .map(|v| body.int(v));
                let stone = body.bool(*add_stone_depth);
                body.call("y_above", &[anchor, times, stone])?
            }
            MaterialCondition::Water {
                offset,
                surface_depth_multiplier,
                add_stone_depth,
            } => {
                let [offset, times] = [*offset, *surface_depth_multiplier].map(|v| body.int(v));
                let stone = body.bool(*add_stone_depth);
                body.call("above_water", &[offset, times, stone])?
            }
            MaterialCondition::StoneDepth {
                offset,
                add_surface_depth,
                secondary_depth_range,
                ceiling,
            } => {
                let (ceiling, offset) = (body.bool(*ceiling), body.int(*offset));
                let surface = body.bool(*add_surface_depth);
                let range = body.double(f64::from(*secondary_depth_range));
                body.call("stone_depth", &[ceiling, offset, surface, range])?
            }
            MaterialCondition::Temperature
            | MaterialCondition::Biome(_)
            | MaterialCondition::BiomeTag(_) => return Err("a rule about temperature".into()),
        })
    }
}
/// The names a condition about biomes is for.
fn biomes(condition: &MaterialCondition) -> Option<&[String]> {
    match condition {
        MaterialCondition::Biome(names) => Some(names),
        MaterialCondition::BiomeTag(tag) => Some(tag.members()),
        MaterialCondition::Reference(named) => biomes(named.value()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bound_decides_as_the_f64_does() {
        for value in [0.1, -0.1, 0.9, 1.0, -0.225, 123.456] {
            let (low, high) = (bound(value, true), bound(value, false));
            for v in [low, high, low.next_down(), high.next_up()] {
                assert_eq!(v >= low, f64::from(v) >= value, "{v} from {value} up");
                assert_eq!(v <= high, f64::from(v) <= value, "{v} up to {value}");
            }
        }
    }
}
