// `invert_generic`, `invert_affine` and the formulas of `pack_projection` and `shadow_ortho` in
// this file are adapted from JOML 1.10.9's `Matrix4f` (https://github.com/JOML-CI/JOML, MIT; see
// THIRD_PARTY_NOTICES.md).
//
// Copyright (c) 2015-2026 Richard Greenlees
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.

//! The uniforms a shader pack's post-processing programs read once per frame (spec 5.2, class
//! F), from the renderer's `Frame` and the few values only the game knows (`PackInputs`).
//! Matrices follow GL's conventions (5.5): `gbufferProjection` maps view depth to clip z in
//! [-w, w], and the depth buffers packs read hold GL window depth.

use glam::{DMat4, DVec3, Mat4, Vec3, Vec4};
use horizon_shaders::Shadow;

use super::Frame;

/// Classic pack camera origin (shader-packs-spec OQ-10). Walk up to 30,000 blocks on
/// each horizontal axis before moving its origin. After a horizontal teleport of more
/// than 1,000 blocks on an axis, snap that axis's origin to a whole multiple of 30,000
/// so world-anchored pack patterns stay aligned. Never shift altitude.
fn camera_wrap_offset(origin: DVec3, camera: DVec3, previous: DVec3) -> DVec3 {
    const RANGE: f64 = 30_000.0;
    const TELEPORT: f64 = 1_000.0;
    let axis = |value: f64, prev: f64, offset: f64| {
        if (value - prev).abs() > TELEPORT {
            value - value.rem_euclid(RANGE)
        } else {
            let local = value - offset;
            if local.abs() >= RANGE {
                // A first frame can start many ranges away from the world origin.
                offset + (local / RANGE).trunc() * RANGE
            } else {
                offset
            }
        }
    };
    DVec3::new(
        axis(camera.x, previous.x, origin.x),
        0.0,
        axis(camera.z, previous.z, origin.z),
    )
}

/// What the game passes for the pack's uniforms, beyond what `Frame` carries.
#[derive(Clone, Copy, Debug, Default)]
pub struct PackInputs {
    /// Crosshair block corner and its particle sprite's atlas layer.
    pub selected_block: Option<([i32; 3], Option<u32>)>,
    /// `Level.getDayTime`.
    pub day_time: i64,
    /// The interpolated rain and thunder levels, 0..1.
    pub rain: f32,
    pub thunder: f32,
    /// The fluid at the camera: 0 none, 1 water, 2 lava, 3 powder snow.
    pub eye_in: i32,
    pub blindness: f32,
    /// Block and sky light at the camera, 0..15.
    pub eye_light: [i32; 2],
    pub hide_gui: bool,
    /// The brightness option, 0..1.
    pub brightness: f32,
    /// The biome at the camera (3.4): registry id, `CAT_*`, `PPT_*`, temperature, downfall.
    pub biome: i32,
    pub biome_category: i32,
    pub biome_precipitation: i32,
    pub temperature: f32,
    pub rainfall: f32,
    /// Whether the biome at the camera is known (its chunk is loaded).
    pub biome_known: bool,
    /// The running native pack's `frame.biome_key` for the biome at the camera: the first
    /// `[[biomes]]` entry naming it, 0 when none does or the chunk isn't loaded.
    pub biome_key: u32,
    /// `heldItemId`, `heldItemId2` (item.properties, 5.3) and `heldBlockLightValue(2)`.
    pub held_items: [i32; 2],
    pub held_light: [i32; 2],
    /// `isRightHanded` (the Main Hand option) and `is_on_ground`.
    pub right_handed: bool,
    pub on_ground: bool,
    /// The dimension type's lowest block (`bedrockLevel`), build height (`heightLimit`),
    /// logical height, sky light and ceiling.
    pub min_y: i32,
    pub height: i32,
    pub logical_height: i32,
    pub has_skylight: bool,
    pub has_ceiling: bool,
    /// `isElytraFlying`: the player is fall flying.
    pub elytra_flying: bool,
    /// `cloudHeight`, see [`cloud_height`].
    pub cloud_height: f32,
    /// `cloudTime`: how far the game's clouds have moved along X, in blocks (`clouds::drift`
    /// times vanilla's 0.03 blocks a tick). Iris 1.11.7 gives it, though ShaderDoc doesn't list
    /// it: observed with a probe pack, three game times 0.03 apart per tick.
    pub cloud_time: f32,
    /// The values native mods hand their packs (`frame.mods`, `native_shader_params`).
    pub mod_params: [[f32; 4]; 8],
    /// The player's state, for Iris's status uniforms.
    pub status: PlayerStatus,
    /// The End flash: its intensity, 0..1 (0 outside the End), and its direction from the
    /// camera in world space, of length 100 (`endFlashIntensity`, `endFlashPosition`).
    pub end_flash: f32,
    pub end_flash_direction: Vec3,
    /// The dimension type's `ambient_light` (`ambientLight`).
    pub ambient_light: f32,
    /// The camera's dimension for a Horizon pack (`Frame.dimension`): 0 the Overworld, -1 the
    /// Nether, 1 the End, 2 one a data pack or a mod adds.
    pub dimension: i32,
    /// The player's cave mood, 0..1 (`BiomeAmbientSoundsHandler`'s moodiness):
    /// `playerMood` and `constantMood`.
    pub mood: f32,
    /// `bossBattle`: which boss bar shows, 0 none, 1 custom, 2 the Ender Dragon,
    /// 3 the Wither, 4 a raid.
    pub boss_battle: i32,
    /// The `[[entity_materials]]` ids of the items held in the main hand (x) and off hand (y),
    /// for a Horizon pack's `frame.held_item`; 0 where a hand is empty or no entry names its
    /// item.
    pub held_item: [u32; 2],
    /// Native hand order, independent of classic pack IDs and oldHandLight.
    pub native_held_light: [u32; 2],
    /// `lightningBoltPosition`: the last bolt drawn this frame, camera-relative,
    /// with `w` 1, or all zero when none was drawn (see [`lightning_bolt_position`]).
    pub lightning_bolt_position: [f32; 4],
    /// Under `HORIZON_STILL`, the world's ticks: the pack's clock (`frameTimeCounter`,
    /// `frameCounter`) instead of the wall clock and the frames drawn, and smoothed values
    /// (`wetness`, `eyeBrightnessSmooth`, `centerDepthSmooth`) at their targets.
    pub still_ticks: Option<u64>,
    /// A scripted clock (`screenshot-sequence`): taken before `still_ticks` and the wall
    /// clock, and smoothed values move by its `delta`.
    pub frame_timing: Option<FrameTiming>,
}

/// One frame of a scripted pack clock: the frame's number from 1, the seconds since frame 1,
/// and the seconds since the frame before (0 on frame 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameTiming {
    pub counter: u32,
    pub elapsed: f32,
    pub delta: f32,
}

impl FrameTiming {
    /// Frame `n` (from 1) of frames `step_ms` milliseconds apart (`16.666667` for 60 fps). The
    /// elapsed time is worked out in f64, so frame 10 000 is as exact as frame 2.
    pub fn nth(n: u32, step_ms: f64) -> Self {
        let step = step_ms / 1000.0;
        Self {
            counter: n,
            elapsed: (f64::from(n.saturating_sub(1)) * step) as f32,
            delta: if n <= 1 { 0.0 } else { step as f32 },
        }
    }
}

/// The `cloudHeight` uniform: the dimension's `visual/cloud_height`
/// (`EnvironmentAttributes.CLOUD_HEIGHT`, 192.33 where the dimension doesn't set it), whether or
/// not it has clouds. ShaderDoc says NaN for a dimension without clouds, but Iris 1.11.7 reads
/// 192.33 in the Nether and the End, in every program kind our probe packs read it from.
pub fn cloud_height(sky: &crate::environment::Sky) -> f32 {
    sky.cloud_height
}

/// The `lightningBoltPosition` uniform (spec 5.2) for the bolts drawn this frame, in draw
/// order: the last one's foot relative to the camera, in double precision as the bolt
/// renderer offsets its instances, with `w` 1; all zero when none was drawn, so a pack tells
/// a drawn bolt from none by `w` alone.
pub fn lightning_bolt_position(camera: DVec3, bolts: &[super::lightning::Bolt]) -> [f32; 4] {
    bolts.last().map_or([0.0; 4], |bolt| {
        let d = (DVec3::from_array(bolt.at) - camera).as_vec3();
        [d.x, d.y, d.z, 1.0]
    })
}

/// The local player's state behind Iris's status uniforms (`currentPlayerHealth`,
/// `isSpectator`, `is_burning`...).
#[derive(Clone, Copy, Debug, Default)]
pub struct PlayerStatus {
    /// Survival or adventure: the vitals are -1 in creative and spectator.
    pub survival: bool,
    pub health: f32,
    pub max_health: f32,
    pub food: f32,
    /// Air supply ticks, of 300.
    pub air: f32,
    /// Armor points (the `armor` attribute).
    pub armor: f32,
    pub spectator: bool,
    pub riding: bool,
    pub feet_in_water: bool,
    pub swimming: bool,
    pub burning: bool,
    pub hurt: bool,
    pub invisible: bool,
    pub sneaking: bool,
    pub sprinting: bool,
}

/// `maxPlayerHunger`, `maxPlayerAir` and `maxPlayerArmor`: Minecraft's own maximums.
pub(super) const MAX_HUNGER: f32 = 20.0;
pub(super) const MAX_AIR: f32 = 300.0;
pub(super) const MAX_ARMOR: f32 = 50.0;

/// One uniform's value: up to 16 floats or 3 integers.
#[derive(Clone, Copy, Debug)]
pub enum Value {
    F([f32; 16]),
    I([i32; 3]),
}

impl Value {
    fn f(v: &[f32]) -> Self {
        let mut a = [0.0; 16];
        a[..v.len()].copy_from_slice(v);
        Value::F(a)
    }
    fn i(v: &[i32]) -> Self {
        let mut a = [0; 3];
        a[..v.len()].copy_from_slice(v);
        Value::I(a)
    }

    /// Whether a program that declares the built-in `name` as `ty` reads this value. Iris 1.11.7
    /// disables a built-in declared with another GLSL type than the one it gives ("Wrong uniform
    /// type ... Disabling that uniform"), and the program reads 0. Our probe packs saw it for a
    /// float declared `int` or `vec2`, an int `float`, an `ivec2` `vec2`, `int` or `ivec3`, a
    /// `vec3` `vec2` or `vec4`, a `mat4` `mat3`, and any `uint`; an int or a bool built-in
    /// declared `bool` or `int` was kept. A float declared `bool` is left as it was: Iris warned,
    /// but our probe read true.
    pub fn read_as(&self, name: &str, ty: &str) -> bool {
        let int = matches!(self, Value::I(_));
        let (declared_int, size) = match ty {
            "float" => (false, 1),
            "bool" if !int => return true,
            "int" | "bool" => (true, 1),
            "mat2" => (false, 4),
            "mat3" => (false, 9),
            "mat4" => (false, 16),
            t if t.starts_with('u') => return false,
            t if let Some(n) = t.strip_prefix("ivec") => (true, n.parse().unwrap_or(0)),
            t if let Some(n) = t.strip_prefix("vec") => (false, n.parse().unwrap_or(0)),
            _ => return true,
        };
        let name = name.strip_prefix("gbuffers.").unwrap_or(name);
        declared_int == int && size == components(name)
    }

    /// Writes the value as the type the pack declared, at `offset` of a std140 block.
    pub fn write(&self, ty: &str, out: &mut [u8], offset: usize) {
        let count = match ty.as_bytes().last() {
            Some(n @ b'2'..=b'4') if ty.contains("vec") => (n - b'0') as usize,
            _ => 1,
        };
        // Most values already have the requested representation. In particular, a float
        // or matrix write need not convert all 16 components to integers.
        if ty == "bool" || ty.starts_with(['i', 'u']) {
            let mut integers = [0; 4];
            match self {
                Value::I(i) => integers[..3].copy_from_slice(i),
                Value::F(f) => {
                    for (dst, src) in integers[..count].iter_mut().zip(f) {
                        *dst = *src as i32;
                    }
                }
            }
            put(out, offset, bytemuck::cast_slice(&integers[..count]));
            return;
        }

        let mut converted = [0.0; 16];
        let floats = match self {
            Value::F(f) => f,
            Value::I(i) => {
                converted[..3].copy_from_slice(&i.map(|v| v as f32));
                &converted
            }
        };
        if ty == "mat3" {
            // std140: three columns, each padded to a vec4, from the mat4's upper left.
            for c in 0..3 {
                let column = &floats[c * 4..c * 4 + 3];
                put(out, offset + c * 16, bytemuck::cast_slice(column));
            }
        } else {
            let count = if ty == "mat4" { 16 } else { count };
            put(out, offset, bytemuck::cast_slice(&floats[..count]));
        }
    }
}

fn put(out: &mut [u8], offset: usize, bytes: &[u8]) {
    if let Some(dst) = out.get_mut(offset..offset + bytes.len()) {
        dst.copy_from_slice(bytes);
    }
}

/// The uniforms provided, in the order of [`FrameUniforms::values`].
pub const NAMES: &[&str] = &[
    "cameraPosition",
    "previousCameraPosition",
    "eyeAltitude",
    "upPosition",
    "sunPosition",
    "moonPosition",
    "shadowLightPosition",
    "sunAngle",
    "shadowAngle",
    "worldTime",
    "worldDay",
    "moonPhase",
    "frameCounter",
    "frameTime",
    "frameTimeCounter",
    "viewWidth",
    "viewHeight",
    "aspectRatio",
    "screenSize",
    "fsrScreenSize",
    "fsrRenderScale",
    "near",
    "far",
    "rainStrength",
    "wetness",
    "thunderStrength",
    "fogColor",
    "skyColor",
    "fogMode",
    "fogStart",
    "fogEnd",
    "fogDensity",
    "fogShape",
    "isEyeInWater",
    "blindness",
    "nightVision",
    "darknessFactor",
    "darknessLightFactor",
    "screenBrightness",
    "hideGUI",
    "eyeBrightness",
    "eyeBrightnessSmooth",
    "heldItemId",
    "heldItemId2",
    "heldBlockLightValue",
    "heldBlockLightValue2",
    "renderStage",
    "biome",
    "biome_category",
    "biome_precipitation",
    "temperature",
    "rainfall",
    "gbufferModelView",
    "gbufferModelViewInverse",
    "gbufferProjection",
    "gbufferProjectionInverse",
    "gbufferPreviousModelView",
    "gbufferPreviousProjection",
    "atlasSize",
    "shadowModelView",
    "shadowModelViewInverse",
    "shadowProjection",
    "shadowProjectionInverse",
    "cameraPositionInt",
    "cameraPositionFract",
    "previousCameraPositionInt",
    "previousCameraPositionFract",
    "eyePosition",
    "relativeEyePosition",
    "playerLookVector",
    "playerBodyVector",
    "firstPersonCamera",
    "currentPlayerHealth",
    "maxPlayerHealth",
    "currentPlayerHunger",
    "maxPlayerHunger",
    "currentPlayerAir",
    "maxPlayerAir",
    "currentPlayerArmor",
    "maxPlayerArmor",
    "isSpectator",
    "isRiding",
    "feetInWater",
    "inSwimmingAnimation",
    "is_burning",
    "is_hurt",
    "is_invisible",
    "is_sneaking",
    "is_sprinting",
    "endFlashIntensity",
    "endFlashPosition",
    "ambientLight",
    "playerMood",
    "constantMood",
    "centerDepthSmooth",
    "alphaTestRef",
    "entityId",
    "blockEntityId",
    "entityColor",
    GBUFFERS_FOG_MODE,
    GBUFFERS_FOG_SHAPE,
    GBUFFERS_CENTER_DEPTH,
    "isRightHanded",
    "is_on_ground",
    "bedrockLevel",
    "heightLimit",
    "logicalHeightLimit",
    "hasSkylight",
    "hasCeiling",
    "cloudTime",
    // Horizon's own: Horizon Extras' dynamic lights (`dynamic_light.rs`), nearest first: how
    // many, and each one's camera-relative position and light level (zeros past the count).
    "horizonDynamicLightCount",
    "horizonDynamicLight0",
    "horizonDynamicLight1",
    "horizonDynamicLight2",
    "horizonDynamicLight3",
    "horizonDynamicLight4",
    "horizonDynamicLight5",
    "horizonDynamicLight6",
    "horizonDynamicLight7",
    "horizonDynamicLight8",
    "horizonDynamicLight9",
    "horizonDynamicLight10",
    "horizonDynamicLight11",
    "horizonDynamicLight12",
    "horizonDynamicLight13",
    "horizonDynamicLight14",
    "horizonDynamicLight15",
    // Horizon's own: the boats' water patches, for the shadow pass's water (`water_patches`):
    // how many, then each one's corner and y range, and its two horizontal edges.
    "horizonWaterPatchCount",
    "horizonWaterPatch0",
    "horizonWaterPatch1",
    "horizonWaterPatch2",
    "horizonWaterPatch3",
    "horizonWaterPatch4",
    "horizonWaterPatch5",
    "horizonWaterPatch6",
    "horizonWaterPatch7",
    "horizonWaterPatch8",
    "horizonWaterPatch9",
    "horizonWaterPatch10",
    "horizonWaterPatch11",
    "horizonWaterPatch12",
    "horizonWaterPatch13",
    "horizonWaterPatch14",
    "horizonWaterPatch15",
    "horizonWaterPatch16",
    "horizonWaterPatch17",
    "horizonWaterPatch18",
    "horizonWaterPatch19",
    "horizonWaterPatch20",
    "horizonWaterPatch21",
    "horizonWaterPatch22",
    "horizonWaterPatch23",
    "horizonWaterPatch24",
    "horizonWaterPatch25",
    "horizonWaterPatch26",
    "horizonWaterPatch27",
    "horizonWaterPatch28",
    "horizonWaterPatch29",
    "horizonWaterPatch30",
    "horizonWaterPatch31",
    "isElytraFlying",
    "cloudHeight",
    "bossBattle",
    "lightningBoltPosition",
];

/// What programs that draw the game's geometry (gbuffers, shadow) read as `fogMode`,
/// `fogShape` and `centerDepthSmooth`: no GLSL name can hold a dot, so no pack reads these
/// directly.
const GBUFFERS_FOG_MODE: &str = "gbuffers.fogMode";
const GBUFFERS_FOG_SHAPE: &str = "gbuffers.fogShape";
const GBUFFERS_CENTER_DEPTH: &str = "gbuffers.centerDepthSmooth";

/// Values carried from frame to frame.
pub struct FrameUniforms {
    pub values: Vec<Value>,
    /// The block atlas's size (`atlasSize`), 0 without one.
    pub atlas: [u32; 2],
    start: std::time::Instant,
    last: Option<std::time::Instant>,
    frame: u32,
    /// The tick `eval_custom` restarts the custom uniforms at: every frame's under STILL; on a
    /// scripted clock's frame 1 only 0 (where a freshly parsed pack starts), so its later frames
    /// carry their smoothing and randoms.
    custom_restart: Option<u64>,
    previous: Option<(glam::DVec3, Mat4, Mat4)>,
    camera_origin: DVec3,
    wetness: f32,
    eye_smooth: [f32; 2],
    /// `depthtex0` at the screen's centre as last read back, and `centerDepthSmooth`.
    pub center_depth_raw: Option<f32>,
    center_depth: Option<f32>,
    /// The pack's shadow settings (7.1).
    pub shadow: Shadow,
    /// The pack's smoothing half-lives in ticks (`horizon_shaders::HALF_LIVES`).
    pub half_lives: [Option<f32>; 4],
}

impl Default for FrameUniforms {
    fn default() -> Self {
        Self {
            values: Vec::new(),
            atlas: [0; 2],
            start: std::time::Instant::now(),
            last: None,
            frame: 0,
            custom_restart: None,
            previous: None,
            camera_origin: DVec3::ZERO,
            wetness: 0.0,
            eye_smooth: [0.0; 2],
            center_depth_raw: None,
            center_depth: None,
            shadow: Shadow::default(),
            half_lives: [None; 4],
        }
    }
}

/// `(0, 100, 0)` on the frame the sky draws a body on: Y -90°, then X by its angle in degrees;
/// `sunPathRotation` (`tilt`, degrees) then turns the path about the world's X axis (7.1, OQ-6).
fn body(angle: f32, tilt: f32) -> Vec3 {
    (tilt_matrix(tilt)
        * Mat4::from_rotation_y((-90.0f32).to_radians())
        * Mat4::from_rotation_x(angle.to_radians()))
    .transform_vector3(Vec3::new(0.0, 100.0, 0.0))
}

/// `sunPosition` and `moonPosition` (`angle`: the body's sky angle in degrees) and `upPosition`
/// (`angle` none) to the last bit, as Iris 1.11.7 gives them: our probes' readings (50: 25 ticks
/// of day and night, `sunPathRotation` 0 and 30, four view directions) fit `(0, 100, 0, 0)`
/// times `gbufferModelView` turned by JOML quaternions, in floats: `rotate(rotationY(-90°))`,
/// then for a body `rotate(rotationZ(sunPathRotation))` and `rotate(rotationX(angle))`. Turned
/// by matrices instead, as `body` and vanilla 26.3's sky do, 4e-6 stands where Iris has an exact
/// 0, and the rest differs by 1 to 2 ulps (#8464).
fn celestial(view: Mat4, tilt: f32, angle: Option<f32>) -> Vec3 {
    use crate::camera::joml::{Mat4 as Joml, Quat};
    use horizon_core::geometry::trig::DEG_TO_RAD;
    let mut m = Joml::affine(view);
    m.rotate_affine(Quat::rotation_y(-90.0 * DEG_TO_RAD));
    if let Some(angle) = angle {
        m.rotate_affine(Quat::rotation_z(tilt * DEG_TO_RAD));
        m.rotate_affine(Quat::rotation_x(angle * DEG_TO_RAD));
    }
    Vec3::from_array(m.transform_affine([0.0, 100.0, 0.0, 0.0]))
}

/// `sunPathRotation`'s turn of the sky's bodies: `tilt` degrees about the world's X axis, so a
/// positive angle moves the noon sun toward -Z (north), as Iris does.
pub fn tilt_matrix(tilt: f32) -> Mat4 {
    Mat4::from_rotation_x(-tilt.to_radians())
}

/// The world direction of the shadow light (7.1): the sun by day, the moon by night.
pub fn shadow_light(frame: &Frame, shadow: &Shadow) -> Vec3 {
    moon_light(frame, shadow, frame.sky.moon_angle)
}

/// How far in degrees a native pack's light moves between Shadow Cache redraws: the sun covers
/// it in about 0.8 s of a running day, and a shadow 10 blocks long moves 0.04 blocks.
pub const NATIVE_LIGHT_STEP: f32 = 0.25;

/// `shadow_light` with the moon at `moon_angle` degrees (a native pack's `[sky] moon_period`),
/// stepped for the Shadow Cache: with it on and a pack whose terrain shadow can be kept
/// (`keepable`: no `[vertex]` or `[displacement]`), its sky angle moves in steps of
/// `NATIVE_LIGHT_STEP`, so the kept map stays the light's between steps instead of being drawn
/// again every frame of a running day. `shaders/` packs keep `shadow_light`, to Iris's bit.
pub fn native_light(frame: &Frame, shadow: &Shadow, moon_angle: f32, keepable: bool) -> Vec3 {
    let angle = light_angle(frame, moon_angle);
    let angle = if frame.shadow_cache && keepable {
        (angle / NATIVE_LIGHT_STEP).round() * NATIVE_LIGHT_STEP
    } else {
        angle
    };
    body(angle, shadow.sun_path_rotation).normalize()
}

/// `shadow_light` with the moon at `moon_angle` degrees (a native pack's `[sky] moon_period`).
pub fn moon_light(frame: &Frame, shadow: &Shadow, moon_angle: f32) -> Vec3 {
    body(light_angle(frame, moon_angle), shadow.sun_path_rotation).normalize()
}

/// The sky angle in degrees of the body that lights the frame: the sun by day, the moon (at
/// `moon_angle`) by night.
pub fn light_angle(frame: &Frame, moon_angle: f32) -> f32 {
    let sun_angle = (frame.sky.sun_angle / 360.0 + 0.25).rem_euclid(1.0);
    if sun_angle < 0.5 {
        frame.sky.sun_angle
    } else {
        moon_angle
    }
}

/// A sky angle in degrees as the fraction of a day Iris 1.11.7 gives packs (`sunAngle`,
/// `shadowAngle`): 0 at sunrise, 0.25 at noon. Our probes' readings fit `((angle + 90) % 360)
/// / 360` in floats to the last bit, by day and by night.
fn day_fraction(degrees: f32) -> f32 {
    (degrees + 90.0) % 360.0 / 360.0
}

/// The frame's [`WorldLook`](crate::render_slots::WorldLook) for `world_drawn`: `pack` is the
/// shader pack's sun path rotation and moon angle in degrees, a `shaders/` or a native one (a
/// native pack's `[sky] moon_period` orbits its moon; `None`: no pack drew the frame).
pub fn world_look(frame: &Frame, pack: Option<(f32, f32)>) -> crate::render_slots::WorldLook {
    let sky = &frame.sky;
    let (tilt, moon) = pack.unwrap_or((0.0, sky.moon_angle));
    let (fog_color, fog) = super::fog_uniform(frame);
    let rgb1 = |c: [f32; 3]| [c[0], c[1], c[2], 1.0];
    crate::render_slots::WorldLook {
        sky_color: rgb1(sky.sky_color),
        fog_color,
        fog,
        sun_direction: body(sky.sun_angle, tilt).normalize(),
        moon_direction: body(moon, tilt).normalize(),
        light_direction: body(light_angle(frame, moon), tilt).normalize(),
        sun_angle: day_fraction(sky.sun_angle),
        sky_light_factor: sky.sky_light_factor,
        sky_light_color: sky.sky_light_color,
        ambient_light_color: sky.ambient_light_color,
        block_light_tint: sky.block_light_tint,
        sunrise_color: sky.sunrise_color,
        star_brightness: sky.star_brightness,
        underwater: frame.underwater,
        water_fog_color: frame.water_fog,
        night_vision: frame.night_vision,
        shader_pack: pack.is_some(),
    }
}

/// `shadowAngle`: the day fraction of the body that casts the shadows, the sun by day and the
/// moon (taken below 360) at night.
fn shadow_angle(frame: &Frame) -> f32 {
    let sun = day_fraction(frame.sky.sun_angle);
    if sun < 0.5 {
        sun
    } else {
        day_fraction(frame.sky.moon_angle % 360.0)
    }
}

/// The angle in degrees `shadowModelView` turns the light's path by, from `shadowAngle`:
/// `(shadowAngle - 0.25) * 360` in floats, plus 360 when that is negative. Our probes' readings
/// of Iris 1.11.7 (50: 25 ticks of day and night, among them 7295 to 7305 one by one, with
/// `sunPathRotation` 0 and 30) fit this to the last bit; the body's own sky angle, which the
/// fraction is made from, misses 16 of them by 1 to 6 ulps (#8464).
fn shadow_matrix_degrees(frame: &Frame) -> f32 {
    let degrees = (shadow_angle(frame) - 0.25) * 360.0;
    if degrees < 0.0 {
        degrees + 360.0
    } else {
        degrees
    }
}

/// `shadowModelView` and its inverse to the last bit, as Iris 1.11.7 gives them: our probes'
/// readings (times of day and night, `sunPathRotation` 0 and 30, cameras off the block grid)
/// fit these JOML float operations, in this order: `rotateX(90°)`, `rotateZ(-angle)` with
/// `shadow_matrix_degrees`, `rotateX(sunPathRotation)`, then `translate` by minus the origin
/// `shadow_camera` describes, from the camera's position as a float; and JOML's `invert()`.
/// `shadow_camera`'s view, built in doubles, differs in the last bits (6e-17 for 0), and on a
/// texel boundary of the map that is enough to read the other texel (#8464).
pub fn shadow_model_view(frame: &Frame, shadow: &Shadow) -> (Mat4, Mat4) {
    use horizon_core::geometry::trig::DEG_TO_RAD;
    let mut m = crate::camera::joml::Mat4::IDENTITY;
    m.rotate_x(90.0 * DEG_TO_RAD);
    m.rotate_z(-(shadow_matrix_degrees(frame) * DEG_TO_RAD));
    m.rotate_x(shadow.sun_path_rotation * DEG_TO_RAD);
    let step = shadow.interval;
    if step > 0.0 {
        let camera = frame.camera.as_vec3();
        let remainder = if shadow.euclidean_snap {
            camera.rem_euclid(Vec3::splat(step))
        } else {
            camera % step
        };
        let origin = Vec3::splat(step / 2.0) - remainder;
        m.translate(-origin.x, -origin.y, -origin.z);
    }
    let inverse = m
        .invert_orthonormal()
        .expect("rotations and a translation are orthonormal");
    (m.to_glam(), inverse.to_glam())
}

/// `gbufferProjection` and its inverse to the last bit, as Iris 1.11.7 gives them: our probes'
/// readings fit JOML's `setPerspective` formula worked in doubles from the float field of view
/// in radians, the float aspect ratio and the near plane 0.05 as a float, narrowed to floats;
/// and JOML's general `invert()` of that, in floats. glam's perspective differs in the last
/// bits.
pub fn pack_projection(fov_degrees: f32, aspect: f32, far: f32) -> (Mat4, Mat4) {
    use horizon_core::geometry::trig::DEG_TO_RAD;
    let fov = f64::from(fov_degrees * DEG_TO_RAD);
    let (aspect, near, far) = (f64::from(aspect), f64::from(0.05f32), f64::from(far));
    let h = (fov * 0.5).tan();
    let m = glam::DMat4::from_cols(
        glam::DVec4::new(1.0 / (h * aspect), 0.0, 0.0, 0.0),
        glam::DVec4::new(0.0, 1.0 / h, 0.0, 0.0),
        glam::DVec4::new(0.0, 0.0, (far + near) / (near - far), -1.0),
        glam::DVec4::new(0.0, 0.0, (far + far) * near / (near - far), 0.0),
    )
    .as_mat4();
    (m, invert_generic(m))
}

/// JOML's `Matrix4f.invert()` of a matrix with no known shape (`invertGeneric`), operation by
/// operation (JOML's `Math.fma` without `joml.useMathFma` is a product and a sum).
fn invert_generic(m: Mat4) -> Mat4 {
    let g = |c: usize, r: usize| m.col(c)[r];
    let (m00, m01, m02, m03) = (g(0, 0), g(0, 1), g(0, 2), g(0, 3));
    let (m10, m11, m12, m13) = (g(1, 0), g(1, 1), g(1, 2), g(1, 3));
    let (m20, m21, m22, m23) = (g(2, 0), g(2, 1), g(2, 2), g(2, 3));
    let (m30, m31, m32, m33) = (g(3, 0), g(3, 1), g(3, 2), g(3, 3));
    let a = m00 * m11 - m01 * m10;
    let b = m00 * m12 - m02 * m10;
    let c = m00 * m13 - m03 * m10;
    let d = m01 * m12 - m02 * m11;
    let e = m01 * m13 - m03 * m11;
    let f = m02 * m13 - m03 * m12;
    let gg = m20 * m31 - m21 * m30;
    let h = m20 * m32 - m22 * m30;
    let i = m20 * m33 - m23 * m30;
    let j = m21 * m32 - m22 * m31;
    let k = m21 * m33 - m23 * m31;
    let l = m22 * m33 - m23 * m32;
    let det = 1.0 / (a * l - b * k + c * j + d * i - e * h + f * gg);
    // `Math.fma(x, y, z)` unfused.
    let fma = |x: f32, y: f32, z: f32| x * y + z;
    Mat4::from_cols_array(&[
        fma(m11, l, fma(-m12, k, m13 * j)) * det,
        fma(-m01, l, fma(m02, k, -m03 * j)) * det,
        fma(m31, f, fma(-m32, e, m33 * d)) * det,
        fma(-m21, f, fma(m22, e, -m23 * d)) * det,
        fma(-m10, l, fma(m12, i, -m13 * h)) * det,
        fma(m00, l, fma(-m02, i, m03 * h)) * det,
        fma(-m30, f, fma(m32, c, -m33 * b)) * det,
        fma(m20, f, fma(-m22, c, m23 * b)) * det,
        fma(m10, k, fma(-m11, i, m13 * gg)) * det,
        fma(-m00, k, fma(m01, i, -m03 * gg)) * det,
        fma(m30, e, fma(-m31, c, m33 * a)) * det,
        fma(-m20, e, fma(m21, c, -m23 * a)) * det,
        fma(-m10, j, fma(m11, h, -m12 * gg)) * det,
        fma(m00, j, fma(-m01, h, m02 * gg)) * det,
        fma(-m30, d, fma(m31, b, -m32 * a)) * det,
        fma(m20, d, fma(-m21, b, m22 * a)) * det,
    ])
}

/// `shadow_camera`'s view and projection in wgpu's clip space (depth 0..1), for culling.
pub fn shadow_culling(frame: &Frame, shadow: &Shadow) -> Mat4 {
    shadow_culling_at(shadow_light(frame, shadow), frame.camera, shadow)
}

/// `shadow_culling` for the direction toward the light and the camera's position.
pub fn shadow_culling_at(light: Vec3, camera: DVec3, shadow: &Shadow) -> Mat4 {
    let (view, gl) = shadow_camera(light, camera, shadow);
    // GL's depth -w..w to wgpu's 0..w.
    let depth = Mat4::from_cols(
        Vec4::X,
        Vec4::Y,
        Vec4::new(0.0, 0.0, 0.5, 0.0),
        Vec4::new(0.0, 0.0, 0.5, 1.0),
    );
    depth * gl * view
}

/// How far toward the light a `shadowMapFov` projection starts, in blocks.
const SHADOW_EYE: f32 = 100.0;

/// The orthographic shadow projection's planes when the pack sets none, as JOML's `zNear` and
/// `zFar`: Iris 1.11.7's, measured with a probe pack (each unset plane on its own).
const SHADOW_NEAR: f32 = -100.05;
const SHADOW_FAR: f32 = 156.0;

/// `shadowProjection` and its inverse to the last bit, as Iris 1.11.7 gives them: our probes'
/// readings (13 settings of `shadowDistance`, `shadowNearPlane` and `shadowFarPlane`, each
/// plane set or not) fit JOML's `setOrtho` over `shadowDistance` each side with `zZeroToOne`,
/// its depth terms then taken to GL's -1..1 (`m22 * 2`, `m32 * 2 - 1`), in floats; and JOML's
/// `invertAffine` of that. The planes are the pack's, or `SHADOW_NEAR`/`SHADOW_FAR`: a pack
/// that sets one gets it as it is, with no 100-block offset (#8464).
fn shadow_ortho(shadow: &Shadow) -> (Mat4, Mat4) {
    let d = shadow.distance;
    let near = shadow.near.unwrap_or(SHADOW_NEAR);
    let far = shadow.far.unwrap_or(SHADOW_FAR);
    let side = 2.0 / (d - -d);
    let projection = Mat4::from_cols(
        Vec4::new(side, 0.0, 0.0, 0.0),
        Vec4::new(0.0, side, 0.0, 0.0),
        Vec4::new(0.0, 0.0, 1.0 / (near - far) * 2.0, 0.0),
        Vec4::new(0.0, 0.0, near / (near - far) * 2.0 - 1.0, 1.0),
    );
    (projection, invert_affine(projection))
}

/// JOML's `Matrix4f.invertAffine()`, operation by operation.
fn invert_affine(m: Mat4) -> Mat4 {
    let g = |c: usize, r: usize| m.col(c)[r];
    let (m00, m01, m02) = (g(0, 0), g(0, 1), g(0, 2));
    let (m10, m11, m12) = (g(1, 0), g(1, 1), g(1, 2));
    let (m20, m21, m22) = (g(2, 0), g(2, 1), g(2, 2));
    let (m30, m31, m32) = (g(3, 0), g(3, 1), g(3, 2));
    let (m11m00, m10m01, m10m02) = (m00 * m11, m01 * m10, m02 * m10);
    let (m12m00, m12m01, m11m02) = (m00 * m12, m01 * m12, m02 * m11);
    let det = (m11m00 - m10m01) * m22 + (m10m02 - m12m00) * m21 + (m12m01 - m11m02) * m20;
    let s = 1.0 / det;
    let (m10m22, m10m21, m11m22) = (m10 * m22, m10 * m21, m11 * m22);
    let (m11m20, m12m21, m12m20) = (m11 * m20, m12 * m21, m12 * m20);
    let (m20m02, m20m01, m21m02) = (m20 * m02, m20 * m01, m21 * m02);
    let (m21m00, m22m01, m22m00) = (m21 * m00, m22 * m01, m22 * m00);
    Mat4::from_cols_array(&[
        (m11m22 - m12m21) * s,
        (m21m02 - m22m01) * s,
        (m12m01 - m11m02) * s,
        0.0,
        (m12m20 - m10m22) * s,
        (m22m00 - m20m02) * s,
        (m10m02 - m12m00) * s,
        0.0,
        (m10m21 - m11m20) * s,
        (m20m01 - m21m00) * s,
        (m11m00 - m10m01) * s,
        0.0,
        (m10m22 * m31 - m10m21 * m32 + m11m20 * m32 - m11m22 * m30 + m12m21 * m30 - m12m20 * m31)
            * s,
        (m20m02 * m31 - m20m01 * m32 + m21m00 * m32 - m21m02 * m30 + m22m01 * m30 - m22m00 * m31)
            * s,
        (m11m02 * m30 - m12m01 * m30 + m12m00 * m31 - m10m02 * m31 + m10m01 * m32 - m11m00 * m32)
            * s,
        1.0,
    ])
}

/// The shadow camera as Iris places it (7.1; measured from the outside): its view (player
/// space to shadow view space) and GL projection. The view undoes `sunPathRotation`, turns the
/// light's path about Z by the light's angle from the zenith, then X by 90 degrees, so the
/// light lies on the view's +Z. Its origin is `shadowIntervalSize / 2 - camera % interval`
/// (the remainder takes the camera's sign) from the player on each world axis, so the map moves
/// in whole steps. The orthographic projection is `shadow_ortho`'s; or perspective with
/// `shadowMapFov`, from `shadowNearPlane` (0.05) to `shadowFarPlane` (256) counted from
/// `SHADOW_EYE` blocks toward the light.
pub fn shadow_camera(light: Vec3, camera: DVec3, shadow: &Shadow) -> (Mat4, Mat4) {
    let tilt = f64::from(shadow.sun_path_rotation).to_radians();
    let untilted = DMat4::from_rotation_x(tilt).transform_vector3(light.as_dvec3());
    let zenith = untilted.x.atan2(untilted.y);
    let rotation = DMat4::from_rotation_x(std::f64::consts::FRAC_PI_2)
        * DMat4::from_rotation_z(zenith)
        * DMat4::from_rotation_x(tilt);
    let step = f64::from(shadow.interval);
    let origin = if step > 0.0 {
        let remainder = if shadow.euclidean_snap {
            camera.rem_euclid(DVec3::splat(step))
        } else {
            camera % step
        };
        DVec3::splat(step / 2.0) - remainder
    } else {
        DVec3::ZERO
    };
    let view = (rotation * DMat4::from_translation(-origin)).as_mat4();
    let projection = match shadow.fov {
        Some(fov) => {
            let (near, far) = (shadow.near.unwrap_or(0.05), shadow.far.unwrap_or(256.0));
            let eye = Mat4::from_translation(Vec3::new(0.0, 0.0, -SHADOW_EYE));
            Mat4::perspective_rh_gl(fov.to_radians(), 1.0, near, far) * eye
        }
        None => shadow_ortho(shadow).0,
    };
    (view, projection)
}

/// The seconds a tick of a smoothing half-life (`wetnessHalflife`, `eyeBrightnessHalflife`,
/// `centerDepthHalflife`) lasts in Iris 1.11.7: measured, twice a game tick.
const SECONDS_A_TICK: f32 = 0.1;

/// `value` moved toward `target` with a half-life of `half_life` seconds over `dt` (5.6).
fn smooth(value: f32, target: f32, half_life: f32, dt: f32) -> f32 {
    target + (value - target) * 0.5f32.powf(dt / half_life)
}

impl FrameUniforms {
    /// `atlasSize` for a draw: the size of the texture bound to its `texture` (`bound` when a
    /// pass overrides the block atlas), else the block atlas's size.
    pub(super) fn atlas_size(&self, bound: Option<[u32; 2]>) -> Value {
        Value::i(&bound.unwrap_or(self.atlas).map(|side| side as i32))
    }

    /// Forgets the frames before (the previous camera, smoothed values, the clock and the
    /// centre depth), keeping the pack's atlas size and shadow settings.
    pub(super) fn reset_history(&mut self) {
        *self = Self {
            atlas: self.atlas,
            shadow: std::mem::take(&mut self.shadow),
            half_lives: self.half_lives,
            ..Self::default()
        };
    }

    /// This frame's values for a render size of `size` pixels.
    pub fn update(&mut self, frame: &Frame, inputs: &PackInputs, size: [u32; 2]) {
        let now = std::time::Instant::now();
        let measured = self.last.map_or(0.0, |l| (now - l).as_secs_f32());
        self.last = Some(now);
        self.custom_restart = match inputs.frame_timing {
            Some(timing) => (timing.counter <= 1).then_some(0),
            None => inputs.still_ticks,
        };
        // Smoothing over an endless step lands on its target.
        let dt = match (inputs.frame_timing, inputs.still_ticks) {
            (Some(timing), _) => timing.delta,
            (None, Some(_)) => f32::INFINITY,
            (None, None) => measured,
        };
        let aspect = size[0] as f32 / size[1].max(1) as f32;
        // Packs take gbufferProjection for a plain perspective (they invert only its perspective
        // terms): the view bob and the nausea spin belong to the model-view, as GL drew them.
        // Vanilla's view rotation to the last bit (Iris 1.11.7's gbufferModelView and its inverse
        // match it bit for bit in our probes): fragments on a texel boundary of the shadow map
        // then read the same texel as in Iris (#8464).
        let (rotation, rotation_inverse) =
            crate::camera::view_rotation_matrix(frame.yaw, frame.pitch);
        let (view, view_inverse) = if frame.bob == Mat4::IDENTITY && frame.spin == Mat4::IDENTITY {
            (rotation, rotation_inverse)
        } else {
            let view = frame.bob * frame.spin * rotation;
            (view, view.inverse())
        };
        let (projection, projection_inverse) =
            pack_projection(frame.fov_degrees, aspect, frame.depth_far);
        let first_frame = self.previous.is_none();
        let (previous_exact, previous_view, previous_projection) =
            self.previous.unwrap_or((frame.camera, view, projection));
        // Rebase both frames before converting to f32. A change of origin must not
        // show up in the motion vector used by the pack's temporal reprojection.
        let wrap = camera_wrap_offset(self.camera_origin, frame.camera, previous_exact);
        self.camera_origin = wrap;
        let camera = (frame.camera - wrap).as_vec3();
        let previous_camera = (previous_exact - wrap).as_vec3();
        self.previous = Some((frame.camera, view, projection));
        // The camera's whole blocks and the rest, exact however far from the origin.
        let whole = |p: glam::DVec3| p.floor();
        let int = |p: glam::DVec3| Value::i(&whole(p).as_ivec3().to_array());
        let fract = |p: glam::DVec3| Value::f(&(p - whole(p)).as_vec3().to_array());
        // The player's, not the camera's: in a third-person view the camera is behind (or in
        // front of, turned around) the eye the pack lights from.
        let [yaw, pitch] = frame.eye_rotation.map(f32::to_radians);
        let look = Vec3::new(
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        );

        let to_view = |v: Vec3| view.transform_vector3(v);
        let sun_angle = day_fraction(frame.sky.sun_angle);
        let day = sun_angle < 0.5;
        let tilt = self.shadow.sun_path_rotation;
        let sun = celestial(view, tilt, Some(frame.sky.sun_angle));
        let moon = celestial(view, tilt, Some(frame.sky.moon_angle));
        // Half-lives are given in ticks (7.2); smoothing runs per frame in seconds (OQ-26), at
        // a tenth of a second a tick: Iris 1.11.7 smooths that slowly (measured frame by frame
        // with a probe pack: wetness 60 s rising, 20 s falling; eyeBrightnessSmooth 1 s;
        // centerDepthSmooth 0.1 s).
        // The pack's `wetnessHalflife`/`drynessHalflife` when it sets them (OptiFine's defaults
        // otherwise), as for `eyeBrightnessHalflife` and `centerDepthHalflife` below.
        let [wet, dry, eye_half, depth_half] = self.half_lives;
        let half_life = if inputs.rain > self.wetness {
            wet.unwrap_or(600.0)
        } else {
            dry.unwrap_or(200.0)
        };
        self.wetness = smooth(self.wetness, inputs.rain, half_life * SECONDS_A_TICK, dt);
        let eye = inputs.eye_light.map(|l| (l * 16) as f32);
        if first_frame {
            self.wetness = inputs.rain;
            self.eye_smooth = eye;
        }
        for (smoothed, target) in self.eye_smooth.iter_mut().zip(eye) {
            *smoothed = smooth(
                *smoothed,
                target,
                eye_half.unwrap_or(10.0) * SECONDS_A_TICK,
                dt,
            );
        }
        // `centerDepthHalflife`'s default, 1 tick (OptiFine's shaders.txt); the first value
        // read back is taken as it is.
        if let Some(raw) = self.center_depth_raw {
            self.center_depth = Some(match self.center_depth {
                Some(v) => smooth(v, raw, depth_half.unwrap_or(1.0) * SECONDS_A_TICK, dt),
                None => raw,
            });
        }
        let center_depth = self.center_depth.unwrap_or(1.0);
        // Vanilla fades by the stronger of two linear fogs; a pack gets the environmental one
        // (`FogData::environmental_start`/`environmental_end`), as Iris 1.11.7 gives it in every
        // program kind: 0 to 1024 on a clear day, -160 to 768 in rain, -8 to 96 under water, 10
        // to 96 in the Nether (measured with a probe pack).
        let (fog_color, fog_start, fog_end) = match &frame.fog {
            Some(f) => (
                [f.color[0], f.color[1], f.color[2]],
                f.environmental_start,
                f.environmental_end,
            ),
            None => (frame.sky.fog_color, frame.distance * 0.9, frame.distance),
        };
        let light = shadow_light(frame, &self.shadow);
        let (shadow_projection, shadow_projection_inverse) = match self.shadow.fov {
            Some(_) => {
                let (_, projection) = shadow_camera(light, frame.camera, &self.shadow);
                (projection, projection.inverse())
            }
            None => shadow_ortho(&self.shadow),
        };
        let (shadow_view, shadow_view_inverse) = shadow_model_view(frame, &self.shadow);
        let day_time = inputs.day_time.rem_euclid(24000) as i32;
        let world_day = inputs.day_time.div_euclid(24000);
        let (seconds, frame_time, frame_counter) = match (inputs.frame_timing, inputs.still_ticks) {
            (Some(timing), _) => (timing.elapsed, timing.delta, timing.counter as i32),
            (None, Some(ticks)) => (
                (ticks as f32 / 20.0) % 3600.0,
                0.05,
                (ticks % 720_720) as i32,
            ),
            (None, None) => (
                (now - self.start).as_secs_f32() % 3600.0,
                measured,
                self.frame as i32,
            ),
        };

        let patches = water_patches(frame.entities);
        let value = |name: &str| -> Value {
            let v3 = |v: Vec3| Value::f(&v.to_array());
            let m4 = |m: Mat4| Value::f(&m.to_cols_array());
            match name {
                "cameraPosition" => v3(camera),
                "previousCameraPosition" => v3(previous_camera),
                "cameraPositionInt" => int(frame.camera),
                "cameraPositionFract" => fract(frame.camera),
                "previousCameraPositionInt" => int(previous_exact),
                "previousCameraPositionFract" => fract(previous_exact),
                // The camera is the eye in first person; both world-space positions share the
                // same whole-block origin. Compute the relative offset in doubles.
                "eyePosition" => v3((frame.eye - wrap).as_vec3()),
                "relativeEyePosition" => v3((frame.camera - frame.eye).as_vec3()),
                "playerLookVector" | "playerBodyVector" => v3(look),
                "firstPersonCamera" => Value::i(&[i32::from(frame.first_person)]),
                "isRightHanded" => Value::i(&[i32::from(inputs.right_handed)]),
                "is_on_ground" => Value::i(&[i32::from(inputs.on_ground)]),
                "bedrockLevel" => Value::i(&[inputs.min_y]),
                "heightLimit" => Value::i(&[inputs.height]),
                "logicalHeightLimit" => Value::i(&[inputs.logical_height]),
                "hasSkylight" => Value::i(&[i32::from(inputs.has_skylight)]),
                "hasCeiling" => Value::i(&[i32::from(inputs.has_ceiling)]),
                "eyeAltitude" => Value::f(&[frame.camera.y as f32]),
                "upPosition" => v3(celestial(view, tilt, None)),
                "sunPosition" => v3(sun),
                "endFlashPosition" => v3(to_view(inputs.end_flash_direction)),
                "centerDepthSmooth" => Value::f(&[center_depth]),
                "moonPosition" => v3(moon),
                "shadowLightPosition" => v3(if day { sun } else { moon }),
                "sunAngle" => Value::f(&[sun_angle]),
                "shadowAngle" => Value::f(&[shadow_angle(frame)]),
                "worldTime" => Value::i(&[day_time]),
                "worldDay" => Value::i(&[world_day as i32]),
                "moonPhase" => Value::i(&[world_day.rem_euclid(8) as i32]),
                "frameCounter" => Value::i(&[frame_counter]),
                "shadowModelView" => m4(shadow_view),
                "shadowModelViewInverse" => m4(shadow_view_inverse),
                "shadowProjection" => m4(shadow_projection),
                "shadowProjectionInverse" => m4(shadow_projection_inverse),
                "atlasSize" => Value::i(&[self.atlas[0] as i32, self.atlas[1] as i32]),
                "frameTime" => Value::f(&[frame_time]),
                "frameTimeCounter" => Value::f(&[seconds]),
                "viewWidth" => Value::f(&[size[0] as f32]),
                "viewHeight" => Value::f(&[size[1] as f32]),
                "aspectRatio" => Value::f(&[aspect]),
                // The upscaler a pack runs needs its own view of the frame (#16757): the size
                // it draws at (`screenSize`, `fsrScreenSize`) is the pack's render size, and
                // the scale it renders at is 1 — Horizon already divides the world by the
                // Upscaling ratio, so a pack's FSR pass needs to scale nothing itself. Like
                // every other name in `NAMES`, these are built-ins: a `uniform.*` of the same
                // name that a pack declares reads ours (`pack_post::index_in`).
                "screenSize" | "fsrScreenSize" => Value::f(&[size[0] as f32, size[1] as f32]),
                "fsrRenderScale" => Value::f(&[1.0]),
                "near" => Value::f(&[0.05]),
                // The chunk render distance, not the distant terrain's reach.
                "far" => Value::f(&[frame.detail_distance]),
                "rainStrength" => Value::f(&[inputs.rain]),
                "wetness" => Value::f(&[self.wetness]),
                "thunderStrength" => Value::f(&[inputs.thunder]),
                "fogColor" => Value::f(&fog_color),
                "skyColor" => Value::f(&frame.sky.sky_color),
                // Iris 1.11.7, measured: programs that draw no geometry read no fog mode (0) and
                // shape (-1); those that do read GL_LINEAR and a cylinder (1). The density is 0.
                "fogMode" => Value::i(&[0]),
                GBUFFERS_FOG_MODE => Value::i(&[9729]),
                "fogStart" => Value::f(&[fog_start]),
                "fogEnd" => Value::f(&[fog_end]),
                "fogDensity" => Value::f(&[0.0]),
                "fogShape" => Value::i(&[-1]),
                GBUFFERS_FOG_SHAPE => Value::i(&[1]),
                // Iris 1.11.7 gives gbuffers programs 0 (measured in 16 scenes).
                GBUFFERS_CENTER_DEPTH => Value::f(&[0.0]),
                // Outside a draw (gbuffers programs get these per draw), as Iris 1.11.7 gives
                // them to composite and final programs (measured).
                "alphaTestRef" => Value::f(&[0.1]),
                "blockEntityId" => Value::i(&[-1]),
                "entityColor" => Value::f(&[0.0; 4]),
                "isEyeInWater" => Value::i(&[inputs.eye_in]),
                "blindness" => Value::f(&[inputs.blindness]),
                "nightVision" => Value::f(&[frame.night_vision]),
                "darknessFactor" => Value::f(&[frame.darkness.0]),
                "darknessLightFactor" => Value::f(&[frame.darkness.1]),
                "screenBrightness" => Value::f(&[inputs.brightness]),
                "hideGUI" => Value::i(&[inputs.hide_gui as i32]),
                "eyeBrightness" => Value::i(&eye.map(|v| v as i32)),
                "biome" => Value::i(&[inputs.biome]),
                "biome_category" => Value::i(&[inputs.biome_category]),
                "biome_precipitation" => Value::i(&[inputs.biome_precipitation]),
                "temperature" => Value::f(&[inputs.temperature]),
                "rainfall" => Value::f(&[inputs.rainfall]),
                // Rounded down, as Iris 1.11.7 gives it (probe pack).
                "eyeBrightnessSmooth" => Value::i(&self.eye_smooth.map(|v| v.floor() as i32)),
                "gbufferModelView" => m4(view),
                "gbufferModelViewInverse" => m4(view_inverse),
                "gbufferProjection" => m4(projection),
                "gbufferProjectionInverse" => m4(projection_inverse),
                "gbufferPreviousModelView" => m4(previous_view),
                "gbufferPreviousProjection" => m4(previous_projection),
                "horizonWaterPatchCount" => Value::i(&[patches.len() as i32]),
                n if water_patch_index(n).is_some() => Value::f(
                    &(water_patch_index(n).and_then(|k| patches.get(k / 2).map(|p| p[k % 2])))
                        .unwrap_or([0.0; 4]),
                ),
                "horizonDynamicLightCount" => Value::i(&[frame.dynamic_lights.len() as i32]),
                n if dynamic_light_index(n).is_some() => Value::f(
                    &(dynamic_light_index(n).and_then(|k| frame.dynamic_lights.get(k)))
                        .copied()
                        .unwrap_or([0.0; 4]),
                ),
                "heldItemId" => Value::i(&[inputs.held_items[0]]),
                "heldItemId2" => Value::i(&[inputs.held_items[1]]),
                "heldBlockLightValue" => Value::i(&[inputs.held_light[0]]),
                "heldBlockLightValue2" => Value::i(&[inputs.held_light[1]]),
                "isElytraFlying" => Value::i(&[inputs.elytra_flying as i32]),
                "cloudHeight" => Value::f(&[inputs.cloud_height]),
                "bossBattle" => Value::i(&[inputs.boss_battle]),
                "lightningBoltPosition" => Value::f(&inputs.lightning_bolt_position),
                "cloudTime" => Value::f(&[inputs.cloud_time]),
                "ambientLight" => Value::f(&[inputs.ambient_light]),
                // Iris 1.11.7 gave both the same value in every scene measured.
                "playerMood" | "constantMood" => Value::f(&[inputs.mood]),
                // renderStage is NONE outside gbuffers draws.
                _ => status_value(name, inputs).unwrap_or(Value::i(&[0])),
            }
        };
        self.values.clear();
        self.values.extend(NAMES.iter().map(|n| value(n)));
        self.frame = (self.frame + 1) % 720_720;
    }

    /// `hz_fog_color` and `hz_fog` of the translator's block (the compatibility `gl_Fog`).
    /// Its density is `fogDensity`'s (0): Iris 1.11.7 gave `gl_Fog.density` 0, not 1, in every
    /// program kind our probe pack read it in (gbuffers_terrain and deferred, in a cave and in
    /// the Nether), where `fogDensity` read 0 too.
    pub fn fog(&self) -> [Vec4; 2] {
        let get = |name| match index(name).and_then(|i| self.values.get(i)) {
            Some(Value::F(f)) => *f,
            _ => [0.0; 16],
        };
        let (color, start, end) = (get("fogColor"), get("fogStart")[0], get("fogEnd")[0]);
        [
            Vec4::new(color[0], color[1], color[2], 1.0),
            Vec4::new(
                get("fogDensity")[0],
                start,
                end,
                1.0 / (end - start).max(1e-3),
            ),
        ]
    }
}

impl FrameUniforms {
    /// Evaluates the pack's custom uniforms with this frame's values and puts them after
    /// `NAMES`' values, in `custom.uniforms()` order.
    pub fn eval_custom(&mut self, custom: &mut horizon_shaders::Custom) {
        if let Some(tick) = self.custom_restart {
            custom.restart_at(tick);
        }
        self.values.truncate(NAMES.len());
        let values = &self.values;
        let builtin = |name: &str| {
            let v = values.get(index(name)?)?;
            let n = components(name);
            Some(match *v {
                Value::F(f) => horizon_shaders::Val::vector(&f.map(f64::from)[..n]),
                Value::I(i) => horizon_shaders::Val::vector(&i.map(f64::from)[..n.min(3)]),
            })
        };
        let dt = match index("frameTime").and_then(|i| values.get(i)) {
            Some(Value::F(f)) => f64::from(f[0]),
            _ => 0.0,
        };
        let out = custom.eval(dt, &builtin);
        self.values
            .extend(out.iter().map(|v| Value::f(&v.v.map(|x| x as f32)[..v.n])));
    }
}

/// Iris's player status and dimension uniforms, from `inputs`: the vitals are fractions of
/// their maximum, and -1 (with the maximums of health and air) in creative and spectator.
fn status_value(name: &str, inputs: &PackInputs) -> Option<Value> {
    let status = inputs.status;
    let vital = |v: f32| {
        Value::f(&[if status.survival {
            v.clamp(0.0, 1.0)
        } else {
            -1.0
        }])
    };
    let flag = |b: bool| Value::i(&[i32::from(b)]);
    Some(match name {
        "currentPlayerHealth" => vital(status.health / status.max_health.max(1.0)),
        "maxPlayerHealth" => Value::f(&[if status.survival {
            status.max_health
        } else {
            -1.0
        }]),
        "currentPlayerHunger" => vital(status.food / MAX_HUNGER),
        "maxPlayerHunger" => Value::f(&[MAX_HUNGER]),
        "currentPlayerAir" => vital(status.air / MAX_AIR),
        "maxPlayerAir" => Value::f(&[if status.survival { MAX_AIR } else { -1.0 }]),
        "currentPlayerArmor" => vital(status.armor / MAX_ARMOR),
        "maxPlayerArmor" => Value::f(&[MAX_ARMOR]),
        "isSpectator" => flag(status.spectator),
        "isRiding" => flag(status.riding),
        "feetInWater" => flag(status.feet_in_water),
        "inSwimmingAnimation" => flag(status.swimming),
        "is_burning" => flag(status.burning),
        "is_hurt" => flag(status.hurt),
        // Spectators count as invisible.
        "is_invisible" => flag(status.invisible || status.spectator),
        "is_sneaking" => flag(status.sneaking),
        "is_sprinting" => flag(status.sprinting),
        "endFlashIntensity" => Value::f(&[inputs.end_flash]),
        _ => return None,
    })
}

/// How many components the uniform `name` has (16 for a matrix).
fn components(name: &str) -> usize {
    match name {
        "cameraPosition"
        | "previousCameraPosition"
        | "cameraPositionInt"
        | "cameraPositionFract"
        | "previousCameraPositionInt"
        | "previousCameraPositionFract"
        | "eyePosition"
        | "relativeEyePosition"
        | "playerLookVector"
        | "playerBodyVector"
        | "upPosition"
        | "sunPosition"
        | "moonPosition"
        | "shadowLightPosition"
        | "fogColor"
        | "skyColor"
        | "endFlashPosition" => 3,
        "eyeBrightness" | "eyeBrightnessSmooth" | "atlasSize" | "screenSize" | "fsrScreenSize" => 2,
        "entityColor" | "lightningBoltPosition" => 4,
        // Horizon's own vec4s, a dynamic light and half a boat's water patch box; their counts
        // are ints.
        n if n.starts_with("horizonDynamicLight") && n != "horizonDynamicLightCount" => 4,
        n if n.starts_with("horizonWaterPatch") && n != "horizonWaterPatchCount" => 4,
        n if n.starts_with("gbuffer") || n.starts_with("shadow") && n != "shadowAngle" => 16,
        _ => 1,
    }
}

/// What `name` gives custom uniforms before the first frame: zeros, at its size, so their
/// shapes check out as on a frame (#9086).
pub fn zero(name: &str) -> Option<horizon_shaders::Val> {
    index(name)?;
    Some(horizon_shaders::Val::vector(&[0.0; 16][..components(name)]))
}

/// The position of `name` in [`NAMES`].
pub fn index(name: &str) -> Option<usize> {
    NAMES.iter().position(|n| *n == name)
}

/// The position in [`NAMES`] of the value a program reads as `name`; `geometry`: the program
/// draws the game's geometry (gbuffers, shadow), which reads its own fog mode and shape and no
/// centre depth.
pub fn index_in(name: &str, geometry: bool) -> Option<usize> {
    match name {
        "fogMode" if geometry => index(GBUFFERS_FOG_MODE),
        "fogShape" if geometry => index(GBUFFERS_FOG_SHAPE),
        "centerDepthSmooth" if geometry => index(GBUFFERS_CENTER_DEPTH),
        _ => index(name),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) mod initial_history_tests;

/// `horizonWaterPatch<k>`'s `k`: patch `k / 2`, its corner and y range (even) or edges (odd).
fn water_patch_index(name: &str) -> Option<usize> {
    let k: usize = name.strip_prefix("horizonWaterPatch")?.parse().ok()?;
    (k < 2 * horizon_shaders::WATER_PATCHES).then_some(k)
}

/// The boats' water patches among the frame's entity quads (`WATER_MASK_OVERLAY`), the first
/// `WATER_PATCHES`, each as a camera-relative box: a corner's x and z and the patch's lowest and
/// highest y, then its two horizontal edges from that corner. A boat rocks a little: its patch's
/// corners are told apart in x and z within 2 cm.
pub(super) fn water_patches(entities: &[super::Vertex]) -> Vec<[[f32; 4]; 2]> {
    let mut out = Vec::new();
    let mut points: Vec<[f32; 3]> = Vec::new();
    let flush = |points: &mut Vec<[f32; 3]>, out: &mut Vec<[[f32; 4]; 2]>| {
        if let Some(b) = patch_box(points)
            && out.len() < horizon_shaders::WATER_PATCHES
        {
            out.push(b);
        }
        points.clear();
    };
    for quad in entities.as_chunks::<4>().0 {
        if quad[0].layer & 0xffff == super::WATER_MASK_OVERLAY {
            points.extend(quad.iter().map(|v| v.pos));
        } else if !points.is_empty() {
            flush(&mut points, &mut out);
        }
    }
    flush(&mut points, &mut out);
    out
}

/// A water patch's box (`water_patches`) from its corners.
fn patch_box(points: &[[f32; 3]]) -> Option<[[f32; 4]; 2]> {
    let first = points.first()?;
    let (low, high) = points
        .iter()
        .fold((f32::MAX, f32::MIN), |(l, h), p| (l.min(p[1]), h.max(p[1])));
    let mut corners: Vec<[f32; 2]> = Vec::new();
    for p in points {
        let c = [p[0], p[2]];
        if !corners
            .iter()
            .any(|q| (q[0] - c[0]).abs() < 0.02 && (q[1] - c[1]).abs() < 0.02)
        {
            corners.push(c);
        }
    }
    let origin = [first[0], first[2]];
    let mut others: Vec<[f32; 2]> = corners.into_iter().filter(|c| *c != origin).collect();
    if others.len() < 2 {
        return None;
    }
    let distance = |c: &[f32; 2]| (c[0] - origin[0]).powi(2) + (c[1] - origin[1]).powi(2);
    others.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
    // The two nearest corners are the edges' ends; the farthest is across.
    let edge = |c: [f32; 2]| [c[0] - origin[0], c[1] - origin[1]];
    let (a, b) = (edge(others[0]), edge(others[1]));
    Some([[origin[0], origin[1], low, high], [a[0], a[1], b[0], b[1]]])
}

/// `horizonDynamicLight<k>`'s `k`, for the lights `Frame::dynamic_lights` holds.
fn dynamic_light_index(name: &str) -> Option<usize> {
    let k: usize = name.strip_prefix("horizonDynamicLight")?.parse().ok()?;
    (k < crate::dynamic_light::MAX).then_some(k)
}

#[cfg(test)]
#[path = "pack_uniforms/ftransform_test.rs"]
mod ftransform_test;
