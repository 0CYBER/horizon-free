// Buffers, Perlin noise, noise stacks and splines, and what the generated density functions (`src/density.rs`) are
// made of.
#extension GL_EXT_scalar_block_layout : require
#include "exact.glsl"
#include "names.glsl"
layout(scalar, binding = 1) readonly buffer Permutations { uint permutation[]; };  // p[i] | p[i + 1] << 8
#define PERMUTATION(i) permutation[i]
#include "perlin.glsl"

struct Row {  // one Perlin layer of one noise node
    double scale_xz, scale_y;
    double offset_x, offset_y, offset_z;
    double fudge;  // SmearedPerlinNoise's Y scale, or 0
    float amplitude;
    uint table;
};
struct SplineNode { uint coordinate, start, count, pad; };
struct SplinePoint { float at, value, slope; uint child; };  // child: node + 1, or 0 for `value`

layout(scalar, binding = 0) readonly buffer Rows { Row rows[]; };
layout(scalar, binding = 2) readonly buffer Origins { ivec4 origins[]; };          // one per volume
layout(scalar, binding = 3) buffer Axes { Entry axes[]; };
layout(scalar, binding = 4) buffer Columns { float columns[]; };
layout(scalar, binding = 5) buffer Lattice { float lattice[]; };
layout(scalar, binding = 6) buffer Heads { uint heads[]; };                        // each chunk's first ellipsoid + 1, or 0
layout(scalar, binding = 7) readonly buffer SplineNodes { SplineNode spline_nodes[]; };
layout(scalar, binding = 8) readonly buffer SplinePoints { SplinePoint spline_points[]; };

layout(push_constant) uniform Push {
    uvec3 size;     // lattice points of a volume
    uint volumes;
    ivec3 cell;     // blocks between lattice points
    uint table_rows;  // rows [0, table_rows) have axis entries
    uint first;     // first item of this dispatch
    uint chunks_z;  // chunks along Z of the one volume, or 0: a volume per chunk
};

// A noise at any point, straight from f64 coordinates.
float stack_at(const uint first_row, const uint count, const dvec3 p) {
    float value = 0.0;
    for (uint i = first_row; i < first_row + count; i++) {
        Row row = rows[i];
        value += row.amplitude * perlin(row.table * 256u, coordinate(p.x * row.scale_xz, row.offset_x, 0.0lf),
            coordinate(p.y * row.scale_y, row.offset_y, row.fudge), coordinate(p.z * row.scale_xz, row.offset_z, 0.0lf));
    }
    return value;
}
// The same noise on the lattice, from the axis pass's entries.
uvec3 axis_base;
float stack(const uint first_row, const uint count) {
    float value = 0.0;
    for (uint i = first_row; i < first_row + count; i++)
        value += rows[i].amplitude * perlin(rows[i].table * 256u, axes[axis_base.x + i], axes[axis_base.y + i], axes[axis_base.z + i]);
    return value;
}

// CubicSpline::sample. `SPLINE(name, below)` makes one nesting level.
#define SPLINE(name, below) \
float name(const uint id, const vec4 c) { \
    SplineNode node = spline_nodes[id]; \
    float v = c[node.coordinate]; \
    uint low = node.start, last = node.start + node.count - 1u; \
    SplinePoint a = spline_points[low]; \
    if (!less_equal(v, a.at)) { \
        low = last; \
        a = spline_points[last]; \
        if (!less_equal(a.at, v)) { \
            low = node.start + 1u; \
            while (low < last && !less(v, spline_points[low].at)) low++; \
            a = spline_points[low - 1u]; \
            SplinePoint b = spline_points[low]; \
            float width = b.at - a.at; \
            float t = divide(v - a.at, width); \
            float left = a.child == 0u ? a.value : below(a.child - 1u, c); \
            float right = b.child == 0u ? b.value : below(b.child - 1u, c); \
            float delta = right - left; \
            float left_correction = a.slope * width - delta; \
            float right_correction = negate(b.slope) * width + delta; \
            float linear = left + t * delta; \
            float correction = left_correction + t * (right_correction - left_correction); \
            return linear + (t * (1.0 - t)) * correction; \
        } \
    } \
    float value = a.child == 0u ? a.value : below(a.child - 1u, c); \
    return equal(a.slope, 0.0) ? value : value + a.slope * (v - a.at); \
}
float spline_none(const uint id, const vec4 c) { return 0.0; }
SPLINE(spline0, spline_none)
SPLINE(spline1, spline0)
SPLINE(spline2, spline1)
SPLINE(spline3, spline2)

// `DistanceToPointSampler`, Euclid's.
float distance_to(const ivec3 p, const int x, const int y, const int z) {
    float dx = float(x - p.x), dy = float(y - p.y), dz = float(z - p.z);
    return float(sqrt(double(dx * dx + dy * dy + dz * dz)));
}
// `EndIslandSampler`: the tallest of the 25x25 islands around a column. Java's divisions truncate toward zero.
float end_islands(const ivec3 p, const uint table) {
    ivec2 at = ivec2(p.x / 8, p.z / 8), center = ivec2(at.x / 2, at.y / 2), local = at - center * 2;
    float height_ = -100.0;
    for (int ox = -12; ox <= 12; ox++) {
        for (int oz = -12; oz <= 12; oz++) {
            ivec2 island = center + ivec2(ox, oz);
            if (int64_t(island.x) * int64_t(island.x) + int64_t(island.y) * int64_t(island.y) <= 4096L) continue;
            if (less_equal(uintBitsToFloat(0xbf666666u), simplex_at(table * 256u, double(island.x), double(island.y)))) continue;
            float size_ = float(abs(island.x)) * 3439.0 + float(abs(island.y)) * 147.0;
            float scale = float(int(int64_t(size_) % 13L)) + 9.0;
            float dx = float(local.x - ox * 2), dz = float(local.y - oz * 2);
            float candidate = 100.0 - float(sqrt(double(dx * dx + dz * dz))) * scale;
            height_ = java_max(height_, java_min(java_max(candidate, -100.0), 80.0));
        }
    }
    return (height_ - 8.0) * 0.0078125;
}

// What only the generated functions call. A compiler drops what nothing calls, so the stubs they replace call `keep`.
ivec3 on_the_floor(const ivec3 p) { return ivec3(p.x, 0, p.z); }
float gradient(const int at, const int low, const int high, const int from, const float value, const float factor) {
    return value + float(clamp(at, low, high) - from) * factor;
}
int axis_of(const ivec3 p, const uint axis) { return axis == 0u ? p.x : axis == 1u ? p.y : p.z; }
float noise(const uint row, const uint count, const ivec3 p) { return stack_at(row, count, dvec3(p)); }
float scaled_noise(const uint row, const uint count, const ivec3 p, const double xz, const double y) {
    return stack_at(row, count, dvec3(double(p.x) * xz, double(p.y) * y, double(p.z) * xz));
}
float turned_noise(const uint row, const uint count, const ivec3 p) { return stack_at(row, count, dvec3(p.z, p.x, 0)); }
float scaled_turned_noise(const uint row, const uint count, const ivec3 p) {
    return stack_at(row, count, dvec3(double(p.z) * 0.25lf, double(p.x) * 0.25lf, 0.0lf)) * 4.0;
}
float shifted_noise(const uint row, const uint count, const ivec3 p, const double xz, const double y, const float x_shift,
                    const float y_shift, const float z_shift) {
    return stack_at(row, count, dvec3(double(p.x) * xz + widen(x_shift), double(p.y) * y + widen(y_shift), double(p.z) * xz + widen(z_shift)));
}
float leaky(const float v, const float below) { return less(0.0, v) ? v : v * below; }
float root_of(const float v) { return float(sqrt(widen(v))); }
bool inside(const float v, const float low, const float high) { return less_equal(low, v) && less(v, high); }
float choice(const float v, const float low, const float high, const float yes, const float no) { return inside(v, low, high) ? yes : no; }
float blend(const float t, const float a, const float b) { return equal(t, 0.0) ? a : equal(t, 1.0) ? b : lerp(t, a, b); }
float column_value(const uint column, const uint k) { return columns[column * COLUMNS + k]; }
void set_column(const uint column, const uint k, const float v) { columns[column * COLUMNS + k] = v; }
void set_lattice(const uint k, const uint at, const uint points, const float v) { lattice[k * points + at] = v; }
float keep(const ivec3 p) {
    float v = noise(0u, 0u, on_the_floor(p)) + scaled_noise(0u, 0u, p, 0.0lf, 0.0lf) + turned_noise(0u, 0u, p) + scaled_turned_noise(0u, 0u, p)
        + shifted_noise(0u, 0u, p, 0.0lf, 0.0lf, 0.0, 0.0, 0.0) + stack(0u, 0u) + gradient(axis_of(p, 0u), 0, 0, 0, 0.0, 0.0)
        + spline0(0u, vec4(0.0)) + spline1(0u, vec4(0.0)) + spline2(0u, vec4(0.0)) + spline3(0u, vec4(0.0))
        + end_islands(p, 0u) + distance_to(p, 0, 0, 0);
    v = choice(leaky(v, v), root_of(v), blend(v, v, v), column_value(0u, 0u), negate(absolute(v)));
    v = java_clamp(java_min(v, v), java_max(v, v), squeeze(v)) + bulk_min(v, v) + bulk_max(v, v) + divide(v, v);
    set_column(0u, 0u, v);
    set_lattice(0u, 0u, 0u, v);
    return v;
}
