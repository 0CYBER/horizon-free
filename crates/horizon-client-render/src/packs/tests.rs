use super::*;

#[test]
fn indexed_layers_keep_priority_filters_metadata_and_reload_without_unpacking() {
    use crate::resource_source::ResourceSource;
    use std::io::Write;
    let root = std::env::temp_dir().join(format!("horizon-indexed-packs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let vanilla = root.join("vanilla");
    let low = root.join("low");
    let maps = root.join("maps");
    let write = |base: &Path, name: &str, bytes: &[u8]| {
        let path = base.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    };
    for (name, bytes) in [
        ("assets/demo/common.txt", b"vanilla".as_slice()),
        ("assets/demo/hidden.txt", b"vanilla"),
        ("assets/demo/only_base.txt", b"base-only"),
        ("assets/demo/textures/stone.png", b"base-colour"),
        ("assets/demo/textures/stone_n.png", b"base-normal"),
        ("assets/demo/textures/stone_s.png", b"base-specular"),
        ("assets/demo/textures/stone.png.mcmeta", b"old-metadata"),
        (
            "assets/demo/lang/en_us.json",
            br#"{"vanilla":"v","key":"v"}"#,
        ),
        ("tables.json", b"tables"),
    ] {
        write(&vanilla, name, bytes);
    }
    write(&low, "assets/demo/common.txt", b"folder");
    write(&low, "assets/demo/hidden.txt", b"folder");
    write(&low, "assets/demo/lang/en_us.json", br#"{"key":"folder"}"#);
    write(&maps, "assets/demo/textures/stone_n.png", b"new-normal");
    let archive_path = root.join("passive.jar");
    let archive = |path: &Path, replacement: &[u8]| {
        let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, bytes) in [
            ("assets/demo/common.txt", b"jar".as_slice()),
            ("new/assets/demo/common.txt", replacement),
            ("assets/demo/hidden.txt", b"own-filtered-name"),
            ("assets/demo/textures/stone.png", b"jar-colour"),
            ("assets/demo/lang/en_us.json", br#"{"jar":"j"}"#),
            ("assets/../../escape.txt", b"unsafe"),
            ("Ignored.class", b"passive bytes"),
        ] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    };
    archive(&archive_path, b"overlay");
    let low = Pack::mod_layer("folder".into(), Source::Dir(low));
    let mut jar = Pack::mod_layer("jar".into(), Source::Zip(archive_path.clone()));
    jar.overlays = vec!["new".into()];
    jar.filter = filter_of(
        &serde_json::json!({"filter":{"block":[{"namespace":"demo","path":"hidden\\.txt"}]}}),
    );
    let base = ResourceSource::directory(vanilla);
    let before = ResourceSource::directory(root.clone()).list("");
    let loaded = resources(base.clone(), &[low.clone(), jar.clone()]).unwrap();
    assert_eq!(loaded.read("assets/demo/common.txt").unwrap(), b"overlay");
    // A pack's own files survive its filter; only lower copies are hidden.
    assert_eq!(
        loaded.read("assets/demo/hidden.txt").unwrap(),
        b"own-filtered-name"
    );
    assert_eq!(
        loaded.read("assets/demo/only_base.txt").unwrap(),
        b"base-only"
    );
    assert_eq!(loaded.read("tables.json").unwrap(), b"tables");
    let lang: serde_json::Value =
        serde_json::from_slice(&loaded.read("assets/demo/lang/en_us.json").unwrap()).unwrap();
    assert_eq!(
        lang,
        serde_json::json!({"vanilla":"v","key":"folder","jar":"j"})
    );
    for hidden in [
        "assets/demo/textures/stone_n.png",
        "assets/demo/textures/stone_s.png",
        "assets/demo/textures/stone.png.mcmeta",
        "Ignored.class",
    ] {
        assert_eq!(
            loaded.read(hidden).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(!loaded.list("").iter().any(|name| name == hidden));
    }
    assert_eq!(ResourceSource::directory(root.clone()).list(""), before);
    assert!(!root.join("assets").exists());
    assert!(!root.join("escape.txt").exists());
    let maps = Pack::mod_layer("maps".into(), Source::Dir(maps));
    let with_maps = resources(base.clone(), &[low.clone(), jar.clone(), maps]).unwrap();
    assert_eq!(
        with_maps.read("assets/demo/textures/stone_n.png").unwrap(),
        b"new-normal"
    );
    let mut filter_only = jar.clone();
    filter_only.source = Source::Dir(root.join("empty"));
    filter_only.overlays.clear();
    let filtered = resources(base.clone(), &[low.clone(), filter_only]).unwrap();
    assert_eq!(
        filtered.read("assets/demo/hidden.txt").unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(
        !filtered
            .list("assets/demo/")
            .iter()
            .any(|name| name.ends_with("hidden.txt"))
    );
    let replacement = root.join("replacement.jar");
    archive(&replacement, b"reloaded");
    fs::rename(&archive_path, root.join("old.jar")).unwrap();
    fs::rename(replacement, &archive_path).unwrap();
    let reloaded = resources(base, &[low, jar]).unwrap();
    assert_eq!(
        reloaded.read("assets/demo/common.txt").unwrap(),
        b"reloaded"
    );
    assert_eq!(loaded.read("assets/demo/common.txt").unwrap(), b"overlay");
    let _ = fs::remove_dir_all(root);
}

/// The merged source's `pack.mcmeta` unions every pack's language
/// declarations (later packs win per code), so discovery offers pack-only
/// languages; the rest of the document is the topmost pack's.
#[test]
fn merged_pack_mcmeta_unions_the_packs_languages() {
    use crate::resource_source::ResourceSource;
    let root = std::env::temp_dir().join(format!("horizon-packs-languages-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let write = |base: &Path, name: &str, bytes: &[u8]| {
        let path = base.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    };
    let vanilla = root.join("vanilla");
    write(
        &vanilla,
        "pack.mcmeta",
        br#"{"pack":{"pack_format":15},"language":{"en_us":{"name":"English","region":"US"}}}"#,
    );
    write(&vanilla, "assets/minecraft/lang/en_us.json", b"{}");
    let low = root.join("low");
    write(
            &low,
            "pack.mcmeta",
            b"\xEF\xBB\xBF{\"pack\":{\"pack_format\":99},\"language\":{\"xx_yy\":{\"name\":\"Xh\",\"region\":\"Yland\"}}} // signed",
        );
    write(&low, "assets/minecraft/lang/xx_yy.json", b"{}");
    let high = root.join("high");
    write(
            &high,
            "pack.mcmeta",
            br#"{"pack":{"pack_format":100},"language":{"zz_zz":{"name":"Zed","region":"Zland"},"xx_yy":{"name":"Xh2","region":"Yland"}}}"#,
        );
    write(&high, "bad_overlay/pack.mcmeta", b"[]");
    write(&high, "assets/minecraft/lang/zz_zz.json", b"{}");
    write(&high, "assets/minecraft/lang/xx_yy.json", b"{}");
    let mut high_pack = Pack::mod_layer("high".into(), Source::Dir(high));
    high_pack.overlays.push("bad_overlay".into());
    let packs = [Pack::mod_layer("low".into(), Source::Dir(low)), high_pack];
    let loaded = resources(ResourceSource::directory(vanilla), &packs).unwrap();
    let meta: serde_json::Value =
        serde_json::from_slice(&loaded.read("pack.mcmeta").unwrap()).unwrap();
    assert_eq!(
        meta["pack"]["pack_format"], 100,
        "the topmost object pack document"
    );
    let languages = meta["language"].as_object().unwrap();
    assert_eq!(
        languages["xx_yy"]["name"], "Xh",
        "the first declaration wins per code (vanilla putIfAbsent)"
    );
    assert!(languages.contains_key("zz_zz") && languages.contains_key("en_us"));
    let codes: Vec<String> = crate::lang::available(&[&loaded])
        .into_iter()
        .map(|info| info.code)
        .collect();
    assert!(codes.iter().any(|c| c == "xx_yy"), "{codes:?}");
    assert!(codes.iter().any(|c| c == "zz_zz"), "{codes:?}");
    let _ = fs::remove_dir_all(root);
}

/// `FolderRepositorySource.discoverPacks` + `PackDetector.detectPackResources`:
/// an entry that is a link, or holds one, is not a pack the game lists.
#[cfg(unix)]
#[test]
fn pack_discovery_refuses_symlinks() {
    use std::os::unix::fs::symlink;
    let base = std::env::temp_dir().join(format!("horizon-pack-links-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let meta = br#"{"pack":{"description":"d","pack_format":104}}"#;
    let pack = |dir: &Path| {
        fs::create_dir_all(dir.join("assets/deep")).unwrap();
        fs::write(dir.join("pack.mcmeta"), meta).unwrap();
    };
    // A linked pack's target, a file a pack may hold a link to, and a link
    // whose own target is a link.
    pack(&base.join("outside/pack"));
    fs::create_dir_all(base.join("outside")).unwrap();
    fs::write(base.join("outside/file.txt"), "f").unwrap();
    symlink(base.join("outside/pack"), base.join("outside/alias")).unwrap();
    let packs = base.join("packs");
    for name in ["clean", "nested", "broken"] {
        pack(&packs.join(name));
    }
    symlink(
        base.join("outside/file.txt"),
        packs.join("nested/assets/deep/link"),
    )
    .unwrap();
    symlink(base.join("missing"), packs.join("broken/link")).unwrap();
    symlink(base.join("outside/pack"), packs.join("linked")).unwrap();
    symlink(base.join("outside/alias"), packs.join("chained")).unwrap();
    let ids = |validator: &DirectoryValidator| {
        let mut ids: Vec<String> = folder_with(&packs, RESOURCE_FORMAT, validator)
            .into_iter()
            .map(|p| p.id)
            .collect();
        ids.extend(
            crate::datapack::discover_folder_with(&packs, validator)
                .into_iter()
                .map(|p| p.id),
        );
        ids
    };
    // Vanilla's default validator, with no `allowed_symlinks.txt`: no link.
    assert_eq!(
        ids(&DirectoryValidator::default()),
        ["file/clean", "file/clean"]
    );
    // An entry naming the linked pack's target lets that link, and only it,
    // through: the pack holding a link to a file, the broken link and the
    // link to a link stay out. A `[glob]` entry Horizon cannot compile
    // allows nothing.
    let allow = base.join(ALLOWED_SYMLINKS_CONFIG_NAME);
    fs::write(
        &allow,
        format!(
            "# packs shared between game folders\n[glob]**/outside/**\n[prefix]{}\n[prefix]{}\n",
            base.join("outside/pack").display(),
            base.join("outside/alias").display()
        ),
    )
    .unwrap();
    assert_eq!(
        ids(&DirectoryValidator::parse(&allow)),
        ["file/clean", "file/linked", "file/clean", "file/linked"]
    );
    // An unsupported entry type throws in `ConfigEntry.parse`, so the whole
    // file allows no link.
    fs::write(
        &allow,
        format!(
            "[bogus]{}\n[prefix]{}\n",
            base.join("outside/pack").display(),
            base.join("outside/pack").display()
        ),
    )
    .unwrap();
    assert_eq!(
        ids(&DirectoryValidator::parse(&allow)),
        ["file/clean", "file/clean"]
    );
    let _ = fs::remove_dir_all(&base);
}

/// `DownloadedPackSource.DOWNLOADED_PACK_SELECTION`: the pack is selected,
/// fixed at the top, cannot be removed, and stays out of options.txt.
#[test]
fn a_downloaded_server_pack_is_fixed_selected_and_not_committed() {
    let server = "server/00000000000000000000000000000001/hash.zip";
    let available = vec![
        Selectable::optional("file/Mine", true),
        Selectable::downloaded(server, true),
        Selectable::vanilla(),
    ];
    let model = SelectionModel::new(available, &["file/Mine".into()]);
    assert_eq!(
        model
            .selected
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        [server, "file/Mine", "vanilla"]
    );
    assert!(!model.can_unselect(true, 0));
    // A neighbour cannot move up past the fixed server pack.
    assert!(!model.can_move_up(true, 1));
    assert_eq!(
        model.commit(),
        vec!["vanilla".to_owned(), "file/Mine".to_owned()]
    );
    assert!(is_downloaded_pack_id(server));
    assert!(!is_downloaded_pack_id("file/Mine"));
}

/// `updateResourcePacks`: an incompatible pack the player confirmed stays
/// in `resourcePacks` and is also listed in `incompatibleResourcePacks`;
/// a fixed downloaded one is in neither.
#[test]
fn an_incompatible_selection_is_committed_beside_the_compatible_ones() {
    let server = "server/00000000000000000000000000000001/hash.zip";
    let available = vec![
        Selectable::optional("file/Old", false),
        Selectable::optional("file/New", true),
        Selectable::downloaded(server, false),
        Selectable::vanilla(),
    ];
    let model = SelectionModel::new(available, &["file/Old".into(), "file/New".into()]);
    assert_eq!(
        model.commit(),
        vec![
            "vanilla".to_owned(),
            "file/Old".to_owned(),
            "file/New".to_owned()
        ]
    );
    assert_eq!(model.incompatible_committed(), ["file/Old"]);
    // The saved file carries the list (and keeps it across a round-trip).
    let mut s = crate::settings::Settings::default();
    s.file.set(
        "incompatibleResourcePacks",
        crate::options_file::V::List(model.incompatible_committed()),
    );
    let back = crate::settings::Settings::parse(&s.serialize());
    assert_eq!(back.file.list("incompatibleResourcePacks"), ["file/Old"]);
}

#[test]
fn a_comment_after_the_metadata_does_not_hide_a_pack() {
    let meta = br#"{"pack":{"description":"d","pack_format":104}}
// Signed by the pack's author"#;
    assert!(parse_meta(meta).is_some());
    assert!(parse_meta(b"not json").is_none());
}

#[test]
fn mcmeta_with_utf8_bom_is_read() {
    let dir = std::env::temp_dir().join(format!("horizon-bom-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut meta = b"\xEF\xBB\xBF".to_vec();
    meta.extend_from_slice(br#"{"pack":{"description":"d","pack_format":104}}"#);
    fs::write(dir.join("pack.mcmeta"), &meta).unwrap();
    assert!(read_meta(&Source::Dir(dir.clone())).is_some());
    // Without a BOM the same JSON still reads; other leading bytes still fail.
    fs::write(dir.join("pack.mcmeta"), &meta[3..]).unwrap();
    assert!(read_meta(&Source::Dir(dir.clone())).is_some());
    fs::write(
        dir.join("pack.mcmeta"),
        [b"\xEF\xBB".as_slice(), &meta[3..]].concat(),
    )
    .unwrap();
    assert!(read_meta(&Source::Dir(dir.clone())).is_none());
    fs::remove_dir_all(&dir).ok();
}
/// `PackFormat.IntermediaryFormat.validate` and its three helpers, with
/// the resource pack's last pre-minor version, 64.
#[test]
fn pack_format_validation() {
    let v = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
    let check = |s: &str| validate_pack_range(&v(s), 64);
    // validate: both min_format and max_format, or neither.
    assert!(
        check(r#"{"min_format":104}"#)
            .unwrap_err()
            .contains("both min_format and max_format")
    );
    assert!(check(r#"{"max_format":104}"#).is_err());
    assert!(check("{}").unwrap_err().contains("missing format version"));
    // A pack_format alone: fine up to 64, not above.
    assert_eq!(check(r#"{"pack_format":34}"#), Ok(((34, 0), (34, 0))));
    assert!(
        check(r#"{"pack_format":104}"#)
            .unwrap_err()
            .contains("newer than 64")
    );
    // validateNewFormat: min above max, the deprecated key above 64.
    assert!(
        check(r#"{"min_format":105,"max_format":104}"#)
            .unwrap_err()
            .contains("greater than max_format")
    );
    assert!(check(r#"{"min_format":[104,2],"max_format":[104,1]}"#).is_err());
    assert!(
        check(r#"{"min_format":104,"max_format":105,"supported_formats":[104,105]}"#)
            .unwrap_err()
            .contains("deprecated")
    );
    // A decimal reads as its whole part, in a list or alone: `[104.1]` is format 104 (a pack
    // that meant `[104, 1]` still loads and counts as compatible).
    assert_eq!(
        check(r#"{"min_format":[104.1],"max_format":[104.1]}"#),
        Ok(((104, 0), (104, i64::from(i32::MAX))))
    );
    assert_eq!(
        check(r#"{"min_format":104.9,"max_format":105.5}"#),
        Ok(((104, 0), (105, i64::from(i32::MAX))))
    );
    assert_eq!(
        check(r#"{"min_format":104,"max_format":105}"#),
        Ok(((104, 0), (105, i64::from(i32::MAX))))
    );
    assert_eq!(
        check(r#"{"min_format":[104,0],"max_format":[104,1]}"#),
        Ok(((104, 0), (104, 1)))
    );

    // The same decimal leniency for the main format and for `supported_formats` (#20494).
    assert_eq!(
        check(r#"{"min_format":[104.1],"max_format":[104.1],"pack_format":104.1}"#),
        Ok(((104, 0), (104, i64::from(i32::MAX))))
    );
    assert_eq!(
        check(r#"{"supported_formats":[34.9,60.9],"pack_format":40.9}"#),
        Ok(((34, 0), (60, 0)))
    );
    // validatePackFormatForRange: a pack_format outside the range.
    assert!(
        check(r#"{"min_format":104,"max_format":105,"pack_format":106}"#)
            .unwrap_err()
            .contains("declared main format is 106")
    );
    assert!(check(r#"{"min_format":104,"max_format":105,"pack_format":105}"#).is_ok());
    // Below 65 the old fields are required and must agree.
    assert!(
        check(r#"{"min_format":34,"max_format":70}"#)
            .unwrap_err()
            .contains("require a supported_formats")
    );
    assert!(
        check(r#"{"min_format":34,"max_format":70,"supported_formats":[35,64],"pack_format":35}"#)
            .unwrap_err()
            .contains("mismatch")
    );
    assert!(
        check(r#"{"min_format":34,"max_format":70,"supported_formats":[34,60],"pack_format":35}"#)
            .unwrap_err()
            .contains("mismatch")
    );
    assert!(
        check(r#"{"min_format":34,"max_format":70,"supported_formats":[34,64]}"#)
            .unwrap_err()
            .contains("require a pack_format")
    );
    assert!(
        check(r#"{"min_format":34,"max_format":70,"supported_formats":[34,64],"pack_format":33}"#)
            .is_err()
    );
    assert!(
        check(r#"{"min_format":34,"max_format":70,"supported_formats":[34,64],"pack_format":34}"#)
            .is_ok()
    );
    // Multi-version packs below 15 cannot work.
    assert!(
        check(r#"{"min_format":10,"max_format":70,"supported_formats":[10,64],"pack_format":10}"#)
            .unwrap_err()
            .contains("less than 15")
    );
    // validateOldFormat: a range above 64, or no pack_format.
    assert!(
        check(r#"{"supported_formats":[34,70],"pack_format":34}"#)
            .unwrap_err()
            .contains("newer than 64")
    );
    assert!(
        check(r#"{"supported_formats":[34,60]}"#)
            .unwrap_err()
            .contains("require a pack_format")
    );
    assert_eq!(
        check(r#"{"supported_formats":[34,60],"pack_format":40}"#),
        Ok(((34, 0), (60, 0)))
    );
    assert!(
        check(r#"{"supported_formats":{"min_inclusive":34,"max_inclusive":60},"pack_format":40}"#)
            .is_ok()
    );
    assert!(check(r#"{"supported_formats":[60,34],"pack_format":40}"#).is_err());
    // A refused pack is of unknown format.
    use crate::pack_screen::Compat;
    assert_eq!(
        compatibility(&v(r#"{"pack":{"pack_format":104}}"#)),
        Compat::Unknown
    );

    // The pack.mcmeta of #20494: a decimal in every format field is compatible with
    // 104.0, as it loads in the game, instead of parsing as an unknown format.
    assert_eq!(
        compatibility(&v(
            r#"{"pack":{"pack_format":104.1,"min_format":[104.1],"max_format":[104.1]}}"#
        )),
        Compat::Compatible
    );
    assert_eq!(
        compatibility(&v(
            r#"{"pack":{"min_format":104,"max_format":105,"pack_format":106}}"#
        )),
        Compat::Unknown
    );
}
#[test]
fn compatibility_ranges() {
    let v = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
    assert!(compatible(&v(
        r#"{"pack":{"min_format":104,"max_format":105}}"#
    )));
    assert!(compatible(&v(
        r#"{"pack":{"min_format":[104,0],"max_format":[104,1]}}"#
    )));
    assert!(!compatible(&v(
        r#"{"pack":{"min_format":[104,2],"max_format":106}}"#
    )));
    assert!(!compatible(&v(r#"{"pack":{"pack_format":34}}"#)));
    assert_eq!(
        component(&v(r#"["a",{"text":"b","color":"red"}]"#)).plain(),
        "ab"
    );
}
#[test]
fn a_sound_entry_whose_polytone_condition_fails_is_left_out() {
    let base =
        std::env::temp_dir().join(format!("horizon-packs-sound-cond-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (vanilla, dir, out) = (base.join("vanilla"), base.join("pack"), base.join("out"));
    fs::create_dir_all(vanilla.join("assets/minecraft")).unwrap();
    fs::write(
        vanilla.join("assets/minecraft/sounds.json"),
        r#"{"block.anvil.land":{"sounds":["vanilla"]}}"#,
    )
    .unwrap();
    let configs = dir.join("assets/mypack/polytone/config_entries");
    fs::create_dir_all(&configs).unwrap();
    fs::create_dir_all(dir.join("assets/minecraft")).unwrap();
    fs::write(configs.join("quiet.json"), r#"{"default_value": "OFF"}"#).unwrap();
    fs::write(
        dir.join("pack.mcmeta"),
        r#"{"pack":{"description":"p","pack_format":104}}"#,
    )
    .unwrap();
    fs::write(
            dir.join("assets/minecraft/sounds.json"),
            r#"{"block.anvil.land":{"replace":true,"polytone_condition":"config('mypack:quiet') == 'ON'","sounds":["soft"]},
                "block.anvil.use":{"sounds":["kept"]}}"#,
        )
        .unwrap();
    let pack = pack("file/p".into(), Text::literal("p"), Source::Dir(dir)).unwrap();
    build_overlay(&vanilla, &[pack], &out).unwrap();
    let merged: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("assets/minecraft/sounds.json")).unwrap())
            .unwrap();
    // The condition is false: the pack's entry doesn't replace vanilla's.
    assert_eq!(
        merged["block.anvil.land"]["sounds"],
        serde_json::json!(["vanilla"])
    );
    assert_eq!(
        merged["block.anvil.use"]["sounds"],
        serde_json::json!(["kept"])
    );
    let _ = fs::remove_dir_all(base);
}
/// An atlas no vanilla file defines (1.21's mob_effects) whose only pack
/// file has a source of an unknown type (a type only a mod's code registers)
/// is an empty list, as SpriteSourceList.load skips that file: not the
/// file as it was, which would lose the whole atlas.
#[test]
fn an_atlas_whose_every_file_is_refused_has_no_sources() {
    let atlas = merge(
        Merge::Atlas,
        &[
            br#"{"sources":[{"type":"directory","source":"mob_effect","prefix":""},
                {"type":"example:dynamic_effect"}]}"#
                .to_vec(),
        ],
    )
    .unwrap();
    let atlas = String::from_utf8(atlas).unwrap();
    assert_eq!(
        crate::atlas_sources::decode(&atlas).unwrap().len(),
        0,
        "{atlas}"
    );
}
/// A pack may bring every language: only the ones the game reads are merged, from every layer.
#[test]
fn pack_languages_are_merged_when_they_are_read() {
    use crate::resource_source::{ResourceSource, read_resource_stack};
    let root = std::env::temp_dir().join(format!("horizon-packs-lang-lazy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let write = |base: &str, name: &str, text: &str| {
        let path = root.join(base).join("assets/minecraft/lang").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        "vanilla",
        "en_us.json",
        r#"{"a":"vanilla a","b":"vanilla b"}"#,
    );
    write("vanilla", "fr_fr.json", r#"{"a":"vanilla fr"}"#);
    write("low", "en_us.json", r#"{"b":"low b","c":"low c"}"#);
    write("high", "en_us.json", "# comment\n{\"c\":\"high %d\"}");
    write("high", "xx_yy.json", r#"{"a":"only the pack"}"#);
    let packs = ["low", "high"].map(|id| Pack::mod_layer(id.into(), Source::Dir(root.join(id))));
    let loaded = resources(ResourceSource::directory(root.join("vanilla")), &packs).unwrap();
    // Written after the packs were resolved, so a merge made then would not have it.
    write("low", "en_us.json", r#"{"b":"later b","c":"low c"}"#);
    let read = |code: &str| -> serde_json::Value {
        let bytes = loaded.read(&format!("assets/minecraft/lang/{code}.json"));
        serde_json::from_slice(&bytes.unwrap()).unwrap()
    };
    assert_eq!(
        read("en_us"),
        serde_json::json!({"a":"vanilla a","b":"later b","c":"high %s"})
    );
    assert_eq!(read("fr_fr"), serde_json::json!({"a":"vanilla fr"}));
    assert_eq!(read("xx_yy"), serde_json::json!({"a":"only the pack"}));
    let stack = read_resource_stack(&[&loaded], "assets/minecraft/lang/en_us.json", 1024);
    assert_eq!(stack.len(), 3, "the raw layers stay readable");
    let _ = fs::remove_dir_all(&root);
}
#[test]
fn stacked_resources_merge_like_vanilla() {
    let json = |v: &str| v.as_bytes().to_vec();
    let parse = |b: Vec<u8>| serde_json::from_slice::<serde_json::Value>(&b).unwrap();
    // ClientLanguage: later packs override keys, the rest stays.
    let lang = merge(
        Merge::Lang,
        &[
            json(r#"{"a":"vanilla a","b":"vanilla b"}"#),
            json(r#"{"b":"pack b"}"#),
        ],
    );
    assert_eq!(
        parse(lang.unwrap()),
        serde_json::json!({"a":"vanilla a","b":"pack b"})
    );
    // A layer with `#` comments is read leniently, not dropped.
    let lenient = merge(
        Merge::Lang,
        &[
            json(r#"{"a":"vanilla a"}"#),
            json("# a pack comment\n{\"b\":\"pack b\", # trailing\n\"a\":\"pack a\"}"),
        ],
    );
    assert_eq!(
        parse(lenient.unwrap()),
        serde_json::json!({"a":"pack a","b":"pack b"})
    );
    // Pack over mod: lenient values and `%d` -> `%s` rewriting are preserved.
    let pack_over_mod = merge(
        Merge::Lang,
        &[
            json("// mod lang\n{\"item.mod.gem\": \"Mod %d\", \"item.mod.rank\": 5}"),
            json("# pack lang\n{\"item.mod.gem\": \"Pack %d\"}"),
        ],
    );
    assert_eq!(
        parse(pack_over_mod.unwrap()),
        serde_json::json!({"item.mod.gem":"Pack %s","item.mod.rank":"5"})
    );
    // SoundManager: sounds add up; `replace` starts the event over.
    let sounds = merge(
        Merge::Sounds,
        &[
            json(r#"{"x":{"subtitle":"s.x","sounds":["v1"]},"y":{"sounds":["v2"]}}"#),
            json(
                r#"{"x":{"sounds":["p1"]},"y":{"replace":true,"subtitle":"s.y","sounds":["p2"]}}"#,
            ),
            b"not json".to_vec(),
        ],
    );
    assert_eq!(
        parse(sounds.unwrap()),
        serde_json::json!({
            "x":{"subtitle":"s.x","sounds":["v1","p1"]},
            "y":{"subtitle":"s.y","sounds":["p2"]}
        })
    );
    // FontManager: the top pack's providers come first.
    let font = merge(
        Merge::Font,
        &[json(r#"{"providers":[1,2]}"#), json(r#"{"providers":[3]}"#)],
    );
    assert_eq!(
        parse(font.unwrap()),
        serde_json::json!({"providers":[3,1,2]})
    );
    // A pack's file with a provider vanilla refuses goes whole, its valid
    // `A` too: the lower pack's `A` is the one left.
    let bitmap = |file: &str, chars: &str| {
        format!(r#"{{"type":"bitmap","file":"{file}","ascent":7,"chars":{chars}}}"#)
    };
    let lower = format!(r#"{{"providers":[{}]}}"#, bitmap("low.png", r#"["A"]"#));
    let upper = format!(
        r#"{{"providers":[{},{}]}}"#,
        bitmap("bad.png", r#"["ab","c"]"#),
        bitmap("high.png", r#"["A"]"#)
    );
    let font = merge(Merge::Font, &[json(&lower), json(&upper)]);
    assert_eq!(parse(font.unwrap()), parse(json(&lower)));
    // SpriteSourceList: sources from the bottom pack up, and the bottom
    // file keeps the fields a merge must not drop.
    let atlas = merge(
        Merge::Atlas,
        &[
            json(r#"{"sources":[{"type":"single","resource":"a:x"}],"unseen":true}"#),
            json(r#"{"sources":[{"type":"single","resource":"b:y"}]}"#),
        ],
    );
    assert_eq!(
        parse(atlas.unwrap()),
        serde_json::json!({"sources":[
                {"type":"single","resource":"a:x"},
                {"type":"single","resource":"b:y"}
            ],"unseen":true})
    );
    // One pack's file with a source of an unknown type (a type only a
    // mod's code registers, in blocks.json) loses only that file, as
    // SpriteSourceList.load skips the file it can't parse.
    let atlas = merge(
        Merge::Atlas,
        &[
            json(r#"{"sources":[{"type":"directory","source":"block","prefix":"block/"}]}"#),
            json(
                r#"{"sources":[{"type":"single","resource":"m:a"},{"type":"example:unknown_source"}]}"#,
            ),
            json(r#"{"sources":[{"type":"single","resource":"n:b"}]}"#),
        ],
    );
    let atlas = String::from_utf8(atlas.unwrap()).unwrap();
    let sources = crate::atlas_sources::decode(&atlas).unwrap();
    assert_eq!(sources.len(), 2, "{atlas}");
    assert!(!atlas.contains("m:a") && atlas.contains("n:b"), "{atlas}");
    // BlockStateModelLoader: every definition kept, bottom first, for the
    // catalog to bind one by one; one that does not parse is skipped.
    let gate = merge(
        Merge::BlockStates,
        &[
            json(r#"{"variants":{"":{"model":"v"}}}"#),
            b"not json".to_vec(),
            json(r#"{"variants":{"powered=true":{"model":"p"}}}"#),
        ],
    );
    assert_eq!(
        parse(gate.unwrap()),
        serde_json::json!({BLOCKSTATE_LAYERS:[
            {"variants":{"":{"model":"v"}}},
            {"variants":{"powered=true":{"model":"p"}}}
        ]})
    );
    // A single definition stays the file as it is.
    let alone = merge(
        Merge::BlockStates,
        &[json(r#"{"variants":{"":{"model":"p"}}}"#)],
    );
    assert_eq!(
        parse(alone.unwrap()),
        serde_json::json!({"variants":{"":{"model":"p"}}})
    );
    let metadata = json(r#"{"removed":["old"],"renamed":{"before":"after"}}"#);
    let kind = merge_kind("assets/minecraft/lang/deprecated.json").unwrap();
    assert_eq!(
        parse(merge(kind, &[metadata, json("{}")]).unwrap()),
        serde_json::json!({"removed":["old"],"renamed":{"before":"after"}})
    );
    assert_eq!(
        merge_kind("assets/minecraft/blockstates/oak_fence_gate.json"),
        Some(Merge::BlockStates)
    );
    assert_eq!(
        merge_kind("assets/minecraft/lang/en_us.json"),
        Some(Merge::Lang)
    );
    assert_eq!(
        merge_kind("assets/minecraft/sounds.json"),
        Some(Merge::Sounds)
    );
    assert_eq!(
        merge_kind("assets/minecraft/font/default.json"),
        Some(Merge::Font)
    );
    assert_eq!(merge_kind("assets/minecraft/font/unifont.zip"), None);
    assert_eq!(
        merge_kind("assets/minecraft/atlases/blocks.json"),
        Some(Merge::Atlas)
    );
    assert_eq!(merge_kind("assets/minecraft/models/block/stone.json"), None);
}

include!("tests_selection.rs");
