// CloudRenderer.buildMesh. One invocation per candidate in Manhattan ring order.
// A dispatch boundary separates count, scan and emit; no allocation-order atomics.
struct Params {
    // Texture coordinates of (-radius, -radius), already wrapped on the CPU.
    start: vec2<u32>,
    size: vec2<u32>,
    sub: vec2<i32>,
    radius: i32,
    planes: u32,
    // `MeshKey::wall_cells`.
    walls: vec2<i32>,
}
struct Command {
    // DrawIndexedIndirectArgs, followed by one total (then exclusive offset) per group.
    indices: u32,
    instances: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
    groups: array<u32>,
}
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> mask: array<u32>;
@group(0) @binding(2) var<storage, read_write> cells: array<u32>;
@group(0) @binding(3) var<storage, read_write> command: Command;
@group(0) @binding(4) var<storage, read_write> quads: array<u32>;

// Ring k ends at 2*k*(k+1), inclusive. sqrt(index/2) is between k-1 and k+1/2;
// the integer end test picks the right ring even at the square boundary. Each X
// visits negative Z then positive Z, except the endpoints (Z=0) visited just once.
fn cell(index: u32) -> vec2<i32> {
    if index == 0u { return vec2(0i); }
    let guess = u32(sqrt(f32(index >> 1u)));
    let ring = guess + u32(index > 2u * guess * (guess + 1u));
    let ordinal = index - 2u * ring * (ring - 1u) - 1u;
    let x = i32((ordinal + 1u) >> 1u) - i32(ring);
    let z = i32(ring) - abs(x);
    return vec2(x, select(z, -z, (ordinal & 1u) != 0u));
}

// Bits in Quad::packed face order, including both windings for a flat cloud.
fn faces(pos: vec2<i32>) -> u32 {
    if pos.x * pos.x + pos.y * pos.y > params.radius * params.radius { return 0u; }
    let texel = (params.start + vec2<u32>(pos + vec2(params.radius))) % params.size;
    let at = texel.y * params.size.x + texel.x;
    let bits = (mask[at >> 2u] >> (8u * (at & 3u))) & 255u;
    if bits == 0u { return 0u; }
    if params.planes == 0u { return 0x3000u; }
    let rel = pos - params.sub;
    let sides = (u32(rel.y > params.walls.x) << 2u) | (u32(rel.y < params.walls.y) << 3u)
              | (u32(rel.x > params.walls.x) << 4u) | (u32(rel.x < params.walls.y) << 5u);
    return params.planes | (bits & sides) | select(0u, 0xfc0u, all(abs(rel) <= vec2(1i)));
}

var<workgroup> prefix: array<u32, 128>;
fn inclusive(lane: u32, value: u32) -> u32 {
    var sum = value;
    for (var stride = 1u; stride < 128u; stride *= 2u) {
        prefix[lane] = sum;
        workgroupBarrier();
        if lane >= stride { sum += prefix[lane - stride]; }
        workgroupBarrier();
    }
    return sum;
}

@compute @workgroup_size(128)
fn count(@builtin(global_invocation_id) id: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let visible = faces(cell(id.x));
    let n = countOneBits(visible);
    let end = inclusive(lane, n);
    // At most five exterior faces per cell and 54 interior faces in the entire disc.
    cells[id.x] = ((end - n) << 16u) | visible;
    if lane == 127u { command.groups[id.x / 128u] = end; }
}

// One group scans the block totals. Each lane owns a contiguous interval, up to
// eight totals at 128 chunks. The last lane also writes the actual draw count.
@compute @workgroup_size(128)
fn scan(@builtin(local_invocation_index) lane: u32) {
    let n = arrayLength(&command.groups);
    let span = (n + 127u) / 128u;
    let first = lane * span;
    let last = min(first + span, n);
    var total = 0u;
    for (var i = first; i < last; i++) { total += command.groups[i]; }
    let end = inclusive(lane, total);
    var offset = end - total;
    for (var i = first; i < last; i++) {
        let count_here = command.groups[i];
        command.groups[i] = offset;
        offset += count_here;
    }
    if lane == 127u {
        command.indices = 6u;
        command.instances = end;
        command.first_index = 0u;
        command.base_vertex = 0i;
        command.first_instance = 0u;
    }
}

@compute @workgroup_size(128)
fn emit(@builtin(global_invocation_id) id: vec3<u32>) {
    let record = cells[id.x];
    var visible = record & 0xffffu;
    if visible == 0u { return; }
    let pos = vec2<u32>(cell(id.x));
    let packed = (pos.x << 18u) | ((pos.y & 0x3fffu) << 4u);
    var offset = command.groups[id.x / 128u] + (record >> 16u);
    while visible != 0u {
        quads[offset] = packed | firstTrailingBit(visible);
        visible &= visible - 1u;
        offset++;
    }
}
