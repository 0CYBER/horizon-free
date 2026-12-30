//! Schema 1 of `horizon-shaders.toml` and the `.hshader` package.
use horizon_shader_api::{
    MANIFEST, Manifest, OptionKind, Pack, PageItem, SkyClouds, TextureSource,
};
use std::{collections::BTreeMap, path::Path};

fn sample_dir() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/samples/schema-1"
    ))
}

fn sample_text() -> String {
    std::fs::read_to_string(sample_dir().join(MANIFEST)).unwrap()
}

fn refused(text: &str) -> String {
    Manifest::parse(text).expect_err("should be refused")
}

/// `[frame] antialiasing = "engine"` is asked for by a pack with `[[post]]`, and nothing else is known.
#[test]
fn engine_antialiasing_is_asked_for_under_a_post_chain() {
    assert!(!Manifest::parse(&sample_text()).unwrap().engine_antialiasing);
    let text = |who: &str| format!("{SMALLEST}[frame]\nantialiasing = \"{who}\"\n");
    assert!(
        Manifest::parse(&text("engine"))
            .unwrap()
            .engine_antialiasing
    );
    assert!(refused(&text("temporal")).contains("frame.antialiasing \"temporal\""));
    let sky = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n\
               [sky]\nfile = \"s.wgsl\"\n[frame]\nantialiasing = \"engine\"\n";
    assert!(refused(sky).contains("frame.antialiasing needs [[post]]"));
}

/// `[frame] option` names the option that switches the pack off at 0.
#[test]
fn a_pack_names_the_option_it_runs_by() {
    let text = |id: &str| {
        format!(
            "{SMALLEST}[frame]\noption = \"{id}\"\n[[options]]\nid = \"on\"\nname = \"On\"\n\
             type = \"bool\"\ndefault = true\n"
        )
    };
    assert_eq!(Manifest::parse(&text("on")).unwrap().runs_while, Some(0));
    assert_eq!(Manifest::parse(SMALLEST).unwrap().runs_while, None);
    assert!(refused(&text("off")).contains("frame.option: `off` is no option"));
}

#[test]
fn reads_every_key_of_schema_1() {
    let m = Manifest::parse(&sample_text()).unwrap();
    assert_eq!(
        (m.id.as_str(), m.name.as_str(), m.version.as_str()),
        ("sample_pack", "Sample Pack", "1.0.0")
    );
    assert_eq!(m.authors, ["Horizon"]);
    assert_eq!(m.license.as_deref(), Some("MIT"));
    assert_eq!(m.sky.as_ref().unwrap().file, "sky.wgsl");
    assert_eq!(
        m.material.as_ref().unwrap().name.as_deref(),
        Some("Terrain")
    );
    let post: Vec<_> = m.post.iter().map(|s| s.file.as_str()).collect();
    assert_eq!(post, ["post/grade.wgsl", "post/vignette.wgsl"]);
    assert_eq!(
        m.files(),
        [
            "common.wgsl",
            "sky.wgsl",
            "material.wgsl",
            "post/grade.wgsl",
            "post/vignette.wgsl"
        ]
    );
    let kinds: Vec<_> = m.options.iter().map(|o| (o.id.as_str(), &o.kind)).collect();
    assert_eq!(
        kinds,
        [
            (
                "saturation",
                &OptionKind::Float {
                    default: 1.1,
                    min: 0.0,
                    max: 2.0,
                    step: 0.05
                }
            ),
            ("reflections", &OptionKind::Bool { default: true }),
            ("vignette", &OptionKind::Bool { default: true }),
            (
                "samples",
                &OptionKind::Int {
                    default: 4,
                    min: 1,
                    max: 16
                }
            ),
            (
                "tonemap",
                &OptionKind::Choice {
                    values: vec!["None".into(), "Soft".into(), "Filmic".into()],
                    default: 1
                }
            ),
        ]
    );
    let types: Vec<_> = m.options.iter().map(|o| o.kind.wgsl_type()).collect();
    assert_eq!(types, ["f32", "bool", "bool", "i32", "u32"]);
    let constants: Vec<_> = m
        .options
        .iter()
        .map(|o| o.kind.default_constant())
        .collect();
    assert_eq!(constants, [f64::from(1.1f32), 1.0, 1.0, 4.0, 1.0]);
    assert_eq!(m.tags.len(), 1);
    assert_eq!(m.tags[0].id, "glass");
    assert_eq!(m.budget.gpu_ms, Some(1.5));
    let option = m.reflection.as_ref().and_then(|r| r.option.as_deref());
    assert_eq!(option, Some("reflections"));
    let shadow = m.shadow.as_ref().unwrap();
    assert_eq!((shadow.resolution, shadow.distance), (1024, 96.0));
}

#[test]
fn a_shadow_map_stays_in_range_and_needs_a_stage_to_read_it() {
    let refused = |shadow: &str, needle: &str| {
        let mut text = sample_text();
        text = text.replace("resolution = 1024\ndistance = 96.0", shadow);
        text = text.replace("resolution = 1024\r\ndistance = 96.0", shadow);
        let e = Manifest::parse(&text).unwrap_err().to_string();
        assert!(e.contains(needle), "{e}");
    };
    refused("resolution = 64", "shadow.resolution");
    refused("distance = 8.0", "shadow.distance");
    let m = Manifest::parse(
        "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
         [sky]\nfile = \"s.wgsl\"\n[shadow]\n",
    );
    assert!(m.unwrap_err().to_string().contains("[shadow] needs"));
}

#[test]
fn the_shadow_map_may_follow_options() {
    let with = |keys: &str| {
        let sizes = "[[options]]\nid = \"shadow_size\"\nname = \"Size\"\ntype = \"choice\"\n\
                     values = [\"1024\", \"2048\", \"4096\"]\ndefault = \"2048\"\n\
                     [[options]]\nid = \"shadow_reach\"\nname = \"Reach\"\ntype = \"int\"\n\
                     default = 128\nmin = 64\nmax = 256\n";
        let text = sample_text().replace("distance = 96.0", &format!("distance = 96.0\n{keys}"));
        format!("{text}\n{sizes}")
    };
    let m = Manifest::parse(&with(
        "option = \"reflections\"\nresolution_option = \"shadow_size\"\n\
         distance_option = \"shadow_reach\"\nentities_option = \"reflections\"\n",
    ))
    .unwrap();
    let s = m.shadow.unwrap();
    assert_eq!(
        (
            s.option.as_deref(),
            s.resolution_option.as_deref(),
            s.distance_option.as_deref(),
            s.entities_option.as_deref()
        ),
        (
            Some("reflections"),
            Some("shadow_size"),
            Some("shadow_reach"),
            Some("reflections")
        )
    );
    let cases = [
        (
            "option = \"shadows\"\n",
            "shadow.option: `shadows` is no option",
        ),
        (
            "entities_option = \"mob_shadows\"\n",
            "shadow.entities_option: `mob_shadows` is no bool option",
        ),
        // A choice's first value would read as off.
        (
            "entities_option = \"shadow_size\"\n",
            "shadow.entities_option: `shadow_size` is no bool option",
        ),
        // An int below 256 texels, words, a float.
        (
            "resolution_option = \"samples\"\n",
            "shadow.resolution_option: `samples`",
        ),
        (
            "resolution_option = \"tonemap\"\n",
            "shadow.resolution_option: `tonemap`",
        ),
        (
            "resolution_option = \"saturation\"\n",
            "shadow.resolution_option: `saturation`",
        ),
        // 1024 blocks and more.
        (
            "distance_option = \"shadow_size\"\n",
            "shadow.distance_option: `shadow_size`",
        ),
    ];
    for (keys, needle) in cases {
        let e = refused(&with(keys));
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
    }
}

fn material_manifest(rest: &str) -> Result<Manifest, String> {
    Manifest::parse(&format!(
        "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
         [material]\nfile = \"m.wgsl\"\n{rest}"
    ))
}

fn refuses_material(rest: &str, needle: &str) {
    let e = material_manifest(rest).unwrap_err();
    assert!(e.contains(needle), "{e}");
}

#[test]
fn material_ids_go_by_the_first_entry_and_may_cut_shadows_whole() {
    let m = material_manifest(
        "[shadow]\nsolid_materials = [7]\n\
         [[materials]]\nid = 7\nsprites = [\"block/oak_leaves\", \"block/*_*_leaves\"]\n\
         [[materials]]\nid = 8\nsprites = [\"block/*_leaves\", \"mod:*\"]\n",
    )
    .unwrap();
    assert_eq!(m.shadow.as_ref().unwrap().solid_materials, [7]);
    let sprites = [
        ("minecraft:block/dark_oak_leaves", 1),
        ("minecraft:block/birch_leaves", 2),
        // One layer under two names, in either order: the earlier entry decides.
        ("minecraft:block/birch_leaves", 3),
        ("minecraft:block/oak_leaves", 3),
        ("mod:anything", 4),
        ("minecraft:block/stone", 5),
    ];
    assert_eq!(
        m.sprite_materials(sprites),
        [(1, 7), (2, 8), (3, 7), (4, 8)]
    );

    refuses_material("[[materials]]\nid = 0\nsprites = [\"a\"]\n", "1..=65535");
    refuses_material(
        "[[materials]]\nid = 65536\nsprites = [\"a\"]\n",
        "1..=65535",
    );
    refuses_material(
        "[[materials]]\nid = 1\nsprites = []\n",
        "needs sprites or blocks",
    );
    refuses_material(
        "[[materials]]\nid = 1\nblocks = [\"oak log\"]\n",
        "has a space",
    );
    refuses_material(
        "[shadow]\nsolid_materials = [3]\n",
        "no [[materials]] entry",
    );

    // Without a material stage, only the shadow pass can read the ids.
    let post_only = |rest: &str| {
        Manifest::parse(&format!(
            "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
             [[post]]\nfile = \"p.wgsl\"\n[[materials]]\nid = 7\nsprites = [\"a\"]\n{rest}"
        ))
    };
    assert!(post_only("[shadow]\nsolid_materials = [7]\n").is_ok());
    assert!(
        post_only("")
            .unwrap_err()
            .to_string()
            .contains("materials are read")
    );
}

#[test]
fn sprite_tags_name_sprites_with_one_wildcard() {
    let mut m = Manifest::parse(&sample_text()).unwrap();
    m.tags.push(horizon_shader_api::SpriteTag {
        id: "ice".into(),
        sprites: vec!["minecraft:block/*ice".into()],
    });
    let sprites = [
        ("minecraft:block/stone", 0),
        ("minecraft:block/glass", 1),
        ("minecraft:block/red_stained_glass", 2),
        ("minecraft:block/red_stained_glass_pane_top", 3),
        ("minecraft:block/packed_ice", 4),
        ("minecraft:block/ice", 5),
    ];
    assert_eq!(
        m.sprite_tags(sprites.iter().rev().copied()),
        [(1, 1), (2, 1), (4, 2), (5, 2)]
    );
    // Two names on one layer (identical stills share it) give one entry, tags merged.
    let shared = [
        ("minecraft:block/glass", 7),
        ("minecraft:block/packed_ice", 7),
    ];
    assert_eq!(m.sprite_tags(shared), [(7, 3)]);
}

#[test]
fn the_smallest_manifest() {
    let m = Manifest::parse(
        "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n[[post]]\nfile = \"a.wgsl\"\n",
    )
    .unwrap();
    assert!(m.sky.is_none() && m.options.is_empty() && m.budget.gpu_ms.is_none());
}

#[test]
fn refuses_what_this_build_does_not_read() {
    let text = sample_text();
    let cases = [
        (text.replace("schema = 1", "schema = 2"), "schema 2"),
        (
            text.replace("api = \"0.2\"", "api = \"0.3\""),
            "needs shader API 0.3; this Horizon serves 0.2",
        ),
        // The line before, retired when 0.2 came on by default.
        (
            text.replace("api = \"0.2\"", "api = \"0.1\""),
            "needs shader API 0.1; this Horizon serves 0.2",
        ),
        (
            text.replace("\"sample_pack\"", "\"Sample\""),
            "is not [a-z0-9_]",
        ),
        (
            text.replace("license = \"MIT\"", "licence = \"MIT\""),
            "unknown field",
        ),
        (
            text.replace(
                "[\"minecraft:block/glass\", \"block/*_stained_glass\"]",
                "[]",
            ),
            "needs sprites",
        ),
        (
            text.replace("\"block/*_stained_glass\"", "\"block/*_*\""),
            "at most one *",
        ),
        (
            text.replace("gpu_ms = 1.5", "gpu_ms = 40.0"),
            "budget.gpu_ms",
        ),
        (
            text.replace("\"common.wgsl\"", "\"../common.wgsl\""),
            "not a plain path",
        ),
        (
            text.replace("\"sky.wgsl\"", "\"sky.glsl\""),
            "not a plain path to a .wgsl",
        ),
        (
            text.replace("id = \"samples\"", "id = \"vignette\""),
            "declared twice",
        ),
        (
            text.replace("id = \"samples\"", "id = \"horizon_samples\""),
            "WGSL identifier",
        ),
        (
            text.replace("default = \"Soft\"", "default = \"Hard\""),
            "one of the values",
        ),
        (
            text.replace("default = 1.1", "default = 3.0"),
            "default in [0, 2]",
        ),
        (
            text.replace("default = 4", "default = 4.5"),
            "not a 32-bit integer",
        ),
        (
            text.replace("type = \"bool\"", "type = \"color\""),
            "is not bool",
        ),
        (
            text.replace("default = true", "default = true\nmin = 0"),
            "doesn't apply",
        ),
        (
            text.replace("option = \"reflections\"", "option = \"mirror\""),
            "reflection.option: `mirror` is no option",
        ),
    ];
    for (text, needle) in cases {
        let e = refused(&text);
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
        assert!(e.starts_with(MANIFEST), "{e}");
    }
    let no_stage = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n";
    assert!(refused(no_stage).contains("no stage"));
    let mirror = format!("{no_stage}[sky]\nfile = \"sky.wgsl\"\n[reflection]\n");
    assert!(refused(&mirror).contains("[reflection] needs [material]"));
    let many = (0..41).map(|i| format!("[[post]]\nfile = \"p{i}.wgsl\"\n"));
    assert!(refused(&format!("{no_stage}{}", many.collect::<String>())).contains("41 post passes"));
}

#[test]
fn reads_the_sample_folder_and_its_package_alike() {
    let folder = Pack::read(sample_dir()).unwrap();
    assert_eq!(folder.files.len(), 7);
    assert!(
        folder
            .source("post/grade.wgsl")
            .unwrap()
            .contains("fn post")
    );
    let bytes = folder.package().unwrap();
    assert_eq!(
        bytes,
        folder.package().unwrap(),
        "packaging is reproducible"
    );
    let dir = std::env::temp_dir().join(format!("horizon-shader-api-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sample_pack.hshader");
    std::fs::write(&path, &bytes).unwrap();
    let packaged = Pack::read(&path).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(packaged.files, folder.files);
    assert_eq!(packaged.manifest, folder.manifest);
}

#[test]
fn refuses_files_a_pack_does_not_use() {
    let base = || -> BTreeMap<String, Vec<u8>> { Pack::read(sample_dir()).unwrap().files };
    let mut files = base();
    files.insert("old.wgsl".into(), b"fn f() {}".to_vec());
    assert!(
        Pack::from_files(files)
            .unwrap_err()
            .contains("old.wgsl is not used")
    );
    let mut files = base();
    files.insert("run.sh".into(), Vec::new());
    assert!(
        Pack::from_files(files)
            .unwrap_err()
            .contains("run.sh: a pack holds only")
    );
    let mut files = base();
    files.remove("sky.wgsl");
    assert!(
        Pack::from_files(files)
            .unwrap_err()
            .contains("sky.wgsl: named in")
    );
    let mut files = base();
    files.insert("sky.wgsl".into(), vec![0xff, 0xfe]);
    assert!(Pack::from_files(files).unwrap_err().contains("not UTF-8"));
    let mut files = base();
    files.insert("post/grade.wgsl".into(), vec![b' '; 300 << 10]);
    assert!(
        Pack::from_files(files)
            .unwrap_err()
            .contains("over 256 KiB")
    );
    let mut files = base();
    files.remove(MANIFEST);
    assert!(
        Pack::from_files(files)
            .unwrap_err()
            .contains("missing at the pack's root")
    );
}

#[test]
fn fog_is_no_stage_s_key() {
    let with_fog = |stage: &str| {
        format!(
            "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1.0.0\"\napi = \"0.2\"\n\n{stage}\nfile = \"a.wgsl\"\nfog = false\n"
        )
    };
    for stage in ["[material]", "[sky]", "[[post]]"] {
        let e = horizon_shader_api::Manifest::parse(&with_fog(stage)).unwrap_err();
        assert!(
            e.contains("[material] fog is gone: [frame] fog = \"pack\""),
            "{e}"
        );
    }
}

#[test]
fn a_sky_can_keep_or_replace_minecrafts_clouds_sun_moon_and_stars() {
    let manifest = |stages: &str| {
        Manifest::parse(&format!(
            "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n{stages}"
        ))
    };
    let m = manifest(
        "[sky]\nfile = \"s.wgsl\"\nclouds = false\nsun = false\nmoon = false\nstars = true\n",
    )
    .unwrap();
    let sky = m.sky.unwrap();
    assert_eq!(
        (sky.clouds, sky.sun, sky.moon, sky.stars),
        (Some(SkyClouds::Off), Some(false), Some(false), Some(true))
    );
    let m = manifest("[sky]\nfile = \"s.wgsl\"\nclouds = true\n").unwrap();
    assert_eq!(m.sky.unwrap().clouds, Some(SkyClouds::On));
    let m = manifest("[sky]\nfile = \"s.wgsl\"\n").unwrap();
    let sky = m.sky.unwrap();
    assert_eq!((sky.clouds, sky.sun, sky.moon), (None, None, None));
    assert_eq!(sky.end_sky, None);
    for value in [true, false] {
        let text = format!("[sky]\nfile = \"sky.wgsl\"\nend_sky = {value}\n");
        assert_eq!(manifest(&text).unwrap().sky.unwrap().end_sky, Some(value));
    }
    for key in ["clouds", "sun", "moon", "stars", "end_sky"] {
        for stages in [
            format!("[material]\nfile = \"m.wgsl\"\n{key} = false\n"),
            format!("[weather]\nfile = \"w.wgsl\"\n{key} = false\n"),
            format!("[material]\nfile = \"m.wgsl\"\n[vertex]\nfile = \"v.wgsl\"\n{key} = false\n"),
        ] {
            let e = manifest(&stages);
            assert!(
                e.unwrap_err().to_string().contains("keys of [sky] only"),
                "{stages}"
            );
        }
    }
}

#[test]
fn sky_clouds_can_be_driven_by_an_option() {
    let manifest = |clouds: &str, options: &str| {
        Manifest::parse(&format!(
            "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
             [sky]\nfile = \"s.wgsl\"\nclouds = {clouds}\n{options}"
        ))
    };
    let bool_opt = "[[options]]\nid = \"vanilla_clouds\"\nname = \"Vanilla clouds\"\n\
                    type = \"bool\"\ndefault = false\n";
    let choice_opt = "[[options]]\nid = \"clouds\"\nname = \"Clouds\"\ntype = \"choice\"\n\
                      values = [\"Off\", \"Vanilla\", \"Volumetric\"]\ndefault = \"Volumetric\"\n";
    let int_opt = "[[options]]\nid = \"cloud_mode\"\nname = \"Cloud mode\"\ntype = \"int\"\n\
                   min = -1\nmax = 2\ndefault = 0\n";
    let float_opt = "[[options]]\nid = \"cloud_density\"\nname = \"Density\"\ntype = \"float\"\n\
                     min = 0.0\nmax = 1.0\ndefault = 0.5\n";

    // Booleans keep exact semantics.
    assert!(SkyClouds::On.shows(&[], &[]));
    assert!(!SkyClouds::Off.shows(&[], &[]));

    // String option id: draws while non-zero.
    let m = manifest("\"vanilla_clouds\"", bool_opt).unwrap();
    let clouds = m.sky.unwrap().clouds.unwrap();
    assert_eq!(clouds, SkyClouds::Option("vanilla_clouds".into()));
    assert_eq!(clouds.option_id(), Some("vanilla_clouds"));
    assert!(!clouds.shows(&m.options, &[]));
    assert!(!clouds.shows(&m.options, &[("vanilla_clouds".into(), 0.0)]));
    assert!(clouds.shows(&m.options, &[("vanilla_clouds".into(), 1.0)]));

    let m = manifest("\"clouds\"", choice_opt).unwrap();
    let clouds = m.sky.unwrap().clouds.unwrap();
    assert!(clouds.shows(&m.options, &[]));
    assert!(!clouds.shows(&m.options, &[("clouds".into(), 0.0)]));
    assert!(clouds.shows(&m.options, &[("clouds".into(), 1.0)]));
    assert!(clouds.shows(&m.options, &[("clouds".into(), 2.0)]));

    // Table form: draws when option value matches one of `values`.
    let m = manifest("{ option = \"clouds\", values = [1] }", choice_opt).unwrap();
    let clouds = m.sky.unwrap().clouds.unwrap();
    assert_eq!(
        clouds,
        SkyClouds::Values {
            option: "clouds".into(),
            values: vec![1],
        }
    );
    assert_eq!(clouds.option_id(), Some("clouds"));
    // Default is index 2 ("Volumetric"), which is not in [1].
    assert!(!clouds.shows(&m.options, &[]));
    assert!(!clouds.shows(&m.options, &[("clouds".into(), 0.0)]));
    assert!(clouds.shows(&m.options, &[("clouds".into(), 1.0)]));
    assert!(!clouds.shows(&m.options, &[("clouds".into(), 2.0)]));

    // Multiple values and negative ints.
    let m = manifest("{ option = \"cloud_mode\", values = [-1, 2] }", int_opt).unwrap();
    let clouds = m.sky.unwrap().clouds.unwrap();
    assert!(!clouds.shows(&m.options, &[]));
    assert!(clouds.shows(&m.options, &[("cloud_mode".into(), -1.0)]));
    assert!(!clouds.shows(&m.options, &[("cloud_mode".into(), 0.0)]));
    assert!(!clouds.shows(&m.options, &[("cloud_mode".into(), 1.0)]));
    assert!(clouds.shows(&m.options, &[("cloud_mode".into(), 2.0)]));

    // Missing option id errors.
    let err = manifest("\"missing\"", "").unwrap_err();
    assert!(err.contains("sky.clouds: `missing` is no option"), "{err}");
    let err = manifest("{ option = \"missing\", values = [1] }", "").unwrap_err();
    assert!(err.contains("sky.clouds: `missing` is no option"), "{err}");

    // Empty and out-of-range values.
    let err = manifest("{ option = \"clouds\", values = [] }", choice_opt).unwrap_err();
    assert!(err.contains("sky.clouds.values: can't be empty"), "{err}");
    for bad in ["-1", "3"] {
        let err = manifest(
            &format!("{{ option = \"clouds\", values = [{bad}] }}"),
            choice_opt,
        )
        .unwrap_err();
        assert!(err.contains("not an index of choice `clouds`"), "{err}");
    }
    for bad in ["-2", "3"] {
        let err = manifest(
            &format!("{{ option = \"cloud_mode\", values = [{bad}] }}"),
            int_opt,
        )
        .unwrap_err();
        assert!(err.contains("not in -1..=2 for int `cloud_mode`"), "{err}");
    }

    // Wrong option kind for table form.
    for opts in [bool_opt, float_opt] {
        let id = if opts == bool_opt {
            "vanilla_clouds"
        } else {
            "cloud_density"
        };
        let err = manifest(&format!("{{ option = \"{id}\", values = [1] }}"), opts).unwrap_err();
        assert!(err.contains("is no int or choice option"), "{err}");
    }

    // Unknown keys, missing keys, and invalid types.
    let err = manifest(
        "{ option = \"clouds\", values = [1], extra = true }",
        choice_opt,
    )
    .unwrap_err();
    assert!(err.contains("unknown field `extra`"), "{err}");
    let err = manifest("{ option = \"clouds\" }", choice_opt).unwrap_err();
    assert!(err.contains("missing field `values`"), "{err}");
    let err = manifest("{ values = [1] }", choice_opt).unwrap_err();
    assert!(err.contains("missing field `option`"), "{err}");
    for bad in [
        "1",
        "[1]",
        "{ option = \"clouds\", values = [\"Vanilla\"] }",
        "{ option = \"clouds\", values = [1.5] }",
    ] {
        assert!(manifest(bad, choice_opt).is_err(), "{bad}");
    }

    // Non-[sky] stages still reject string and table forms.
    for value in ["\"clouds\"", "{ option = \"clouds\", values = [1] }"] {
        let err = Manifest::parse(&format!(
            "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
             [material]\nfile = \"m.wgsl\"\nclouds = {value}\n{choice_opt}"
        ))
        .unwrap_err();
        assert!(err.contains("keys of [sky] only"), "{err}");
    }
}

#[test]
fn a_sky_can_tilt_the_suns_path() {
    let manifest = |stages: &str| {
        Manifest::parse(&format!(
            "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n{stages}"
        ))
    };
    let m = manifest("[sky]\nfile = \"s.wgsl\"\nsun_path_rotation = -40.0\n").unwrap();
    assert_eq!(m.sky.unwrap().sun_path_rotation, Some(-40.0));
    let m = manifest("[sky]\nfile = \"s.wgsl\"\n").unwrap();
    assert_eq!(m.sky.unwrap().sun_path_rotation, None);
    for tilt in ["90.5", "-120.0"] {
        let e = manifest(&format!(
            "[sky]\nfile = \"s.wgsl\"\nsun_path_rotation = {tilt}\n"
        ));
        assert!(e.unwrap_err().to_string().contains("sun_path_rotation"));
    }
    let e = manifest("[material]\nfile = \"m.wgsl\"\nsun_path_rotation = 30.0\n");
    assert!(e.unwrap_err().to_string().contains("keys of [sky] only"));
}

#[test]
fn reads_settings_pages_and_refuses_broken_links() {
    let pages = "[[pages]]\nid = \"main\"\nname = \"Sample\"\nitems = [\"saturation\", \"\", \"page:more\"]\n\
                 [[pages]]\nid = \"more\"\nname = \"More\"\ndescription = \"The rest.\"\ncolumns = 1\n\
                 items = [\"tonemap\", \"samples\", \"vignette\", \"reflections\"]\n";
    let m = Manifest::parse(&format!("{}{pages}", sample_text())).unwrap();
    assert_eq!(m.pages.len(), 2);
    assert_eq!(
        m.pages[0].items,
        [PageItem::Option(0), PageItem::Empty, PageItem::Page(1)]
    );
    assert_eq!(
        (m.pages[1].columns, m.pages[1].description.as_str()),
        (1, "The rest.")
    );
    assert_eq!(
        m.pages[1].items,
        [
            PageItem::Option(4),
            PageItem::Option(3),
            PageItem::Option(2),
            PageItem::Option(1)
        ]
    );
    // Without pages, the settings show every option on one.
    assert!(Manifest::parse(&sample_text()).unwrap().pages.is_empty());
    let cases = [
        (
            pages.replace("\"page:more\"", "\"page:less\""),
            "no page \"less\"",
        ),
        (
            pages.replace("\"page:more\"", "\"page:main\""),
            "links to itself",
        ),
        (
            pages.replace("\"tonemap\"", "\"tone\""),
            "no option \"tone\"",
        ),
        (
            pages.replace("\"samples\",", "\"tonemap\","),
            "on the page twice",
        ),
        (pages.replace("columns = 1", "columns = 3"), "1 or 2"),
        (
            pages.replace("id = \"more\"", "id = \"main\""),
            "declared twice",
        ),
        (
            pages.replace(", \"reflections\"]", "]"),
            "option \"reflections\" is on no page",
        ),
        (
            pages.replace("\"page:more\"", "\"\""),
            "page \"more\" can't be reached",
        ),
    ];
    for (pages, needle) in cases {
        let e = refused(&format!("{}{pages}", sample_text()));
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
    }
}

#[test]
fn settings_page_and_item_limits_are_independent() {
    use std::fmt::Write;

    // A chain reaches the last page with only one link per intermediate page.
    let mut text = sample_text();
    for i in 0..255 {
        writeln!(
            text,
            "\n[[pages]]\nid = \"p{i}\"\nname = \"Page {i}\"\nitems = [\"page:p{}\"]",
            i + 1
        )
        .unwrap();
    }
    text.push_str("\n[[pages]]\nid = \"p255\"\nname = \"Last\"\nitems = [");
    let options = r#""saturation", "tonemap", "samples", "vignette", "reflections"]"#;
    text.push_str(&"\"\", ".repeat(59));
    let full = format!("{text}{options}");
    let m = Manifest::parse(&full).unwrap();
    assert_eq!(m.pages.len(), 256);
    assert_eq!(m.pages[254].items, [PageItem::Page(255)]);
    assert_eq!(m.pages[255].items.len(), 64);
    assert!(refused(&format!("{text}\"\", {options}")).contains("65 items"));
    let extra = "\n[[pages]]\nid = \"p256\"\nname = \"Extra\"\nitems = [\"saturation\"]";
    assert!(refused(&format!("{full}{extra}")).contains("257 pages; a pack may declare 256"));
}

#[test]
fn a_weather_stage_is_a_stage_of_its_own() {
    let m = Manifest::parse(
        "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
         [weather]\nfile = \"w.wgsl\"\n",
    )
    .unwrap();
    assert_eq!(m.weather.as_ref().unwrap().file, "w.wgsl");
    assert_eq!(m.files(), ["w.wgsl"]);
}

fn png_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[255, 0, 0, 0, 255, 0]).unwrap();
    writer.finish().unwrap();
    bytes
}

#[test]
fn a_pack_texture_is_declared_for_every_stage_and_decoded() {
    let head = "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
                [sky]\nfile = \"s.wgsl\"\n";
    let texture = "[[textures]]\nid = \"noise\"\nfile = \"noise.png\"\nwrap = \"clamp\"\n";
    let dir = std::env::temp_dir().join(format!("horizon-pack-texture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(MANIFEST), format!("{head}{texture}")).unwrap();
    std::fs::write(
        dir.join("s.wgsl"),
        "fn sky(input: SkyInput) -> vec4<f32> {\n    \
         return textureSampleLevel(noise, noise_sampler, input.direction.xy, 0.0);\n}\n",
    )
    .unwrap();
    // Named but missing, then present.
    assert!(Pack::read(&dir).unwrap_err().contains("noise.png"));
    std::fs::write(dir.join("noise.png"), png_bytes()).unwrap();
    let pack = Pack::read(&dir).unwrap();
    let t = &pack.manifest.textures[0];
    assert!(t.linear && !t.repeat);
    let report = horizon_shader_api::check(&pack).unwrap();
    let image = report.textures[0].1.as_ref().unwrap();
    assert_eq!((image.width, image.height), (2, 1));
    assert_eq!(image.rgba, [255, 0, 0, 255, 0, 255, 0, 255]);
    // A file that is no PNG is the check's refusal, not a panic.
    std::fs::write(dir.join("noise.png"), b"nope").unwrap();
    let pack = Pack::read(&dir).unwrap();
    assert!(horizon_shader_api::check(&pack).is_err());
    std::fs::remove_dir_all(&dir).unwrap();

    let refused = |rest: &str, needle: &str| {
        let e = Manifest::parse(&format!("{head}{rest}"))
            .unwrap_err()
            .to_string();
        assert!(e.contains(needle), "{e}");
    };
    refused(&texture.replace("noise.png", "noise.jpg"), ".png");
    refused(&format!("{texture}{texture}"), "declared twice");
    // A word WGSL reserves: refused in the manifest, not at a line of the stages' prelude.
    refused(
        &texture.replace("\"noise\"", "\"from\""),
        "texture id \"from\"",
    );
    refused(&texture.replace("clamp", "mirror"), "repeat or clamp");
    refused(
        &format!("{texture}filter = \"cubic\"\n"),
        "linear or nearest",
    );
}

#[test]
fn a_block_takes_the_colour_of_the_first_light_that_names_it() {
    let m = material_manifest(
        "[[lights]]\ncolor = [0.2, 0.8, 1.0]\nblocks = [\"soul_*\"]\n\
         [[lights]]\ncolor = [1.0, 0.5, 0.1]\nblocks = [\"*torch\", \"mod:*_*\"]\n",
    )
    .unwrap();
    assert_eq!(m.light_of("minecraft:soul_torch"), Some([0.2, 0.8, 1.0]));
    assert_eq!(m.light_of("minecraft:wall_torch"), Some([1.0, 0.5, 0.1]));
    assert_eq!(m.light_of("mod:glow_stick"), Some([1.0, 0.5, 0.1]));
    assert_eq!(m.light_of("mod:glow"), None);
    assert_eq!(m.light_of("minecraft:stone"), None);
    refuses_material(
        "[[lights]]\ncolor = [5.0, 0.0, 0.0]\nblocks = [\"a\"]\n",
        "0..=4",
    );
    refuses_material(
        "[[lights]]\ncolor = [1.0, 0.0, 0.0]\nblocks = []\n",
        "needs blocks",
    );
    let e = Manifest::parse(
        "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
         [[post]]\nfile = \"p.wgsl\"\n[[lights]]\ncolor = [1.0, 0.0, 0.0]\nblocks = [\"a\"]\n",
    );
    assert!(e.unwrap_err().to_string().contains("give it a [material]"));
}

#[test]
fn post_outputs_are_named_scaled_and_never_the_last_pass() {
    let head = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1.0.0\"\napi = \"0.2\"\n";
    let pack = |passes: &str| horizon_shader_api::Manifest::parse(&format!("{head}{passes}"));
    let good = pack(
        "[[post]]\nfile = \"a.wgsl\"\noutput = \"bloom\"\nscale = 0.5\n\
         [[post]]\nfile = \"b.wgsl\"\n",
    )
    .unwrap();
    assert_eq!(good.post_targets(), [("bloom", 0.5)]);
    for (passes, why) in [
        ("[[post]]\nfile = \"a.wgsl\"\noutput = \"bloom\"\n", "last"),
        (
            "[[post]]\nfile = \"a.wgsl\"\nscale = 0.5\n[[post]]\nfile = \"b.wgsl\"\n",
            "output",
        ),
        (
            "[[post]]\nfile = \"a.wgsl\"\noutput = \"b\"\nscale = 0.3\n[[post]]\nfile = \"b.wgsl\"\n",
            "scale",
        ),
        (
            "[[post]]\nfile = \"a.wgsl\"\noutput = \"scene_color\"\n[[post]]\nfile = \"b.wgsl\"\n",
            "free",
        ),
        (
            "[material]\nfile = \"a.wgsl\"\noutput = \"b\"\n",
            "[[post]]",
        ),
    ] {
        let e = pack(passes).unwrap_err();
        assert!(e.contains(why), "{passes}: {e}");
    }
}

#[test]
fn a_vertex_stage_needs_a_material() {
    let head = "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n";
    let e = Manifest::parse(&format!(
        "{head}[vertex]\nfile = \"v.wgsl\"\n[[post]]\nfile = \"p.wgsl\"\n"
    ))
    .unwrap_err();
    assert!(e.to_string().contains("needs a [material]"), "{e}");
    let m = Manifest::parse(&format!(
        "{head}[material]\nfile = \"m.wgsl\"\n[vertex]\nfile = \"v.wgsl\"\n"
    ))
    .unwrap();
    assert_eq!(m.vertex.unwrap().file, "v.wgsl");
}

#[test]
fn materials_name_blocks_and_move_sprites_to_the_translucent_pass() {
    let m = Manifest::parse(concat!(
        "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n",
        "[material]\nfile = \"m.wgsl\"\n",
        "[[materials]]\nid = 7\nblocks = [\"oak_log\", \"grass_block:snowy=true\"]\n\
         [[materials]]\nid = 8\nsprites = [\"block/glass\"]\ntranslucent = true\n\
         [[materials]]\nid = 9\nsprites = [\"block/stone\"]\n",
    ))
    .unwrap();
    assert_eq!(
        m.material_blocks(),
        "block.7=oak_log grass_block:snowy=true\n"
    );
    assert!(!m.material_block_tags());
    // A block tag goes to `block.properties` as `%tag`, resolved against the world's tags.
    let head = "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
                [material]\nfile = \"m.wgsl\"\n[[materials]]\nid = 3\n";
    let tagged = Manifest::parse(&format!(
        "{head}blocks = [\"#logs\", \"#c:ores\", \"stone\"]\n"
    ))
    .unwrap();
    assert_eq!(tagged.material_blocks(), "block.3=%logs %c:ores stone\n");
    assert!(tagged.material_block_tags());
    assert!(Manifest::parse(&format!("{head}blocks = [\"#\"]\n")).is_err());
    assert!(Manifest::parse(&format!("{head}blocks = [\"#minecraft:\"]\n")).is_err());
    // An empty name after any namespace.
    assert!(Manifest::parse(&format!("{head}blocks = [\"#c:\"]\n")).is_err());
    assert!(Manifest::parse(&format!("{head}blocks = [\"#:\"]\n")).is_err());
    // Nonempty but not a tag's name: a second `#`, an empty namespace, two colons, capitals.
    for malformed in ["##logs", "#:logs", "#a:b:c", "#Logs", "#c:#ores", "#logs!"] {
        let text = format!("{head}blocks = [\"{malformed}\"]\n");
        assert!(Manifest::parse(&text).is_err(), "{malformed}");
    }
    for named in ["#minecraft:mineable/axe", "#c:ores", "#my_mod.x-1:a/b"] {
        let text = format!("{head}blocks = [\"{named}\"]\n");
        assert!(Manifest::parse(&text).is_ok(), "{named}");
    }
    assert_eq!(
        m.translucent_layers(&[(0, 9), (2, 8)], 4),
        [false, false, true, false]
    );
    assert!(m.translucent_layers(&[(0, 9)], 4).is_empty());
}

#[test]
fn reads_particle_lights_and_refuses_bad_ones() {
    let entry = |rest: &str| {
        format!(
            "{}[[particle_lights]]\nparticles = [\"firefly\"]\n{rest}\n",
            sample_text()
        )
    };
    let m = Manifest::parse(&entry("color = [0.3, 0.35, 0.2]\nreach = 4.0")).unwrap();
    assert_eq!(m.particle_lights[0].particles, ["firefly"]);
    assert_eq!(m.particle_lights[0].reach, 4.0);
    assert!(refused(&entry("color = [2.0, 0.0, 0.0]\nreach = 4.0")).contains("0..=1"));
    assert!(refused(&entry("color = [1.0, 1.0, 1.0]\nreach = 40.0")).contains("reach"));
}

#[test]
fn reads_entity_materials_and_refuses_bad_ones() {
    use horizon_shader_api::manifest::entity_material;
    let with = |entries: &str| {
        format!(
            "schema = 1\nid = \"t\"\nname = \"t\"\nversion = \"1\"\napi = \"0.2\"\n\
             [entity]\nfile = \"e.wgsl\"\n{entries}"
        )
    };
    let m = Manifest::parse(&with(
        "[[entity_materials]]\nid = 2\nentities = [\"spider\", \"cave_spider\"]\n\
         block_entities = [\"*_sign\"]\n\
         [[entity_materials]]\nid = 7\nentities = [\"*\"]\n\
         [[entity_materials]]\nid = 300\nitems = [\"*_ingot\"]\n",
    ))
    .unwrap();
    let e = &m.entity_materials;
    assert_eq!(entity_material(e, "minecraft:spider", 0), 2);
    assert_eq!(entity_material(e, "minecraft:oak_sign", 1), 2);
    // Entities, block entities and items are named apart; the first entry naming one wins.
    assert_eq!(entity_material(e, "minecraft:chest", 1), 0);
    assert_eq!(entity_material(e, "minecraft:zombie", 0), 7);
    assert_eq!(entity_material(e, "minecraft:iron_ingot", 2), 300);
    assert_eq!(entity_material(e, "minecraft:iron_ingot", 0), 7);
    // The hand and particles have none.
    assert_eq!(entity_material(e, "minecraft:iron_ingot", 4), 0);
    let bad = [
        ("id = 65536\nentities = [\"pig\"]", "not in 1..=65535"),
        ("id = 0\nentities = [\"pig\"]", "not in 1..=65535"),
        ("id = 1", "needs entities, block_entities or items"),
    ];
    for (entry, why) in bad {
        let r = refused(&with(&format!("[[entity_materials]]\n{entry}\n")));
        assert!(r.contains(why), "{r}");
    }
    let sky = format!(
        "{}[[entity_materials]]\nid = 1\nentities = [\"pig\"]\n",
        sample_text()
    );
    assert!(refused(&sky).contains("give it an [entity]"));
}

#[test]
fn held_items_do_not_require_an_entity_stage() {
    let post = "schema = 1\nid = \"t\"\nname = \"t\"\nversion = \"1\"\napi = \"0.2\"\n\
                [[post]]\nfile = \"post.wgsl\"\n";
    let held = format!("{post}[[entity_materials]]\nid = 7\nitems = [\"torch\"]\n");
    let m = Manifest::parse(&held).unwrap();
    assert!(m.entity.is_none());
    assert_eq!(m.entity_materials[0].items, ["torch"]);
    for extra in [
        "entities = [\"pig\"]",
        "block_entities = [\"*_sign\"]",
        "[[entity_materials]]\nid = 8\nentities = [\"pig\"]",
    ] {
        assert!(refused(&format!("{held}{extra}\n")).contains("give it an [entity]"));
    }
}

#[test]
fn displacement_needs_the_material_stage_and_stays_in_range() {
    let with = |section: &str| format!("{}\n[displacement]\n{section}", sample_text());
    let d = Manifest::parse(&with(
        "option = \"reflections\"\ncells_option = \"tonemap\"\n",
    ));
    // The sample's `tonemap` choice names no cell counts.
    assert!(
        d.unwrap_err()
            .contains("displacement.cells_option: `tonemap` is no choice of cell counts")
    );
    let m = Manifest::parse(&with("distance = 16.0\noption = \"reflections\"\n")).unwrap();
    let d = m.displacement.unwrap();
    assert_eq!(
        (d.distance, d.cells, d.option.as_deref()),
        (16.0, 16, Some("reflections"))
    );
    let cases = [
        (
            "distance = 40.0\n",
            "displacement.distance 40 is not in 4.0..=32.0",
        ),
        ("cells = 2\n", "displacement.cells 2 is not in 4..=64"),
        (
            "option = \"saturation\"\n",
            "displacement.option: `saturation` is no bool option",
        ),
        (
            "steps_option = \"samples\"\n",
            "displacement.steps_option: `samples` is no bool option",
        ),
    ];
    for (section, needle) in cases {
        let e = refused(&with(section));
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
    }
    let no_stage = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n";
    let sky_only = format!("{no_stage}[sky]\nfile = \"sky.wgsl\"\n[displacement]\n");
    assert!(refused(&sky_only).contains("[displacement] needs [material]"));
}

const SMALLEST: &str = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n[[post]]\nfile = \"a.wgsl\"\n";

#[test]
fn the_frame_tonemap_and_entity_keys_are_read() {
    use horizon_shader_api::{Blend, Coverage, Fog, Jitter, Primaries};
    let m = Manifest::parse(SMALLEST).unwrap();
    assert_eq!(m.jitter, Jitter::Off);
    assert_eq!((m.blend, m.tonemap.is_none()), (Blend::Gamma, true));
    assert_eq!(m.primaries, Primaries::Bt709);
    let named = format!("{SMALLEST}[frame]\nprimaries = \"bt709\"\n");
    assert_eq!(Manifest::parse(&named).unwrap(), m);
    let wide = format!("{SMALLEST}[frame]\nblend = \"linear\"\nprimaries = \"bt2020\"\n");
    let wide = Manifest::parse(&wide).unwrap();
    assert_eq!(
        (wide.blend, wide.primaries),
        (Blend::Linear, Primaries::Bt2020)
    );
    // Each space's weights give white a luminance of 1.
    for p in [Primaries::Bt709, Primaries::Bt2020] {
        assert!((p.luminance().iter().sum::<f32>() - 1.0).abs() < 1e-6);
    }
    // The material and the entity stage keep the engine's coverage unless each says otherwise.
    let coverage = |text: &str| {
        let m = Manifest::parse(text).unwrap();
        (m.material_coverage, m.entity_coverage)
    };
    let both = format!("{SMALLEST}[material]\nfile = \"m.wgsl\"\n[entity]\nfile = \"e.wgsl\"\n");
    assert_eq!(coverage(&both), (Coverage::Engine, Coverage::Engine));
    let section = |stage: &str, value: &str| {
        both.replace(
            &format!("file = \"{stage}.wgsl\"\n"),
            &format!("file = \"{stage}.wgsl\"\ncoverage = \"{value}\"\n"),
        )
    };
    assert_eq!(
        coverage(&section("m", "pack")),
        (Coverage::Pack, Coverage::Engine)
    );
    assert_eq!(
        coverage(&section("e", "pack")),
        (Coverage::Engine, Coverage::Pack)
    );
    assert_eq!(
        coverage(&section("e", "engine")),
        (Coverage::Engine, Coverage::Engine)
    );
    // `[material] translucent_coverage` defaults to `coverage`, overrides only translucent terrain,
    // and is rejected outside `[material]` or with invalid values.
    let tc = |text: &str| {
        let m = Manifest::parse(text).unwrap();
        (m.material_coverage, m.material_translucent_coverage)
    };
    assert_eq!(tc(&both), (Coverage::Engine, Coverage::Engine));
    assert_eq!(tc(&section("m", "pack")), (Coverage::Pack, Coverage::Pack));
    let split = both.replace(
        "file = \"m.wgsl\"\n",
        "file = \"m.wgsl\"\ncoverage = \"engine\"\ntranslucent_coverage = \"pack\"\n",
    );
    assert_eq!(tc(&split), (Coverage::Engine, Coverage::Pack));
    let reverse = both.replace(
        "file = \"m.wgsl\"\n",
        "file = \"m.wgsl\"\ncoverage = \"pack\"\ntranslucent_coverage = \"engine\"\n",
    );
    assert_eq!(tc(&reverse), (Coverage::Pack, Coverage::Engine));
    let bad = both.replace(
        "file = \"m.wgsl\"\n",
        "file = \"m.wgsl\"\ntranslucent_coverage = \"custom\"\n",
    );
    assert!(refused(&bad).contains("material.translucent_coverage"));
    let on_entity = both.replace(
        "file = \"e.wgsl\"\n",
        "file = \"e.wgsl\"\ntranslucent_coverage = \"pack\"\n",
    );
    assert!(refused(&on_entity).contains("`translucent_coverage` is a key of [material] only"));
    // Horizon fogs what the stages draw unless the pack says it does.
    assert_eq!(Manifest::parse(&both).unwrap().fog, Fog::Engine);
    let own = format!("{both}[frame]\nfog = \"pack\"\n");
    assert_eq!(Manifest::parse(&own).unwrap().fog, Fog::Pack);
    let engine = format!("{both}[frame]\nfog = \"engine\"\n");
    assert_eq!(Manifest::parse(&engine).unwrap().fog, Fog::Engine);
    // The world's sub-pixel offset under the pack's own post chain: always, or while an
    // option is on.
    let jitter = |value: &str, options: &str| {
        let text = format!("{SMALLEST}{options}[frame]\njitter = {value}\n");
        Manifest::parse(&text).unwrap().jitter
    };
    assert_eq!(jitter("true", ""), Jitter::On);
    assert_eq!(jitter("false", ""), Jitter::Off);
    let taa = "[[options]]\nid = \"taa\"\nname = \"TAA\"\ntype = \"bool\"\ndefault = true\n";
    assert_eq!(jitter("\"taa\"", taa), Jitter::While("taa".into()));
    let tonemap = format!("{SMALLEST}[tonemap]\nfile = \"t.wgsl\"\nname = \"Curve\"\n");
    let m = Manifest::parse(&tonemap).unwrap();
    assert_eq!(m.tonemap.as_ref().unwrap().name.as_deref(), Some("Curve"));
    assert!(m.files().contains(&"t.wgsl"));
    let linear = Manifest::parse(&format!("{SMALLEST}[frame]\nblend = \"linear\"\n")).unwrap();
    assert_eq!(linear.blend, Blend::Linear);
    let only = SMALLEST.replace(
        "[[post]]\nfile = \"a.wgsl\"\n",
        "[tonemap]\nfile = \"t.wgsl\"\n",
    );
    assert!(Manifest::parse(&only).unwrap().post.is_empty());
    // The entity stage alone is a pack too, with the keys every stage has.
    let entity = only.replace(
        "[tonemap]\nfile = \"t.wgsl\"\n",
        "[entity]\nfile = \"e.wgsl\"\nfiles = [\"light.wgsl\"]\nname = \"Mobs\"\n",
    );
    let m = Manifest::parse(&entity).unwrap();
    assert_eq!(m.entity.as_ref().unwrap().name.as_deref(), Some("Mobs"));
    assert_eq!(m.files(), ["light.wgsl", "e.wgsl"]);
}

/// `[entity] surface`: off unless the entity stage sets it.
#[test]
fn the_entity_surface_key_is_read() {
    let surface = |keys: &str| {
        let text = format!("{SMALLEST}[entity]\nfile = \"e.wgsl\"\n{keys}");
        Manifest::parse(&text).unwrap().entity_surface
    };
    assert!(!Manifest::parse(SMALLEST).unwrap().entity_surface);
    assert!(!surface(""));
    assert!(!surface("surface = false\n"));
    assert!(surface("surface = true\n"));
}

/// `[material] translucent_surface`: off unless the material stage sets it, and a key of
/// [material] alone, as `surface_material` and `surface_albedo` are.
#[test]
fn the_translucent_surface_key_is_read_in_material_only() {
    let surface = |keys: &str| {
        let text = format!("{SMALLEST}[material]\nfile = \"m.wgsl\"\n{keys}");
        Manifest::parse(&text).unwrap().translucent_surface
    };
    assert!(!Manifest::parse(SMALLEST).unwrap().translucent_surface);
    assert!(!surface(""));
    assert!(!surface("translucent_surface = false\n"));
    assert!(surface("translucent_surface = true\n"));
    for stage in [
        "[entity]\nfile = \"e.wgsl\"\n",
        "[tonemap]\nfile = \"t.wgsl\"\n",
        "[[post]]\nfile = \"b.wgsl\"\n",
        "[sky]\nfile = \"s.wgsl\"\n",
    ] {
        let text = format!("{SMALLEST}{stage}translucent_surface = true\n");
        let error = Manifest::parse(&text).unwrap_err().to_string();
        assert!(
            error.contains("are keys of [material] only"),
            "{stage}: {error}"
        );
    }
}

/// `[entity] hand`: overlay unless the entity stage sets scene; refused elsewhere or unknown.
#[test]
fn the_entity_hand_key_is_read_and_checked() {
    use horizon_shader_api::Hand;
    let hand = |keys: &str| {
        let text = format!("{SMALLEST}[entity]\nfile = \"e.wgsl\"\n{keys}");
        Manifest::parse(&text).unwrap().entity_hand
    };
    assert_eq!(
        Manifest::parse(SMALLEST).unwrap().entity_hand,
        Hand::Overlay
    );
    assert_eq!(hand(""), Hand::Overlay);
    assert_eq!(hand("hand = \"overlay\"\n"), Hand::Overlay);
    assert_eq!(hand("hand = \"scene\"\n"), Hand::Scene);
    assert!(
        refused(&format!(
            "{SMALLEST}[entity]\nfile = \"e.wgsl\"\nhand = \"world\"\n"
        ))
        .contains("entity.hand")
    );
    assert!(
        refused(&SMALLEST.replace("[[post]]\n", "[[post]]\nhand = \"scene\"\n"))
            .contains("`hand` is a key of [entity] only")
    );
    assert!(
        refused(&format!(
            "{SMALLEST}[entity]\nfile = \"e.wgsl\"\nhand = \"scene\"\n\
         [[textures]]\nid = \"hand_mask\"\nfile = \"m.png\"\n"
        ))
        .contains("texture id \"hand_mask\"")
    );
}

#[test]
fn the_frame_tonemap_and_entity_keys_are_checked() {
    let cases = [
        (
            format!("{SMALLEST}[frame]\nblend = \"srgb\"\n"),
            "frame.blend \"srgb\": gamma or linear",
        ),
        (
            format!("{SMALLEST}[frame]\nblend = \"linear\"\nprimaries = \"p3\"\n"),
            "frame.primaries \"p3\": bt709 or bt2020",
        ),
        (
            format!("{SMALLEST}[frame]\nprimaries = \"bt2020\"\n"),
            "needs blend = \"linear\": a change of primaries is only right in linear light",
        ),
        (
            format!("{SMALLEST}[frame]\nblend = \"gamma\"\nprimaries = \"bt2020\"\n"),
            "frame.primaries \"bt2020\" needs blend = \"linear\"",
        ),
        (
            format!("{SMALLEST}[material]\nfile = \"m.wgsl\"\ncoverage = \"texture\"\n"),
            "material.coverage \"texture\": engine or pack",
        ),
        (
            format!("{SMALLEST}[entity]\nfile = \"e.wgsl\"\ncoverage = \"cutout\"\n"),
            "entity.coverage \"cutout\": engine or pack",
        ),
        (
            format!("{SMALLEST}[tonemap]\nfile = \"t.wgsl\"\ncoverage = \"pack\"\n"),
            "`coverage` is a key of [material] and [entity] only",
        ),
        (
            format!("{SMALLEST}[material]\nfile = \"m.wgsl\"\nsurface = true\n"),
            "`surface` is a key of [entity] only",
        ),
        (
            format!("{SMALLEST}[[post]]\nfile = \"b.wgsl\"\nsurface = false\n"),
            "`surface` is a key of [entity] only",
        ),
        (
            format!("{SMALLEST}[frame]\nfog = \"none\"\n"),
            "frame.fog \"none\": engine or pack",
        ),
        (
            format!("{SMALLEST}[frame]\njitter = \"taa\"\n"),
            "frame.jitter: `taa` is no option",
        ),
        (
            format!(
                "{SMALLEST}[material]\nfile = \"m.wgsl\"\nfog = false\n[frame]\nfog = \"pack\"\n"
            ),
            "[material] fog is gone",
        ),
        (
            format!("{SMALLEST}[entity]\nfile = \"e.wgsl\"\nfog = false\n"),
            "[material] fog is gone",
        ),
        (
            format!("{SMALLEST}[entity]\nfile = \"e.wgsl\"\nscale = 0.5\n"),
            "`scale` and `output` are keys of [[post]] only",
        ),
        (
            format!("{SMALLEST}[entity]\nfile = \"e.wgsl\"\nclouds = false\n"),
            "`clouds`, `sun`, `moon`, `stars`, `sun_path_rotation`, `sun_path_rotation_option`, \
             `moon_period` and `moon_period_option` are keys of [sky] only",
        ),
        (
            format!("{SMALLEST}[sky]\nfile = \"s.wgsl\"\nmoon_period = 0.5\n"),
            "[sky] moon_period 0.5 is not in",
        ),
        (
            format!("{SMALLEST}[sky]\nfile = \"s.wgsl\"\nmoon_period_option = \"orbit\"\n"),
            "[sky] moon_period_option needs moon_period",
        ),
        (
            format!(
                "{SMALLEST}[sky]\nfile = \"s.wgsl\"\nmoon_period = 8.0\nmoon_period_option = \"orbit\"\n"
            ),
            "sky.moon_period_option: `orbit` is no option",
        ),
        (
            format!("{SMALLEST}[sky]\nfile = \"s.wgsl\"\nsun_path_rotation_option = \"tilt\"\n"),
            "sky.sun_path_rotation_option: `tilt` is no int or choice of tilts in -90..=90",
        ),
        (
            format!(
                "{SMALLEST}[sky]\nfile = \"s.wgsl\"\nsun_path_rotation_option = \"tilt\"\n\
                 [[options]]\nid = \"tilt\"\nname = \"Tilt\"\ntype = \"choice\"\n\
                 values = [\"0\", \"120\"]\ndefault = \"0\"\n"
            ),
            "sky.sun_path_rotation_option: `tilt` is no int or choice of tilts in -90..=90",
        ),
        (
            format!("{SMALLEST}[sky]\nfile = \"s.wgsl\"\nscale = 0.3\n"),
            "[sky] scale 0.3 is not one of",
        ),
        (
            format!("{SMALLEST}[sky]\nfile = \"s.wgsl\"\noutput = \"sky\"\n"),
            "`scale` and `output` are keys of [[post]] only",
        ),
        (
            format!("{SMALLEST}[entity]\nfile = \"e.glsl\"\n"),
            "is not a plain path to a .wgsl file",
        ),
        (format!("{SMALLEST}[frame]\nwhite = 1\n"), "unknown field"),
        (
            format!("{SMALLEST}[tonemap]\nfile = \"t.wgsl\"\nscale = 0.5\n"),
            "`scale` and `output` are keys of [[post]] only",
        ),
        (
            format!("{SMALLEST}[tonemap]\nfile = \"t.wgsl\"\nfog = false\n"),
            "[material] fog is gone",
        ),
        (
            format!("{SMALLEST}[tonemap]\nfile = \"../t.wgsl\"\n"),
            "is not a plain path",
        ),
        (
            "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n".into(),
            "an [entity] or a [tonemap]",
        ),
    ];
    for (text, needle) in cases {
        let e = refused(&text);
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
    }
}

#[test]
fn ray_tracing_is_a_key_for_a_pack_with_a_post_pass_or_a_material_stage() {
    assert!(Manifest::parse(SMALLEST).unwrap().ray_tracing.is_none());
    let asked = Manifest::parse(&format!("{SMALLEST}[ray_tracing]\n")).unwrap();
    assert!(asked.ray_tracing.is_some());
    // The material stage traces too: it alone is enough.
    let material = SMALLEST.replace("[[post]]", "[material]") + "[ray_tracing]\n";
    let asked = Manifest::parse(&material).unwrap();
    assert!(asked.ray_tracing.is_some() && asked.post.is_empty());
    // A traced ray's hit reads the tags and material ids: no material stage is needed.
    let tags = "[[tags]]\nid = \"glass\"\nsprites = [\"block/glass\"]\n";
    let materials = "[[materials]]\nid = 7\nsprites = [\"block/stone\"]\n";
    let traced = Manifest::parse(&format!("{SMALLEST}[ray_tracing]\n{tags}{materials}")).unwrap();
    assert!(traced.material.is_none());
    let sprites = [("minecraft:block/glass", 3), ("minecraft:block/stone", 5)];
    assert_eq!(traced.sprite_tags(sprites), [(3, 1)]);
    assert_eq!(traced.sprite_materials(sprites), [(5, 7)]);
    for (list, message) in [
        (tags, "tags are read by the material stage and by `trace`"),
        (
            materials,
            "materials are read by the material stage, `trace`",
        ),
    ] {
        let e = Manifest::parse(&format!("{SMALLEST}{list}")).unwrap_err();
        assert!(e.to_string().contains(message), "{e}");
    }
    // `block_at` reads the material ids too: a post-only pack with `blocks` may declare them.
    let blocks = Manifest::parse(&format!("blocks = true\n{SMALLEST}{materials}")).unwrap();
    assert!(blocks.blocks && blocks.material.is_none());
    assert_eq!(blocks.sprite_materials(sprites), [(5, 7)]);
    // `trace` is a name like any other for a pack that doesn't ask.
    let named = SMALLEST.replace(
        "[[post]]\n",
        "[[post]]\nfile = \"t.wgsl\"\noutput = \"trace\"\n[[post]]\n",
    );
    assert_eq!(
        Manifest::parse(&named).unwrap().post_targets()[0].0,
        "trace"
    );
    let cases = [
        (
            SMALLEST.replace("[[post]]", "[sky]") + "[ray_tracing]\n",
            "[ray_tracing] needs a [[post]] pass, a [[before_world]] pass, a [material] or an [entity] stage",
        ),
        (
            format!("{SMALLEST}[ray_tracing]\nbounces = 2\n"),
            "unknown field",
        ),
        (
            format!("{named}[ray_tracing]\n"),
            "output \"trace\" is not a free WGSL name",
        ),
        (
            named.replace("\"trace\"", "\"trace_any_layers\"") + "[ray_tracing]\n",
            "output \"trace_any_layers\" is not a free WGSL name",
        ),
        (
            named.replace("\"trace\"", "\"RAY_TRANSLUCENT\"") + "[ray_tracing]\n",
            "output \"RAY_TRANSLUCENT\" is not a free WGSL name",
        ),
        (
            named.replace("\"trace\"", "\"hit_normal_map\"") + "[ray_tracing]\n",
            "output \"hit_normal_map\" is not a free WGSL name",
        ),
    ];
    for (text, needle) in cases {
        let e = refused(&text);
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
    }
}

fn float_option_manifest(fields: &str) -> String {
    format!(
        "schema = 1\nid = \"finite_options\"\nname = \"Finite options\"\nversion = \"1.0\"\napi = \"0.2\"\n[sky]\nfile = \"sky.wgsl\"\n[[options]]\nid = \"gain\"\nname = \"Gain\"\ntype = \"float\"\n{fields}"
    )
}

#[test]
fn finite_toml_numbers_cannot_overflow_float_option_storage() {
    for fields in [
        "min = 0.0\nmax = 1e300\ndefault = 1e300\nstep = 1e300\n",
        "min = -1e300\nmax = 1.0\ndefault = 0.0\nstep = 1.0\n",
        "min = -3e38\nmax = 3e38\ndefault = 0.0\nstep = 1e300\n",
    ] {
        assert!(
            Manifest::parse(&float_option_manifest(fields)).is_err(),
            "{fields}"
        );
    }
}

#[test]
fn wide_finite_float_option_ranges_keep_a_finite_default_step() {
    for bound in ["3e38", "3.4028234663852886e38"] {
        let text =
            float_option_manifest(&format!("min = -{bound}\nmax = {bound}\ndefault = 0.0\n"));
        let manifest = Manifest::parse(&text).unwrap();
        let OptionKind::Float {
            min,
            max,
            default,
            step,
        } = manifest.options[0].kind
        else {
            panic!("expected float option");
        };
        assert!(min.is_finite() && max.is_finite() && default.is_finite());
        assert!(step.is_finite() && step > 0.0);
        assert!(f64::from(step) <= f64::from(max) - f64::from(min));
        assert!(manifest.options[0].kind.default_constant().is_finite());
    }
}

#[test]
fn ordinary_float_options_and_invalid_non_finite_values_keep_their_contract() {
    let fields = "min = 0.0\nmax = 1.0\ndefault = 0.5\nstep = 0.01\n";
    let manifest = Manifest::parse(&float_option_manifest(fields)).unwrap();
    assert_eq!(manifest.options[0].kind.default_constant(), 0.5);
    for (key, old) in [
        ("min", "0.0"),
        ("max", "1.0"),
        ("default", "0.5"),
        ("step", "0.01"),
    ] {
        for invalid in ["nan", "inf", "-inf"] {
            let invalid_fields =
                fields.replace(&format!("{key} = {old}"), &format!("{key} = {invalid}"));
            assert!(Manifest::parse(&float_option_manifest(&invalid_fields)).is_err());
        }
    }
}

/// The entity stage has the shadow maps and the coloured lights, so a pack with no other stage
/// may ask for them; without a stage that reads them they are still refused.
#[test]
fn an_entity_only_pack_may_ask_for_its_shadow_and_lights() {
    let head = "schema = 1
id = \"p\"
name = \"P\"
version = \"1\"
api = \"0.2\"
";
    let asks = "[shadow]
[[lights]]
blocks = [\"minecraft:torch\"]
color = [1.0, 0.5, 0.2]
                [[particle_lights]]
particles = [\"firefly\"]
color = [1.0, 1.0, 0.5]
reach = 4.0
";
    let entity = format!(
        "{head}[entity]
file = \"e.wgsl\"
{asks}"
    );
    let m = Manifest::parse(&entity).unwrap();
    assert!(m.shadow.is_some() && m.lights.len() == 1 && m.particle_lights.len() == 1);
    let sky = format!(
        "{head}[sky]
file = \"s.wgsl\"
{asks}"
    );
    let why = Manifest::parse(&sky).unwrap_err().to_string();
    assert!(why.contains("a [material] or an [entity]"), "{why}");
}

/// A pack may declare 1024 options: a port of a full Iris ray-traced pack offers about 810. The
/// sample declares 5.
#[test]
fn a_pack_declares_up_to_1024_options() {
    let with = |extra: usize| {
        let options: String = (0..extra)
            .map(|i| format!("[[options]]\nid = \"o{i}\"\nname = \"O{i}\"\ntype = \"bool\"\ndefault = false\n"))
            .collect();
        format!("{}{options}", sample_text())
    };
    let m = Manifest::parse(&with(1019)).unwrap();
    assert_eq!(m.options.len(), 1024);
    assert!(refused(&with(1020)).contains("1025 options; a pack may declare 1024"));
}

/// A `w`×`h` RGBA PNG, texel i being `[i, 0, 0, 255]`.
fn rgba_png(w: u32, h: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let data: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 0, 0, 255]).collect();
    writer.write_image_data(&data).unwrap();
    writer.finish().unwrap();
    bytes
}

#[test]
fn a_pack_texture_with_depth_is_a_3d_texture_of_stacked_slices() {
    let head = "schema = 1\nid = \"a\"\nname = \"A\"\nversion = \"1\"\napi = \"0.2\"\n\
                [sky]\nfile = \"s.wgsl\"\n";
    let texture = "[[textures]]\nid = \"cloud\"\nfile = \"cloud.png\"\ndepth = 2\n";
    let dir = std::env::temp_dir().join(format!("horizon-pack-texture-3d-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(MANIFEST), format!("{head}{texture}")).unwrap();
    std::fs::write(
        dir.join("s.wgsl"),
        "fn sky(input: SkyInput) -> vec4<f32> {\n    \
         return textureSampleLevel(cloud, cloud_sampler, vec3(input.direction.xy, 0.5), 0.0);\n}\n",
    )
    .unwrap();
    // Two 2×1 slices, stacked.
    std::fs::write(dir.join("cloud.png"), rgba_png(2, 2)).unwrap();
    let pack = Pack::read(&dir).unwrap();
    assert_eq!(
        pack.manifest.textures[0].source,
        TextureSource::File {
            file: "cloud.png".into(),
            depth: 2
        }
    );
    let report = horizon_shader_api::check(&pack).unwrap();
    let image = report.textures[0].1.as_ref().unwrap();
    assert_eq!((image.width, image.height), (2, 2));
    assert_eq!(image.rgba[4..8], [1, 0, 0, 255]);
    // An image that is not whole slices is the check's refusal.
    std::fs::write(dir.join("cloud.png"), rgba_png(2, 3)).unwrap();
    let pack = Pack::read(&dir).unwrap();
    let e = horizon_shader_api::check(&pack).unwrap_err();
    assert!(format!("{e:?}").contains("2 slices"), "{e:?}");
    // As is a slice past the 3D limit.
    std::fs::write(dir.join("cloud.png"), rgba_png(300, 2)).unwrap();
    let pack = Pack::read(&dir).unwrap();
    assert!(horizon_shader_api::check(&pack).is_err());
    std::fs::remove_dir_all(&dir).unwrap();

    let declared = horizon_shader_api::stages::texture_declarations(
        &Manifest::parse(&format!("{head}{texture}"))
            .unwrap()
            .textures,
    );
    assert!(
        declared.contains("var cloud: texture_3d<f32>;"),
        "{declared}"
    );
    for depth in ["0", "1", "257"] {
        let e = Manifest::parse(&format!(
            "{head}{}",
            texture.replace("depth = 2", &format!("depth = {depth}"))
        ))
        .unwrap_err()
        .to_string();
        assert!(e.contains("2 to 256 slices"), "{e}");
    }
}

#[test]
fn reflection_scale_accepts_half_or_one_and_validates_scale_option() {
    let head = "schema = 1\nid = \"r\"\nname = \"R\"\nversion = \"1\"\napi = \"0.2\"\n\
                [material]\nfile = \"m.wgsl\"\n";
    let refused = |body: &str, needle: &str| {
        let e = Manifest::parse(&format!("{head}{body}"))
            .unwrap_err()
            .to_string();
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
    };

    // Absent `[reflection]` and empty `[reflection]` leave scale unset (0.5 at runtime).
    assert_eq!(Manifest::parse(head).unwrap().reflection, None);
    let empty = Manifest::parse(&format!("{head}[reflection]\n")).unwrap();
    let r = empty.reflection.unwrap();
    assert_eq!((r.option, r.scale, r.scale_option), (None, None, None));

    // Explicit valid scales: 0.5, integer 1, float 1.0.
    for (toml_val, expected) in [("0.5", 0.5), ("1", 1.0), ("1.0", 1.0)] {
        let m = Manifest::parse(&format!("{head}[reflection]\nscale = {toml_val}\n")).unwrap();
        assert_eq!(m.reflection.unwrap().scale, Some(expected));
    }

    // Valid scale_option kinds: bool, choice of 0.5/1/1.0.
    let bool_opt = Manifest::parse(&format!(
        "{head}[reflection]\nscale_option = \"hi\"\n\
         [[options]]\nid = \"hi\"\nname = \"Hi\"\ntype = \"bool\"\ndefault = false\n"
    ))
    .unwrap();
    assert_eq!(
        bool_opt.reflection.unwrap().scale_option.as_deref(),
        Some("hi")
    );
    let choice_opt = Manifest::parse(&format!(
        "{head}[reflection]\nscale_option = \"mscale\"\n\
         [[options]]\nid = \"mscale\"\nname = \"Scale\"\ntype = \"choice\"\n\
         values = [\"0.5\", \"1\", \"1.0\"]\ndefault = \"0.5\"\n"
    ))
    .unwrap();
    assert_eq!(
        choice_opt.reflection.unwrap().scale_option.as_deref(),
        Some("mscale")
    );

    // Invalid scale values.
    for bad in ["0.25", "0.3", "0.0", "-0.5", "2.0"] {
        refused(
            &format!("[reflection]\nscale = {bad}\n"),
            "[reflection] scale",
        );
    }

    // Invalid scale_option references and types.
    refused(
        "[reflection]\nscale_option = \"missing\"\n",
        "reflection.scale_option: `missing` is no bool or choice of scales",
    );
    refused(
        "[reflection]\nscale_option = \"s\"\n\
         [[options]]\nid = \"s\"\nname = \"S\"\ntype = \"float\"\n\
         min = 0.5\nmax = 1.0\nstep = 0.5\ndefault = 0.5\n",
        "reflection.scale_option: `s` is no bool or choice of scales",
    );
    refused(
        "[reflection]\nscale_option = \"s\"\n\
         [[options]]\nid = \"s\"\nname = \"S\"\ntype = \"choice\"\n\
         values = [\"0.5\", \"0.25\"]\ndefault = \"0.5\"\n",
        "reflection.scale_option: `s` is no bool or choice of scales",
    );
    refused(
        "[reflection]\nscale_option = \"s\"\n\
         [[options]]\nid = \"s\"\nname = \"S\"\ntype = \"choice\"\n\
         values = [\"0.50000001\", \"1\"]\ndefault = \"1\"\n",
        "reflection.scale_option: `s` is no bool or choice of scales",
    );
    refused(
        "[reflection]\nscale_option = \"s\"\n\
         [[options]]\nid = \"s\"\nname = \"S\"\ntype = \"choice\"\n\
         values = [\"low\", \"high\"]\ndefault = \"low\"\n",
        "reflection.scale_option: `s` is no bool or choice of scales",
    );
    refused(
        "[reflection]\nscale_option = \"s\"\n\
         [[options]]\nid = \"s\"\nname = \"S\"\ntype = \"int\"\n\
         min = 0\nmax = 1\ndefault = 1\n",
        "reflection.scale_option: `s` is no bool or choice of scales",
    );

    // `[reflection]` with scale or scale_option still requires `[material]`.
    let no_mat = "schema = 1\nid = \"r\"\nname = \"R\"\nversion = \"1\"\napi = \"0.2\"\n\
                  [sky]\nfile = \"s.wgsl\"\n[reflection]\nscale = 1.0\n";
    assert!(
        Manifest::parse(no_mat)
            .unwrap_err()
            .to_string()
            .contains("[reflection] needs [material]")
    );

    // Reject `scale` and `scale_option` on non-`[reflection]` stages/sections.
    let small = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n";
    for (section, needle) in [
        (
            "[material]\nfile = \"m.wgsl\"\nscale = 1.0\n",
            "`scale` and `output` are keys of [[post]] only",
        ),
        (
            "[sky]\nfile = \"s.wgsl\"\nscale_option = \"hi\"\n",
            "unknown field `scale_option`",
        ),
        (
            "[material]\nfile = \"m.wgsl\"\nscale_option = \"hi\"\n",
            "unknown field `scale_option`",
        ),
        (
            "[material]\nfile = \"m.wgsl\"\n[shadow]\nscale = 1.0\n",
            "unknown field `scale`",
        ),
    ] {
        let e = Manifest::parse(&format!("{small}{section}"))
            .unwrap_err()
            .to_string();
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
    }
}
