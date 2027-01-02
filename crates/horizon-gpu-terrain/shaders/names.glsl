// What the shaders need to know of the game's data. The constants are set when a world is opened (`src/world.rs`); the
// numbers written here are only so that they compile. `DEPTHS` and the block numbers are fixed, and checked there.
layout(constant_id = 0) const uint COLUMNS = 10u;           // values of a column (`columns_at`); climate's come first
layout(constant_id = 1) const uint LATTICES = 8u;           // values of a cell's corner
layout(constant_id = 2) const uint COLUMN_NOISES = 16u;     // the surface's 2D noises
layout(constant_id = 3) const uint NEAR_COUNT = 4u;         // noise layers sampled block by block
layout(constant_id = 4) const uint TABLE_FROZEN = 0u;       // the frozen oceans' three permutations
layout(constant_id = 5) const uint B_ERODED_BADLANDS = 0u;  // biomes
layout(constant_id = 6) const uint B_FROZEN_OCEAN = 1u;
layout(constant_id = 7) const uint B_DEEP_FROZEN_OCEAN = 2u;
layout(constant_id = 8) const bool MELTS_FROZEN_OCEAN = false;
layout(constant_id = 9) const bool MELTS_DEEP_FROZEN_OCEAN = false;
layout(constant_id = 10) const uint MAX_ELLIPSOIDS = 1u;    // room in the lists
layout(constant_id = 11) const uint MAX_TUNNELS = 1u;
layout(constant_id = 12) const uint MAX_CANYONS = 1u;
layout(constant_id = 13) const uint MAX_PACKED = 1u;
layout(constant_id = 14) const float VEIN_CHANCE_0 = 0.0;   // of a raw ore block
layout(constant_id = 15) const float VEIN_CHANCE_1 = 0.0;
layout(constant_id = 16) const int MIN_Y = -64;             // the level's lowest block, where the noise starts
layout(constant_id = 17) const uint NOISE_HEIGHT = 384u;    // blocks from there that the noise fills
layout(constant_id = 18) const uint QUARTS = 96u;           // quarts of the level's height
layout(constant_id = 19) const int SEA_LEVEL = 63;
layout(constant_id = 20) const uint FLUID = 2u;             // the code of what fills up to there (`code.glsl`)
layout(constant_id = 21) const int CELL_XZ = 4;             // blocks between the density's corners
layout(constant_id = 22) const int CELL_Y = 8;
layout(constant_id = 23) const int VEIN_TOP = 51;           // below all blocks where the level has no veins
layout(constant_id = 24) const bool AQUIFERS = true;
layout(constant_id = 25) const int SURFACE_LEVEL = 0;       // the surface's level without aquifers
layout(constant_id = 26) const bool LEGACY = false;         // the level's randoms are `java.util.Random`'s
layout(constant_id = 27) const uint CAVES = 2u;             // cave carvers, and canyon carvers after them
layout(constant_id = 28) const uint CANYONS = 1u;
layout(constant_id = 29) const bool END_BIOMES = false;     // else the climate's nearest box
layout(constant_id = 30) const uint B_END_0 = 0u;           // the End's middle, highlands, midlands,
layout(constant_id = 31) const uint B_END_1 = 0u;           // small islands and barrens
layout(constant_id = 32) const uint B_END_2 = 0u;
layout(constant_id = 33) const uint B_END_3 = 0u;
layout(constant_id = 34) const uint B_END_4 = 0u;
#define TABLE_INFO (TABLE_FROZEN + 3u)
#define DEPTHS 4u           // depth intervals of the climate boxes

#define CELL_LEVELS 35u     // the aquifer's grid along Y, and where it starts
#define CELL_LOW -7
#define HEIGHT_MAPS uvec3(0u, 2u, 4u)  // the three of the six heightmaps that differ

#define AIR 0u
#define WATER 1u
#define LAVA 2u
#define STONE 3u
#define PACKED_ICE 4u
#define SNOW_BLOCK 5u

#define C_OFFSET 0u         // places in `columns`
#define C_TEMPERATURE 1u
#define C_VEGETATION 2u
#define C_CONTINENTS 3u
#define C_EROSION 4u
#define C_RIDGES 5u

#define K_SURFACE 0u        // places in `column_noises`
#define K_SURFACE_SECONDARY 1u
#define K_CLAY_BANDS_OFFSET 2u
#define K_BADLANDS_SURFACE 3u
#define K_BADLANDS_PILLAR 4u
#define K_BADLANDS_PILLAR_ROOF 5u
#define K_ICEBERG_SURFACE 6u
#define K_ICEBERG_PILLAR 7u
#define K_ICEBERG_PILLAR_ROOF 8u

// Doubles as their two words: GLSL has no f64 literal that is sure to be the nearest.
#define F64_0_05 f64(0x9999999au, 0x3fa99999u)
#define F64_0_09 f64(0x70a3d70au, 0x3fb70a3du)
#define F64_1_2 f64(0x33333333u, 0x3ff33333u)
#define F64_0_01 f64(0x47ae147bu, 0x3f847ae1u)
#define F64_0_15 f64(0x33333333u, 0x3fc33333u)
#define F64_0_2 f64(0x9999999au, 0x3fc99999u)
#define F64_1_8 f64(0xcccccccdu, 0x3ffcccccu)
const float SEVENTHS[3] = float[](uintBitsToFloat(0x3e124925u), uintBitsToFloat(0x3e924925u), uintBitsToFloat(0x3f124925u));
