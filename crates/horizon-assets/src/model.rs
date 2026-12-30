//! The 26.4 cuboid model format, before parent resolution and quad baking.
//!
//! Absent geometry differs from an explicit empty element list. Explicit null
//! elements, faces and display transforms are retained as the native decoder
//! does; render preparation must diagnose these before baking.
use crate::json::*;
use serde_json::value::RawValue;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction {
    Down,
    Up,
    North,
    South,
    West,
    East,
}
impl Direction {
    pub const ALL: [Self; 6] = [
        Self::Down,
        Self::Up,
        Self::North,
        Self::South,
        Self::West,
        Self::East,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
            Self::North => "north",
            Self::South => "south",
            Self::West => "west",
            Self::East => "east",
        }
    }
    pub fn by_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|direction| direction.name() == name)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiLight {
    Front,
    Side,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Material {
    pub sprite: String,
    pub force_translucent: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextureSlot {
    Reference(String),
    Material(Material),
}
#[derive(Clone, Debug, PartialEq)]
pub struct CuboidModel {
    pub parent: Option<String>,
    pub loader: Option<Loader>,
    pub ambient_occlusion: Option<bool>,
    pub gui_light: Option<GuiLight>,
    pub textures: BTreeMap<String, TextureSlot>,
    pub elements: Option<Vec<Option<Element>>>,
    pub display: Option<ItemTransforms>,
    /// NeoForge's `render_type`, without a `minecraft:` prefix.
    pub render_type: Option<String>,
    /// A model's `visibility`: an obj object or composite child name to shown; absent is shown.
    pub visibility: BTreeMap<String, bool>,
    /// NeoForge's root `transform`; absent is the identity. A model that sets one
    /// replaces, rather than merges with, its parent's.
    pub transform: Option<ModelTransform>,
}
/// A custom model loader's payload; a model inherits its parent's loader unless it names its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Loader {
    /// `neoforge:composite`: children in document order.
    Composite {
        children: Vec<(String, Arc<CuboidModel>)>,
        /// Child name to shown; a child absent from the map is shown.
        visibility: BTreeMap<String, bool>,
    },
    /// `neoforge:empty` (also spelled `forge:empty`): builds no geometry at all.
    /// The model's texture slots still resolve, so a `particle` slot is kept.
    Empty,
    /// `neoforge:obj`: `model` and `mtl_override` are asset locations.
    Obj {
        model: String,
        flip_v: bool,
        shade_quads: Option<bool>,
        mtl_override: Option<String>,
    },
    /// A loader a native mod registered ([`crate::model_loaders`]): the model's JSON object,
    /// which its mod reads.
    Registered {
        kind: String,
        config: Arc<serde_json::Value>,
    },
    /// A loader nobody registered: it adds no geometry.
    Unknown(String),
}
/// NeoForge's `neoforge_data` of an element or a face; a face's keys win.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NeoforgeData {
    pub block_light: Option<u8>,
    pub sky_light: Option<u8>,
    /// ARGB.
    pub color: Option<i32>,
    pub ambient_occlusion: Option<bool>,
}
impl NeoforgeData {
    /// `self` over `base`, key by key.
    pub fn over(self, base: Self) -> Self {
        Self {
            block_light: self.block_light.or(base.block_light),
            sky_light: self.sky_light.or(base.sky_light),
            color: self.color.or(base.color),
            ambient_occlusion: self.ambient_occlusion.or(base.ambient_occlusion),
        }
    }
    fn decode(raw: &RawValue) -> Result<Self> {
        let obj = object(raw)?;
        let light = |key: &str| -> Result<Option<u8>> {
            Ok(obj
                .get(key)
                .map(|r| integer(r))
                .transpose()?
                .map(|v| v.clamp(0, 15) as u8))
        };
        // Some mods spell both lights as one `light_emission`.
        let emission = light("light_emission")?;
        let color = match obj.get("color") {
            Some(raw) if raw.get().starts_with('"') => {
                let text = string(raw)?;
                let text = text.trim();
                let hex = text
                    .strip_prefix('#')
                    .or_else(|| text.strip_prefix("0x"))
                    .or_else(|| text.strip_prefix("0X"));
                match hex {
                    Some(hex) => u32::from_str_radix(hex, 16).ok().map(|v| v as i32),
                    None => text.parse::<u32>().ok().map(|v| v as i32),
                }
            }
            Some(raw) => Some(integer(raw)?),
            None => None,
        };
        Ok(Self {
            block_light: light("block_light")?.or(emission),
            sky_light: light("sky_light")?.or(emission),
            color,
            ambient_occlusion: obj
                .get("ambient_occlusion")
                .map(|r| boolean(r))
                .transpose()?,
        })
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub faces: BTreeMap<Direction, Option<Face>>,
    pub rotation: Option<ElementRotation>,
    pub shade_direction_override: Option<Direction>,
    pub light_emission: u8,
    pub neoforge_data: Option<NeoforgeData>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub cull: Option<Direction>,
    pub tint_index: i32,
    pub texture: String,
    pub uv: Option<[f32; 4]>,
    /// Normalized counterclockwise quadrants, in the range 0..4.
    pub rotation: u8,
    /// A face-level `light_emission`, which wins over its element's.
    pub light_emission: Option<u8>,
    pub neoforge_data: Option<NeoforgeData>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}
#[derive(Clone, Debug, PartialEq)]
pub enum RotationValue {
    SingleAxis { axis: Axis, angle: f32 },
    EulerXyz([f32; 3]),
}
#[derive(Clone, Debug, PartialEq)]
pub struct ElementRotation {
    /// Block units, converted from model coordinates during decoding.
    pub origin: [f32; 3],
    pub value: RotationValue,
    pub rescale: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ItemTransform {
    pub rotation: [f32; 3],
    pub translation: [f32; 3],
    pub scale: [f32; 3],
}
/// Missing transforms inherit later. Explicit identity and null values do not.
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayTransform {
    Inherit,
    Explicit(Option<ItemTransform>),
}
pub const DISPLAY_CONTEXTS: [&str; 9] = [
    "thirdperson_lefthand",
    "thirdperson_righthand",
    "firstperson_lefthand",
    "firstperson_righthand",
    "head",
    "gui",
    "ground",
    "fixed",
    "on_shelf",
];
#[derive(Clone, Debug, PartialEq)]
pub struct ItemTransforms {
    pub contexts: [DisplayTransform; 9],
}

/// NeoForge's root model `transform`, as an affine map of model-space positions
/// (block units, corner at the origin) before any blockstate transform.
/// The object form's `origin` is the pivot the rotation and scale act about,
/// so its translation already folds that pivot in by decode time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelTransform {
    /// `[linear 3x3 | translation]` rows.
    pub rows: [[f32; 4]; 3],
    identity: bool,
}
impl ModelTransform {
    pub const IDENTITY: Self = Self {
        rows: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        identity: true,
    };
    fn from_rows(rows: [[f32; 4]; 3]) -> Self {
        Self {
            identity: rows == Self::IDENTITY.rows,
            rows,
        }
    }
    /// Whether applying this transform is a no-op, bit for bit.
    pub fn is_identity(self) -> bool {
        self.identity
    }
    pub fn position(self, value: [f32; 3]) -> [f32; 3] {
        if self.identity {
            return value;
        }
        self.rows
            .map(|r| r[0] * value[0] + (r[1] * value[1] + (r[2] * value[2] + r[3])))
    }
    /// The cardinal direction nearest to `direction` turned by the linear part.
    pub fn direction(self, direction: Direction) -> Direction {
        if self.identity {
            return direction;
        }
        let vector = match direction {
            Direction::Down => [0.0, -1.0, 0.0],
            Direction::Up => [0.0, 1.0, 0.0],
            Direction::North => [0.0, 0.0, -1.0],
            Direction::South => [0.0, 0.0, 1.0],
            Direction::West => [-1.0, 0.0, 0.0],
            Direction::East => [1.0, 0.0, 0.0],
        };
        nearest_direction(self.linear(vector))
    }
    fn linear(self, value: [f32; 3]) -> [f32; 3] {
        self.rows
            .map(|r| r[0] * value[0] + (r[1] * value[1] + r[2] * value[2]))
    }
    /// `self` after `inner`: the transform that applies `inner` first.
    pub fn compose(self, inner: Self) -> Self {
        if self.identity {
            return inner;
        }
        if inner.identity {
            return self;
        }
        let rows = std::array::from_fn(|r| {
            std::array::from_fn(|c| {
                self.rows[r][0] * inner.rows[0][c]
                    + (self.rows[r][1] * inner.rows[1][c] + self.rows[r][2] * inner.rows[2][c])
                    + if c == 3 { self.rows[r][3] } else { 0.0 }
            })
        });
        Self::from_rows(rows)
    }
}
fn nearest_direction([x, y, z]: [f32; 3]) -> Direction {
    let mut best = f32::MIN_POSITIVE;
    let mut direction = Direction::North;
    for (candidate, dot) in Direction::ALL.into_iter().zip([-y, y, -z, z, -x, x]) {
        if dot > best {
            best = dot;
            direction = candidate;
        }
    }
    direction
}

impl CuboidModel {
    /// Decode strict JSON, preserving the native parser's primitive coercions,
    /// optional inheritance fields, nullable children and f32 conversion.
    /// Like the native stream entry point, this reads one value and leaves
    /// trailing input unread. The pinned native entry point uses strict JSON.
    pub fn from_json(json: &str) -> Result<Self> {
        let raw = serde_json::Deserializer::from_str(json.strip_prefix('\u{feff}').unwrap_or(json))
            .into_iter::<&RawValue>()
            .next()
            .ok_or_else(|| error("empty model input"))??;
        validate_number_tokens(raw)?;
        Self::decode(raw)
    }
    fn decode(raw: &RawValue) -> Result<Self> {
        let obj = object(raw)?;
        let parent = obj
            .get("parent")
            .map(|r| primitive_string(r))
            .transpose()?
            .unwrap_or_default();
        let parent = if parent.is_empty() {
            None
        } else {
            Some(identifier_owned(parent)?)
        };
        let loader = obj
            .get("loader")
            .filter(|raw| raw.get() != "null")
            .map(|raw| Loader::decode(raw, &obj))
            .transpose()?;
        let ambient_occlusion = obj
            .get("ambientocclusion")
            .map(|r| boolean(r))
            .transpose()?;
        let gui_light = obj
            .get("gui_light")
            .map(|raw| match primitive_cow(raw)?.as_ref() {
                "front" => Ok(GuiLight::Front),
                "side" => Ok(GuiLight::Side),
                _ => Err(error("invalid gui light")),
            })
            .transpose()?;
        let mut textures = BTreeMap::new();
        if let Some(raw) = obj.get("textures") {
            for (key, raw) in object(raw)? {
                textures.insert(key, texture(raw)?);
            }
        }
        let elements = obj
            .get("elements")
            .map(|raw| {
                array(raw)?
                    .into_iter()
                    .map(|raw| nullable(raw, Element::decode))
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        let display = obj
            .get("display")
            .map(|r| ItemTransforms::decode(r))
            .transpose()?;
        let render_type = obj
            .get("render_type")
            .filter(|raw| raw.get().starts_with('"'))
            .map(|raw| string(raw))
            .transpose()?
            .map(|name| match name.strip_prefix("minecraft:") {
                Some(stripped) => stripped.to_owned(),
                None => name,
            });
        Ok(Self {
            parent,
            loader,
            ambient_occlusion,
            gui_light,
            textures,
            elements,
            display,
            render_type,
            visibility: visibility(&obj)?,
            transform: obj
                .get("transform")
                .filter(|raw| raw.get() != "null")
                .map(|raw| ModelTransform::decode(raw))
                .transpose()?,
        })
    }
    /// The models this one needs besides itself: its parent and its composite children's parents.
    pub fn referenced_models(&self) -> Vec<String> {
        let mut names: Vec<String> = self.parent.iter().cloned().collect();
        if let Some(Loader::Composite { children, .. }) = &self.loader {
            for (_, child) in children {
                names.extend(child.referenced_models());
            }
        }
        names
    }
}
fn visibility(obj: &Object<'_>) -> Result<BTreeMap<String, bool>> {
    let mut visibility = BTreeMap::new();
    if let Some(raw) = obj.get("visibility") {
        for (key, raw) in object(raw)? {
            visibility.insert(key, boolean(raw)?);
        }
    }
    Ok(visibility)
}
impl Loader {
    fn decode(raw: &RawValue, obj: &Object<'_>) -> Result<Self> {
        let name = primitive_string(raw)?;
        match name.as_str() {
            "neoforge:composite" => {
                let mut children = Vec::new();
                if let Some(raw) = obj.get("children") {
                    for (name, raw) in ordered_object(raw)? {
                        children.push((name, Arc::new(CuboidModel::decode(raw)?)));
                    }
                }
                Ok(Self::Composite {
                    children,
                    visibility: visibility(obj)?,
                })
            }
            "neoforge:empty" | "forge:empty" => Ok(Self::Empty),
            "neoforge:obj" => {
                let optional = |key: &str| {
                    obj.get(key)
                        .filter(|raw| raw.get() != "null")
                        .map(|raw| primitive_string(raw))
                        .transpose()
                };
                Ok(Self::Obj {
                    model: identifier_owned(
                        optional("model")?.ok_or_else(|| error("missing model"))?,
                    )?,
                    flip_v: obj
                        .get("flip_v")
                        .map(|r| boolean(r))
                        .transpose()?
                        .unwrap_or(false),
                    shade_quads: obj.get("shade_quads").map(|r| boolean(r)).transpose()?,
                    mtl_override: optional("mtl_override")?
                        .map(identifier_owned)
                        .transpose()?,
                })
            }
            kind if crate::model_loaders::is_registered(kind) => {
                let mut config = serde_json::Map::new();
                for (key, raw) in obj {
                    let value = serde_json::from_str(raw.get())
                        .map_err(|_| error("invalid model loader data"))?;
                    config.insert(key.clone(), value);
                }
                Ok(Self::Registered {
                    kind: name,
                    config: Arc::new(serde_json::Value::Object(config)),
                })
            }
            _ => Ok(Self::Unknown(name)),
        }
    }
}
fn nullable<T>(raw: &RawValue, decode: impl FnOnce(&RawValue) -> Result<T>) -> Result<Option<T>> {
    if raw.get() == "null" {
        Ok(None)
    } else {
        decode(raw).map(Some)
    }
}
fn texture(raw: &RawValue) -> Result<TextureSlot> {
    if raw.get().starts_with('"') {
        let name = string(raw)?;
        if name.is_empty() {
            return Err(error("empty texture slot value"));
        }
        if let Some(target) = name.strip_prefix('#') {
            return Ok(TextureSlot::Reference(target.to_owned()));
        }
        return Ok(TextureSlot::Material(Material {
            sprite: identifier_owned(name)?,
            force_translucent: false,
        }));
    }
    let obj = object(raw)?;
    let sprite = identifier_owned(string(required(&obj, "sprite")?)?)?;
    let force_translucent = match obj.get("force_translucent") {
        None => false,
        Some(raw) if raw.get() == "null" => false,
        Some(raw) if raw.get() == "true" => true,
        Some(raw) if raw.get() == "false" => false,
        Some(_) => return Err(error("invalid material boolean")),
    };
    Ok(TextureSlot::Material(Material {
        sprite,
        force_translucent,
    }))
}
impl Element {
    fn decode(raw: &RawValue) -> Result<Self> {
        let obj = object(raw)?;
        let from = vector(required(&obj, "from")?)?;
        let to = vector(required(&obj, "to")?)?;
        if from.iter().chain(&to).any(|v| !(-16.0..=32.0).contains(v)) {
            return Err(error("element outside model bounds"));
        }
        let rotation = obj
            .get("rotation")
            .map(|r| ElementRotation::decode(r))
            .transpose()?;
        let mut faces = BTreeMap::new();
        for (name, raw) in object(required(&obj, "faces")?)? {
            let direction =
                Direction::by_name(&name).ok_or_else(|| error("invalid face direction"))?;
            faces.insert(direction, nullable(raw, Face::decode)?);
        }
        if faces.is_empty() {
            return Err(error("element requires a face"));
        }
        let shade_direction_override = obj
            .get("shade_direction_override")
            .map(|raw| {
                Direction::by_name(&primitive_cow(raw)?)
                    .ok_or_else(|| error("invalid shade direction"))
            })
            .transpose()?;
        let light_emission = obj
            .get("light_emission")
            .map(|r| integer(r))
            .transpose()?
            .unwrap_or(0);
        if !(0..=15).contains(&light_emission) {
            return Err(error("invalid light emission"));
        }
        Ok(Self {
            from,
            to,
            faces,
            rotation,
            shade_direction_override,
            light_emission: light_emission as u8,
            neoforge_data: obj
                .get("neoforge_data")
                .map(|r| NeoforgeData::decode(r))
                .transpose()?,
        })
    }
}
impl Face {
    fn decode(raw: &RawValue) -> Result<Self> {
        let obj = object(raw)?;
        let cull = obj
            .get("cullface")
            .map(|r| primitive_cow(r))
            .transpose()?
            .and_then(|s| Direction::by_name(&s));
        let texture = primitive_string(required(&obj, "texture")?)?;
        let tint_index = obj
            .get("tintindex")
            .map(|r| integer(r))
            .transpose()?
            .unwrap_or(-1);
        let rotation = obj
            .get("rotation")
            .map(|r| integer(r))
            .transpose()?
            .unwrap_or(0)
            .rem_euclid(360);
        if rotation % 90 != 0 {
            return Err(error("face rotation must be a multiple of 90"));
        }
        let uv = obj.get("uv").map(|r| vector(r)).transpose()?;
        Ok(Self {
            cull,
            tint_index,
            texture,
            uv,
            rotation: (rotation / 90) as u8,
            light_emission: obj
                .get("light_emission")
                .map(|r| integer(r))
                .transpose()?
                .map(|v| v.clamp(0, 15) as u8),
            neoforge_data: obj
                .get("neoforge_data")
                .map(|r| NeoforgeData::decode(r))
                .transpose()?,
        })
    }
}
impl ElementRotation {
    fn decode(raw: &RawValue) -> Result<Self> {
        let obj = object(raw)?;
        let origin = vector::<3>(required(&obj, "origin")?)?.map(|v| v * 0.0625);
        let value = if obj.contains_key("axis") || obj.contains_key("angle") {
            let axis = {
                let name = primitive_cow(required(&obj, "axis")?)?;
                if name.eq_ignore_ascii_case("x") {
                    Axis::X
                } else if name.eq_ignore_ascii_case("y") {
                    Axis::Y
                } else if name.eq_ignore_ascii_case("z") {
                    Axis::Z
                } else {
                    return Err(error("invalid rotation axis"));
                }
            };
            RotationValue::SingleAxis {
                axis,
                angle: float(required(&obj, "angle")?)?,
            }
        } else if ["x", "y", "z"].iter().any(|key| obj.contains_key(*key)) {
            let mut angles = [0.0; 3];
            for (angle, key) in angles.iter_mut().zip(["x", "y", "z"]) {
                *angle = obj.get(key).map(|r| float(r)).transpose()?.unwrap_or(0.0);
            }
            RotationValue::EulerXyz(angles)
        } else {
            return Err(error("missing rotation value"));
        };
        let rescale = obj
            .get("rescale")
            .map(|r| boolean(r))
            .transpose()?
            .unwrap_or(false);
        Ok(Self {
            origin,
            value,
            rescale,
        })
    }
}
impl ItemTransform {
    fn decode(raw: &RawValue) -> Result<Self> {
        let obj = object(raw)?;
        let rotation = obj
            .get("rotation")
            .map(|r| vector(r))
            .transpose()?
            .unwrap_or([0.0; 3]);
        let translation = obj
            .get("translation")
            .map(|r| vector(r))
            .transpose()?
            .unwrap_or([0.0; 3])
            .map(|v| (v * 0.0625).clamp(-5.0, 5.0));
        let scale = obj
            .get("scale")
            .map(|r| vector(r))
            .transpose()?
            .unwrap_or([1.0; 3])
            .map(|v| v.clamp(-4.0, 4.0));
        Ok(Self {
            rotation,
            translation,
            scale,
        })
    }
}
impl ItemTransforms {
    fn decode(raw: &RawValue) -> Result<Self> {
        let obj = object(raw)?;
        let mut contexts = std::array::from_fn(|_| DisplayTransform::Inherit);
        for (transform, key) in contexts.iter_mut().zip(DISPLAY_CONTEXTS) {
            if let Some(raw) = obj.get(key) {
                *transform = DisplayTransform::Explicit(nullable(raw, ItemTransform::decode)?);
            }
        }
        for (left, right) in [(0, 1), (2, 3)] {
            if contexts[left] == DisplayTransform::Inherit {
                contexts[left] = contexts[right].clone();
            }
        }
        Ok(Self { contexts })
    }
}
const IDENTITY_QUATERNION: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
impl ModelTransform {
    /// The root `transform` forms: `"identity"`, a nested affine matrix (three
    /// rows of four, or a 4x4 whose last row is `[0, 0, 0, 1]`), or an object of
    /// `translation`, rotations, `scale` and `origin`.
    fn decode(raw: &RawValue) -> Result<Self> {
        let text = raw.get();
        if text.starts_with('"') {
            return match string(raw)?.as_str() {
                "identity" => Ok(Self::IDENTITY),
                _ => Err(error("unknown root transform")),
            };
        }
        if text.starts_with('[') {
            return Self::decode_matrix(raw);
        }
        if text.starts_with('{') {
            return Self::decode_object(&object(raw)?);
        }
        Err(error("invalid root transform"))
    }
    fn decode_matrix(raw: &RawValue) -> Result<Self> {
        let rows = array(raw)?;
        if rows.len() != 3 && rows.len() != 4 {
            return Err(error("root transform matrix must have 3 or 4 rows"));
        }
        let mut affine = [[0.0; 4]; 3];
        for (target, row) in affine.iter_mut().zip(rows.iter()) {
            *target = vector(row)?;
            finite(*target)?;
        }
        if rows.len() == 4 && vector::<4>(rows[3])? != [0.0, 0.0, 0.0, 1.0] {
            return Err(error("root transform matrix must be affine"));
        }
        Ok(Self::from_rows(affine))
    }
    fn decode_object(obj: &Object<'_>) -> Result<Self> {
        if let Some(matrix) = obj.get("matrix") {
            if obj.len() > 1 {
                return Err(error(
                    "root transform matrix cannot combine with other keys",
                ));
            }
            return Self::decode_matrix(matrix);
        }
        for key in obj.keys() {
            match key.as_str() {
                "translation" | "rotation" | "left_rotation" | "scale" | "right_rotation"
                | "post_rotation" | "post-rotation" | "origin" => {}
                _ => return Err(error("unknown root transform key")),
            }
        }
        if obj.contains_key("rotation") && obj.contains_key("left_rotation") {
            return Err(error("root transform has two left rotations"));
        }
        let right_keys = ["right_rotation", "post_rotation", "post-rotation"]
            .into_iter()
            .filter(|key| obj.contains_key(*key))
            .count();
        if right_keys > 1 {
            return Err(error("root transform has two right rotations"));
        }
        let translation = match obj.get("translation") {
            Some(raw) => finite(vector(raw)?)?,
            None => [0.0; 3],
        };
        let left = match obj.get("rotation").or_else(|| obj.get("left_rotation")) {
            Some(raw) => rotation_quaternion(raw)?,
            None => IDENTITY_QUATERNION,
        };
        let right = match obj
            .get("right_rotation")
            .or_else(|| obj.get("post_rotation"))
            .or_else(|| obj.get("post-rotation"))
        {
            Some(raw) => rotation_quaternion(raw)?,
            None => IDENTITY_QUATERNION,
        };
        let scale = match obj.get("scale") {
            None => [1.0; 3],
            Some(raw) if raw.get().starts_with('[') => finite(vector(raw)?)?,
            Some(raw) => {
                let value = float(raw)?;
                finite([value])?;
                [value; 3]
            }
        };
        let origin = match obj.get("origin") {
            // Upstream's default pivot is the opposing corner.
            None => [1.0; 3],
            Some(raw) if raw.get().starts_with('[') => finite(vector(raw)?)?,
            Some(raw) if raw.get().starts_with('"') => match string(raw)?.as_str() {
                "center" => [0.5; 3],
                "corner" => [0.0; 3],
                "opposing-corner" => [1.0; 3],
                _ => Err(error("unknown root transform origin"))?,
            },
            Some(_) => return Err(error("invalid root transform origin")),
        };
        let linear = mul3(
            mul3(
                quaternion_matrix(left),
                [
                    [scale[0], 0.0, 0.0],
                    [0.0, scale[1], 0.0],
                    [0.0, 0.0, scale[2]],
                ],
            ),
            quaternion_matrix(right),
        );
        // Rotating about the pivot: `origin + linear * (p - origin) + translation`.
        let turned_origin =
            linear.map(|r| r[0] * origin[0] + (r[1] * origin[1] + r[2] * origin[2]));
        let mut rows = [[0.0; 4]; 3];
        for axis in 0..3 {
            rows[axis] = [
                linear[axis][0],
                linear[axis][1],
                linear[axis][2],
                translation[axis] + origin[axis] - turned_origin[axis],
            ];
        }
        Ok(Self::from_rows(rows))
    }
}
fn finite<const N: usize>(values: [f32; N]) -> Result<[f32; N]> {
    if values.iter().any(|v| !v.is_finite()) {
        return Err(error("root transform value is not finite"));
    }
    Ok(values)
}
fn degrees(angle: f32) -> f32 {
    angle * (std::f32::consts::PI / 180.0)
}
fn mul3(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    std::array::from_fn(|r| {
        std::array::from_fn(|c| a[r][0] * b[0][c] + (a[r][1] * b[1][c] + a[r][2] * b[2][c]))
    })
}
fn quaternion_matrix([x, y, z, w]: [f32; 4]) -> [[f32; 3]; 3] {
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - w * z),
            2.0 * (x * z + w * y),
        ],
        [
            2.0 * (x * y + w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - w * x),
        ],
        [
            2.0 * (x * z - w * y),
            2.0 * (y * z + w * x),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ]
}
fn normalized_quaternion(q: [f32; 4]) -> Result<[f32; 4]> {
    if q.iter().any(|v| !v.is_finite()) {
        return Err(error("root transform rotation is not finite"));
    }
    let length = q.iter().map(|v| v * v).sum::<f32>();
    if !(length > 0.0 && length.is_finite()) {
        return Err(error("root transform rotation is zero-length"));
    }
    Ok(crate::math::normalize_quaternion(q))
}
/// One rotation value: a quaternion `[x, y, z, w]`, Euler degrees, an
/// axis-angle object, an Euler object, or a list of single-axis objects.
fn rotation_quaternion(raw: &RawValue) -> Result<[f32; 4]> {
    use crate::math::{quaternion_from_axis_angle, quaternion_mul, quaternion_xyz};
    let text = raw.get();
    if text.starts_with('[') {
        let values = array(raw)?;
        let Some(first) = values.first() else {
            return Err(error("empty root transform rotation"));
        };
        if first.get().starts_with('{') {
            let mut rotation = IDENTITY_QUATERNION;
            for value in values {
                rotation = quaternion_mul(rotation, axis_object_quaternion(value)?);
            }
            return normalized_quaternion(rotation);
        }
        if values.len() == 3 {
            let angles: [f32; 3] = finite(vector(raw)?)?;
            return Ok(quaternion_xyz(
                degrees(angles[0]),
                degrees(angles[1]),
                degrees(angles[2]),
            ));
        }
        if values.len() == 4 {
            return normalized_quaternion(finite(vector(raw)?)?);
        }
        return Err(error("root transform rotation must have 3 or 4 values"));
    }
    if text.starts_with('{') {
        let obj = object(raw)?;
        if obj.contains_key("axis") || obj.contains_key("angle") {
            if obj.len() != 2 {
                return Err(error("root transform axis-angle needs axis and angle"));
            }
            let angle = float(required(&obj, "angle")?)?;
            finite([angle])?;
            let axis_raw = required(&obj, "axis")?;
            let (axis, radians) = if axis_raw.get().starts_with('[') {
                (finite(vector(axis_raw)?)?, angle)
            } else if axis_raw.get().starts_with('"') {
                let unit = match string(axis_raw)?.as_str() {
                    "x" => [1.0, 0.0, 0.0],
                    "y" => [0.0, 1.0, 0.0],
                    "z" => [0.0, 0.0, 1.0],
                    _ => return Err(error("invalid root transform axis")),
                };
                (unit, degrees(angle))
            } else {
                return Err(error("invalid root transform axis"));
            };
            let length = axis.iter().map(|v| v * v).sum::<f32>();
            if !(length > 0.0 && length.is_finite()) {
                return Err(error("root transform axis is zero-length"));
            }
            let inverse = 1.0 / length.sqrt();
            let unit = axis.map(|v| v * inverse);
            return normalized_quaternion(quaternion_from_axis_angle(radians, unit));
        }
        if obj.is_empty()
            || obj
                .keys()
                .any(|key| !["x", "y", "z"].contains(&key.as_str()))
        {
            return Err(error("invalid root transform rotation object"));
        }
        let mut angles = [0.0; 3];
        for (angle, key) in angles.iter_mut().zip(["x", "y", "z"]) {
            if let Some(raw) = obj.get(key) {
                *angle = finite([float(raw)?])?[0];
            }
        }
        return Ok(quaternion_xyz(
            degrees(angles[0]),
            degrees(angles[1]),
            degrees(angles[2]),
        ));
    }
    Err(error("invalid root transform rotation"))
}
fn axis_object_quaternion(raw: &RawValue) -> Result<[f32; 4]> {
    let obj = object(raw)?;
    if obj.len() != 1 {
        return Err(error("root transform axis rotation needs one axis"));
    }
    let (key, value) = obj.iter().next().unwrap();
    let axis = match key.as_str() {
        "x" => [1.0, 0.0, 0.0],
        "y" => [0.0, 1.0, 0.0],
        "z" => [0.0, 0.0, 1.0],
        _ => return Err(error("invalid root transform axis")),
    };
    let angle = finite([float(value)?])?[0];
    Ok(crate::math::quaternion_from_axis_angle(
        degrees(angle),
        axis,
    ))
}
