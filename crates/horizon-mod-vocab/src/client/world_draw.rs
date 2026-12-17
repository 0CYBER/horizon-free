//! Untextured, unlit geometry submitted for one world view.

/// Whether world geometry is hidden by nearer world surfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum WorldDepth {
    /// Test against the world's depth, without writing depth.
    Tested,
    /// Draw over world surfaces, without testing or writing depth.
    ThroughWalls,
}

/// A world-space line, colored with 0xAARRGGBB and measured in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct WorldLine {
    /// Starting position in blocks, before camera subtraction.
    pub from: [f64; 3],
    /// Ending position in blocks, before camera subtraction.
    pub to: [f64; 3],
    /// Packed ARGB color, including alpha.
    pub color: u32,
    /// Finite, positive width in pixels.
    pub width: f32,
    /// Occlusion behavior.
    pub depth: WorldDepth,
}
impl WorldLine {
    /// Describe a line; the draw context validates it when submitting the batch.
    pub fn new(from: [f64; 3], to: [f64; 3], color: u32, width: f32, depth: WorldDepth) -> Self {
        Self {
            from,
            to,
            color,
            width,
            depth,
        }
    }
}

/// A two-sided, unlit quad. Corners run top left, bottom left, bottom right,
/// top right as seen from the front; alpha blends without writing depth.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct WorldQuad {
    /// Four world-space corners in blocks, before camera subtraction.
    pub corners: [[f64; 3]; 4],
    /// Packed 0xAARRGGBB color, including alpha.
    pub color: u32,
    /// Occlusion behavior.
    pub depth: WorldDepth,
}
impl WorldQuad {
    /// Describe a quad; the draw context validates it when submitting the batch.
    pub fn new(corners: [[f64; 3]; 4], color: u32, depth: WorldDepth) -> Self {
        Self {
            corners,
            color,
            depth,
        }
    }
}

/// A beacon's beam (`BeaconRenderer.submitBeaconBeam`): its rotating core and translucent glow,
/// scrolling as a beacon's do, `height` blocks up from `base`, the centre of its foot.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct WorldBeam {
    /// The centre of the beam's foot in blocks, before camera subtraction.
    pub base: [f64; 3],
    /// Blocks up from `base`, at most 2048 as a beacon's last section.
    pub height: u32,
    /// Packed 0xAARRGGBB color: the alpha scales the beacon's own, an opaque core and a faint glow.
    pub color: u32,
    /// Occlusion behavior.
    pub depth: WorldDepth,
}
impl WorldBeam {
    /// Describe a beam; the draw context validates it when submitting it.
    pub fn new(base: [f64; 3], height: u32, color: u32, depth: WorldDepth) -> Self {
        Self {
            base,
            height,
            color,
            depth,
        }
    }
}

/// One line of text in the game's font, facing the camera and centred on `at`, as a name tag.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct WorldText {
    /// The text's centre in blocks, before camera subtraction.
    pub at: [f64; 3],
    /// The line drawn, unstyled.
    pub text: String,
    /// Packed 0xAARRGGBB color, including alpha.
    pub color: u32,
    /// A name tag's size times this, above zero.
    pub scale: f32,
    /// Grows with the distance from the camera, keeping the size on screen it has 8 blocks away.
    pub scale_with_distance: bool,
    /// A name tag's translucent black behind the text.
    pub background: bool,
    /// Occlusion behavior.
    pub depth: WorldDepth,
}
impl WorldText {
    /// Text of a name tag's size, without a background; the draw context validates it when
    /// submitting it.
    pub fn new(at: [f64; 3], text: impl Into<String>, color: u32, depth: WorldDepth) -> Self {
        Self {
            at,
            text: text.into(),
            color,
            scale: 1.0,
            scale_with_distance: false,
            background: false,
            depth,
        }
    }
    /// A name tag's size times `scale`.
    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }
    /// Keep its size on screen as it moves away ([`Self::scale_with_distance`]).
    pub fn scale_with_distance(mut self) -> Self {
        self.scale_with_distance = true;
        self
    }
    /// On a name tag's background ([`Self::background`]).
    pub fn background(mut self) -> Self {
        self.background = true;
        self
    }
    /// Extract the per-draw placement fields for drawing a [`PreparedWorldTextRef`].
    pub fn placement(&self) -> WorldTextPlacement {
        WorldTextPlacement {
            at: self.at,
            scale: self.scale,
            scale_with_distance: self.scale_with_distance,
            depth: self.depth,
        }
    }
}

/// Where and how to draw a [`PreparedWorldTextRef`] in a world view.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct WorldTextPlacement {
    /// The text's centre in blocks, before camera subtraction.
    pub at: [f64; 3],
    /// A name tag's size times this, above zero.
    pub scale: f32,
    /// Grows with the distance from the camera, keeping the size on screen it has 8 blocks away.
    pub scale_with_distance: bool,
    /// Occlusion behavior.
    pub depth: WorldDepth,
}
impl WorldTextPlacement {
    /// Placement at name tag size (`scale = 1.0`, fixed world size).
    pub fn new(at: [f64; 3], depth: WorldDepth) -> Self {
        Self {
            at,
            scale: 1.0,
            scale_with_distance: false,
            depth,
        }
    }
    /// A name tag's size times `scale`.
    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }
    /// Keep its size on screen as it moves away ([`Self::scale_with_distance`]).
    pub fn scale_with_distance(mut self) -> Self {
        self.scale_with_distance = true;
        self
    }
}

/// Laid-out dimensions and quad count of a [`PreparedWorldTextRef`] in font pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PreparedWorldTextBounds {
    /// Total advance width of the line in font pixels.
    pub width: f32,
    /// Line height in font pixels.
    pub height: f32,
    /// Minimum `[x, y]` corner of the laid-out quads in font pixels, relative to the line's anchor.
    pub min: [f32; 2],
    /// Maximum `[x, y]` corner of the laid-out quads in font pixels, relative to the line's anchor.
    pub max: [f32; 2],
    /// Number of world quads emitted per draw (glyph quads plus the background quad when enabled).
    pub quads: u32,
}
impl PreparedWorldTextBounds {
    /// Describe laid-out dimensions and quad count.
    pub fn new(width: f32, height: f32, min: [f32; 2], max: [f32; 2], quads: u32) -> Self {
        Self {
            width,
            height,
            min,
            max,
            quads,
        }
    }
}

/// Why a prepared world text operation was refused. Errors leave storage and view unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PreparedWorldTextError {
    /// The handle belongs to another mod, was destroyed, its owner was disabled,
    /// or resources, fonts, or language reloaded since it was prepared.
    /// Re-enabling or slot reuse cannot revive it.
    Stale,
    /// The calling mod's prepared world text capacity would be exceeded.
    CapacityExceeded,
    /// Submitting the prepared text to the view was refused.
    Draw(DrawError),
}
impl From<DrawError> for PreparedWorldTextError {
    fn from(error: DrawError) -> Self {
        Self::Draw(error)
    }
}

/// A retained, laid-out line of world text owned by the calling mod.
///
/// Created with [`crate::ClientHost::prepare_world_text`] and drawn repeatedly through
/// [`crate::WorldDrawContext::prepared_text`] without re-running font layout, bidi shaping,
/// or glyph lookup on each frame. Valid until [`destroy`](Self::destroy), owner mod disable,
/// world close, or a resource, font, or language change invalidates the cached atlas state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
// exhaustive: only the engine creates handles
pub struct PreparedWorldTextRef(pub(crate) u64, pub(crate) u32);

impl PreparedWorldTextRef {
    pub(crate) fn from_parts(generation: u64, slot: u32) -> Result<Self, &'static str> {
        if generation == 0 {
            return Err("unpublished prepared world text generation");
        }
        Ok(Self(generation, slot))
    }
    /// Query the laid-out font-pixel bounds and quad count of this prepared line.
    pub fn bounds(
        self,
        host: &dyn crate::ClientHost,
    ) -> Result<PreparedWorldTextBounds, PreparedWorldTextError> {
        host.prepared_world_text_bounds(self)
    }
    /// Retire this handle and release its cached glyph quads immediately.
    /// Already submitted quads remain in the current view. Later operations, including another
    /// destroy, return [`PreparedWorldTextError::Stale`]; a new line cannot revive this handle.
    pub fn destroy(self, host: &dyn crate::ClientHost) -> Result<(), PreparedWorldTextError> {
        host.destroy_prepared_world_text(self)
    }
}

impl crate::__private::game::Fields for PreparedWorldTextRef {
    type Fields<'a> = crate::__private::game::ModelRefFields;
    fn fields(&self) -> Self::Fields<'_> {
        crate::__private::game::ModelRefFields {
            generation: self.0,
            slot: self.1,
        }
    }
}

/// Why a whole geometry batch was refused; nothing from that batch was appended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum DrawError {
    /// A coordinate or width is not finite, or a camera-relative coordinate overflows f32.
    NonFinite,
    /// A finite line width or text scale is zero or negative.
    InvalidWidth,
    /// The batch would exceed this view's setup-time capacity.
    CapacityExceeded,
}

/// Where in the world's frame a stage's geometry is drawn: NeoForge 26.3's
/// `RenderLevelStageEvent` stages Horizon draws, in the order the frame reaches them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum RenderLevelStage {
    /// After the sky, sun, moon and stars, before any terrain (`AfterSky`): behind
    /// everything else the world draws, for backdrops and atmosphere.
    AfterSky,
    /// After solid and cutout terrain, before entities and block entities
    /// (`AfterOpaqueBlocks`).
    AfterOpaqueBlocks,
    /// After translucent terrain such as water and stained glass, before translucent
    /// particles (`AfterTranslucentBlocks`).
    AfterTranslucentBlocks,
    /// After rain and snow, before the world border (`AfterWeather`).
    AfterWeather,
    /// After the rest of the world, before the first-person hand (`AfterLevel`): where
    /// `submit_custom_geometry` and the debug renderers draw.
    AfterLevel,
}
impl RenderLevelStage {
    /// Every stage, in the order the frame reaches them.
    pub const ALL: [Self; 5] = [
        Self::AfterSky,
        Self::AfterOpaqueBlocks,
        Self::AfterTranslucentBlocks,
        Self::AfterWeather,
        Self::AfterLevel,
    ];
}

/// Immutable, minimal extracted state for custom world geometry submission.
/// This initial view does not expose NeoForge's full level state or visible sections.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct WorldRenderView {
    /// Camera origin in world-space blocks. Subtraction precedes f32 conversion.
    pub camera: [f64; 3],
    /// The frame's interpolation fraction.
    pub partial_tick: f32,
    /// Level game time in ticks.
    pub game_time: i64,
}
impl WorldRenderView {
    /// Describe the extracted view.
    pub fn new(camera: [f64; 3], partial_tick: f32, game_time: i64) -> Self {
        Self {
            camera,
            partial_tick,
            game_time,
        }
    }
}

/// The built-in entity hitbox renderer (the F3+B entry).
pub const ENTITY_HITBOX_RENDERER: &str = "minecraft:entity_hitboxes";

/// The built-in draw decision for one call to [`crate::Hooks::debug_renderer_view`].
/// Cancellation is one-way and does not affect the entry's enabled status.
// no wire: a native listener changes the draw decision in this view by reference.
#[non_exhaustive]
pub struct DebugRendererControl {
    built_in: bool,
    cancelled: std::cell::Cell<bool>,
}

impl DebugRendererControl {
    // hidden: only the game can start a view's draw decision.
    #[doc(hidden)]
    pub fn new(built_in: bool) -> Self {
        Self {
            built_in,
            cancelled: std::cell::Cell::new(false),
        }
    }

    /// Suppress the built-in geometry for this view. Has no effect on mod-owned renderers.
    pub fn cancel_builtin(&self) {
        if self.built_in {
            self.cancelled.set(true);
        }
    }

    /// Whether a listener already suppressed the built-in geometry for this view.
    pub fn builtin_cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

/// The geometry of a client entity as sampled by the hitbox renderer for this view.
/// World coordinates use blocks, before subtracting the camera. Use `entity` for live
/// reads such as blocking, equipment and vehicle; those reads are not interpolated.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
// no wire: the native renderer lends a view-local slice of these records.
pub struct DebugEntityHitbox {
    /// The client entity handle, if it is tracked. A transient client effect can lack one.
    pub entity: Option<crate::EntityRef>,
    /// The entity's type, if registered. A dragon part has no independent entity type.
    pub kind: Option<crate::EntityTypeKey>,
    /// The dragon for a dragon part, otherwise `None`.
    pub part_of: Option<crate::EntityRef>,
    /// Interpolated position used to draw the hitbox.
    pub position: [f64; 3],
    /// Lower and upper corners of the box drawn in this view.
    pub bounds: [[f64; 3]; 2],
    /// Eye height above `position`.
    pub eye_height: f64,
    /// Eye position, or `None` for a dragon part (which only draws a box).
    pub eye: Option<[f64; 3]>,
    /// Unit look vector, or `None` for a dragon part.
    pub look: Option<[f64; 3]>,
    /// Whether the vanilla draw gives this hitbox a living entity's eye slab.
    pub living: bool,
    /// Its vehicle and world-space seat position when riding: the rendered feet plus the
    /// last known rider attachment offset, or the rendered feet before placement is known.
    pub seat: Option<(crate::EntityRef, [f64; 3])>,
    /// Whether this hitbox belongs to a projectile.
    pub projectile: bool,
    /// The projectile's owner, if known and present in this client level.
    pub projectile_owner: Option<crate::EntityRef>,
    /// The type of the projectile's owner, if known in this client level.
    pub projectile_owner_kind: Option<crate::EntityTypeKey>,
}

impl DebugEntityHitbox {
    // hidden: the game projects rendered entity geometry into this record.
    #[doc(hidden)]
    pub fn from_box(position: [f64; 3], bounds: [[f64; 3]; 2]) -> Self {
        Self {
            entity: None,
            kind: None,
            part_of: None,
            position,
            bounds,
            eye_height: 0.0,
            eye: None,
            look: None,
            living: false,
            seat: None,
            projectile: false,
            projectile_owner: None,
            projectile_owner_kind: None,
        }
    }
}

/// Queued primitive counts and fixed capacities, shared across both depth modes.
///
/// `instances_capacity` is the per-view budget of 16,384 model copies. It is reserved
/// when the view's storage is created and is never grown during submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct WorldDrawUsage {
    /// Lines queued for this view after near-plane clipping.
    pub lines: u32,
    /// Maximum lines per view.
    pub line_capacity: u32,
    /// Quads queued for this view.
    pub quads: u32,
    /// Maximum quads per view.
    pub quad_capacity: u32,
    /// Model copies accepted for this view. Culled copies are not included.
    /// A call may pass at most [`instances_capacity`](Self::instances_capacity)
    /// copies; that bound is applied before culling.
    pub instances_used: u32,
    /// Maximum model copies per view, and the most copies one call may pass.
    pub instances_capacity: u32,
}
impl WorldDrawUsage {
    /// Describe the current usage and setup-time limits.
    pub fn new(
        lines: u32,
        line_capacity: u32,
        quads: u32,
        quad_capacity: u32,
        instances_used: u32,
        instances_capacity: u32,
    ) -> Self {
        Self {
            lines,
            line_capacity,
            quads,
            quad_capacity,
            instances_used,
            instances_capacity,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    struct Listener;
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn submit_custom_geometry(
            &self,
            _: &dyn ClientHost,
            event: &mut SubmitCustomGeometryEvent<'_>,
        ) {
            assert_eq!(event.view.game_time, 42);
            CALLS.fetch_add(1, Ordering::Relaxed);
        }
    }
    struct Empty;
    #[mod_api::__subscriptions]
    impl Hooks for Empty {}
    impl Host for Empty {}
    mod_api::impl_host_areas!(Empty);
    impl ClientHost for Empty {}
    mod_api::impl_client_host_areas!(Empty);
    impl WorldDrawContext for Empty {}
    #[test]
    fn world_geometry_dispatch_skips_unsubscribed_and_disabled_mods() {
        install(
            vec![
                ModEntry::new("geometry", Box::new(Listener)),
                ModEntry::new("empty", Box::new(Empty)),
            ]
            .into(),
        );
        let view = WorldRenderView::new([0.0; 3], 0.5, 42);
        dispatch_submit_custom_geometry(&Empty, &view, &mut Empty);
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
        assert!(set_mod_enabled("geometry", false));
        dispatch_submit_custom_geometry(&Empty, &view, &mut Empty);
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    }
}
