// Use the game's arena decoder. Project the positions and shade with the
// decoded color, light and UVs, without edge expansion or texture sampling.
struct Eye { view_origin: vec4<f32> }
var<private> globals: Eye;
@group(0) @binding(0) var<storage, read> arena_page: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read> origins: array<vec4<f32>>;

struct Sample {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
}

fn project(c: ArenaCorner, origin: vec4<f32>) -> Sample {
    let p = bitcast<vec3<f32>>(c.p);
    let xy = vec2(p.x - p.z, p.y - 0.35 * (p.x + p.z)) * origin.z;
    let shade = unpack4x8unorm(c.r.z);
    let light = unpack4x8unorm(c.r.y);
    let uv = unpack2x16unorm(c.r.x);
    let color = vec4(shade.rgb * (0.3 + 0.7 * light.zzw), light.x + dot(uv, vec2(0.25)));
    return Sample(vec4(origin.xy + xy, 0.5, 1.0), color);
}

@vertex fn from_page(@builtin(vertex_index) v: u32, @location(5) origin: vec4<f32>) -> Sample {
    return project(section_corner(v).c, origin);
}

// first_instance selects the first retained record. The four indices now
// start at 4 * section so that vertex_index still supplies the origin.
@vertex fn attributes(@builtin(vertex_index) v: u32,
        @location(0) lo: vec3<u32>, @location(1) hi: vec3<u32>) -> Sample {
    return project(packed_corner(lo, hi, v & 3u), origins[v >> 2u]);
}

@fragment fn color(v: Sample) -> @location(0) vec4<f32> {
    return v.color;
}
