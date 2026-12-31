
// Ends a resource pack's `core/text`, `core/item` and `core/entity` in the world, whose frame
// colour is the caller's `hz_world_color`. With improved transparency the pack's ordinary colour
// goes through the stages of `oit.wgsl`, as the native quads' does: the targets and the maths are
// that file's, in the language the pack's shader is translated from.
#if defined(HZ_OIT_TRANSMITTANCE) || defined(HZ_OIT_ACCUMULATE)
layout(std140, set = 2, binding = 0) uniform HorizonOit { vec4 hz_oit; };
layout(set = 2, binding = 1) uniform texture2D hz_oit_bounds;

const float HZ_SQRT_2 = 1.41421356;

float hz_oit_linear_depth(float device_depth) {
    return hz_oit.y / (device_depth + hz_oit.x);
}

float hz_oit_absorbance(float alpha) {
    return clamp(-log(max(1.0 - alpha, 0.0001)), 0.0, 4.0);
}

// `oit_normalize_depth`, counted in depth bins: 0 to 7.
float hz_oit_bins() {
    vec2 bounds = texelFetch(hz_oit_bounds, ivec2(gl_FragCoord.xy), 0).rg;
    if (gl_FragCoord.z >= bounds.g) {
        return 0.0;
    }
    float nearest = hz_oit_linear_depth(bounds.g);
    float range = max(hz_oit_linear_depth(abs(bounds.r)) - nearest, 0.0001);
    float within = clamp(hz_oit_linear_depth(gl_FragCoord.z) - nearest, 0.0, range);
    if (0.75 * range <= 10.0) {
        return within / range * 7.0;
    }
    if (within <= 10.0) {
        return within / 10.0 * 0.75 * 7.0;
    }
    return (0.75 + (within - 10.0) / (range - 10.0) * 0.25) * 7.0;
}

vec4 hz_oit_lane(int index) {
    return vec4(index == 0 ? 1.0 : 0.0, index == 1 ? 1.0 : 0.0, index == 2 ? 1.0 : 0.0,
        index == 3 ? 1.0 : 0.0);
}

// `oit_add_transmittance` for one unit of absorbance.
void hz_oit_wavelets(float bins, out vec4 first, out vec4 second) {
    int bin = int(bins);
    float depth = bins / 8.0;
    float fine = depth - 0.25 * float(bin / 2);
    float middle = depth - 0.5 * float(bin / 4);
    fine = 2.0 * (bin % 2 == 0 ? fine : 0.25 - fine);
    middle = HZ_SQRT_2 * (bin / 2 % 2 == 0 ? middle : 0.5 - middle);
    first = vec4(1.0 - depth, bin < 4 ? depth : 1.0 - depth, bin < 4 ? middle : 0.0,
        bin < 4 ? 0.0 : middle);
    second = fine * hz_oit_lane(bin / 2);
}
#endif

#if defined(HZ_OIT_BOUNDS)
vec4 hz_world_stage(vec4 color) {
    if (color.a < 0.01) {
        discard;
    }
    float depth = gl_FragCoord.z;
    return vec4(color.a > 0.99 ? depth : -depth, depth, 0.0, 0.0);
}
#elif defined(HZ_OIT_TRANSMITTANCE)
layout(location = 1) out vec4 hz_out_second;

vec4 hz_world_stage(vec4 color) {
    vec4 first;
    vec4 second;
    hz_oit_wavelets(hz_oit_bins(), first, second);
    float absorbance = hz_oit_absorbance(color.a);
    hz_out_second = absorbance * second;
    return absorbance * first;
}
#elif defined(HZ_OIT_ACCUMULATE)
layout(set = 2, binding = 2) uniform texture2D hz_oit_coeff0;
layout(set = 2, binding = 3) uniform texture2D hz_oit_coeff1;

// The absorbance the wavelets hold for one bin.
float hz_oit_bin(vec4 first, vec4 second, int bin) {
    float fine = 2.0 * dot(second, hz_oit_lane(bin / 2));
    float middle = HZ_SQRT_2 * (bin < 4 ? first.z : first.w);
    return first.x + (bin % 2 == 0 ? -fine : fine) + (bin / 2 % 2 == 0 ? -middle : middle)
        + (bin < 4 ? -first.y : first.y);
}

// `oit_sample_transmittance`: what the layers in front of this one let through.
float hz_oit_seen(float alpha) {
    float bins = hz_oit_bins();
    vec4 first = texelFetch(hz_oit_coeff0, ivec2(gl_FragCoord.xy), 0);
    if (bins <= 0.0 || first.x == 0.0) {
        return 1.0;
    }
    vec4 second = texelFetch(hz_oit_coeff1, ivec2(gl_FragCoord.xy), 0);
    // Without this fragment's own part, which the wavelets already hold.
    vec4 own_first;
    vec4 own_second;
    hz_oit_wavelets(bins, own_first, own_second);
    float own = hz_oit_absorbance(alpha);
    first -= own * own_first;
    second -= own * own_second;
    int bin = int(bins);
    float before = bin == 0 ? 0.0 : hz_oit_bin(first, second, bin - 1);
    float absorbance = mix(before, hz_oit_bin(first, second, bin), fract(bins));
    return clamp(exp(-absorbance), 0.0001, 1.0);
}

vec4 hz_world_stage(vec4 color) {
    color = hz_world_color(color);
    return vec4(color.rgb * color.a, color.a) * hz_oit_seen(color.a);
}
#else
vec4 hz_world_stage(vec4 color) {
    return hz_world_color(color);
}
#endif
