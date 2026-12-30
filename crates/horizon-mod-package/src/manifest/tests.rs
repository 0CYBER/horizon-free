use super::*;

#[test]
fn a_declared_inject_is_refused_as_removed() {
    for inject in [
        "[[inject]]\nid='listen'\nat='game::tick'\nkind='head'\nwith='listen'\n",
        "inject=[]\n",
    ] {
        let error = Manifest::parse(&format!("{EXAMPLE}{inject}")).unwrap_err();
        assert_eq!(error, format!("{MANIFEST}: {INJECT_REMOVED}"));
    }
}

#[test]
fn declared_wasm_memory_is_one_mib_to_wasm32s_four_gib() {
    let declare = |value: &str| {
        Manifest::parse(&EXAMPLE.replace(
            "capabilities = [\"registries\"]\n",
            &format!("capabilities = [\"registries\"]\nwasm_memory_mib = {value}\n"),
        ))
    };
    assert_eq!(Manifest::parse(EXAMPLE).unwrap().wasm_memory_mib, None);
    assert_eq!(declare("1").unwrap().wasm_memory_mib, Some(1));
    assert_eq!(declare("4096").unwrap().wasm_memory_mib, Some(4096));
    for value in ["0", "4097"] {
        assert!(
            declare(value)
                .unwrap_err()
                .contains(&format!("wasm_memory_mib {value} is not 1 to 4096")),
            "{value}"
        );
    }
}

#[test]
fn windows_device_mod_ids_are_refused() {
    for id in ["con", "prn", "aux", "nul", "com1", "com9", "lpt1", "lpt9"] {
        assert!(
            Manifest::parse(&EXAMPLE.replace("ruby", id))
                .unwrap_err()
                .contains("reserved Windows device name"),
            "{id}"
        );
    }
    for id in ["console", "com0", "com10", "lpt0", "con_tool"] {
        assert!(
            Manifest::parse(&EXAMPLE.replace("ruby", id)).is_ok(),
            "{id}"
        );
    }
}

const EXAMPLE: &str = r#"
id = "ruby"
name = "Ruby"
version = "0.1.0"
api = "0.2"
capabilities = ["registries"]
"#;

#[test]
fn validates_version_as_semver_when_read() {
    for valid in ["0.1.0", "1", "1.0", "1.2-beta.1", "1.2.3+build.42"] {
        let text = EXAMPLE.replace("version = \"0.1.0\"", &format!("version = \"{valid}\""));
        let manifest = Manifest::parse(&text).unwrap_or_else(|e| panic!("{valid}: {e}"));
        assert_eq!(manifest.version, valid);
    }
    for invalid in ["", "not-a-version", "-beta", "1.2.3.4", "v1.0.0"] {
        let text = EXAMPLE.replace("version = \"0.1.0\"", &format!("version = \"{invalid}\""));
        let error = Manifest::parse(&text).unwrap_err();
        assert!(
            error.contains("ruby") && error.contains("invalid version"),
            "expected error for {invalid:?} to name the mod and version fault, got: {error}"
        );
    }
}

#[test]
fn refuses_bad_ids_and_retired_manifests() {
    let bad_id = EXAMPLE.replace("ruby", "Ruby!");
    assert!(Manifest::parse(&bad_id).unwrap_err().contains("is not"));
    for api in ["0.1", "0.3", "0.4"] {
        let text = EXAMPLE.replace("api = \"0.2\"", &format!("api = \"{api}\""));
        assert!(
            Manifest::parse(&text)
                .unwrap_err()
                .contains("unsupported content API")
        );
    }
    for caps in ["[]", "[\"hud\"]", "[\"registries\", \"registries\"]"] {
        let text = EXAMPLE.replace("[\"registries\"]", caps);
        assert!(Manifest::parse(&text).is_err());
    }
    for field in ["network = true", "experimental = []", "side = \"local\""] {
        assert!(Manifest::parse(&format!("{EXAMPLE}{field}\n")).is_err());
    }
    assert_eq!(Manifest::parse(EXAMPLE).unwrap().side, Side::Client);
    assert_eq!(
        Manifest::parse(&format!("{EXAMPLE}side = \"both\"\n"))
            .unwrap()
            .side,
        Side::Both
    );
    let server = Manifest::parse(&format!("{EXAMPLE}side = \"server\"\n")).unwrap();
    assert_eq!(server.side, Side::Server);
    let both_optional = Manifest::parse(&format!("{EXAMPLE}side = \"both_optional\"\n")).unwrap();
    assert_eq!(both_optional.side, Side::BothOptional);
    for (manifest, side) in [(&server, "server"), (&both_optional, "both_optional")] {
        let id = &manifest.id;
        assert_eq!(
            manifest.server_only_declaration(
                [
                    ("block", "minecraft:stone"),
                    ("item", &format!("{id}:marker")[..])
                ]
                .into_iter()
            ),
            Some(format!(
                "{id}: a side = \"{side}\" mod declares the item {id}:marker, which every client \
                 must have; declare side = \"both\""
            ))
        );
        assert_eq!(
            manifest.server_only_declaration([("block", "minecraft:stone")].into_iter()),
            None
        );
    }
}

#[test]
fn native_manifest_requires_exact_pins_and_known_fields() {
    let native = format!(
        "[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    Manifest::parse(&format!("{EXAMPLE}{native}")).unwrap();
    assert!(
        Manifest::parse(&format!(
            "{EXAMPLE}{}",
            native.replace(&"a".repeat(40), "main")
        ))
        .is_err()
    );
    for unsupported in ["unexpected = true", "[[native.post_build]]\nbin = 'bake'"] {
        assert!(Manifest::parse(&format!("{EXAMPLE}{native}{unsupported}\n")).is_err());
    }
}

#[test]
fn native_unknown_fields_are_refused_at_the_owning_boundary() {
    let pin = "a".repeat(40);
    let base = format!("{EXAMPLE}[native]\ngame='26.3'\nhorizon='{pin}'\nmixins='{pin}'\n");
    let mut accepted = Vec::new();
    for field in [
        "injection=[]",
        "[[native.injection]]\nid='tick'\ntarget='game::tick'\nkind='HEAD'\nraw='tick'",
        "internals=[]",
        "[[native.internals]]\npath='Game'\nhash='h'",
        "unexpected=true",
    ] {
        let text = format!("{base}{field}\n");
        match Manifest::parse(&text) {
            Ok(_) => accepted.push(field),
            Err(error) => assert!(error.contains("unknown field"), "{error}"),
        }
        // The same owning serde boundary applies outside Manifest::parse.
        if toml::from_str::<Native>(text.split("[native]\n").nth(1).unwrap()).is_ok() {
            accepted.push(field);
        }
    }
    assert!(
        accepted.is_empty(),
        "accepted unknown native fields: {accepted:?}"
    );
}

#[test]
fn internal_kinds_distinguish_members_and_round_trip() {
    let base = format!(
        "{EXAMPLE}[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    let declaration = "internals=[{path='Round::listening',kind='field',hash='1234'}, {path='Round::listening',kind='method',hash='5678'}]\n";
    let manifest =
        Manifest::parse(&base.replace("[native]", &format!("{declaration}[native]"))).unwrap();
    assert_eq!(manifest.internals[1].kind.as_deref(), Some("method"));
    let row = toml::to_string(&manifest.internals[1]).unwrap();
    assert_eq!(
        toml::from_str::<Internal>(&row).unwrap(),
        manifest.internals[1]
    );
    let native = manifest.native.unwrap();
    let text = toml::to_string(&native).unwrap();
    assert_eq!(toml::from_str::<Native>(&text).unwrap(), native);
    for kind in ["field", ""] {
        let invalid = declaration.replace("kind='method'", &format!("kind='{kind}'"));
        assert!(Manifest::parse(&base.replace("[native]", &format!("{invalid}[native]"))).is_err());
    }
    let untyped = Internal {
        path: "Game".into(),
        kind: None,
        hash: Some("1234".into()),
    };
    assert!(!toml::to_string(&untyped).unwrap().contains("kind"));
}

#[test]
fn native_modules_are_validated() {
    let native = format!(
        "[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    let module = "[[native.module]]\nid = 'runtime'\nfile = 'crates/horizon-client/src/game.rs'\nname = 'runtime'\nsource = 'src/runtime.rs'\n";
    let manifest = Manifest::parse(&format!("{EXAMPLE}{native}{module}")).unwrap();
    let module = &manifest.native.as_ref().unwrap().module[0];
    assert_eq!(module.name, "runtime");
    assert_eq!(module.visibility, None);
    // Support modules still forward whole to horizon-mixins.
    let forwarded = toml::to_string(manifest.native.as_ref().unwrap()).unwrap();
    assert!(forwarded.contains("[[module]]"));
    assert!(forwarded.contains("id = \"runtime\""));
    let valid = "[[native.module]]\nid = 'runtime'\nfile = 'crates/horizon-client/src/game.rs'\nname = 'runtime'\nsource = 'src/runtime.rs'\n";
    for bad in [
        // escapes the package's src/
        valid.replace("source = 'src/runtime.rs'", "source = '../escape.rs'"),
        // unknown field
        format!("{valid}order = 1\n"),
        // duplicate module id
        format!("{valid}{valid}"),
        format!(
            "{valid}[[native.module]]\nid='runtime'\nfile='game.rs'\nname='other'\nsource='src/other.rs'\n"
        ),
        // not an identifier
        valid.replace("name = 'runtime'", "name = 'run time'"),
        // file must stay a plain path
        valid.replace(
            "file = 'crates/horizon-client/src/game.rs'",
            "file = '/abs.rs'",
        ),
        // horizon-mixins accepts exactly pub and pub(crate)
        valid.to_owned() + "visibility = 'public'\n",
    ] {
        assert!(
            Manifest::parse(&format!("{EXAMPLE}{native}{bad}")).is_err(),
            "accepted: {bad}"
        );
    }
    let public = valid.to_owned() + "visibility = 'pub(crate)'\n";
    assert!(Manifest::parse(&format!("{EXAMPLE}{native}{public}")).is_ok());
}

#[test]
fn properties_are_typed_without_per_field_quotas() {
    let properties = |rows: &str| Manifest::parse(&format!("{EXAMPLE}[properties]\n{rows}"));
    let manifest = properties("tier = 3\nratio = 0.5\nlabel = 'x'\nfast = true\n").unwrap();
    assert_eq!(manifest.properties["tier"], Property::Integer(3));
    assert_eq!(manifest.properties["ratio"], Property::Float(0.5));
    assert_eq!(manifest.properties["label"], Property::String("x".into()));
    assert_eq!(manifest.properties["fast"], Property::Boolean(true));
    let many: String = (0..65).map(|i| format!("k{i} = {i}\n")).collect();
    assert_eq!(properties(&many).unwrap().properties.len(), 65);
    assert!(properties(&format!("text = '{}'\n", "a".repeat(8 << 10))).is_ok());
    assert!(properties("list = [1]\n").is_err());
    assert!(properties("nested = { a = 1 }\n").is_err());
}

#[test]
fn dependencies_and_pair_rules_refuse_positional_arrays() {
    for (table, positional) in [
        ("dependencies", "target = ['^1', true]"),
        ("incompatible", "target = ['<2', 'bad']"),
        ("discouraged", "target = ['*', 'slow']"),
    ] {
        let error = Manifest::parse(&format!("{EXAMPLE}[{table}]\n{positional}\n")).unwrap_err();
        assert!(
            error.contains("version requirement string or a table"),
            "{table}: {error}"
        );
    }
}

#[test]
fn directory_files_rechecks_the_manifest_size() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(MANIFEST);
    std::fs::write(&path, EXAMPLE).unwrap();
    let package = Package::read(dir.path()).unwrap();
    std::fs::File::create(path)
        .unwrap()
        .set_len(MAX_MANIFEST + 1)
        .unwrap();
    let Err(error) = package.directory_files(dir.path()) else {
        panic!("accepted an oversized manifest");
    };
    assert!(
        error.contains(MANIFEST) && error.contains("over"),
        "{error}"
    );
}

#[test]
fn manifest_read_file_checks_byte_size_before_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(MANIFEST);
    let mut oversized = vec![b'a'; MAX_MANIFEST as usize];
    oversized.push(0xFF);
    std::fs::write(&path, &oversized).unwrap();
    let error = Manifest::read_file(&path).unwrap_err();
    assert_eq!(
        error,
        format!("{MANIFEST}: over {} MiB", MAX_MANIFEST >> 20)
    );
}

#[test]
fn exact_build_reason_identifies_non_fingerprintable_native_tables() {
    let pin = "a".repeat(40);
    let base = format!("{EXAMPLE}[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n");
    assert_eq!(Manifest::parse(&base).unwrap().exact_build_reason(), None);
    let with_module = format!(
        "{base}[[native.module]]\nid = 'm'\nfile = 'crates/horizon-client/src/lib.rs'\nname = 'helper'\nsource = 'src/helper.rs'\n"
    );
    assert_eq!(
        Manifest::parse(&with_module)
            .unwrap()
            .exact_build_reason()
            .as_deref(),
        Some("it has a [native.module] table")
    );
}

#[test]
fn dependencies_are_typed_for_content_and_code_mods() {
    let deps = "[dependencies]\ncreate = '^6.0'\naddon = { version = '^1.2', optional = true }\n";
    let content = Manifest::parse(&format!("{EXAMPLE}{deps}")).unwrap();
    assert_eq!(content.dependencies.len(), 2);
    let native = format!(
        "[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    let text = format!("{EXAMPLE}{deps}{native}");
    let manifest = Manifest::parse(&text).unwrap();
    assert!(
        matches!(&manifest.dependencies["addon"], Dependency::Detailed(details) if details.optional)
    );
    assert!(matches!(
        &manifest.dependencies["create"],
        Dependency::Version(_)
    ));
    for bad in [
        text.replace("^6.0", "not semver"),
        text.replace("create =", "\"not-valid\" ="),
        text.replace("optional = true", "unexpected = true"),
    ] {
        assert!(Manifest::parse(&bad).is_err());
    }
}

#[test]
fn a_code_mod_carries_one_bounded_uses_table_and_a_content_mod_none() {
    let native = format!(
        "{EXAMPLE}[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    let cargo = b"[package]\nname = 'ruby'\n".as_slice();
    let lib = b"pub fn f() {}\n".as_slice();
    let table = br#"{"schema":1,"made_for":"x","entries":[]}"#.as_slice();
    let bytes = Package::write_files(
        &native,
        &[
            ("Cargo.toml", cargo),
            ("src/lib.rs", lib),
            (USES_FILE, table),
        ],
    )
    .unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    Package::read_zip(&mut zip).unwrap();
    let mut read = Vec::new();
    zip.by_name(USES_FILE)
        .unwrap()
        .read_to_end(&mut read)
        .unwrap();
    assert_eq!(read, table);
    let large = vec![b' '; MAX_USES as usize + 1];
    assert!(
        Package::write_files(
            &native,
            &[
                ("Cargo.toml", cargo),
                ("src/lib.rs", lib),
                (USES_FILE, &large)
            ],
        )
        .unwrap_err()
        .contains(USES_FILE)
    );
    // A content mod has no code to scan, so no table either, written or read.
    assert!(Package::write_files(EXAMPLE, &[(USES_FILE, table)]).is_err());
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in [(MANIFEST, EXAMPLE.as_bytes()), (USES_FILE, table)] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    let mut archive = zip::ZipArchive::new(zip.finish().unwrap()).unwrap();
    let error = Package::read_zip(&mut archive)
        .err()
        .expect("a content package's uses.json is refused");
    assert!(error.contains(USES_FILE), "{error}");
}

#[test]
fn layout_metadata_round_trips_and_malformed_archives_are_refused() {
    let layouts = br#"{"ruby":{"ruby::T":"0123456789abcdef"}}"#;
    let bytes = Package::write_files(EXAMPLE, &[("layouts.json", layouts)]).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let package = Package::read_zip(&mut zip).unwrap();
    let changed =
        crate::layouts::Layouts::read(br#"{"ruby":{"ruby::T":"1123456789abcdef"}}"#.as_slice())
            .unwrap();
    assert_eq!(
        package.layouts.first_difference("ruby", &changed),
        Some("ruby::T")
    );
    assert!(
        Package::write_files(EXAMPLE, &[("layouts.json", b"{")])
            .unwrap_err()
            .contains("layouts.json")
    );
}

#[test]
fn flat_native_archive_round_trips_through_shared_writer() {
    let manifest = format!(
        "{EXAMPLE}[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    let files: &[(&str, &[u8])] = &[
        (
            "Cargo.toml",
            b"[package]\nname = 'other'\nversion = '2.0.0'\n",
        ),
        ("src/lib.rs", b"pub fn hooks() {}"),
    ];
    let bytes = Package::write_files(&manifest, files).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let package = Package::read_zip(&mut zip).unwrap();
    assert_eq!(package.manifest.id, "ruby");
    assert_eq!(package.manifest.version, "0.1.0");
    assert_eq!(package.manifest.native.unwrap().game, "26.3");
    assert!(
        Package::write_files(&manifest, &[("Cargo.toml", b""), ("src/../bad.rs", b"")]).is_err()
    );
    // A source or documentation name says why it is refused.
    let error = Package::write_files(
        &manifest,
        &[("Cargo.toml", b""), ("README.fran\u{e7}ais.md", b"")],
    )
    .unwrap_err();
    assert!(
        error.contains("README.fran\u{e7}ais.md")
            && error.contains("must be ASCII")
            && error.contains("rename it"),
        "{error}"
    );
    assert!(
        Package::write_files(
            &manifest,
            &[
                ("Cargo.toml", b""),
                ("src/lib.rs", b""),
                ("src/lib.rs", b"")
            ]
        )
        .is_err()
    );
}

#[test]
fn flat_project_packs_only_selected_safe_files() {
    let root = std::env::temp_dir().join(format!("horizon-flat-pack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
    std::fs::create_dir_all(root.join("target/generated")).unwrap();
    let manifest = format!(
        "{EXAMPLE}[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    std::fs::write(root.join(MANIFEST), manifest).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'other'\nversion = '2.0.0'\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn hooks() {}\n").unwrap();
    let registry_lock = "version = 4\n[[package]]\nname = 'itoa'\nversion = '1.0.18'\n";
    std::fs::write(root.join("Cargo.lock"), registry_lock).unwrap();
    std::fs::write(root.join(".git/hooks/pre-commit"), "#!/bin/sh\n").unwrap();
    std::fs::write(root.join("target/generated/bad.rs"), "#!/bin/sh\n").unwrap();
    // The SDK the mod tool fetched: the API's own crate, which is never the mod's.
    let sdk = root.join(".horizon/sdk/api/crates/horizon-mod-api/src");
    std::fs::create_dir_all(&sdk).unwrap();
    std::fs::write(sdk.join("lib.rs"), "pub fn api() {}\n").unwrap();
    std::fs::write(root.join(".horizon/sdk/sdk.json"), "{}").unwrap();
    let bytes = Package::pack_directory(&root).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    assert_eq!(Package::read_zip(&mut zip).unwrap().manifest.id, "ruby");
    assert!(zip.by_name("Cargo.toml").is_ok());
    assert!(zip.by_name("src/lib.rs").is_ok());
    let mut packed_lock = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("Cargo.lock").unwrap(), &mut packed_lock)
        .unwrap();
    assert_eq!(packed_lock, registry_lock);
    assert!(zip.by_name(".git/hooks/pre-commit").is_err());
    assert!(zip.by_name("target/generated/bad.rs").is_err());
    assert!(
        zip.file_names_raw()
            .all(|name| !name.starts_with(b".horizon")),
        "{:?}",
        zip.file_names_raw()
            .map(String::from_utf8_lossy)
            .collect::<Vec<_>>()
    );
    assert!(!source_file(
        ".horizon/sdk/api/crates/horizon-mod-api/src/lib.rs"
    ));
    std::fs::write(root.join("src/lib.rs"), b"MZ executable").unwrap();
    assert!(
        Package::pack_directory(&root)
            .unwrap_err()
            .contains("unsupported executable")
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// A port written one file per class keeps more than 511 source files, far under the byte cap.
#[test]
fn a_native_project_of_many_source_files_packs_and_reads() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src/classes")).unwrap();
    let manifest = format!(
        "{EXAMPLE}[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    std::fs::write(root.join(MANIFEST), manifest).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = 'ruby'\n").unwrap();
    std::fs::write(root.join("src/lib.rs"), "mod classes;\n").unwrap();
    for i in 0..700 {
        std::fs::write(root.join(format!("src/classes/c{i}.rs")), "pub struct C;\n").unwrap();
    }
    let bytes = Package::pack_directory(root).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    assert_eq!(Package::read_zip(&mut zip).unwrap().manifest.id, "ruby");
    assert!(zip.by_name("src/classes/c699.rs").is_ok());
}

#[test]
fn package_kind_requires_matching_source_and_native_declaration() {
    let root = std::env::temp_dir().join(format!("horizon-package-kind-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(MANIFEST), EXAMPLE).unwrap();
    assert!(Package::read(&root).is_ok());
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'unrelated'\nversion = '7.0.0'\n",
    )
    .unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    assert!(Package::read(&root).is_err());
    let native = format!(
        "[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    std::fs::write(root.join(MANIFEST), format!("{EXAMPLE}{native}")).unwrap();
    assert_eq!(Package::read(&root).unwrap().manifest.id, "ruby");
    std::fs::create_dir(root.join("native")).unwrap();
    assert!(Package::read(&root).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn checks_extra_namespaces() {
    let with = |list: &str| Manifest::parse(&format!("{EXAMPLE}namespaces = [{list}]\n"));
    let m = with("\"kaisyn\", \"towns_and_towers\"").unwrap();
    let owned: Vec<&str> = m.owned_namespaces().collect();
    assert_eq!(owned, ["ruby", "kaisyn", "towns_and_towers"]);
    for reserved in ["minecraft", "c", "horizon"] {
        let e = with(&format!("\"{reserved}\"")).unwrap_err();
        assert!(e.contains("not a mod's to claim"), "{e}");
    }
    assert!(with("\"ruby\"").unwrap_err().contains("twice"));
    for reserved in ["minecraft", "c", "horizon"] {
        let e =
            Manifest::parse(&EXAMPLE.replacen("id = \"ruby\"", &format!("id = \"{reserved}\""), 1))
                .unwrap_err();
        assert!(e.contains("no mod may claim"), "{e}");
    }
    assert!(with("\"a\", \"a\"").unwrap_err().contains("twice"));
    assert!(with("\"Kaisyn\"").unwrap_err().contains("is not"));
    for dotted in ["horizon.", ".kaisyn"] {
        let e = with(&format!("\"{dotted}\"")).unwrap_err();
        assert!(e.contains("with a dot"), "{e}");
    }
    assert!(with("\"kai.syn\"").is_ok(), "a dot inside stays allowed");
    assert!(with("\"\"").unwrap_err().contains("is not"));
}

#[test]
fn the_mods_screen_fields_are_optional_and_links_must_be_http() {
    let m = Manifest::parse(EXAMPLE).unwrap();
    assert!(m.license.is_empty() && m.credits.is_empty());
    assert!(m.license_url.is_none() && m.homepage.is_none() && m.issues.is_none());
    let full = format!(
        "{EXAMPLE}license = \"MIT\"
credits = \"Alex\"
homepage = \"https://example.org\"
issues = \"http://example.org/issues\"
"
    );
    let m = Manifest::parse(&full).unwrap();
    assert_eq!((m.license.as_str(), m.credits.as_str()), ("MIT", "Alex"));
    assert_eq!(m.homepage.as_deref(), Some("https://example.org"));
    for field in ["license_url", "homepage", "issues"] {
        let e = Manifest::parse(&format!(
            "{EXAMPLE}{field} = \"file:///etc/passwd\"
"
        ))
        .unwrap_err();
        assert!(e.contains(field), "{e}");
    }
}

#[test]
fn a_port_records_the_mod_it_came_from() {
    assert_eq!(Manifest::parse(EXAMPLE).unwrap().ported_from, None);
    let port = |row: &str| Manifest::parse(&format!("{EXAMPLE}ported_from = {{ {row} }}\n"));
    let m = port(
        "id = \"totemcounter\", version = \"1.14.0+mc26.3-fabric\", license = \"MIT\", \
         url = \"https://modrinth.com/mod/totemcounter\"",
    )
    .unwrap();
    assert_eq!(
        m.ported_from,
        Some(PortedFrom {
            id: "totemcounter".into(),
            version: "1.14.0+mc26.3-fabric".into(),
            license: "MIT".into(),
            url: "https://modrinth.com/mod/totemcounter".into(),
        })
    );
    let e =
        port("id = \"a\", version = \"1\", license = \" \", url = \"https://a.b\"").unwrap_err();
    assert!(e.contains("ported_from needs"), "{e}");
    let e =
        port("id = \"a\", version = \"1\", license = \"MIT\", url = \"file:///x\"").unwrap_err();
    assert!(e.contains("ported_from url"), "{e}");
    assert!(port("id = \"a\", version = \"1\", license = \"MIT\"").is_err());
    assert!(
        port("id = \"a\", version = \"1\", license = \"MIT\", url = \"https://a.b\", x = 1")
            .is_err()
    );
}

#[test]
fn a_wasm_mod_carries_exactly_its_declared_module() {
    // A minimal valid shared member: a `dylink.0` section and the three guest exports.
    let module = wat::parse_str(
        r#"(module (@custom "dylink.0" "\01\04\00\00\00\00")
            (func (export "horizon_layout")) (func (export "horizon_in")) (func (export "horizon_hook")))"#,
    )
    .unwrap();
    let text = format!(
        "{}\n[wasm]\nsha512 = \"{}\"\ntoolchain = \"1.99.1\"\nbuilt_with = \"test\"\n",
        EXAMPLE.trim_end(),
        sha512_of(&module)
    );
    let bytes = Package::write_files(&text, &[(WASM, &module)]).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    assert!(Package::read_zip(&mut zip).unwrap().manifest.wasm.is_some());
    let error = Package::write_files(&text, &[(WASM, b"\0asm\x02\0\0\0")]).unwrap_err();
    assert_eq!(error, WasmError::Hash.to_string());
    assert_eq!(
        Package::write_files(&text, &[]).unwrap_err(),
        WasmError::Missing.to_string()
    );
    let both = format!(
        "{text}\n[native]\ngame = \"g\"\nhorizon = \"{0}\"\nmixins = \"{0}\"\n",
        "a".repeat(40)
    );
    assert!(
        Manifest::parse(&both)
            .unwrap_err()
            .contains("a mod is [native] or [wasm], not both; only [native] tables compile game code, so a wasm mod has no mixin, bridge, state or module")
    );
}

#[test]
fn wasm_packages_refuse_unknown_native_fields() {
    use sha2::{Digest, Sha512};
    use std::io::Write;
    let module = b"\0asm\x01\0\0\0";
    let base = format!(
        "{EXAMPLE}[wasm]\nsha512='{:x}'\ntoolchain='1.99.1'\n",
        Sha512::digest(module)
    );
    let foreign = "[native]\ngame='26.3'\nhorizon='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'\nmixins='bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'\n[[native.injection]]\nid='non_raw'\ntarget='game::tick'\nkind='HEAD'\nhelper='src/count.rs'\n";
    let missing_raw = foreign.replace("helper='src/count.rs'\n", "");
    assert!(
        Manifest::parse(&format!("{base}{missing_raw}"))
            .unwrap_err()
            .contains("a mod is [native] or [wasm], not both")
    );
    for unified in [""] {
        assert!(Manifest::parse(&format!("{base}{unified}")).is_ok());
        // Build an input archive directly: the public writer rightly refuses its manifest.
        let text = format!("{base}{foreign}{unified}");
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in [(MANIFEST, text.as_bytes()), (WASM, module.as_slice())] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        let mut archive = zip::ZipArchive::new(zip.finish().unwrap()).unwrap();
        let error = Package::read_zip(&mut archive)
            .err()
            .expect("unknown native field refused before package classification");
        assert!(
            error.contains("a mod is [native] or [wasm], not both"),
            "{error}"
        );
    }
}

#[test]
fn large_folder_checks_every_header_and_reports_the_first_refusal_in_walk_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("ok"), b"data").unwrap();
    std::fs::write(root.join("first"), b"MZ..").unwrap();
    std::fs::write(root.join("last"), b"\0asm").unwrap();
    // Supply the walk order directly: directory enumeration order varies by filesystem.
    let mut files = vec![("ok".to_owned(), 4); 512];
    files[511].0 = "last".into();
    files[510].0 = "first".into();
    let error = check_folder_parallel(root, &files, 4).unwrap_err();
    assert!(
        error.starts_with("first: unsupported executable"),
        "{error}"
    );
    std::fs::write(root.join("first"), b"data").unwrap();
    let error = check_folder_parallel(root, &files, 4).unwrap_err();
    assert!(error.starts_with("last: unsupported executable"), "{error}");
    // No spawned workers: the caller must still reach the last file.
    assert_eq!(check_folder_parallel(root, &files, 1).unwrap_err(), error);
    std::fs::write(root.join("last"), b"data").unwrap();
    check_folder_parallel(root, &files, 4).unwrap();
}

#[test]
fn content_round_trips_and_executable_files_are_refused() {
    use std::io::Write;
    let root = std::env::temp_dir().join(format!("horizon-mods-{}", std::process::id()));
    let dir = root.join("folder");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(MANIFEST), EXAMPLE).unwrap();
    let archive = root.join("ruby.hmod");
    std::fs::write(&archive, Package::write_files(EXAMPLE, &[]).unwrap()).unwrap();
    assert_eq!(Package::read(&archive).unwrap().manifest.id, "ruby");
    assert_eq!(Package::read(&dir).unwrap().manifest.id, "ruby");
    let cases: &[(&str, &[u8])] = &[
        ("mod.wasm", b""),
        ("./mod.wasm", b"\0asm"),
        ("MOD.WASM", b""),
        ("sub/mod.wasm", b""),
        ("assets/ruby/CODE.WaSm", b""),
        ("assets/ruby/model.bin", b"\0asm"),
        ("assets/ruby/native.bin", b"\x7fELF"),
        ("assets/ruby/windows.bin", b"MZ"),
        ("assets/ruby/mac.bin", b"\xcf\xfa\xed\xfe"),
        ("assets/ruby/script", b"#!/bin/sh"),
        ("assets/ruby/program.EXE", b""),
    ];
    for (name, bytes) in cases {
        let file = dir.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, bytes).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(MANIFEST, options).unwrap();
        zip.write_all(EXAMPLE.as_bytes()).unwrap();
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
        zip.finish().unwrap();
        let error = Package::read(&archive).err().unwrap();
        // The one place a module may sit is refused for want of `[wasm]`; a name that
        // isn't plain is refused before its bytes are looked at.
        let expected = if *name == WASM {
            WasmError::Undeclared.to_string()
        } else if name.starts_with("./") {
            "invalid package path".to_string()
        } else {
            "unsupported executable file".to_string()
        };
        assert!(error.contains(&expected), "{name}: {error}");
        if name.starts_with("assets/") {
            let error = Package::read(&dir).err().unwrap();
            assert!(
                error.contains("unsupported executable file"),
                "{name}: {error}"
            );
        } else if std::fs::symlink_metadata(dir.join(WASM)).is_ok() {
            // On disk `./mod.wasm` is the top-level module too, and so is `MOD.WASM` where the
            // filesystem ignores case (Windows, macOS).
            let undeclared = WasmError::Undeclared.to_string();
            assert_eq!(
                Package::read(&dir).err(),
                Some(undeclared),
                "unpackaged {name}"
            );
        } else {
            assert!(Package::read(&dir).is_ok(), "unpackaged {name}");
        }
        std::fs::remove_file(file).unwrap();
    }
    assert!(Package::write_files(EXAMPLE, &[("assets/ruby/model.bin", b"\0asm")]).is_err());
    // Native bundle sources can start with Rust inner attributes, not a script shebang.
    assert!(
        Package::write_files(
            EXAMPLE,
            &[("assets/ruby/source.txt", b"#![allow(dead_code)]")]
        )
        .is_ok()
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// Entry names a platform writes as another file, or as none: native staging puts them on
/// disk, and one would overwrite another or go to a device.
#[test]
fn platform_special_entry_names_are_refused() {
    use std::io::Write;
    let read = |names: &[&str]| {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(MANIFEST, options).unwrap();
        zip.write_all(EXAMPLE.as_bytes()).unwrap();
        for name in names {
            if name.ends_with('/') {
                zip.add_directory(*name, options).unwrap();
            } else {
                zip.start_file(*name, options).unwrap();
                zip.write_all(b"text").unwrap();
            }
        }
        Package::read_zip(&mut zip::ZipArchive::new(zip.finish().unwrap()).unwrap())
    };
    assert!(read(&["README", "README.md", "NOTICE"]).is_ok());
    let long = "a".repeat(256);
    for (names, expected) in [
        (&["README", "readme"][..], "ignoring case"),
        (&["NOTICE", "notice/"][..], "ignoring case"),
        (&["NUL.txt"][..], "Windows device name"),
        (&["nul .txt"][..], "Windows device name"),
        (&["README", "README."][..], "end in a dot or space"),
        (&["README", "README "][..], "end in a dot or space"),
        (&["docs/cafe\u{301}.txt"][..], "must be ASCII"),
        (&["README.fran\u{e7}ais.md"][..], "must be ASCII"),
        (&["docs/COM\u{b9}.txt"][..], "must be ASCII"),
        (&["docs/com9"][..], "Windows device name"),
        // An NTFS short name: on a volume that makes them, it is `resource_source.rs`.
        (&["src/resource_source.rs", "src/resour~1.rs"][..], "`~`"),
        (&[long.as_str()][..], "255 bytes"),
    ] {
        let error = read(names).err().unwrap_or_default();
        assert!(
            error.contains(expected)
                && (expected == "ignoring case" || error.contains("rename it")),
            "{names:?}: {error}"
        );
    }
    for device in ["COM\u{b9}.rs", "lpt\u{b3}", "aux .rs"] {
        assert!(part_problem(device).is_some(), "{device}");
    }
    for part in ["com0.rs", "com10", "lpt\u{b9}0", "auxiliary.rs", "a.b"] {
        assert_eq!(part_problem(part), None, "{part}");
    }
}

#[test]
#[ignore = "daily"]
fn project_folder_loads_without_packaging_git_hooks() {
    let root = std::env::temp_dir().join(format!("horizon-mod-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&root)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(root.join(MANIFEST), EXAMPLE).unwrap();
    std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
    std::fs::write(root.join(".git/hooks/pre-commit"), b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            root.join(".git/hooks/pre-commit"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    std::fs::create_dir_all(root.join("assets/ruby")).unwrap();
    std::fs::write(root.join("assets/ruby/icon.png"), b"image").unwrap();
    assert_eq!(Package::read(&root).unwrap().manifest.id, "ruby");
    std::fs::write(root.join("assets/ruby/icon.png"), b"\0asm").unwrap();
    assert!(
        Package::read(&root)
            .err()
            .unwrap()
            .contains("unsupported executable")
    );
    std::fs::remove_file(root.join("assets/ruby/icon.png")).unwrap();
    std::fs::create_dir_all(root.join("assets/minecraft/lang")).unwrap();
    std::fs::write(root.join("assets/minecraft/lang/en_us.json"), "{}").unwrap();
    let package = Package::read(&root).unwrap();
    assert!(crate::Content::read(&root, &package.manifest).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn structure_nbt_is_data_but_not_an_executable_exception() {
    let name = "data/ruby/structure/hut.nbt";
    // An uncompressed, named NBT root containing an empty compound.
    let nbt = [10u8, 0, 0, 0];
    assert!(check_file(name, 0o100644, || Ok(std::io::Cursor::new(nbt))).is_ok());
    assert!(matches!(
        check_file(name, 0o100755, || Ok(std::io::Cursor::new(nbt))),
        Err(ContentFileError::Executable(_))
    ));
    for header in [b"\x7fELF", b"MZ!!", b"\0asm"] {
        assert!(matches!(
            check_file(name, 0o100644, || Ok(std::io::Cursor::new(header))),
            Err(ContentFileError::Executable(_))
        ));
    }
}

#[test]
fn archive_links_and_executable_modes_are_refused() {
    use std::io::Write;
    let root = std::env::temp_dir().join(format!("horizon-mods-kinds-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("ruby.hmod");
    for link in [false, true] {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        // Made by a Unix tool on every OS: the writer's default on Windows is DOS attributes,
        // which hold no mode to refuse.
        let options = zip::write::SimpleFileOptions::default().system(zip::System::Unix);
        zip.start_file(MANIFEST, options).unwrap();
        zip.write_all(EXAMPLE.as_bytes()).unwrap();
        if link {
            zip.add_symlink("assets/ruby/link", "missing", options)
                .unwrap();
        } else {
            zip.start_file("assets/ruby/program", options.unix_permissions(0o755))
                .unwrap();
            zip.write_all(b"ordinary bytes").unwrap();
        }
        zip.finish().unwrap();
        let error = Package::read(&path).err().unwrap();
        assert!(
            error.contains(if link {
                "unsupported file type"
            } else {
                "unsupported executable"
            }),
            "{error}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn folder_links_and_executable_modes_are_refused() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root =
        std::env::temp_dir().join(format!("horizon-mods-folder-kinds-{}", std::process::id()));
    let dir = root.join("folder");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(MANIFEST), EXAMPLE).unwrap();
    std::fs::create_dir_all(dir.join("assets/ruby")).unwrap();
    let file = dir.join("assets/ruby/program");
    std::fs::write(&file, b"ordinary bytes").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    let error = Package::read(&dir).err().unwrap();
    assert!(error.contains("unsupported executable"), "{error}");
    std::fs::remove_file(&file).unwrap();
    for name in ["assets/ruby/mod.wasm", "assets/ruby/nested/link"] {
        let link = dir.join(name);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink("missing", &link).unwrap();
        let error = Package::read(&dir).err().unwrap();
        assert!(error.contains("unsupported file type"), "{error}");
        std::fs::remove_file(link).unwrap();
    }
    std::fs::remove_dir_all(dir.join("assets")).unwrap();
    symlink("missing", dir.join("assets")).unwrap();
    assert!(
        Package::read(&dir)
            .err()
            .unwrap()
            .contains("unsupported file type")
    );
    let link = root.join("linked-folder");
    symlink(&dir, &link).unwrap();
    let error = Package::read(&link).err().unwrap();
    assert!(error.contains("unsupported file type"), "{error}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn items_run_together_keep_their_order() {
    let items: Vec<u32> = (0..100).collect();
    let doubled = run_together(&items, |item| {
        // The first item finishes last.
        if *item == 0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        item * 2
    });
    assert_eq!(doubled, items.iter().map(|i| i * 2).collect::<Vec<_>>());
    assert!(run_together(&[] as &[u32], |item| *item).is_empty());
}
