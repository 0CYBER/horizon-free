//! Density functions.
use super::{PackFile, Report, contains_type, full_id, kind, noise::noise_holder, vanilla};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Vanilla 26.2 density functions whose value does not depend on y, which
/// a pack can name without defining them.
const VANILLA_FLAT: [&str; 13] = [
    "minecraft:zero",
    "minecraft:shift_x",
    "minecraft:shift_z",
    "minecraft:overworld/continents",
    "minecraft:overworld/erosion",
    "minecraft:overworld/ridges",
    "minecraft:overworld/ridges_folded",
    "minecraft:overworld/offset",
    "minecraft:overworld/factor",
    "minecraft:overworld/jaggedness",
    "minecraft:overworld_large_biomes/continents",
    "minecraft:overworld_large_biomes/erosion",
    "minecraft:end/sloped_cheese",
];

/// Tectonic's configured climate noise IDs that correspond to vanilla's.
const TECTONIC_PARAMETER_ALIASES: [&str; 6] = [
    "continentalness",
    "erosion",
    "ridge",
    "island",
    "temperature",
    "vegetation",
];

pub(super) struct Context<'a> {
    /// The pack's own density functions by id, in 26.2's form.
    functions: BTreeMap<String, &'a Value>,
    /// The interpolation cell (`size_horizontal * 4`, `size_vertical * 4`)
    /// of the noise settings being upgraded, which 26.3 writes on each
    /// `interpolated`.
    pub(super) cell: (i64, i64),
    /// The cells of the pack's noise settings that reach each of its named
    /// density functions through their routers.
    cells: BTreeMap<String, BTreeSet<(i64, i64)>>,
    /// The cell of every noise settings in the pack.
    all_cells: BTreeSet<(i64, i64)>,
    /// Named density functions the upgrade adds, by id.
    pub(super) generated: BTreeMap<String, Value>,
    /// Material rules the upgrade adds (one per noise settings), by id.
    pub(super) rules: BTreeMap<String, Value>,
    /// The biomes the pack defines, by id.
    pub(super) biomes: BTreeSet<String>,
    /// The noise parameters the pack defines, by id.
    noises: BTreeSet<String>,
    /// Optional Tectonic config (`config/tectonic.json`).
    config: Option<&'a Value>,
}

impl<'a> Context<'a> {
    pub(super) fn new(files: &'a BTreeMap<String, Value>, config: Option<&'a Value>) -> Self {
        let mut functions = BTreeMap::new();
        let mut settings = Vec::new();
        let mut biomes = BTreeSet::new();
        let mut noises = BTreeSet::new();
        for (path, v) in files {
            let Some(f) = PackFile::parse(path) else {
                continue;
            };
            match f.registry.as_str() {
                "worldgen/density_function" => {
                    functions.insert(f.id(), v);
                }
                "worldgen/noise_settings" => settings.push(v),
                "worldgen/biome" => {
                    biomes.insert(f.id());
                }
                "worldgen/noise" => {
                    noises.insert(f.id());
                }
                _ => {}
            }
        }
        let mut ctx = Self {
            functions,
            cell: (4, 8),
            cells: BTreeMap::new(),
            all_cells: BTreeSet::new(),
            generated: BTreeMap::new(),
            rules: BTreeMap::new(),
            biomes,
            noises,
            config,
        };
        for s in settings {
            let cell = cell_of(s.get("noise").unwrap_or(&Value::Null));
            ctx.all_cells.insert(cell);
            let mut reached = BTreeSet::new();
            ctx.reach(s.get("noise_router").unwrap_or(&Value::Null), &mut reached);
            for id in reached {
                ctx.cells.entry(id).or_default().insert(cell);
            }
        }
        ctx
    }

    /// Preserve Tectonic's two runtime settings in Horizon-owned named constant
    /// density functions. They sit outside Tectonic's density graph, but the
    /// world and weather code consumes them with the converted pack.
    pub(super) fn generate_tectonic_settings(&mut self, report: &mut Report) {
        if !self.functions.keys().any(|id| id.starts_with("tectonic:")) {
            return;
        }
        for (key, id) in [
            ("snow_start_offset", "horizon:tectonic/snow_start_offset"),
            ("monument_offset", "horizon:tectonic/monument_offset"),
        ] {
            let value = self
                .config_value(key)
                .and_then(|value| value.as_i64())
                .and_then(|value| i32::try_from(value).ok());
            let Some(value) = value else {
                report.tectonic_config_unsupported(format!(
                    "Tectonic config setting {key:?} is not a 32-bit integer"
                ));
                continue;
            };
            self.generated.insert(id.to_owned(), json!(value));
        }
    }

    /// Every pack density function `v` names, directly or through others.
    fn reach(&self, v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::String(id) => {
                let id = full_id(id);
                if let Some(f) = self.functions.get(&id)
                    && out.insert(id)
                {
                    self.reach(f, out);
                }
            }
            Value::Object(o) => o.values().for_each(|x| self.reach(x, out)),
            Value::Array(a) => a.iter().for_each(|x| self.reach(x, out)),
            _ => {}
        }
    }

    /// A named density function file in 26.3's form, with the cell of the
    /// noise settings that use it: vanilla's overworld cell when none of the
    /// pack's do, the pack's own when it has one.
    pub(super) fn named_function(&mut self, id: &str, v: &Value, report: &mut Report) -> Value {
        let cells = self.cells.get(id).cloned().unwrap_or_default();
        self.cell = match (cells.len(), self.all_cells.len()) {
            (1, _) => *cells.iter().next().unwrap_or(&(4, 8)),
            (0, 1) => *self.all_cells.iter().next().unwrap_or(&(4, 8)),
            (0, _) => (4, 8),
            _ => {
                if contains_type(v, "interpolated") {
                    report.lossy("density: an interpolated function shared by noise settings with different cells");
                }
                *cells.iter().next().unwrap_or(&(4, 8))
            }
        };
        self.density(v, report)
    }

    /// One density function (a number, an id, or an object) in 26.3's form.
    pub(super) fn density(&mut self, v: &Value, report: &mut Report) -> Value {
        let Value::Object(o) = v else {
            return v.clone();
        };
        let Some(t) = kind(v) else {
            return v.clone();
        };
        let arg = |name: &str| {
            o.get(name)
                .or_else(|| match name {
                    "argument" => o.get("input"),
                    "argument1" => o.get("left"),
                    "argument2" => o.get("right"),
                    _ => None,
                })
                .cloned()
                .unwrap_or(Value::Null)
        };
        let unary = |this: &mut Self, report: &mut Report, to: &str| {
            let input = this.density(&arg("argument"), report);
            json!({"type": format!("minecraft:{to}"), "input": input})
        };
        match t {
            "abs" | "square" | "cube" | "half_negative" | "quarter_negative" | "squeeze"
            | "blend_density" => unary(self, report, t),
            "invert" | "tectonic:invert" => unary(self, report, "reciprocal"),
            "add" | "mul" | "min" | "max" => {
                let left = self.density(&arg("argument1"), report);
                let right = self.density(&arg("argument2"), report);
                json!({"type": format!("minecraft:{t}"), "left": left, "right": right})
            }
            "interpolated" => {
                let input = self.density(&arg("argument"), report);
                json!({"type": "minecraft:interpolated", "cell_size_xz": self.cell.0,
                    "cell_size_y": self.cell.1, "input": input})
            }
            // 26.2's flat cache holds the value at y = 0 of each column
            // inside the chunk; 26.3's cache only memoises.
            "flat_cache" => {
                let raw = arg("argument");
                let input = self.density(&raw, report);
                let input = if self.depends_on_y(&raw, &mut BTreeSet::new()) {
                    json!({"type": "minecraft:slice", "axis": "y", "coordinate": 0, "input": input})
                } else {
                    input
                };
                json!({"type": "minecraft:cache", "input": input})
            }
            "cache_2d" | "cache_once" | "cache_all_in_cell" => {
                let raw = arg("argument");
                if t == "cache_2d" && self.depends_on_y(&raw, &mut BTreeSet::new()) {
                    report.lossy("density: cache_2d around a function of y");
                }
                let input = self.density(&raw, report);
                json!({"type": "minecraft:cache", "input": input})
            }
            "y_clamped_gradient" => {
                let (from, to) = (arg("from_y"), arg("to_y"));
                if from == to {
                    // A step at that y: clampedMap's NaN at the step itself
                    // has no 26.3 form.
                    report.lossy("density: y_clamped_gradient with from_y == to_y");
                    let y = from.as_f64().unwrap_or_default();
                    return json!({"type": "minecraft:range_choice", "input": "minecraft:y",
                        "min_inclusive": -1_000_000.0, "max_exclusive": y,
                        "when_in_range": arg("from_value"), "when_out_of_range": arg("to_value")});
                }
                json!({"type": "minecraft:gradient", "axis": "y", "from_coordinate": from,
                    "to_coordinate": to, "from_value": arg("from_value"),
                    "to_value": arg("to_value")})
            }
            "noise" => {
                let mut n = o.clone();
                n.insert(
                    "noise".into(),
                    self.remap_noise_holder(&arg("noise"), report),
                );
                Value::Object(n)
            }
            "shifted_noise" => {
                let mut n = Map::new();
                n.insert("type".into(), vanilla("noise"));
                n.insert(
                    "noise".into(),
                    self.remap_noise_holder(&arg("noise"), report),
                );
                n.insert("xz_scale".into(), arg("xz_scale"));
                n.insert("y_scale".into(), arg("y_scale"));
                n.insert("shift_x".into(), self.density(&arg("shift_x"), report));
                let shift_y = arg("shift_y");
                if !shift_y.as_f64().is_some_and(|y| y == 0.0) {
                    n.insert("shift_y".into(), self.density(&shift_y, report));
                }
                n.insert("shift_z".into(), self.density(&arg("shift_z"), report));
                Value::Object(n)
            }
            "shift_a" | "shift_b" | "shift" => {
                json!({"type": format!("minecraft:{t}"), "noise": self.remap_noise_holder(&arg("argument"), report)})
            }
            "tectonic:config_constant" => {
                let key = arg("key");
                let Some(key) = key.as_str() else {
                    report.tectonic_config_unsupported("Tectonic config constant without a key");
                    return v.clone();
                };
                let Some(value) = self.config_value(key) else {
                    report.tectonic_config_unsupported(format!(
                        "Tectonic config constant key {key:?} is unsupported"
                    ));
                    return v.clone();
                };
                match value {
                    Value::Bool(value) if key == "underground_rivers" => {
                        json!(if value { -1 } else { 0 })
                    }
                    Value::Bool(value) => json!(u8::from(value)),
                    Value::Number(_) => value,
                    _ => {
                        report.tectonic_config_unsupported(format!(
                            "Tectonic config constant {key:?} is not numeric or boolean"
                        ));
                        v.clone()
                    }
                }
            }
            "tectonic:config_noise" => {
                let key = arg("key");
                let Some(key) = key.as_str() else {
                    report.tectonic_config_unsupported("Tectonic config noise without a key");
                    return v.clone();
                };
                let Some(scale) = self.config_noise_scale(key) else {
                    report.tectonic_config_unsupported(format!(
                        "Tectonic config noise key {key:?} is unsupported"
                    ));
                    return v.clone();
                };
                json!({"type": "minecraft:noise", "noise": self.remap_noise_holder(&arg("noise"), report),
                    "shift_x": self.density(&arg("shift_x"), report),
                    "shift_z": self.density(&arg("shift_z"), report), "xz_scale": scale, "y_scale": 0})
            }
            "tectonic:config_clamp" => {
                json!({"type": "minecraft:clamp", "input": self.density(&arg("input"), report),
                    "min": self.density(&arg("min"), report), "max": self.density(&arg("max"), report)})
            }
            // 1.21.1's `RarityValueMapper` scales, as 26.3's own caves spell
            // them: |noise(p / s) * s| with s chosen by the input's interval.
            "weird_scaled_sampler" => {
                let (thresholds, scales): (&[f64], &[f64]) =
                    match arg("rarity_value_mapper").as_str() {
                        Some("type_2") => (&[-0.75, -0.5, 0.5, 0.75], &[0.5, 0.75, 1.0, 2.0, 3.0]),
                        _ => (&[-0.5, 0.0, 0.5], &[0.75, 1.0, 1.5, 2.0]),
                    };
                let noise = self.remap_noise_holder(&arg("noise"), report);
                let functions: Vec<Value> = scales
                    .iter()
                    .map(|s| {
                        json!({"type": "minecraft:mul", "left": {"type": "minecraft:noise",
                            "noise": noise, "xz_scale": 1.0 / s, "y_scale": 1.0 / s}, "right": s})
                    })
                    .collect();
                let input = self.density(&arg("input"), report);
                json!({"type": "minecraft:abs", "input": {"type": "minecraft:interval_select",
                    "input": input, "thresholds": thresholds, "functions": functions}})
            }
            "end_islands" => json!({"type": "minecraft:end_outer_islands"}),
            "constant" => arg("argument"),
            "clamp" | "range_choice" | "find_top_surface" | "interval_select" => {
                let mut n = o.clone();
                for key in [
                    "input",
                    "when_in_range",
                    "when_out_of_range",
                    "density",
                    "upper_bound",
                ] {
                    if let Some(x) = o.get(key) {
                        n.insert(key.into(), self.density(x, report));
                    }
                }
                if let Some(Value::Array(fs)) = o.get("functions") {
                    let fs = fs.iter().map(|f| self.density(f, report)).collect();
                    n.insert("functions".into(), Value::Array(fs));
                }
                Value::Object(n)
            }
            "spline" => {
                let spline = self.spline(&arg("spline"), report);
                json!({"type": "minecraft:spline", "spline": spline})
            }
            "old_blended_noise" | "blend_alpha" | "blend_offset" | "beardifier" => v.clone(),
            other => {
                report.unknown(format!("density function {other}"));
                v.clone()
            }
        }
    }

    fn config_value(&self, key: &str) -> Option<Value> {
        let (section, field) = match key {
            "cheese_additive" | "cheese_enabled" | "depth_cutoff_size" | "depth_cutoff_start"
            | "noodle_additive" | "noodle_enabled" | "spaghetti_enabled" => ("caves", key),
            "deep_ocean_depth" | "monument_offset" | "ocean_depth" => ("oceans", key),
            "flat_terrain_skew" | "jungle_pillars" | "ocean_offset" | "rolling_hills"
            | "underground_rivers" => ("continents", key),
            "elevation_boost" | "lava_tunnels" | "max_y" | "min_y" | "vertical_scale" => {
                ("global_terrain", key)
            }
            "snow_start_offset" => ("general", key),
            _ => return None,
        };
        self.config
            .and_then(|config| config.get(section))
            .and_then(|section| section.get(field))
            .cloned()
            .or_else(|| tectonic_default_constant(key))
    }

    fn config_noise_scale(&self, key: &str) -> Option<Value> {
        let (section, field) = match key {
            "continents" => ("continents", "continents_scale"),
            "erosion" => ("continents", "erosion_scale"),
            "ridge" => ("continents", "ridge_scale"),
            "island" => ("islands", "noise_scale"),
            "temperature" => ("biomes", "temperature_scale"),
            "vegetation" => ("biomes", "vegetation_scale"),
            _ => return None,
        };
        self.config
            .and_then(|config| config.get(section))
            .and_then(|section| section.get(field))
            .cloned()
            .or_else(|| tectonic_default_noise_scale(key))
            .filter(|scale| scale.as_f64().is_some_and(|value| value.is_finite()))
    }

    fn remap_noise_holder(&self, value: &Value, report: &mut Report) -> Value {
        let holder = noise_holder(value, report);
        let Some(id) = holder.as_str() else {
            return holder;
        };
        let Some(path) = id.strip_prefix("tectonic:parameter/") else {
            return holder;
        };
        if self.noises.contains(id) {
            holder
        } else if TECTONIC_PARAMETER_ALIASES.contains(&path) {
            Value::String(format!("minecraft:{path}"))
        } else {
            report.unknown(format!(
                "Tectonic parameter noise {id} is not a recognized vanilla alias"
            ));
            holder
        }
    }

    /// A cubic spline: a number, or a coordinate and points whose values are
    /// splines themselves.
    fn spline(&mut self, v: &Value, report: &mut Report) -> Value {
        let Value::Object(o) = v else {
            return v.clone();
        };
        let mut n = o.clone();
        if let Some(c) = o.get("coordinate") {
            n.insert("coordinate".into(), self.density(c, report));
        }
        if let Some(Value::Array(points)) = o.get("points") {
            let points = points
                .iter()
                .map(|p| {
                    let mut p = p.clone();
                    if let Some(value) = p.get("value").cloned() {
                        p["value"] = self.spline(&value, report);
                    }
                    p
                })
                .collect();
            n.insert("points".into(), Value::Array(points));
        }
        Value::Object(n)
    }

    /// Whether a 26.2 density function's value can change with y, through
    /// the pack's own functions; unknown ids count as depending on y.
    fn depends_on_y(&self, v: &Value, visiting: &mut BTreeSet<String>) -> bool {
        match v {
            Value::Number(_) => false,
            Value::String(id) => {
                let id = if id.contains(':') {
                    id.clone()
                } else {
                    format!("minecraft:{id}")
                };
                if id == "minecraft:y" {
                    return true;
                }
                if let Some(f) = self.functions.get(&id) {
                    return visiting.insert(id.clone()) && {
                        let r = self.depends_on_y(f, visiting);
                        visiting.remove(&id);
                        r
                    };
                }
                !VANILLA_FLAT.contains(&id.as_str())
            }
            Value::Object(o) => match kind(v) {
                Some("y_clamped_gradient" | "old_blended_noise" | "beardifier" | "shift") => true,
                Some("flat_cache" | "end_islands" | "find_top_surface" | "constant") => false,
                Some("blend_alpha" | "blend_offset" | "shift_a" | "shift_b") => false,
                Some("noise") => o.get("y_scale").and_then(Value::as_f64) != Some(0.0),
                Some("shifted_noise") => {
                    o.get("y_scale").and_then(Value::as_f64) != Some(0.0)
                        || ["shift_x", "shift_y", "shift_z"]
                            .iter()
                            .any(|k| o.get(*k).is_some_and(|x| self.depends_on_y(x, visiting)))
                }
                // A spline function without its spline is the pack's mistake: no Y from it.
                Some("spline") => o
                    .get("spline")
                    .is_some_and(|s| self.spline_depends_on_y(s, visiting)),
                _ => o
                    .iter()
                    .filter(|(k, _)| *k != "type")
                    .any(|(_, x)| match x {
                        Value::Array(a) => a.iter().any(|x| self.depends_on_y(x, visiting)),
                        x => self.depends_on_y(x, visiting),
                    }),
            },
            _ => false,
        }
    }

    fn spline_depends_on_y(&self, v: &Value, visiting: &mut BTreeSet<String>) -> bool {
        let Value::Object(o) = v else {
            return false;
        };
        o.get("coordinate")
            .is_some_and(|c| self.depends_on_y(c, visiting))
            || o.get("points").and_then(Value::as_array).is_some_and(|ps| {
                ps.iter().any(|p| {
                    p.get("value")
                        .is_some_and(|x| self.spline_depends_on_y(x, visiting))
                })
            })
    }
}

/// Tectonic 3.0.28's 1.21.1 defaults for the density settings in its pack.
/// The booleans are kept as booleans here because `config_constant` applies
/// the density-specific 0/1 mapping (or -1/0 for underground rivers).
fn tectonic_default_constant(key: &str) -> Option<Value> {
    Some(match key {
        "cheese_additive" => json!(0.27),
        "cheese_enabled" => json!(true),
        "deep_ocean_depth" => json!(-0.45),
        "depth_cutoff_size" | "depth_cutoff_start" => json!(0.1),
        "elevation_boost" => json!(0.0),
        "flat_terrain_skew" => json!(0.1),
        "jungle_pillars" | "lava_tunnels" => json!(true),
        "max_y" => json!(320),
        "min_y" => json!(-64),
        "noodle_additive" => json!(-0.075),
        "noodle_enabled" | "spaghetti_enabled" => json!(true),
        "ocean_depth" => json!(-0.22),
        "ocean_offset" => json!(-0.8),
        "rolling_hills" | "underground_rivers" => json!(true),
        "snow_start_offset" => json!(128),
        "monument_offset" => json!(-30),
        "vertical_scale" => json!(1.125),
        _ => return None,
    })
}

/// The config-driven noise scales in Tectonic's 1.21.1 default data pack.
fn tectonic_default_noise_scale(key: &str) -> Option<Value> {
    Some(match key {
        "continents" => json!(0.13),
        "erosion" | "ridge" => json!(0.25),
        "island" => json!(0.11),
        "temperature" | "vegetation" => json!(0.25),
        _ => return None,
    })
}

/// The interpolation cell of 26.2 `noise` settings.
pub(super) fn cell_of(noise: &Value) -> (i64, i64) {
    let size = |k: &str, d: i64| noise.get(k).and_then(Value::as_i64).unwrap_or(d) * 4;
    (size("size_horizontal", 1), size("size_vertical", 2))
}
