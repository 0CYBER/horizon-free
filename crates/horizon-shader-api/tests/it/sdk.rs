//! The SDK: every template and the example pack pass the check, and the
//! `horizon-shader` tool makes, checks and packages a pack.
use horizon_shader_api::{Pack, check};
use std::{path::Path, process::Command};

const TOOL: &str = env!("CARGO_BIN_EXE_horizon-shader");

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-shader-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&str]) -> (bool, String) {
    let out = Command::new(TOOL).args(args).output().unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.success(), text)
}

#[test]
fn the_example_pack_passes() {
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/packs/golden_hour"));
    let report = check(&Pack::read(dir).unwrap()).unwrap();
    let labels: Vec<_> = report.stages.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(labels, ["Warm horizon", "Glow", "Colour grade"]);
}

/// Every built-in pack is its folder's files and passes the check, and Clear View stays the cheap
/// look it is for: one pass.
#[test]
fn the_built_in_packs_pass() {
    for bundled in horizon_shader_api::bundled::BUNDLED {
        let pack = bundled.pack().unwrap();
        assert_eq!(pack.manifest.id, bundled.id);
        let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/packs")).join(bundled.id);
        for (name, bytes) in &pack.files {
            assert_eq!(&std::fs::read(dir.join(name)).unwrap(), bytes, "{name}");
        }
        check(&pack).unwrap();
        assert!(pack.manifest.engine_antialiasing, "keeps the player's TAA");
        let switch = pack
            .manifest
            .runs_while
            .map(|i| &*pack.manifest.options[i].id);
        assert_eq!(switch, Some("strength"));
    }
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/packs/clear_view");
    let report = check(&Pack::read(Path::new(dir)).unwrap()).unwrap();
    let labels: Vec<_> = report.stages.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(labels, ["Grade"]);
}

/// Horizon's HDR look as a pack: its shared source is the look file, the one the renderer's own
/// shaders start with (`horizon-client-render`'s `gfx/wgsl_prefix.rs` reads it from this folder).
/// It reads the light sources' fields and the full-light lightmap, and `lit_tint` rather than the
/// terrain's looks.
#[test]
fn the_look_pack_passes() {
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/packs/horizon_hdr"));
    let pack = Pack::read(dir).unwrap();
    assert_eq!(pack.manifest.shared, ["hdr_look.wgsl"]);
    let report = check(&pack).unwrap();
    let labels: Vec<_> = report.stages.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(labels, ["Blocks", "Tone curve", "Entities"]);
    let material = &report.stages[0];
    assert!(material.light_source() && material.lit_tint() && !material.reads_looks());
    assert!(report.stages[2].light_source());
}

#[test]
fn the_traced_examples_pass_without_the_scene_and_with_it() {
    for (pack, label) in [
        ("traced_shadows", "Sun shadows"),
        ("traced_water", "Reflecting water"),
        ("traced_lights", "Block lights"),
    ] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("packs")
            .join(pack);
        let report = check(&Pack::read(&dir).unwrap()).unwrap();
        assert!(report.manifest.ray_tracing.is_some());
        let labels: Vec<_> = report.stages.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, [label]);
        assert!(report.stages[0].scene.is_some(), "{pack}");
    }
}

#[test]
#[ignore = "daily"]
fn the_tool_checks_a_pack_with_a_tonemap_stage() {
    let dir = scratch("api-0-2");
    let files = [
        (
            "horizon-shaders.toml",
            "schema = 1\nid = \"linear\"\nname = \"Linear\"\nversion = \"1.0.0\"\napi = \"0.2\"\n\
             [[post]]\nfile = \"post.wgsl\"\n[tonemap]\nfile = \"tonemap.wgsl\"\nname = \"Curve\"\n",
        ),
        (
            "post.wgsl",
            "fn post(input: PostInput) -> vec4<f32> { return input.color; }\n",
        ),
        (
            "tonemap.wgsl",
            "fn tonemap(input: TonemapInput) -> vec3<f32> { return input.color; }\n",
        ),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let (ok, text) = run(&["check", dir.to_str().unwrap()]);
    assert!(
        ok && text.contains("linear 1.0.0 (shader API 0.2): ok"),
        "{text}"
    );
    assert!(text.contains("  tonemap   Curve"), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn every_template_makes_a_pack_that_passes() {
    let root = scratch("templates");
    for template in ["post", "sky", "material"] {
        let dir = root.join(format!("My-{template}"));
        let dir_s = dir.to_str().unwrap();
        let (ok, text) = run(&["new", dir_s, "--template", template]);
        assert!(ok, "{text}");
        let pack = Pack::read(&dir).unwrap();
        assert_eq!(pack.manifest.id, format!("my_{template}"));
        assert_eq!(pack.manifest.name, format!("My {template}"));
        let (ok, text) = run(&["check", dir_s]);
        assert!(ok && text.contains(": ok"), "{text}");
    }
    let (ok, text) = run(&[
        "new",
        root.join("x").to_str().unwrap(),
        "--template",
        "water",
    ]);
    assert!(!ok && text.contains("no template \"water\""), "{text}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "daily"]
fn a_new_pack_keeps_the_name_it_was_given() {
    let root = scratch("new-name");
    for (n, name) in ["Day\\Night", "The \"Glow\"", "It's bright"]
        .into_iter()
        .enumerate()
    {
        let dir = root.join(format!("pack{n}"));
        let dir_s = dir.to_str().unwrap();
        let (ok, text) = run(&["new", dir_s, "--name", name]);
        assert!(ok, "{text}");
        assert_eq!(Pack::read(&dir).unwrap().manifest.name, name);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "daily"]
fn check_reports_declared_storage_costs() {
    let dir = scratch("costs");
    let path = dir.to_str().unwrap();
    std::fs::write(
        dir.join("post.wgsl"),
        "fn post(input: PostInput) -> vec4<f32> { return input.color; }",
    )
    .unwrap();
    let manifest = r#"schema=1
id="probe"
name="Probe"
version="1.0.0"
api="0.2"
[[post]]
file="post.wgsl"
"#;
    let resources = r#"[[resource]]
name="cells"
buffer=64
element="u32"
keep="view"
[[resource]]
name="tex"
format="rgba16float"
size=[16,8]
keep="view"
"#;
    for (extra, buffers, fixed) in [("", 0, 0), (resources, 64, 2048)] {
        std::fs::write(
            dir.join("horizon-shaders.toml"),
            format!("{manifest}{extra}"),
        )
        .unwrap();
        let (ok, json) = run(&["check", path, "--json"]);
        assert!(ok, "{json}");
        let report: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(report[0]["buffer_bytes"], buffers);
        assert_eq!(report[0]["fixed_texture_bytes"], fixed);
    }
    let (ok, text) = run(&["check", path]);
    assert!(
        ok && text.contains("64 buffer bytes, 2048 fixed texture bytes"),
        "{text}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn packs_and_checks_the_package() {
    let root = scratch("pack");
    let dir = root.join("glow");
    let dir_s = dir.to_str().unwrap();
    assert!(run(&["new", dir_s, "--name", "Glow"]).0);
    let out = root.join("glow.hshader");
    let (ok, text) = run(&["pack", dir_s, "--out", out.to_str().unwrap()]);
    assert!(ok, "{text}");
    let sha = text
        .split("sha256 ")
        .nth(1)
        .unwrap()
        .trim_end_matches([')', '\n'])
        .to_owned();
    let (ok, json) = run(&["check", out.to_str().unwrap(), "--json"]);
    assert!(ok, "{json}");
    let report: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(report[0]["ok"], true);
    assert_eq!(report[0]["id"], "glow");
    assert_eq!(report[0]["sha256"], sha.as_str());
    assert_eq!(report[0]["stages"][0]["stage"], "post");

    // A dynamic loop is advisory. The package must still load and check successfully.
    std::fs::write(
        dir.join("post.wgsl"),
        "override saturation: f32 = 1.15;\n\
         fn post(input: PostInput) -> vec4<f32> {\n\
             var color = input.color;\n\
             for (var i = 0; f32(i) < saturation; i++) { color *= 0.95; }\n\
             return color;\n}\n",
    )
    .unwrap();
    let path = root.join("dynamic.hshader");
    let package = path.to_str().unwrap();
    assert!(run(&["pack", dir_s, "--out", package]).0);
    check(&Pack::read(&path).unwrap()).unwrap();
    let (ok, text) = run(&["check", package]);
    assert!(ok && text.contains("warning: post.wgsl:"), "{text}");
    let (ok, json) = run(&["check", package, "--json"]);
    assert!(ok, "{json}");
    let report: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(report[0]["ok"], true);
    assert_eq!(report[0]["problems"], serde_json::json!([]));
    assert_eq!(report[0]["warnings"][0]["file"], "post.wgsl");

    std::fs::write(
        dir.join("post.wgsl"),
        "fn post(input: PostInput) -> vec4<f32> { return input.color }\n",
    )
    .unwrap();
    let (ok, json) = run(&["check", dir_s, "--json"]);
    assert!(!ok);
    let report: serde_json::Value =
        serde_json::from_str(json.split("\nerror:").next().unwrap()).unwrap();
    assert_eq!(report[0]["ok"], false);
    assert_eq!(report[0]["problems"][0]["file"], "post.wgsl");
    assert_eq!(report[0]["problems"][0]["line"], 1);
    let (ok, text) = run(&["pack", dir_s]);
    assert!(!ok && text.contains("failed the check"), "{text}");
    std::fs::remove_dir_all(root).unwrap();
}
