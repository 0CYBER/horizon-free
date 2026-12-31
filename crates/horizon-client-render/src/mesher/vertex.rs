// Terrain vertex formats, quad shading look data, and HDR emission tier encoding.

/// `Vertex::normal` of a baked-colour quad of an `entitySolid` model: the render type culls
/// back faces, which the entity pipelines here do not, so `entity.wgsl` discards them.
pub const CULL_BACK: [i8; 4] = [0, 0, 0, 1];
/// `Vertex::normal.w` of a shaded quad of an `entityCutoutCull` model (the bat): shaded by the
/// normal like -127, and `entity.wgsl` also discards its back-facing pixels.
pub const SHADED_CULL_W: i8 = -126;
/// `Vertex::normal` of a quad of an `entitySolid` model, which culls its back faces: a quad
/// the shader shades by its normal keeps it ([`SHADED_CULL_W`]), a baked-colour one (no
/// normal) gets [`CULL_BACK`].
pub fn cull_back(normal: [i8; 4]) -> [i8; 4] {
    if normal == [0; 4] {
        CULL_BACK
    } else {
        [normal[0], normal[1], normal[2], SHADED_CULL_W]
    }
}
/// Whether `entity.wgsl` drops the back-facing pixels of a quad with this `Vertex::normal`: a
/// baked culling w in 1..64 ([`CULL_BACK`]) or a shaded one in -126..0 ([`SHADED_CULL_W`]). Every
/// other quad (-127, 0, 127: `NoCull` render types) draws both sides.
pub fn culls_back(normal: [i8; 4]) -> bool {
    let w = normal[3];
    (1..64).contains(&w) || (-126..0).contains(&w)
}
/// A section vertex: vanilla's `DefaultVertexFormat.BLOCK` (position, colour,
/// UV0, UV2) with the sprite's array layer beside the light, in 24 bytes
/// rather than vanilla's 28: the UV is fixed point, which holds model UVs
/// (multiples of 1/16 and their halves) exactly. The position stays a float:
/// fixed point would move the edges of offset plants and rotated elements by
/// a fraction of a pixel. Terrain has no normal: `ModelBlockRenderer` bakes
/// the face shade into the colour and `terrain.vsh` only multiplies it by the
/// lightmap.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TerrainVertex {
    /// Section-relative position.
    pub pos: [f32; 3],
    /// UV within the sprite, `UV_STEPS` per unit (`TerrainVertex::new`,
    /// `terrain.wgsl`'s `terrain_uv`).
    pub(crate) uv: [u16; 2],
    /// Sprite array layer, with `OPAQUE_LAYER` for opaque leaves and quads over opaque texels.
    pub layer: u16,
    /// Smooth light, 16x fixed point: sky in the low byte, block in the high one.
    pub light: u16,
    /// RGBA8: tint multiplied by directional shade and ambient occlusion.
    pub color: u32,
}
/// `v.round().clamp(0.0, 65535.0) as u16`, without the `roundf` call x86-64's
/// baseline instruction set makes of `f32::round`: clamped first (the same
/// result), the fraction is exact below 2^23, and every float above is whole.
#[inline]
fn round_to_u16(v: f32) -> u16 {
    crate::fast_round::round_f32_to_u16(v)
}
/// Fixed-point steps per unit of `TerrainVertex` UVs, which span `[0, 2)`.
pub const UV_STEPS: f32 = 32768.0;
/// A model quad's own UVs in `TerrainVertex` fixed point, the packing
/// `TerrainVertex::new` does, baked once per face (`BakedFace::uv_fixed`).
pub(crate) fn baked_uv(uv: [[f32; 2]; 4]) -> [[u16; 2]; 4] {
    uv.map(|uv| uv.map(|v| round_to_u16(v * UV_STEPS)))
}
/// Fixed-point steps per block of distant-terrain UVs (`TerrainVertex::tiled`),
/// which span `[0, 2048)`: merged faces repeat their sprite once per block.
pub const TILED_UV_STEPS: f32 = 32.0;
impl TerrainVertex {
    pub fn new(pos: [f32; 3], uv: [f32; 2], layer: u16, color: u32, light: u16) -> Self {
        Self {
            pos,
            uv: uv.map(|v| round_to_u16(v * UV_STEPS)),
            layer,
            light,
            color,
        }
    }
    /// A vertex whose UV is already in `UV_STEPS` fixed point (a model face's
    /// own UVs, baked in `BakedFace::uv_fixed`).
    pub(crate) fn packed_uv(
        pos: [f32; 3],
        uv: [u16; 2],
        layer: u16,
        color: u32,
        light: u16,
    ) -> Self {
        Self {
            pos,
            uv,
            layer,
            light,
            color,
        }
    }
    /// A vertex of a merged distant-terrain face, its UV in blocks from the
    /// face's corner. Drawn with an instance UV scale of `1 / TILED_UV_STEPS`.
    pub fn tiled(pos: [f32; 3], uv: [f32; 2], layer: u16, color: u32, light: u16) -> Self {
        Self {
            pos,
            uv: uv.map(|v| round_to_u16(v * TILED_UV_STEPS)),
            layer,
            light,
            color,
        }
    }
    /// The UV the GPU samples.
    pub fn uv(&self) -> [f32; 2] {
        self.uv.map(|v| f32::from(v) / UV_STEPS)
    }
}

/// A shader terrain quad's unmodified source state and owning section cell. Two words
/// per quad, kept beside (not in) the native 24-byte vertex format. Word 1 has cell XYZ
/// in three nibbles, a fluid flag, a valid flag, then the emitted light (0..15).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TerrainSource {
    state: u32,
    cell: u32,
}
impl TerrainSource {
    /// The same model/fluid pair lookup as the pack's storage shader, when the
    /// device needs the resolved material in a vertex attribute instead.
    pub(crate) fn material(self, ids: &[i32]) -> (i32, u32) {
        let fluid = ((self.cell >> 12) & 1) as usize;
        let id = ids
            .as_chunks::<2>()
            .0
            .get(self.state as usize)
            .filter(|_| self.cell & (1 << 13) != 0)
            .map_or(-1, |pair| pair[fluid]);
        (id, self.cell)
    }
    pub(crate) fn new(state: u32, pos: [i32; 3], emission: u8, fluid: bool) -> Self {
        debug_assert!(pos.iter().all(|&v| (0..16).contains(&v)));
        Self {
            state,
            cell: pos[0] as u32
                | (pos[1] as u32) << 4
                | (pos[2] as u32) << 8
                | u32::from(fluid) << 12
                | 1 << 13
                | u32::from(emission.min(15)) << 14,
        }
    }
}

/// What a shader pack's terrain inputs need beside the vertex, whose colour holds vanilla's
/// product of them: one per quad while the running pack takes them (`Mesher::looks`), and in the
/// arena either one per slot (a compact record's, or each of a quad's four vertices) or
/// shared by narrow records (`narrow::with_looks`).
///
/// - word 0: the tint (0xBBGGRR, as the vertex colour holds it), bits 24..27 the face's shade
///   (`SHADES`' index + 1; 0: no look), bits 27..30 the face (`Direction` order),
///   bits 30..32 the source-verified centre selector (0 unavailable, 1 positive, 2 negative);
/// - word 1: each corner's ambient occlusion before the shade (`floor(ao * 255)`), corner 0 low.
///
/// The light level the surface gives off is the vertex's (`giving_off`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct QuadLook(pub [u32; 2]);
/// The directional shades a face can have, by `QuadLook`'s code 1..5.
/// (A fluid's side takes the top's shade times its own: 0.72 and 0.54 under Nether shading.)
pub const SHADES: [f32; 7] = [0.5, 0.6, 0.8, 0.9, 1.0, 0.72, 0.54];
impl QuadLook {
    /// The shader can recover the cell from a face centre only if the mesher verified
    /// it against the actual source. Bias towards either side of a boundary, leaving
    /// a 1/64 block margin for packed positions and different summation orders.
    fn owner_tag(quad: &[TerrainVertex; 4], cell: [i32; 3]) -> u32 {
        let [a, b, c, d] = quad.each_ref().map(|v| glam::Vec3A::from_array(v.pos));
        let midpoint = (a + b + c + d) * 0.25;
        let delta = midpoint - glam::Vec3A::from_array(cell.map(|n| n as f32)) - 0.5;
        if (delta + 0.03125).abs().max_element() < 0.484375 {
            1
        } else if (delta - 0.03125).abs().max_element() < 0.484375 {
            2
        } else {
            0
        }
    }

    /// `tint` as 0xRRGGBB, `shade` one of `SHADES` (another reads as 1), `ao` each corner's
    /// brightness 0..1.
    pub(crate) fn new(tint: u32, shade: f32, face: u32, ao: [f32; 4]) -> Self {
        let code = SHADES
            .iter()
            .position(|&s| (s - shade).abs() < 1e-4)
            .map_or(5, |i| i as u32 + 1);
        let rgb = (tint >> 16 & 255) | (tint & 0xFF00) | (tint & 255) << 16;
        let ao = ao
            .iter()
            .enumerate()
            .map(|(i, &b)| (lighting::gray(b).clamp(0, 255) as u32) << (8 * i))
            .sum();
        Self([rgb | code << 24 | (face & 7) << 27, ao])
    }
    /// This quad's look on a piece of it whose corners are at `(s, t)` of the quad (`bilinear`).
    fn piece(self, at: [(f32, f32); 4]) -> Self {
        let ao = |i: usize| (self.0[1] >> (8 * i) & 255) as f32;
        let corners = at.map(|(s, t)| {
            let w = bilinear_weights(s, t);
            crate::fast_round::round_f32_to_u32((0..4).map(|i| w[i] * ao(i)).sum::<f32>())
        });
        let ao = corners
            .iter()
            .enumerate()
            .map(|(i, &a)| a.min(255) << (8 * i));
        Self([self.0[0], ao.sum()])
    }
    /// The same look with another tint (0xRRGGBB): an overlay's.
    fn tinted(self, tint: u32) -> Self {
        let rgb = (tint >> 16 & 255) | (tint & 0xFF00) | (tint & 255) << 16;
        Self([self.0[0] & !0xFF_FFFF | rgb, self.0[1]])
    }
}

/// Set on a terrain vertex's sprite layer when its texture alpha must be ignored.
pub const OPAQUE_LAYER: u16 = 1 << 15;
/// `TerrainVertex::color`'s alpha byte, stored inverted so the usual 0xFF means nothing: bits
/// 0..2 (`TIER_BITS`) 7 minus how brightly the face shines in HDR output (`gfx/hdr.rs`), the
/// tier plus 4 for one that shines all over (`WHOLE`); bit 3 (`FLUID_BIT`) clear on a fluid
/// quad; bits 4..7 (`LEVEL_BITS`) 15 minus the light level the surface gives off
/// (`MaterialInput.emission`). The shaders take the vertex alpha for none of its colour, so
/// all three travel to the HDR marks and the material stage untouched.
pub const TIER_BITS: u32 = 0x0700_0000;
pub const FLUID_BIT: u32 = 0x0800_0000;
pub const LEVEL_BITS: u32 = 0xF000_0000;
/// HDR tiers, by the kind of light rather than its level: a candle's flame is as bright as
/// a torch's, it only lights less around it. 0 stays as in SDR.
pub const LOW: u8 = 1;
pub const INCANDESCENT: u8 = 2;
pub const BRIGHT: u8 = 3;
/// The sun and lightning.
pub const VERY_BRIGHT: u8 = 4;
/// Added to a tier: the light source shines all over (a froglight), not only where its
/// sprite is brightest (a torch's flame, not its handle). See `gfx/hdr.rs` `Masks`.
pub const WHOLE: u8 = 8;
/// `color` marked as shining at `tier` (0 to `VERY_BRIGHT`, plus `WHOLE` below it), on a quad
/// that isn't a fluid's (`as_fluid` marks one after).
pub fn emitting(color: u32, tier: u8) -> u32 {
    let base = (tier & !WHOLE).min(VERY_BRIGHT);
    let code = if base > 0 && tier & WHOLE != 0 {
        base + 4
    } else {
        base
    };
    // Terrain has three bits for it: `VERY_BRIGHT` all over is the sun's, never a block's.
    debug_assert!(code < 8, "tier {tier} doesn't fit a terrain vertex");
    color & !(TIER_BITS | FLUID_BIT) | u32::from(15 - code) << 24
}
/// `color` marked as giving off light `level` (0..15).
pub fn giving_off(color: u32, level: u8) -> u32 {
    color & !LEVEL_BITS | u32::from(15 - level.min(15)) << 28
}
/// `color` marked as a fluid quad's (`FLUID_BIT`).
pub fn as_fluid(color: u32) -> u32 {
    color & !FLUID_BIT
}
/// `color` as a `shaders/` pack takes it (`Mesher::shader_pack`): the alpha byte as it was before
/// the light level and the fluid flag were in it, since that path reads the HDR tier from its low
/// four bits and, with `separateAo`, a far tile's whole byte as occlusion. The low nibble is
/// `emitting`'s; the high one 0xF, or on a fluid quad of face `fluid_face` (`Direction` as
/// usize) 8 plus that face.
pub fn for_shaders_format(color: u32, fluid_face: Option<usize>) -> u32 {
    let color = color | FLUID_BIT;
    match fluid_face {
        None => color | LEVEL_BITS,
        Some(face) => {
            debug_assert!(face < 6);
            color & !LEVEL_BITS | (8 | face as u32) << 28
        }
    }
}
/// The HDR tier of block `name` (no namespace), which emits light `level`.
pub fn hdr_tier(name: &str, level: u8) -> u8 {
    match name {
        _ if level == 0 => 0,
        "glowstone"
        | "soul_lantern"
        | "soul_torch"
        | "soul_wall_torch"
        | "beacon"
        | "end_rod"
        | "furnace"
        | "redstone_lamp"
        | "brewing_stand"
        | "enchanting_table"
        | "medium_amethyst_bud"
        | "small_amethyst_bud" => BRIGHT,
        "campfire" | "soul_campfire" | "soul_fire" | "lava_cauldron" | "crying_obsidian"
        | "amethyst_cluster" | "large_amethyst_bud" => BRIGHT | WHOLE,
        "torch" | "wall_torch" | "lantern" | "sea_lantern" => INCANDESCENT,
        "fire" | "lava" => INCANDESCENT | WHOLE,
        // Glowing at every charge, not only the brighter ones.
        "respawn_anchor" => INCANDESCENT,
        "ochre_froglight" | "verdant_froglight" | "pearlescent_froglight" | "jack_o_lantern" => {
            LOW | WHOLE
        }
        "redstone_torch" | "redstone_wall_torch" | "magma_block" | "shroomlight" => LOW,
        // Its flame is a particle; the cake's frosting must not shine in daylight.
        _ if name.ends_with("candle_cake") => 0,
        _ if name.ends_with("candle") => LOW,
        // One tier at every oxidation stage, waxed or not.
        _ if name.ends_with("copper_bulb") => LOW,
        // A faint glow in the dark, as in SDR.
        "glow_lichen" | "sea_pickle" | "brown_mushroom" | "dragon_egg" | "end_portal_frame"
        | "ender_chest" => 0,
        _ if level >= 10 => INCANDESCENT,
        _ => LOW,
    }
}
