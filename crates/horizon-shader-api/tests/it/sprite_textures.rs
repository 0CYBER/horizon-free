//! `[[textures]] sprites`: a texture array of block sprites of the game's resource packs, in the
//! manifest's rules, the WGSL declared for it and the check of stages that read it.
use horizon_shader_api::{MANIFEST, Manifest, Pack, StageKind, TextureSource, check, compose};
use std::collections::BTreeMap;

const HEAD: &str = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n";
const SKY: &str = "[sky]\nfile = \"sky.wgsl\"\n";
const GLASS: &str = "[[textures]]\nid = \"glass_sprites\"\n\
                     sprites = [\"block/ice\", \"block/slime_block\", \"block/honey_block_top\"]\n";

fn parse(rest: &str) -> Result<Manifest, String> {
    Manifest::parse(&format!("{HEAD}{SKY}{rest}"))
}

fn refused(rest: &str, needle: &str) {
    let e = parse(rest).expect_err(rest);
    assert!(e.contains(needle), "{needle:?} not in {e:?}");
}

fn sprites(manifest: &Manifest, entry: usize) -> Vec<&str> {
    match &manifest.textures[entry].source {
        TextureSource::Sprites(names) => names.iter().map(String::as_str).collect(),
        TextureSource::File { .. } => panic!("entry {entry} is a file"),
    }
}

#[test]
fn a_texture_lists_block_sprites_by_name_or_names_a_png() {
    let m = parse(GLASS).unwrap();
    // The namespace defaults to minecraft; the layers keep the list's order.
    assert_eq!(
        sprites(&m, 0),
        [
            "minecraft:block/ice",
            "minecraft:block/slime_block",
            "minecraft:block/honey_block_top"
        ]
    );
    // Filter and wrap work as for a PNG, and another namespace stays as written.
    let m = parse(
        "[[textures]]\nid = \"a\"\nsprites = [\"mod:block/x\"]\nfilter = \"nearest\"\n\
         wrap = \"clamp\"\n",
    )
    .unwrap();
    assert_eq!(sprites(&m, 0), ["mod:block/x"]);
    assert!(!m.textures[0].linear && !m.textures[0].repeat);
    // An entry takes one of the 8 `[[textures]]`, whatever its number of names, and mixes with
    // PNG entries.
    let entry = |i: usize| format!("[[textures]]\nid = \"t{i}\"\nsprites = [\"block/ice\"]\n");
    let png = "[[textures]]\nid = \"noise\"\nfile = \"noise.png\"\n";
    let eight: String = (0..7).map(entry).collect::<String>() + png;
    assert_eq!(parse(&eight).unwrap().textures.len(), 8);
    refused(&format!("{eight}{}", entry(8)), "9 [[textures]]");
    // 64 names, the most.
    let names = |n: usize| {
        let list: Vec<String> = (0..n).map(|i| format!("\"block/s{i}\"")).collect();
        format!(
            "[[textures]]\nid = \"many\"\nsprites = [{}]\n",
            list.join(", ")
        )
    };
    assert_eq!(sprites(&parse(&names(64)).unwrap(), 0).len(), 64);
    refused(&names(65), "65 sprites; 1 to 64");
    refused(&names(0), "0 sprites; 1 to 64");
}

#[test]
fn a_texture_has_a_png_or_sprites_and_each_sprite_is_named_once() {
    let one = |keys: &str| format!("[[textures]]\nid = \"a\"\n{keys}");
    refused(
        &one("file = \"a.png\"\nsprites = [\"block/ice\"]\n"),
        "texture \"a\" has file and sprites: give one",
    );
    refused(&one(""), "texture \"a\" needs file or sprites");
    refused(
        &one("sprites = [\"block/ice\"]\ndepth = 2\n"),
        "texture \"a\": depth goes with file only",
    );
    // The layers' order and number come from the list: no pattern.
    refused(&one("sprites = [\"block/*_ice\"]\n"), "has a *");
    refused(&one("sprites = [\"*\"]\n"), "has a *");
    refused(
        &one("sprites = [\"block/ice\", \"block/slime_block\", \"block/ice\"]\n"),
        "the sprite \"minecraft:block/ice\" is listed twice",
    );
    // The same sprite with and without its namespace is the same name.
    refused(
        &one("sprites = [\"block/ice\", \"minecraft:block/ice\"]\n"),
        "listed twice",
    );
    for bad in ["", "Block/Ice", "block/ice ", "a:b:c", ":block/ice", "#ice"] {
        refused(&one(&format!("sprites = [{bad:?}]\n")), "is not `name` or");
    }
    // The other keys of an entry keep their own refusals.
    refused(
        &one("sprites = [\"block/ice\"]\nwrap = \"mirror\"\n"),
        "repeat or clamp",
    );
    refused(
        &one("sprites = [\"block/ice\"]\nfilter = \"cubic\"\n"),
        "linear or nearest",
    );
}

#[test]
fn the_game_s_sprites_give_each_name_its_layer_or_none() {
    let m = parse(&format!(
        "{GLASS}[[textures]]\nid = \"noise\"\nfile = \"noise.png\"\n\
         [[textures]]\nid = \"more\"\nsprites = [\"block/honey_block_top\", \"block/stone\"]\n"
    ))
    .unwrap();
    // Layers in the game's order, not the list's; two names may share a layer.
    let game = [
        ("minecraft:block/stone", 9),
        ("minecraft:block/honey_block_top", 4),
        ("minecraft:block/ice", 7),
        ("minecraft:block/packed_ice", 7),
    ];
    // Entries with sprites only, in manifest order; the PNG entry has none.
    assert_eq!(
        m.sprite_textures(game),
        [vec![Some(7), None, Some(4)], vec![Some(4), Some(9)]]
    );
    assert!(m.sprite_textures([]).iter().flatten().all(Option::is_none));
}

/// A pack of the sample's kind: every stage reads `glass_sprites`.
fn pack(manifest: &str, files: &[(&str, &str)]) -> Pack {
    let mut all: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|(n, t)| ((*n).to_owned(), t.as_bytes().to_vec()))
        .collect();
    all.insert(MANIFEST.into(), format!("{HEAD}{manifest}").into_bytes());
    Pack::from_files(all).unwrap()
}

#[test]
fn a_sprite_texture_is_a_2d_array_every_stage_reads() {
    let sprite = "textureSampleLevel(glass_sprites, glass_sprites_sampler, uv, 2, 1.0)";
    let load = "textureLoad(glass_sprites, vec2<i32>(1, 1), 0, 2)";
    let stage = |header: &str, body: &str| format!("{header} {{\n    {body}\n}}\n");
    let manifest = format!(
        "{SKY}[material]\nfile = \"material.wgsl\"\n[entity]\nfile = \"entity.wgsl\"\n\
         [weather]\nfile = \"weather.wgsl\"\n[tonemap]\nfile = \"tonemap.wgsl\"\n\
         [[post]]\nfile = \"compute.wgsl\"\ncompute = true\ndispatch = [4, 4, 1]\n\
         workgroup = [4, 4, 1]\nwrites = [\"out\"]\n\
         [[post]]\nfile = \"post.wgsl\"\nreads = [\"out\"]\n\
         [[resource]]\nname = \"out\"\nformat = \"rgba16float\"\nsize = [4, 4]\nkeep = \"view\"\n\
         [[before_world]]\nfile = \"before.wgsl\"\ndispatch = [4, 4, 1]\nworkgroup = [4, 4, 1]\n\
         writes = [\"out\"]\n{GLASS}"
    );
    let uv = "let uv = vec2<f32>(0.5);";
    let files = [
        (
            "sky.wgsl",
            stage(
                "fn sky(input: SkyInput) -> vec4<f32>",
                &format!("{uv} return {sprite};"),
            ),
        ),
        (
            "material.wgsl",
            stage(
                "fn material(input: MaterialInput) -> Surface",
                &format!("{uv} return Surface({sprite});"),
            ),
        ),
        (
            "entity.wgsl",
            stage(
                "fn entity(input: EntityInput) -> Surface",
                &format!("{uv} return Surface({sprite});"),
            ),
        ),
        (
            "weather.wgsl",
            stage(
                "fn weather(input: WeatherInput) -> vec4<f32>",
                &format!("{uv} return {sprite};"),
            ),
        ),
        (
            "tonemap.wgsl",
            stage(
                "fn tonemap(input: TonemapInput) -> vec3<f32>",
                &format!("{uv} return input.color + {sprite}.rgb;"),
            ),
        ),
        (
            "post.wgsl",
            stage(
                "fn post(input: PostInput) -> vec4<f32>",
                &format!("{uv} return input.color + {sprite};"),
            ),
        ),
        (
            "compute.wgsl",
            stage(
                "fn compute(input: ComputeInput)",
                &format!("textureStore(out, input.cell.xy, {load});"),
            ),
        ),
        (
            "before.wgsl",
            stage(
                "fn compute(input: ComputeInput)",
                &format!("textureStore(out, input.cell.xy, {load});"),
            ),
        ),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let p = pack(&manifest, &files);
    let report = check(&p).unwrap_or_else(|e| panic!("{e:#?}"));
    // The entry has no PNG; its texels come from the game.
    assert!(report.textures[0].1.is_none());
    // The one declaration, in every stage's prelude, after the same bindings as a PNG's.
    let declared = "@group(3) @binding(16) var glass_sprites: texture_2d_array<f32>;\n\
                    @group(3) @binding(24) var glass_sprites_sampler: sampler;\n";
    for (kind, file) in [
        (StageKind::Sky, "sky.wgsl"),
        (StageKind::Material, "material.wgsl"),
        (StageKind::Entity, "entity.wgsl"),
        (StageKind::Weather, "weather.wgsl"),
        (StageKind::Tonemap, "tonemap.wgsl"),
        (StageKind::Post, "post.wgsl"),
        (StageKind::Compute, "compute.wgsl"),
        (StageKind::BeforeWorld, "before.wgsl"),
    ] {
        let c = compose(&p, kind, file);
        assert!(
            c.text.contains(declared),
            "{kind:?}: {}",
            &c.text[c.parts[0].1.clone()]
        );
    }
}
