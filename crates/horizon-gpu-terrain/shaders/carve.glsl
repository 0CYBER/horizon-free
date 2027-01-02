// The cave and canyon carvers. Each origin chunk is walked once for the whole region instead of
// once per chunk it can reach; every ellipsoid becomes one record per chunk it may touch.
#include "common.glsl"
struct Cave {
    ivec2 count, y;
    vec2 horizontal, vertical, floor_, room;
    vec3 thickness;
    float start_vertical;
    bool weird;
    uint drawn;  // bits: whether `horizontal`, `vertical`, `floor_` and `room` are drawn
};
struct Canyon {
    ivec2 y;
    vec2 rotation;
    float y_scale;
    vec3 thickness;
    vec2 distance_;
    int smoothness;
    vec2 horizontal;
    float default_factor, center_factor;
};
// Two caves' numbers, 16 each with the chance first, then the canyon's, then four more a cave.
float number(uint i) { return uintBitsToFloat(carver_numbers[i]); }
vec2 numbers(uint i) { return vec2(number(i), number(i + 1u)); }
Cave cave_numbers(uint i) {
    ivec4 whole = ivec4(carver_numbers[i + 1u], carver_numbers[i + 2u], carver_numbers[i + 3u], carver_numbers[i + 4u]);
    uint more = 48u + i / 4u;
    return Cave(whole.xy, whole.zw, numbers(i + 5u), numbers(i + 7u), numbers(i + 9u), numbers(i + 11u), vec3(numbers(i + 13u), number(i + 15u)),
        number(more), carver_numbers[more + 1u] != 0u, carver_numbers[more + 2u]);
}
Canyon canyon_numbers() {
    return Canyon(ivec2(carver_numbers[33], carver_numbers[34]), numbers(35u), number(37u), vec3(numbers(38u), number(40u)), numbers(41u),
        int(carver_numbers[43]), numbers(44u), number(46u), number(47u));
}
const float PI32 = uintBitsToFloat(0x40490fdbu), TAU32 = uintBitsToFloat(0x40c90fdbu), HALF_PI32 = uintBitsToFloat(0x3fc90fdbu);
const float F0_1 = uintBitsToFloat(0x3dcccccdu), F0_05 = uintBitsToFloat(0x3d4ccccdu), F0_7 = uintBitsToFloat(0x3f333333u);
const float F0_92 = uintBitsToFloat(0x3f6b851fu), F0_9 = uintBitsToFloat(0x3f666666u), F0_8 = uintBitsToFloat(0x3f4ccccdu);

float uniform_float(inout Legacy r, vec2 range) { return next_float(r) * (range.y - range.x) + range.x; }
float sample_float(inout Legacy r, vec2 range, bool drawn) { return drawn ? uniform_float(r, range) : range.x; }
float trapezoid(inout Legacy r, vec3 range) {  // min, max, plateau
    float wide = range.y - range.x;
    float slope = (wide - range.z) * 0.5;
    float middle = wide - slope;
    float a = range.x + next_float(r) * middle;
    return a + next_float(r) * slope;
}
// `HeightProvider::sample`'s uniform height: an empty range is its minimum, without a draw.
int next_between(inout Legacy r, int low, int high) { return low > high ? low : next_int_bound(r, high - low + 1) + low; }
float table_sin(float angle) {
    float s, c;
    sin_cos(angle, s, c);
    return s;
}

// can_reach, for the chunk whose middle is `middle`, and `near` from the region's corner. Distances up to a few hundred
// blocks and their f32 coordinates (off by 1e-3 at most) are far more exact than the half a square block asked for here.
bool can_reach(dvec2 middle, vec2 near, Step there, int step, int end, float thickness) {
    vec2 d = there.near - near;
    float rough = d.x * d.x + d.y * d.y - float(end - step) * float(end - step) - (thickness + 18.0) * (thickness + 18.0);
    if (absolute(rough) > 0.5 + 0.004 * (absolute(d.x) + absolute(d.y))) return rough < 0.0;
    double dx = there.at.x - middle.x, dz = there.at.y - middle.y;
    double remaining = double(end - step);
    double radius = widen((thickness + 2.0) + 16.0);
    return dx * dx + dz * dz - remaining * remaining <= radius * radius;
}

void emit(uint chunk, dvec3 at, double horizontal, double vertical, double floor_, int canyon) {
    uint slot = atomicAdd(ellipsoid_count, 1u);
    if (slot >= MAX_ELLIPSOIDS) {
        atomicOr(overflow, 1u);
        return;
    }
    ivec2 corner_ = ivec2(chunk_x + int(chunk) / chunks_nz, chunk_z + int(chunk) % chunks_nz) * 16;
    ivec2 low = clamp(ivec2(floor_i32(at.x - horizontal), floor_i32(at.z - horizontal)) - corner_ - 1, 0, 15);
    ivec2 high = clamp(ivec2(floor_i32(at.x + horizontal), floor_i32(at.z + horizontal)) - corner_, 0, 15);
    int bottom = max(floor_i32(at.y - vertical) - 1, MIN_Y + 1), top = min(floor_i32(at.y + vertical) + 1, MIN_Y + int(NOISE_HEIGHT) - 8);
    uint next = atomicExchange(heads[chunk], slot + 1u);
    ellipsoids[slot] = Ellipsoid(at.x, at.y, at.z, horizontal, vertical, floor_, float(at.x - double(corner_.x)), float(at.y - double(bottom)),
        float(at.z - double(corner_.y)), float(horizontal), float(vertical), float(floor_), next, canyon,
        uint(low.x | high.x << 4 | low.y << 8 | high.y << 12), bottom, top, 0u);
}
// The region's chunks whose blocks the box around an ellipsoid can hold.
ivec4 touched(dvec3 at, double horizontal) {
    ivec2 low = ivec2((floor_i32(at.x - horizontal) - 1) >> 4, (floor_i32(at.z - horizontal) - 1) >> 4);
    ivec2 high = ivec2(floor_i32(at.x + horizontal) >> 4, floor_i32(at.z + horizontal) >> 4);
    return ivec4(max(low, ivec2(chunk_x, chunk_z)), min(high, ivec2(chunk_x + chunks_nx, chunk_z + chunks_nz) - 1));
}
uint chunk_index(int x, int z) { return uint((x - chunk_x) * chunks_nz + z - chunk_z); }
dvec2 chunk_middle(int x, int z) { return dvec2(double(x * 16 + 8), double(z * 16 + 8)); }
// carve_ellipsoid's own first test.
bool in_reach(dvec2 middle, dvec3 at, double horizontal) {
    double reach = 16.0lf + horizontal * 2.0lf;
    return !(abs(at.x - middle.x) > reach) && !(abs(at.z - middle.y) > reach);
}
