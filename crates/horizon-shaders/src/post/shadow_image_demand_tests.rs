use super::*;

fn check_image_demand(line: bool) {
    for (name, demand) in [
        ("shadowcolorimg0", true),
        ("shadowcolorimg1", true),
        ("colorimg2", false),
        ("shadowcolorimg2", false),
    ] {
        for (properties, enabled) in [("", demand), ("shadow.enabled=false", false)] {
            let stage = if line {
                ""
            } else {
                "layout(local_size_x=1) in;\n"
            };
            let output = if line {
                "gl_FragData[0]=vec4(0.5);"
            } else {
                ""
            };
            let shader = format!(
                "#version 430\n{stage}layout(rgba8) writeonly uniform image2D {name};\nvoid main() {{ imageStore({name},ivec2(0),vec4(0.25)); {output} }}"
            );
            let mut files = vec![("shaders/shaders.properties", properties)];
            if line {
                files.push((
                    "shaders/gbuffers_line.vsh",
                    "#version 430\nvoid main() { gl_Position=vec4(0,0,0,1); }",
                ));
                files.push(("shaders/gbuffers_line.fsh", shader.as_str()));
            } else {
                files.push(("shaders/prepare.csh", shader.as_str()));
            }
            let pack =
                Pack::from_zip_bytes("original-shadow-demand", crate::pack::tests::zip(&files))
                    .unwrap();
            let mut macros = Macros::standard();
            let (properties, _) = crate::read_properties(&pack, &mut macros);
            let inputs = GameInputs {
                lines: line.then(GbuffersInputs::default),
                ..Default::default()
            };
            let post = load_post(&pack, "", &properties, &macros, &inputs);
            assert_eq!(
                post.programs.len(),
                usize::from(!line),
                "line={line}, {name}: {:?}",
                post.notes
            );
            assert_eq!(post.lines.is_some(), line, "{name}: {:?}", post.notes);
            assert_eq!(
                post.shadow_pass, enabled,
                "line={line}, {name}: {:?}",
                post.notes
            );
        }
    }
}

#[test]
fn shadow_images_request_shadow_buffers_without_a_sampler_and_respect_disable() {
    check_image_demand(false);
}

#[test]
fn line_images_request_shadow_buffers_and_respect_disable() {
    check_image_demand(true);
}
