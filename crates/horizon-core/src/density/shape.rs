//! A read-only view of a compiled sampler, for `horizon-gpu-terrain` to rebuild the same arithmetic in
//! shaders. Sampling never uses it.
use super::*;

/// What one compiled sampler computes, with the constants it computes it with.
#[doc(hidden)]
#[derive(Debug)]
pub enum SamplerShape<'a> {
    Constant(f32),
    Gradient {
        axis: Axis,
        tiling: TilingMode,
        from: i32,
        to: i32,
        value: f32,
        factor: f32,
    },
    Noise {
        noise: &'a Arc<dyn Noise>,
        xz_scale: f64,
        y_scale: f64,
    },
    ShiftedNoise {
        noise: &'a Arc<dyn Noise>,
        xz_scale: f64,
        y_scale: f64,
        shift_x: &'a Arc<dyn DensitySampler>,
        shift_y: Option<&'a Arc<dyn DensitySampler>>,
        shift_z: &'a Arc<dyn DensitySampler>,
    },
    /// Noise at `(z / 4, x / 4, 0)`, with 4 as the layers' extra amplitude in bulk and as a
    /// final factor for one value.
    ShiftB {
        noise: &'a Arc<dyn Noise>,
    },
    Unary {
        operation: UnaryOp,
        input: &'a Arc<dyn DensitySampler>,
    },
    Binary {
        operation: BinaryOp,
        left: &'a Arc<dyn DensitySampler>,
        right: &'a Arc<dyn DensitySampler>,
    },
    Choice {
        input: &'a Arc<dyn DensitySampler>,
        min: f32,
        max: f32,
        inside: &'a Arc<dyn DensitySampler>,
        outside: &'a Arc<dyn DensitySampler>,
    },
    IntervalSelect {
        input: &'a Arc<dyn DensitySampler>,
        thresholds: &'a [f32],
        branches: &'a [Arc<dyn DensitySampler>],
    },
    Lerp {
        alpha: &'a Arc<dyn DensitySampler>,
        first: &'a DensityValue,
        second: &'a DensityValue,
    },
    Slice {
        axes: [Option<i32>; 3],
        input: &'a Arc<dyn DensitySampler>,
    },
    Cache(&'a Arc<dyn DensitySampler>),
    Interpolated {
        input: &'a Arc<dyn DensitySampler>,
        cell_size: [i32; 3],
    },
    /// An upscale that isn't linear on every axis.
    Upscale {
        input: &'a Arc<dyn DensitySampler>,
        axes: [super::graph::UpscaleAxis; 3],
    },
    WorldField(WorldField),
    /// The outer End's islands, a function of X and Z alone.
    EndIslands(&'a crate::noise::SimplexNoise),
    DistanceToPoint {
        point: [i32; 3],
        metric: super::DistanceMetric,
    },
    BlendDensity(&'a Arc<dyn DensitySampler>),
    Spline {
        root: SplineChild,
        nodes: Vec<SplineNode>,
        coordinates: &'a [Arc<dyn DensitySampler>],
    },
    Surface {
        density: &'a Arc<dyn DensitySampler>,
        upper: &'a Arc<dyn DensitySampler>,
        lower: i32,
        height: i32,
    },
}
#[derive(Clone, Copy, Debug)]
#[doc(hidden)]
pub enum SplineChild {
    Constant(f32),
    Node(usize),
}
#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct SplineNode {
    pub coordinate: usize,
    /// Location, value, derivative.
    pub points: Vec<(f32, SplineChild, f32)>,
}
