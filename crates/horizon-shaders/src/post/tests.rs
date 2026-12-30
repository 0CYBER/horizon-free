use super::*;

fn colored_vertices() -> crate::GbuffersInputs {
    crate::GbuffersInputs {
        declarations: "layout(location = 0) in vec3 hz_v_pos;".into(),
        body: "    hz_Vertex = vec4(hz_v_pos, 1.0);\n    hz_Color = vec4(1.0);\n".into(),
        ..Default::default()
    }
}

fn shadow_inputs() -> GameInputs {
    let game = crate::GbuffersInputs {
        declarations: "layout(location = 0) in vec3 hz_v_pos;".into(),
        body: "    hz_Vertex = vec4(hz_v_pos, 1.0);\n".into(),
        ..Default::default()
    };
    GameInputs {
        terrain: Some(game.clone()),
        entities: Some(game),
        ..Default::default()
    }
}

fn terrain_inputs(parts: bool, split_terrain_parts: bool) -> GameInputs {
    let inputs = colored_vertices();
    let one_pass = crate::GbuffersInputs {
        parts: Some(crate::Parts {
            solid: "hz_v_pos.x > 0.0".into(),
            cutout_alpha_test: None,
        }),
        ..inputs.clone()
    };
    GameInputs {
        terrain_parts: parts.then(|| [inputs.clone(), inputs.clone()]),
        terrain_one_pass: parts.then_some(one_pass),
        split_terrain_parts,
        terrain: Some(inputs),
        ..Default::default()
    }
}

#[test]
fn a_rejected_condition_does_not_enable_a_program() {
    let macros = Macros::default();
    let on = |text: &str| {
        let properties = Properties::parse(text, &macros);
        enabled(
            &properties,
            "world0",
            "composite",
            &macros,
            &BTreeSet::new(),
        )
    };
    assert!(on(""));
    assert!(on("program.composite.enabled = true"));
    assert!(!on("program.composite.enabled = false"));
    let flat = " || false".repeat(512);
    assert!(!on(&format!("program.composite.enabled = false{flat}")));
}

#[test]
fn invalid_indirect_requests_skip_the_compute_instead_of_dispatching_directly() {
    let pack = Pack::from_zip_bytes(
        "original-indirect-property",
        crate::pack::tests::zip(&[(
            "shaders/composite.csh",
            "#version 430\nlayout(local_size_x=1) in; void main() {}",
        )]),
    )
    .unwrap();
    for value in [
        "",
        "2",
        "2 0 extra",
        "-1 0",
        "9 0",
        "2 -4",
        "2 2",
        "2 18446744073709551612",
    ] {
        let properties =
            Properties::parse(&format!("indirect.composite={value}"), &Macros::standard());
        let post = load_post(
            &pack,
            "",
            &properties,
            &Macros::standard(),
            &GameInputs::default(),
        );
        assert!(post.programs.is_empty(), "{value}: silently became direct");
        assert!(
            post.notes
                .iter()
                .any(|n| n.contains("invalid indirect request")),
            "{value}: {:?}",
            post.notes
        );
    }
}

#[test]
fn unsupported_defaults_are_notes_without_skipping_render_or_compute() {
    let pack = Pack::from_zip_bytes(
        "original-default-control",
        crate::pack::tests::zip(&[
            ("shaders/composite.vsh", "#version 430\nvoid main() { gl_Position = vec4(0.0); }"),
            ("shaders/composite.fsh", "#version 430\nuniform double unknown = double(2.0);\nout vec4 color; void main() { color = vec4(1.0); }"),
            ("shaders/composite.csh", "#version 430\nlayout(local_size_x=1) in; uniform double unknown = double(2.0); void main() {}"),
        ]),
    ).unwrap();
    let post = load_post(
        &pack,
        "",
        &Properties::default(),
        &Macros::standard(),
        &GameInputs::default(),
    );
    let program = post
        .programs
        .iter()
        .find(|p| p.name == "composite")
        .unwrap();
    assert!(program.program.is_some());
    assert_eq!(program.compute.len(), 1);
    for file in ["composite.fsh", "composite.csh"] {
        assert!(
            post.notes
                .iter()
                .any(|n| n.contains(file) && n.contains("unknown") && n.contains("using zero")),
            "{:?}",
            post.notes
        );
    }
    assert!(
        !post.notes.iter().any(|n| n.contains("skipped")),
        "{:?}",
        post.notes
    );
}

/// A pack, or the dimension folder it uses, with no program for terrain leaves terrain to
/// the game, as Iris 1.12.5 does (and doesn't take the root folder's programs for it).
#[test]
fn a_folder_without_terrain_programs_leaves_terrain_to_the_game() {
    const VSH: &str = "#version 120\nvoid main() { gl_Position = ftransform(); }";
    const FSH: &str =
        "#version 120\n/* DRAWBUFFERS:0 */\nvoid main() { gl_FragData[0] = vec4(1.0); }";
    let pack = Pack::from_zip_bytes(
        "original-undrawn-terrain",
        crate::pack::tests::zip(&[
            ("shaders/gbuffers_basic.vsh", VSH),
            ("shaders/gbuffers_basic.fsh", FSH),
            ("shaders/world-1/composite.vsh", VSH),
            ("shaders/world-1/composite.fsh", FSH),
            ("shaders/world1/gbuffers_water.vsh", VSH),
            ("shaders/world1/gbuffers_water.fsh", FSH),
        ]),
    )
    .unwrap();
    let inputs = GameInputs {
        terrain: Some(GbuffersInputs::default()),
        ..Default::default()
    };
    let load = |folder: &str| {
        let post = load_post(
            &pack,
            folder,
            &Properties::default(),
            &Macros::standard(),
            &inputs,
        );
        (post.terrain.is_some(), post.water.is_some())
    };
    assert_eq!(load(""), (true, true));
    assert_eq!(load("world-1"), (false, false));
    assert_eq!(load("world1"), (false, true));
}

#[test]
fn named_dimension_folder_reaches_the_program_loader() {
    let pack = Pack::from_zip_bytes(
        "original-dimension-control",
        crate::pack::tests::zip(&[
            (
                "shaders/dimension.properties",
                "dimension.netherShaders = minecraft:the_nether\n",
            ),
            (
                "shaders/final.vsh",
                "#version 120\nvoid main() { gl_Position = gl_Vertex; }",
            ),
            (
                "shaders/final.fsh",
                "#version 120\n/* DRAWBUFFERS:0 */\nvoid main() { gl_FragColor = vec4(0.0); }",
            ),
            (
                "shaders/netherShaders/final.vsh",
                "#version 120\nvoid main() { gl_Position = gl_Vertex; }",
            ),
            (
                "shaders/netherShaders/final.fsh",
                "#version 120\n/* DRAWBUFFERS:3 */\nvoid main() { gl_FragColor = vec4(1.0); }",
            ),
        ]),
    )
    .unwrap();
    let folder = dimension_folder_named(&pack, "minecraft:the_nether", -1);
    assert_eq!(folder, "netherShaders");
    let post = load_post(
        &pack,
        &folder,
        &Properties::default(),
        &Macros::standard(),
        &GameInputs::default(),
    );
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    assert_eq!(post.programs.len(), 1);
    assert_eq!(post.programs[0].buffers, [3]);
}

#[test]
fn named_dimensions_precede_wildcards_and_legacy_folders() {
    for mappings in [
        "dimension.other = *\ndimension.specific = the_nether example:moon\n",
        "dimension.specific = the_nether example:moon\ndimension.other = *\n",
    ] {
        let pack = Pack::from_zip_bytes(
            "t",
            crate::pack::tests::zip(&[
                ("shaders/dimension.properties", mappings),
                ("shaders/world-1/final.fsh", "legacy"),
            ]),
        )
        .unwrap();
        assert_eq!(dimension_folder(&pack, -1), "specific");
        assert_eq!(dimension_folder_named(&pack, "example:moon", 0), "specific");
        assert_eq!(
            dimension_folder_named(&pack, "example:the_nether", -1),
            "other"
        );
        assert_eq!(dimension_folder(&pack, 1), "other");
    }
    let pack = Pack::from_zip_bytes(
        "t",
        crate::pack::tests::zip(&[
            (
                "shaders/dimension.properties",
                "dimension.specific = the_end\ndimension.../../escape = *\n",
            ),
            ("shaders/world-1/final.fsh", "legacy"),
        ]),
    )
    .unwrap();
    assert_eq!(dimension_folder(&pack, -1), "");
    assert_eq!(dimension_folder(&pack, 1), "specific");
    let legacy = Pack::from_zip_bytes(
        "t",
        crate::pack::tests::zip(&[("shaders/world-1/final.fsh", "legacy")]),
    )
    .unwrap();
    assert_eq!(dimension_folder(&legacy, -1), "world-1");
    assert_eq!(dimension_folder(&legacy, 0), "");
}

#[test]
fn dimension_mapping_paths_and_unknown_legacy_ids() {
    let mapped = |rules: &str| {
        Pack::from_zip_bytes(
            "t",
            crate::pack::tests::zip(&[("shaders/dimension.properties", rules)]),
        )
        .unwrap()
    };
    let pack = mapped("dimension.over = minecraft:overworld\ndimension.nested/./fallback = *\n");
    assert_eq!(dimension_folder(&pack, 0), "over");
    assert_eq!(dimension_folder(&pack, 2), "nested/fallback");
    assert_eq!(
        dimension_folder_named(&pack, "mod:moon", 2),
        "nested/fallback"
    );
    let pack = mapped("dimension.over = overworld\ndimension.../escape = *\n");
    assert_eq!(dimension_folder(&pack, 2), "");
    let pack = mapped("dimension.over = overworld\n");
    assert_eq!(dimension_folder(&pack, 2), "");
}

#[test]
fn image_dimensions_expand_default_and_chosen_options() {
    let bytes = crate::pack::tests::zip(&[
        ("shaders/options.glsl", "#define SIZE 16 // [8 16]\n"),
        (
            "shaders/shaders.properties",
            "image.grid = none RGBA RGBA8 BYTE false false SIZE SIZE",
        ),
    ]);
    for (choice, expected) in [(None, [16, 16]), (Some("8"), [8, 8])] {
        let mut pack = Pack::from_zip_bytes("image.zip", bytes.clone()).unwrap();
        if let Some(value) = choice {
            pack = pack.with_chosen(std::collections::BTreeMap::from([(
                "SIZE".into(),
                value.into(),
            )]));
        }
        let mut macros = Macros::standard();
        let (properties, _) = crate::read_properties(&pack, &mut macros);
        let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
        assert!(post.notes.is_empty(), "{:?}", post.notes);
        assert_eq!(post.images.len(), 1);
        assert_eq!(post.images[0].size, ImageSize::Absolute(expected));
    }
}

#[test]
fn image_dimensions_keep_the_macros_of_their_own_line() {
    let pack = Pack::from_zip_bytes(
        "image.zip",
        crate::pack::tests::zip(&[("shaders/placeholder.glsl", "")]),
    )
    .unwrap();
    let macros = Macros::standard();
    let properties = Properties::parse(
        "#define SIZE 16\n\
             image.first = none RGBA RGBA8 BYTE false false SIZE SIZE\n\
             #undef SIZE\n\
             #define SIZE 32\n\
             image.second = none RGBA RGBA8 BYTE false false SIZE SIZE",
        &macros,
    );
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    let sizes: Vec<ImageSize> = post.images.iter().map(|i| i.size).collect();
    assert_eq!(
        sizes,
        [ImageSize::Absolute([16, 16]), ImageSize::Absolute([32, 32])]
    );
}

#[test]
fn an_image_does_not_see_an_option_undefined_before_it() {
    let pack = Pack::from_zip_bytes(
        "image.zip",
        crate::pack::tests::zip(&[
            ("shaders/options.glsl", "#define SIZE 16 // [16 32]\n"),
            (
                "shaders/shaders.properties",
                "#undef SIZE\nimage.grid = none RGBA RGBA8 BYTE false false SIZE SIZE",
            ),
            ("shaders/placeholder.glsl", ""),
        ]),
    )
    .unwrap();
    let mut macros = Macros::standard();
    let (properties, _) = crate::read_properties(&pack, &mut macros);
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.images.is_empty(), "{:?}", post.images);
    assert!(
        post.notes.iter().any(|n| n.contains("not an image")),
        "{:?}",
        post.notes
    );
}

#[test]
fn image_dimensions_expand_macros_the_properties_file_defines() {
    let pack = Pack::from_zip_bytes(
        "image.zip",
        crate::pack::tests::zip(&[
            (
                "shaders/options.glsl",
                "#define SKYBOX_RESOLUTION 128 // [128 256]\n",
            ),
            (
                "shaders/shaders.properties",
                "#if SKYBOX_RESOLUTION == 128\n\
                     #define SKYBOX_RESOLUTION_X 384\n\
                     #define SKYBOX_RESOLUTION_Y 256\n\
                     #endif\n\
                     image.skyBox2D = none RGBA RGBA8 BYTE false false \
                     SKYBOX_RESOLUTION_X SKYBOX_RESOLUTION_Y",
            ),
            ("shaders/placeholder.glsl", ""),
        ]),
    )
    .unwrap();
    let mut macros = Macros::standard();
    // The pack reads its properties with its options, and writes the size as macros it
    // defines further up in the same file, inside an `#if` (IterationRP's
    // `SKYBOX_RESOLUTION_X/Y`).
    let (properties, _) = crate::read_properties(&pack, &mut macros);
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    assert_eq!(post.images.len(), 1);
    assert_eq!(post.images[0].size, ImageSize::Absolute([384, 256]));
}

#[test]
fn image_dimensions_keep_literals_and_reject_unknown_macros() {
    let pack = Pack::from_zip_bytes(
        "image.zip",
        crate::pack::tests::zip(&[("shaders/placeholder.glsl", "")]),
    )
    .unwrap();
    let macros = Macros::standard();
    let properties = Properties::parse(
        "image.grid = none RGBA RGBA8 BYTE false false 8 16",
        &macros,
    );
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    assert_eq!(post.images[0].size, ImageSize::Absolute([8, 16]));
    let properties = Properties::parse(
        "image.grid = none RGBA RGBA8 BYTE false false UNKNOWN UNKNOWN",
        &macros,
    );
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.images.is_empty());
    assert!(!post.notes.is_empty());
}
use crate::pack::tests::zip;

const VSH: &str = "#version 120\nvarying vec2 uv;\nvoid main() {\n\
                       gl_Position = ftransform();\nuv = gl_MultiTexCoord0.xy;\n}\n";
const FSH: &str = "#version 120\nuniform sampler2D colortex0;\nvarying vec2 uv;\n\
                       void main() {\n/* DRAWBUFFERS:3 */\n\
                       gl_FragData[0] = texture2D(colortex0, uv);\n}\n";

#[test]
fn a_buffer_object_can_name_the_file_it_starts_with() {
    assert_eq!(
        BufferObject::parse("16 data/seed.bin"),
        Some(BufferObject::File {
            bytes: 16,
            path: "data/seed.bin".to_owned(),
            data: Vec::new(),
        })
    );
}

#[test]
fn a_buffer_object_reads_the_file_it_names() {
    let seed: Vec<u8> = (0..16).collect();
    let pack = Pack::from_zip_bytes(
        "buffer.zip",
        crate::pack::tests::zip(&[
            (
                "shaders/shaders.properties",
                b"bufferObject.2 = 16 data/seed.bin".to_vec(),
            ),
            ("shaders/data/seed.bin", seed.clone()),
        ]),
    )
    .unwrap();
    let macros = Macros::standard();
    let properties = Properties::parse("bufferObject.2 = 16 data/seed.bin", &macros);
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    let buffer = post.buffer_objects.get(&2).expect("the buffer is there");
    assert_eq!(buffer.initial_data(), Some(seed.as_slice()));
    assert_eq!(buffer.size([1, 1]), 16);
}

#[test]
fn a_buffer_object_whose_file_is_missing_is_refused() {
    let pack = Pack::from_zip_bytes(
        "buffer.zip",
        crate::pack::tests::zip(&[(
            "shaders/shaders.properties",
            b"bufferObject.2 = 16 data/seed.bin".to_vec(),
        )]),
    )
    .unwrap();
    let macros = Macros::standard();
    let properties = Properties::parse("bufferObject.2 = 16 data/seed.bin", &macros);
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.buffer_objects.is_empty());
    assert_eq!(post.notes.len(), 1, "{:?}", post.notes);
    assert!(post.notes[0].contains("data/seed.bin"), "{:?}", post.notes);
}

#[test]
fn a_buffer_object_whose_file_is_bigger_than_it_is_refused() {
    let pack = Pack::from_zip_bytes(
        "buffer.zip",
        crate::pack::tests::zip(&[
            (
                "shaders/shaders.properties",
                b"bufferObject.2 = 4 data/seed.bin".to_vec(),
            ),
            ("shaders/data/seed.bin", (0..16).collect::<Vec<u8>>()),
        ]),
    )
    .unwrap();
    let macros = Macros::standard();
    let properties = Properties::parse("bufferObject.2 = 4 data/seed.bin", &macros);
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.buffer_objects.is_empty());
    assert_eq!(post.notes.len(), 1, "{:?}", post.notes);
    assert!(post.notes[0].contains("bigger"), "{:?}", post.notes);
}

#[test]
fn a_buffer_object_whose_file_leaves_the_pack_is_refused() {
    let pack = Pack::from_zip_bytes(
        "buffer.zip",
        crate::pack::tests::zip(&[(
            "shaders/shaders.properties",
            "bufferObject.2 = 16 ../seed.bin",
        )]),
    )
    .unwrap();
    let macros = Macros::standard();
    let properties = Properties::parse("bufferObject.2 = 16 ../seed.bin", &macros);
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.buffer_objects.is_empty());
    assert_eq!(post.notes.len(), 1, "{:?}", post.notes);
}

#[test]
fn buffer_objects_and_images_parse() {
    assert_eq!(BufferObject::parse("4096"), Some(BufferObject::Bytes(4096)));
    assert_eq!(
        BufferObject::parse("64 false 1.0 1.0"),
        Some(BufferObject::Bytes(64))
    );
    assert_eq!(
        BufferObject::parse("16 true 0.5 0.25"),
        Some(BufferObject::PerPixel {
            bytes: 16,
            scale: [0.5, 0.25]
        })
    );
    assert_eq!(BufferObject::parse("16 true 0.5"), None);
    assert_eq!(BufferObject::parse("many"), None);
    let voxels = CustomImage::parse(
        "voxels",
        "voxelSampler RED_INTEGER R32UI UNSIGNED_INT true false 64 32 16",
    )
    .unwrap();
    assert_eq!(voxels.sampler.as_deref(), Some("voxelSampler"));
    assert_eq!(voxels.size, ImageSize::Volume([64, 32, 16]));
    assert!(voxels.clear);
    let half =
        CustomImage::parse("half", "none RGBA RGBA16F HALF_FLOAT false true 0.5 0.5").unwrap();
    assert_eq!(
        (half.sampler, half.size),
        (None, ImageSize::Relative([0.5, 0.5]))
    );
    assert!(!half.clear);
    assert!(CustomImage::parse("bad", "none RGBA RGBA17Q HALF_FLOAT false true 0.5 0.5").is_none());
    assert!(CustomImage::parse("short", "none RGBA RGBA16F HALF_FLOAT false").is_none());
    let flat = CustomImage::parse("flat", "none RGBA RGBA8 BYTE false false 8 8 1").unwrap();
    assert!(flat.is_3d());
    assert_eq!(flat.extent([1, 1]), [8, 8, 1]);
    assert!(
        !CustomImage::parse("plain", "none RGBA RGBA8 BYTE false false 8 8")
            .unwrap()
            .is_3d()
    );
    // One size: a 1D image, a table read by index through its sampler.
    let table = CustomImage::parse(
        "imgTable",
        "texTable RED_INTEGER R32UI UNSIGNED_INT false false 4096",
    )
    .unwrap();
    assert_eq!(table.sampler.as_deref(), Some("texTable"));
    assert_eq!(table.size, ImageSize::Line(4096));
    assert!(table.is_1d() && !table.is_3d());
    assert_eq!(table.extent([1920, 1080]), [4096, 1, 1]);
    assert!(!flat.is_1d());
    // A relative size needs both.
    assert!(CustomImage::parse("r", "none RGBA RGBA8 BYTE false true 0.5").is_none());
}

/// A pack's 1D image and its sampler: the image is loaded, its `uimage1D` declaration
/// gets the image's format, and the program reading both translates.
#[test]
fn a_1d_image_and_its_sampler_load() {
    let properties = "image.imgTable = texTable RED_INTEGER R32UI UNSIGNED_INT false false 64\n";
    let csh = "#version 430\nlayout(local_size_x = 64) in;\nwriteonly uniform uimage1D imgTable;\n\
                   void main() { imageStore(imgTable, int(gl_GlobalInvocationID.x), uvec4(gl_GlobalInvocationID.x)); }\n";
    let fsh = "#version 430\nuniform usampler1D texTable;\nuniform int blockId;\n\
                   /* RENDERTARGETS: 0 */\nlayout(location = 0) out vec4 color;\n\
                   void main() { color = vec4(texelFetch(texTable, blockId % 64, 0).r); }\n";
    let vsh =
        "#version 430\nout vec2 uv;\nvoid main() { uv = vec2(0.0); gl_Position = ftransform(); }\n";
    let pack = Pack::from_zip_bytes(
        "table.zip",
        crate::pack::tests::zip(&[
            ("shaders/shaders.properties", properties),
            ("shaders/setup.csh", csh),
            ("shaders/composite.vsh", vsh),
            ("shaders/composite.fsh", fsh),
        ]),
    )
    .unwrap();
    let mut macros = Macros::standard();
    let (properties, notes) = crate::read_properties(&pack, &mut macros);
    assert!(notes.is_empty(), "{notes:?}");
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    assert_eq!(post.images.len(), 1);
    assert!(post.images[0].is_1d());
    let composite = post
        .programs
        .iter()
        .find(|p| p.name == "composite")
        .unwrap();
    let program = composite.program.as_ref().unwrap();
    let sampler = program
        .interface
        .samplers
        .iter()
        .find(|s| s.name == "texTable")
        .unwrap();
    assert_eq!(sampler.ty, "usampler1D");
}

/// A storage buffer declared smaller than the block a stage binds it as: the block's size
/// as the stage lays it out is what the buffer needs (std430 rounds a block to its
/// largest member's alignment), the most of every stage and program that binds it.
#[test]
fn storage_buffers_need_their_blocks_size() {
    let compute = "#version 430\nlayout(local_size_x = 1) in;\n\
                       layout(std430, binding = 0) buffer Sums { vec4 a; vec4 b; float c; } sums;\n\
                       layout(std430, binding = 1) buffer Cells { uint count; uvec4 cells[3]; } grid;\n\
                       void main() {\n    sums.c = sums.a.x + float(grid.count + grid.cells[0].x);\n}\n";
    let fsh = "#version 430\nlayout(std430, binding = 0) buffer Sums { vec4 a; } sums;\n\
                   uniform sampler2D colortex0;\nvarying vec2 uv;\n\
                   void main() {\n/* DRAWBUFFERS:3 */\n\
                   gl_FragData[0] = texture2D(colortex0, uv) + sums.a;\n}\n";
    let pack = Pack::from_zip_bytes(
        "t",
        zip(&[
            ("shaders/composite.vsh", VSH),
            ("shaders/composite.fsh", fsh),
            ("shaders/composite.csh", compute),
        ]),
    )
    .unwrap();
    let macros = Macros::standard();
    let properties = Properties::parse("bufferObject.0 = 40\nbufferObject.1 = 4\n", &macros);
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    assert_eq!(post.programs[0].compute.len(), 1);
    // `Sums`: 36 bytes rounded to vec4's 16; `Cells`: a uint padded to the array's 16,
    // then three elements.
    assert_eq!(
        post.buffer_minimums(),
        std::collections::BTreeMap::from([(0, 48), (1, 64)])
    );
}

#[test]
fn buffer_sizes_are_bounded() {
    let relative = BufferSize::parse("0.5 0.25").unwrap();
    assert_eq!(relative.resolve([1920, 1080]), [960, 270]);
    assert_eq!(
        BufferSize::parse("1e30 1.0").unwrap().resolve([1920, 1080])[0],
        BufferSize::MAX
    );
    assert_eq!(BufferSize::parse("inf 1.0"), None);
    assert_eq!(BufferSize::parse("-0.5 1.0"), None);
    assert_eq!(
        BufferSize::parse("100000 0").unwrap().resolve([1, 1]),
        [BufferSize::MAX, 1]
    );
}

/// `blend.<program>` blends every buffer a composite-style program writes, while
/// `blend.<program>.<buffer>` does not apply to them (Iris 1.11.7, probed: a buffer's `off`
/// under a program blend still blends, and a buffer's factors alone do not).
#[test]
fn composite_programs_blend_as_their_program_says() {
    let pack = Pack::from_zip_bytes(
        "t",
        zip(&[
            ("shaders/deferred.vsh", VSH),
            ("shaders/deferred.fsh", FSH),
            ("shaders/composite.vsh", VSH),
            ("shaders/composite.fsh", FSH),
            ("shaders/composite1.vsh", VSH),
            ("shaders/composite1.fsh", FSH),
            ("shaders/composite2.vsh", VSH),
            ("shaders/composite2.fsh", FSH),
        ]),
    )
    .unwrap();
    let properties = Properties::parse(
        "blend.deferred = ONE ONE ZERO ONE
blend.composite = SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO
\
             blend.composite.colortex3 = off
blend.composite1.colortex3 = ONE ONE ONE ONE
\
             blend.composite2 = off
",
        &Macros::default(),
    );
    let post = load_post(
        &pack,
        "",
        &properties,
        &Macros::standard(),
        &GameInputs::default(),
    );
    use Factor::*;
    let blends: Vec<(&str, Option<Blend>, usize)> = post
        .programs
        .iter()
        .map(|p| (p.name.as_str(), p.blend, p.buffer_blends.len()))
        .collect();
    assert_eq!(
        blends,
        [
            ("deferred", Some([One, One, Zero, One]), 0),
            (
                "composite",
                Some([SrcAlpha, OneMinusSrcAlpha, One, Zero]),
                0
            ),
            ("composite1", None, 0),
            ("composite2", None, 0),
        ]
    );
}

#[test]
fn programs_load_in_order_with_their_settings() {
    let pack = Pack::from_zip_bytes(
        "t",
        zip(&[
            ("shaders/composite.vsh", VSH),
            ("shaders/composite.fsh", FSH),
            ("shaders/composite2.vsh", VSH),
            ("shaders/composite2.fsh", FSH),
            ("shaders/deferred.vsh", VSH),
            (
                "shaders/deferred.fsh",
                "#version 120\nconst bool colortex5MipmapEnabled = true;\n\
                     void main() { gl_FragColor = vec4(1.0); }\n",
            ),
            ("shaders/composite1.fsh", FSH),
            ("shaders/composite3.vsh", VSH),
            ("shaders/composite3.fsh", FSH),
            ("shaders/composite4.vsh", VSH),
            ("shaders/composite4.fsh", FSH),
            ("shaders/composite4.gsh", "x"),
            ("shaders/composite6.vsh", VSH),
            ("shaders/composite6.fsh", FSH),
            ("shaders/composite6.tcs", "x"),
            ("shaders/composite5.vsh", VSH),
            (
                "shaders/composite5.fsh",
                "#version 120\nvoid main() { undefined(); }\n",
            ),
            ("shaders/final.vsh", VSH),
            ("shaders/final.fsh", FSH),
            ("shaders/world-1/final.vsh", VSH),
            ("shaders/world-1/final.fsh", FSH),
        ]),
    )
    .unwrap();
    let properties = Properties::parse(
        "program.composite3.enabled = HQ && !LOW\nflip.composite2.gaux1=true\n\
             flip.composite.colortex3 = false\nflip.composite_pre.colortex1=true\n",
        &Macros::default(),
    );
    assert_eq!(dimension_folder(&pack, 0), "");
    assert_eq!(dimension_folder(&pack, -1), "world-1");
    let post = load_post(
        &pack,
        "",
        &properties,
        &Macros::standard(),
        &GameInputs::default(),
    );
    let names: Vec<&str> = post.programs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["deferred", "composite", "composite2", "final"]);
    let p = &post.programs;
    assert_eq!(p[0].buffers, [0]);
    assert_eq!((p[0].mipmaps, p[1].mipmaps), (1 << 5, 0));
    assert_eq!(p[1].buffers, [3]);
    assert_eq!(p[1].flips, [(3, false)]);
    assert_eq!(p[2].flips, [(4, true)]);
    assert_eq!(post.composite_pre, [(1, true)]);
    assert_eq!(p[3].group, Group::Final);
    let notes = post.notes.join("\n");
    assert!(
        notes.contains(
            "composite4: uses a geometry stage (supported for the shadow pass's terrain and entities only)"
        ),
        "{notes}"
    );
    assert!(
        notes.contains("composite6: uses a tessellation stage (unsupported); skipped"),
        "{notes}"
    );
    assert!(notes.contains("composite5.fsh:2:"), "{notes}");
    assert!(notes.contains("composite5: skipped"), "{notes}");

    let mut macros = Macros::standard();
    macros.define("HQ", "");
    let post = load_post(
        &pack,
        "world-1",
        &properties,
        &macros,
        &GameInputs::default(),
    );
    let names: Vec<&str> = post.programs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["final"]);
    let post = load_post(&pack, "", &properties, &macros, &GameInputs::default());
    assert!(post.programs.iter().any(|p| p.name == "composite3"));
}

#[test]
fn scale_keys_give_composite_style_programs_a_viewport() {
    let names = [
        "deferred",
        "composite",
        "composite1",
        "composite2",
        "composite3",
        "final",
    ];
    let files: Vec<(String, &str)> = names
        .iter()
        .flat_map(|n| {
            [
                (format!("shaders/{n}.vsh"), VSH),
                (format!("shaders/{n}.fsh"), FSH),
            ]
        })
        .collect();
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (n.as_str(), *t)).collect();
    let pack = Pack::from_zip_bytes("t", zip(&files)).unwrap();
    let properties = Properties::parse(
        "scale.deferred = 0.5\nscale.composite = 0.25 0.5 0.25\nscale.composite1 = 2\n\
             scale.composite2 = 0.5 0.5\nscale.final = 0.5\n",
        &Macros::default(),
    );
    let post = load_post(
        &pack,
        "",
        &properties,
        &Macros::standard(),
        &GameInputs::default(),
    );
    let scales: Vec<(&str, [f32; 3])> = post
        .programs
        .iter()
        .map(|p| (p.name.as_str(), p.scale))
        .collect();
    assert_eq!(
        scales,
        [
            ("deferred", [0.5, 0.0, 0.0]),
            ("composite", [0.25, 0.5, 0.25]),
            // Not a scale, an offset missing, a program that draws the screen: all of it.
            ("composite1", FULL),
            ("composite2", FULL),
            ("composite3", FULL),
            ("final", FULL),
        ]
    );
}

#[test]
fn image_declarations_get_their_format_once() {
    let csh = |decl: &str| {
        format!(
            "#version 430\nlayout(local_size_x = 1) in;\n{decl}\nvoid main() {{ imageStore(voxels, ivec3(0), uvec4(1u)); }}\n"
        )
    };
    let bare = csh("writeonly uniform uimage3D voxels;");
    let split = csh("layout(r32ui)\nwriteonly uniform uimage3D voxels;");
    let pack = Pack::from_zip_bytes(
        "P.zip",
        zip(&[
            ("shaders/composite.vsh", VSH),
            (
                "shaders/composite.fsh",
                "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }\n",
            ),
            ("shaders/composite.csh", &bare),
            ("shaders/composite_a.csh", &split),
        ]),
    )
    .unwrap();
    let properties = Properties::parse(
        "image.voxels = none RED_INTEGER R32UI UNSIGNED_INT false false 4 4 4\n",
        &Macros::standard(),
    );
    let post = load_post(
        &pack,
        "",
        &properties,
        &Macros::standard(),
        &GameInputs::default(),
    );
    let compute: Vec<&str> = post.programs[0]
        .compute
        .iter()
        .map(|c| c.0.as_str())
        .collect();
    assert_eq!(compute, ["composite", "composite_a"], "{:?}", post.notes);
}

/// Without RENDERTARGETS or DRAWBUFFERS, a program writes colortex0 only, whatever outputs it
/// assigns, while the shadow program's outputs 0 and 1 still write shadowcolor0 and 1. The
/// programs are those of probe pack p8107 run in Iris 1.11.7 (the PR has the readings).
#[test]
fn a_program_without_a_directive_writes_buffer_0_only() {
    let deferred = "#version 120\nuniform sampler2D colortex0;\nvarying vec2 uv;\nvoid main() {\n\
                        gl_FragData[0] = texture2D(colortex0, uv);\n\
                        gl_FragData[3] = vec4(1.1875);\ngl_FragData[7] = vec4(1.4375);\n}\n";
    let composite = "#version 330 compatibility\nuniform sampler2D colortex0;\nin vec2 uv;\n\
                         void main() {\ngl_FragData[0] = texture(colortex0, uv);\n\
                         gl_FragData[4] = vec4(2.25);\ngl_FragData[5] = vec4(2.3125);\n}\n";
    let composite1 = "#version 330 compatibility\nuniform sampler2D colortex0;\nin vec2 uv;\n\
                          layout(location = 0) out vec4 o0;\nlayout(location = 2) out vec4 o2;\n\
                          void main() {\no0 = texture(colortex0, uv);\no2 = vec4(3.125);\n}\n";
    let composite3 = "#version 330 compatibility\nuniform sampler2D colortex0;\nin vec2 uv;\n\
                          /* RENDERTARGETS: 0,12 */\nvoid main() {\n\
                          gl_FragData[0] = texture(colortex0, uv);\ngl_FragData[1] = vec4(6.5);\n}\n";
    let terrain_vsh = "#version 120\nvarying vec2 texcoord;\nvarying vec4 color;\nvoid main() {\n\
                           gl_Position = ftransform();\n\
                           texcoord = (gl_TextureMatrix[0] * gl_MultiTexCoord0).xy;\ncolor = gl_Color;\n}\n";
    let terrain = "#version 120\nuniform sampler2D texture;\nvarying vec2 texcoord;\n\
                       varying vec4 color;\nvoid main() {\n\
                       vec4 c = texture2D(texture, texcoord) * color;\nif (c.a < 0.1) discard;\n\
                       gl_FragData[0] = c;\ngl_FragData[6] = vec4(5.0);\n}\n";
    let shadow_vsh = "#version 120\nvoid main() {\ngl_Position = ftransform();\n}\n";
    let shadow = "#version 120\nvoid main() {\n\
                      gl_FragData[0] = vec4(0.25);\ngl_FragData[1] = vec4(0.5);\n}\n";
    let prepare = "#version 120\nvoid main() {\n\
                       gl_FragData[0] = vec4(0.375);\ngl_FragData[2] = vec4(8.5);\n}\n";
    let shadowcomp = "#version 120\nvoid main() {\n\
                          gl_FragData[0] = vec4(0.75);\ngl_FragData[1] = vec4(0.875);\n}\n";
    let reads_shadow = "#version 120\nuniform sampler2D shadowcolor1;\nvarying vec2 uv;\n\
                            void main() { gl_FragColor = texture2D(shadowcolor1, uv); }\n";
    let pack = Pack::from_zip_bytes(
        "t",
        zip(&[
            ("shaders/deferred.vsh", VSH),
            ("shaders/deferred.fsh", deferred),
            ("shaders/composite.vsh", VSH),
            ("shaders/composite.fsh", composite),
            ("shaders/composite1.vsh", VSH),
            ("shaders/composite1.fsh", composite1),
            ("shaders/composite3.vsh", VSH),
            ("shaders/composite3.fsh", composite3),
            ("shaders/gbuffers_terrain.vsh", terrain_vsh),
            ("shaders/gbuffers_terrain.fsh", terrain),
            ("shaders/shadow.vsh", shadow_vsh),
            ("shaders/shadow.fsh", shadow),
            ("shaders/prepare.vsh", VSH),
            ("shaders/prepare.fsh", prepare),
            ("shaders/shadowcomp.vsh", VSH),
            ("shaders/shadowcomp.fsh", shadowcomp),
            ("shaders/final.vsh", VSH),
            ("shaders/final.fsh", reads_shadow),
        ]),
    )
    .unwrap();
    let game = colored_vertices();
    let inputs = GameInputs {
        terrain: Some(game.clone()),
        entities: Some(game),
        ..Default::default()
    };
    let post = load_post(
        &pack,
        "",
        &Properties::default(),
        &Macros::standard(),
        &inputs,
    );
    let written: Vec<(&str, &[u32])> = (post.programs.iter())
        .chain(&post.terrain)
        .chain(&post.shadow)
        .chain(&post.shadow_comp)
        .map(|p| (p.name.as_str(), &p.buffers[..]))
        .collect();
    assert_eq!(
        written,
        [
            ("prepare", &[0][..]),
            ("deferred", &[0]),
            ("composite", &[0]),
            ("composite1", &[0]),
            ("composite3", &[0, 12]),
            ("final", &[0]),
            ("gbuffers_terrain", &[0]),
            ("shadow", &[0, 1]),
            ("shadowcomp", &[0, 1]),
        ],
        "{:?}",
        post.notes
    );
}

include!("tests/shadow_and_terrain.rs");
