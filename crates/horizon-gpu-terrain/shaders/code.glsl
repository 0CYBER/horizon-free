// A block before the surface rules, in a byte: what the density and the aquifer make of it, what the
// aquifer puts there if it is carved, and the ore vein's answer: `there + 6 * carved + 36 * vein`.
const uint SOLID = 0u, IS_AIR = 1u, IS_WATER = 2u, IS_LAVA = 3u, UPDATE_WATER = 4u, UPDATE_LAVA = 5u;
