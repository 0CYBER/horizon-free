//! A world warp: a bend a mod gives every camera-relative world position before the projection,
//! and the envelope the CPU culls a bent box by.
//!
//! The renderer knows no bend of its own. A mod supplies one as a [`WarpShape`]: its WGSL
//! (`world_warp` and its inverse `world_unwarp`), the same two functions on the CPU, and the
//! envelope of a bent box. The shape is installed once at start ([`install`]), before the first
//! world shader is built, and every world shader is built with it ([`with_warp`]). Each frame the
//! game then says whether the world is bent and with which four parameters ([`WorldWarp`]).
//!
//! What is bent: terrain, entities, clouds, rain, snow, lightning, particles, prepared models,
//! block outlines, the world border, mods' world primitives, and the camera motion TAA and frame
//! generation reproject through. The sky box and the celestial bodies stay flat. The world's own
//! coordinates, collision, picking and simulation are untouched: only what is drawn bends.
//! With no shape installed, the bend is the identity and every shader and test behaves as before.

use glam::{DMat4, DVec3, Mat4, Vec3, Vec4};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// A bend of camera-relative positions, supplied by a mod (see the module docs). Every function
/// takes the frame's four parameters ([`WorldWarp::params`]).
pub trait WarpShape: std::any::Any + Send + Sync + 'static {
    /// WGSL defining exactly these two functions, the GPU's `point` and `unpoint`:
    ///
    /// ```wgsl
    /// fn world_warp(p: vec3<f32>, params: vec4<f32>) -> vec3<f32>
    /// fn world_unwarp(q: vec3<f32>, params: vec4<f32>) -> vec3<f32>
    /// ```
    ///
    /// It may define helper functions and constants of its own. A binding, a global variable or
    /// an entry point is refused, and so is a name starting `horizon_` ([`install`]).
    fn shader(&self) -> &'static str;
    /// Where the camera-relative point `p` is drawn: the shader's `world_warp`.
    fn point(&self, params: [f32; 4], p: Vec3) -> Vec3;
    /// Where the camera-relative point drawn at `q` lies in the flat world: the shader's
    /// `world_unwarp`. TAA and frame generation unbend each pixel with it.
    fn unpoint(&self, params: [f32; 4], q: Vec3) -> Vec3;
    /// A box holding every point of the camera-relative box `min..max` once bent. The CPU culls
    /// by it, so a smaller box culls more; one too small hides what is drawn. Without one, no
    /// bent box is ever culled.
    fn envelope(&self, params: [f32; 4], min: Vec3, max: Vec3) -> (Vec3, Vec3) {
        let _ = (params, min, max);
        (Vec3::NEG_INFINITY, Vec3::INFINITY)
    }
}

/// The shape every world shader is built with, once installed.
static SHAPE: OnceLock<&'static dyn WarpShape> = OnceLock::new();
/// Whether a world shader has been built, after which a shape comes too late.
static BUILT: AtomicBool = AtomicBool::new(false);
/// Held while [`install`] checks [`BUILT`] and sets [`SHAPE`], and while [`with_warp`] marks a
/// build and reads the shape: an install racing a first build either lands before it or is
/// refused, never between.
static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Why [`install`] refused a shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallError {
    /// A shape is installed already: there is one per game.
    Installed,
    /// A world shader was built before the shape came, and is built without it.
    TooLate,
    /// The shape's WGSL does not parse, or does not define the two functions as the trait
    /// says, or declares what it may not.
    Shader(String),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Installed => f.write_str("a world warp is installed already"),
            Self::TooLate => f.write_str("the world shaders were built before the world warp"),
            Self::Shader(why) => write!(f, "its shader is refused: {why}"),
        }
    }
}

/// Install the mod's shape, once, before the first world shader is built.
pub fn install(shape: &'static dyn WarpShape) -> Result<(), InstallError> {
    check_shader(shape.shader()).map_err(InstallError::Shader)?;
    let _gate = GATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if SHAPE.get().is_some() {
        return Err(InstallError::Installed);
    }
    if BUILT.load(Ordering::Acquire) {
        return Err(InstallError::TooLate);
    }
    SHAPE.set(shape).map_err(|_| InstallError::Installed)
}

/// The installed shape, if a mod installed one.
pub fn installed() -> Option<&'static dyn WarpShape> {
    SHAPE.get().copied()
}

/// Whether `a` and `b` are one shape. Two zero-sized shapes may share an address, so the type
/// must match as well.
fn same_shape(a: &dyn WarpShape, b: &dyn WarpShape) -> bool {
    let (a, b): (&dyn std::any::Any, &dyn std::any::Any) = (a, b);
    std::ptr::addr_eq(a, b) && <dyn std::any::Any>::type_id(a) == <dyn std::any::Any>::type_id(b)
}

/// The identity as a shape writes it (`IDENTITY_SPLICED` is how it is spliced).
#[cfg(test)]
const IDENTITY: &str = "\
fn world_warp(p: vec3<f32>, params: vec4<f32>) -> vec3<f32> { return p; }
fn world_unwarp(q: vec3<f32>, params: vec4<f32>) -> vec3<f32> { return q; }
";

/// What the world shaders call: the shape's functions behind the frame's switch (`w[0].x` 1 with
/// a warp this frame, `w[1]` its parameters; [`WorldWarp::uniform`]). The shape's own names are
/// spliced in as `horizon_shape_<name>` ([`compose`]).
const CALLS: &str = "
// The world warp (gfx/world_warp.rs): `w[0].x` 1 with a warp this frame, `w[1]` its parameters.
fn horizon_warp(p: vec3<f32>, w: array<vec4<f32>, 2>) -> vec3<f32> {
    if w[0].x == 0.0 { return p; }
    return horizon_shape_world_warp(p, w[1]);
}
fn horizon_unwarp(q: vec3<f32>, w: array<vec4<f32>, 2>) -> vec3<f32> {
    if w[0].x == 0.0 { return q; }
    return horizon_shape_world_unwarp(q, w[1]);
}
";

/// The installed shape's WGSL as it is spliced ([`compose`]), made once.
static SPLICED: OnceLock<String> = OnceLock::new();

/// `source` with the world warp's functions after it: `horizon_warp`, `horizon_unwarp` and the
/// installed shape's WGSL (or the identity). Every world shader is built through this, once per
/// module.
pub fn with_warp(source: &str) -> String {
    let installed = {
        let _gate = GATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        BUILT.store(true, Ordering::Release);
        installed()
    };
    let shape = match installed {
        Some(shape) => SPLICED.get_or_init(|| spliced(shape.shader())).as_str(),
        None => IDENTITY_SPLICED,
    };
    let mut out = String::with_capacity(source.len() + CALLS.len() + shape.len());
    out.push_str(source);
    out.push_str(CALLS);
    out.push_str(shape);
    out
}

/// The bend when no shape is installed, as it is spliced: nothing moves.
const IDENTITY_SPLICED: &str =
    "fn horizon_shape_world_warp(p: vec3<f32>, params: vec4<f32>) -> vec3<f32> { return p; }
fn horizon_shape_world_unwarp(q: vec3<f32>, params: vec4<f32>) -> vec3<f32> { return q; }
";

/// `source` with the warp functions and the shape WGSL `shape` after it, as [`with_warp`] puts
/// them: every name the shape declares becomes `horizon_shape_<name>`, so no name of a shader
/// it is spliced into (a shader pack's included) can meet one of the shape's.
pub fn compose(source: &str, shape: &str) -> String {
    let mut out = source.to_owned();
    out.push_str(CALLS);
    out.push_str(&spliced(shape));
    out
}

/// `shape` with every name it declares (functions, constants, types) renamed
/// `horizon_shape_<name>`. A shape that does not parse comes back as it is, to fail where it is
/// built.
fn spliced(shape: &str) -> String {
    let Ok(module) = naga::front::wgsl::parse_str(shape) else {
        return shape.to_owned();
    };
    let declared: std::collections::HashSet<&str> = module
        .functions
        .iter()
        .filter_map(|(_, f)| f.name.as_deref())
        .chain(
            module
                .constants
                .iter()
                .filter_map(|(_, c)| c.name.as_deref()),
        )
        .chain(module.types.iter().filter_map(|(_, t)| t.name.as_deref()))
        .chain(
            module
                .overrides
                .iter()
                .filter_map(|(_, o)| o.name.as_deref()),
        )
        .collect();
    let mut out = String::with_capacity(shape.len() + 256);
    let mut rest = shape;
    while let Some(start) = rest.find(|c: char| c.is_ascii_alphabetic() || c == '_') {
        // A name inside a longer token (a number's suffix) is not a name.
        let after_word = rest[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let word = &rest[..end];
        if !after_word && declared.contains(word) {
            out.push_str("horizon_shape_");
        }
        out.push_str(word);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out.push('\n');
    out
}

/// Whether `wgsl` defines `world_warp` and `world_unwarp` as [`WarpShape::shader`] says, and
/// nothing it may not.
pub fn check_shader(wgsl: &str) -> Result<(), String> {
    use naga::{ScalarKind, TypeInner, VectorSize};
    let module = naga::front::wgsl::parse_str(wgsl).map_err(|e| e.emit_to_string(wgsl))?;
    if !module.global_variables.is_empty() {
        return Err("it declares a binding or a global variable".into());
    }
    if !module.entry_points.is_empty() {
        return Err("it declares an entry point".into());
    }
    if !module.overrides.is_empty() {
        return Err("it declares a pipeline-overridable constant".into());
    }
    let names = module
        .functions
        .iter()
        .filter_map(|(_, f)| f.name.as_deref())
        .chain(
            module
                .constants
                .iter()
                .filter_map(|(_, c)| c.name.as_deref()),
        )
        .chain(module.types.iter().filter_map(|(_, t)| t.name.as_deref()));
    if let Some(name) = names.into_iter().find(|n| n.starts_with("horizon_")) {
        return Err(format!(
            "`{name}`: names starting `horizon_` are the renderer's"
        ));
    }
    let vector = |ty: naga::Handle<naga::Type>, size: VectorSize| {
        matches!(module.types[ty].inner, TypeInner::Vector { size: s, scalar }
            if s == size && scalar.kind == ScalarKind::Float && scalar.width == 4)
    };
    for name in ["world_warp", "world_unwarp"] {
        let Some((_, f)) = module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some(name))
        else {
            return Err(format!("it does not define `{name}`"));
        };
        let shaped = f.arguments.len() == 2
            && vector(f.arguments[0].ty, VectorSize::Tri)
            && vector(f.arguments[1].ty, VectorSize::Quad)
            && f.result
                .as_ref()
                .is_some_and(|r| vector(r.ty, VectorSize::Tri));
        if !shaped {
            return Err(format!(
                "`{name}` must be `fn {name}(p: vec3<f32>, params: vec4<f32>) -> vec3<f32>`"
            ));
        }
    }
    let composed = compose("", wgsl);
    let module = naga::front::wgsl::parse_str(&composed).map_err(|e| e.emit_to_string(wgsl))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|e| e.emit_to_string(&composed))?;
    Ok(())
}

/// The world warp of one frame: the installed shape, bending with `params`.
#[derive(Clone, Copy)]
pub struct WorldWarp {
    /// The shape, which must be the installed one: the shaders know no other.
    pub shape: &'static dyn WarpShape,
    /// The shape's four parameters this frame, given to every one of its functions.
    pub params: [f32; 4],
}

impl std::fmt::Debug for WorldWarp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorldWarp")
            .field("params", &self.params)
            .finish_non_exhaustive()
    }
}

impl PartialEq for WorldWarp {
    fn eq(&self, other: &Self) -> bool {
        same_shape(self.shape, other.shape) && self.params == other.params
    }
}

/// A warp as the shaders read it: `[0].x` 1 with a warp, `[1]` its parameters. All zero
/// without one, which the shaders read as no warp.
pub type WarpUniform = [[f32; 4]; 2];

impl WorldWarp {
    /// The installed shape with `params`; `None` with no shape installed.
    pub fn installed(params: [f32; 4]) -> Option<Self> {
        installed().map(|shape| Self { shape, params })
    }

    /// The warp as the shaders read it (`WarpUniform`).
    pub fn uniform(warp: Option<WorldWarp>) -> WarpUniform {
        match warp {
            Some(w) if w.is_valid() => [[1.0, 0.0, 0.0, 0.0], w.params],
            _ => [[0.0; 4]; 2],
        }
    }

    /// Finite parameters, and the installed shape: the shaders were built with no other.
    pub fn is_valid(&self) -> bool {
        self.params.iter().all(|v| v.is_finite())
            && installed().is_some_and(|s| same_shape(s, self.shape))
    }

    /// Where the camera-relative point `p` is drawn.
    pub fn point(&self, p: Vec3) -> Vec3 {
        self.shape.point(self.params, p)
    }

    /// Where the camera-relative point drawn at `q` lies in the flat world.
    pub fn unpoint(&self, q: Vec3) -> Vec3 {
        self.shape.unpoint(self.params, q)
    }

    /// A box holding every bent point of the camera-relative box `min..max`. A box that is not
    /// finite is tested as it is; an envelope that is NaN keeps the box whole, never culled.
    pub fn envelope(&self, min: Vec3, max: Vec3) -> (Vec3, Vec3) {
        if !min.is_finite() || !max.is_finite() {
            return (min, max);
        }
        let (lo, hi) = self.shape.envelope(self.params, min, max);
        if lo.is_nan() || hi.is_nan() {
            return (Vec3::NEG_INFINITY, Vec3::INFINITY);
        }
        (lo, hi)
    }
}

/// How a pixel drawn this frame finds where it was drawn last frame, for TAA's history and
/// frame generation's motion vectors, when a world warp bends either frame. A flat world's
/// camera motion is one matrix (`world_post::reprojection`); a bend is not linear, so the
/// shaders unbend this frame's point (`unproject`, then `horizon_unwarp` with `warp`), move it
/// to the previous camera (`offset`) and bend and project it as the previous frame drew it
/// (`previous_warp`, `previous`). Each shader's copy of this is `warped_reproject`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct WarpedMotion {
    /// This frame's unjittered clip space to its camera-relative (bent) positions.
    pub unproject: [[f32; 4]; 4],
    /// The previous frame's unjittered projection, relative to the previous camera.
    pub previous: [[f32; 4]; 4],
    /// xyz: this frame's camera minus the previous frame's.
    pub offset: [f32; 4],
    /// This frame's warp and the previous frame's (`WorldWarp::uniform`).
    pub warp: WarpUniform,
    pub previous_warp: WarpUniform,
}

impl WarpedMotion {
    /// The motion from the previous frame's projection `previous` at `previous_camera` with
    /// `previous_warp` to this frame's `current` at `camera` with `warp`.
    pub fn new(
        (previous, previous_camera, previous_warp): (DMat4, DVec3, Option<WorldWarp>),
        (current, camera, warp): (DMat4, DVec3, Option<WorldWarp>),
    ) -> Self {
        Self {
            unproject: current.inverse().as_mat4().to_cols_array_2d(),
            previous: previous.as_mat4().to_cols_array_2d(),
            offset: (camera - previous_camera).as_vec3().extend(0.0).to_array(),
            warp: WorldWarp::uniform(warp),
            previous_warp: WorldWarp::uniform(previous_warp),
        }
    }

    /// Whether either frame is bent; when neither is, the flat matrix reprojects exactly.
    pub fn is_warped(&self) -> bool {
        self.warp[0][0] != 0.0 || self.previous_warp[0][0] != 0.0
    }

    /// The previous frame's clip position of the point this frame draws at `ndc` (x, y in
    /// -1..1) and reversed `depth`: the shaders' `warped_reproject`.
    pub fn reproject(&self, ndc: [f32; 2], depth: f32) -> Vec4 {
        let q = Mat4::from_cols_array_2d(&self.unproject) * Vec4::new(ndc[0], ndc[1], depth, 1.0);
        let flat = unbend(q.truncate() / q.w, self.warp) + Vec4::from(self.offset).truncate();
        Mat4::from_cols_array_2d(&self.previous) * bend(flat, self.previous_warp).extend(1.0)
    }

    /// The previous frame's clip position of a point that was at `previous`, relative to this
    /// frame's camera (frame generation's moving things): `motion.wgsl`'s previous position.
    pub fn previous_clip(&self, previous: Vec3) -> Vec4 {
        let there = previous + Vec4::from(self.offset).truncate();
        Mat4::from_cols_array_2d(&self.previous) * bend(there, self.previous_warp).extend(1.0)
    }
}

/// `horizon_warp` on the CPU: the installed shape's `point`, or nothing without a warp.
fn bend(p: Vec3, w: WarpUniform) -> Vec3 {
    match installed() {
        Some(shape) if w[0][0] != 0.0 => shape.point(w[1], p),
        _ => p,
    }
}

/// `horizon_unwarp` on the CPU.
fn unbend(q: Vec3, w: WarpUniform) -> Vec3 {
    match installed() {
        Some(shape) if w[0][0] != 0.0 => shape.unpoint(w[1], q),
        _ => q,
    }
}

/// A stand-in shape for tests: a bowl, `y + k·x²` with `k` the first parameter. Not linear, so
/// what holds for it holds for a bend; and its inverse and envelope are exact.
#[cfg(test)]
pub(crate) struct Bowl;

#[cfg(test)]
impl WarpShape for Bowl {
    fn shader(&self) -> &'static str {
        "\
fn world_warp(p: vec3<f32>, params: vec4<f32>) -> vec3<f32> {
    return vec3(p.x, p.y + params.x * p.x * p.x, p.z);
}
fn world_unwarp(q: vec3<f32>, params: vec4<f32>) -> vec3<f32> {
    return vec3(q.x, q.y - params.x * q.x * q.x, q.z);
}
"
    }
    fn point(&self, k: [f32; 4], p: Vec3) -> Vec3 {
        Vec3::new(p.x, p.y + k[0] * p.x * p.x, p.z)
    }
    fn unpoint(&self, k: [f32; 4], q: Vec3) -> Vec3 {
        Vec3::new(q.x, q.y - k[0] * q.x * q.x, q.z)
    }
    fn envelope(&self, k: [f32; 4], min: Vec3, max: Vec3) -> (Vec3, Vec3) {
        let ends = [min.x * min.x, max.x * max.x];
        let near = if min.x <= 0.0 && max.x >= 0.0 {
            0.0
        } else {
            ends[0].min(ends[1])
        };
        let far = ends[0].max(ends[1]);
        let (a, b) = (k[0] * near, k[0] * far);
        (
            Vec3::new(min.x, min.y + a.min(b), min.z),
            Vec3::new(max.x, max.y + a.max(b), max.z),
        )
    }
}

/// The bowl, installed for the test process: every test that needs a warp uses it, so the
/// shape is the same whichever test installs it first.
#[cfg(test)]
pub(crate) fn bowl() -> &'static dyn WarpShape {
    static BOWL: Bowl = Bowl;
    *SHAPE.get_or_init(|| &BOWL)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warp(k: f32) -> WorldWarp {
        WorldWarp {
            shape: bowl(),
            params: [k, 0.0, 0.0, 0.0],
        }
    }

    /// A block seen last frame from one camera and warp, and this frame from another: its
    /// pixel this frame reprojects to where last frame drew it, and so does a moving thing
    /// that was there. Without a warp the result is the flat matrix's.
    #[test]
    fn warped_motion_finds_where_a_block_was_drawn_last_frame() {
        let projection = DMat4::perspective_rh(1.2, 16.0 / 9.0, 1024.0, 0.05);
        let previous = projection * DMat4::from_rotation_y(0.3);
        let current = projection * DMat4::from_rotation_y(0.35);
        let (previous_camera, camera) = (DVec3::new(10.0, 64.0, 5.0), DVec3::new(13.0, 64.5, 4.0));
        let block = DVec3::new(40.0, 50.0, -60.0);
        let (one, other) = (warp(0.002), warp(-0.001));
        for (then, now) in [
            (Some(one), Some(one)),
            (Some(other), Some(one)),
            (None, Some(one)),
            (Some(one), None),
            (None, None),
        ] {
            let drawn = |m: DMat4, eye: DVec3, w: Option<WorldWarp>| {
                let p = (block - eye).as_vec3();
                let q = w.map_or(p, |w| w.point(p));
                m.as_mat4() * q.extend(1.0)
            };
            let here = drawn(current, camera, now);
            let ndc = here.truncate() / here.w;
            let motion =
                WarpedMotion::new((previous, previous_camera, then), (current, camera, now));
            let found = motion.reproject([ndc.x, ndc.y], ndc.z);
            let expected = drawn(previous, previous_camera, then);
            let (found, expected) = (found.truncate() / found.w, expected.truncate() / expected.w);
            assert!(
                (found.truncate() - expected.truncate()).length() < 1e-3,
                "{then:?} -> {now:?}: {found} vs {expected}"
            );
            let moving = motion.previous_clip((block - camera).as_vec3());
            let moving = moving.truncate() / moving.w;
            assert!((moving.truncate() - expected.truncate()).length() < 1e-3);
            assert_eq!(motion.is_warped(), then.is_some() || now.is_some());
        }
    }

    #[test]
    fn the_envelope_holds_every_bent_point_of_the_box() {
        let w = warp(0.01);
        for (min, max) in [
            (Vec3::new(100.0, -64.0, -8.0), Vec3::new(116.0, -48.0, 8.0)),
            (Vec3::new(-30.0, -10.0, 0.0), Vec3::new(50.0, 30.0, 16.0)),
        ] {
            let (lo, hi) = w.envelope(min, max);
            for i in 0..=40 {
                for j in 0..=8 {
                    let p = min + (max - min) * Vec3::new(i as f32 / 40.0, j as f32 / 8.0, 0.5);
                    let q = w.point(p);
                    assert!(q.cmpge(lo - 1e-3).all() && q.cmple(hi + 1e-3).all(), "{q}");
                }
            }
        }
    }

    /// A shape without an envelope keeps every box, and a shape that is not the installed one
    /// bends no frame: the shaders were built without it.
    #[test]
    fn a_shape_without_an_envelope_keeps_every_box() {
        struct Plain;
        impl WarpShape for Plain {
            fn shader(&self) -> &'static str {
                IDENTITY
            }
            fn point(&self, _: [f32; 4], p: Vec3) -> Vec3 {
                p
            }
            fn unpoint(&self, _: [f32; 4], q: Vec3) -> Vec3 {
                q
            }
        }
        static PLAIN: Plain = Plain;
        bowl();
        let plain = WorldWarp {
            shape: &PLAIN,
            params: [0.0; 4],
        };
        let (lo, hi) = plain.envelope(Vec3::ZERO, Vec3::ONE);
        assert_eq!((lo, hi), (Vec3::NEG_INFINITY, Vec3::INFINITY));
        assert!(!plain.is_valid());
        assert_eq!(WorldWarp::uniform(Some(plain)), [[0.0; 4]; 2]);
    }

    #[test]
    fn no_warp_is_all_zero_in_the_uniform() {
        assert_eq!(WorldWarp::uniform(None), [[0.0; 4]; 2]);
        let nan = WorldWarp {
            params: [f32::NAN, 0.0, 0.0, 0.0],
            ..warp(0.0)
        };
        assert_eq!(WorldWarp::uniform(Some(nan)), [[0.0; 4]; 2]);
        assert_eq!(
            WorldWarp::uniform(Some(warp(0.5))),
            [[1.0, 0.0, 0.0, 0.0], [0.5, 0.0, 0.0, 0.0]]
        );
    }

    #[test]
    fn a_shape_is_installed_once() {
        let shape = bowl();
        assert!(installed().is_some_and(|s| same_shape(s, shape)));
        assert_eq!(install(shape), Err(InstallError::Installed));
    }

    /// The installed shape's WGSL, spliced as every world shader gets it, bends and unbends on
    /// the GPU as `point` and `unpoint` do on the CPU; and a frame without a warp leaves the
    /// point where it is.
    #[test]
    fn the_gpu_bends_as_the_cpu_does() {
        use wgpu::util::DeviceExt;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let w = warp(0.01);
        let points = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(30.0, -20.0, 7.0),
            Vec3::new(-45.5, 12.25, -3.0),
            Vec3::new(100.0, 64.0, 16.0),
        ];
        let source = with_warp(
            "
struct Io { warp: array<vec4<f32>, 2>, flat: array<vec4<f32>, 2>, points: array<vec4<f32>, 4> }
@group(0) @binding(0) var<storage, read> io: Io;
@group(0) @binding(1) var<storage, read_write> out: array<vec4<f32>, 12>;
@compute @workgroup_size(4) fn main(@builtin(local_invocation_index) i: u32) {
    let p = io.points[i].xyz;
    out[i] = vec4(horizon_warp(p, io.warp), 0.0);
    out[i + 4u] = vec4(horizon_unwarp(p, io.warp), 0.0);
    out[i + 8u] = vec4(horizon_warp(p, io.flat), 0.0);
}
",
        );
        let mut input: Vec<f32> = WorldWarp::uniform(Some(w)).concat();
        input.extend(WorldWarp::uniform(None).concat());
        for p in points {
            input.extend(p.extend(0.0).to_array());
        }
        let io = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&input),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let size = 12 * 16;
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: io.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: out.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&out, 0, &read, 0, size);
        queue.submit([encoder.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(30)),
            })
            .unwrap();
        let got: Vec<Vec3> =
            bytemuck::cast_slice::<u8, [f32; 4]>(&read.slice(..).get_mapped_range().unwrap())
                .iter()
                .map(|v| Vec3::new(v[0], v[1], v[2]))
                .collect();
        for (i, p) in points.into_iter().enumerate() {
            let close = |a: Vec3, b: Vec3| (a - b).length() <= 1e-4 * (1.0 + b.length());
            assert!(
                close(got[i], w.point(p)),
                "{p}: {} vs {}",
                got[i],
                w.point(p)
            );
            assert!(close(got[i + 4], w.unpoint(p)), "{p}: {}", got[i + 4]);
            assert_eq!(got[i + 8], p);
        }
    }

    #[test]
    fn a_shader_that_does_more_than_bend_is_refused() {
        assert!(check_shader(Bowl.shader()).is_ok());
        assert!(check_shader(IDENTITY).is_ok());
        let refused = |wgsl: &str, why: &str| {
            let error = check_shader(wgsl).unwrap_err();
            assert!(error.contains(why), "{wgsl}: {error}");
        };
        refused(
            "fn world_warp(p: vec3<f32>, params: vec4<f32>) -> vec3<f32> { return p; }",
            "does not define `world_unwarp`",
        );
        refused(
            &format!("{IDENTITY}@group(0) @binding(0) var<uniform> x: vec4<f32>;"),
            "binding",
        );
        refused(
            &format!(
                "{IDENTITY}@vertex fn main() -> @builtin(position) vec4<f32> {{ return vec4(0.0); }}"
            ),
            "entry point",
        );
        refused(
            &format!("{IDENTITY}override bend: f32 = 1.0;"),
            "overridable",
        );
        refused(&format!("{IDENTITY}fn horizon_mine() {{}}"), "horizon_");
        refused(
            "fn world_warp(p: vec3<f32>) -> vec3<f32> { return p; }\n\
             fn world_unwarp(q: vec3<f32>, params: vec4<f32>) -> vec3<f32> { return q; }",
            "must be",
        );
        refused("fn world_warp(", "");
    }
}
