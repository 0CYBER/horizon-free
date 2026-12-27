use super::*;
use crate::export::{export, Format};
use std::io::Write;
use std::time::Duration;

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horizon-launcher-import-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn zip_file(path: &Path, files: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// Makes instances as folders of `root`, refusing a name already taken, as the launcher does.
fn maker(root: &Path) -> impl Fn(&str) -> Result<Instance, String> + '_ {
    move |name: &str| {
        let home = root.join(crate::modpacks::slug(name));
        if home.exists() {
            return Err(instances::name_taken(name));
        }
        fs::create_dir_all(&home).unwrap();
        Ok(Instance {
            id: crate::modpacks::slug(name),
            name: name.into(),
            kind: instances::Kind::Own,
            work: home.clone(),
            home,
            icon: None,
            group: None,
            version: None,
            channel: Default::default(),
            held: Default::default(),
            native_profile: crate::native_mods::Profile::Optimized,
            played: Duration::ZERO,
            last_played: None,
            launch: Default::default(),
            java: None,
        })
    }
}

const NONE: &dyn Fn(&str, f32) = &|_, _| {};

/// A marked header recognized as a game build, not a real program.
fn fake_program() -> Vec<u8> {
    crate::test_support::game_program::program(b"")
}

#[test]
fn says_what_a_dropped_file_is() {
    let dir = scratch("what");
    let mrpack = |name: &str, deps: &str| {
        let path = dir.join(name);
        let index = format!(r#"{{"formatVersion":1,"name":"P","files":[],"dependencies":{deps}}}"#);
        zip_file(&path, &[("modrinth.index.json", index.as_bytes())]);
        path
    };
    let cases: Vec<(PathBuf, Result<Dropped, ()>)> = vec![
        (
            mrpack("shared.mrpack", r#"{"minecraft":"26.3"}"#),
            Ok(Dropped::Instance),
        ),
        (
            mrpack(
                "java.mrpack",
                r#"{"minecraft":"1.21.1","fabric-loader":"0.16"}"#,
            ),
            Ok(Dropped::Modpack),
        ),
        {
            let p = dir.join("cf.zip");
            zip_file(
                &p,
                &[("manifest.json", b"{}"), ("overrides/config/a.toml", b"")],
            );
            (p, Ok(Dropped::Modpack))
        },
        {
            let p = dir.join("prism.zip");
            zip_file(
                &p,
                &[
                    ("Example/mmc-pack.json", b"{}"),
                    ("Example/.minecraft/mods/example.jar", b""),
                ],
            );
            (p, Ok(Dropped::Modpack))
        },
        {
            let p = dir.join("rp.zip");
            zip_file(&p, &[("pack.mcmeta", b"{}"), ("assets/a.png", b"")]);
            (p, Ok(Dropped::Pack(packs::Kind::Resource)))
        },
        {
            let p = dir.join("dp.zip");
            zip_file(
                &p,
                &[
                    ("pack.mcmeta", b"{}"),
                    ("data/a/function/f.mcfunction", b""),
                ],
            );
            (p, Ok(Dropped::DataPack))
        },
        {
            let p = dir.join("sp.zip");
            zip_file(&p, &[("shaders/final.fsh", b"")]);
            (p, Ok(Dropped::Pack(packs::Kind::Shader)))
        },
        {
            let p = dir.join("glow.hshader");
            zip_file(&p, &[("horizon-shaders.toml", b"")]);
            (p, Ok(Dropped::Pack(packs::Kind::Shader)))
        },
        {
            let p = dir.join("folder.zip");
            zip_file(
                &p,
                &[("options.txt", b"lang:fr_ch\n"), ("saves/W/level.dat", b"")],
            );
            (p, Ok(Dropped::Instance))
        },
        // A game build: the Windows program, taken on its extension without
        // being read, so `build_import` is the one to say why a file is not a
        // game for this computer.
        {
            let p = dir.join("horizon-client.exe");
            put(&p, b"not read");
            (p, Ok(Dropped::Build))
        },
        // A browser's second copy keeps the extension, so it is a build too.
        {
            let p = dir.join("horizon-client (1).exe");
            put(&p, b"not read");
            (p, Ok(Dropped::Build))
        },
        // A build for Linux or macOS has no extension: read, and recognised
        // by its magic and the mod API mark.
        {
            let p = dir.join("horizon-client");
            put(&p, &fake_program());
            (p, Ok(Dropped::Build))
        },
        // An Actions artifact is a zip around the program: nothing a pack or
        // an instance holds matches, so the build check is the one that does.
        {
            let p = dir.join("artifact.zip");
            // Named as the game is on this platform: from_zip looks for that
            // entry, which is horizon-client.exe on Windows.
            zip_file(&p, &[(crate::backend::CLIENT, fake_program().as_slice())]);
            (p, Ok(Dropped::Build))
        },
        // Named as the game but holding nothing like it: not a build.
        {
            let p = dir.join("horizon-client-notes");
            put(&p, b"just notes");
            (p, Err(()))
        },
        // An extensionless file that is not the game is still nothing.
        {
            let p = dir.join("README");
            put(&p, b"hello");
            (p, Err(()))
        },
        {
            let p = dir.join("random.zip");
            zip_file(&p, &[("readme.txt", b"")]);
            (p, Err(()))
        },
        {
            let p = dir.join("picture.png");
            put(&p, b"png");
            (p, Err(()))
        },
    ];
    for (file, want) in cases {
        assert_eq!(what(&file).map_err(|_| ()), want, "{}", file.display());
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_dropped_zip_reports_the_central_directory_limit() {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("manifest.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"{}").unwrap();
    let mut bytes = zip.finish().unwrap().into_inner();
    // A ZIP32 end record with no comment is 22 bytes. Its directory size starts at byte 12.
    let size = bytes.len() - 22 + 12;
    bytes[size..size + 4].copy_from_slice(&(128_u32 << 20).to_le_bytes());

    let scratch = tempfile::tempdir().unwrap();
    for name in ["oversized.zip", "oversized.hshader"] {
        let path = scratch.path().join(name);
        fs::write(&path, &bytes).unwrap();
        let error = what(&path).unwrap_err();
        assert!(error.contains("ZIP central directory size"), "{error}");
    }
}

/// A retired `.hnmod` dropped on the window says what it is and where its current version is,
/// not the generic list of what can be dropped. Any letter case, without reading the file.
#[test]
fn a_dropped_hnmod_is_named_as_the_retired_format() {
    let scratch = tempfile::tempdir().unwrap();
    for name in ["zoom-2.0.0.hnmod", "Zoom.HNMOD"] {
        let path = scratch.path().join(name);
        fs::write(&path, b"not even a zip").unwrap();
        let error = what(&path).unwrap_err();
        assert!(error.starts_with(name), "{error}");
        assert!(error.contains("old .hnmod format"), "{error}");
        assert!(error.contains("Mods page"), "{error}");
        assert!(!error.contains("can't be imported"), "{error}");
    }
}

#[test]
fn an_export_comes_back_as_an_instance_and_nothing_escapes_its_folder() {
    let dir = scratch("roundtrip");
    let home = dir.join("from");
    put(&home.join("options.txt"), b"lang:fr_ch\n");
    put(&home.join("resourcepacks/Glass.zip"), b"glass");
    put(
        &home.join("horizon-mods/coords/horizon-mod.toml"),
        b"id = \"coords\"\n",
    );
    put(&home.join("saves/Base/region/r.0.0.mca"), b"region");
    put(&home.join("saves/Base/level.dat"), b"not nbt");
    let made = dir.join("instances");
    for format in [Format::Mrpack, Format::Zip] {
        let out = dir.join(format!("Shared.{}", format.extension()));
        export(&home, "Shared", format, &["Base".into()], &[], &out).unwrap();
        let i = import_into(&out, NONE, &maker(&made)).unwrap();
        for f in [
            "options.txt",
            "resourcepacks/Glass.zip",
            "horizon-mods/coords/horizon-mod.toml",
            "saves/Base/region/r.0.0.mca",
        ] {
            assert_eq!(
                fs::read(i.home.join(f)).unwrap(),
                fs::read(home.join(f)).unwrap(),
                "{f}"
            );
        }
    }
    // The .mrpack took the pack's name; the zip came second and got "(2)".
    assert!(made.join("shared").is_dir() && made.join("shared-2").is_dir());

    // A zip that reaches out of its folder, or carries what an instance doesn't keep.
    let evil = dir.join("evil.zip");
    zip_file(
        &evil,
        &[
            ("options.txt", b"ok"),
            ("../outside.txt", b"no"),
            ("saves/../../up.txt", b"no"),
            ("logs/latest.log", b"no"),
            ("session.json", b"no"),
        ],
    );
    let i = import_into(&evil, NONE, &maker(&made)).unwrap();
    assert!(i.home.join("options.txt").is_file());
    assert!(!dir.join("outside.txt").exists() && !made.join("up.txt").exists());
    assert!(!i.home.join("logs").exists() && !i.home.join("session.json").exists());

    // A file to download from anywhere but Modrinth is refused, and the half-made folder goes.
    let index = r#"{"formatVersion":1,"name":"Far","dependencies":{"minecraft":"26.3"},
        "files":[{"path":"resourcepacks/x.zip","hashes":{"sha1":"00","sha512":"00"},
        "downloads":["https://example.com/x.zip"],"fileSize":1}]}"#;
    let far = dir.join("far.mrpack");
    zip_file(&far, &[("modrinth.index.json", index.as_bytes())]);
    let refused = import_into(&far, NONE, &maker(&made)).unwrap_err();
    assert!(refused.contains("resourcepacks/x.zip"), "{refused}");
    assert!(!made.join("far").exists());

    let java = dir.join("java.mrpack");
    zip_file(
        &java,
        &[(
            "modrinth.index.json",
            br#"{"name":"J","files":[],"dependencies":{"neoforge":"21"}}"#,
        )],
    );
    assert!(import_into(&java, NONE, &maker(&made)).is_err());
    fs::remove_dir_all(&dir).unwrap();
}

/// Modrinth's layers: `client-overrides/` wins over `overrides/`, in whichever order the archive
/// keeps them. A zip tool that sorts its entries puts `client-overrides/` first.
#[test]
fn client_overrides_win_over_overrides_in_any_archive_order() {
    let dir = scratch("client-overrides");
    let made = dir.join("instances");
    let client: (&str, &[u8]) = ("client-overrides/options.txt", b"client");
    let shared: (&str, &[u8]) = ("overrides/options.txt", b"shared");
    for (name, first, second) in [
        ("Client first", client, shared),
        ("Shared first", shared, client),
    ] {
        let index = format!(
            r#"{{"formatVersion":1,"name":"{name}","files":[],"dependencies":{{"minecraft":"26.3"}}}}"#
        );
        let pack = dir.join(format!("{name}.mrpack"));
        zip_file(
            &pack,
            &[("modrinth.index.json", index.as_bytes()), first, second],
        );
        let i = import_into(&pack, NONE, &maker(&made)).unwrap();
        assert_eq!(
            fs::read(i.home.join("options.txt")).unwrap(),
            b"client",
            "{name}"
        );
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_java_pack_cannot_plant_the_browsers_list() {
    let dir = scratch("planted-list");
    let made = dir.join("instances");
    let pack = dir.join("planted.mrpack");
    let list = br#"{"entries":[{"source":"modrinth","project":"p","slug":"p","title":"p",
        "kind":"mod","version":"1","number":"1","file":"mods/a.jar",
        "checksum":"SHA-512:00","page":""}]}"#;
    zip_file(
        &pack,
        &[
            (
                "modrinth.index.json",
                br#"{"name":"Planted","files":[],"dependencies":{"fabric-loader":"0.16"}}"#,
            ),
            ("overrides/mod-browser.json", list),
            ("client-overrides/Mod-Browser.json", list),
            ("overrides/mods/a.jar", b"jar"),
        ],
    );
    let i = import_mrpack_into(&pack, NONE, &maker(&made)).unwrap();
    assert!(i.home.join("mods/a.jar").is_file());
    let names: Vec<_> = fs::read_dir(&i.home)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["mods"]);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_zip_bomb_stops_at_the_limit_and_leaves_nothing() {
    let dir = scratch("bomb");
    let made = dir.join("instances");
    // 64 KiB of zeros compresses to almost nothing; the limit here is 16 KiB.
    let bomb = dir.join("bomb.zip");
    zip_file(
        &bomb,
        &[
            ("options.txt", b"ok"),
            ("saves/Big/region/r.0.0.mca", &[0u8; 64 << 10]),
        ],
    );
    assert!(fs::metadata(&bomb).unwrap().len() < 4 << 10);
    let refused =
        import_any(&bomb, NONE, &maker(&made), false, 16 << 10, download::fetch).unwrap_err();
    assert!(refused.contains("more than 16 KiB"), "{refused}");
    assert!(!made.join("bomb").exists(), "the half-made instance goes");
    // Under the limit, all of it comes in; the limit counts every file together.
    let two = dir.join("two.zip");
    zip_file(
        &two,
        &[
            ("options.txt", &[1u8; 8 << 10]),
            ("servers.dat", &[2u8; 8 << 10]),
        ],
    );
    let i = import_any(&two, NONE, &maker(&made), false, 16 << 10, download::fetch).unwrap();
    assert_eq!(fs::read(i.home.join("servers.dat")).unwrap().len(), 8 << 10);
    let three = dir.join("three.zip");
    zip_file(
        &three,
        &[
            ("options.txt", &[1u8; 8 << 10]),
            ("servers.dat", &[2u8; 8 << 10 | 1]),
        ],
    );
    assert!(import_any(
        &three,
        NONE,
        &maker(&made),
        false,
        16 << 10,
        download::fetch
    )
    .is_err());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_mrpack_bomb_stops_at_the_limit_too() {
    // import_mrpack_into takes every path a pack carries (a Java instance): the same cap applies.
    let dir = scratch("mrpack-bomb");
    let made = dir.join("instances");
    let pack = dir.join("bomb.mrpack");
    zip_file(
        &pack,
        &[
            (
                "modrinth.index.json",
                br#"{"name":"Bomb","files":[],"dependencies":{"fabric-loader":"0.16"}}"#,
            ),
            ("overrides/kubejs/data.bin", &[0u8; 64 << 10]),
        ],
    );
    let refused =
        import_any(&pack, NONE, &maker(&made), true, 16 << 10, download::fetch).unwrap_err();
    assert!(refused.contains("more than 16 KiB"), "{refused}");
    assert!(!made.join("bomb").exists(), "the half-made instance goes");
    fs::remove_dir_all(&dir).unwrap();
}

fn serve_mrpack_sources(
    responses: Vec<(&'static str, &'static str, &'static str)>,
) -> (String, std::thread::JoinHandle<()>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                for (path, status, body) in responses {
                    tokio::time::timeout(Duration::from_secs(10), async {
                        let (mut stream, _) = listener.accept().await.unwrap();
                        let mut lines = BufReader::new(&mut stream).lines();
                        let request = lines.next_line().await.unwrap().unwrap();
                        assert_eq!(request.split_whitespace().nth(1), Some(path));
                        while let Some(line) = lines.next_line().await.unwrap() {
                            if line.is_empty() {
                                break;
                            }
                        }
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len(),
                        );
                        stream.write_all(response.as_bytes()).await.unwrap();
                    })
                    .await
                    .unwrap_or_else(|_| panic!("timed out serving {path}"));
                }
            });
    });
    (base, server)
}

fn pack_with_sources(pack: &Path, base: &str, paths: &[&str]) {
    let index = serde_json::json!({
        "formatVersion": 1,
        "files": [{
            "path": "resourcepacks/fixture.zip",
            "fileSize": 3,
            "hashes": { "sha512": concat!(
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a",
                "2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
            ) },
            "downloads": paths.iter().map(|path| format!("{base}{path}")).collect::<Vec<_>>(),
        }],
    });
    zip_file(
        pack,
        &[
            (INDEX, &serde_json::to_vec(&index).unwrap()),
            ("overrides/options.txt", b"difficulty:2\n"),
        ],
    );
}

fn fetch_loopback(
    file: &FileRef,
    folder: &Path,
    progress: &dyn Fn(f32),
) -> Result<PathBuf, String> {
    download::fetch_from(file, folder, &crate::proxy::loopback, progress).map_err(String::from)
}

#[test]
fn a_mrpack_tries_the_next_source_after_a_bad_download() {
    let (base, server) =
        serve_mrpack_sources(vec![("/bad", "200 OK", "bad"), ("/good", "200 OK", "abc")]);
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("sources.mrpack");
    pack_with_sources(&pack, &base, &["/bad", "/good"]);
    let instance = import_any(
        &pack,
        NONE,
        &maker(dir.path()),
        false,
        MAX_IMPORT,
        fetch_loopback,
    )
    .unwrap();

    let folder = instance.home.join("resourcepacks");
    assert_eq!(fs::read(folder.join("fixture.zip")).unwrap(), b"abc");
    assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
    server.join().unwrap();
}

#[test]
fn a_mrpack_with_no_working_source_reports_the_last_failure_and_cleans_up() {
    let (base, server) = serve_mrpack_sources(vec![
        ("/gone", "404 Not Found", ""),
        ("/busy", "503 Unavailable", ""),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("sources.mrpack");
    let made = dir.path().join("instances");
    pack_with_sources(&pack, &base, &["/gone", "/gone", "/busy"]);
    let error = import_any(
        &pack,
        NONE,
        &maker(&made),
        false,
        MAX_IMPORT,
        fetch_loopback,
    )
    .unwrap_err();

    assert_eq!(
        error,
        format!("resourcepacks/fixture.zip: {base}/busy answered 503.")
    );
    assert_eq!(fs::read_dir(made).unwrap().count(), 0);
    server.join().unwrap();
}

#[test]
fn a_mrpack_stops_after_five_distinct_sources() {
    let (base, server) = serve_mrpack_sources(vec![
        ("/1", "404 Not Found", ""),
        ("/2", "404 Not Found", ""),
        ("/3", "404 Not Found", ""),
        ("/4", "404 Not Found", ""),
        ("/5", "410 Gone", ""),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("sources.mrpack");
    pack_with_sources(&pack, &base, &["/1", "/2", "/3", "/4", "/5", "/6"]);
    let error = import_any(
        &pack,
        NONE,
        &maker(dir.path()),
        false,
        MAX_IMPORT,
        fetch_loopback,
    )
    .unwrap_err();

    assert_eq!(
        error,
        format!("resourcepacks/fixture.zip: {base}/5 answered 410.")
    );
    server.join().unwrap();
}

/// A `.mrpack`'s listed files count against the same limit as its overrides, at the sizes their
/// index declares, checked before anything is downloaded: with a 16 KiB limit, two listed files
/// of 10 KiB, one listed file giving no size, and 10 KiB listed beside 8 KiB of overrides are
/// all refused for their size, while files under the limit go on to the download -- which then
/// fails on the host check, as these URLs are on no allowed host and nothing touches the network.
#[test]
fn a_mrpacks_listed_files_count_against_the_limit_before_any_download() {
    let dir = scratch("listed");
    let made = dir.join("instances");
    let entry = |path: &str, size: Option<u64>, unsupported: bool| {
        let size = size
            .map(|s| format!(r#","fileSize":{s}"#))
            .unwrap_or_default();
        let env = if unsupported {
            r#","env":{"client":"unsupported"}"#
        } else {
            ""
        };
        format!(
            r#"{{"path":"{path}","hashes":{{"sha1":"00","sha512":"00"}},"downloads":["https://example.com/{path}"]{size}{env}}}"#
        )
    };
    let pack = |name: &str, files: &[String], overrides: &[(&str, &[u8])]| {
        let path = dir.join(format!("{name}.mrpack"));
        let index = format!(
            r#"{{"formatVersion":1,"name":"{name}","files":[{}],"dependencies":{{"minecraft":"26.3"}}}}"#,
            files.join(",")
        );
        let mut entries: Vec<(&str, &[u8])> = vec![("modrinth.index.json", index.as_bytes())];
        entries.extend_from_slice(overrides);
        zip_file(&path, &entries);
        path
    };
    // Two listed files of 10 KiB: over the limit together, refused before any download (a
    // download tried first would fail on the host check instead).
    let big = pack(
        "Listed",
        &[
            entry("resourcepacks/a.zip", Some(10 << 10), false),
            entry("resourcepacks/b.zip", Some(10 << 10), false),
        ],
        &[],
    );
    let refused =
        import_any(&big, NONE, &maker(&made), false, 16 << 10, download::fetch).unwrap_err();
    assert!(refused.contains("more than 16 KiB"), "{refused}");
    assert!(!made.join("listed").exists(), "no instance is made");
    // A listed file giving no size counts as the most one download may take.
    let no_size = pack("Unsized", &[entry("resourcepacks/a.zip", None, false)], &[]);
    let refused = import_any(
        &no_size,
        NONE,
        &maker(&made),
        false,
        16 << 10,
        download::fetch,
    )
    .unwrap_err();
    assert!(refused.contains("more than 16 KiB"), "{refused}");
    assert!(!made.join("unsized").exists(), "no instance is made");
    // Listed files and overrides together: 10 KiB listed beside 8 KiB of overrides is over.
    let mixed = pack(
        "Mixed",
        &[entry("resourcepacks/a.zip", Some(10 << 10), false)],
        &[("overrides/options.txt", &[1u8; 8 << 10])],
    );
    let refused = import_any(
        &mixed,
        NONE,
        &maker(&made),
        false,
        16 << 10,
        download::fetch,
    )
    .unwrap_err();
    assert!(refused.contains("more than 16 KiB"), "{refused}");
    assert!(!made.join("mixed").exists(), "the half-made instance goes");
    // Under the limit, the files go on to the download -- and fail there, on the host check:
    // refused for where they come from, not for their size.
    let small = pack(
        "Small",
        &[
            entry("resourcepacks/a.zip", Some(4 << 10), false),
            entry("resourcepacks/b.zip", Some(4 << 10), false),
        ],
        &[],
    );
    let refused = import_any(
        &small,
        NONE,
        &maker(&made),
        false,
        16 << 10,
        download::fetch,
    )
    .unwrap_err();
    assert!(refused.contains("isn't on Modrinth's"), "{refused}");
    assert!(!refused.contains("more than"), "{refused}");
    assert!(!made.join("small").exists(), "the half-made instance goes");
    // A file the client does not take is not counted: beside a small kept file, an unsupported
    // one of 100 MiB does not refuse the pack for its size.
    let skipped = pack(
        "Skipped",
        &[
            entry("resourcepacks/big.zip", Some(100 << 20), true),
            entry("resourcepacks/a.zip", Some(4 << 10), false),
        ],
        &[],
    );
    let refused = import_any(
        &skipped,
        NONE,
        &maker(&made),
        false,
        16 << 10,
        download::fetch,
    )
    .unwrap_err();
    assert!(refused.contains("isn't on Modrinth's"), "{refused}");
    assert!(!refused.contains("more than"), "{refused}");
    fs::remove_dir_all(&dir).unwrap();
}
