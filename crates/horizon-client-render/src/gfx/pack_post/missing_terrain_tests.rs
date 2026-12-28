//! A pack with no program for terrain leaves it to the game: Iris 1.12.5 drew solid,
//! translucent and Nether-folder terrain with probe packs of ours having only `final` or
//! `composite`. The programs here are original and cut down.
use super::destination_tests::Fixture;
use super::*;
use crate::gfx::pack_terrain_draws;
use std::io::{Cursor, Write};

const VERTEX: &str = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
const WHITE: &str =
    "#version 120\n/* DRAWBUFFERS:0 */\nvoid main() { gl_FragData[0] = vec4(1.0); }\n";

/// A pack with `programs` (each drawing white into colortex0), built as the game builds it, with
/// terrain geometry to draw: whether it has a program for solid and for translucent terrain.
fn has_programs(programs: &[&str]) -> Option<(bool, bool)> {
    let gpu = Fixture::new()?;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for name in programs {
        for (ext, source) in [("vsh", VERTEX), ("fsh", WHITE)] {
            zip.start_file(
                format!("shaders/{name}.{ext}"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(source.as_bytes()).unwrap();
        }
    }
    let pack = horizon_shaders::Pack::from_zip_bytes(
        "missing-terrain",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let mut macros = horizon_shaders::Macros::standard();
    let (properties, _) = horizon_shaders::read_properties(&pack, &mut macros);
    let inputs = horizon_shaders::GameInputs {
        terrain: Some(horizon_shaders::GbuffersInputs {
            declarations: "layout(location=0)in vec3 fixture_position;\n".into(),
            body: "hz_Vertex=vec4(fixture_position,1.0);\n".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let post = horizon_shaders::load_post(&pack, "", &properties, &macros, &inputs);
    const ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];
    let buffers = [Some(wgpu::VertexBufferLayout {
        array_stride: 12,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRIBUTES,
    })];
    let post = gpu.build_with_terrain(
        post,
        Some(Geometry {
            buffers: &buffers,
            table: None,
            depth_write: true,
            atlas: None,
            material_maps: false,
            ids: None,
            cull: false,
        }),
    );
    Some((post.has_terrain(), post.has_water()))
}

#[test]
fn a_pack_draws_only_the_terrain_it_has_a_program_for() {
    let _gpu = crate::gfx::test_gpu::lock();
    for (programs, expected) in [
        (&["composite"][..], (false, false)),
        (&["gbuffers_terrain", "gbuffers_water"], (true, true)),
        // Iris 1.12.5 draws water with this and solid terrain itself.
        (&["gbuffers_water"], (false, true)),
    ] {
        let Some(has) = has_programs(programs) else {
            return;
        };
        assert_eq!(has, expected, "{programs:?}: programs");
        assert_eq!(
            pack_terrain_draws(true, has),
            expected,
            "{programs:?}: drawn"
        );
        assert_eq!(
            pack_terrain_draws(false, has),
            (false, false),
            "{programs:?}"
        );
    }
}
