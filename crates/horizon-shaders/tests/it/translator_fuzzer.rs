//! Seeded mutation fuzzer for the shader-pack loader and GLSL translator.
//!
//! Starts from the checked-in fixture packs (`tests/packs/post-test`, `tests/packs/terrain-test`)
//! plus a synthetic pack covering compatibility/core profiles, gbuffers, shadow, geometry, compute,
//! `#include` chains, properties, and lang files. Each seeded iteration mutates pack files at the
//! GLSL, properties, byte, and stage-topology levels, zips the pack, runs it through `load_post`
//! with game-like `GameInputs`, and checks robustness invariants:
//! - no panics anywhere in pack loading, preprocessing, option/screen/texture parsing, or translation;
//! - every emitted vertex, fragment, and compute naga module passes full naga validation;
//! - every emitted module has an entry point for its expected stage;
//! - uniform offsets, initial values, sampler bindings, and image bindings are self-consistent.
//!
//! Any failures are grouped by `(invariant, signature)`, delta-shrunk to a minimal pack, and
//! formatted as a replayable report (`HORIZON_SHADER_FUZZ_SEED`, `HORIZON_SHADER_FUZZ_CASES`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{Cursor, Write as _};
use std::path::Path;

use horizon_shaders::{
    GameInputs, GbuffersInputs, GeometryInputs, Interface, Lang, Macros, Pack, Parts, Program,
    Properties, Screens, build_depth_prepass, dimension_folder, load_post, load_textures,
    on_glsl_stack, options, read_properties,
};
use naga::ShaderStage;
use naga::valid::{Capabilities, ValidationFlags, Validator};

/// Deterministic xorshift64* PRNG so every fuzz run is reproducible from a single `u64` seed.
#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        if n <= 1 {
            return 0;
        }
        (self.next() % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.below(slice.len())]
    }
}

/// An in-memory shader pack: paths relative to `shaders/` -> raw file bytes.
type VirtualPack = BTreeMap<String, Vec<u8>>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct FailureKey {
    invariant: String,
    signature: String,
}

#[derive(Clone, Debug)]
struct Failure {
    key: FailureKey,
    detail: String,
}

#[derive(Debug)]
struct FailureGroup {
    count: usize,
    first_case: usize,
    mutations: Vec<String>,
    detail: String,
    pack: VirtualPack,
}

const DEFAULT_SEED: u64 = 0x5460_f022_7a1e_c0de;
const DEFAULT_CASES: usize = 64;

/// Adversarial GLSL / preprocessor / directive lines targeting known tricky translator paths.
const ADVERSARIAL_GLSL: &[&str] = &[
    "#version 110",
    "#version 120",
    "#version 150 compatibility",
    "#version 330 core",
    "#version 430 core",
    "#version 460 core",
    "#version 0",
    "#version 999999999999999",
    "#version -1",
    "#extension GL_ARB_explicit_attrib_location : enable",
    "#extension GL_KHR_shader_subgroup_arithmetic : enable",
    "#include \"/lib/common.glsl\"",
    "#include \"/lib/missing.glsl\"",
    "#include \"../escape.glsl\"",
    "#include \"composite.fsh\"",
    "#include \"\"",
    "#define FOO(x) FOO(x)",
    "#define EMPTY",
    "#define A(a, b, c) ((a) + (b) * (c))",
    "#if 1 / 0",
    "#if 9223372036854775807 + 1",
    "#if defined(MC_VERSION) && (MC_VERSION > 0)",
    "#ifdef UNCLOSED_COND",
    "#endif",
    "#elif 1",
    "#else",
    "#line 999999999999",
    "/* DRAWBUFFERS:01234567 */",
    "/* DRAWBUFFERS:99999999 */",
    "/* DRAWBUFFERS: */",
    "/* RENDERTARGETS:0,1,2,99,-1 */",
    "const int colortex0Format = RGBA16F;",
    "const int colortex99Format = RGBA32F;",
    "const int shadowMapResolution = -1;",
    "const float shadowDistance = 1e308;",
    "const ivec3 workGroups = ivec3(0, -1, 999999999);",
    "const vec2 workGroupsRender = vec2(-1.0, 1e30);",
    "uniform bool u_flag = true;",
    "uniform int u_mismatch;",
    "uniform float u_mismatch;",
    "uniform mat4 gbufferModelView;",
    "uniform mat3 normalMatrix;",
    "uniform float alphaTestRef = 0.5;",
    "uniform int currentRenderedItemId;",
    "uniform sampler2D colortex0;",
    "uniform sampler2DShadow shadowtex0;",
    "uniform usampler3D customTex;",
    "layout(rgba16f) uniform image2D colorimg0;",
    "layout(r32ui) uniform uimage2D colorimg1;",
    "layout(std430, binding = 0) buffer Buf0 { uint data[]; };",
    "layout(std140, binding = 999999) uniform HugeBlock { vec4 v[1024]; };",
    "layout(location = 999) out vec4 out_high;",
    "layout(location = -1) in vec4 in_neg;",
    "layout(local_size_x = 0, local_size_y = 1, local_size_z = 1) in;",
    "layout(local_size_x = 999999) in;",
    "struct { vec4 a; int b; } anon_s;",
    "out Block { vec2 uv; vec4 col; } v_out;",
    "in Block { vec2 uv; vec4 col; } v_in;",
    "varying vec4 v_arr[0];",
    "varying vec4 v_huge[999999999];",
    "varying vec4 v_neg[-4];",
    "const float arr[] = float[](1.0, 2.0, 3.0);",
    "void take_img(layout(rgba16f) image2D im) { imageStore(im, ivec2(0), vec4(1.0)); }",
    "void take_samp(sampler2D s, vec2 p) { vec4 c = texture2D(s, p); }",
    "gl_FragData[99] = vec4(1.0);",
    "gl_FragData[-1] = vec4(1.0);",
    "gl_FragColor = texture2DLod(colortex0, vec2(0.5), 0.0);",
    "gl_Position = ftransform();",
    "gl_TexCoord[99] = gl_MultiTexCoord0;",
    "gl_FragDepth = 0.5;",
    "uint a = imageAtomicAdd(colorimg1, ivec2(0), 1u);",
    "uint b = atomicAdd(data[0], 1u);",
    "vec4 x = (((((((((((((((((((vec4(1.0)))))))))))))))))));",
    "int y = 1 ? 2 ? 3 ? 4 ? 5 : 6 : 7 : 8 : 9;",
    "/* unterminated comment",
    "*/",
    "// trailing backslash \\",
    "vec4 utf8_ident = vec4(1.0); // café 日本語 🦀",
    "#define M1 M2 M2\n#define M2 M3 M3\n#define M3 M4 M4\n#define M4 1",
    "float deep = (((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((1.0))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))));",
];

/// Adversarial `shaders.properties` / `block.properties` / `lang` lines.
const ADVERSARIAL_PROPERTIES: &[&str] = &[
    "blend.gbuffers_terrain = SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO",
    "blend.gbuffers_terrain = INVALID_FACTOR",
    "blend.final = off",
    "alphaTest.gbuffers_terrain = GREATER 0.1",
    "alphaTest.gbuffers_terrain = GL_LEQUAL NaN",
    "alphaTest.gbuffers_terrain = off",
    "indirect.deferred_a = 0 0",
    "indirect.deferred_a = 99 18446744073709551615",
    "indirect.deferred_a = 0 3",
    "bufferObject.0 = 64",
    "bufferObject.99 = -1",
    "bufferObject.1 = 99999999999999999999",
    "image.colorimg0 = colorimg0 RGBA16F true 1.0 1.0",
    "image.bad = only_one_token",
    "size.buffer.colortex0 = 0.5 0.5",
    "size.buffer.colortex0 = -1 0",
    "flip.composite.colortex0 = false",
    "program.composite.enabled = 1 / 0",
    "program.gbuffers_terrain.enabled = true",
    "clouds = fancy",
    "shadowTerrain = false",
    "separateAo = true",
    "oldLighting = false",
    "screen = A B [SUB]",
    "screen.SUB = <empty> * C",
    "profile.HIGH = A=1 !B",
    "#if MC_VERSION > 10000",
    "#endif",
    "block.1 = minecraft:stone minecraft:oak_leaves[persistent=true]",
    "option.A = Alpha café 🦀",
];

const STAGE_FILES: &[&str] = &[
    "composite.vsh",
    "composite.fsh",
    "final.vsh",
    "final.fsh",
    "gbuffers_terrain.vsh",
    "gbuffers_terrain.fsh",
    "gbuffers_terrain.gsh",
    "gbuffers_water.vsh",
    "gbuffers_water.fsh",
    "gbuffers_hand.vsh",
    "gbuffers_hand.fsh",
    "shadow.vsh",
    "shadow.gsh",
    "shadow.fsh",
    "deferred_a.csh",
    "world0/composite.fsh",
    "world-1/final.fsh",
];

/// Loads a checked-in fixture pack folder (`tests/packs/<name>/shaders`) into a [`VirtualPack`].
fn load_fixture_pack(name: &str) -> VirtualPack {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/packs")
        .join(name)
        .join("shaders");
    let mut files = VirtualPack::new();
    collect_dir(&root, &root, &mut files);
    assert!(
        !files.is_empty(),
        "fixture pack `{name}` should contain files under {}",
        root.display()
    );
    files
}

fn collect_dir(root: &Path, dir: &Path, out: &mut VirtualPack) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_dir(root, &path, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = fs::read(&path).unwrap();
            out.insert(rel, bytes);
        }
    }
}

/// A rich synthetic seed pack exercising core-profile GLSL, `#include`, gbuffers, shadow,
/// geometry, compute, storage buffers, storage images, and properties.
fn synthetic_seed_pack() -> VirtualPack {
    let entries: &[(&str, &str)] = &[
        (
            "shaders.properties",
            "alphaTest.gbuffers_terrain = GREATER 0.1\n\
             blend.gbuffers_water = SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ONE_MINUS_SRC_ALPHA\n\
             bufferObject.0 = 256\n\
             image.voxels = none RED_INTEGER R32UI UNSIGNED_INT false false 4 4 4\n\
             screen = GAIN\n",
        ),
        ("block.properties", "block.1 = minecraft:oak_leaves\n"),
        ("lang/en_us.lang", "option.GAIN = Gain\n"),
        (
            "lib/common.glsl",
            "#define GAIN 1.0 // [0.5 1.0 2.0]\n\
             vec3 tone(vec3 c) { return c * GAIN; }\n",
        ),
        (
            "gbuffers_terrain.vsh",
            "#version 330 core\n\
             #include \"/lib/common.glsl\"\n\
             in vec3 vaPosition;\n\
             in vec2 vaUV0;\n\
             in vec4 vaColor;\n\
             uniform mat4 modelViewMatrix;\n\
             uniform mat4 projectionMatrix;\n\
             out vec2 uv;\n\
             out vec4 col;\n\
             void main() {\n\
                 uv = vaUV0;\n\
                 col = vaColor;\n\
                 gl_Position = projectionMatrix * modelViewMatrix * vec4(vaPosition, 1.0);\n\
             }\n",
        ),
        (
            "gbuffers_terrain.fsh",
            "#version 330 core\n\
             #include \"/lib/common.glsl\"\n\
             uniform sampler2D gtexture;\n\
             uniform float alphaTestRef = 0.1;\n\
             in vec2 uv;\n\
             in vec4 col;\n\
             /* RENDERTARGETS: 0 */\n\
             layout(location = 0) out vec4 fragColor;\n\
             void main() {\n\
                 vec4 c = texture(gtexture, uv) * col;\n\
                 if (c.a < alphaTestRef) discard;\n\
                 fragColor = vec4(tone(c.rgb), c.a);\n\
             }\n",
        ),
        (
            "shadow.vsh",
            "#version 330\n\
             out vec2 vUv;\n\
             void main() {\n\
                 vUv = gl_MultiTexCoord0.xy;\n\
                 gl_Position = ftransform();\n\
             }\n",
        ),
        (
            "shadow.gsh",
            "#version 330\n\
             layout(triangles) in;\n\
             layout(triangle_strip, max_vertices = 3) out;\n\
             in vec2 vUv[];\n\
             out vec2 gUv;\n\
             void main() {\n\
                 for (int i = 0; i < 3; i++) {\n\
                     gl_Position = gl_in[i].gl_Position;\n\
                     gUv = vUv[i];\n\
                     EmitVertex();\n\
                 }\n\
                 EndPrimitive();\n\
             }\n",
        ),
        (
            "shadow.fsh",
            "#version 330\n\
             uniform sampler2D tex;\n\
             in vec2 gUv;\n\
             layout(location = 0) out vec4 fragColor;\n\
             void main() {\n\
                 fragColor = texture(tex, gUv);\n\
             }\n",
        ),
        (
            "deferred_a.csh",
            "#version 430 core\n\
             layout(local_size_x = 8, local_size_y = 8, local_size_z = 1) in;\n\
             layout(rgba16f) uniform image2D colorimg0;\n\
             layout(std430, binding = 0) buffer Counter { uint count[]; };\n\
             const vec2 workGroupsRender = vec2(1.0, 1.0);\n\
             void main() {\n\
                 ivec2 p = ivec2(gl_GlobalInvocationID.xy);\n\
                 vec4 c = imageLoad(colorimg0, p);\n\
                 atomicAdd(count[0], 1u);\n\
                 imageStore(colorimg0, p, c);\n\
             }\n",
        ),
        (
            "composite.vsh",
            "#version 120\n\
             varying vec2 texcoord;\n\
             void main() {\n\
                 gl_Position = ftransform();\n\
                 texcoord = (gl_TextureMatrix[0] * gl_MultiTexCoord0).xy;\n\
             }\n",
        ),
        (
            "composite.fsh",
            "#version 120\n\
             #include \"/lib/common.glsl\"\n\
             uniform sampler2D colortex0;\n\
             uniform sampler2DShadow shadowtex0;\n\
             varying vec2 texcoord;\n\
             void main() {\n\
                 vec4 c = texture2D(colortex0, texcoord);\n\
                 float s = shadow2D(shadowtex0, vec3(texcoord, 0.5)).r;\n\
                 /* DRAWBUFFERS:0 */\n\
                 gl_FragData[0] = vec4(tone(c.rgb) * s, 1.0);\n\
             }\n",
        ),
        (
            "final.vsh",
            "#version 120\n\
             varying vec2 texcoord;\n\
             void main() {\n\
                 gl_Position = ftransform();\n\
                 texcoord = gl_MultiTexCoord0.xy;\n\
             }\n",
        ),
        (
            "final.fsh",
            "#version 120\n\
             uniform sampler2D colortex0;\n\
             varying vec2 texcoord;\n\
             void main() {\n\
                 gl_FragColor = texture2D(colortex0, texcoord);\n\
             }\n",
        ),
    ];
    entries
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.as_bytes().to_vec()))
        .collect()
}

fn seed_packs() -> Vec<(&'static str, VirtualPack)> {
    vec![
        ("post-test", load_fixture_pack("post-test")),
        ("terrain-test", load_fixture_pack("terrain-test")),
        ("synthetic-full", synthetic_seed_pack()),
    ]
}

fn zip_virtual_pack(pack: &VirtualPack) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (path, bytes) in pack {
        writer.start_file(format!("shaders/{path}"), opts).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// Game-like vertex and geometry inputs matching the renderer's real contracts.
fn game_inputs() -> GameInputs {
    let terrain = GbuffersInputs {
        declarations: "layout(location = 0) in vec3 hz_v_pos;".into(),
        body: "    hz_Vertex = vec4(hz_v_pos, 1.0);\n    hz_Color = vec4(1.0);\n".into(),
        attributes: vec![("mc_Entity", "vec4", "vec4(-1.0)")],
        ..Default::default()
    };
    GameInputs {
        terrain: Some(terrain.clone()),
        sky: Some(terrain.clone()),
        celestial: Some(terrain.clone()),
        entities: Some(terrain.clone()),
        clouds: Some(terrain.clone()),
        weather: Some(terrain.clone()),
        lines: Some(terrain.clone()),
        hand: Some(GbuffersInputs {
            item_id_declared: true,
            ..terrain.clone()
        }),
        terrain_parts: Some([terrain.clone(), terrain.clone()]),
        terrain_one_pass: Some(GbuffersInputs {
            parts: Some(Parts {
                solid: "hz_v_pos.x > 0.0".into(),
                cutout_alpha_test: None,
            }),
            ..terrain.clone()
        }),
        split_terrain_parts: false,
        mod_programs: Vec::new(),
        terrain_geometry: Some(GeometryInputs {
            inputs: GbuffersInputs {
                declarations: format!(
                    "layout(set = 3, binding = 1) readonly buffer HzVertices {{ uint hz_vertices[]; }};\n{}",
                    terrain.declarations
                ),
                ..terrain.clone()
            },
            pull: "        hz_v_pos = uintBitsToFloat(uvec3(hz_vertices[hz_vertex_index * 6u], \
                   hz_vertices[hz_vertex_index * 6u + 1u], hz_vertices[hz_vertex_index * 6u + 2u]));\n"
                .into(),
            index: "uint(@)".into(),
        }),
        entity_geometry: Some(GeometryInputs {
            inputs: GbuffersInputs {
                declarations: format!(
                    "layout(set = 1, binding = 0) readonly buffer HzEntityVertices {{ uint hz_entity_vertices[]; }};\n{}",
                    terrain.declarations
                ),
                ..terrain.clone()
            },
            pull: "        hz_v_pos = uintBitsToFloat(uvec3(hz_entity_vertices[hz_vertex_index * 11u], \
                   hz_entity_vertices[hz_vertex_index * 11u + 1u], hz_entity_vertices[hz_vertex_index * 11u + 2u]));\n"
                .into(),
            index: "uint(@)".into(),
        }),
    }
}

fn mutate_pack(base: &VirtualPack, rng: &mut Rng) -> (VirtualPack, Vec<String>) {
    let mut pack = base.clone();
    let mut trace = Vec::new();
    let steps = 1 + rng.below(4);
    for _ in 0..steps {
        let keys: Vec<String> = pack.keys().cloned().collect();
        if keys.is_empty() {
            break;
        }
        match rng.below(7) {
            // 0: Inject an adversarial GLSL / preprocessor line into a shader file.
            0 => {
                let target = pick_shader_or_any(&keys, rng);
                let snippet = *rng.pick(ADVERSARIAL_GLSL);
                let text = String::from_utf8_lossy(&pack[&target]).into_owned();
                let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
                let pos = rng.below(lines.len() + 1);
                lines.insert(pos, snippet.to_owned());
                pack.insert(target.clone(), (lines.join("\n") + "\n").into_bytes());
                trace.push(format!("insert-glsl({target}@{pos}: {snippet})"));
            }
            // 1: Splice, duplicate, swap, or delete lines in a file.
            1 => {
                let target = rng.pick(&keys).clone();
                let text = String::from_utf8_lossy(&pack[&target]).into_owned();
                let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
                if !lines.is_empty() {
                    let idx = rng.below(lines.len());
                    match rng.below(3) {
                        0 => {
                            let dup = lines[idx].clone();
                            lines.insert(idx, dup);
                            trace.push(format!("dup-line({target}@{idx})"));
                        }
                        1 => {
                            lines.remove(idx);
                            trace.push(format!("del-line({target}@{idx})"));
                        }
                        _ => {
                            let other = rng.below(lines.len());
                            lines.swap(idx, other);
                            trace.push(format!("swap-line({target}@{idx}<->{other})"));
                        }
                    }
                    pack.insert(target, (lines.join("\n") + "\n").into_bytes());
                }
            }
            // 2: Truncate a file mid-token / mid-comment / mid-byte.
            2 => {
                let target = rng.pick(&keys).clone();
                let bytes = pack.get_mut(&target).unwrap();
                if !bytes.is_empty() {
                    let cut = rng.below(bytes.len());
                    bytes.truncate(cut);
                    trace.push(format!("truncate({target}@{cut})"));
                }
            }
            // 3: Inject raw weird bytes (NUL, CRLF, BOM, UTF-8 multibyte, invalid UTF-8).
            3 => {
                let target = rng.pick(&keys).clone();
                let payloads: &[&[u8]] = &[
                    b"\0",
                    b"\r\n",
                    "\u{feff}".as_bytes(),
                    "café日本語🦀".as_bytes(),
                    &[0xff, 0xfe, 0x80, 0xc3, 0x28],
                    b"/*\0*/",
                    b"\\",
                ];
                let payload = *rng.pick(payloads);
                let bytes = pack.get_mut(&target).unwrap();
                let pos = rng.below(bytes.len() + 1);
                bytes.splice(pos..pos, payload.iter().copied());
                trace.push(format!(
                    "inject-bytes({target}@{pos}, len={})",
                    payload.len()
                ));
            }
            // 4: Mutate properties / lang files.
            4 => {
                let prop_files = ["shaders.properties", "block.properties", "lang/en_us.lang"];
                let target = (*rng.pick(&prop_files)).to_owned();
                let line = *rng.pick(ADVERSARIAL_PROPERTIES);
                let mut text = pack
                    .get(&target)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                text.push_str(line);
                text.push('\n');
                pack.insert(target.clone(), text.into_bytes());
                trace.push(format!("append-prop({target}: {line})"));
            }
            // 5: Stage topology mutation (cross-stage copy, dimension override, or removal).
            5 => {
                if rng.below(3) == 0 && keys.len() > 1 {
                    let removed = rng.pick(&keys).clone();
                    pack.remove(&removed);
                    trace.push(format!("remove-file({removed})"));
                } else {
                    let src = rng.pick(&keys).clone();
                    let dst = (*rng.pick(STAGE_FILES)).to_owned();
                    let bytes = pack[&src].clone();
                    pack.insert(dst.clone(), bytes);
                    trace.push(format!("copy-stage({src}->{dst})"));
                }
            }
            // 6: Corrupt tokens / delimiters inside a file.
            _ => {
                let target = pick_shader_or_any(&keys, rng);
                let junk = *rng.pick(&[
                    "(",
                    ")",
                    "{",
                    "}",
                    "[",
                    "]",
                    "/*",
                    "*/",
                    "//",
                    ";",
                    ",",
                    "?",
                    ":",
                    "\\",
                    "\"",
                    "##",
                    "#",
                    "99999999999999999999999",
                    "-0",
                    "1e9999",
                ]);
                let mut text = String::from_utf8_lossy(&pack[&target]).into_owned();
                let char_positions: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
                let pos = if char_positions.is_empty() {
                    0
                } else {
                    *rng.pick(&char_positions)
                };
                text.insert_str(pos, junk);
                pack.insert(target.clone(), text.into_bytes());
                trace.push(format!("inject-token({target}@{pos}: {junk})"));
            }
        }
    }
    (pack, trace)
}

fn pick_shader_or_any(keys: &[String], rng: &mut Rng) -> String {
    let shaders: Vec<&String> = keys
        .iter()
        .filter(|k| {
            [".vsh", ".fsh", ".gsh", ".csh", ".glsl"]
                .iter()
                .any(|ext| k.ends_with(ext))
        })
        .collect();
    if shaders.is_empty() {
        rng.pick(keys).clone()
    } else {
        (*rng.pick(&shaders)).clone()
    }
}

/// Evaluates all robustness invariants on a [`VirtualPack`]. Returns `Ok(())` when every
/// invariant holds, or `Err(Failure)` on the first violated invariant.
fn evaluate_pack(vpack: &VirtualPack, inputs: &GameInputs) -> Result<(), Failure> {
    let bytes = zip_virtual_pack(vpack);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        on_glsl_stack(|| evaluate_pack_inner(bytes, inputs))
    }));
    match result {
        Ok(Ok(inner)) => inner,
        Ok(Err(err)) => Err(Failure {
            key: FailureKey {
                invariant: "worker-stack".to_owned(),
                signature: normalize_signature(&err),
            },
            detail: err,
        }),
        Err(payload) => {
            let msg = panic_message(payload.as_ref());
            let sig = normalize_signature(&msg);
            Err(Failure {
                key: FailureKey {
                    invariant: "no-panic".to_owned(),
                    signature: sig,
                },
                detail: msg,
            })
        }
    }
}

fn evaluate_pack_inner(bytes: Vec<u8>, inputs: &GameInputs) -> Result<(), Failure> {
    let Ok(pack) = Pack::from_zip_bytes("fuzz.zip", bytes.clone()) else {
        return Ok(());
    };
    check_loaded_pack(&pack, inputs)?;

    // Run it all again with one option off its default, so the loader reads rewritten sources.
    let chosen = options(&pack).into_iter().find_map(|(name, opt)| {
        let value = opt.values.into_iter().find(|v| *v != opt.default)?;
        Some(BTreeMap::from([(name, value)]))
    });
    if let Some(chosen) = chosen {
        check_loaded_pack(&pack.with_chosen(chosen), inputs)?;
    }
    Ok(())
}

fn check_loaded_pack(pack: &Pack, inputs: &GameInputs) -> Result<(), Failure> {
    let mut macros = Macros::standard();
    macros.define_renderer(4);
    let (shaders, _feature_notes) = read_properties(pack, &mut macros);
    let opts = options(pack);
    let _screens = Screens::parse(&shaders, &opts);
    let _lang = Lang::load(pack, "en_us");
    for id in ["block", "item", "entity", "dimension"] {
        if let Some(text) = pack.read_text(&format!("{id}.properties")) {
            let _ = Properties::parse(&text, &macros);
        }
    }
    let _textures = load_textures(pack, &shaders);

    // Load post + gbuffers + shadow + geometry + compute across the default dimension folder
    // (and any mutated dimension folders that exist in the pack).
    let mut folders = vec![dimension_folder(pack, 0)];
    for dim in [-1, 1] {
        let f = dimension_folder(pack, dim);
        if !f.is_empty() && !folders.contains(&f) {
            folders.push(f);
        }
    }
    for folder in &folders {
        let post = load_post(pack, folder, &shaders, &macros, inputs);

        for (label, pp) in all_post_programs(&post) {
            if let Some(program) = &pp.program {
                check_program(&label, program)?;
                if matches!(label.as_str(), "terrain" | "terrain_cutout")
                    && let Some(prepass) = build_depth_prepass(&program.vertex, &program.fragment)
                {
                    check_module(
                        &format!("{label}.prepass.vsh"),
                        &prepass.vertex,
                        ShaderStage::Vertex,
                    )?;
                    check_module(
                        &format!("{label}.prepass.fsh"),
                        &prepass.prepass_fragment,
                        ShaderStage::Fragment,
                    )?;
                    check_module(
                        &format!("{label}.shaded.fsh"),
                        &prepass.shaded_fragment,
                        ShaderStage::Fragment,
                    )?;
                }
            }
            for (cname, compute) in &pp.compute {
                check_module(
                    &format!("{label}:{cname}.csh"),
                    &compute.module,
                    ShaderStage::Compute,
                )?;
                check_interface(&format!("{label}:{cname}.csh"), &compute.interface)?;
            }
        }
    }
    Ok(())
}

fn all_post_programs(post: &horizon_shaders::Post) -> Vec<(String, &horizon_shaders::PostProgram)> {
    let mut out = Vec::new();
    for p in post.programs.iter().chain(&post.shadow_comp) {
        out.push((p.name.clone(), p));
    }
    for (label, maybe) in [
        ("terrain", post.terrain.as_ref()),
        ("terrain_cutout", post.terrain_cutout.as_ref()),
        ("water", post.water.as_ref()),
        ("sky", post.sky.as_ref()),
        ("sky_textured", post.sky_textured.as_ref()),
        ("entities", post.entities.as_ref()),
        ("block", post.block.as_ref()),
        ("block_translucent", post.block_translucent.as_ref()),
        ("entities_translucent", post.entities_translucent.as_ref()),
        ("particles", post.particles.as_ref()),
        ("particles_translucent", post.particles_translucent.as_ref()),
        ("beacon_beam", post.beacon_beam.as_ref()),
        ("damaged_block", post.damaged_block.as_ref()),
        ("clouds", post.clouds.as_ref()),
        ("lines", post.lines.as_ref()),
        ("weather", post.weather.as_ref()),
        ("hand", post.hand.as_ref()),
        ("hand_water", post.hand_water.as_ref()),
        ("shadow", post.shadow.as_ref()),
        ("shadow_water", post.shadow_water.as_ref()),
        ("shadow_water_plain", post.shadow_water_plain.as_ref()),
        ("shadow_entities", post.shadow_entities.as_ref()),
        ("shadow_block", post.shadow_block.as_ref()),
    ] {
        if let Some(pp) = maybe {
            out.push((label.to_owned(), pp));
        }
    }
    out
}

fn check_program(name: &str, program: &Program) -> Result<(), Failure> {
    check_module(&format!("{name}.vsh"), &program.vertex, ShaderStage::Vertex)?;
    check_module(
        &format!("{name}.fsh"),
        &program.fragment,
        ShaderStage::Fragment,
    )?;
    check_interface(name, &program.interface)?;
    Ok(())
}

fn check_module(
    label: &str,
    module: &naga::Module,
    expected_stage: ShaderStage,
) -> Result<(), Failure> {
    if let Err(err) = Validator::new(ValidationFlags::all(), Capabilities::all()).validate(module) {
        let msg = format!("{label}: {err}");
        return Err(Failure {
            key: FailureKey {
                invariant: "naga-validate".to_owned(),
                signature: normalize_signature(&err.to_string()),
            },
            detail: msg,
        });
    }
    if !module
        .entry_points
        .iter()
        .any(|ep| ep.stage == expected_stage)
    {
        return Err(Failure {
            key: FailureKey {
                invariant: "entry-point".to_owned(),
                signature: format!("missing-{expected_stage:?}"),
            },
            detail: format!("{label}: no {expected_stage:?} entry point"),
        });
    }
    Ok(())
}

fn check_interface(label: &str, interface: &Interface) -> Result<(), Failure> {
    if interface.initial_values.len() != interface.uniform_size as usize {
        return Err(Failure {
            key: FailureKey {
                invariant: "interface-layout".to_owned(),
                signature: "initial-values-len-mismatch".to_owned(),
            },
            detail: format!(
                "{label}: initial_values.len()={} != uniform_size={}",
                interface.initial_values.len(),
                interface.uniform_size
            ),
        });
    }
    for u in &interface.uniforms {
        if interface.uniform_size > 0 && u.offset >= interface.uniform_size {
            return Err(Failure {
                key: FailureKey {
                    invariant: "interface-layout".to_owned(),
                    signature: "uniform-offset-oob".to_owned(),
                },
                detail: format!(
                    "{label}: uniform `{}` offset {} >= uniform_size {}",
                    u.name, u.offset, interface.uniform_size
                ),
            });
        }
    }
    let mut sampler_bindings = BTreeSet::new();
    for s in &interface.samplers {
        if !sampler_bindings.insert(s.binding) {
            return Err(Failure {
                key: FailureKey {
                    invariant: "interface-layout".to_owned(),
                    signature: "duplicate-sampler-binding".to_owned(),
                },
                detail: format!(
                    "{label}: duplicate sampler binding {} on `{}`",
                    s.binding, s.name
                ),
            });
        }
    }
    let mut image_bindings = BTreeSet::new();
    for img in &interface.images {
        if !image_bindings.insert(img.binding) {
            return Err(Failure {
                key: FailureKey {
                    invariant: "interface-layout".to_owned(),
                    signature: "duplicate-image-binding".to_owned(),
                },
                detail: format!(
                    "{label}: duplicate image binding {} on `{}`",
                    img.binding, img.name
                ),
            });
        }
    }
    Ok(())
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else {
        "non-string panic payload".to_owned()
    }
}

fn normalize_signature(raw: &str) -> String {
    raw.lines()
        .next()
        .unwrap_or("empty")
        .chars()
        .take(96)
        .collect()
}

/// Delta-shrinks a failing [`VirtualPack`] while preserving the exact [`FailureKey`].
fn shrink_pack<F>(pack: &VirtualPack, target: &FailureKey, mut check: F) -> VirtualPack
where
    F: FnMut(&VirtualPack) -> Result<(), Failure>,
{
    let mut current = pack.clone();

    // Pass 1: drop whole files when the same failure still reproduces.
    let files: Vec<String> = current.keys().cloned().collect();
    for file in files {
        if current.len() <= 1 {
            break;
        }
        let mut candidate = current.clone();
        candidate.remove(&file);
        if matches!(check(&candidate), Err(f) if f.key == *target) {
            current = candidate;
        }
    }

    // Pass 2: binary-chunk line reduction on each remaining file.
    let files: Vec<String> = current.keys().cloned().collect();
    for file in files {
        let Ok(text) = String::from_utf8(current[&file].clone()) else {
            continue;
        };
        let mut lines: Vec<&str> = text.lines().collect();
        let mut chunk = (lines.len() / 2).max(1);
        while lines.len() > 1 && chunk > 0 {
            let mut i = 0;
            let mut reduced = false;
            while i < lines.len() {
                let end = (i + chunk).min(lines.len());
                let mut next_lines = Vec::with_capacity(lines.len() - (end - i));
                next_lines.extend_from_slice(&lines[..i]);
                next_lines.extend_from_slice(&lines[end..]);
                let mut candidate = current.clone();
                candidate.insert(file.clone(), (next_lines.join("\n") + "\n").into_bytes());
                if matches!(check(&candidate), Err(f) if f.key == *target) {
                    lines = next_lines;
                    current = candidate;
                    reduced = true;
                } else {
                    i += chunk;
                }
            }
            if !reduced {
                chunk /= 2;
            }
        }
    }

    current
}

fn format_report(
    seed: u64,
    cases: usize,
    groups: &BTreeMap<FailureKey, FailureGroup>,
    inputs: &GameInputs,
) -> String {
    let mut out = String::new();
    writeln!(
        out,
        "Shader translator fuzzer found {} unique failure group(s) across {cases} cases.",
        groups.len()
    )
    .unwrap();
    writeln!(
        out,
        "Replay: HORIZON_SHADER_FUZZ_SEED={seed} HORIZON_SHADER_FUZZ_CASES={cases} cargo test -p horizon-shaders --test it translator_fuzzer -- --nocapture"
    )
    .unwrap();
    for (key, group) in groups {
        let shrunk = shrink_pack(&group.pack, key, |p| evaluate_pack(p, inputs));
        writeln!(
            out,
            "\n=== [{}] {} (hits={}, first_case={}) ===",
            key.invariant, key.signature, group.count, group.first_case
        )
        .unwrap();
        writeln!(out, "detail: {}", group.detail).unwrap();
        writeln!(out, "mutations: {}", group.mutations.join("; ")).unwrap();
        writeln!(out, "shrunk pack ({} file(s)):", shrunk.len()).unwrap();
        for (path, bytes) in &shrunk {
            let preview = String::from_utf8_lossy(bytes);
            writeln!(
                out,
                "--- shaders/{path} ({} bytes) ---\n{preview}",
                bytes.len()
            )
            .unwrap();
        }
    }
    out
}

#[test]
fn seeded_pack_mutations_preserve_translator_invariants() {
    let seed = std::env::var("HORIZON_SHADER_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_SEED);
    let cases = std::env::var("HORIZON_SHADER_FUZZ_CASES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(DEFAULT_CASES);

    let seeds = seed_packs();
    let inputs = game_inputs();
    let mut rng = Rng::new(seed);
    let mut groups: BTreeMap<FailureKey, FailureGroup> = BTreeMap::new();

    // First verify every unmutated seed pack itself satisfies all invariants.
    for (name, seed_pack) in &seeds {
        if let Err(failure) = evaluate_pack(seed_pack, &inputs) {
            panic!(
                "unmutated seed pack `{name}` violated invariant `{}`: {}",
                failure.key.invariant, failure.detail
            );
        }
    }

    // A skipped program passes every invariant, so check the synthetic seed's programs load.
    let bytes = zip_virtual_pack(&synthetic_seed_pack());
    on_glsl_stack(|| {
        let pack = Pack::from_zip_bytes("seed.zip", bytes).unwrap();
        let mut macros = Macros::standard();
        macros.define_renderer(4);
        let (shaders, _) = read_properties(&pack, &mut macros);
        let post = load_post(&pack, "", &shaders, &macros, &inputs);
        let loaded: Vec<String> = all_post_programs(&post).into_iter().map(|p| p.0).collect();
        for name in ["deferred", "composite", "final", "terrain", "shadow"] {
            assert!(
                loaded.iter().any(|l| l == name),
                "`{name}` didn't load: {:?}",
                post.notes
            );
        }
        let geometry = post.shadow.map(|p| p.geometry_triangles);
        assert!(geometry > Some(0), "no geometry stage: {:?}", post.notes);
    })
    .unwrap();

    for case in 0..cases {
        let (seed_name, base) = rng.pick(&seeds);
        let (mutated, mut mutations) = mutate_pack(base, &mut rng);
        mutations.insert(0, format!("seed={seed_name}"));
        if let Err(failure) = evaluate_pack(&mutated, &inputs) {
            groups
                .entry(failure.key)
                .and_modify(|g| g.count += 1)
                .or_insert(FailureGroup {
                    count: 1,
                    first_case: case,
                    mutations,
                    detail: failure.detail,
                    pack: mutated,
                });
        }
    }

    if !groups.is_empty() {
        panic!("{}", format_report(seed, cases, &groups, &inputs));
    }
}

#[test]
fn shrinker_minimizes_failing_pack_deterministically() {
    let mut pack = VirtualPack::new();
    pack.insert("unused.fsh".to_owned(), b"void main() {}\n".to_vec());
    pack.insert(
        "target.fsh".to_owned(),
        b"#version 120\nfloat a = 1.0;\nTRIGGER_BUG;\nfloat b = 2.0;\n".to_vec(),
    );
    let key = FailureKey {
        invariant: "no-panic".to_owned(),
        signature: "synthetic-trigger".to_owned(),
    };
    let shrunk = shrink_pack(&pack, &key, |candidate| {
        if candidate
            .get("target.fsh")
            .is_some_and(|b| b.windows(b"TRIGGER_BUG".len()).any(|w| w == b"TRIGGER_BUG"))
        {
            Err(Failure {
                key: key.clone(),
                detail: "synthetic trigger".to_owned(),
            })
        } else {
            Ok(())
        }
    });
    assert_eq!(shrunk.len(), 1);
    assert_eq!(
        std::str::from_utf8(&shrunk["target.fsh"]).unwrap().trim(),
        "TRIGGER_BUG;"
    );
}
