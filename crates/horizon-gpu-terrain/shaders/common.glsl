// The buffers of the terrain passes and what more than one pass needs.
#extension GL_EXT_shader_16bit_storage : require
#extension GL_EXT_shader_explicit_arithmetic_types_int16 : require
#include "density.glsl"

struct Tunnel {
    uint64_t seed;
    double x, y, z;
    double horizontal, vertical, floor_;  // a canyon keeps its Y scale in `vertical`
    double scale;                         // vertical_scale
    float thickness, yaw, pitch;
    int start, end;
    int parent;      // whose checks came before, or -1
    int canyon;      // its row of `widths`, or -1
    int origin;      // its chunk: X * 65536 + Z, from the first of the origins
};
struct Ellipsoid {
    double x, y, z, horizontal, vertical, floor_;
    float near_x, near_y, near_z, near_horizontal, near_vertical, near_floor;  // the same, from the chunk's corner and block `low`
    uint next;         // the chunk's next one + 1, or 0
    int canyon;
    uint box_;         // the columns it may touch, 4 bits each: lowest X, highest X, lowest Z, highest Z
    int low, high;     // blocks above `low` up to `high`
    uint pad;
};
struct Step { dvec2 at; vec2 near; };  // X and Z; the same from the region's corner
struct Leaf {  // a climate box; the leaves are grouped by depth interval, in the CPU tree's order in each
    i16vec2 box_[5];  // temperature, humidity, continentalness, erosion, weirdness
    uint16_t order;   // place among all leaves of the CPU's tree
    uint16_t biome;
    uint offset;      // the box's own distance, not yet squared
};
struct Climate {  // of a quart column: the nearest leaf of each depth interval, without the depth's own distance
    int at[5];
    float offset;
    uint distance_[DEPTHS];
    uint leaf[DEPTHS];  // order | biome << 16 | another leaf is as near << 24 | and has another biome << 25
    uint index[DEPTHS];
};
struct Beard { uint first, pieces, junctions, any; ivec3 low, high; uvec2 pad; };
struct Piece { ivec3 low, high; uint kind; int ground; };

layout(scalar, binding = 9) readonly buffer World {
    uint64_t root[2], aquifer_random[2], ore_random[2], bedrock_random[2], deepslate_random[2];
    int64_t zoom_seed, world_seed;
    int chunk_x, chunk_z, chunks_nx, chunks_nz;
    uint bands[192];
    uint carver_numbers[56];  // `src/world.rs`
    uint palette[64];  // bits 0-5 the heightmaps it counts for, 6 uncarvable, 7 dirt, 8 fluid
};
layout(scalar, binding = 10) buffer Surface { int surface[]; };       // per column of the bordered quart grid
layout(scalar, binding = 11) buffer Cells { uint cells[]; };          // aquifer: point (4 bits an axis), lava, level
layout(scalar, binding = 12) buffer Info { int info[]; };             // per chunk: the aquifer's skip height, flags
layout(scalar, binding = 13) buffer Mask { uint mask[]; };            // carved, a bit a block
layout(scalar, binding = 14) buffer Codes { uint codes[]; };          // a byte a block: see `code`
layout(scalar, binding = 15) readonly buffer Leaves { Leaf leaves[]; };
layout(scalar, binding = 16) buffer Biomes { uint biomes[]; };        // a byte a quart, one quart around the region
layout(scalar, binding = 17) buffer Fiddles { uint fiddles[]; };      // the same quarts and one above and below
layout(scalar, binding = 18) buffer Tops { uint tops[]; };            // per column: 12 words of solid bits, top + 1
layout(scalar, binding = 19) buffer Result { uint result_blocks[]; };
layout(scalar, binding = 20) buffer Updates { uint updates[]; };
layout(scalar, binding = 21) buffer Heights { uint heights[]; };
layout(scalar, binding = 22) readonly buffer Beards { Beard beards[]; };
layout(scalar, binding = 23) readonly buffer Pieces { Piece pieces[]; };
layout(scalar, binding = 24) readonly buffer Kernel { float beard_kernel[]; };
layout(scalar, binding = 25) readonly buffer Sine { float sine[]; };
layout(scalar, binding = 26) buffer Tunnels { Tunnel tunnels[]; };
layout(scalar, binding = 27) buffer Ellipsoids { Ellipsoid ellipsoids[]; };
layout(scalar, binding = 28) buffer Counts {
    uvec3 tunnel_groups; uint tunnel_first;    // indirect arguments, and the tunnels before them
    uvec3 unused; uint tunnel_count;
    uint ellipsoid_count, canyon_count, overflow, tunnel_end, packed_words;
};
layout(scalar, binding = 29) buffer Path { Step path[]; };            // a tunnel's every step
layout(scalar, binding = 30) buffer Widths { float widths[]; };
layout(scalar, binding = 31) buffer Checks { uint checks[]; };        // which steps of a tunnel tested their reach

layout(scalar, binding = 32) buffer Climates { Climate climates[]; };  // a chunk around the region too
layout(scalar, binding = 33) buffer Packed { uint packed_[]; };
layout(scalar, binding = 34) buffer Sections { uint sections[]; };
layout(scalar, binding = 35) buffer NearAxes { Entry near_axes[]; };  // `near_row`'s layers at every X, Y and Z of the region's blocks
layout(scalar, binding = 36) buffer FlatHeights { uint flat_heights[]; };
layout(scalar, binding = 37) buffer ColumnNoises { float column_noises[]; };  // `COLUMN_NOISES` a column

const int BORDER_LOW = 16, BORDER_HIGH = 8;  // quarts around the region that have climate columns
uint quart_column(int qx, int qz) {  // of the quart (qx, qz) from the region's corner
    return uint((qx + BORDER_LOW) * (4 * chunks_nz + BORDER_LOW + BORDER_HIGH) + qz + BORDER_LOW);
}

const uint MARGIN = 4u;  // quarts around the region that have a `Climate`
uint climate_column(int qx, int qz) { return uint((qx + 4) * (4 * chunks_nz + 8) + qz + 4); }
uint biome_column(int qx, int qz) { return uint((qx + 1) * (4 * chunks_nz + 2) + qz + 1); }

#define F64_0_3 packDouble2x32(uvec2(0x33333333u, 0x3fd33333u))
#define F64_M0_3 packDouble2x32(uvec2(0x33333333u, 0xbfd33333u))
#define F64_0_8 packDouble2x32(uvec2(0x9999999au, 0x3fe99999u))
#define F64_M0_8 packDouble2x32(uvec2(0x9999999au, 0xbfe99999u))
#define F64_0_4 packDouble2x32(uvec2(0x9999999au, 0x3fd99999u))

int floor_div(int a, int b) { return a >= 0 ? a / b : -((-a + b - 1) / b); }

Xoroshiro random_at(uint64_t factory[2], ivec3 p) { return xoroshiro(position_seed(p) ^ factory[0], factory[1]); }
// A legacy factory's is one seed, in the first word.
Legacy legacy_at(uint64_t factory[2], ivec3 p) { return legacy(position_seed(p) ^ factory[0]); }

// noise.get3 at f64 coordinates, by the rows of a stack at scale 1.
#define NOISE(rows_, a, b, c) stack_at(rows_.x, rows_.y, dvec3(a, b, c))

// Mth.sin / cos: the nearest of 65536 entries.
#define SINE_SCALE packDouble2x32(uvec2(0x6dc9c883u, 0x40c45f30u))  // 65536 / 2 pi
void sin_cos(float angle, out float s, out float c) {
    double a = widen(angle);
    bool minus = !(a >= 0.0lf);
    double scaled = (minus ? -a : a) * SINE_SCALE;
    s = sine[uint(uint64_t(scaled + 0.5lf)) & 65535u];
    c = sine[uint(uint64_t(scaled + 16384.0lf + 0.5lf)) & 65535u];
    if (minus) s = negate(s);
}
