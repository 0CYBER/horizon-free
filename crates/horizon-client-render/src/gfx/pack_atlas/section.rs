//! Inputs of a classic pack's terrain and shadow programs. The native terrain layouts
//! never include the extra stream, even on a device without vertex storage.
use crate::mesher::{TerrainSource, TerrainVertex};
use glam::{Vec2, Vec3};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::gfx) enum TerrainInput {
    Flat,
    Section,
    Attributes,
}

impl TerrainInput {
    pub fn buffers(self) -> &'static [Option<wgpu::VertexBufferLayout<'static>>] {
        const ORIGIN: wgpu::VertexBufferLayout = wgpu::VertexBufferLayout {
            array_stride: 16,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![5 => Float32x4],
        };
        const SECTION: &[Option<wgpu::VertexBufferLayout>] = &[None, Some(ORIGIN)];
        const ATTRIBUTES: &[Option<wgpu::VertexBufferLayout>] = &[
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<TerrainVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &crate::gfx::TERRAIN_ATTRIBUTES,
            }),
            Some(ORIGIN),
            Some(wgpu::VertexBufferLayout {
                array_stride: Face::STRIDE,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![6 => Snorm16x4, 7 => Snorm16x2, 8 => Uint16x2, 9 => Uint32x2],
            }),
        ];
        match self {
            Self::Flat => &[],
            Self::Section => SECTION,
            Self::Attributes => ATTRIBUTES,
        }
    }

    pub fn can_pull(adapter: &wgpu::Adapter, device: &wgpu::Device) -> bool {
        let limits = device.limits();
        adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::VERTEX_STORAGE)
            && limits.max_storage_buffers_per_shader_stage >= 3
            // Unlike flat-list compute, indexed draws don't need a full-sized index
            // page in storage. Arena::with_usage caps vertex pages to the binding.
            && limits.max_storage_buffer_binding_size >= wgpu::Limits::default().max_storage_buffer_binding_size
            && !std::env::var("HORIZON_SHADER_PACK_WITHOUT").unwrap_or_default()
                .split(',').any(|w| w.trim() == "vertex-storage")
    }

    /// Set 4 is the *whole* pack buffer layout whenever a translated program uses any
    /// of its bindings. Only terrain programs share a pipeline layout with set 3.
    pub fn fits(post: &horizon_shaders::Post, limit: u32) -> bool {
        post.buffer_objects.len() + 3 <= limit as usize
            || ![
                &post.terrain,
                &post.terrain_cutout,
                &post.water,
                &post.shadow,
                &post.shadow_plain,
                &post.shadow_cutout,
                &post.shadow_water,
                &post.shadow_water_plain,
            ]
            .into_iter()
            .flatten()
            .filter_map(|p| p.program.as_ref())
            .any(|p| !p.interface.buffers.is_empty())
    }
}

/// One extra stream *instead of* the storage source buffer. Six signed-normalized
/// components, two fixed-point UV sums and the resolved source. The unused high bits
/// of the cell hold the tangent sign and bits 16..17 of each sum (4 * 32768 max).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(in crate::gfx) struct Face {
    normal: [i16; 3],
    tangent: [i16; 3],
    midpoint: [u16; 2],
    material: i32,
    cell: u32,
}

impl Face {
    pub const STRIDE: u64 = size_of::<Self>() as u64;

    pub fn upload(
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::Buffer,
        start: u64,
        vertices: &[TerrainVertex],
        sources: &[TerrainSource],
        ids: &[i32],
        steps: u16,
    ) {
        let bytes = vertices.len() as u64 * Self::STRIDE;
        uploads.write_buffer(encoder, target, start * Self::STRIDE, bytes, |mut view| {
            for (i, quad) in vertices.as_chunks::<4>().0.iter().enumerate() {
                let source = sources.get(i).copied().unwrap_or_default();
                let face = Self::new(quad, source, ids, steps);
                let offset = i * size_of::<[Self; 4]>();
                view.slice(offset..offset + size_of::<[Self; 4]>())
                    .copy_from_slice(bytemuck::bytes_of(&[face; 4]));
            }
        });
    }

    /// `FACE` on the CPU, once per quad after the mesher has sorted and split it.
    pub fn new(quad: &[TerrainVertex; 4], source: TerrainSource, ids: &[i32], steps: u16) -> Self {
        let uv = |i: usize| Vec2::from(quad[i].uv.map(f32::from));
        let pos = |i: usize| Vec3::from(quad[i].pos);
        let (e1, e2) = (pos(1) - pos(0), pos(2) - pos(0));
        let n = e1.cross(e2);
        let (mut normal, mut tangent, mut negative) = (Vec3::Y, Vec3::X, false);
        if n.length_squared() > 1e-12 {
            normal = n.normalize();
            let (d1, d2) = (uv(1) - uv(0), uv(2) - uv(0));
            let det = d1.perp_dot(d2);
            let t = (e1 * d2.y - e2 * d1.y) * det.signum();
            if det != 0.0 && t.length_squared() > 1e-12 {
                tangent = (t - normal * normal.dot(t)).normalize();
                let b = (e2 * d1.x - e1 * d2.x) * det.signum();
                negative = tangent.cross(normal).dot(b) < 0.0;
            }
        }
        let snorm = |v: Vec3| v.to_array().map(|f| (f * 32767.0).round() as i16);
        let [u, v] = [0, 1].map(|i| {
            quad.iter()
                .map(|p| u32::from(p.uv[i].min(steps)))
                .sum::<u32>()
        });
        let (material, cell) = source.material(ids);
        Self {
            normal: snorm(normal),
            tangent: snorm(tangent),
            midpoint: [u as u16, v as u16],
            material,
            cell: cell | ((u >> 16) << 18) | ((v >> 16) << 20) | (u32::from(negative) << 22),
        }
    }
}

#[test]
fn shared_pack_buffers_must_fit_beside_the_section_page() {
    use horizon_shaders::{GameInputs, Macros, Pack, Properties, load_post};
    let root = tempfile::tempdir().unwrap();
    let shaders = root.path().join("shaders");
    std::fs::create_dir(&shaders).unwrap();
    std::fs::write(
        shaders.join("gbuffers_terrain.vsh"),
        "#version 430\nvoid main(){ gl_Position = ftransform(); }\n",
    )
    .unwrap();
    std::fs::write(shaders.join("gbuffers_terrain.fsh"),
        "#version 430\nlayout(std430, binding=0) buffer Colors { vec4 value; } colors;\nvoid main(){ gl_FragData[0]=colors.value; }\n").unwrap();
    let pack = Pack::open(root.path()).unwrap();
    let macros = Macros::standard();
    let properties = Properties::parse("bufferObject.0=16\nbufferObject.1=16\n", &macros);
    let inputs = GameInputs {
        terrain: Some(Default::default()),
        ..Default::default()
    };
    let post = load_post(&pack, "", &properties, &macros, &inputs);
    assert!(
        !TerrainInput::fits(&post, 4),
        "even the unused second binding takes a slot: {:?}",
        post.notes
    );
    assert!(TerrainInput::fits(&post, 5));
}
