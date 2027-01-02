// The biome at a block: the corner of its quart cell whose jittered place is nearest.
int zoom_cell = -1000;   // the cell `zoom_all` and the words below belong to
uint zoom_all;           // the biome all 8 corners share, or 255
uint zoom_words[2];      // the corners' biomes, a byte each
uint zoom_column(ivec2 local, int corner) {  // `local`: blocks from the region's corner
    return biome_column(((local.x - 2) >> 2) + (corner >> 2), ((local.y - 2) >> 2) + (corner & 1));
}
double fiddle_distance(uint word, ivec3 part, ivec3 corner) {
    dvec3 d;
    for (int i = 0; i < 3; i++)
        d[i] = (double(part[i]) * 0.25lf - double(corner[i])) + (double(word >> (i * 10) & 1023u) / 1024.0lf - 0.5lf) * f64(0xcccccccdu, 0x3feccccc);
    return (d.z * d.z + d.y * d.y) + d.x * d.x;
}
uint biome_at(ivec2 local, int y) {  // `y` from the bottom
    int cell = (y - 2) >> 2;
    if (cell != zoom_cell) {
        zoom_cell = cell;
        uvec2 qy = uvec2(clamp(ivec2(cell, cell + 1), 0, int(QUARTS) - 1));  // corners in pairs along Y: 0 1 at the first, 2 3 at the second
        uint words[2];
        for (int x = 0; x < 2; x++) {
            uint near = zoom_column(local, x * 4) * 24u, far = zoom_column(local, x * 4 + 1) * 24u;
            words[x] = biomes[near + (qy.x >> 2)] >> ((qy.x & 3u) * 8u) & 255u | (biomes[far + (qy.x >> 2)] >> ((qy.x & 3u) * 8u) & 255u) << 8
                | (biomes[near + (qy.y >> 2)] >> ((qy.y & 3u) * 8u) & 255u) << 16 | (biomes[far + (qy.y >> 2)] >> ((qy.y & 3u) * 8u)) << 24;
        }
        zoom_words = words;
        zoom_all = words[0] == words[1] && words[0] == (words[0] & 255u) * 0x01010101u ? words[0] & 255u : 255u;
    }
    if (zoom_all != 255u) return zoom_all;
    ivec3 part = ivec3((local.x - 2) & 3, (y - 2) & 3, (local.y - 2) & 3);
    int near = 0;
    uint best = ~0u, best_word = 0u;
    for (int c = 0; c < 8; c++) {
        ivec3 corner = ivec3(c >> 2, c >> 1 & 1, c & 1);
        uint word = fiddles[zoom_column(local, c) * 98u + uint(cell + 1 + corner.y)];
        // The squared distance times 10240^2, exactly. Only a tie needs the CPU's rounding.
        ivec3 d = 2560 * part - 10240 * corner + 9 * (ivec3(word & 1023u, word >> 10 & 1023u, word >> 20 & 1023u) - 512);
        uint far = uint(d.x * d.x + d.y * d.y + d.z * d.z);
        if (far < best || (far == best && fiddle_distance(best_word, part, ivec3(near >> 2, near >> 1 & 1, near & 1))
                                              > fiddle_distance(word, part, corner))) {
            best = far;
            near = c;
            best_word = word;
        }
    }
    return (near < 4 ? zoom_words[0] : zoom_words[1]) >> ((near & 3) * 8) & 255u;
}
