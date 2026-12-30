//! Cuboid geometry in block units, including blockstate rotation and UV locking.
use crate::{
    json::*,
    model::{ModelTransform, *},
    obj::{MtlTexture, ObjFace, ObjModel},
    resolve::{ResolvedCuboidModel, ResolvedLoader},
};
mod transform;
pub use transform::BlockModelTransform;

#[derive(Clone, Debug, PartialEq)]
pub struct ModelQuad<M = Material> {
    pub positions: [[f32; 3]; 4],
    /// Normalized unit-atlas coordinates, before placement in a larger atlas.
    pub uv: [[f32; 2]; 4],
    pub facing: Direction,
    pub cull: Option<Direction>,
    pub material: M,
    pub tint_index: i32,
    pub shade_direction_override: Option<Direction>,
    /// The face's or element's `light_emission`.
    pub light_emission: u8,
    /// Least (block, sky) light the quad is drawn with: its emission, raised by `neoforge_data`.
    pub light: [u8; 2],
    /// `neoforge_data` colour (ARGB) multiplied into the quad's tint.
    pub color: Option<i32>,
    /// `neoforge_data` override of the model's ambient occlusion for this quad.
    pub ambient_occlusion: Option<bool>,
    pub render_type: Option<RenderType>,
    /// False for a loader quad that takes no directional shading.
    pub shade: bool,
}

impl<M> ModelQuad<M> {
    /// Change how the material is held without rebaking geometry or lighting.
    pub fn map_material<N>(self, f: impl FnOnce(M) -> N) -> ModelQuad<N> {
        ModelQuad {
            material: f(self.material),
            positions: self.positions,
            uv: self.uv,
            facing: self.facing,
            cull: self.cull,
            tint_index: self.tint_index,
            shade_direction_override: self.shade_direction_override,
            light_emission: self.light_emission,
            light: self.light,
            color: self.color,
            ambient_occlusion: self.ambient_occlusion,
            render_type: self.render_type,
            shade: self.shade,
        }
    }
}

/// NeoForge's `render_type` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderType {
    /// A declared render type unknown to this baker; distinct from an absent default.
    Unsupported,
    Solid,
    Cutout,
    CutoutMipped,
    Translucent,
    Tripwire,
}
impl RenderType {
    /// Accepts a bare or `minecraft:` name; others (mods' own types) are `None`.
    pub fn by_name(name: &str) -> Option<Self> {
        match name.strip_prefix("minecraft:").unwrap_or(name) {
            "solid" => Some(Self::Solid),
            "cutout" => Some(Self::Cutout),
            "cutout_mipped" => Some(Self::CutoutMipped),
            "translucent" => Some(Self::Translucent),
            "tripwire" => Some(Self::Tripwire),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ElementMatrix {
    pub rows: [[f32; 3]; 3],
    identity: bool,
}
impl ElementMatrix {
    pub fn from_rotation(rotation: &ElementRotation) -> Self {
        const DEG: f32 = std::f32::consts::PI / 180.0;
        let mut matrix = match rotation.value {
            RotationValue::SingleAxis { angle: 0.0, .. } => Self {
                rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                identity: true,
            },
            RotationValue::SingleAxis { axis, angle } => {
                let (s, c) = sin_cos(angle * DEG);
                let rows = match axis {
                    Axis::X => [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]],
                    Axis::Y => [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
                    Axis::Z => [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]],
                };
                Self {
                    rows,
                    identity: false,
                }
            }
            RotationValue::EulerXyz([x, y, z]) => {
                let (sx, cx) = sin_cos(x * DEG);
                let (sy, cy) = sin_cos(y * DEG);
                let (sz, cz) = sin_cos(z * DEG);
                let czsy = cz * sy;
                let szsy = sz * sy;
                Self {
                    rows: [
                        [cz * cy, -sz * cx + czsy * sx, -sz * -sx + czsy * cx],
                        [sz * cy, cz * cx + szsy * sx, cz * -sx + szsy * cx],
                        [-sy, cy * sx, cy * cx],
                    ],
                    identity: false,
                }
            }
        };
        if rotation.rescale && !matrix.identity {
            let scales: [f32; 3] = std::array::from_fn(|axis| {
                let basis = std::array::from_fn(|i| if i == axis { 1.0 } else { 0.0 });
                let column = matrix.direction(basis);
                let maximum = java_max(java_max(column[0].abs(), column[1].abs()), column[2].abs());
                1.0 / maximum
            });
            for (axis, scale) in scales.into_iter().enumerate() {
                for row in &mut matrix.rows {
                    row[axis] *= scale;
                }
            }
        }
        matrix
    }
    fn direction(self, value: [f32; 3]) -> [f32; 3] {
        self.rows
            .map(|r| r[0] * value[0] + (r[1] * value[1] + r[2] * value[2]))
    }
    fn position(self, value: [f32; 3]) -> [f32; 3] {
        if self.identity {
            value
        } else {
            self.rows
                .map(|r| r[0] * value[0] + (r[1] * value[1] + (r[2] * value[2] + 0.0)))
        }
    }
}
fn java_max(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else {
        a.max(b)
    }
}
/// JOML's default float path uses a double sine rounded to float, and obtains
/// cosine's magnitude from that rounded sine. Keep all subsequent steps f32.
fn sin_cos(angle: f32) -> (f32, f32) {
    let sin = f64::from(angle).sin() as f32;
    let cos = (1.0 - sin * sin).sqrt();
    let shifted = angle + std::f32::consts::FRAC_PI_2;
    let mut period =
        shifted - (shifted / std::f32::consts::TAU) as i32 as f32 * std::f32::consts::TAU;
    if period < 0.0 {
        period += std::f32::consts::TAU;
    }
    (
        sin,
        if period >= std::f32::consts::PI {
            -cos
        } else {
            cos
        },
    )
}

pub fn default_uv(from: [f32; 3], to: [f32; 3], direction: Direction) -> [f32; 4] {
    match direction {
        Direction::Down => [from[0], 16.0 - to[2], to[0], 16.0 - from[2]],
        Direction::Up => [from[0], from[2], to[0], to[2]],
        Direction::North => [16.0 - to[0], 16.0 - to[1], 16.0 - from[0], 16.0 - from[1]],
        Direction::South => [from[0], 16.0 - to[1], to[0], 16.0 - from[1]],
        Direction::West => [from[2], 16.0 - to[1], to[2], 16.0 - from[1]],
        Direction::East => [16.0 - to[2], 16.0 - to[1], 16.0 - from[2], 16.0 - from[1]],
    }
}
fn corners(from: [f32; 3], to: [f32; 3], direction: Direction) -> [[f32; 3]; 4] {
    let selectors = match direction {
        Direction::Down => [[0, 0, 1], [0, 0, 0], [1, 0, 0], [1, 0, 1]],
        Direction::Up => [[0, 1, 0], [0, 1, 1], [1, 1, 1], [1, 1, 0]],
        Direction::North => [[1, 1, 0], [1, 0, 0], [0, 0, 0], [0, 1, 0]],
        Direction::South => [[0, 1, 1], [0, 0, 1], [1, 0, 1], [1, 1, 1]],
        Direction::West => [[0, 1, 0], [0, 0, 0], [0, 0, 1], [0, 1, 1]],
        Direction::East => [[1, 1, 1], [1, 0, 1], [1, 0, 0], [1, 1, 0]],
    };
    selectors
        .map(|selector| std::array::from_fn(|i| if selector[i] == 0 { from[i] } else { to[i] }))
}
/// The cardinal direction closest to the normal of the first three vertices in draw order.
pub fn facing(vertices: &[[f32; 3]; 4]) -> Option<Direction> {
    let a: [f32; 3] = std::array::from_fn(|i| vertices[1][i] - vertices[0][i]);
    let b: [f32; 3] = std::array::from_fn(|i| vertices[2][i] - vertices[0][i]);
    let n = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let inverse_length = 1.0 / (n[0] * n[0] + (n[1] * n[1] + n[2] * n[2])).sqrt();
    let n = n.map(|v| v * inverse_length);
    if n.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mut best = 0.0;
    let mut result = None;
    for (direction, dot) in Direction::ALL
        .into_iter()
        .zip([-n[1], n[1], -n[2], n[2], -n[0], n[0]])
    {
        if dot >= 0.0 && dot > best {
            best = dot;
            result = Some(direction);
        }
    }
    result
}

pub fn bake_model(model: &ResolvedCuboidModel) -> Result<Vec<ModelQuad>> {
    bake_model_transformed(model, BlockModelTransform::new([0; 3], false))
}
pub fn bake_model_transformed(
    model: &ResolvedCuboidModel,
    transform: BlockModelTransform,
) -> Result<Vec<ModelQuad>> {
    bake_elements(model, transform, false)
}
/// Block-model baking as `UnbakedCuboidGeometry.bake` does it: an element with
/// zero extent along an axis draws no faces across that extent (a flat X
/// element keeps only its X faces, and so on).
pub fn bake_block_model(
    model: &ResolvedCuboidModel,
    transform: BlockModelTransform,
) -> Result<Vec<ModelQuad>> {
    bake_elements(model, transform, true)
}
fn bake_elements(
    model: &ResolvedCuboidModel,
    transform: BlockModelTransform,
    skip_flat: bool,
) -> Result<Vec<ModelQuad>> {
    let mut output = Vec::new();
    bake_into(
        model,
        transform,
        ModelTransform::IDENTITY,
        skip_flat,
        &mut output,
    )?;
    Ok(output)
}
/// The elements, then what the model's loader adds. `root` is the accumulated
/// root transform of any composite ancestors; this model's own root transform
/// applies inside it, so a child's transform moves its quads before an
/// ancestor composite's transform moves them again.
fn bake_into(
    model: &ResolvedCuboidModel,
    transform: BlockModelTransform,
    root: ModelTransform,
    skip_flat: bool,
    output: &mut Vec<ModelQuad>,
) -> Result<()> {
    // The empty loader builds nothing, whatever geometry the chain inherits;
    // its texture slots (a `particle` among them) still resolved above.
    if matches!(model.loader(), Some(ResolvedLoader::Empty)) {
        return Ok(());
    }
    let root = root.compose(model.transform.unwrap_or(ModelTransform::IDENTITY));
    let render_type = model
        .render_type
        .as_deref()
        .map(|name| RenderType::by_name(name).unwrap_or(RenderType::Unsupported));
    for element in model.elements() {
        let element = element
            .as_ref()
            .ok_or_else(|| error("null model element"))?;
        let matrix = element.rotation.as_ref().map(ElementMatrix::from_rotation);
        let flat = |axis: usize| skip_flat && element.from[axis] == element.to[axis];
        for (direction, face) in &element.faces {
            let drawn = match direction {
                Direction::West | Direction::East => !flat(1) && !flat(2),
                Direction::Down | Direction::Up => !flat(0) && !flat(2),
                Direction::North | Direction::South => !flat(0) && !flat(1),
            };
            if !drawn {
                continue;
            }
            let face = face.as_ref().ok_or_else(|| error("null model face"))?;
            let material = model
                .material(&face.texture)?
                .cloned()
                .unwrap_or_else(|| Material {
                    sprite: "minecraft:missingno".to_owned(),
                    force_translucent: false,
                });
            output.push(bake_face(
                element,
                face,
                *direction,
                matrix,
                material,
                transform,
                root,
                render_type,
            )?);
        }
    }
    match model.loader() {
        Some(ResolvedLoader::Composite(children)) => {
            for child in children {
                bake_into(child, transform, root, skip_flat, output)?;
            }
        }
        Some(ResolvedLoader::Obj {
            model: Some(obj),
            flip_v,
            shade,
            hidden,
        }) => bake_obj(model, obj, *flip_v, *shade, hidden, transform, root, output)?,
        Some(ResolvedLoader::Obj { model: None, .. }) | Some(ResolvedLoader::Empty) | None => {}
        Some(ResolvedLoader::Registered(quads)) => {
            for quad in quads.iter() {
                if let Some(quad) = loader_quad(model, quad, transform, root, render_type)? {
                    output.push(quad);
                }
            }
        }
    }
    Ok(())
}
/// A registered loader's quad, moved whole by the root and blockstate transforms as an obj
/// face is. A texture key the model doesn't define skips the quad with a reason.
fn loader_quad(
    model: &ResolvedCuboidModel,
    quad: &crate::model_loaders::LoaderQuad,
    transform: BlockModelTransform,
    root: ModelTransform,
    render_type: Option<RenderType>,
) -> Result<Option<ModelQuad>> {
    let Some(material) = model.material(&quad.texture)?.cloned() else {
        log::warn!(
            "model loader quad skipped: the model has no texture {:?}",
            quad.texture
        );
        return Ok(None);
    };
    let positions = quad.positions.map(|p| transform.position(root.position(p)));
    Ok(Some(ModelQuad {
        positions,
        uv: quad.uvs,
        facing: facing(&positions).unwrap_or(Direction::Up),
        cull: quad.cull.map(|d| transform.direction(root.direction(d))),
        material,
        tint_index: quad.tint_index,
        shade_direction_override: None,
        light_emission: 0,
        light: [0; 2],
        color: None,
        ambient_occlusion: None,
        render_type,
        shade: quad.shade,
    }))
}
/// Obj faces are unculled quads in block units; the blockstate transform moves them whole.
fn bake_obj(
    model: &ResolvedCuboidModel,
    obj: &ObjModel,
    flip_v: bool,
    shade: bool,
    hidden: &std::collections::BTreeSet<String>,
    transform: BlockModelTransform,
    root: ModelTransform,
    output: &mut Vec<ModelQuad>,
) -> Result<()> {
    let render_type = model
        .render_type
        .as_deref()
        .map(|name| RenderType::by_name(name).unwrap_or(RenderType::Unsupported));
    for face in obj.faces.iter().filter(|f| !hidden.contains(&f.object)) {
        let slot = match obj.materials.get(&face.material) {
            Some(MtlTexture::Sprite(sprite)) => {
                output.push(obj_quad(
                    face,
                    Material {
                        sprite: identifier(sprite)?,
                        force_translucent: false,
                    },
                    flip_v,
                    shade,
                    render_type,
                    transform,
                    root,
                ));
                continue;
            }
            Some(MtlTexture::Slot(slot)) => slot,
            None => &face.material,
        };
        let material = if slot.is_empty() {
            None
        } else {
            model.material(slot)?
        };
        let material = material.cloned().unwrap_or_else(|| Material {
            sprite: "minecraft:missingno".to_owned(),
            force_translucent: false,
        });
        output.push(obj_quad(
            face,
            material,
            flip_v,
            shade,
            render_type,
            transform,
            root,
        ));
    }
    Ok(())
}
fn obj_quad(
    face: &ObjFace,
    material: Material,
    flip_v: bool,
    shade: bool,
    render_type: Option<RenderType>,
    transform: BlockModelTransform,
    root: ModelTransform,
) -> ModelQuad {
    let positions = face
        .vertices
        .map(|v| transform.position(root.position(v.position)));
    ModelQuad {
        positions,
        uv: face
            .vertices
            .map(|v| [v.uv[0], if flip_v { 1.0 - v.uv[1] } else { v.uv[1] }]),
        facing: facing(&positions).unwrap_or(Direction::Up),
        cull: None,
        material,
        tint_index: -1,
        shade_direction_override: None,
        light_emission: 0,
        light: [0; 2],
        color: None,
        ambient_occlusion: None,
        render_type,
        shade,
    }
}
/// `FaceBakery.bakeQuad` for a quad with explicit corners and unit-atlas UVs
/// (`uv` in 0..16 texels), as `ItemModelGenerator` builds its layers.
pub fn bake_flat_face(
    from: [f32; 3],
    to: [f32; 3],
    uv: [f32; 4],
    direction: Direction,
    material: Material,
    tint_index: i32,
) -> Result<ModelQuad> {
    let element = Element {
        from,
        to,
        faces: Default::default(),
        rotation: None,
        shade_direction_override: None,
        light_emission: 0,
        neoforge_data: None,
    };
    let face = Face {
        cull: None,
        tint_index,
        texture: String::new(),
        uv: Some(uv),
        rotation: 0,
        light_emission: None,
        neoforge_data: None,
    };
    bake_face(
        &element,
        &face,
        direction,
        None,
        material,
        BlockModelTransform::new([0; 3], false),
        ModelTransform::IDENTITY,
        None,
    )
}
fn bake_face(
    element: &Element,
    face: &Face,
    direction: Direction,
    matrix: Option<ElementMatrix>,
    material: Material,
    transform: BlockModelTransform,
    root: ModelTransform,
    render_type: Option<RenderType>,
) -> Result<ModelQuad> {
    let mut positions = corners(element.from, element.to, direction).map(|v| v.map(|c| c / 16.0));
    if let (Some(rotation), Some(matrix)) = (&element.rotation, matrix) {
        for vertex in &mut positions {
            let relative = std::array::from_fn(|i| vertex[i] - rotation.origin[i]);
            let rotated = matrix.position(relative);
            *vertex = std::array::from_fn(|i| rotated[i] + rotation.origin[i]);
        }
    }
    positions = positions.map(|v| transform.position(root.position(v)));
    let bounds = face
        .uv
        .unwrap_or_else(|| default_uv(element.from, element.to, direction));
    let mut uv = std::array::from_fn(|i| {
        let corner = (i + usize::from(face.rotation)) % 4;
        transform
            .uv(
                direction,
                [
                    bounds[if corner < 2 { 0 } else { 2 }] / 16.0,
                    bounds[if corner == 0 || corner == 3 { 1 } else { 3 }] / 16.0,
                ],
            )
            // Native TextureAtlasSprite applies origin + extent * coordinate;
            // even the unit atlas changes negative zero to positive zero.
            .map(|value| 0.0 + value)
    });
    let normal = facing(&positions);
    // The reorder below snaps vertices back onto an axis-aligned box, which a
    // root transform has already moved them off; like an element rotation, a
    // root transform leaves the vertex order (and its UVs) as baked.
    if let (None, Some(facing)) = (&element.rotation, normal)
        && root.is_identity()
    {
        let mut min = [999.0; 3];
        let mut max = [-999.0; 3];
        for vertex in &positions {
            for axis in 0..3 {
                if vertex[axis] < min[axis] {
                    min[axis] = vertex[axis];
                }
                if vertex[axis] > max[axis] {
                    max[axis] = vertex[axis];
                }
            }
        }
        for (index, expected) in corners(min, max, facing).into_iter().enumerate() {
            let found = (index..4)
                .find(|i| positions[*i] == expected)
                .ok_or_else(|| error("cannot reorder model face"))?;
            positions.swap(index, found);
            uv.swap(index, found);
        }
    }
    let data = face
        .neoforge_data
        .unwrap_or_default()
        .over(element.neoforge_data.unwrap_or_default());
    let light_emission = face.light_emission.unwrap_or(element.light_emission);
    Ok(ModelQuad {
        positions,
        uv,
        facing: normal.unwrap_or(Direction::Up),
        cull: face.cull.map(|d| transform.direction(root.direction(d))),
        material,
        tint_index: face.tint_index,
        shade_direction_override: element.shade_direction_override,
        light_emission,
        light: [data.block_light, data.sky_light].map(|l| l.unwrap_or(0).max(light_emission)),
        color: data.color,
        ambient_occlusion: data.ambient_occlusion,
        render_type,
        shade: true,
    })
}

#[cfg(test)]
mod loader_tests {
    use super::*;
    use crate::resolve::{AssetReader, ModelLibrary};
    use std::{collections::BTreeMap, sync::Arc};

    struct Files(BTreeMap<&'static str, &'static str>);
    impl AssetReader for Files {
        fn read_text(&self, location: &str) -> Option<String> {
            self.0.get(location).map(|text| (*text).to_owned())
        }
    }

    fn library(models: &[(&str, &str)], files: &[(&'static str, &'static str)]) -> ModelLibrary {
        let models = models
            .iter()
            .map(|(name, json)| ((*name).to_owned(), CuboidModel::from_json(json).unwrap()))
            .collect();
        ModelLibrary::new(models)
            .unwrap()
            .with_assets(Arc::new(Files(files.iter().copied().collect())))
    }
    fn bake(library: &ModelLibrary, name: &str) -> Vec<ModelQuad> {
        bake_block_model(
            &library.resolve(name).unwrap(),
            BlockModelTransform::new([0; 3], false),
        )
        .unwrap()
    }
    fn sprites(quads: &[ModelQuad]) -> Vec<&str> {
        quads.iter().map(|q| q.material.sprite.as_str()).collect()
    }
    const CUBE: &str =
        r##"{"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#all"}}}]}"##;
    const COMPOSITE: &str = r#"{"loader":"neoforge:composite","textures":{"all":"block/shared"},
        "children":{"zeta":{"parent":"t:cube","textures":{"all":"block/own"}},"alpha":{"parent":"t:cube"}}}"#;

    #[test]
    fn composite_bakes_children_in_document_order_with_slot_fallback() {
        let library = library(&[("t:cube", CUBE), ("t:comp", COMPOSITE)], &[]);
        let quads = bake(&library, "t:comp");
        assert_eq!(
            sprites(&quads),
            ["minecraft:block/own", "minecraft:block/shared"]
        );
    }
    #[test]
    fn composite_visibility_hides_a_child() {
        let hidden =
            COMPOSITE.replace(r#""children""#, r#""visibility":{"zeta":false},"children""#);
        let library = library(&[("t:cube", CUBE), ("t:comp", &hidden)], &[]);
        assert_eq!(
            sprites(&bake(&library, "t:comp")),
            ["minecraft:block/shared"]
        );
    }
    #[test]
    fn an_inheriting_model_overrides_which_children_are_visible() {
        let hidden =
            COMPOSITE.replace(r#""children""#, r#""visibility":{"zeta":false},"children""#);
        let shown = r#"{"parent":"t:hidden","visibility":{"zeta":true,"alpha":false}}"#;
        let library = library(
            &[("t:cube", CUBE), ("t:hidden", &hidden), ("t:shown", shown)],
            &[],
        );
        assert_eq!(sprites(&bake(&library, "t:shown")), ["minecraft:block/own"]);
    }
    #[test]
    fn loader_is_inherited_by_parent_after_own_elements() {
        let derived = r##"{"parent":"t:comp","textures":{"all":"block/derived"},
            "elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"down":{"texture":"#all"}}}]}"##;
        let library = library(
            &[
                ("t:cube", CUBE),
                ("t:comp", COMPOSITE),
                ("t:derived", derived),
            ],
            &[],
        );
        let quads = bake(&library, "t:derived");
        assert_eq!(quads[0].facing, Direction::Down);
        assert_eq!(
            sprites(&quads),
            [
                "minecraft:block/derived",
                "minecraft:block/own",
                "minecraft:block/derived"
            ]
        );
    }
    #[test]
    fn own_loader_wins_and_unknown_loader_adds_nothing() {
        let other = r#"{"parent":"t:comp","loader":"somemod:thing"}"#;
        let library = library(
            &[("t:cube", CUBE), ("t:comp", COMPOSITE), ("t:other", other)],
            &[],
        );
        assert!(bake(&library, "t:other").is_empty());
    }
    #[test]
    fn composites_that_nest_through_themselves_are_an_error() {
        let looping = r#"{"loader":"neoforge:composite","children":{"a":{"parent":"t:loop"}}}"#;
        let library = library(&[("t:loop", looping)], &[]);
        assert!(library.resolve("t:loop").is_err());
    }

    /// Resolved composite children, all levels.
    fn children(model: &crate::resolve::ResolvedCuboidModel) -> usize {
        match model.loader() {
            Some(ResolvedLoader::Composite(c)) => c.iter().map(|m| 1 + children(m)).sum(),
            _ => 0,
        }
    }
    #[test]
    fn composite_children_share_one_budget_per_resolve() {
        // `levels` files of 6 children, each naming the next file: 6 + 36 + ... children,
        // each costing itself plus its one inherited slot.
        let fan_out = |levels: usize| {
            let mut models: Vec<(String, String)> = (0..levels)
                .map(|i| {
                    let child = format!(r#"{{"parent":"t:m{}"}}"#, i + 1);
                    let children: Vec<String> =
                        (0..6).map(|c| format!(r#""c{c}":{child}"#)).collect();
                    let json = format!(
                        r#"{{"loader":"neoforge:composite","textures":{{"a":"block/a"}},"children":{{{}}}}}"#,
                        children.join(",")
                    );
                    (format!("t:m{i}"), json)
                })
                .collect();
            models.push((format!("t:m{levels}"), "{}".to_owned()));
            let models: Vec<(&str, &str)> = models
                .iter()
                .map(|(n, j)| (n.as_str(), j.as_str()))
                .collect();
            library(&models, &[]).resolve("t:m0")
        };
        // 4 levels: 1 554 children of about 230 bytes each; 6 levels would be 55 986 children.
        assert_eq!(children(&fan_out(4).unwrap()), 6 + 36 + 216 + 1296);
        assert!(fan_out(6).is_err());
        // One file is enough when every child copies many slots...
        let wide = |slots: usize| {
            let textures: Vec<String> =
                (0..slots).map(|i| format!(r#""s{i}":"block/a""#)).collect();
            let children: Vec<String> = (0..64).map(|c| format!(r#""c{c}":{{}}"#)).collect();
            let json = format!(
                r#"{{"loader":"neoforge:composite","textures":{{{}}},"children":{{{}}}}}"#,
                textures.join(","),
                children.join(",")
            );
            library(&[("t:wide", &json)], &[]).resolve("t:wide")
        };
        assert_eq!(children(&wide(10).unwrap()), 64);
        assert!(wide(1000).is_err());
        // ...or a parent whose `visibility` every child copies into the objects it hides.
        let hiding = |entries: usize| {
            let hidden: Vec<String> = (0..entries).map(|i| format!(r#""o{i}":false"#)).collect();
            let obj = format!(
                r#"{{"loader":"neoforge:obj","model":"t:x.obj","visibility":{{{}}}}}"#,
                hidden.join(",")
            );
            let children: Vec<String> = (0..64)
                .map(|c| format!(r#""c{c}":{{"parent":"t:o"}}"#))
                .collect();
            let json = format!(
                r#"{{"loader":"neoforge:composite","children":{{{}}}}}"#,
                children.join(",")
            );
            library(&[("t:o", &obj), ("t:c", &json)], &[]).resolve("t:c")
        };
        assert_eq!(children(&hiding(100).unwrap()), 64);
        assert!(hiding(2000).is_err());
        // ...or a few slots of long names: bytes count, not entries. Each child copies the
        // inherited 100 KiB sprite twice (its slot, then its material).
        let long = |count: usize| {
            let sprite = format!("block/{}", "a".repeat(100 << 10));
            let children: Vec<String> = (0..count).map(|c| format!(r#""c{c}":{{}}"#)).collect();
            let json = format!(
                r#"{{"loader":"neoforge:composite","textures":{{"all":"{sprite}"}},"children":{{{}}}}}"#,
                children.join(",")
            );
            library(&[("t:long", &json)], &[]).resolve("t:long")
        };
        assert_eq!(children(&long(2).unwrap()), 2);
        assert!(long(8).is_err());
    }

    const OBJ: &str = "mtllib m.mtl\nv 0 0 0\nv 1 0 0\nv 1 0 1\nv 0 0 1\nv 0 1 0\n\
        vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n\
        usemtl top\nf 1/1 4/4 3/3 2/2\nusemtl side\nf 1/1 2/2 5/4\nusemtl bare\nf 1/1 2/2 5/4\n";
    const MTL: &str = "newmtl top\nmap_Kd #lid\nnewmtl side\nmap_Kd #wall\nnewmtl bare\nKd 1 1 1\n";
    const OBJ_FILES: [(&str, &str); 2] = [("t:models/x.obj", OBJ), ("t:models/m.mtl", MTL)];
    const OBJ_MODEL: &str = r#"{"loader":"neoforge:obj","model":"t:models/x.obj","flip_v":true,
        "textures":{"lid":"block/lid","wall":"block/wall"}}"#;

    #[test]
    fn obj_faces_become_quads_with_materials_and_flipped_v() {
        let flat = OBJ_MODEL.replace(r#""flip_v":true,"#, "");
        let library = library(&[("t:o", OBJ_MODEL), ("t:flat", &flat)], &OBJ_FILES);
        let quads = bake(&library, "t:o");
        assert_eq!(
            sprites(&quads),
            [
                "minecraft:block/lid",
                "minecraft:block/wall",
                "minecraft:missingno"
            ]
        );
        assert_eq!(quads[0].facing, Direction::Up);
        assert_eq!(quads[1].facing, Direction::South);
        assert_eq!(quads[0].positions[1], [0.0, 0.0, 1.0]);
        assert_eq!(quads[0].uv[0], [0.0, 1.0]);
        assert_eq!(quads[0].uv[2], [1.0, 0.0]);
        // A triangle repeats its last vertex.
        assert_eq!(quads[1].positions[3], quads[1].positions[2]);
        assert_eq!(quads[1].uv[3], quads[1].uv[2]);
        assert!(quads.iter().all(|q| q.cull.is_none() && q.shade));
        assert_eq!(bake(&library, "t:flat")[0].uv[0], [0.0, 0.0]);
    }
    #[test]
    fn obj_shade_quads_false_and_mtl_override() {
        let unshaded = r#"{"loader":"neoforge:obj","model":"t:models/x.obj","shade_quads":false,
            "mtl_override":"t:models/o.mtl","textures":{"s":"block/s"}}"#;
        let files = [
            ("t:models/x.obj", OBJ),
            ("t:models/o.mtl", "newmtl top\nmap_Kd #s\n"),
        ];
        let library = library(&[("t:u", unshaded)], &files);
        let quads = bake(&library, "t:u");
        assert!(quads.iter().all(|q| !q.shade));
        assert_eq!(quads[0].material.sprite, "minecraft:block/s");
    }
    #[test]
    fn missing_or_broken_obj_bakes_nothing() {
        let missing = library(&[("t:o", OBJ_MODEL)], &[]);
        assert!(bake(&missing, "t:o").is_empty());
        let broken = library(
            &[("t:o", OBJ_MODEL)],
            &[("t:models/x.obj", "v 0 0 0\nf 1 2 3\n")],
        );
        assert!(bake(&broken, "t:o").is_empty());
    }
    #[test]
    fn obj_visibility_skips_the_objects_a_model_hides() {
        let two = "v 0 0 0\nv 1 0 0\nv 1 0 1\nv 0 0 1\no a\nusemtl m\nf 1 2 3 4\no b\nf 4 3 2 1\n";
        let files = [("t:models/two.obj", two)];
        let base =
            r#"{"loader":"neoforge:obj","model":"t:models/two.obj","textures":{"m":"block/m"}}"#;
        let hiding = r#"{"parent":"t:base","visibility":{"b":false}}"#;
        let restoring = r#"{"parent":"t:hiding","visibility":{"b":true}}"#;
        let library = library(
            &[
                ("t:base", base),
                ("t:hiding", hiding),
                ("t:restoring", restoring),
            ],
            &files,
        );
        assert_eq!(bake(&library, "t:base").len(), 2);
        let quads = bake(&library, "t:hiding");
        assert_eq!(quads.len(), 1);
        assert_eq!(quads[0].facing, Direction::Down);
        assert_eq!(bake(&library, "t:restoring").len(), 2);
    }

    const EMPTY: &str = r#"{"loader":"neoforge:empty","textures":{"particle":"block/oak_planks"}}"#;
    #[test]
    fn empty_loader_bakes_nothing_and_keeps_its_particle_texture() {
        let forged = EMPTY.replace("neoforge:empty", "forge:empty");
        let blanked = r#"{"parent":"t:cube","loader":"neoforge:empty"}"#;
        let library = library(
            &[
                ("t:cube", CUBE),
                ("t:empty", EMPTY),
                ("t:forged", &forged),
                ("t:blanked", blanked),
            ],
            &[],
        );
        assert!(bake(&library, "t:empty").is_empty());
        assert!(bake(&library, "t:forged").is_empty());
        // An empty loader blanks even geometry inherited from its parent.
        assert!(bake(&library, "t:blanked").is_empty());
        let resolved = library.resolve("t:empty").unwrap();
        assert_eq!(
            resolved.material("particle").unwrap().unwrap().sprite,
            "minecraft:block/oak_planks"
        );
    }

    const TEXTURED_CUBE: &str = r##"{"textures":{"all":"block/a"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#all","cullface":"north"}}}]}"##;
    fn transformed_cube(transform: &str) -> String {
        TEXTURED_CUBE.replacen("{", &format!(r#"{{"transform":{transform},"#), 1)
    }
    fn close(actual: [f32; 3], expected: [f32; 3]) {
        for (value, want) in actual.into_iter().zip(expected) {
            assert!((value - want).abs() < 1e-4, "{actual:?} != {expected:?}");
        }
    }
    fn bake_transformed(transform: &str) -> Vec<ModelQuad> {
        let model = transformed_cube(transform);
        let library = library(&[("t:moved", &model)], &[]);
        bake(&library, "t:moved")
    }
    #[test]
    fn root_transform_object_translation_and_scale_about_the_center() {
        let quads = bake_transformed(
            r#"{"translation":[0.25,0,0],"scale":[0.5,0.5,0.5],"origin":"center"}"#,
        );
        // The up face's first corner (0,1,0) halves toward the centre, then shifts.
        assert_eq!(quads[0].positions[0], [0.5, 0.75, 0.25]);
        assert_eq!(quads[0].positions[2], [1.0, 0.75, 0.75]);
        assert_eq!(quads[0].facing, Direction::Up);
        assert_eq!(quads[0].cull, Some(Direction::North));
    }
    #[test]
    fn root_transform_matrix_forms_move_positions_and_cull() {
        // The bare affine form is three rows of four; a 4x4 with an affine last
        // row means the same, and `"matrix"` as the sole object key likewise.
        for transform in [
            "[[1,0,0,0.25],[0,1,0,0],[0,0,1,0]]",
            "[[1,0,0,0.25],[0,1,0,0],[0,0,1,0],[0,0,0,1]]",
            r#"{"matrix":[[1,0,0,0.25],[0,1,0,0],[0,0,1,0]]}"#,
        ] {
            let quads = bake_transformed(transform);
            assert_eq!(quads[0].positions[0], [0.25, 1.0, 0.0], "{transform}");
            assert_eq!(quads[0].cull, Some(Direction::North), "{transform}");
        }
        // A matrix scales about the corner: no pivot is folded in.
        let quads = bake_transformed("[[0.5,0,0,0],[0,0.5,0,0],[0,0,0.5,0]]");
        assert_eq!(quads[0].positions[0], [0.0, 0.5, 0.0]);
    }
    #[test]
    fn root_transform_identity_forms_bake_like_no_transform() {
        let plain = {
            let library = library(&[("t:plain", TEXTURED_CUBE)], &[]);
            bake(&library, "t:plain")
        };
        for transform in [
            "\"identity\"",
            "null",
            r#"{"left_rotation":[0,0,0,1],"origin":"corner"}"#,
        ] {
            let quads = bake_transformed(transform);
            assert_eq!(quads.len(), plain.len(), "{transform}");
            assert_eq!(quads[0].positions, plain[0].positions, "{transform}");
            assert_eq!(quads[0].cull, plain[0].cull, "{transform}");
        }
    }
    #[test]
    fn root_transform_rotation_spellings_agree_and_turn_the_cull() {
        let forms = [
            r#"{"left_rotation":[0,90,0],"origin":"center"}"#,
            r#"{"left_rotation":[0,0.7071068,0,0.7071068],"origin":"center"}"#,
            r#"{"left_rotation":{"y":90},"origin":"center"}"#,
            r#"{"left_rotation":{"axis":[0,1,0],"angle":1.5707964},"origin":"center"}"#,
            r#"{"rotation":[{"y":90}],"origin":"center"}"#,
            r#"{"left_rotation":{"x":0,"y":90,"z":0},"origin":[0.5,0.5,0.5]}"#,
        ];
        let mut expected: Option<[[f32; 3]; 4]> = None;
        for transform in forms {
            let quads = bake_transformed(transform);
            // Corner (0,1,0) turns about the centre to (0,1,1); north turns west.
            close(quads[0].positions[0], [0.0, 1.0, 1.0]);
            assert_eq!(quads[0].facing, Direction::Up, "{transform}");
            assert_eq!(quads[0].cull, Some(Direction::West), "{transform}");
            if let Some(want) = expected {
                for (got, want) in quads[0].positions.into_iter().zip(want) {
                    close(got, want);
                }
            } else {
                expected = Some(quads[0].positions);
            }
        }
    }
    #[test]
    fn root_transform_rotation_reevaluates_facing() {
        let quads = bake_transformed(r#"{"left_rotation":[90,0,0],"origin":"center"}"#);
        // The up face now looks south, with its first corner swung to (0,1,1).
        assert_eq!(quads[0].facing, Direction::South);
        close(quads[0].positions[0], [0.0, 1.0, 1.0]);
        // North turns up under a quarter turn about X.
        assert_eq!(quads[0].cull, Some(Direction::Up));
    }
    #[test]
    fn invalid_root_transforms_are_rejected_without_panicking() {
        for bad in [
            r#""sideways""#,
            "42",
            "[[1,0,0,0],[0,1,0,0]]",
            "[[1,0,0],[0,1,0],[0,0,1]]",
            "[[1,0,0,0],[0,1,0,0],[0,0,1,0],[0,0,1,1]]",
            r#"{"translation":[0,0]}"#,
            r#"{"translation":[1e400,0,0]}"#,
            r#"{"left_rotation":[0,0,0,0]}"#,
            r#"{"left_rotation":[]}"#,
            r#"{"left_rotation":[0,90]}"#,
            r#"{"origin":"middle"}"#,
            r#"{"scale":[1,1]}"#,
            r#"{"unknown":1}"#,
            r#"{"rotation":[0,90,0],"left_rotation":[0,0,0,1]}"#,
            r#"{"matrix":[[1,0,0,0],[0,1,0,0],[0,0,1,0]],"scale":[1,1,1]}"#,
        ] {
            let json = format!(r#"{{"transform":{bad}}}"#);
            assert!(CuboidModel::from_json(&json).is_err(), "{bad}");
        }
    }
    #[test]
    fn root_transform_is_inherited_until_a_model_replaces_it() {
        let parent = r##"{"textures":{"all":"block/a"},"transform":{"translation":[0.25,0,0]},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#all"}}}]}"##;
        let library = library(
            &[
                ("t:parent", parent),
                ("t:child", r#"{"parent":"t:parent"}"#),
                ("t:reset", r#"{"parent":"t:parent","transform":"identity"}"#),
            ],
            &[],
        );
        assert_eq!(bake(&library, "t:child")[0].positions[0], [0.25, 1.0, 0.0]);
        assert_eq!(bake(&library, "t:reset")[0].positions[0], [0.0, 1.0, 0.0]);
    }
    #[test]
    fn composite_bakes_an_empty_child_and_transformed_children() {
        let composite = r#"{"loader":"neoforge:composite","transform":{"translation":[0.25,0,0]},
            "textures":{"all":"block/shared"},
            "children":{
                "gone":{"parent":"t:empty"},
                "cube":{"parent":"t:cube"},
                "moved":{"parent":"t:cube","transform":[[1,0,0,0],[0,1,0,0.25],[0,0,1,0]]}}}"#;
        let library = library(
            &[("t:cube", CUBE), ("t:empty", EMPTY), ("t:comp", composite)],
            &[],
        );
        let quads = bake(&library, "t:comp");
        assert_eq!(
            sprites(&quads),
            ["minecraft:block/shared", "minecraft:block/shared"]
        );
        // The composite's own shift reaches both children; the moved child's
        // own shift stacks inside it.
        assert_eq!(quads[0].positions[0], [0.25, 1.0, 0.0]);
        assert_eq!(quads[1].positions[0], [0.25, 1.25, 0.0]);
    }
    #[test]
    fn obj_root_transform_moves_obj_faces() {
        let model = OBJ_MODEL.replacen(
            "{",
            r#"{"transform":{"translation":[0.25,0,0],"origin":"corner"},"#,
            1,
        );
        let library = library(&[("t:o", &model)], &OBJ_FILES);
        let quads = bake(&library, "t:o");
        assert_eq!(quads[0].positions[0], [0.25, 0.0, 0.0]);
    }
}
