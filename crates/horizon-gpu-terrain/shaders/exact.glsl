// Horizon's production f32/f64/integer terrain arithmetic, bit for bit. `tools/gpu_shaders.py` adds the
// float modes and puts NoContraction on every arithmetic instruction, so nothing here says `precise`.
// `const` parameters are passed by value: what the generated functions call takes only those.
// Non-representable constants are written as bits: GLSL decimals round twice (to f64, then f32).
#extension GL_ARB_gpu_shader_int64 : require

const uint NAN32 = 0x7fc00000u;
bool nan64(double v) {
    uvec2 w = unpackDouble2x32(v);
    return (w.y & 0x7fffffffu) + uint(w.x != 0u) > 0x7ff00000u;
}
bool nan32(float v) { return (floatBitsToUint(v) & 0x7fffffffu) > 0x7f800000u; }

// An RTX 4060 rounds and keeps denormal results of +, -, *, / like a CPU, but reads a denormal as zero in
// comparisons, abs, unary minus and f32 to f64. These do the same work on the bits instead.
int order(float v) {
    uint b = floatBitsToUint(v);
    int size = int(b & 0x7fffffffu);
    return int(b) < 0 ? -size : size;
}
bool less(const float a, const float b) { return order(a) < order(b) && !nan32(a) && !nan32(b); }
bool less_equal(const float a, const float b) { return order(a) <= order(b) && !nan32(a) && !nan32(b); }
bool equal(const float a, const float b) { return order(a) == order(b) && !nan32(a) && !nan32(b); }
double widen(const float v) {
    uint b = floatBitsToUint(v), size = b & 0x7fffffffu;
    if (size == 0u || size >= 0x800000u) return double(v);
    return double(int(b) < 0 ? -int(size) : int(size)) * packDouble2x32(uvec2(0u, 0x36a00000u));  // 2^-149
}
float negate(const float v) { return uintBitsToFloat(floatBitsToUint(v) ^ 0x80000000u); }
float absolute(const float v) { return uintBitsToFloat(floatBitsToUint(v) & 0x7fffffffu); }

// Math.min / Math.max: NaN wins, and -0 < +0.
float java_min(const float a, const float b) {
    if (nan32(a) || nan32(b)) return uintBitsToFloat(NAN32);
    if (equal(a, 0.0) && equal(b, 0.0)) return uintBitsToFloat(floatBitsToUint(a) | floatBitsToUint(b));
    return less_equal(a, b) ? a : b;
}
float java_max(const float a, const float b) {
    if (nan32(a) || nan32(b)) return uintBitsToFloat(NAN32);
    if (equal(a, 0.0) && equal(b, 0.0)) return uintBitsToFloat(floatBitsToUint(a) & floatBitsToUint(b));
    return less_equal(b, a) ? a : b;
}
float java_clamp(const float v, const float low, const float high) { return java_min(java_max(v, low), high); }
float bulk_min(const float left, const float right) { return less(right, left) ? right : left; }
float bulk_max(const float left, const float right) { return less(left, right) ? right : left; }

float divide_integer(float a, float b);
float divide(const float a, const float b) { return divide_integer(a, b); }

float squeeze(const float v) {
    float c = java_clamp(v, -1.0, 1.0);
    return c / 2.0 - divide(c * c * c, 24.0);
}

double f64(uint low, uint high) { return packDouble2x32(uvec2(low, high)); }

// Rust's saturating casts: a conversion out of range is undefined in SPIR-V.
int to_i32(double v) {
    if (!(v > -2147483648.0lf)) return nan64(v) ? 0 : int(0x80000000u);
    if (v >= 2147483647.0lf) return 0x7fffffff;
    return int(v);
}
int to_i32(float v) {
    if (nan32(v)) return 0;
    if (v <= -2147483648.0) return int(0x80000000u);
    if (v >= 2147483648.0) return 0x7fffffff;
    return int(v);
}
int64_t to_i64(double v) {
    if (nan64(v)) return 0L;
    if (v <= -9223372036854775808.0lf) return int64_t(0x8000000000000000UL);
    if (v >= 9223372036854775808.0lf) return 0x7fffffffffffffffL;
    return int64_t(v);
}
// jmath::floor_i32
int floor_i32(double v) {
    int whole = to_i32(v);
    return (v < double(whole) && whole != int(0x80000000u)) ? whole - 1 : whole;
}
uint64_t rotl(uint64_t v, uint n) { return (v << n) | (v >> (64u - n)); }

struct Xoroshiro { uint64_t lo, hi; };
Xoroshiro xoroshiro(uint64_t lo, uint64_t hi) {
    if ((lo | hi) == 0UL) return Xoroshiro(0x9e3779b97f4a7c15UL, 0x6a09e667f3bcc909UL);
    return Xoroshiro(lo, hi);
}
uint64_t next_long(inout Xoroshiro r) {
    uint64_t lo = r.lo;
    uint64_t hi = r.hi ^ lo;
    uint64_t result = rotl(lo + r.hi, 17u) + lo;
    r.lo = rotl(lo, 49u) ^ hi ^ (hi << 21);
    r.hi = rotl(hi, 28u);
    return result;
}
uint next_int_bound(inout Xoroshiro r, uint bound) {
    uint threshold = (0u - bound) % bound;
    for (;;) {
        uint high, low;
        umulExtended(uint(next_long(r)), bound, high, low);
        if (low >= threshold) return high;
    }
}
float next_float(inout Xoroshiro r) { return float(uint(next_long(r) >> 40)) * uintBitsToFloat(0x33800000u); }
double next_double(inout Xoroshiro r) { return double(next_long(r) >> 11) * f64(0u, 0x3ca00000u); }

const uint64_t LEGACY_MASK = 0xffffffffffffUL;
struct Legacy { uint64_t state; };
Legacy legacy(uint64_t seed) { return Legacy((seed ^ 0x5deece66dUL) & LEGACY_MASK); }
int bits(inout Legacy r, uint count) {
    r.state = (r.state * 0x5deece66dUL + 11UL) & LEGACY_MASK;
    return int(uint(r.state >> (48u - count)));
}
int next_int_bound(inout Legacy r, int bound) {
    if ((bound & (bound - 1)) == 0) return int((int64_t(bound) * int64_t(bits(r, 31u))) >> 31);
    for (;;) {
        uint draw = uint(bits(r, 31u));
        uint value = draw % uint(bound);
        if (draw - value <= 0x80000000u - uint(bound)) return int(value);
    }
}
int64_t next_long(inout Legacy r) {
    int64_t high = int64_t(bits(r, 32u)) << 32;
    return high + int64_t(bits(r, 32u));
}
float next_float(inout Legacy r) { return float(bits(r, 24u)) * uintBitsToFloat(0x33800000u); }
double next_double(inout Legacy r) {
    int64_t high = int64_t(bits(r, 26u)) << 27;
    return double(high + int64_t(bits(r, 27u))) * f64(0u, 0x3ca00000u);
}

uint64_t position_seed(ivec3 p) {
    int64_t mixed = int64_t(p.x * 3129871) ^ (int64_t(p.z) * 116129781L) ^ int64_t(p.y);
    return uint64_t((mixed * mixed * 42317861L + mixed * 11L) >> 16);
}

// A long division of the significands. It needs nothing from the device but integers.
float divide_integer(float a, float b) {
    uint x = floatBitsToUint(a), y = floatBitsToUint(b);
    uint sign = (x ^ y) & 0x80000000u;
    x &= 0x7fffffffu;
    y &= 0x7fffffffu;
    if (x > 0x7f800000u || y > 0x7f800000u || (x == y && (x == 0u || x == 0x7f800000u))) return uintBitsToFloat(NAN32);
    if (x == 0x7f800000u || y == 0u) return uintBitsToFloat(sign | 0x7f800000u);
    if (x == 0u || y == 0x7f800000u) return uintBitsToFloat(sign);
    int ex = int(x >> 23), ey = int(y >> 23);
    uint mx = x & 0x7fffffu, my = y & 0x7fffffu;
    if (ex == 0) { int s = 23 - findMSB(mx); mx <<= s; ex = 1 - s; } else mx |= 0x800000u;
    if (ey == 0) { int s = 23 - findMSB(my); my <<= s; ey = 1 - s; } else my |= 0x800000u;
    int e = ex - ey + 126;
    if (mx < my) { mx <<= 1; e--; }  // now 1 <= mx / my < 2
    // 26 quotient bits, 5 a step after the first; the remainder is the sticky bit.
    uint r = mx - my, q = 1u;
    for (int i = 0; i < 5; i++) {  // 5 bits a step: r < my < 2^24 keeps r << 5 in 29 bits
        r <<= 5;
        uint digit = r / my;
        q = q << 5 | digit;
        r -= digit * my;
    }
    // q has 26 bits: 24 of significand and 2 below it.
    int drop = 2;
    if (e < 0) { drop += min(-e, 26); e = 0; }
    uint kept = drop > 27 ? 0u : q >> drop;
    uint below = drop > 27 ? 1u : q & ((1u << drop) - 1u), half_ = 1u << (drop - 1);
    bool up = below > half_ || (below == half_ && (r != 0u || (kept & 1u) == 1u));
    uint result = (uint(e) << 23) + kept + uint(up);
    return uintBitsToFloat(sign | (e >= 254 || result >= 0x7f800000u ? 0x7f800000u : result));
}
