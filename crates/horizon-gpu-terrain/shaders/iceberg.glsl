// frozen_ocean_with_melt and the biome temperature it asks for. The simplex noises have fixed seeds.
bool warm_patch() {  // where the frozen modifier gives 0.2
    double x = double(p.x), z = double(p.z);
    float frozen = 0.0;
    for (uint k = 0u; k < 3u; k++) {
        double frequency = k == 0u ? 1.0lf : k == 1u ? 0.5lf : 0.25lf;
        frozen += SEVENTHS[k] * simplex_at((TABLE_FROZEN + k) * 256u, x * F64_0_05 * frequency, z * F64_0_05 * frequency);
    }
    return widen(frozen * 7.0) + widen(simplex_at(TABLE_INFO * 256u, x * F64_0_2, z * F64_0_2)) < F64_0_3
        && widen(simplex_at(TABLE_INFO * 256u, x * F64_0_09, z * F64_0_09)) < F64_0_8;
}
void iceberg(uint biome, int surface_y) {
    double amplitude = java_min_f64(abs(widen(column_noise(K_ICEBERG_SURFACE)) * 8.25lf),
        widen(column_noise(K_ICEBERG_PILLAR) * 15.0));
    if (amplitude <= F64_1_8) return;
    double roof = abs(widen(column_noise(K_ICEBERG_PILLAR_ROOF)) * 1.5lf);
    double height_ = java_min_f64(amplitude * amplitude * F64_1_2, ceil(roof * 40.0lf) + 14.0lf);
    if (biome == B_DEEP_FROZEN_OCEAN ? MELTS_DEEP_FROZEN_OCEAN || warm_patch() : MELTS_FROZEN_OCEAN || warm_patch()) height_ -= 2.0lf;
    if (height_ <= 2.0lf) return;
    int low = to_i32(double(SEA_LEVEL) - height_ - 7.0lf), high = to_i32(height_ + double(SEA_LEVEL));
    p.y = 0;
    Xoroshiro r = random_at(root, p);
    Legacy old = legacy_at(root, p);
    int snow_limit = 2 + (LEGACY ? next_int_bound(old, 4) : int(next_int_bound(r, 4u))), snow = 0;
    int snow_height = SEA_LEVEL + 18 + (LEGACY ? next_int_bound(old, 10) : int(next_int_bound(r, 10u)));
    uint base = column * 96u;
    for (int y = max(surface_y, high + 1); y >= minimum_surface; y--) {
        int i = y - MIN_Y;
        if (i >= int(QUARTS) * 4) continue;
        if (i < 0) break;
        uint word = result_blocks[base + uint(i >> 2)], block = word >> ((i & 3) * 8) & 255u;
        bool fill = block == AIR && y < high && (LEGACY ? next_double(old) : next_double(r)) > F64_0_01;
        if (!fill) fill = block == WATER && y > low && y < SEA_LEVEL
            && (LEGACY ? next_double(old) : next_double(r)) > F64_0_15;
        if (!fill) continue;
        uint state = PACKED_ICE;
        if (snow <= snow_limit && y > snow_height) {
            snow++;
            state = SNOW_BLOCK;
        }
        if ((mask[chunk * 3072u + (column & 255u) * 12u + uint(i >> 5)] >> (i & 31) & 1u) == 0u)
            result_blocks[base + uint(i >> 2)] = (word & ~(255u << ((i & 3) * 8))) | state << ((i & 3) * 8);
    }
    unset = 63u;
    for (uint k = 0u; k < 6u; k++) heights[chunk * 1536u + k * 256u + (column & 255u)] = 0u;
    for (int i = int(QUARTS) * 4 - 1; i >= 0 && unset != 0u; i--) {
        uint block = result_blocks[base + uint(i >> 2)] >> ((i & 3) * 8) & 255u;
        if (block != AIR) height(i, block);
    }
}
