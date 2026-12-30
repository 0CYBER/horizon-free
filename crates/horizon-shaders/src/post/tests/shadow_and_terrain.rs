/// The shadow pass runs when a program reads a shadow buffer or `shadow.enabled` says so;
/// then `shadow`, `shadow_water` and the `shadowcomp` series load, writing shadowcolor0/1.
#[test]
#[ignore = "daily"]
fn shadow_programs_load_when_a_shadow_buffer_is_read() {
    let reads = "#version 120\nuniform sampler2D shadowtex0;\nvarying vec2 uv;\n\
                     void main() { gl_FragColor = texture2D(shadowtex0, uv); }\n";
    let shadow = "#version 120\nvarying vec2 uv;\nvoid main() {\n/* RENDERTARGETS: 1,0,4 */\n\
                      gl_FragData[0] = vec4(1.0); gl_FragData[1] = vec4(0.5); gl_FragData[2] = vec4(0.0);\n}\n";
    let files = [
        ("shaders/composite.vsh", VSH),
        ("shaders/composite.fsh", reads),
        ("shaders/shadow.vsh", VSH),
        ("shaders/shadow.fsh", shadow),
        ("shaders/shadowcomp1.vsh", VSH),
        ("shaders/shadowcomp1.fsh", FSH),
        ("shaders/shadow_block.vsh", VSH),
        ("shaders/shadow_block.fsh", FSH),
    ];
    let pack = Pack::from_zip_bytes("t", zip(&files)).unwrap();
    let inputs = shadow_inputs();
    let load = |properties: &str| {
        let properties = Properties::parse(properties, &Macros::default());
        load_post(&pack, "", &properties, &Macros::standard(), &inputs)
    };
    let post = load("");
    assert!(post.shadow_pass);
    let shadow = post.shadow.as_ref().expect("shadow");
    assert_eq!(
        (shadow.group, &shadow.buffers[..]),
        (Group::Shadow, &[1, 0][..])
    );
    // shadow_water falls back to shadow.
    assert_eq!(
        post.shadow_water.as_ref().map(|p| p.name.as_str()),
        Some("shadow")
    );
    // ...with the boats' water patches, and once more without them.
    assert_eq!(
        post.shadow_water_plain.as_ref().map(|p| p.name.as_str()),
        Some("shadow")
    );
    // Entities fall back to shadow; block entities have their own program.
    let name = |p: &Option<PostProgram>| p.as_ref().map(|p| p.name.clone());
    assert_eq!(
        (name(&post.shadow_entities), name(&post.shadow_block)),
        (Some("shadow".into()), Some("shadow_block".into()))
    );
    let off = load("shadowEntities=false\nshadowBlockEntities = false");
    assert!(off.shadow.is_some() && off.shadow_entities.is_none() && off.shadow_block.is_none());
    // shadowPlayer and shadowLightBlockEntities keep a part of each.
    let some = load(
        "shadowEntities=false\nshadowPlayer=true\nshadowBlockEntities=false\nshadowLightBlockEntities=true",
    );
    assert!(some.shadow_entities.is_some() && some.shadow_only_player);
    assert!(some.shadow_block.is_some() && some.shadow_only_lit_blocks);
    assert!(!post.shadow_only_player && !post.shadow_only_lit_blocks);
    let comp: Vec<_> = post
        .shadow_comp
        .iter()
        .map(|p| (p.name.as_str(), p.group))
        .collect();
    assert_eq!(comp, [("shadowcomp1", Group::ShadowComp)]);
    // DRAWBUFFERS:3 names no shadowcolor buffer.
    assert!(post.shadow_comp[0].buffers.is_empty());
    let post = load("shadow.enabled = false");
    assert!(!post.shadow_pass && post.shadow.is_none() && post.shadow_comp.is_empty());
    // Nothing reads a shadow buffer.
    let pack = Pack::from_zip_bytes("t", zip(&files[2..])).unwrap();
    let none = |properties: &str| {
        let properties = Properties::parse(properties, &Macros::default());
        load_post(&pack, "", &properties, &Macros::standard(), &inputs)
    };
    assert!(!none("").shadow_pass);
    assert!(none("shadow.enabled=true").shadow.is_some());
    let post = none("shadow.enabled=true\nshadowTranslucent=false");
    assert!(post.shadow.is_some() && post.shadow_water.is_none());
}

/// A compute stage that samples a shadow buffer turns the shadow pass on as a fragment stage
/// does. Iris 1.11.7 with probe packs of ours (#10490), where nothing else read them: a
/// `prepare.csh` alone sampling shadowtex0 read the terrain's depth there (0.3956 at our noon
/// scene), a `composite.csh` beside a `composite.fsh` that reads none read the same, and a
/// `prepare.csh` sampling shadowcolor0 read what `shadow.fsh` wrote (0.251); Horizon read an
/// empty map (1.0) in all three.
#[test]
fn a_compute_stage_reading_a_shadow_buffer_turns_the_shadow_pass_on() {
    let csh = |sampler: &str| {
        format!(
            "#version 430\nlayout(local_size_x = 1) in;\nconst ivec3 workGroups = ivec3(1, 1, 1);\n\
                 uniform sampler2D {sampler};\nlayout(rgba8) writeonly uniform image2D colorimg5;\n\
                 void main() {{ imageStore(colorimg5, ivec2(0), texture({sampler}, vec2(0.5))); }}\n"
        )
    };
    let load = |files: &[(&str, &str)]| {
        let mut files = files.to_vec();
        files.extend([
            ("shaders/final.vsh", VSH),
            ("shaders/final.fsh", FSH),
            ("shaders/shadow.vsh", VSH),
            ("shaders/shadow.fsh", FSH),
        ]);
        let pack = Pack::from_zip_bytes("t", zip(&files)).unwrap();
        let properties = Properties::parse("", &Macros::default());
        load_post(
            &pack,
            "",
            &properties,
            &Macros::standard(),
            &GameInputs::default(),
        )
    };
    let prepare = csh("shadowtex0");
    let post = load(&[("shaders/prepare.csh", &prepare)]);
    assert!(
        post.programs.iter().any(|p| p.name == "prepare"),
        "{:?}",
        post.notes
    );
    assert!(post.shadow_pass, "{:?}", post.notes);
    let post = load(&[
        ("shaders/composite.vsh", VSH),
        ("shaders/composite.fsh", FSH),
        ("shaders/composite.csh", &prepare),
    ]);
    let composite = post.programs.iter().find(|p| p.name == "composite");
    assert_eq!(composite.map(|p| p.compute.len()), Some(1));
    assert!(post.shadow_pass, "{:?}", post.notes);
    let color = csh("shadowcolor0");
    assert!(load(&[("shaders/prepare.csh", &color)]).shadow_pass);
    // A compute stage that reads none leaves it off, as before.
    let colortex = csh("colortex1");
    assert!(!load(&[("shaders/prepare.csh", &colortex)]).shadow_pass);
}

/// `HIGHER_SHADOWCOLOR` (required or optional) gives the shadow programs shadowcolor2 to 7,
/// with their own settings; a directive reaches them, no directive still writes 0 and 1.
/// Without the feature, outputs stop at shadowcolor1 as before. As in Iris 1.11.7 with
/// probe packs p7951a to c (the PR has the readings).
#[test]
#[ignore = "daily"]
fn higher_shadowcolor_gives_shadow_programs_eight_buffers() {
    let shadow_vsh = "#version 120\nvoid main() {\ngl_Position = ftransform();\n}\n";
    let writes = |targets: Option<&str>| {
        let directive = targets.map_or(String::new(), |t| format!("/* RENDERTARGETS: {t} */\n"));
        format!(
            "#version 120\nconst vec4 shadowcolor5ClearColor = vec4(0.3, 0.4, 0.5, 0.6);\n\
                 /* const int shadowcolor6Format = RGBA32F; */\n{directive}void main() {{\n\
                 gl_FragData[0] = vec4(0.0625);\ngl_FragData[1] = vec4(0.125);\n\
                 gl_FragData[2] = vec4(0.1875);\ngl_FragData[3] = vec4(0.25);\n\
                 gl_FragData[4] = vec4(0.3125);\n}}\n"
        )
    };
    let shadowcomp = "#version 120\n/* RENDERTARGETS: 7 */\n\
                          void main() {\ngl_FragData[0] = vec4(0.9375);\n}\n";
    let reads = "#version 120\nuniform sampler2D shadowcolor7;\nvarying vec2 uv;\n\
                     void main() { gl_FragColor = texture2D(shadowcolor7, uv); }\n";
    let inputs = shadow_inputs();
    let load = |properties: &str, targets: Option<&str>| {
        let shadow = writes(targets);
        let pack = Pack::from_zip_bytes(
            "t",
            zip(&[
                ("shaders/shadow.vsh", shadow_vsh),
                ("shaders/shadow.fsh", &shadow),
                ("shaders/shadowcomp.vsh", VSH),
                ("shaders/shadowcomp.fsh", shadowcomp),
                ("shaders/final.vsh", VSH),
                ("shaders/final.fsh", reads),
            ]),
        )
        .unwrap();
        let properties = Properties::parse(properties, &Macros::default());
        load_post(&pack, "", &properties, &Macros::standard(), &inputs)
    };
    let buffers = |post: &Post| {
        let shadow = post.shadow.as_ref().map(|p| p.buffers.clone());
        let comp: Vec<_> = post.shadow_comp.iter().map(|p| p.buffers.clone()).collect();
        (post.shadow_colors, shadow, comp)
    };
    let required = "iris.features.required = HIGHER_SHADOWCOLOR\n";
    let post = load(required, Some("0,1,2,3,4"));
    // Reading shadowcolor7 alone turns the shadow pass on.
    assert!(post.shadow_pass, "{:?}", post.notes);
    assert_eq!(
        buffers(&post),
        (8, Some(vec![0, 1, 2, 3, 4]), vec![vec![7]])
    );
    let s = &post.config.shadow;
    assert_eq!(s.colors[5].clear_color, Some([0.3, 0.4, 0.5, 0.6]));
    assert_eq!(s.colors[6].format, crate::Format::parse("RGBA32F").unwrap());
    assert_eq!(s.colors[7].clear_color, Some([1.0; 4]));
    let optional = "iris.features.optional = HIGHER_SHADOWCOLOR\n";
    let post = load(optional, Some("0,1,2,3,4"));
    assert_eq!(buffers(&post).1, Some(vec![0, 1, 2, 3, 4]));
    // Iris 1.11.7 takes the name in any case (#8996, a probe pack of our own).
    let post = load(
        "iris.features.optional = higher_shadowcolor\n",
        Some("0,1,2,3,4"),
    );
    assert_eq!(buffers(&post).1, Some(vec![0, 1, 2, 3, 4]));
    // No directive: shadowcolor0 and 1, as without the feature.
    let post = load(required, None);
    assert_eq!(buffers(&post).1, Some(vec![0, 1]));
    // Without the feature: two buffers; shadowcolor7 doesn't turn the shadow pass on, and
    // with it forced on, RENDERTARGETS: 7 writes nothing.
    let post = load("", Some("0,1,2,3,4"));
    assert!(!post.shadow_pass);
    let post = load("shadow.enabled = true\n", Some("0,1,2,3,4"));
    assert_eq!(buffers(&post), (2, Some(vec![0, 1]), vec![vec![]]));
}

/// A pack without a shadow pass still takes `shadow.fsh`'s shadow settings, not
/// `shadow.vsh`'s: Iris 1.11.7 applied `shadowDistance` and `sunPathRotation` from the first
/// (shadow projection, sun position) and not from the second, with probe packs of ours whose
/// shadow buffers nothing read (#10490).
#[test]
fn shadow_fsh_settings_count_without_a_shadow_pass() {
    let settings = "const float shadowDistance = 48.0;\nconst float sunPathRotation = 20.0;\n";
    let load = |vsh: &str, fsh: &str| {
        let files = [
            ("shaders/final.vsh", VSH),
            ("shaders/final.fsh", FSH),
            ("shaders/shadow.vsh", vsh),
            ("shaders/shadow.fsh", fsh),
        ];
        let pack = Pack::from_zip_bytes("t", zip(&files)).unwrap();
        let properties = Properties::parse("", &Macros::default());
        load_post(
            &pack,
            "",
            &properties,
            &Macros::standard(),
            &GameInputs::default(),
        )
    };
    let with = |text: &str, file: &str| format!("#version 120\n{text}{}", &file[13..]);
    let post = load(VSH, &with(settings, FSH));
    assert!(!post.shadow_pass);
    let s = &post.config.shadow;
    assert_eq!((s.distance, s.sun_path_rotation), (48.0, 20.0));
    let post = load(&with(settings, VSH), FSH);
    let (s, d) = (&post.config.shadow, crate::config::Shadow::default());
    assert_eq!(
        (s.distance, s.sun_path_rotation),
        (d.distance, d.sun_path_rotation)
    );
}

/// A shadow program with a geometry stage draws terrain, entities and block entities, each
/// read vertex by vertex as the game says; a draw whose vertices can't be read so skips it.
#[test]
fn a_shadow_geometry_stage_draws_entities_and_block_entities() {
    let reads = "#version 120\nuniform sampler2D shadowtex0;\nvarying vec2 uv;\n\
                     void main() { gl_FragColor = texture2D(shadowtex0, uv); }\n";
    let vsh = "#version 330\nout vec2 vUv;\nvoid main() { gl_Position = ftransform(); vUv = vec2(0.0); }\n";
    let gsh = "#version 330\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices = 3) out;\n\
                   in vec2 vUv[];\nout vec2 gUv;\nvoid main() {\n    for (int i = 0; i < 3; i++) {\n        \
                   gl_Position = gl_in[i].gl_Position;\n        gUv = vUv[i];\n        EmitVertex();\n    }\n    \
                   EndPrimitive();\n}\n";
    let fsh = "#version 330\nin vec2 gUv;\nlayout(location = 0) out vec4 c;\nvoid main() { c = vec4(gUv, 0.0, 1.0); }\n";
    let files = [
        ("shaders/composite.vsh", VSH),
        ("shaders/composite.fsh", reads),
        ("shaders/shadow.vsh", vsh),
        ("shaders/shadow.gsh", gsh),
        ("shaders/shadow.fsh", fsh),
    ];
    let pack = Pack::from_zip_bytes("t", zip(&files)).unwrap();
    let game = crate::GbuffersInputs {
        declarations: "layout(location = 0) in vec3 hz_v_pos;\n\
                           layout(set = 1, binding = 0) readonly buffer V { uint v[]; };\n"
            .into(),
        body: "    hz_Vertex = vec4(hz_v_pos, 1.0);\n".into(),
        ..Default::default()
    };
    let geometry = crate::GeometryInputs {
        inputs: game.clone(),
        pull: "        hz_v_pos = uintBitsToFloat(uvec3(v[hz_vertex_index], v[hz_vertex_index], v[hz_vertex_index]));\n"
            .into(),
        index: "uint(@)".into(),
    };
    let mut inputs = GameInputs {
        terrain: Some(game.clone()),
        entities: Some(game),
        terrain_geometry: Some(geometry.clone()),
        entity_geometry: Some(geometry),
        ..Default::default()
    };
    let load = |inputs: &GameInputs| {
        load_post(
            &pack,
            "",
            &Properties::default(),
            &Macros::standard(),
            inputs,
        )
    };
    let post = load(&inputs);
    let triangles = |p: &Option<PostProgram>| p.as_ref().map(|p| p.geometry_triangles);
    assert_eq!(
        [&post.shadow, &post.shadow_entities, &post.shadow_block].map(triangles),
        [Some(1); 3],
        "{:?}",
        post.notes
    );
    inputs.entity_geometry = None;
    let post = load(&inputs);
    assert!(post.shadow.is_some());
    assert!(post.shadow_entities.is_none() && post.shadow_block.is_none());
    assert!(
        post.notes
            .iter()
            .any(|n| n.starts_with("shadow: uses a geometry stage")),
        "{:?}",
        post.notes
    );
}

/// Water falls back to the terrain chain and blends by default, as the sky does; entities
/// and block entities fall back along theirs; `blend.*` overrides.
/// `clouds=off` hides the game's clouds and drops the pack's own cloud program.
#[test]
fn clouds_off_draws_no_clouds() {
    let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
    let fsh = "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }\n";
    let pack = Pack::from_zip_bytes(
        "clouds.zip",
        crate::pack::tests::zip(&[
            ("shaders/gbuffers_clouds.vsh", vsh),
            ("shaders/gbuffers_clouds.fsh", fsh),
        ]),
    )
    .unwrap();
    let macros = Macros::standard();
    let inputs = GameInputs {
        clouds: Some(crate::GbuffersInputs {
            declarations: "layout(location = 0) in vec3 hz_v_pos;".into(),
            body: "    hz_Vertex = vec4(hz_v_pos, 1.0);\n".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let on = load_post(&pack, "", &Properties::default(), &macros, &inputs);
    assert!(on.clouds.is_some() && !on.clouds_off);
    let off = Properties::parse("clouds = off\n", &macros);
    let off = load_post(&pack, "", &off, &macros, &inputs);
    assert!(off.clouds.is_none() && off.clouds_off);
}

/// Without `gbuffers_weather` or the textured programs, rain and snow draw with
/// `gbuffers_basic`, blended, whatever `rain.depth` says.
#[test]
fn weather_falls_back_to_basic_whatever_rain_depth_says() {
    let pack = Pack::from_zip_bytes(
        "original-weather-depth",
        crate::pack::tests::zip(&[
            (
                "shaders/gbuffers_basic.vsh",
                "#version 120\nvoid main(){gl_Position=vec4(0.0,0.0,0.0,1.0);}",
            ),
            (
                "shaders/gbuffers_basic.fsh",
                "#version 120\nvoid main(){gl_FragColor=vec4(1.0);}",
            ),
        ]),
    )
    .unwrap();
    let macros = Macros::standard();
    let inputs = GameInputs {
        weather: Some(GbuffersInputs::default()),
        ..Default::default()
    };
    for text in ["", "rain.depth = true", "rain.depth = false"] {
        let properties = Properties::parse(text, &macros);
        let post = load_post(&pack, "", &properties, &macros, &inputs);
        let weather = post.weather.expect("weather fallback loads");
        assert_eq!(weather.name, "gbuffers_basic");
        assert_eq!(weather.group, Group::Translucent);
        assert_eq!(weather.blend, Some(TRANSLUCENT_BLEND));
    }
}

/// Without `gbuffers_clouds` the clouds draw with `gbuffers_textured`, else `gbuffers_basic`,
/// blended; a pack with none of them leaves the clouds to the game.
#[test]
fn clouds_fall_back_to_textured_then_basic() {
    let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
    let fsh = "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }\n";
    let macros = Macros::standard();
    let inputs = GameInputs {
        clouds: Some(crate::GbuffersInputs {
            declarations: "layout(location = 0) in vec3 hz_v_pos;".into(),
            body: "    hz_Vertex = vec4(hz_v_pos, 1.0);\n".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let clouds = |programs: &[&str]| {
        let files: Vec<(String, &str)> = programs
            .iter()
            .flat_map(|p| {
                [
                    (format!("shaders/{p}.vsh"), vsh),
                    (format!("shaders/{p}.fsh"), fsh),
                ]
            })
            .collect();
        let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (n.as_str(), *t)).collect();
        let pack = Pack::from_zip_bytes("clouds.zip", crate::pack::tests::zip(&files)).unwrap();
        load_post(&pack, "", &Properties::default(), &macros, &inputs)
            .clouds
            .map(|p| (p.name, p.blend))
    };
    let blended = |name: &str| Some((name.to_owned(), Some(TRANSLUCENT_BLEND)));
    assert_eq!(
        clouds(&["gbuffers_textured", "gbuffers_basic"]),
        blended("gbuffers_textured")
    );
    assert_eq!(
        clouds(&["gbuffers_textured_lit", "gbuffers_basic"]),
        blended("gbuffers_basic")
    );
    assert_eq!(
        clouds(&["gbuffers_clouds", "gbuffers_textured"]),
        blended("gbuffers_clouds")
    );
    assert_eq!(clouds(&["gbuffers_terrain", "composite"]), None);
}

const TERRAIN_VSH: &str = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
const TERRAIN_FSH: &str = "#version 120\nvoid main() { gl_FragData[0] = vec4(1.0); }\n";

/// The pack of `files` (under `shaders/`), with `properties`, loaded with the game's terrain
/// inputs and, with `parts`, its two parts.
fn terrain_files(files: &[(String, &str)], properties: &str, parts: bool) -> Post {
    let files: Vec<_> = (files.iter())
        .map(|(name, source)| (format!("shaders/{name}"), *source))
        .collect();
    let files: Vec<_> = files.iter().map(|(n, s)| (n.as_str(), *s)).collect();
    let pack = Pack::from_zip_bytes("terrain-parts", crate::pack::tests::zip(&files)).unwrap();
    let inputs = terrain_inputs(parts, false);
    let macros = Macros::standard();
    let properties = Properties::parse(properties, &macros);
    load_post(&pack, "", &properties, &macros, &inputs)
}

/// `terrain_files` with `programs`, each writing white.
fn terrain_pack(programs: &[&str], properties: &str, parts: bool) -> Post {
    let files: Vec<_> = (programs.iter())
        .flat_map(|p| {
            [
                (format!("{p}.vsh"), TERRAIN_VSH),
                (format!("{p}.fsh"), TERRAIN_FSH),
            ]
        })
        .collect();
    terrain_files(&files, properties, parts)
}

/// What draws solid (or all) terrain and what draws cutout terrain.
fn terrain_names(programs: &[&str], properties: &str, parts: bool) -> [Option<String>; 2] {
    let post = terrain_pack(programs, properties, parts);
    [post.terrain, post.terrain_cutout].map(|p| p.map(|p| p.name))
}

const TERRAIN_PROGRAMS: [&str; 3] = [
    "gbuffers_terrain",
    "gbuffers_terrain_solid",
    "gbuffers_terrain_cutout",
];

/// Iris 1.11.7 with our probe packs (#9137): `gbuffers_terrain_solid` draws solid terrain
/// and `gbuffers_terrain_cutout` cutout terrain, each falling back to `gbuffers_terrain`;
/// a pack with only `gbuffers_terrain` draws both parts with it, in one pass, each with its
/// own alpha test (#9307).
#[test]
fn terrain_solid_and_cutout_fall_back_to_terrain() {
    let names = |programs: &[&str], parts: bool| terrain_names(programs, "", parts);
    let some = |name: &str| Some(name.to_owned());
    let [terrain, solid, cutout] = TERRAIN_PROGRAMS;
    assert_eq!(
        names(&[terrain, solid, cutout], true),
        [some(solid), some(cutout)]
    );
    assert_eq!(names(&[terrain, solid], true), [some(solid), some(terrain)]);
    assert_eq!(
        names(&[terrain, cutout], true),
        [some(terrain), some(cutout)]
    );
    assert_eq!(names(&[terrain], true), [some(terrain), None]);
    // Without the game's two parts, terrain draws whole.
    assert_eq!(
        names(&[terrain, solid, cutout], false),
        [some(terrain), None]
    );
}

/// A pack whose only terrain program is `gbuffers_terrain_solid` (or `_cutout`) has nothing
/// for the other part: that part draws alone, and nothing draws the other, as Iris 1.11.7
/// did with our probes `tsc-solidonly` and `tsc-cutoutonly`.
#[test]
fn a_lone_split_program_draws_only_its_part() {
    let [_, solid, cutout] = TERRAIN_PROGRAMS;
    let some = |name: &str| Some(name.to_owned());
    assert_eq!(terrain_names(&[solid], "", true), [some(solid), None]);
    assert_eq!(terrain_names(&[cutout], "", true), [None, some(cutout)]);
    let post = terrain_pack(&[solid], "", true);
    let note = "gbuffers_terrain_solid: no program for cutout terrain; nothing draws it";
    assert!(post.notes.iter().any(|n| n == note), "{:?}", post.notes);
}

/// When the other part has a program that fails to load, the part that loaded doesn't draw
/// alone: the game draws all terrain (#9176's review).
#[test]
fn a_split_part_that_fails_to_load_takes_the_other_with_it() {
    let [_, solid, cutout] = TERRAIN_PROGRAMS;
    // `cutout` with a stage that doesn't translate.
    let files = [
        (format!("{solid}.vsh"), TERRAIN_VSH),
        (format!("{solid}.fsh"), TERRAIN_FSH),
        (format!("{cutout}.vsh"), TERRAIN_VSH),
        (
            format!("{cutout}.fsh"),
            "void main() { gl_FragData[0] = vec4(1.0) }\n",
        ),
    ];
    let post = terrain_files(&files, "", true);
    assert!(post.terrain.is_none() && post.terrain_cutout.is_none());
    let note =
        "gbuffers_terrain_solid: cutout terrain's program didn't load; the game draws all terrain";
    assert!(post.notes.iter().any(|n| n == note), "{:?}", post.notes);
}

/// `program.<name>.enabled` turning off the only split program leaves both parts to
/// `gbuffers_terrain`, as for a pack without it: Iris 1.11.7 drew all terrain with
/// `gbuffers_terrain` for our probe `tsc-disabled-false`.
#[test]
fn a_disabled_split_program_leaves_terrain_whole() {
    let [terrain, solid, _] = TERRAIN_PROGRAMS;
    let off = "program.gbuffers_terrain_solid.enabled = false\n";
    let some = |name: &str| Some(name.to_owned());
    assert_eq!(
        terrain_names(&[terrain, solid], off, true),
        [some(terrain), None]
    );
    let on = "program.gbuffers_terrain_solid.enabled = true\n";
    assert_eq!(
        terrain_names(&[terrain, solid], on, true),
        [some(solid), some(terrain)]
    );
}

/// The cutout part's storage blocks count towards the buffers' sizes, like every other
/// program's.
#[test]
fn the_cutout_parts_storage_blocks_size_their_buffers() {
    let fsh = "#version 430\nlayout(std430, binding = 0) buffer Sums { vec4 a[4]; } sums;\n\
                   void main() {\n/* DRAWBUFFERS:0 */\ngl_FragData[0] = sums.a[3];\n}\n";
    let files = [
        ("gbuffers_terrain.vsh".into(), TERRAIN_VSH),
        ("gbuffers_terrain.fsh".into(), TERRAIN_FSH),
        ("gbuffers_terrain_cutout.vsh".into(), TERRAIN_VSH),
        ("gbuffers_terrain_cutout.fsh".into(), fsh),
    ];
    let post = terrain_files(&files, "bufferObject.0 = 16\n", true);
    let cutout = post.terrain_cutout.as_ref().map(|p| p.name.as_str());
    assert_eq!(cutout, Some("gbuffers_terrain_cutout"), "{:?}", post.notes);
    assert_eq!(
        post.buffer_minimums(),
        std::collections::BTreeMap::from([(0, 64)])
    );
}

/// `split_terrain_parts` splits a one-pass `gbuffers_terrain` pack into solid (no cutout
/// `discard`) and cutout (`> 0.5`) programs, unless `alphaTest.gbuffers_terrain` gives both
/// parts the same test.
#[test]
fn split_terrain_parts_splits_one_pass_packs_without_an_override() {
    let has_kill = |p: &PostProgram| {
        p.program
            .as_ref()
            .expect("program")
            .fragment
            .functions
            .iter()
            .any(|(_, f)| format!("{:?}", f.body).contains("Kill"))
    };
    let load = |properties: &str, split_terrain_parts: bool| {
        let pack = Pack::from_zip_bytes(
            "split.zip",
            crate::pack::tests::zip(&[
                ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
                ("shaders/gbuffers_terrain.fsh", TERRAIN_FSH),
            ]),
        )
        .unwrap();
        let inputs = terrain_inputs(true, split_terrain_parts);
        let macros = Macros::standard();
        let properties = Properties::parse(properties, &macros);
        load_post(&pack, "", &properties, &macros, &inputs)
    };

    // Split requested, no alphaTest override: solid has no Kill, cutout has Kill.
    let post = load("", true);
    let solid = post.terrain.as_ref().expect("solid terrain");
    let cutout = post.terrain_cutout.as_ref().expect("cutout terrain");
    assert_eq!(solid.name, "gbuffers_terrain");
    assert_eq!(cutout.name, "gbuffers_terrain");
    assert!(!has_kill(solid), "solid terrain must carry no cutout kill");
    assert!(has_kill(cutout), "cutout terrain must keep its alpha test");

    // Explicit alphaTest (value or off) makes both parts share one test: stay in one pass.
    for prop in [
        "alphaTest.gbuffers_terrain = GREATER 0.1\n",
        "alphaTest.gbuffers_terrain = off\n",
    ] {
        let post = load(prop, true);
        assert!(post.terrain.is_some(), "{prop}");
        assert!(post.terrain_cutout.is_none(), "{prop}");
    }

    // Split off (non-tiled GPUs): one-pass pack stays unsplit and carries the cutout kill.
    let post = load("", false);
    assert!(post.terrain_cutout.is_none());
    assert!(has_kill(post.terrain.as_ref().expect("terrain")));
}

/// Synthetic splitting must not split one-pass terrain programs that touch storage images,
/// storage buffers, or enable blending, must check `alphaTest` against the actually resolved
/// fallback program, and must still split packs whose shared headers declare written
/// `colortex4..` samplers (which opaque `Group::Gbuffers` passes bind to the blank stand-in).
#[test]
fn split_terrain_parts_preserves_storage_and_fallback_semantics() {
    let load_files = |files: &[(&str, &str)], properties: &str| {
        let pack = Pack::from_zip_bytes("split.zip", crate::pack::tests::zip(files)).unwrap();
        let inputs = terrain_inputs(true, true);
        let macros = Macros::standard();
        let properties = Properties::parse(properties, &macros);
        load_post(&pack, "", &properties, &macros, &inputs)
    };

    // Storage buffer (SSBO): stays combined.
    let ssbo_fsh = "#version 430\nlayout(std430, binding = 0) buffer Sums { vec4 a[4]; } sums;\n\
                        void main() {\n/* DRAWBUFFERS:0 */\ngl_FragData[0] = sums.a[0];\n}\n";
    let post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", ssbo_fsh),
        ],
        "bufferObject.0 = 64\n",
    );
    assert!(post.terrain.is_some());
    assert!(post.terrain_cutout.is_none());

    // Storage image (`imageStore`): stays combined.
    let img_fsh = "#version 430\nlayout(rgba8) uniform writeonly image2D colorimg0;\n\
                       void main() {\n/* DRAWBUFFERS:0 */\nimageStore(colorimg0, ivec2(0), vec4(1.0));\n\
                       gl_FragData[0] = vec4(1.0);\n}\n";
    let post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", img_fsh),
        ],
        "",
    );
    assert!(post.terrain.is_some());
    assert!(post.terrain_cutout.is_none());

    // Declaring a written `colortex4..` sampler (as packs with a shared `uniforms.glsl`
    // header do, e.g. Complementary declaring `colortex6` alongside `DRAWBUFFERS:06`) still
    // splits: opaque `Group::Gbuffers` passes bind written attachments to the blank stand-in,
    // so solid writes are never visible to cutout through that sampler.
    let rw_fsh = "#version 120\nuniform sampler2D colortex6;\n\
                      void main() {\n/* DRAWBUFFERS:06 */\n\
                      gl_FragData[0] = texture2D(colortex6, vec2(0.5));\n\
                      gl_FragData[1] = vec4(1.0);\n}\n";
    let post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", rw_fsh),
        ],
        "",
    );
    assert!(post.terrain.is_some());
    assert!(post.terrain_cutout.is_some());

    // Program-level and per-buffer blending are order-sensitive: stay combined. Explicit
    // `off` disables blending and still allows splitting.
    for prop in [
        "blend.gbuffers_terrain = SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO\n",
        "blend.gbuffers_terrain.colortex0 = SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO\n",
    ] {
        let post = load_files(
            &[
                ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
                ("shaders/gbuffers_terrain.fsh", TERRAIN_FSH),
            ],
            prop,
        );
        assert!(post.terrain.is_some(), "{prop}");
        assert!(post.terrain_cutout.is_none(), "{prop}");
    }
    let post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", TERRAIN_FSH),
        ],
        "blend.gbuffers_terrain = off\nblend.gbuffers_terrain.colortex0 = off\n",
    );
    assert!(post.terrain.is_some());
    assert!(post.terrain_cutout.is_some());

    // Broken `gbuffers_terrain` with an `alphaTest` override falling back to
    // `gbuffers_textured_lit` (no override): splits the resolved fallback cleanly.
    let post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", "void main() { broken }\n"),
            ("shaders/gbuffers_textured_lit.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_textured_lit.fsh", TERRAIN_FSH),
        ],
        "alphaTest.gbuffers_terrain = GREATER 0.1\n",
    );
    assert_eq!(
        post.terrain.as_ref().map(|p| p.name.as_str()),
        Some("gbuffers_textured_lit")
    );
    assert_eq!(
        post.terrain_cutout.as_ref().map(|p| p.name.as_str()),
        Some("gbuffers_textured_lit")
    );

    // Broken `gbuffers_terrain` falling back to a blended `gbuffers_textured_lit` (which
    // retries the combined path): earlier failed candidate diagnostics must survive. Supply
    // `gbuffers_water` so the water pass does not independently retry `gbuffers_terrain`.
    let post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", "void main() { broken }\n"),
            ("shaders/gbuffers_textured_lit.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_textured_lit.fsh", TERRAIN_FSH),
            ("shaders/gbuffers_water.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_water.fsh", TERRAIN_FSH),
        ],
        "blend.gbuffers_textured_lit = SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO\n",
    );
    assert_eq!(
        post.terrain.as_ref().map(|p| p.name.as_str()),
        Some("gbuffers_textured_lit")
    );
    assert!(post.terrain_cutout.is_none());
    let terrain_notes = post
        .notes
        .iter()
        .filter(|n| n.contains("gbuffers_terrain"))
        .count();
    assert_eq!(
        terrain_notes, 2,
        "expected one compile error and one skipped note from gbuffers_terrain: {:?}",
        post.notes
    );

    // Configuration warnings in `gbuffers_terrain.fsh` must not duplicate either when the
    // synthetic split succeeds or when it falls back and retries the combined pass.
    let bad_cfg_fsh = "#version 120\n/*\nconst int colortex0Format = BOGUS;\n*/\n\
                           void main() { gl_FragData[0] = vec4(1.0); }\n";
    let split_post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", bad_cfg_fsh),
            ("shaders/gbuffers_water.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_water.fsh", TERRAIN_FSH),
        ],
        "",
    );
    assert!(split_post.terrain_cutout.is_some());
    assert_eq!(
        split_post.config.notes.len(),
        1,
        "synthetic split should not duplicate config warnings: {:?}",
        split_post.config.notes
    );
    let fallback_post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", bad_cfg_fsh),
            ("shaders/gbuffers_water.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_water.fsh", TERRAIN_FSH),
        ],
        "blend.gbuffers_terrain = SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO\n",
    );
    assert!(fallback_post.terrain.is_some());
    assert!(fallback_post.terrain_cutout.is_none());
    assert_eq!(
        fallback_post.config.notes.len(),
        1,
        "fallback retry should not duplicate config warnings: {:?}",
        fallback_post.config.notes
    );

    // Shaders that write `gl_FragDepth` stay combined (writing depth already disables early-Z
    // and can reverse equal-depth `LessEqual` winners across reordered parts).
    let frag_depth_fsh = "#version 120\nvoid main() {\n\
                              /* DRAWBUFFERS:0 */\n\
                              gl_FragData[0] = vec4(1.0);\n\
                              gl_FragDepth = 0.5;\n}\n";
    let depth_post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", frag_depth_fsh),
        ],
        "",
    );
    assert!(depth_post.terrain.is_some());
    assert!(depth_post.terrain_cutout.is_none());

    // Preprocessing warnings from `gbuffers_terrain.fsh` must not duplicate on a successful
    // synthetic split when shadows are disabled (no end-of-load note deduplication).
    let warn_fsh = "#version 120\n#if 1\nvoid main() { gl_FragData[0] = vec4(1.0); }\n";
    let warn_post = load_files(
        &[
            ("shaders/gbuffers_terrain.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_terrain.fsh", warn_fsh),
            ("shaders/gbuffers_water.vsh", TERRAIN_VSH),
            ("shaders/gbuffers_water.fsh", TERRAIN_FSH),
        ],
        "",
    );
    assert!(warn_post.terrain_cutout.is_some());
    let warn_count = warn_post
        .notes
        .iter()
        .filter(|n| n.contains("#if` without `#endif"))
        .count();
    assert_eq!(
        warn_count, 1,
        "synthetic split should not duplicate preprocessing warnings: {:?}",
        warn_post.notes
    );
}

/// A pack's own `gbuffers_hand_water` draws the translucent held items: after deferred,
/// blended, beside its opaque `gbuffers_hand`.
#[test]
fn translucent_held_items_draw_with_gbuffers_hand_water() {
    let vsh = "#version 120\nvarying vec2 uv;\nvoid main() {\n    gl_Position = ftransform();\n    uv = gl_MultiTexCoord0.xy;\n}\n";
    let fsh = "#version 120\nuniform sampler2D texture;\nvarying vec2 uv;\nvoid main() {\n    gl_FragData[0] = texture2D(texture, uv);\n}\n";
    let pack = Pack::from_zip_bytes(
        "P.zip",
        zip(&[
            ("shaders/gbuffers_hand.vsh", vsh),
            ("shaders/gbuffers_hand.fsh", fsh),
            ("shaders/gbuffers_hand_water.vsh", vsh),
            ("shaders/gbuffers_hand_water.fsh", fsh),
        ]),
    )
    .unwrap();
    let hand = crate::GbuffersInputs {
        declarations: "layout(location = 0) in vec3 hz_v_pos;".into(),
        body: "    hz_Vertex = vec4(hz_v_pos, 1.0);\n    hz_Color = vec4(1.0);\n".into(),
        ..Default::default()
    };
    let inputs = GameInputs {
        hand: Some(hand),
        ..Default::default()
    };
    let post = load_post(
        &pack,
        "",
        &Properties::default(),
        &Macros::standard(),
        &inputs,
    );
    let (opaque, translucent) = (post.hand.unwrap(), post.hand_water.unwrap());
    assert_eq!(
        (opaque.name.as_str(), opaque.blend),
        ("gbuffers_hand", None)
    );
    assert_eq!(
        (
            translucent.name.as_str(),
            translucent.group,
            translucent.blend
        ),
        (
            "gbuffers_hand_water",
            Group::Translucent,
            Some(TRANSLUCENT_BLEND)
        )
    );
}

#[test]
#[ignore = "daily"]
fn water_falls_back_to_terrain_and_blends() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/packs/terrain-test");
    let pack = Pack::open(&dir).unwrap();
    let macros = Macros::standard();
    let inputs = colored_vertices();
    let inputs = GameInputs {
        terrain: Some(inputs.clone()),
        sky: Some(inputs.clone()),
        celestial: Some(inputs.clone()),
        entities: Some(inputs.clone()),
        clouds: Some(inputs.clone()),
        weather: Some(inputs.clone()),
        lines: Some(inputs.clone()),
        lines_widened_by_pack: None,
        hand: Some(inputs),
        terrain_parts: None,
        terrain_one_pass: None,
        split_terrain_parts: false,
        terrain_geometry: None,
        entity_geometry: None,
        mod_programs: Vec::new(),
    };
    let post = load_post(&pack, "", &Properties::default(), &macros, &inputs);
    let (terrain, water) = (post.terrain.unwrap(), post.water.unwrap());
    assert_eq!((terrain.group, terrain.blend), (Group::Gbuffers, None));
    assert_eq!(water.name, "gbuffers_terrain");
    let sky = post.sky.unwrap();
    assert_eq!(
        (sky.name.as_str(), sky.group, sky.blend),
        (
            "gbuffers_skybasic",
            Group::Gbuffers,
            Some(TRANSLUCENT_BLEND)
        )
    );
    // Its parts blend as vanilla's: the stars with BlendFunction.OVERLAY.
    assert!(sky.vanilla_sky_blends);
    assert_eq!(
        STARS_BLEND,
        [Factor::SrcAlpha, Factor::One, Factor::One, Factor::Zero]
    );
    // gbuffers_skytextured falls back to gbuffers_textured, then gbuffers_basic.
    let sun = post.sky_textured.unwrap();
    assert_eq!(
        (sun.name.as_str(), sun.blend),
        ("gbuffers_textured", Some(CELESTIAL_BLEND))
    );
    // Vanilla's `BlendFunction.OVERLAY`: colour added, alpha the sun's own.
    assert_eq!(
        sun.blend,
        Some([Factor::SrcAlpha, Factor::One, Factor::One, Factor::Zero])
    );
    assert_eq!(
        (water.group, water.blend),
        (Group::Translucent, Some(TRANSLUCENT_BLEND))
    );
    // Entities fall back to gbuffers_textured, block entities to gbuffers_terrain; both
    // draw without blending.
    let (entities, block) = (post.entities.unwrap(), post.block.unwrap());
    assert_eq!(
        (entities.name.as_str(), entities.blend),
        ("gbuffers_textured", None)
    );
    assert_eq!(
        (block.name.as_str(), block.blend),
        ("gbuffers_terrain", None)
    );
    // Translucent entity parts and particles blend; particles draw after deferred unless
    // the pack says otherwise, translucent entities before unless `separateEntityDraws`.
    let (translucent, particles) = (
        post.entities_translucent.as_ref().unwrap(),
        post.particles.as_ref().unwrap(),
    );
    assert_eq!(
        (translucent.name.as_str(), translucent.blend),
        ("gbuffers_textured", Some(TRANSLUCENT_BLEND))
    );
    assert_eq!(particles.blend, Some(TRANSLUCENT_BLEND));
    assert!(post.particles_late && !post.translucent_late);
    // Clouds fall back to gbuffers_textured, blended.
    let clouds = post.clouds.as_ref().unwrap();
    assert_eq!(
        (clouds.name.as_str(), clouds.blend),
        ("gbuffers_textured", Some(TRANSLUCENT_BLEND))
    );
    // The hand falls back to gbuffers_textured and does not blend; its translucent items
    // fall back to the same program, after deferred and blended.
    let hand = post.hand.as_ref().unwrap();
    assert_eq!(
        (hand.name.as_str(), hand.group, hand.blend),
        ("gbuffers_textured", Group::Gbuffers, None)
    );
    let hand_water = post.hand_water.as_ref().unwrap();
    assert_eq!(
        (hand_water.name.as_str(), hand_water.group, hand_water.blend),
        (
            "gbuffers_textured",
            Group::Translucent,
            Some(TRANSLUCENT_BLEND)
        )
    );
    // Weather falls back to gbuffers_textured, after deferred, blended.
    let weather = post.weather.as_ref().unwrap();
    assert_eq!(
        (weather.name.as_str(), weather.group, weather.blend),
        (
            "gbuffers_textured",
            Group::Translucent,
            Some(TRANSLUCENT_BLEND)
        )
    );
    let ordering = Properties::parse(
        "particles.ordering = before\nseparateEntityDraws = true\n",
        &macros,
    );
    let post = load_post(&pack, "", &ordering, &macros, &inputs);
    assert!(!post.particles_late && post.translucent_late);
    let properties = Properties::parse(
        "blend.gbuffers_terrain = ONE ONE ZERO ONE\nblend.gbuffers_water = off\n",
        &macros,
    );
    let terrain_blend = blend(&properties, "gbuffers_terrain");
    assert_eq!(
        terrain_blend,
        Some(Some([Factor::One, Factor::One, Factor::Zero, Factor::One]))
    );
    assert_eq!(blend(&properties, "gbuffers_water"), Some(None));
    assert_eq!(blend(&properties, "gbuffers_basic"), None);
}

#[test]
fn formats_come_from_the_fragment_shaders_iris_reads() {
    // Cut down from probe packs p9063a, p9063b and p9063c (ours). Iris 1.11.7: colortex8,
    // declared only in `composite.vsh`, kept RGBA8; colortex12 and colortex6, declared only
    // in `shadow.fsh` and `shadowcomp.fsh` of a pack whose shadow pass Horizon doesn't run,
    // took RGBA16F; colortex1 with `gdepth` declared and no format kept RGBA8. Other
    // settings of those shadow files weren't probed, and Horizon leaves them out.
    let declare = |n: u32| format!("/*\nconst int colortex{n}Format = RGBA16F;\n*/\n");
    let write = "#version 120\n/* RENDERTARGETS: 1,6,8,12 */\nvoid main() { gl_FragData[0] = \
                     vec4(2.5); gl_FragData[1] = vec4(2.5); gl_FragData[2] = vec4(2.5); \
                     gl_FragData[3] = vec4(2.5); }\n";
    let pack = Pack::from_zip_bytes(
        "original-format-files",
        zip(&[
            (
                "shaders/composite.vsh",
                format!("{}{VSH}", declare(8)).as_str(),
            ),
            ("shaders/composite.fsh", write),
            ("shaders/shadow.vsh", VSH),
            (
                "shaders/shadow.fsh",
                format!(
                    "{}const bool colortex12Clear = false;\n{write}",
                    declare(12)
                )
                .as_str(),
            ),
            ("shaders/shadowcomp.vsh", VSH),
            (
                "shaders/shadowcomp.fsh",
                format!("{}{write}", declare(6)).as_str(),
            ),
            ("shaders/final.vsh", VSH),
            (
                "shaders/final.fsh",
                "#version 120\nuniform sampler2D gdepth;\nvarying vec2 uv;\n\
                     void main() { gl_FragColor = texture2D(gdepth, uv); }\n",
            ),
        ]),
    )
    .unwrap();
    let macros = Macros::standard();
    let post = load_post(
        &pack,
        "",
        &Properties::default(),
        &macros,
        &GameInputs::default(),
    );
    assert!(!post.shadow_pass);
    let half = crate::Format::parse("RGBA16F").unwrap();
    let formats: Vec<bool> = [1, 6, 8, 12]
        .iter()
        .map(|&n| post.config.buffers[n].format == half)
        .collect();
    assert_eq!(formats, [false, true, false, true]);
    assert_eq!(post.config.buffers[1].format, crate::Format::RGBA8);
    assert!(post.config.buffers[12].clear);
}

#[test]
fn horizons_test_pack_loads() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/packs/post-test");
    let pack = Pack::open(&dir).unwrap();
    let macros = Macros::standard();
    let properties = Properties::parse(&pack.read_text("shaders.properties").unwrap(), &macros);
    let post = load_post(
        &pack,
        &dimension_folder(&pack, 0),
        &properties,
        &macros,
        &GameInputs::default(),
    );
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    let names: Vec<&str> = post.programs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["composite", "composite1", "final"]);
    assert_eq!(post.programs[0].buffers, [0, 2]);
    assert_eq!(post.programs[1].buffers, [0]);
    assert_eq!(
        post.config.buffers[2].format,
        crate::Format::parse("RGBA16F").unwrap()
    );
}
