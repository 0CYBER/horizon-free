#[test]
fn metadata_free_mod_and_jar_layers_keep_pack_order() {
    use std::io::Write;
    let base = std::env::temp_dir().join(format!("horizon-mod-layers-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let vanilla = base.join("vanilla");
    let path = "assets/shared/textures/block/test.png";
    fs::create_dir_all(vanilla.join(path).parent().unwrap()).unwrap();
    fs::write(vanilla.join(path), b"vanilla").unwrap();
    let jar = |name: &str, content: &[u8]| {
        let path = base.join(name);
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (entry, bytes) in [
            ("assets/shared/textures/block/test.png", content),
            ("data/shared/recipe/test.json", b"{}".as_slice()),
            ("Example.class", b"dummy".as_slice()),
        ] {
            zip.start_file(entry, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    };
    let jar_a = jar("a.jar", b"jar-a");
    let jar_b = jar("b.jar", b"jar-b");
    let mod_a = base.join("mod-a");
    let mod_b = base.join("mod-b");
    for (root, bytes) in [(&mod_a, b"mod-a".as_slice()), (&mod_b, b"mod-b".as_slice())] {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), bytes).unwrap();
    }
    let layers = [
        Pack::mod_layer("jar-a".into(), Source::Zip(jar_a)),
        Pack::mod_layer("mod-a".into(), Source::Dir(mod_a)),
        Pack::mod_layer("jar-b".into(), Source::Zip(jar_b)),
        Pack::mod_layer("mod-b".into(), Source::Dir(mod_b)),
    ];
    let out = base.join("overlay");
    build_overlay(&vanilla, &layers[..3], &out).unwrap();
    assert_eq!(fs::read(out.join(path)).unwrap(), b"jar-b");
    build_overlay(&vanilla, &layers, &out).unwrap();
    assert_eq!(fs::read(out.join(path)).unwrap(), b"mod-b");
    assert!(!out.join("data/shared/recipe/test.json").exists());
    assert!(!out.join("Example.class").exists());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn companion_maps_follow_the_winning_colour_or_a_higher_map_only_pack() {
    let root = std::env::temp_dir().join(format!("horizon-material-owner-{}", std::process::id()));
    let vanilla = root.join("vanilla");
    let relative = "assets/minecraft/textures/block";
    fs::create_dir_all(vanilla.join(relative)).unwrap();
    let names = ["stone.png", "stone_n.png", "stone_s.png"];
    for name in names {
        fs::write(vanilla.join(relative).join(name), b"base").unwrap();
    }
    for (pack, files) in [
        ("low", vec!["stone_n.png", "stone_s.png"]),
        ("colour", vec!["stone.png"]),
        ("maps", vec!["stone_n.png"]),
    ] {
        let dir = root.join("packs").join(pack);
        fs::create_dir_all(dir.join(relative)).unwrap();
        fs::write(
            dir.join("pack.mcmeta"),
            br#"{"pack":{"description":"fixture","pack_format":104}}"#,
        )
        .unwrap();
        for name in files {
            fs::write(dir.join(relative).join(name), pack.as_bytes()).unwrap();
        }
    }
    let all = discover(&vanilla, &root.join("packs"));
    let order = |names: &[&str]| {
        names
            .iter()
            .map(|name| {
                all.iter()
                    .find(|p| p.id == format!("file/{name}"))
                    .unwrap()
                    .clone()
            })
            .collect::<Vec<_>>()
    };
    let out = root.join("out");
    build_overlay(&vanilla, &order(&["low", "colour"]), &out).unwrap();
    assert_eq!(
        fs::read(out.join(relative).join("stone.png")).unwrap(),
        b"colour"
    );
    assert!(!out.join(relative).join("stone_n.png").exists());
    assert!(!out.join(relative).join("stone_s.png").exists());
    build_overlay(&vanilla, &order(&["low", "colour", "maps"]), &out).unwrap();
    assert_eq!(
        fs::read(out.join(relative).join("stone_n.png")).unwrap(),
        b"maps"
    );
    assert!(!out.join(relative).join("stone_s.png").exists());
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn overlay_layers_packs_over_vanilla() {
    // `&` would split an unquoted `cmd /C mklink` line.
    let base = std::env::temp_dir().join(format!("horizon-packs-&{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let vanilla = base.join("vanilla");
    fs::create_dir_all(vanilla.join("assets/minecraft/textures/block")).unwrap();
    fs::create_dir_all(vanilla.join("assets/minecraft/lang")).unwrap();
    fs::write(
        vanilla.join("assets/minecraft/textures/block/stone.png"),
        b"vanilla",
    )
    .unwrap();
    fs::write(
        vanilla.join("assets/minecraft/textures/block/dirt.png"),
        b"vanilla dirt",
    )
    .unwrap();
    fs::write(
        vanilla.join("assets/minecraft/lang/en_us.json"),
        br#"{"a":"vanilla","b":"vanilla"}"#,
    )
    .unwrap();
    fs::write(vanilla.join("facts.json"), b"[]").unwrap();
    // A directory no pack touches (#1688: a font json names sheets in it).
    fs::create_dir_all(vanilla.join("assets/minecraft/textures/font")).unwrap();
    fs::write(
        vanilla.join("assets/minecraft/textures/font/ascii.png"),
        b"font",
    )
    .unwrap();
    let pack_dir = base.join("packs/Mine");
    fs::create_dir_all(pack_dir.join("assets/minecraft/textures/block")).unwrap();
    fs::write(
        pack_dir.join("pack.mcmeta"),
        br#"{"pack":{"description":"mine","pack_format":104}}"#,
    )
    .unwrap();
    fs::write(
        pack_dir.join("assets/minecraft/textures/block/stone.png"),
        b"pack",
    )
    .unwrap();
    fs::create_dir_all(pack_dir.join("assets/minecraft/lang")).unwrap();
    fs::write(
        pack_dir.join("assets/minecraft/lang/en_us.json"),
        br#"{"b":"pack"}"#,
    )
    .unwrap();
    let packs = discover(&vanilla, &base.join("packs"));
    assert_eq!(packs.len(), 1);
    assert_eq!(packs[0].id, "file/Mine");
    let out = base.join("overlay");
    build_overlay(&vanilla, &packs, &out).unwrap();
    assert_eq!(
        fs::read(out.join("assets/minecraft/textures/block/stone.png")).unwrap(),
        b"pack"
    );
    assert_eq!(
        fs::read(out.join("assets/minecraft/textures/block/dirt.png")).unwrap(),
        b"vanilla dirt"
    );
    // A pack's language file adds to vanilla's instead of replacing it.
    assert_eq!(
        fs::read(out.join("assets/minecraft/lang/en_us.json")).unwrap(),
        br#"{"a":"vanilla","b":"pack"}"#
    );
    assert_eq!(fs::read(out.join("facts.json")).unwrap(), b"[]");
    assert_eq!(
        fs::read(out.join("assets/minecraft/textures/font/ascii.png")).unwrap(),
        b"font"
    );
    // Linked, not mirrored: a junction on Windows, a symlink on unix.
    assert!(
        fs::symlink_metadata(out.join("assets/minecraft/textures/font"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let _ = fs::remove_dir_all(base);
}
#[test]
fn a_renamed_atlas_sprite_reads_its_resource() {
    let base = std::env::temp_dir().join(format!("horizon-sprite-rename-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let write = |path: PathBuf, bytes: &[u8]| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    };
    let vanilla = base.join("vanilla");
    let textures = vanilla.join("assets/minecraft/textures");
    let animation = b"{\"animation\":{}}";
    write(textures.join("block/sea_lantern.png"), b"lantern");
    write(textures.join("block/sea_lantern.png.mcmeta"), animation);
    write(textures.join("item/stick.png"), b"vanilla stick");
    write(textures.join("item/stick.png.mcmeta"), animation);
    let meta = br#"{"pack":{"description":"d","pack_format":104}}"#;
    let pack = base.join("packs/IA");
    write(pack.join("pack.mcmeta"), meta);
    write(pack.join("assets/iageneric/textures/item/box.png"), b"box");
    // An ItemsAdder pack's items atlas: its models name only the `ia:` sprites.
    write(
        pack.join("assets/minecraft/atlases/items.json"),
        br#"{"sources":[
                {"type":"single","resource":"iageneric:item/box","sprite":"ia:0"},
                {"type":"single","resource":"minecraft:block/sea_lantern","sprite":"ia:1199"},
                {"type":"single","resource":"iageneric:item/box","sprite":"minecraft:item/stick"},
                {"type":"single","resource":"minecraft:item/stick","sprite":"ia:3"},
                {"type":"single","resource":"iageneric:item/gone","sprite":"ia:2"},
                {"type":"single","resource":"iageneric:item/box","sprite":"ia:../../../escape"},
                {"type":"single","resource":"iageneric:item/box","sprite":"ia:7"},
                {"type":"single","resource":"iageneric:item/box","sprite":"ia:8"},
                {"type":"single","resource":"iageneric:item/box","sprite":"ia:9"}
            ]}"#,
    );
    // A pack above it: later sources of three of those sprites, a blocks atlas that
    // disagrees about another, and a filter hiding vanilla's animation of the stick.
    let higher = base.join("packs/Top");
    write(
        higher.join("pack.mcmeta"),
        br#"{"pack":{"description":"d","pack_format":104},
                "filter":{"block":[{"path":"textures/item/stick\\.png\\.mcmeta"}]}}"#,
    );
    write(
        higher.join("assets/minecraft/atlases/items.json"),
        br#"{"sources":[
                {"type":"single","resource":"minecraft:block/sea_lantern","sprite":"ia:8"},
                {"type":"filter","pattern":{"namespace":"ia","path":"7"}}
            ]}"#,
    );
    write(
        higher.join("assets/minecraft/atlases/blocks.json"),
        br#"{"sources":[
                {"type":"single","resource":"minecraft:block/sea_lantern","sprite":"ia:9"}
            ]}"#,
    );
    let packs = discover(&vanilla, &base.join("packs"));
    let out = base.join("overlay");
    build_overlay(&vanilla, &packs, &out).unwrap();
    let read = |rel: &str| fs::read(out.join(rel)).ok();
    let texture = |id: &str| read(&format!("assets/ia/textures/{id}.png"));
    assert_eq!(texture("0").as_deref(), Some(&b"box"[..]));
    assert_eq!(read("assets/ia/textures/0.png.mcmeta"), None);
    // A vanilla resource comes with its animation.
    assert_eq!(texture("1199").as_deref(), Some(&b"lantern"[..]));
    assert_eq!(
        read("assets/ia/textures/1199.png.mcmeta").as_deref(),
        Some(&animation[..])
    );
    // A texture that is there stays itself: other sources may read it (here as `ia:3`'s
    // resource; an unstitched or paletted sprite's input alike).
    assert_eq!(
        read("assets/minecraft/textures/item/stick.png").as_deref(),
        Some(&b"vanilla stick"[..])
    );
    // ...with its `.mcmeta` only where no filter hides it.
    assert_eq!(texture("3").as_deref(), Some(&b"vanilla stick"[..]));
    assert_eq!(read("assets/ia/textures/3.png.mcmeta"), None);
    // A missing resource adds nothing, and no rename leaves the overlay.
    assert_eq!(texture("2"), None);
    assert!(!out.join("escape.png").exists());
    // The last source of a sprite wins: a filter drops it, a later rename replaces it.
    assert_eq!(texture("7"), None);
    assert_eq!(texture("8").as_deref(), Some(&b"lantern"[..]));
    // The two atlases read one file, and disagree about `ia:9`: it gets neither.
    assert_eq!(texture("9"), None);
    let _ = fs::remove_dir_all(base);
}
/// #29896: a model names a sprite only an `unstitch` source makes.
#[test]
fn an_unstitched_atlas_sprite_reads_its_region() {
    let base = std::env::temp_dir().join(format!("horizon-unstitch-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let write = |path: PathBuf, bytes: &[u8]| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    };
    let vanilla = base.join("vanilla");
    write(
        vanilla.join("assets/minecraft/textures/item/stick.png"),
        b"stick",
    );
    let pack = base.join("packs/P");
    write(
        pack.join("pack.mcmeta"),
        br#"{"pack":{"description":"d","pack_format":104}}"#,
    );
    // A 1x2 sheet: red above blue.
    let sheet = encode_png(&(1, 2, vec![255, 0, 0, 255, 0, 0, 255, 255])).unwrap();
    write(pack.join("assets/m/textures/s/0.png"), &sheet);
    write(pack.join("assets/m/textures/item/own.png"), &sheet);
    // The same file as `item/upper` where case doesn't matter.
    let upper = pack.join("assets/m/textures/item/UPPER.png");
    write(upper.clone(), b"the pack's own");
    write(
        pack.join("assets/m/textures/item/a.png.mcmeta"),
        b"{\"animation\":{}}",
    );
    write(
            pack.join("assets/minecraft/atlases/items.json"),
            br#"{"sources":[
                {"type":"unstitch","resource":"m:s/0","divisor_x":16,"divisor_y":32,"regions":[
                    {"sprite":"m:item/a","x":0,"y":0,"width":16,"height":16},
                    {"sprite":"m:new/b","x":0,"y":16,"width":16,"height":16},
                    {"sprite":"m:item/dropped","x":0,"y":0,"width":16,"height":16},
                    {"sprite":"m:item/own_n","x":0,"y":0,"width":16,"height":16},
                    {"sprite":"m:item/own_s","x":0,"y":16,"width":16,"height":16},
                    {"sprite":"m:item/huge","x":0,"y":0,"width":524288,"height":1048576},
                    {"sprite":"m:item/upper","x":0,"y":0,"width":16,"height":16},
                    {"sprite":"m:../../../escape","x":0,"y":0,"width":16,"height":16},
                    {"sprite":"minecraft:item/stick","x":0,"y":0,"width":16,"height":16}]},
                {"type":"unstitch","resource":"minecraft:item/new_sheet","divisor_x":16,"divisor_y":32,"regions":[
                    {"sprite":"m:item/late","x":0,"y":16,"width":16,"height":16}]},
                {"type":"unstitch","resource":"m:gone","regions":[
                    {"sprite":"m:item/none","x":0,"y":0,"width":1,"height":1}]},
                {"type":"filter","pattern":{"namespace":"m","path":"item/dropped"}}
            ]}"#,
        );
    let packs = discover(&vanilla, &base.join("packs"));
    let out = base.join("overlay");
    build_overlay(&vanilla, &packs, &out).unwrap();
    let mirrored = crate::resource_source::ResourceSource::directory(out.clone());
    let layered = resolved_source(
        crate::resource_source::ResourceSource::directory(vanilla.clone()),
        &packs,
        resolve(&packs).unwrap(),
    );
    for source in [mirrored, layered] {
        let pixels = |id: &str| {
            let bytes = source.read(&format!("assets/m/textures/{id}.png")).ok()?;
            crate::hud::decode_bytes(&bytes).ok()
        };
        assert_eq!(pixels("item/a"), Some((1, 1, vec![255, 0, 0, 255])));
        assert_eq!(pixels("new/b"), Some((1, 1, vec![0, 0, 255, 255])));
        // A region has no metadata, whatever file lies beside its name.
        assert!(!source.contains("assets/m/textures/item/a.png.mcmeta"));
        assert_eq!(pixels("item/dropped"), None);
        assert_eq!(pixels("item/none"), None);
        // Not taken for the maps `item/own.png` came without.
        assert_eq!(pixels("item/own_n"), Some((1, 1, vec![255, 0, 0, 255])));
        assert_eq!(pixels("item/own_s"), Some((1, 1, vec![0, 0, 255, 255])));
        // 32768x32768: 4 GiB of pixels, over what all regions may take.
        assert_eq!(pixels("item/huge"), None);
        assert_eq!(pixels("item/upper"), Some((1, 1, vec![255, 0, 0, 255])));
        // A texture that is there stays itself, as with renames.
        assert_eq!(
            source
                .read("assets/minecraft/textures/item/stick.png")
                .unwrap(),
            b"stick"
        );
    }
    assert!(!out.join("escape.png").exists());
    assert_eq!(fs::read(&upper).unwrap(), b"the pack's own");
    // A sheet edited in place is cut again, though its overlay file is a link to it.
    let sheet = encode_png(&(1, 2, vec![0, 255, 0, 255, 0, 0, 255, 255])).unwrap();
    fs::write(pack.join("assets/m/textures/s/0.png"), sheet).unwrap();
    build_overlay(&vanilla, &packs, &out).unwrap();
    let cut = fs::read(out.join("assets/m/textures/item/a.png")).unwrap();
    assert_eq!(
        crate::hud::decode_bytes(&cut).ok(),
        Some((1, 1, vec![0, 255, 0, 255]))
    );
    // So is one that appears in a vanilla folder the overlay only links.
    let late = out.join("assets/m/textures/item/late.png");
    assert!(!late.exists());
    let source = vanilla.join("assets/minecraft/textures/item/new_sheet.png");
    // On the second build the same vanilla sheet supplies different pixels.
    for bottom in [[0, 0, 255, 255], [255, 0, 0, 255]] {
        let rgba = [[0, 255, 0, 255], bottom].concat();
        write(source.clone(), &encode_png(&(1, 2, rgba)).unwrap());
        build_overlay(&vanilla, &packs, &out).unwrap();
        assert_eq!(
            crate::hud::decode_bytes(&fs::read(&late).unwrap()).ok(),
            Some((1, 1, bottom.to_vec()))
        );
    }
    let _ = fs::remove_dir_all(base);
}
/// #32185: a block model names a sprite a `blocks.json` `paletted_permutations` source makes.
#[test]
fn a_paletted_block_atlas_sprite_generates_its_pixels() {
    let base = std::env::temp_dir().join(format!("horizon-paletted-block-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let write = |path: PathBuf, bytes: &[u8]| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    };
    let vanilla = base.join("vanilla");
    let base_png = encode_png(&(2, 1, vec![10, 10, 10, 128, 200, 0, 0, 255])).unwrap();
    write(
        vanilla.join("assets/minecraft/textures/block/base.png"),
        &base_png,
    );
    let pack = base.join("packs/P");
    write(
        pack.join("pack.mcmeta"),
        br#"{"pack":{"description":"d","pack_format":104}}"#,
    );
    let from = encode_png(&(1, 1, vec![10, 10, 10, 255])).unwrap();
    let blue = encode_png(&(1, 1, vec![0, 0, 255, 255])).unwrap();
    let green = encode_png(&(1, 1, vec![0, 255, 0, 255])).unwrap();
    let yellow = encode_png(&(1, 1, vec![255, 255, 0, 255])).unwrap();
    write(pack.join("assets/m/textures/palettes/p/from.png"), &from);
    write(pack.join("assets/m/textures/palettes/p/blue.png"), &blue);
    write(pack.join("assets/m/textures/palettes/p/green.png"), &green);
    write(
        pack.join("assets/minecraft/textures/block/base_blue.png.mcmeta"),
        b"{\"animation\":{}}",
    );
    write(
        pack.join("assets/minecraft/textures/block/base_own.png"),
        b"own",
    );
    write(
        pack.join("assets/minecraft/atlases/blocks.json"),
        br#"{"sources":[
            {"type":"minecraft:paletted_permutations","textures":["minecraft:block/base"],"palette_key":"m:p/from","permutations":{"blue":"m:p/blue","late":"m:p/late","own":"m:p/blue","conflict":"m:p/blue","filtered":"m:p/blue"}},
            {"type":"minecraft:paletted_permutations","textures":["minecraft:block/base"],"separator":"-","palette_key":"m:p/from","permutations":{"shared":"m:p/blue"}},
            {"type":"filter","pattern":{"namespace":"minecraft","path":"block/base_filtered"}}
        ]}"#,
    );
    write(
        pack.join("assets/minecraft/atlases/items.json"),
        br#"{"sources":[
            {"type":"minecraft:paletted_permutations","textures":["minecraft:block/base"],"separator":"-","palette_key":"m:p/from","permutations":{"shared":"m:p/blue","item_only":"m:p/blue"}},
            {"type":"minecraft:paletted_permutations","textures":["minecraft:block/base"],"palette_key":"m:p/from","permutations":{"conflict":"m:p/green"}}
        ]}"#,
    );
    let packs = discover(&vanilla, &base.join("packs"));
    let out = base.join("overlay");
    build_overlay(&vanilla, &packs, &out).unwrap();
    let mirrored = crate::resource_source::ResourceSource::directory(out.clone());
    let layered = resolved_source(
        crate::resource_source::ResourceSource::directory(vanilla.clone()),
        &packs,
        resolve(&packs).unwrap(),
    );
    let expected_blue = Some((2, 1, vec![0, 0, 255, 128, 200, 0, 0, 255]));
    for source in [mirrored, layered] {
        let pixels = |id: &str| {
            let bytes = source
                .read(&format!("assets/minecraft/textures/block/{id}.png"))
                .ok()?;
            crate::hud::decode_bytes(&bytes).ok()
        };
        assert_eq!(pixels("base_blue"), expected_blue);
        assert!(!source.contains("assets/minecraft/textures/block/base_blue.png.mcmeta"));
        assert_eq!(pixels("base-shared"), expected_blue);
        assert_eq!(pixels("base-item_only"), None);
        assert_eq!(pixels("base_conflict"), None);
        assert_eq!(pixels("base_filtered"), None);
        assert_eq!(pixels("base_late"), None);
        assert_eq!(
            source
                .read("assets/minecraft/textures/block/base_own.png")
                .unwrap(),
            b"own"
        );
    }
    // Editing a palette in place invalidates the overlay on its own rebuild.
    write(pack.join("assets/m/textures/palettes/p/blue.png"), &yellow);
    build_overlay(&vanilla, &packs, &out).unwrap();
    assert_eq!(
        crate::hud::decode_bytes(
            &fs::read(out.join("assets/minecraft/textures/block/base_blue.png")).unwrap()
        )
        .ok(),
        Some((2, 1, vec![255, 255, 0, 128, 200, 0, 0, 255]))
    );
    // Adding a previously missing vanilla palette invalidates the overlay in a separate rebuild.
    write(
        vanilla.join("assets/m/textures/palettes/p/late.png"),
        &green,
    );
    build_overlay(&vanilla, &packs, &out).unwrap();
    assert_eq!(
        crate::hud::decode_bytes(
            &fs::read(out.join("assets/minecraft/textures/block/base_late.png")).unwrap()
        )
        .ok(),
        Some((2, 1, vec![0, 255, 0, 128, 200, 0, 0, 255]))
    );
    // Respects the byte limit before allocating output buffers.
    let origin = crate::atlas_sources::SpriteOrigin::Paletted {
        texture: "t".into(),
        palette_key: "k".into(),
        palette: "p".into(),
    };
    let load = |_: &str, _: &str| Some(std::sync::Arc::new((1u32, 1u32, vec![10, 10, 10, 255])));
    assert_eq!(
        crate::atlas_sources::generate_within(&origin, &load, 3),
        None
    );
    let _ = fs::remove_dir_all(base);
}
#[test]
fn every_file_of_a_big_stack_comes_from_its_top_pack() {
    use std::io::Write as _;
    let base = std::env::temp_dir().join(format!("horizon-pack-stack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let vanilla = base.join("vanilla");
    // Folders whose names start alike (`item`, `item_extra`, `item2`) and files beside
    // folders of almost their name: what a prefix lookup could mix up.
    let names: Vec<String> = (0..400)
        .map(|i| {
            let folder = ["item", "item_extra", "item2", "item/sub", "block"][i % 5];
            format!("assets/ns{}/textures/{folder}/f{i}.png", i % 3)
        })
        .chain(["assets/ns0/textures/item.png".to_owned()])
        .collect();
    let mut expected: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for name in names.iter().step_by(4) {
        let path = vanilla.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("vanilla {name}")).unwrap();
        expected.insert(name.clone(), format!("vanilla {name}").into_bytes());
    }
    let meta = br#"{"pack":{"description":"d","pack_format":104}}"#;
    // Packs a and b are zips, c a folder; each provides a different part of the names.
    fs::create_dir_all(base.join("packs/c")).unwrap();
    fs::write(base.join("packs/c/pack.mcmeta"), meta).unwrap();
    for (pack, every) in [("a", 2), ("b", 3)] {
        let file = fs::File::create(base.join(format!("packs/{pack}.zip"))).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(meta).unwrap();
        for name in names.iter().step_by(every) {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(format!("{pack} {name}").as_bytes()).unwrap();
            expected.insert(name.clone(), format!("{pack} {name}").into_bytes());
        }
        zip.finish().unwrap();
    }
    for name in names.iter().skip(1).step_by(5) {
        let path = base.join("packs/c").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("c {name}")).unwrap();
        expected.insert(name.clone(), format!("c {name}").into_bytes());
    }
    let all = folder(&base.join("packs"), RESOURCE_FORMAT);
    let ids = ["file/a.zip", "file/b.zip", "file/c"].map(String::from);
    let out = base.join("overlay");
    build_overlay(&vanilla, &enabled(&all, &ids), &out).unwrap();
    fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                out.insert(name.replace('\\', "/"), fs::read(&path).unwrap());
            }
        }
    }
    let mut built = BTreeMap::new();
    walk(&out.join("assets"), &out, &mut built);
    assert_eq!(built, expected);
    let _ = fs::remove_dir_all(base);
}
#[test]
#[ignore = "daily"]
fn a_pack_that_unpacks_past_its_budget_fails_and_leaves_nothing() {
    use std::io::Write as _;
    let base = std::env::temp_dir().join(format!("horizon-pack-bomb-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let vanilla = base.join("vanilla");
    fs::create_dir_all(vanilla.join("assets/minecraft/textures/block")).unwrap();
    fs::write(
        vanilla.join("assets/minecraft/textures/block/stone.png"),
        b"vanilla",
    )
    .unwrap();
    fs::create_dir_all(base.join("packs")).unwrap();
    let pack = |name: &str, files: &[(&str, usize)]| {
        let path = base.join("packs").join(name);
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        let deflated = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("pack.mcmeta", deflated).unwrap();
        zip.write_all(br#"{"pack":{"description":"d","pack_format":104}}"#)
            .unwrap();
        let zeros = vec![0u8; 1 << 20];
        for (file, mib) in files {
            zip.start_file(*file, deflated).unwrap();
            for _ in 0..*mib {
                zip.write_all(&zeros).unwrap();
            }
        }
        zip.finish().unwrap();
        fs::metadata(&path).unwrap().len()
    };
    // Three 22 MiB files of zeros: well under the per-file limit, 66 MiB in all from a zip of
    // a few hundred KiB, past the 64 MiB a small pack may unpack to.
    let size = pack(
        "bomb.zip",
        &[
            ("assets/minecraft/textures/block/a.png", 22),
            ("assets/minecraft/textures/block/b.png", 22),
            ("assets/minecraft/textures/block/c.png", 22),
        ],
    );
    assert!(size < 1 << 20, "the bomb is small: {size} bytes");
    let packs = discover(&vanilla, &base.join("packs"));
    assert_eq!(packs.len(), 1);
    let out = base.join("overlay");
    let error = build_overlay(&vanilla, &packs, &out).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge, "{error}");
    assert!(
        !out.exists(),
        "what was unpacked before the budget ran out stays"
    );
    // A file within the budget unpacks whole.
    fs::remove_file(base.join("packs/bomb.zip")).unwrap();
    pack("fine.zip", &[("assets/minecraft/textures/block/a.png", 8)]);
    let packs = discover(&vanilla, &base.join("packs"));
    build_overlay(&vanilla, &packs, &out).unwrap();
    assert_eq!(
        fs::metadata(out.join("assets/minecraft/textures/block/a.png"))
            .unwrap()
            .len(),
        8 << 20
    );
    let _ = fs::remove_dir_all(&base);
}
#[test]
fn zip_entries_never_leave_the_overlay() {
    use std::io::Write as _;
    let base = std::env::temp_dir().join(format!("horizon-pack-escape-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let vanilla = base.join("vanilla");
    fs::create_dir_all(vanilla.join("assets/minecraft/textures/block")).unwrap();
    fs::write(
        vanilla.join("assets/minecraft/textures/block/stone.png"),
        b"vanilla",
    )
    .unwrap();
    fs::create_dir_all(base.join("packs")).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(base.join("packs/evil.zip")).unwrap());
    for (name, data) in [
        (
            "pack.mcmeta",
            &br#"{"pack":{"description":"d","pack_format":104}}"#[..],
        ),
        ("assets/minecraft/textures/block/stone.png", b"pack"),
        ("assets/../../escaped.txt", b"out"),
        ("assets/minecraft/../../../escaped_lang.json", b"{}"),
        ("assets\\..\\..\\escaped_backslash.txt", b"out"),
        ("assets/./minecraft/dot.txt", b"in"),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    let packs = discover(&vanilla, &base.join("packs"));
    assert_eq!(packs.len(), 1);
    let out = base.join("work/overlay");
    build_overlay(&vanilla, &packs, &out).unwrap();
    assert_eq!(
        fs::read(out.join("assets/minecraft/textures/block/stone.png")).unwrap(),
        b"pack"
    );
    for escaped in [
        "escaped.txt",
        "escaped_lang.json",
        "escaped_backslash.txt",
        "work/escaped.txt",
        "work/escaped_lang.json",
        "work/escaped_backslash.txt",
    ] {
        assert!(!base.join(escaped).exists(), "{escaped} was written");
    }
    let _ = fs::remove_dir_all(base);
}
#[test]
fn built_in_and_folder_packs_give_their_pack_png() {
    use std::io::Write as _;
    let base = std::env::temp_dir().join(format!("horizon-pack-icons-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let meta = br#"{"pack":{"description":"d","pack_format":104}}"#;
    let built_in = base.join("vanilla/assets/minecraft/resourcepacks");
    fs::create_dir_all(&built_in).unwrap();
    let mut zip =
        zip::ZipWriter::new(fs::File::create(built_in.join("programmer_art.zip")).unwrap());
    for (name, data) in [("pack.mcmeta", &meta[..]), ("pack.png", b"dirt")] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    for (name, icon) in [("Iconless", None), ("Mine", Some(&b"mine"[..]))] {
        let dir = base.join("packs").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("pack.mcmeta"), meta).unwrap();
        if let Some(icon) = icon {
            fs::write(dir.join("pack.png"), icon).unwrap();
        }
    }
    let packs = discover(&base.join("vanilla"), &base.join("packs"));
    let icons: Vec<_> = packs
        .iter()
        .map(|p| (p.id.as_str(), p.icon_png()))
        .collect();
    assert_eq!(
        icons,
        [
            ("programmer_art", Some(b"dirt".to_vec())),
            ("file/Iconless", None),
            ("file/Mine", Some(b"mine".to_vec())),
        ]
    );
    let _ = fs::remove_dir_all(base);
}
#[test]
fn polytone_conditions_turn_overlays_on_from_the_packs_configs() {
    let dir = std::env::temp_dir().join(format!("horizon-packs-polytone-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let configs = dir.join("assets/mypack/polytone/config_entries");
    fs::create_dir_all(&configs).unwrap();
    fs::write(configs.join("fog.json"), r#"{"default_value": "ON"}"#).unwrap();
    fs::write(
        configs.join("birds.json"),
        r#"{"default_value": 0, "max": 300}"#,
    )
    .unwrap();
    fs::write(
            dir.join("pack.mcmeta"),
            r#"{"pack":{"description":"p","pack_format":104},"overlays":{"entries":[
                {"directory":"opt_fog","formats":[0,0],"polytone_condition":"config('mypack:fog') == 'ON'"},
                {"directory":"opt_birds","formats":[0,0],"polytone_condition":"config('mypack:birds') > 0"},
                {"directory":"opt_plain","formats":[0,0]}]}}"#,
        )
        .unwrap();
    let pack = pack(
        "file/p".into(),
        Text::literal("p"),
        Source::Dir(dir.clone()),
    )
    .unwrap();
    assert_eq!(pack.overlays, ["opt_fog"]);
    let _ = fs::remove_dir_all(dir);
}
#[test]
fn opened_resources_supply_base_polytone_configs() {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    let source = Source::Opened(ResourceSource::indexed(BTreeMap::from([
        (
            "assets/example/polytone/config_entries/fog.json".into(),
            Resource::bytes(br#"{"default_value":"ON"}"#.to_vec()),
        ),
        (
            "overlay/assets/example/polytone/config_entries/fog.json".into(),
            Resource::bytes(br#"{"default_value":"OFF"}"#.to_vec()),
        ),
    ])));
    let layer = Pack::mod_layer("example".into(), source);
    let meta = serde_json::json!({"overlays":{"entries":[{
        "directory":"fog", "formats":[0,0],
        "polytone_condition":"config('example:fog') == 'ON'"
    }]}});
    assert_eq!(overlays_of(&meta, &layer.polytone_configs), ["fog"]);
}

#[test]
fn a_pack_without_shaders_lists_and_reads_everything_else() {
    let dir = tempfile::tempdir().unwrap();
    let kept = [
        "pack.mcmeta",
        "assets/demo/textures/item/a.png",
        "assets/demo/shaders.txt",
        "later/assets/demo/lang/en_us.json",
        // A texture of the namespace `assets`, not a shader of an overlay named `assets`.
        "assets/assets/textures/shaders/a.png",
    ];
    let dropped = [
        "assets/minecraft/shaders/core/entity.fsh",
        "assets/demo/post_effect/blur.json",
        "later/assets/minecraft/shaders/core/entity.vsh",
    ];
    for name in kept.into_iter().chain(dropped) {
        let file = dir.path().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, name).unwrap();
    }
    let mut pack = Pack::mod_layer("server".into(), Source::Dir(dir.path().to_path_buf()));
    pack.overlays.push("later".into());
    let source = without_shaders(pack.clone())
        .unwrap()
        .source
        .open()
        .unwrap();
    for name in kept {
        assert_eq!(source.read(name).unwrap(), name.as_bytes(), "{name}");
    }
    for name in dropped {
        assert!(source.read(name).is_err(), "{name}");
    }
    // An overlay folder named `assets`.
    let name = "assets/assets/minecraft/shaders/core/entity.fsh";
    let file = dir.path().join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, name).unwrap();
    pack.overlays.push("assets".into());
    let source = without_shaders(pack).unwrap().source.open().unwrap();
    assert!(source.read(name).is_err(), "{name}");
}

#[test]
fn overlays_and_filters() {
    let v = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
    let meta = v(r#"{"overlays":{"entries":[
            {"formats":[90,103],"directory":"old"},
            {"formats":{"min_inclusive":104,"max_inclusive":104},"directory":"new"},
            {"min_format":104,"max_format":[104,5],"directory":"also"},
            {"formats":50,"directory":"no"}]}}"#);
    assert_eq!(overlays_of(&meta, &Default::default()), ["new", "also"]);
    // Only one plain folder of the pack, as vanilla's DIR_VALIDATOR has it.
    let meta = v(r#"{"overlays":{"entries":[
            {"formats":104,"directory":".."},
            {"formats":104,"directory":"../outside"},
            {"formats":104,"directory":"/etc"},
            {"formats":104,"directory":"a/b"},
            {"formats":104,"directory":"C:"},
            {"formats":104,"directory":"ok_1.21-x"}]}}"#);
    assert_eq!(overlays_of(&meta, &Default::default()), ["ok_1.21-x"]);
    let base = std::env::temp_dir().join(format!("horizon-packs-ov-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let vanilla = base.join("vanilla");
    fs::create_dir_all(vanilla.join("assets/minecraft/textures/block")).unwrap();
    fs::write(
        vanilla.join("assets/minecraft/textures/block/stone.png"),
        b"v",
    )
    .unwrap();
    fs::write(
        vanilla.join("assets/minecraft/textures/block/dirt.png"),
        b"v",
    )
    .unwrap();
    let dir = base.join("packs/P");
    fs::create_dir_all(dir.join("new/assets/minecraft/textures/block")).unwrap();
    fs::create_dir_all(dir.join("old/assets/minecraft/textures/block")).unwrap();
    fs::write(
            dir.join("pack.mcmeta"),
            br#"{"pack":{"description":"p","pack_format":104},
            "overlays":{"entries":[{"formats":104,"directory":"new"},{"formats":1,"directory":"old"}]},
            "filter":{"block":[{"path":"textures/block/dirt\\.png"}]}}"#,
        )
        .unwrap();
    fs::write(
        dir.join("new/assets/minecraft/textures/block/stone.png"),
        b"overlay",
    )
    .unwrap();
    fs::write(
        dir.join("old/assets/minecraft/textures/block/stone.png"),
        b"old",
    )
    .unwrap();
    let packs = discover(&vanilla, &base.join("packs"));
    let out = base.join("overlay");
    build_overlay(&vanilla, &packs, &out).unwrap();
    assert_eq!(
        fs::read(out.join("assets/minecraft/textures/block/stone.png")).unwrap(),
        b"overlay"
    );
    assert!(
        !out.join("assets/minecraft/textures/block/dirt.png")
            .exists()
    );
    let _ = fs::remove_dir_all(base);
}
