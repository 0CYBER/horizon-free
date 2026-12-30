//! A dimension's environment attributes (`EnvironmentAttributeSystem.addDefaultLayers`): the
//! dimension type's attributes, the biome layer, the dimension's timelines and, where it can
//! have weather, the rain and thunder layers, sampled into the sky state the renderer draws.
use crate::Result;
use horizon_assets::resource_source::ResourceSource;
use horizon_world::environment_attributes::{
    Attribute, AttributeMap, Entry, Kind, Value, attribute,
};
use horizon_world::environment_system::{BiomeBlend, Builder, Conditions, System};
use horizon_world::environment_timeline::Timeline;
use serde_json::Value as Json;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, OnceLock, RwLock};

mod biome_maps;
mod noise;

pub struct Environment {
    system: Arc<System>,
    /// What the packs' expressions read; the frame sets it before sampling.
    frame: Arc<RwLock<Frame>>,
    /// Biome attribute maps by biome id, where resource packs changed them; the biome layer
    /// reads these instead of the biome's own. Environments with equal maps share them.
    biomes: Arc<HashMap<String, AttributeMap>>,
    /// Packs' biome `post_process` maps by biome id: a biome layer after the weather.
    post: HashMap<String, AttributeMap>,
    /// The data source and selected packs used to rebuild a level's environment.
    source: ResourceSource,
    dimension: String,
    packs: PackModifiers,
    /// The time a level's dimension type holds (`fixed_time`): every timeline reads it,
    /// whichever clock it names.
    held: Option<i64>,
}

/// A dimension type's `horizon.fixed_time`, if it names one.
fn fixed_time_of(json: &Json) -> Option<i64> {
    json["horizon"]["fixed_time"].as_i64()
}

/// The dimension types (their `attributes` and `timelines`) of the levels a mod or a data pack
/// added, by level id, and the environment each makes over the Overworld's the first time it is asked for
/// (`None` when its attributes are refused, which falls back to the Overworld's).
type LevelAttributes = HashMap<String, &'static (Json, OnceLock<Option<Environment>>)>;
static LEVELS: LazyLock<RwLock<LevelAttributes>> = LazyLock::new(Default::default);

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Sky {
    pub sky_color: [f32; 3],
    pub fog_color: [f32; 3],
    pub sky_light_factor: f32,
    /// Light palette inputs independent of the vanilla formula. Older scene captures omit them.
    #[serde(default)]
    pub lightmap_world: i32,
    #[serde(default)]
    pub lightmap_weather: (f32, f32),
    #[serde(default)]
    pub lightning_flash: bool,
    pub sky_light_color: [f32; 3],
    pub block_light_tint: [f32; 3],
    pub ambient_light_color: [f32; 3],
    pub sun_angle: f32,
    pub moon_angle: f32,
    /// The moon's phase the sky draws, 0 full to 7 waxing gibbous: vanilla's `visual/moon_phase`,
    /// one a day on the day clock sampled.
    #[serde(default)]
    pub moon_phase: u32,
    pub star_angle: f32,
    pub star_brightness: f32,
    pub sunrise_color: [f32; 4],
    pub cloud_color: [f32; 4],
    /// `gameplay/sky_light_level`, the server-side sky darkening, 0 to 15 as the attribute.
    pub sky_light_level: f32,
    /// Environmental fog (`visual/fog_start_distance` / `fog_end_distance`).
    pub fog_start: f32,
    pub fog_end: f32,
    /// `visual/cloud_fog_end_distance`.
    pub cloud_fog_end: f32,
    /// `visual/cloud_height`.
    pub cloud_height: f32,
}

/// Where and when the sky is sampled.
#[derive(Clone, Copy, Default)]
pub struct Sample<'a> {
    /// The day clock's total ticks.
    pub day_time: i64,
    /// A timeline track's own clock total (`ClockManager.getTotalTicks` of the
    /// clock the timeline names), or the day clock's when unset.
    pub clock: Option<&'a dyn Fn(&str) -> i64>,
    /// `Level.getRainLevel` and `getThunderLevel`, 0 where the dimension has no weather.
    pub rain: f32,
    pub thunder: f32,
    /// The biomes around the camera (`EnvironmentAttributeProbe`'s Gaussian mix).
    pub blend: Option<&'a BiomeBlend<'a>>,
    /// The biome at the camera, for attributes that don't blend.
    pub biome: Option<&'a AttributeMap>,
    /// The same for the packs' biome post-process group.
    pub post_blend: Option<&'a BiomeBlend<'a>>,
    pub post_biome: Option<&'a AttributeMap>,
}

/// Resource packs' Polytone biome and dimension modifiers (#11486): layers they add to, change
/// in or remove from the attribute stack.
#[derive(Clone, Default)]
pub struct PackModifiers {
    biomes: Vec<horizon_polytone::BiomeModifier>,
    dimensions: Vec<horizon_polytone::DimensionModifier>,
    /// The packs' config values, for `config(id)` in expressions.
    configs: horizon_polytone::pack::Configs,
    /// The pack overlay root they were read from, where their colormaps are.
    root: Option<ResourceSource>,
    colormaps: ColormapCache,
}

impl PackModifiers {
    /// Every `assets/<namespace>/polytone/{biome,dimension}_modifiers/**.json` under a pack
    /// overlay root. A file that fails to parse is skipped with a warning.
    pub fn read(pack_root: &ResourceSource) -> Self {
        let mut out = Self {
            root: Some(pack_root.clone()),
            ..Self::default()
        };
        for namespace in pack_root.namespaces("assets") {
            for kind in ["biome_modifiers", "dimension_modifiers"] {
                for relative in pack_root.list(&format!("assets/{namespace}/polytone/{kind}/")) {
                    if !relative.ends_with(".json") {
                        continue;
                    }
                    let implicit = horizon_polytone::implicit_id(&relative, kind);
                    let json = match pack_root
                        .read(&relative)
                        .map_err(|e| e.to_string())
                        .and_then(|bytes| {
                            serde_json::from_slice::<Json>(&bytes).map_err(|e| e.to_string())
                        }) {
                        Ok(json) => json,
                        Err(e) => {
                            log::warn!("{relative}: {e}");
                            continue;
                        }
                    };
                    let parsed = if kind == "biome_modifiers" {
                        horizon_polytone::BiomeModifier::parse(&json, implicit.as_deref())
                            .map(|m| m.map(|m| out.biomes.push(m)))
                    } else {
                        horizon_polytone::DimensionModifier::parse(&json, implicit.as_deref())
                            .map(|m| m.map(|m| out.dimensions.push(m)))
                    };
                    if let Err(e) = parsed {
                        log::warn!("{relative}: {e}");
                    }
                }
            }
        }
        out.biomes.sort_by_key(|m| m.priority);
        out.dimensions.sort_by_key(|m| m.priority);
        out
    }

    pub fn is_empty(&self) -> bool {
        self.biomes.is_empty() && self.dimensions.is_empty()
    }

    /// The config values expressions read.
    pub fn with_configs(mut self, configs: horizon_polytone::pack::Configs) -> Self {
        self.configs = configs;
        self
    }
}

/// What a pack's expression can ask about the frame (wiki "Scripting Expressions": the global,
/// player, camera and positional contexts), set before the frame samples the sky.
#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub rain: f32,
    pub thunder: f32,
    pub game_time: i64,
    pub day_time: i64,
    /// The render distance in chunks.
    pub render_distance: i32,
    /// `skyType`: 1 for the overworld's sky, 2 for the End's, 0 for none.
    pub sky_type: i32,
    pub dimension: String,
    pub player: [f64; 3],
    /// The player's motion per tick (`p.speedSq`).
    pub player_velocity: [f64; 3],
    pub player_on_ground: bool,
    pub in_water: bool,
    pub camera: [f64; 3],
    /// The sky and block light at the camera.
    pub sky_light: i32,
    pub block_light: i32,
    /// The camera's biome (`o.biome()`), and its climate (`o.temperature`, `o.downfall`).
    pub biome: String,
    pub temperature: f32,
    pub downfall: f32,
}

impl Frame {
    /// `g.rain`: the mean of the rain and thunder levels, so plain rain is 0.5 and a
    /// thunderstorm 1 (observed on the real mod: a pack's `g.rain` colormap row).
    pub fn global_rain(&self) -> f64 {
        (f64::from(self.rain) + f64::from(self.thunder)) / 2.0
    }
}

/// The game side of a pack expression in an attribute value: `g`, `p`, `c`, `o` (the camera's
/// position) and `r`, `v` (the value so far) and the pack's `config`.
struct FrameHost<'a> {
    frame: &'a Frame,
    configs: &'a horizon_polytone::pack::Configs,
    value: f64,
    seed: u64,
}

/// `program`'s value for the frame (a pack's expression outside attribute layers: its `v` is 0).
pub(crate) fn eval_frame(
    program: &horizon_polytone::expr::Program,
    frame: &Frame,
    configs: &horizon_polytone::pack::Configs,
) -> Option<horizon_polytone::expr::Value> {
    let mut host = FrameHost {
        frame,
        configs,
        value: 0.0,
        seed: frame.game_time as u64,
    };
    program.eval(&mut host).ok()
}

impl horizon_polytone::expr::Host for FrameHost<'_> {
    fn root(&mut self, root: horizon_polytone::expr::Root) -> horizon_polytone::expr::Value {
        use horizon_polytone::expr::{Root, Value as V};
        match root {
            Root::Value => V::Num(self.value),
            other => V::Object(other as u32),
        }
    }
    fn method(
        &mut self,
        target: &horizon_polytone::expr::Value,
        name: &str,
        _args: &[horizon_polytone::expr::Value],
    ) -> std::result::Result<horizon_polytone::expr::Value, String> {
        use horizon_polytone::expr::{Root, Value as V};
        let f = self.frame;
        let on = |root: Root| *target == V::Object(root as u32);
        let num = |n: f64| Ok(V::Num(n));
        match name {
            "rain" if on(Root::Global) => num(f.global_rain()),
            "time" if on(Root::Global) => num(f.game_time as f64),
            "dayTime" if on(Root::Global) => num(f.day_time as f64),
            "skyType" if on(Root::Global) => num(f64::from(f.sky_type)),
            "dimensionType" if on(Root::Global) => Ok(V::Str(f.dimension.as_str().into())),
            "renderDistance" if on(Root::Global) => num(f64::from(f.render_distance)),
            "moonPhase" if on(Root::Global) => {
                num(f.day_time.div_euclid(24_000).rem_euclid(8) as f64)
            }
            "seaLevel" if on(Root::Global) => num(63.0),
            "viewDistance" if on(Root::Camera) => num(f64::from(f.render_distance * 16)),
            "x" | "y" | "z" if on(Root::Player) || on(Root::Camera) || on(Root::Object) => {
                let at = if on(Root::Player) { f.player } else { f.camera };
                num(at[usize::from(name.as_bytes()[0] - b'x')])
            }
            "inWater" if on(Root::Player) => Ok(V::Bool(f.in_water)),
            "skyLight" if on(Root::Object) || on(Root::Player) => num(f64::from(f.sky_light)),
            "blockLight" if on(Root::Object) || on(Root::Player) => num(f64::from(f.block_light)),
            "temperature" if on(Root::Object) => num(f64::from(f.temperature)),
            "downfall" if on(Root::Object) => num(f64::from(f.downfall)),
            "biome" if on(Root::Object) || on(Root::Player) || on(Root::Camera) => {
                Ok(V::Str(f.biome.as_str().into()))
            }
            "rand" if on(Root::Random) => {
                // A splitmix64 step: the frame's own sequence.
                self.seed = self.seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
                let mut z = self.seed;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                num(((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64)
            }
            _ => Err(format!(
                "{name} is not available in an attribute expression"
            )),
        }
    }
    fn function(
        &mut self,
        name: &str,
        args: &[horizon_polytone::expr::Value],
    ) -> std::result::Result<horizon_polytone::expr::Value, String> {
        match (name, args) {
            ("config", [horizon_polytone::expr::Value::Str(id)]) => self
                .configs
                .get(id)
                .map(horizon_polytone::pack::ConfigValue::to_value)
                .ok_or_else(|| format!("no config {id}")),
            _ => Err(format!(
                "{name} is not available in an attribute expression"
            )),
        }
    }
}

/// A value as an expression's `v`: floats as they are, colours packed ARGB (`ARGB.as8BitChannel`).
fn as_number(value: &Value) -> f64 {
    let byte = |c: f32| ((c.clamp(0.0, 1.0) * 255.0).floor() as u32) & 255;
    match value {
        Value::Float(f) => f64::from(*f),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Rgb([r, g, b]) => {
            f64::from((0xff00_0000 | byte(*r) << 16 | byte(*g) << 8 | byte(*b)) as i32)
        }
        Value::Argb([r, g, b, a]) => {
            f64::from((byte(*a) << 24 | byte(*r) << 16 | byte(*g) << 8 | byte(*b)) as i32)
        }
        Value::Other(_) | Value::TriState(_) => 0.0,
    }
}

/// A Polytone colormap used as an attribute value (wiki "Colormaps"): an image read at the
/// column and row its two expressions pick, each 0 to 1 with 1 the top-left corner.
pub(crate) struct Colormap {
    x: Axis,
    y: Axis,
    /// Only the lower-left triangle: the row value is scaled by the column value, as vanilla's
    /// grass colormap scales downfall by temperature.
    triangular: bool,
    /// Rounds to the nearest pixel (the default) instead of the one below.
    rounds: bool,
    /// `biome_blend`: blocks take the mean of the colours around them, over the Biome Blend
    /// square, as vanilla's biome tints do. Without the field, maps that sample the biome
    /// (`temperature`, `downfall`, `biome_id`) blend: Polytone 6.8.6's water by `biome_id`
    /// fades over a biome edge.
    pub(crate) biome_blend: bool,
    /// Its axes read nothing that changes up a column of one biome (no `o.y`): a section of
    /// one biome can sample it once per column.
    pub(crate) column: bool,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// A colormap axis: an expression (or a named sampler, wiki "Default Samplers"), or the
/// `biome_id` sampler with its mapper.
enum Axis {
    Expr(horizon_polytone::expr::Program),
    /// `biome_id`: the value the mapper gives the biome where it samples (0 for the others),
    /// and the expression naming that biome. Unlike the other axes it counts from the left (or
    /// top) edge, in pixel coordinates over the mapper's `texture_size`: the column (or row) is
    /// `floor(value * size)`, so `1` over a `texture_size` of 16 is the second pixel, and the
    /// biomes left out are the first, as the wiki's "start your mapper at 1" advice expects.
    BiomeId(HashMap<String, f64>, horizon_polytone::expr::Program),
}

impl Axis {
    /// Whether the axis reads only what stays the same up a column of one biome.
    fn column(&self) -> bool {
        use horizon_polytone::expr::Root;
        let flat = |root: Root, name: &str| match root {
            Root::Object => matches!(name, "x" | "z" | "biome" | "temperature" | "downfall"),
            Root::Random => name == "noise",
            _ => false,
        };
        match self {
            Self::Expr(program) | Self::BiomeId(_, program) => program.reads_only(&flat),
        }
    }
    fn value(&self, host: &mut dyn horizon_polytone::expr::Host) -> Option<f64> {
        match self {
            Self::Expr(program) => Some(program.eval(host).ok()?.num()),
            Self::BiomeId(mapper, biome) => {
                let biome = match biome.eval(host).ok()? {
                    horizon_polytone::expr::Value::Str(s) => s,
                    _ => return Some(0.0),
                };
                Some(mapper.get(biome.as_ref()).copied().unwrap_or(0.0))
            }
        }
    }
}

/// A `biome_id_mapper`: inline, or an id of `polytone/biome_id_mappers/<path>.json`. Its values
/// are divided by its `texture_size`, when it has one (pixel coordinates).
fn biome_id_mapper(pack_root: &ResourceSource, json: &Json) -> HashMap<String, f64> {
    let object = match json {
        Json::String(id) => {
            let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
            let file = format!("assets/{namespace}/polytone/biome_id_mappers/{path}.json");
            pack_root
                .read(&file)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or(Json::Null)
        }
        other => other.clone(),
    };
    let Some(object) = object.as_object() else {
        return HashMap::new();
    };
    let size = object
        .get("texture_size")
        .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
        .filter(|s| *s > 0.0)
        .unwrap_or(1.0);
    object
        .iter()
        .filter(|(k, _)| *k != "texture_size")
        .filter_map(|(k, v)| {
            let id = if k.contains(':') {
                k.clone()
            } else {
                format!("minecraft:{k}")
            };
            Some((id, v.as_f64()? / size))
        })
        .collect()
}

impl Colormap {
    /// One colour wherever it samples (a `biome_colors` flat colour, RGB).
    pub(crate) fn flat(rgb: u32) -> Self {
        let zero = || Axis::Expr(horizon_polytone::expr::Program::compile("0").expect("a number"));
        let [_, r, g, b] = rgb.to_be_bytes();
        Self {
            x: zero(),
            y: zero(),
            triangular: false,
            rounds: true,
            biome_blend: false,
            column: true,
            width: 1,
            height: 1,
            rgba: vec![r, g, b, 255],
        }
    }

    /// `assets/<namespace>/polytone/colormaps/<path>.png` and its optional `.json` (without
    /// one, the axes are the biome's temperature and downfall).
    pub(crate) fn load(pack_root: &ResourceSource, id: &str) -> Option<Self> {
        let (namespace, path) = id.split_once(':')?;
        let base = format!("assets/{namespace}/polytone/colormaps/{path}");
        let png = format!("{base}.png");
        let (width, height, rgba) = match crate::sprites::decode_rgba(&pack_root.read(&png).ok()?) {
            Ok(image) => image,
            Err(e) => {
                log::warn!("colormap {id}: {e}");
                return None;
            }
        };
        let json: Json = pack_root
            .read(&format!("{base}.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Json::Null);
        let compile = horizon_polytone::expr::Program::compile;
        let mut by_biome = false;
        let mut axis = |key: &str, default: &str| -> Option<Axis> {
            let src = match &json[key] {
                Json::String(s) => s.clone(),
                Json::Number(n) => n.to_string(),
                _ => default.to_owned(),
            };
            by_biome |= matches!(
                src.trim(),
                "biome_id" | "temperature" | "legacy_temperature" | "downfall"
            ) || matches!(src.trim(), "o.temperature" | "o.downfall");
            // The named samplers (wiki "Default Samplers") as the expressions they stand for.
            let src = match src.trim() {
                "biome_id" => {
                    let mapper = biome_id_mapper(pack_root, &json["biome_id_mapper"]);
                    return Some(Axis::BiomeId(mapper, compile("o.biome()").ok()?));
                }
                "temperature" | "legacy_temperature" => "o.temperature".to_owned(),
                "downfall" => "o.downfall".to_owned(),
                "y_level" => "o.y / 128".to_owned(),
                "day_time" => "1 - (g.dayTime % 24000) / 24000".to_owned(),
                _ => src,
            };
            match compile(&src).map(Axis::Expr) {
                Ok(program) => Some(program),
                Err(e) => {
                    log::warn!("colormap {id} {key}: {e}");
                    None
                }
            }
        };
        let (x, y) = (
            axis("x_axis", "o.temperature")?,
            axis("y_axis", "o.downfall")?,
        );
        let column = [&x, &y].iter().all(|axis| axis.column());
        Some(Self {
            x,
            y,
            column,
            biome_blend: json["biome_blend"].as_bool().unwrap_or(by_biome),
            triangular: json["triangular"].as_bool() == Some(true),
            rounds: json["rounds"].as_bool() != Some(false),
            width,
            height,
            rgba,
        })
    }

    /// The colour the axes pick, ARGB; `None` for a transparent pixel (the value stays what
    /// it was, the default `fallback_colormap: original`) or an axis that fails.
    pub(crate) fn sample(&self, host: &mut dyn horizon_polytone::expr::Host) -> Option<u32> {
        let x = self.x.value(host)?.clamp(0.0, 1.0);
        let mut y = self.y.value(host)?.clamp(0.0, 1.0);
        if self.triangular {
            y *= x;
        }
        let pixel = |axis: &Axis, v: f64, size: u32| {
            let last = size.saturating_sub(1);
            if let Axis::BiomeId(..) = axis {
                return ((v * f64::from(size)).floor() as u32).min(last);
            }
            let p = (1.0 - v) * f64::from(last);
            let p = if self.rounds { p.round() } else { p.floor() };
            (p as u32).min(last)
        };
        let (px, py) = (
            pixel(&self.x, x, self.width),
            pixel(&self.y, y, self.height),
        );
        let i = (py as usize * self.width as usize + px as usize) * 4;
        let [r, g, b, a] = self.rgba.get(i..i + 4)?.try_into().ok()?;
        (a != 0).then(|| u32::from(a) << 24 | u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b))
    }
}

/// The colormaps of the Polytone block and fluid modifiers of the packs merged at `pack_root`:
/// (a fluid modifier, its targets, the colormap's id). Inline colormaps aren't read.
pub(crate) fn polytone_colormap_modifiers(
    pack_root: &ResourceSource,
) -> Vec<(bool, horizon_polytone::Targets, String)> {
    let kinds = [
        ("block_modifiers", "/polytone/block_modifiers/", false),
        ("fluid_modifiers", "/polytone/fluid_modifiers/", true),
    ];
    // Match at any depth: a nested modifier can name its targets explicitly.
    let files = pack_root.list_matching("assets/", &|name| {
        name.ends_with(".json") && kinds.iter().any(|&(_, segment, _)| name.contains(segment))
    });
    let mut out = Vec::new();
    for relative in files {
        let Some(json) = pack_root
            .read(&relative)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Json>(&bytes).ok())
        else {
            continue;
        };
        let Some(id) = json.get("colormap").and_then(Json::as_str) else {
            continue;
        };
        for (kind, segment, fluid) in kinds {
            if !relative.contains(segment) {
                continue;
            }
            let implicit = horizon_polytone::implicit_id(&relative, kind);
            match horizon_polytone::Targets::parse(json.get("targets"), implicit.as_deref()) {
                Ok(targets) => {
                    let id = if id.contains(':') {
                        id.to_owned()
                    } else {
                        format!("minecraft:{id}")
                    };
                    out.push((fluid, targets, id));
                }
                Err(e) => log::warn!("{relative}: {e}"),
            }
        }
    }
    out
}

/// What a block colormap's axes read where it samples: the block (`o.x`, `o.biome()`, its
/// biome's climate) and `r.noise`. The world isn't reachable from the mesher, so the rest fails
/// and the block keeps its own tint.
pub(crate) struct BlockHost<'a> {
    at: [i32; 3],
    biome: &'a crate::biome::BiomeInfo,
}

impl<'a> BlockHost<'a> {
    pub(crate) fn new(at: [i32; 3], biome: &'a crate::biome::BiomeInfo) -> Self {
        Self { at, biome }
    }
}

/// The noise `r.noise(x, y)` reads, the same for blocks and particles.
pub(crate) fn polytone_noise() -> &'static noise::PerlinSimplex {
    noise::builtin()
}

impl horizon_polytone::expr::Host for BlockHost<'_> {
    fn field(
        &mut self,
        root: horizon_polytone::expr::Root,
        field: horizon_polytone::expr::Field,
    ) -> Option<horizon_polytone::expr::Value> {
        use horizon_polytone::expr::Field as F;
        if root != horizon_polytone::expr::Root::Object {
            return None;
        }
        Some(horizon_polytone::expr::Value::Num(match field {
            F::X => f64::from(self.at[0]),
            F::Y => f64::from(self.at[1]),
            F::Z => f64::from(self.at[2]),
            F::Temperature => f64::from(self.biome.temperature),
            F::Downfall => f64::from(self.biome.downfall),
            _ => return None,
        }))
    }

    fn root(&mut self, root: horizon_polytone::expr::Root) -> horizon_polytone::expr::Value {
        use horizon_polytone::expr::Root;
        horizon_polytone::expr::Value::Object(match root {
            Root::Object => 1,
            Root::Random => 2,
            _ => 0,
        })
    }

    fn method(
        &mut self,
        target: &horizon_polytone::expr::Value,
        name: &str,
        args: &[horizon_polytone::expr::Value],
    ) -> std::result::Result<horizon_polytone::expr::Value, String> {
        use horizon_polytone::expr::Value as V;
        let num = |n: f64| Ok(V::Num(n));
        match (target, name) {
            (V::Object(1), "x" | "y" | "z") => {
                num(f64::from(self.at[usize::from(name.as_bytes()[0] - b'x')]))
            }
            (V::Object(1), "biome") => Ok(V::Str(self.biome.name.as_str().into())),
            (V::Object(1), "temperature") => num(f64::from(self.biome.temperature)),
            (V::Object(1), "downfall") => num(f64::from(self.biome.downfall)),
            (V::Object(2), "noise") => {
                let mut coords = args.iter().filter(|v| !matches!(v, V::Str(_))).map(V::num);
                let (x, y) = (coords.next().unwrap_or(0.0), coords.next().unwrap_or(0.0));
                num(polytone_noise().get(x, y))
            }
            _ => Err(format!("{name} is not available to block colormaps")),
        }
    }

    fn function(
        &mut self,
        name: &str,
        _: &[horizon_polytone::expr::Value],
    ) -> std::result::Result<horizon_polytone::expr::Value, String> {
        Err(format!("{name} is not available to block colormaps"))
    }
}

/// Turns Polytone layers into vanilla entries, compiling expressions against the frame.
struct Resolver {
    frame: Arc<RwLock<Frame>>,
    configs: Arc<horizon_polytone::pack::Configs>,
    /// Where the packs' colormaps are, and the ones loaded so far (`None`: missing).
    pack_root: Option<ResourceSource>,
    colormaps: ColormapCache,
}

/// Colormaps by id, loaded once for all three dimensions' stacks.
type ColormapCache = Arc<std::sync::Mutex<HashMap<String, Option<Arc<Colormap>>>>>;

impl Resolver {
    /// A Polytone layer as a vanilla entry: `Some(None)` removes the attribute's entry, `None`
    /// is a value not supported yet (colormaps) or a broken one.
    fn entry(
        &self,
        attribute: &'static Attribute,
        layer: &horizon_polytone::Layer,
    ) -> Option<Option<Entry>> {
        use horizon_polytone::{Argument, Layer, Modifier};
        let (modifier, argument) = match layer {
            Layer::Remove => return Some(None),
            Layer::Apply {
                modifier, argument, ..
            } => (modifier, argument),
        };
        let op = match modifier {
            Modifier::Override => "override",
            Modifier::Add => "add",
            Modifier::Subtract => "subtract",
            Modifier::Multiply => "multiply",
            Modifier::Minimum => "minimum",
            Modifier::Maximum => "maximum",
            Modifier::AlphaBlend => "alpha_blend",
            Modifier::BlendToGray => "blend_to_gray",
            Modifier::And => "and",
            Modifier::Nand => "nand",
            Modifier::Or => "or",
            Modifier::Nor => "nor",
            Modifier::Xor => "xor",
            Modifier::Xnor => "xnor",
        };
        let json = match argument {
            Argument::Number(n) => Json::from(*n),
            Argument::Bool(b) => Json::Bool(*b),
            // Polytone colours may leave out the `#`; vanilla's codec wants it, 6 digits for RGB.
            Argument::Color(c) if attribute.kind == Kind::RgbColor => {
                Json::String(format!("#{:06x}", c & 0x00ff_ffff))
            }
            Argument::Color(c) => Json::String(format!("#{c:08x}")),
            Argument::Object(o) => Json::Object(o.clone()),
            Argument::Expression(src) => return self.expression(attribute, op, src).map(Some),
            Argument::Colormap(id) => return self.colormap(attribute, op, id).map(Some),
        };
        match Entry::with_modifier(attribute, op, &json) {
            Ok(entry) => Some(Some(entry)),
            Err(e) => {
                log::warn!("{}: {e}", attribute.id);
                None
            }
        }
    }

    /// An expression value: compiled once, evaluated against the frame each time the layer
    /// applies, its result read as the modifier's argument (a number, a boolean, or a packed
    /// colour for colour attributes).
    fn expression(
        &self,
        attribute: &'static Attribute,
        op: &'static str,
        src: &str,
    ) -> Option<Entry> {
        let program = match horizon_polytone::expr::Program::compile(src) {
            Ok(program) => program,
            Err(e) => {
                log::warn!("{}: {e}", attribute.id);
                return None;
            }
        };
        let (frame, configs) = (self.frame.clone(), self.configs.clone());
        let f = move |value: &Value| -> Option<Entry> {
            let frame = frame.read().ok()?;
            let mut host = FrameHost {
                frame: &frame,
                configs: &configs,
                value: as_number(value),
                seed: 0,
            };
            let json = match program.eval(&mut host).ok()? {
                horizon_polytone::expr::Value::Bool(b) => Json::Bool(b),
                result => Json::from(result.num()),
            };
            // A number out of the attribute's range is clamped into it, as the sampled value is
            // (`AttributeRange.sanitize`), not dropped: a pack's fog end that goes negative deep
            // underground is the thickest fog, not the default.
            Entry::with_modifier(attribute, op, &json).ok().or_else(|| {
                let n = json.as_f64()? as f32;
                let Value::Float(clamped) = attribute.sanitize(Value::Float(n)) else {
                    return None;
                };
                Entry::with_modifier(attribute, op, &Json::from(clamped)).ok()
            })
        };
        Some(Entry::Dynamic(
            horizon_world::environment_attributes::Dynamic(Arc::new(f)),
        ))
    }

    /// A colormap value: sampled whenever its layer applies, its colour the modifier's argument
    /// (`#rrggbb` on RGB attributes, `#aarrggbb` on ARGB ones).
    fn colormap(&self, attribute: &'static Attribute, op: &'static str, id: &str) -> Option<Entry> {
        let root = self.pack_root.as_ref()?;
        let colormap = self
            .colormaps
            .lock()
            .ok()?
            .entry(id.to_owned())
            .or_insert_with(|| Colormap::load(root, id).map(Arc::new))
            .clone()?;
        let (frame, configs) = (self.frame.clone(), self.configs.clone());
        let rgb = attribute.kind == Kind::RgbColor;
        let f = move |value: &Value| -> Option<Entry> {
            let frame = frame.read().ok()?;
            let mut host = FrameHost {
                frame: &frame,
                configs: &configs,
                value: as_number(value),
                seed: 0,
            };
            let color = colormap.sample(&mut host)?;
            let text = if rgb {
                format!("#{:06x}", color & 0x00ff_ffff)
            } else {
                format!("#{color:08x}")
            };
            Entry::with_modifier(attribute, op, &Json::String(text)).ok()
        };
        Some(Entry::Dynamic(
            horizon_world::environment_attributes::Dynamic(Arc::new(f)),
        ))
    }

    /// Applies a group of Polytone layers to `map`: entries set or replaced, `REMOVE` drops
    /// them.
    fn apply(&self, map: &mut AttributeMap, group: &horizon_polytone::Attributes) {
        for (id, layer) in group {
            let Some(attribute) = attribute(id) else {
                log::warn!("unknown attribute {id}");
                continue;
            };
            match self.entry(attribute, layer) {
                // A computed value that can't decide (a transparent colormap pixel, a failing
                // expression) falls back to the entry it replaces: the value before the pack.
                Some(Some(Entry::Dynamic(f))) => match map.get(attribute).cloned() {
                    Some(original) => {
                        let fallback = move |v: &Value| (f.0)(v).or_else(|| Some(original.clone()));
                        let entry =
                            horizon_world::environment_attributes::Dynamic(Arc::new(fallback));
                        map.set(attribute, Entry::Dynamic(entry));
                    }
                    None => map.set(attribute, Entry::Dynamic(f)),
                },
                Some(Some(entry)) => map.set(attribute, entry),
                Some(None) => map.remove(attribute),
                None => {}
            }
        }
    }
}

/// The biome ids a `#tag` (`data/<namespace>/tags/worldgen/biome/<path>.json`) holds, nested
/// tags included.
fn biome_tag(
    root: &ResourceSource,
    tag: &str,
    cache: &mut HashMap<String, HashSet<String>>,
) -> HashSet<String> {
    if let Some(hit) = cache.get(tag) {
        return hit.clone();
    }
    cache.insert(tag.to_owned(), HashSet::new());
    let (namespace, path) = tag.split_once(':').unwrap_or(("minecraft", tag));
    let file = format!("data/{namespace}/tags/worldgen/biome/{path}.json");
    let mut out = HashSet::new();
    if let Ok(json) = root
        .read(&file)
        .map_err(|e| e.to_string())
        .and_then(|bytes| serde_json::from_slice::<Json>(&bytes).map_err(|e| e.to_string()))
    {
        out.extend(
            horizon_world::tag_layers::TagLayers::from_file(&json)
                .build(|inner| biome_tag(root, inner, cache).into_iter().collect())
                .into_iter()
                .map(|id| {
                    if id.contains(':') {
                        id
                    } else {
                        format!("minecraft:{id}")
                    }
                }),
        );
    }
    cache.insert(tag.to_owned(), out.clone());
    out
}

/// The timeline ids a dimension type's `timelines` names: an id, a `#tag` or a list,
/// tags resolved through `tags/timeline/` (their entries may be `{"id", "required"}`).
fn timeline_ids(root: &ResourceSource, json: &Json, out: &mut Vec<String>) {
    use horizon_assets::resource_source::read_resource_stack;
    use horizon_world::tag_layers::TagLayers;

    let mut bound = None;
    let specs = json
        .as_array()
        .map_or_else(|| std::slice::from_ref(json), Vec::as_slice);
    for spec in specs {
        let Some(id) = horizon_world::tag_layers::entry_id(spec) else {
            continue;
        };
        let removes = spec.get("remove").and_then(Json::as_bool) == Some(true);
        let mut apply = |member: &str| {
            if removes {
                out.retain(|kept| kept != member);
            } else if !out.iter().any(|kept| kept == member) {
                out.push(member.to_owned());
            }
        };
        let Some(tag) = id.strip_prefix('#') else {
            apply(id);
            continue;
        };
        let tags = bound.get_or_insert_with(|| {
            let mut raw = HashMap::<String, TagLayers>::new();
            for path in root.list_under("data", &["tags/timeline"]) {
                let Some((namespace, file)) =
                    path.strip_prefix("data/").and_then(|p| p.split_once('/'))
                else {
                    continue;
                };
                let Some(name) = file
                    .strip_prefix("tags/timeline/")
                    .and_then(|p| p.strip_suffix(".json"))
                else {
                    continue;
                };
                for bytes in read_resource_stack(&[root], &path, u64::MAX) {
                    match serde_json::from_slice(&bytes) {
                        Ok(file) => raw
                            .entry(format!("{namespace}:{name}"))
                            .or_default()
                            .push(&file),
                        Err(e) => log::warn!("timeline tag {path} skipped: {e}"),
                    }
                }
            }
            TagLayers::resolve_all(raw, |id| {
                let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
                root.contains(&format!("data/{namespace}/timeline/{path}.json"))
            })
        });
        let tag = horizon_core::identifier::parse_or_keep(tag);
        for member in tags.get(&tag).into_iter().flatten() {
            apply(member);
        }
    }
}

impl Environment {
    pub fn load(root: &ResourceSource) -> Result<Self> {
        Self::load_dimension(root, "overworld")
    }

    /// `EnvironmentAttributeSystem.addDefaultLayers` for a dimension type: its attributes, a
    /// biome layer for every attribute some biome sets, its timelines (in tag order), and the
    /// weather where `Level.canHaveWeather` (sky light, no ceiling, not the End).
    pub fn load_dimension(root: &ResourceSource, dimension: &str) -> Result<Self> {
        Self::load_dimension_with(root, dimension, &PackModifiers::default())
    }

    /// The same with resource packs' Polytone modifiers (wiki "Environment Attributes"): a
    /// dimension modifier's `base` changes the dimension's own entries, `rain` and `thunder`
    /// the weather's, `post_process` adds a layer after all others; a biome modifier's `base`
    /// changes the biome's entries, `post_process` adds a biome layer after the weather.
    /// Modifiers apply lowest priority first, so the highest wins.
    pub fn load_dimension_with(
        root: &ResourceSource,
        dimension: &str,
        packs: &PackModifiers,
    ) -> Result<Self> {
        Self::load_dimension_attributes(root, dimension, packs, &Json::Null, None, None, &[])
    }

    /// Builds the data attributes first, then applies the selected resource packs.
    fn load_dimension_attributes(
        root: &ResourceSource,
        dimension: &str,
        packs: &PackModifiers,
        extra: &Json,
        level: Option<&str>,
        bound: Option<&[&Timeline]>,
        test_layers: &[&Timeline],
    ) -> Result<Self> {
        let mut json: Json = serde_json::from_slice(
            &root.read(&format!("data/minecraft/dimension_type/{dimension}.json"))?,
        )?;
        if let Some(attributes) = extra["attributes"].as_object() {
            if !json["attributes"].is_object() {
                json["attributes"] = Json::Object(Default::default());
            }
            if let Some(own) = json["attributes"].as_object_mut() {
                own.extend(attributes.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
        if !extra["timelines"].is_null() {
            json["timelines"] = extra["timelines"].clone();
        }
        // Pack targets and the End weather exception follow the level, which may use
        // another dimension type's base file.
        let default_id;
        let id = if let Some(level) = level {
            level
        } else {
            default_id = format!("minecraft:{dimension}");
            &default_id
        };
        let tags = crate::pack_tags::Tags::new(root);
        let mine: Vec<_> = packs
            .dimensions
            .iter()
            .filter(|m| {
                m.targets
                    .matches(id, |tag| tags.contains("dimension_type", tag, id))
            })
            .collect();
        let frame = Arc::new(RwLock::new(Frame::default()));
        let resolver = Resolver {
            frame: frame.clone(),
            configs: Arc::new(packs.configs.clone()),
            pack_root: packs.root.clone(),
            colormaps: packs.colormaps.clone(),
        };
        let mut dimension_map = match json.get("attributes").filter(|a| !a.is_null()) {
            Some(a) => AttributeMap::parse(a)?,
            None => AttributeMap::default(),
        };
        let (mut rain, mut thunder) = horizon_world::environment_system::weather_maps();
        let mut dimension_post = AttributeMap::default();
        for m in &mine {
            resolver.apply(&mut dimension_map, &m.base);
            resolver.apply(&mut rain, &m.rain);
            resolver.apply(&mut thunder, &m.thunder);
            resolver.apply(&mut dimension_post, &m.post_process);
        }
        let mut builder = Builder::default();
        builder.constant_layer(&dimension_map);
        // Without biome data (a bare dimension type), there is no biome layer.
        let mut biomes = HashMap::new();
        let mut post = HashMap::new();
        let tags = std::cell::RefCell::new(HashMap::new());
        for namespace in root.namespaces("data") {
            if !horizon_core::level_id::valid_level_namespace(&namespace) {
                log::debug!("skipping biome namespace with invalid id: {namespace}");
                continue;
            }
            let prefix = format!("data/{namespace}/worldgen/biome/");
            for file in root.list(&prefix) {
                let Some(path) = file
                    .strip_prefix(&prefix)
                    .and_then(|s| s.strip_suffix(".json"))
                else {
                    continue;
                };
                if !horizon_core::level_id::valid_level_path(path) {
                    log::debug!("skipping biome with invalid path: {file}");
                    continue;
                }
                let bytes = match root.read(&file) {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        log::warn!("biome {file}: {e}");
                        continue;
                    }
                };
                let biome: Json = match serde_json::from_slice(&bytes) {
                    Ok(biome) => biome,
                    Err(e) => {
                        log::warn!("biome {file}: {e}");
                        continue;
                    }
                };
                let name = format!("{namespace}:{path}");
                let (mut map, has_local_attributes) =
                    match biome.get("attributes").filter(|a| !a.is_null()) {
                        Some(a) => match AttributeMap::parse(a) {
                            Ok(map) => (map, true),
                            Err(e) => {
                                log::warn!("biome {}: {e}", file);
                                continue;
                            }
                        },
                        None => (AttributeMap::default(), false),
                    };
                let mut post_map = AttributeMap::default();
                for m in &packs.biomes {
                    let in_tag =
                        |tag: &str| biome_tag(root, tag, &mut tags.borrow_mut()).contains(&name);
                    if m.targets.matches(&name, in_tag) {
                        resolver.apply(&mut map, &m.base);
                        resolver.apply(&mut post_map, &m.post_process);
                    }
                }
                if !post_map.is_empty() {
                    post.insert(name.clone(), post_map);
                }
                if has_local_attributes || !map.is_empty() {
                    biomes.insert(name, map);
                }
            }
        }
        builder.biome_layer(biomes.values());
        // A world's own biome can define a numeric layer absent from the
        // built-in biomes. It precedes the level's timelines and weather.
        for attr in &horizon_world::environment_attributes::ATTRIBUTES {
            if attr.positional() && attr.numeric() {
                builder.biome_layer_for(attr);
            }
        }
        // A world's biome can set `visual/moon_phase` where no loaded biome does (a data
        // pack's biome, in a level whose timelines have no moon): the layer must exist for
        // a positional read of that biome's map, before the timeline layers below.
        if let Some(moon_phase) = attribute("visual/moon_phase") {
            builder.biome_layer_for(moon_phase);
        }
        let mut ids = Vec::new();
        if let Some(timelines) = bound {
            for timeline in timelines {
                builder.timeline_layer(timeline);
            }
        } else {
            timeline_ids(root, &json["timelines"], &mut ids);
        }
        for id in ids {
            let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", &id));
            let file = format!("data/{namespace}/timeline/{path}.json");
            match root
                .read(&file)
                .map_err(|e| e.to_string())
                .and_then(|bytes| serde_json::from_slice::<Json>(&bytes).map_err(|e| e.to_string()))
                .and_then(|t| Timeline::parse(&t))
            {
                Ok(timeline) => {
                    builder.timeline_layer(&timeline);
                }
                Err(e) => log::warn!("timeline {id}: {e}"),
            }
        }
        // Level.canHaveWeather uses the synced type's flags, not the local file's.
        let flag = |key: &str| extra[key].as_bool().or_else(|| json[key].as_bool());
        let weather = flag("has_skylight") == Some(true)
            && flag("has_ceiling") != Some(true)
            && id != "minecraft:the_end";
        if weather {
            builder.weather_layers_with(&rain, &thunder);
        }
        for timeline in test_layers {
            builder.timeline_layer(timeline);
        }
        builder.biome_post_layer(post.values());
        builder.constant_layer(&dimension_post);
        Ok(Self {
            held: fixed_time_of(extra).or_else(|| fixed_time_of(&json)),
            system: Arc::new(builder.build()),
            source: root.clone(),
            dimension: dimension.to_owned(),
            packs: packs.clone(),
            frame,
            biomes: biome_maps::share(biomes),
            post,
        })
    }

    /// Sets what the packs' expressions read for the next samples.
    pub fn set_frame(&self, frame: Frame) {
        if let Ok(mut f) = self.frame.write() {
            *f = frame;
        }
    }

    /// A biome's attribute map (by id, `minecraft:plains`), as the packs left it.
    pub fn biome(&self, id: &str) -> Option<&AttributeMap> {
        self.biomes.get(id)
    }

    /// The server's frozen stack for a loot roll, before any provider is read.
    pub fn loot_environment(
        &self,
        weather: (f32, f32),
        biome: Option<&crate::biome::BiomeInfo>,
    ) -> horizon_world::loot::LootEnvironment {
        horizon_world::loot::LootEnvironment {
            system: self.system.clone(),
            biome: biome.map(|b| b.attributes.clone()),
            weather,
            held_time: self.held,
        }
    }

    /// A biome's post-process map from the packs, if any sets one.
    pub fn biome_post(&self, id: &str) -> Option<&AttributeMap> {
        self.post.get(id)
    }

    /// Whether packs added post-process biome layers (the frame then mixes them too).
    pub fn has_biome_post(&self) -> bool {
        !self.post.is_empty()
    }

    /// Replaces the levels' own dimension types (their `attributes` and `timelines`), at a world's
    /// load. The table is leaked: one small entry per level and world load.
    pub fn set_level_attributes(levels: Vec<(String, Json)>) {
        let table = levels
            .into_iter()
            .map(|(id, attributes)| {
                let entry = Box::leak(Box::new((attributes, OnceLock::new())));
                (id, &*entry)
            })
            .collect();
        *LEVELS.write().unwrap_or_else(|e| e.into_inner()) = table;
    }

    /// The dimension types [`set_level_attributes`](Self::set_level_attributes) holds, by level.
    pub fn level_types() -> Vec<(String, &'static Json)> {
        let table = LEVELS.read().unwrap_or_else(|e| e.into_inner());
        table
            .iter()
            .map(|(id, entry)| (id.clone(), &entry.0))
            .collect()
    }

    /// `base` with the attributes a level's dimension type set over it, for a level a mod or a
    /// data pack added; `base` itself for any other, or when the attributes are refused.
    pub fn for_level<'a>(level: &str, base: &'a Environment) -> &'a Environment {
        let entry = LEVELS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(level)
            .copied();
        let Some((attributes, made)) = entry else {
            return base;
        };
        made.get_or_init(|| {
            Self::load_dimension_attributes(
                &base.source,
                &base.dimension,
                &base.packs,
                attributes,
                None,
                None,
                &[],
            )
            .map_err(|e| log::warn!("dimension {level}: attributes refused: {e}"))
            .ok()
        })
        .as_ref()
        .unwrap_or(base)
    }

    /// `base` with the `attributes` and `timelines` of the dimension type `extra` over it, owned:
    /// what a client of a server keeps for the level the server's type describes. A timeline the
    /// client has no file for is skipped with a warning. None when the type's attributes are
    /// refused.
    pub fn with_type(base: &Environment, extra: &Json) -> Option<Environment> {
        Self::with_level_type(base, extra, None, None)
    }

    /// The server's type supplies the base data. The level key selects pack modifiers
    /// and controls the End weather exception, even when it differs from the type id.
    pub fn with_level_type(
        base: &Environment,
        extra: &Json,
        level: Option<&str>,
        packed: Option<&Environment>,
    ) -> Option<Environment> {
        let resources = packed.unwrap_or(base);
        Self::load_dimension_attributes(
            &resources.source,
            &base.dimension,
            &resources.packs,
            extra,
            level,
            None,
            &[],
        )
        .map_err(|e| log::warn!("the server's dimension type: attributes refused: {e}"))
        .ok()
    }

    /// `EnvironmentAttributeSystem.addDefaultLayers` using the open world's
    /// holders. Test layers follow weather, unlike dimension timelines.
    pub fn with_timelines(
        &self,
        dimension: &Json,
        timelines: &[&Timeline],
        test_layers: &[&Timeline],
    ) -> Result<Self> {
        self.with_level_timelines(dimension, None, None, timelines, test_layers)
    }

    /// `with_timelines` with an optional level key and resource-pack overlay.
    pub fn with_level_timelines(
        &self,
        dimension: &Json,
        level: Option<&str>,
        packed: Option<&Environment>,
        timelines: &[&Timeline],
        test_layers: &[&Timeline],
    ) -> Result<Self> {
        let resources = packed.unwrap_or(self);
        Self::load_dimension_attributes(
            &resources.source,
            &self.dimension,
            &resources.packs,
            dimension,
            level,
            Some(timelines),
            test_layers,
        )
    }

    /// `EnvironmentAttributeSystem.getValue` of one attribute, or its dimension value without
    /// a biome.
    pub fn value(&self, id: &str, at: &Sample) -> Option<Value> {
        let attribute = attribute(id)?;
        let biome = |_full_resolution: bool| at.biome;
        let day_time = self.held.unwrap_or(at.day_time);
        let clock = |clock: &str| match at.clock {
            Some(resolve) if self.held.is_none() => resolve(clock),
            _ => day_time,
        };
        let post_biome = |_full_resolution: bool| at.post_biome;
        let conditions = Conditions {
            rain: at.rain,
            thunder: at.thunder,
            blend: at.blend,
            biome: &biome,
            clock: &clock,
            post_blend: at.post_blend,
            post_biome: Some(&post_biome),
        };
        match (at.blend, at.biome) {
            (None, None) => self.system.dimension_value(attribute, &conditions),
            _ => self.system.value(attribute, &conditions),
        }
    }

    /// Whether a timeline layer evaluates this attribute (`addDynamicLayers`).
    pub fn has_timeline_layer(&self, id: &str) -> bool {
        attribute(id).is_some_and(|a| self.system.has_timeline_layer(a))
    }

    /// `EnvironmentAttributeSystem.getValue(attribute, pos)` with no interpolator: the biome
    /// layer reads one biome, `full` for an attribute with full-resolution biomes
    /// (`BiomeManager.getBiome`), `noise` for the others (`getNoiseBiomeAtPosition`). Each
    /// timeline track reads the clock it names through `clock` (`ClockManager.getTotalTicks`).
    pub fn value_at(
        &self,
        id: &str,
        clock: &dyn Fn(&str) -> i64,
        weather: (f32, f32),
        noise: Option<&AttributeMap>,
        full: Option<&AttributeMap>,
    ) -> Option<Value> {
        self.value_at_post(id, clock, weather, [noise, full], [None; 2])
    }

    /// `value_at` with the packs' post-process map of each biome over the weather, as the drawn
    /// environment has it: `[noise, full]` of both.
    pub fn value_at_post(
        &self,
        id: &str,
        clock: &dyn Fn(&str) -> i64,
        weather: (f32, f32),
        biomes: [Option<&AttributeMap>; 2],
        post: [Option<&AttributeMap>; 2],
    ) -> Option<Value> {
        let attribute = attribute(id)?;
        let biome = |full_resolution: bool| biomes[usize::from(full_resolution)];
        let post_biome = |full_resolution: bool| post[usize::from(full_resolution)];
        let clock = |name: &str| self.held.unwrap_or_else(|| clock(name));
        let conditions = Conditions {
            rain: weather.0,
            thunder: weather.1,
            blend: None,
            biome: &biome,
            clock: &clock,
            post_blend: None,
            post_biome: Some(&post_biome),
        };
        self.system.value(attribute, &conditions)
    }

    /// The sky state the renderer draws.
    pub fn sample(&self, at: &Sample) -> Sky {
        let float = |id: &str| match self.value(id, at) {
            Some(Value::Float(f)) => f,
            _ => 0.0,
        };
        let rgb = |id: &str| match self.value(id, at) {
            Some(Value::Rgb(c)) => c,
            _ => [0.0; 3],
        };
        let argb = |id: &str| match self.value(id, at) {
            Some(Value::Argb(c)) => c,
            _ => [0.0; 4],
        };
        Sky {
            sky_color: rgb("visual/sky_color"),
            fog_color: rgb("visual/fog_color"),
            sky_light_factor: float("visual/sky_light_factor"),
            lightmap_world: 0,
            lightmap_weather: (at.rain, at.thunder),
            lightning_flash: false,
            sky_light_color: rgb("visual/sky_light_color"),
            block_light_tint: rgb("visual/block_light_tint"),
            ambient_light_color: rgb("visual/ambient_light_color"),
            sun_angle: float("visual/sun_angle"),
            moon_angle: float("visual/moon_angle"),
            // `SkyRenderer.extractRenderState`: the moon phase is the
            // `visual/moon_phase` attribute's value (the `minecraft:moon`
            // timeline's, or a dimension's own), `FULL_MOON` where no layer
            // sets it (the Nether and the End keep the default).
            moon_phase: moon_phase_index(self.value("visual/moon_phase", at)),
            star_angle: float("visual/star_angle"),
            star_brightness: float("visual/star_brightness"),
            sunrise_color: argb("visual/sunrise_sunset_color"),
            cloud_color: argb("visual/cloud_color"),
            sky_light_level: float("gameplay/sky_light_level"),
            fog_start: float("visual/fog_start_distance"),
            fog_end: float("visual/fog_end_distance"),
            cloud_fog_end: float("visual/cloud_fog_end_distance"),
            cloud_height: float("visual/cloud_height"),
        }
    }
}

/// `MoonPhase.index` of a sampled `visual/moon_phase` value: its serialized
/// name (`MoonPhase.values` order), `FULL_MOON` (0) for the attribute's
/// default and anything unrecognized.
fn moon_phase_index(value: Option<Value>) -> u32 {
    let Some(Value::Other(name)) = value else {
        return 0;
    };
    match name.as_str() {
        Some("waning_gibbous") => 1,
        Some("third_quarter") => 2,
        Some("waning_crescent") => 3,
        Some("new_moon") => 4,
        Some("waxing_crescent") => 5,
        Some("first_quarter") => 6,
        Some("waxing_gibbous") => 7,
        _ => 0,
    }
}

/// `Level.updateSkyBrightness`'s darkening: from the sky light level, a dimension value.
pub fn sky_darken(environment: &Environment, day_time: i64, rain: f32, thunder: f32) -> i32 {
    let level = match environment.value(
        "gameplay/sky_light_level",
        &Sample {
            day_time,
            rain,
            thunder,
            ..Sample::default()
        },
    ) {
        Some(Value::Float(level)) => level,
        _ => 0.0,
    };
    // Truncate the raw light level without a lossy normalize / denormalize round trip.
    (15.0 - level) as i32
}

#[cfg(test)]
mod tests;
