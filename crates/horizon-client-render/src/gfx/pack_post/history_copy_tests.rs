//! The frame begins on A, not on the destination of the first ordinary write (B).
use super::*;

#[derive(Clone, Copy, Debug)]
enum Case {
    Replace,
    BothSides,
    Read,
    EarlierRead,
    Clear,
    Forced,
    Cancelled,
    Kept,
    Pre,
    MixedSizes,
    Discard,
    Blend,
    Scale,
    Vertex,
    Clipped,
}

/// The green channel exposes A: the last write adds 1/8 to the current main. Normally
/// the first two passes replace B then A, but a flip, a skipped pass or a partial second
/// write can leave some or all of A's old pixels observable. All cases finish on B at 16x16.
fn history_pack(case: Case) -> Post {
    use Case::*;
    const SEED: &str = "#version 120\n/* RENDERTARGETS:2 */\nvarying vec2 uv;\n\
        void main(){gl_FragData[0]=vec4(uv.x,0.25,uv.y,1);}";
    const STEP: &str = "#version 120\n/* RENDERTARGETS:2 */\nvarying vec2 uv;\nuniform sampler2D colortex2;\n\
        void main(){gl_FragData[0]=vec4(uv.x,0.125+texture2D(colortex2,uv).g,uv.y,1);}";
    let vertex = match case {
        Vertex => STD_VSH.replace(
            "ftransform();",
            "ftransform(); gl_Position.x=gl_Position.x*0.5+0.5;",
        ),
        Clipped => STD_VSH.replace("ftransform();", "ftransform(); gl_Position.z=2.0;"),
        _ => STD_VSH.to_owned(),
    };
    let props = match case {
        Forced => "flip.composite1.colortex2=true\n",
        Cancelled => "flip.composite.colortex2=true\n",
        Kept => "flip.composite.colortex2=false\n",
        Pre => "flip.composite_pre.colortex2=true\n",
        MixedSizes => "size.buffer.colortex3=8 8\n",
        Blend => "blend.composite1=ONE ONE ONE ONE\n",
        Scale => "scale.composite1=0.5 0.5 0.0\n",
        _ => "",
    };
    let mut files = Vec::new();
    match case {
        Read | Clear => {}
        EarlierRead => files.extend([
            ("deferred.vsh", STD_VSH),
            (
                "deferred.fsh",
                "#version 330 compatibility\n/* RENDERTARGETS:3 */\nuniform sampler2D colortex2;\n\
                 const bool colortex2MipmapEnabled=true;\n\
                 void main(){gl_FragData[0]=textureLod(colortex2,vec2(0.5),1.0);}",
            ),
        ]),
        Pre => files.extend([("deferred.vsh", STD_VSH), ("deferred.fsh", SEED)]),
        MixedSizes => files.extend([
            ("composite.vsh", STD_VSH),
            ("composite.fsh", "#version 120\n/* RENDERTARGETS:2,3 */\nvoid main(){gl_FragData[0]=vec4(0.25);gl_FragData[1]=vec4(1);}"),
        ]),
        _ => files.extend([("composite.vsh", STD_VSH), ("composite.fsh", SEED)]),
    }
    let second = match case {
        Forced => Some("#version 120\n/* RENDERTARGETS:3 */\nvoid main(){gl_FragData[0]=vec4(0);}"),
        Discard => Some(
            "#version 120\n/* RENDERTARGETS:2 */\nvarying vec2 uv;\nvoid main(){if(uv.x<0.5)discard;gl_FragData[0]=vec4(0.125);}",
        ),
        BothSides | Blend | Vertex | Clipped | Scale => {
            Some("#version 120\n/* RENDERTARGETS:2 */\nvoid main(){gl_FragData[0]=vec4(0.125);}")
        }
        _ => None,
    };
    if let Some(second) = second {
        files.extend([
            ("composite1.vsh", vertex.as_str()),
            ("composite1.fsh", second),
        ]);
    }
    let from_earlier = matches!(case, EarlierRead).then(|| STEP.replace("colortex2", "colortex3"));
    if !matches!(case, Replace) {
        files.extend([
            ("composite2.vsh", STD_VSH),
            ("composite2.fsh", from_earlier.as_deref().unwrap_or(STEP)),
        ]);
    }
    let screen = format!(
        "#version 120\n/*\nconst int colortex2Format=RGBA16F;\n*/\n\
         const bool colortex2Clear={};\nconst vec4 colortex2ClearColor=vec4(0,0.5,0,1);\n\
         uniform sampler2D colortex2;\nvarying vec2 uv;\nvoid main(){{gl_FragColor=texture2D(colortex2,uv);}}",
        matches!(case, Clear)
    );
    files.extend([("final.vsh", STD_VSH), ("final.fsh", screen.as_str())]);
    load_post_pack(&files, props)
}

#[test]
fn history_is_copied_only_when_the_previous_main_can_be_observed() {
    use Case::*;
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    for case in [
        Replace,
        BothSides,
        Read,
        EarlierRead,
        Clear,
        Forced,
        Cancelled,
        Kept,
        Pre,
        MixedSizes,
        Discard,
        Blend,
        Scale,
        Vertex,
        Clipped,
    ] {
        let mut post = gpu.build(history_pack(case));
        for frame in 1..=4 {
            let pixels = gpu.render(&mut post, [16, 16]);
            let copy = frame > 1 && !matches!(case, Replace | BothSides | Clear);
            assert_eq!(
                post.recorded_history_copies,
                if copy { 1 << 2 } else { 0 },
                "{case:?} frame {frame}"
            );
            for (i, pixel) in pixels.iter().enumerate() {
                let (x, y) = (i % 16, i / 16);
                let eighths = match case {
                    Replace | BothSides => 2,
                    Clear => 5,
                    Blend => 2 * frame,
                    Discard | Vertex if x >= 8 => 2,
                    Scale if x >= 8 && y >= 8 => 2,
                    _ => frame,
                };
                let expected = (eighths as f32 * 255.0 / 8.0).round() as u8;
                assert!(
                    pixel[1].abs_diff(expected) <= 1,
                    "{case:?} frame {frame} ({x},{y}): {pixel:?}, expected green {expected}"
                );
            }
        }
    }
}

/// Compute reads two histories before the draw replaces them. A third output of the
/// same draw has no dependency on its own history and needs no copy.
#[test]
fn compute_sampler_and_image_reads_keep_history_per_attachment() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    if !Gpu::of(&gpu.adapter, gpu.device.features()).compute {
        return;
    }
    for stage in ["begin.csh", "composite.csh"] {
        let files = [
            (
                stage,
                "#version 430\nlayout(local_size_x=1) in;\nconst ivec3 workGroups=ivec3(1);\n\
                 uniform sampler2D colortex2;\nlayout(rgba8) readonly uniform image2D colorimg4;\n\
                 layout(rgba8) writeonly uniform image2D colorimg3;\n\
                 void main(){ivec2 p=ivec2(0);imageStore(colorimg3,p,vec4(\
                 texelFetch(colortex2,p,0).r,imageLoad(colorimg4,p).g,0,1));}",
            ),
            ("composite.vsh", STD_VSH),
            (
                "composite.fsh",
                "#version 330 compatibility\n/* RENDERTARGETS:2,4,5 */\n\
                 const bool colortex2Clear=false;\nconst bool colortex4Clear=false;\n\
                 const bool colortex5Clear=false;\nuniform sampler2D colortex3;\n\
                 void main(){vec4 c=texelFetch(colortex3,ivec2(0),0);\
                 gl_FragData[0]=vec4(c.r+0.125);gl_FragData[1]=vec4(c.g+0.25);\
                 gl_FragData[2]=vec4(0.75);}",
            ),
            ("final.vsh", STD_VSH),
            (
                "final.fsh",
                "#version 120\nuniform sampler2D colortex2;\nuniform sampler2D colortex4;\n\
                 uniform sampler2D colortex5;\nvarying vec2 uv;\n\
                 void main(){gl_FragColor=vec4(texture2D(colortex2,uv).r,\
                 texture2D(colortex4,uv).g,texture2D(colortex5,uv).b,1);}",
            ),
        ];
        let mut post = build_pack(&gpu, &files, "");
        for frame in 1..=3 {
            let pixels = gpu.render(&mut post, [8, 8]);
            assert_pixels_close(&pixels, |_, _| [32 * frame, 64 * frame, 191, 255], stage);
            assert_eq!(
                post.recorded_history_copies,
                if frame == 1 { 0 } else { (1 << 2) | (1 << 4) },
                "{stage} frame {frame}"
            );
        }
    }
}

/// Terrain reads A through a sampler alias. A full-screen composite later writes B,
/// but must not hide that read even when the draw is culled on some frames.
#[test]
fn terrain_observes_history_before_the_first_post_write() {
    use wgpu::util::DeviceExt;

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let files = [
        (
            "gbuffers_terrain.vsh",
            "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}",
        ),
        (
            "gbuffers_terrain.fsh",
            "#version 120\n/* RENDERTARGETS:3 */\nuniform sampler2D gaux1;\n\
             void main(){gl_FragData[0]=vec4(0.25,texture2D(gaux1,vec2(0.5)).g,0,1);}",
        ),
        ("composite.vsh", STD_VSH),
        (
            "composite.fsh",
            "#version 120\n/* RENDERTARGETS:4 */\nconst bool colortex4Clear=false;\n\
             void main(){gl_FragData[0]=vec4(0.5);}",
        ),
        ("final.vsh", STD_VSH),
        (
            "final.fsh",
            "#version 120\nuniform sampler2D colortex3;\nvarying vec2 uv;\n\
             void main(){gl_FragColor=vec4(texture2D(colortex3,uv).rgb,1);}",
        ),
    ];
    let inputs = horizon_shaders::GameInputs {
        terrain: Some(horizon_shaders::GbuffersInputs {
            declarations: "layout(location=0)in vec3 fixture_position;\n".into(),
            body: "hz_Vertex=vec4(fixture_position,1.0);\n".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    const ATTRS: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0=>Float32x3];
    let layout = [Some(wgpu::VertexBufferLayout {
        array_stride: 12,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let mut post = gpu.build_with_terrain(
        load_with_inputs(&files, "", &inputs),
        Some(Geometry {
            buffers: &layout,
            table: None,
            depth_write: true,
            atlas: None,
            material_maps: false,
            ids: None,
            cull: true,
        }),
    );
    assert!(post.has_terrain(), "{:?}", post.notes);
    // Opposite windings of one covering triangle. Only the front face survives culling.
    let vertices = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&[
                [-1.0f32, -1.0, 0.0],
                [3.0, -1.0, 0.0],
                [-1.0, 3.0, 0.0],
                [-1.0, -1.0, 0.0],
                [-1.0, 3.0, 0.0],
                [3.0, -1.0, 0.0],
            ]),
            usage: wgpu::BufferUsages::VERTEX,
        });
    for draw in [false, true] {
        let pixels = gpu.render_with_terrain(&mut post, [16, 16], &mut |rp, list, _, _, _| {
            if draw && list == TerrainList::Solid {
                rp.set_vertex_buffer(0, vertices.slice(..));
                rp.draw(0..6, 0..1);
            }
        });
        let expected = if draw {
            [64, 128, 0, 255]
        } else {
            [0, 0, 0, 255]
        };
        assert_eq!(post.recorded_history_copies, if draw { 1 << 4 } else { 0 });
        assert_pixels_close(&pixels, |_, _| expected, "terrain");
    }
}
