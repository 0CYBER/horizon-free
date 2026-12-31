use super::*;
use std::collections::BTreeMap;

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horizon-launcher-export-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// A gzipped level.dat whose player has a UUID.
fn level_dat() -> Vec<u8> {
    let mut player = BTreeMap::new();
    player.insert("UUID".into(), Tag::IntArray(vec![1, 2, 3, 4]));
    player.insert("XpLevel".into(), Tag::Int(7));
    let mut data = BTreeMap::new();
    data.insert("LevelName".into(), Tag::String("Base".into()));
    data.insert("Player".into(), Tag::Compound(player));
    let mut root = BTreeMap::new();
    root.insert("Data".into(), Tag::Compound(data));
    let raw = nbt::write_named(
        &nbt::NamedTag {
            name: "".into(),
            tag: Tag::Compound(root),
        },
        Limits::default(),
    )
    .unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).unwrap();
    gz.finish().unwrap()
}

/// servers.dat with `entries` as its list.
fn servers_dat(entries: &[Tag]) -> Vec<u8> {
    nbt::write_named(
        &nbt::NamedTag {
            name: "".into(),
            tag: Tag::compound([("servers", Tag::List(entries.to_vec()))]),
        },
        Limits::default(),
    )
    .unwrap()
}

/// A server the player added to the list.
fn shown_server() -> Tag {
    Tag::compound([
        ("name", Tag::String("Friends".into())),
        ("ip", Tag::String("friends.example.net".into())),
        ("acceptTextures", Tag::Byte(1)),
        ("hidden", Tag::Byte(0)),
    ])
}

/// A server joined through Direct Connection: the game keeps it hidden.
fn joined_server() -> Tag {
    Tag::compound([
        ("name", Tag::String("Minecraft Server".into())),
        ("ip", Tag::String("secret.example.net".into())),
        ("hidden", Tag::Byte(1)),
    ])
}

/// A hidden entry whose flag another tool wrote as a double, which the game reads as hidden.
fn joined_double_server() -> Tag {
    Tag::compound([
        ("ip", Tag::String("double.example.net".into())),
        ("hidden", Tag::Double(1.0f64.to_bits())),
    ])
}

fn sha512(bytes: &[u8]) -> String {
    sha2::Sha512::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A game folder with settings, packs, a mod, two worlds, and what never goes out.
fn home(name: &str) -> PathBuf {
    let home = scratch(name);
    put(
        &home.join("options.txt"),
        // The game also ends a line at a lone CR.
        b"lang:fr_ch\r\nlastServer:play.example.net:25570\r\nfov:0.5\rlastServer:typed.example.net\rgamma:1\n",
    );
    put(&home.join("horizon-graphics.txt"), b"preset:high\n");
    put(
        &home.join("servers.dat"),
        &servers_dat(&[shown_server(), joined_server(), joined_double_server()]),
    );
    put(&home.join("resourcepacks/Glass.zip"), b"glass pack");
    put(&home.join("resourcepacks/Own.zip"), b"own pack");
    put(
        &home.join("horizon-mods/coords/horizon-mod.toml"),
        b"id = \"coords\"\n",
    );
    put(&home.join("saves/Base/level.dat"), &level_dat());
    put(&home.join("saves/Base/region/r.0.0.mca"), b"region");
    put(&home.join("saves/Base/playerdata/0001.dat"), b"me");
    put(&home.join("saves/Base/stats/0001.json"), b"{}");
    put(&home.join("saves/Base/session.lock"), b"");
    put(&home.join("saves/Other/level.dat"), &level_dat());
    for private in [
        "logs/latest.log",
        "screenshots/a.png",
        "backups/b.zip",
        "mod-browser/checks-1/x/check.json",
        "horizon-player.txt",
        "session.json",
        "usercache.json",
        "resourcepacks/.DS_Store",
    ] {
        put(&home.join(private), b"private");
    }
    let entry = serde_json::json!({ "entries": [{
        "source": "modrinth", "project": "P1", "slug": "glass", "title": "Glass",
        "kind": "resource-pack", "version": "V1", "number": "1.0",
        "file": "resourcepacks/Glass.zip",
        "checksum": format!("SHA-512:{}", sha512(b"glass pack")),
        "page": "https://modrinth.com/resourcepack/glass",
    }]});
    put(
        &home.join("mod-browser.json"),
        &serde_json::to_vec(&entry).unwrap(),
    );
    home
}

fn names(zip: &Path) -> Vec<String> {
    let zip = zip::ZipArchive::new(fs::File::open(zip).unwrap()).unwrap();
    let mut names: Vec<String> = zip
        .file_names()
        .map(|name| name.unwrap().into_owned())
        .collect();
    names.sort();
    names
}

fn read(zip: &Path, name: &str) -> Vec<u8> {
    let mut zip = zip::ZipArchive::new(fs::File::open(zip).unwrap()).unwrap();
    let mut out = Vec::new();
    zip.by_name(name).unwrap().read_to_end(&mut out).unwrap();
    out
}

fn served(e: &Entry) -> Option<FileRef> {
    (e.version == "V1").then(|| FileRef {
        url: "https://cdn.modrinth.com/data/P1/versions/V1/Glass.zip".into(),
        name: "Glass.zip".into(),
        size: 10,
        sha512: Some(sha512(b"glass pack")),
        sha256: None,
        sha1: Some("ab".repeat(20)),
        primary: true,
    })
}

/// A world the game has open is not exported half-written: the export refuses
/// while its lock is held and writes nothing, then succeeds once released.
#[test]
fn a_world_open_in_the_game_is_not_exported() {
    let home = home("open-world");
    let out = home.join("out/Open.zip");
    {
        let _game = crate::worlds::lock_world(&home.join("saves/Base")).unwrap();
        let error = export(&home, "Open", Format::Zip, &["Base".into()], &[], &out).unwrap_err();
        assert!(error.contains("open in the game"), "{error}");
        assert!(
            !out.parent().unwrap().exists(),
            "no export directory is created"
        );
    }
    export(&home, "Open", Format::Zip, &["Base".into()], &[], &out).unwrap();
    assert!(out.is_file());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_zip_export_preserves_an_unrelated_part_file() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("instance");
    put(&home.join("options.txt"), b"lang:fr_ch\n");
    let part = root.path().join("Share.part");
    let out = root.path().join("Share.zip");
    fs::write(&part, b"unrelated data").unwrap();
    fs::write(&out, b"previous export").unwrap();

    export(&home, "Share", Format::Zip, &[], &[], &out).unwrap();

    assert_eq!(read(&out, "options.txt"), b"lang:fr_ch\n");
    assert_eq!(fs::read(&part).unwrap(), b"unrelated data");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&out).unwrap().permissions().mode() & 0o777,
            fs::metadata(&part).unwrap().permissions().mode() & 0o777
        );
    }
}

#[test]
fn a_zip_has_the_instance_and_the_picked_world_and_nothing_private() {
    let home = home("zip");
    let out = home.join("out/Hardcore.zip");
    let done = export(&home, "Hardcore", Format::Zip, &["Base".into()], &[], &out).unwrap();
    assert_eq!((done.copied, done.linked), (8, 0));
    // Settings, packs, the mod and the picked world, without its per-player files; no logs,
    // screenshots, backups, caches, account files or the other world.
    assert_eq!(
        names(&out),
        [
            "horizon-graphics.txt",
            "horizon-mods/coords/horizon-mod.toml",
            "options.txt",
            "resourcepacks/Glass.zip",
            "resourcepacks/Own.zip",
            "saves/Base/level.dat",
            "saves/Base/region/r.0.0.mca",
            "servers.dat",
        ]
    );
    // The world's level.dat keeps the player, without the UUID.
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(&read(&out, "saves/Base/level.dat")[..])
        .read_to_end(&mut raw)
        .unwrap();
    let (root, _) = nbt::read_named(&raw, Limits::default()).unwrap();
    let Some(Tag::Compound(data)) = root.tag.get("Data") else {
        panic!("no Data")
    };
    let Some(Tag::Compound(player)) = data.get(&"Player".into()) else {
        panic!("no Player")
    };
    assert!(player.get(&"UUID".into()).is_none());
    assert_eq!(player.get(&"XpLevel".into()), Some(&Tag::Int(7)));
    // The options go without the servers typed in Direct Connection, every other byte kept; the
    // server list without the hidden entry those joins left, the shown one whole.
    assert_eq!(
        read(&out, "options.txt"),
        b"lang:fr_ch\r\nfov:0.5\rgamma:1\n"
    );
    assert_eq!(read(&out, "servers.dat"), servers_dat(&[shown_server()]));
    assert_eq!(fs::read_dir(out.parent().unwrap()).unwrap().count(), 1);

    assert!(export(&home, "Hardcore", Format::Zip, &["../x".into()], &[], &out).is_err());
    let empty = scratch("empty");
    let refused = export(&empty, "New", Format::Zip, &[], &[], &empty.join("New.zip"));
    assert_eq!(
        refused.unwrap_err(),
        "New has nothing to share yet: no settings, packs, mods or worlds."
    );
    assert!(!empty.join("New.zip").exists());
    fs::remove_dir_all(&empty).unwrap();
    fs::remove_dir_all(&home).unwrap();
}

/// A gzipped 26.3 level.dat: the single player is named by `Data.singleplayer_uuid`.
fn level_dat_26_3() -> Vec<u8> {
    let raw = nbt::write_named(
        &nbt::NamedTag {
            name: "".into(),
            tag: Tag::compound([(
                "Data",
                Tag::compound([
                    ("LevelName", Tag::String("Base".into())),
                    ("singleplayer_uuid", Tag::IntArray(vec![1, 2, 3, 4])),
                ]),
            )]),
        },
        Limits::default(),
    )
    .unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).unwrap();
    gz.finish().unwrap()
}

#[test]
fn a_26_3_world_goes_without_its_players_folder_and_the_singleplayer_uuid() {
    let home = scratch("26-3");
    put(&home.join("saves/New/level.dat"), &level_dat_26_3());
    put(&home.join("saves/New/level.dat_old"), &level_dat_26_3());
    put(&home.join("saves/New/level.horizon.dat"), &level_dat_26_3());
    // Not the world's own level file, whatever its name.
    put(
        &home.join("saves/New/datapacks/base/level.dat"),
        &level_dat_26_3(),
    );
    put(&home.join("saves/New/region/r.0.0.mca"), b"region");
    put(&home.join("saves/New/players/data/0001.dat"), b"me");
    put(&home.join("saves/New/players/stats/0001.json"), b"{}");
    put(
        &home.join("saves/New/players/advancements/0001.json"),
        b"{}",
    );
    let out = home.join("out/New.zip");
    export(&home, "New", Format::Zip, &["New".into()], &[], &out).unwrap();
    assert_eq!(
        names(&out),
        [
            "saves/New/datapacks/base/level.dat",
            "saves/New/level.dat",
            "saves/New/level.dat_old",
            "saves/New/level.horizon.dat",
            "saves/New/region/r.0.0.mca",
        ]
    );
    assert_eq!(
        read(&out, "saves/New/datapacks/base/level.dat"),
        level_dat_26_3()
    );
    for level in [
        "saves/New/level.dat",
        "saves/New/level.dat_old",
        "saves/New/level.horizon.dat",
    ] {
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(&read(&out, level)[..])
            .read_to_end(&mut raw)
            .unwrap();
        let (root, _) = nbt::read_named(&raw, Limits::default()).unwrap();
        let Some(Tag::Compound(data)) = root.tag.get("Data") else {
            panic!("no Data")
        };
        assert!(data.get(&"singleplayer_uuid".into()).is_none(), "{level}");
        assert_eq!(
            data.get(&"LevelName".into()),
            Some(&Tag::String("Base".into()))
        );
    }
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn an_mrpack_lists_what_modrinth_serves_and_carries_the_rest() {
    let home = home("mrpack");
    let linked = linkable(&home, &served);
    assert_eq!(linked.len(), 1);
    let out = free_path(&home, "Hard: core", Format::Mrpack);
    assert_eq!(out.file_name().unwrap(), "Hard- core.mrpack");
    let done = export(&home, "Hardcore", Format::Mrpack, &[], &linked, &out).unwrap();
    assert_eq!((done.copied, done.linked), (5, 1));
    assert_eq!(
        names(&out),
        [
            "modrinth.index.json",
            "overrides/horizon-graphics.txt",
            "overrides/horizon-mods/coords/horizon-mod.toml",
            "overrides/options.txt",
            "overrides/resourcepacks/Own.zip",
            "overrides/servers.dat",
        ]
    );
    let index: serde_json::Value =
        serde_json::from_slice(&read(&out, "modrinth.index.json")).unwrap();
    assert_eq!(index["formatVersion"], 1);
    assert_eq!(index["game"], "minecraft");
    assert_eq!(index["dependencies"]["minecraft"], GAME);
    let file = &index["files"][0];
    assert_eq!(file["path"], "resourcepacks/Glass.zip");
    assert_eq!(
        file["downloads"][0],
        "https://cdn.modrinth.com/data/P1/versions/V1/Glass.zip"
    );
    assert_eq!(file["hashes"]["sha512"], sha512(b"glass pack"));
    assert_eq!(
        free_path(&home, "Hard: core", Format::Mrpack)
            .file_name()
            .unwrap(),
        "Hard- core (2).mrpack"
    );

    // A pack changed since its install is carried, not linked.
    put(&home.join("resourcepacks/Glass.zip"), b"edited");
    assert!(linkable(&home, &served).is_empty());
    fs::remove_dir_all(&home).unwrap();
}

/// A backup must fail rather than report success without a world's chunks.
#[cfg(unix)]
#[test]
fn an_unreadable_world_folder_keeps_the_previous_export() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("instance");
    put(&home.join("saves/Base/level.dat"), &level_dat());
    let region = home.join("saves/Base/region");
    put(&region.join("r.0.0.mca"), b"region");
    let out = root.path().join("Previous.zip");
    let old = b"previous export";
    fs::write(&out, old).unwrap();
    fs::set_permissions(&region, fs::Permissions::from_mode(0o000)).unwrap();
    // Privileged processes may ignore these mode bits.
    let result = if fs::read_dir(&region).is_err() {
        Some(export(
            &home,
            "Base",
            Format::Zip,
            &["Base".into()],
            &[],
            &out,
        ))
    } else {
        None
    };
    fs::set_permissions(&region, fs::Permissions::from_mode(0o700)).unwrap();
    if let Some(result) = result {
        let error = result.unwrap_err();
        assert!(error.contains(&*region.to_string_lossy()), "{error}");
        assert_eq!(fs::read(&out).unwrap(), old);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }
}

/// Links outside shared pack roots must fail without replacing an earlier export.
#[cfg(unix)]
#[test]
fn export_refuses_links_in_selected_files_and_folders() {
    use std::os::unix::fs::symlink;
    for (name, dir, internal, world) in [
        ("config/link", true, false, false),
        ("config/link", false, false, false),
        ("config", true, false, false),
        ("resourcepacks", false, false, false),
        ("shaderpacks", false, false, false),
        ("resourcepacks/nested", true, false, false),
        ("shaderpacks/nested", false, false, false),
        ("horizon-extras.txt", false, false, false),
        ("config/link", false, true, false),
        ("config/missing", false, false, false),
        ("saves", true, false, true),
        ("saves/Base", true, false, true),
        ("saves/Base/level.dat", false, false, true),
        ("saves/Base/session.lock", false, false, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("instance");
        let link = home.join(name);
        let target = if internal {
            home.join("shared")
        } else {
            root.path().join("outside")
        };
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        put(&home.join("horizon-graphics.txt"), b"sky:false\n");
        if dir {
            if name == "saves" {
                put(&target.join("Base/level.dat"), &level_dat());
            } else if name == "saves/Base" {
                put(&target.join("level.dat"), &level_dat());
            } else {
                put(&target.join("private.txt"), b"outside");
            }
        } else if name != "config/missing" {
            if name == "saves/Base/level.dat" {
                put(&target, &level_dat());
            } else {
                put(&target, b"private");
            }
        }
        if name == "saves/Base/session.lock" {
            put(&home.join("saves/Base/level.dat"), &level_dat());
        }
        symlink(&target, &link).unwrap();
        let out = root.path().join("Previous.zip");
        let old = b"previous export";
        fs::write(&out, old).unwrap();
        let worlds = if world { vec!["Base".into()] } else { vec![] };
        for format in [Format::Zip, Format::Mrpack] {
            let error = export(&home, "Linked", format, &worlds, &[], &out).unwrap_err();
            assert!(error.contains(&*link.to_string_lossy()), "{error}");
            assert_eq!(fs::read(&out).unwrap(), old);
            assert!(link.is_symlink());
            assert!(!fs::read_dir(root.path()).unwrap().any(|entry| entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".horizon-export-")));
        }
    }
}

/// The launcher supports two profiles sharing the same pack folder, including
/// when the installed pack can be listed by download instead of copied.
#[cfg(any(unix, windows))]
#[test]
fn shared_pack_roots_export_but_nested_links_do_not() {
    #[cfg(windows)]
    use crate::sources::junction as link_dir;
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link_dir;
    let home = home("shared-packs");
    let other = tempfile::tempdir().unwrap();
    let packs = home.join("resourcepacks");
    let shaders = home.join("shaderpacks");
    fs::remove_dir_all(&packs).unwrap();
    let resources = other.path().join("resources");
    let effects = other.path().join("effects");
    put(&resources.join("Glass.zip"), b"glass pack");
    put(&effects.join("Light.zip"), b"shader");
    link_dir(&resources, &packs).unwrap();
    link_dir(&effects, &shaders).unwrap();
    let linked = linkable(&home, &served);
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].path, "resourcepacks/Glass.zip");
    let out = home.join("Previous.zip");
    export(&home, "Shared", Format::Zip, &[], &linked, &out).unwrap();
    assert_eq!(read(&out, "resourcepacks/Glass.zip"), b"glass pack");
    assert_eq!(read(&out, "shaderpacks/Light.zip"), b"shader");
    let done = export(&home, "Shared", Format::Mrpack, &[], &linked, &out).unwrap();
    assert_eq!(done.linked, 1);
    assert_eq!(read(&out, "overrides/shaderpacks/Light.zip"), b"shader");

    let old = fs::read(&out).unwrap();
    let nested = resources.join("nested");
    link_dir(&effects, &nested).unwrap();
    for format in [Format::Zip, Format::Mrpack] {
        let error = export(&home, "Shared", format, &[], &linked, &out).unwrap_err();
        assert!(
            error.contains(&*packs.join("nested").to_string_lossy()),
            "{error}"
        );
        assert_eq!(fs::read(&out).unwrap(), old);
        assert_eq!(fs::read(effects.join("Light.zip")).unwrap(), b"shader");
    }
    #[cfg(windows)]
    for link in [&nested, &packs, &shaders] {
        fs::remove_dir(link).unwrap();
    }
    fs::remove_dir_all(&home).unwrap();
}

#[cfg(unix)]
#[test]
fn preparing_the_download_list_does_not_follow_pack_file_links() {
    use std::os::unix::fs::symlink;
    let home = home("linked-pack");
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("Glass.zip");
    put(&target, b"glass pack");
    let link = home.join("resourcepacks/Glass.zip");
    fs::remove_file(&link).unwrap();
    symlink(&target, &link).unwrap();
    assert!(linkable(&home, &served).is_empty());
    assert!(link.is_symlink());
    fs::remove_dir_all(&home).unwrap();
}
