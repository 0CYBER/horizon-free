// Perlin and simplex noise, bit for bit, for terrain (`density.glsl`). The includer defines `PERMUTATION(i)`: `p[i & 255] | p[i + 1 & 255] << 8` of the table that starts at `i & ~255`.
#define SKEW packDouble2x32(uvec2(0xd0b09954u, 0x3fd76cf5u))
#define UNSKEW packDouble2x32(uvec2(0x74df99c8u, 0x3fcb0cb1u))

struct Entry {  // one layer at one coordinate of one axis
    uint cell;
    float d, fade;
};
float smoothstep_(float v) { return v * v * v * (v * (v * 6.0 - 15.0) + 10.0); }
float lerp(const float t, const float a, const float b) { return a + t * (b - a); }
// noise::wrap
double wrap_(double v) {
    if (v >= -packDouble2x32(uvec2(0xffffffffu, 0x416fffffu)) && v < packDouble2x32(uvec2(0xffffffffu, 0x416fffffu))) return v;
    return v - floor(v / 33554432.0lf + 0.5lf) * 33554432.0lf;
}

// Every Perlin gradient is two axes with a sign each, so a corner is one f32 addition. The CPU's
// extra `+ 0 * v` terms change nothing: the noise is summed from +0, which absorbs a zero's sign.
float corner(uint hash, float x, float y, float z) {
    hash &= 15u;
    float u = hash < 8u ? x : y;
    float v = hash < 4u ? y : ((hash & 13u) == 12u ? x : z);
    return uintBitsToFloat(floatBitsToUint(u) ^ (hash << 31))
        + uintBitsToFloat(floatBitsToUint(v) ^ ((hash & 2u) << 30));
}
float perlin(uint base, Entry x, Entry y, Entry z) {
    uint a = PERMUTATION(base + (x.cell & 255u));
    uint b0 = PERMUTATION(base + (((a & 255u) + y.cell) & 255u));
    uint b1 = PERMUTATION(base + (((a >> 8) + y.cell) & 255u));
    uint c00 = PERMUTATION(base + (((b0 & 255u) + z.cell) & 255u));
    uint c10 = PERMUTATION(base + (((b1 & 255u) + z.cell) & 255u));
    uint c01 = PERMUTATION(base + (((b0 >> 8) + z.cell) & 255u));
    uint c11 = PERMUTATION(base + (((b1 >> 8) + z.cell) & 255u));
    float x1 = x.d - 1.0, y1 = y.d - 1.0, z1 = z.d - 1.0;
    float near = lerp(y.fade,
        lerp(x.fade, corner(c00, x.d, y.d, z.d), corner(c10, x1, y.d, z.d)),
        lerp(x.fade, corner(c01, x.d, y1, z.d), corner(c11, x1, y1, z.d)));
    float far = lerp(y.fade,
        lerp(x.fade, corner(c00 >> 8, x.d, y.d, z1), corner(c10 >> 8, x1, y.d, z1)),
        lerp(x.fade, corner(c01 >> 8, x.d, y1, z1), corner(c11 >> 8, x1, y1, z1)));
    return lerp(z.fade, near, far);
}

// `wrap`, the table's offset, the cell and the fraction as f32.
Entry coordinate(double value, double offset, double fudge) {
    double shifted = wrap_(value) + offset;
    double whole = floor(shifted);
    double inside = shifted - whole;
    float d = float(inside);
    float fade = smoothstep_(d);
    if (fudge != 0.0lf) {
        double limited = (value >= 0.0lf && value < inside) ? value : inside;
        d = float(inside - floor(limited / fudge + double(uintBitsToFloat(0x33d6bf95u))) * fudge);
    }
    return Entry(uint(int(whole)), d, fade);
}
const ivec3 SIMPLEX[12] = ivec3[](ivec3(1, 1, 0), ivec3(-1, 1, 0), ivec3(1, -1, 0), ivec3(-1, -1, 0), ivec3(1, 0, 1), ivec3(-1, 0, 1),
    ivec3(1, 0, -1), ivec3(-1, 0, -1), ivec3(0, 1, 1), ivec3(0, -1, 1), ivec3(0, 1, -1), ivec3(0, -1, -1));
double simplex_corner(uint base, int i, int j, dvec2 at) {
    double left = 0.5lf - at.x * at.x - at.y * at.y;
    if (left < 0.0lf) return 0.0lf;
    uint inner = PERMUTATION(base + uint(j & 255)) & 255u;
    ivec3 g = SIMPLEX[(PERMUTATION(base + ((uint(i & 255) + inner) & 255u)) & 255u) % 12u];
    double squared = left * left;
    return squared * squared * (double(g.x) * at.x + double(g.y) * at.y);
}
float simplex_at(uint base, double x, double y) {
    double shift = (x + y) * SKEW;
    int i = int(floor(x + shift)), j = int(floor(y + shift));
    shift = double(i + j) * UNSKEW;
    double dx = x - (double(i) - shift), dy = y - (double(j) - shift);
    int a = dx > dy ? 1 : 0, b = 1 - a;
    double first = simplex_corner(base, i, j, dvec2(dx, dy));
    double second = simplex_corner(base, i + a, j + b, dvec2(dx - double(a) + UNSKEW, dy - double(b) + UNSKEW));
    double third = simplex_corner(base, i + 1, j + 1, dvec2(dx - 1.0lf + 2.0lf * UNSKEW, dy - 1.0lf + 2.0lf * UNSKEW));
    return float(70.0lf * (first + second + third));
}
