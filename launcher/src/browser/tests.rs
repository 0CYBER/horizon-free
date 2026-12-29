use super::*;
use serde_json::json;
use sha2::Digest;

fn v(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn version(id: &str, games: &[&str], loaders: &[&str]) -> Version {
    Version {
        id: id.into(),
        number: id.into(),
        published: String::new(),
        game_versions: v(games),
        loaders: v(loaders),
        files: vec![FileRef {
            url: format!("https://cdn.modrinth.com/data/x/versions/{id}/{id}.zip"),
            name: format!("{id}.zip"),
            size: 3,
            sha512: Some("ab".into()),
            sha256: None,
            sha1: None,
            primary: true,
        }],
        required: Vec::new(),
        optional: Vec::new(),
        dependencies: Vec::new(),
        pinned: Vec::new(),
        blocked: None,
    }
}

#[test]
fn support_by_kind() {
    assert_eq!(
        support(
            Kind::ResourcePack,
            &v(&["1.21.4", GAME]),
            &v(&["minecraft"])
        ),
        Support::Works
    );
    let old = support(
        Kind::ResourcePack,
        &v(&["1.20.1", "1.21.10", "1.21.9", "26.4-snapshot-1"]),
        &[],
    );
    assert_eq!(old.label(), "Partly");
    assert!(
        old.reason().unwrap().starts_with("Made for 1.21.10:"),
        "{old:?}"
    );
    assert!(support(Kind::Modpack, &v(&["1.21.1"]), &v(&["neoforge"])).installable());
    for category in ["core-shaders", "modded"] {
        assert!(matches!(
            support(
                Kind::ResourcePack,
                &v(&[GAME]),
                &v(&["minecraft", category])
            ),
            Support::Partial(_)
        ));
    }
    assert!(matches!(
        support(Kind::Shader, &v(&["1.21.1"]), &v(&["iris", "optifine"])),
        Support::Partial(_)
    ));
}

#[test]
fn picks_the_newest_version_that_runs() {
    let versions = [
        version("snapshot", &["26.4-snapshot-5"], &["minecraft"]),
        version("now", &["26.2", GAME], &["minecraft"]),
        version("old", &["1.21.1"], &["minecraft"]),
    ];
    assert_eq!(
        pick(Kind::ResourcePack, &versions, false).unwrap().id,
        "now"
    );
    let old = [version("old", &["1.21.1"], &["minecraft"])];
    assert!(pick(Kind::ResourcePack, &old, false).is_none());
    assert_eq!(pick(Kind::ResourcePack, &old, true).unwrap().id, "old");

    let mut blocked = version("blocked", &[GAME], &["minecraft"]);
    blocked.blocked = Some("no".into());
    let mut empty = version("empty", &[GAME], &["minecraft"]);
    empty.files.clear();
    assert!(pick(Kind::ResourcePack, &[blocked, empty], true).is_none());
}

#[test]
fn picks_iris_or_optifine_shaders_without_a_game_version_match() {
    let versions = [
        version("other-loader", &[GAME], &["canvas"]),
        version("shader-pack", &["1.21.1"], &["optifine"]),
    ];
    assert_eq!(
        pick(Kind::Shader, &versions, false).unwrap().id,
        "shader-pack"
    );
}

#[test]
fn data_packs_are_their_own_kind() {
    // Most data packs on Modrinth also ship a mod build; only the data pack files are picked.
    let versions = [
        version("fabric", &[GAME], &["fabric", "neoforge"]),
        version("pack", &[GAME], &["datapack"]),
        version("old", &["1.21.4"], &["datapack"]),
    ];
    assert_eq!(pick(Kind::DataPack, &versions, false).unwrap().id, "pack");
    assert!(pick(Kind::DataPack, &versions[2..], false).is_none());
    assert_eq!(
        pick(Kind::DataPack, &versions[2..], true).unwrap().id,
        "old"
    );
    assert!(pick(Kind::DataPack, &versions[..1], true).is_none());

    let now = support(Kind::DataPack, &v(&[GAME]), &v(&["datapack"]));
    assert_eq!(now.reason(), Some(datapack_support()));
    let old = support(Kind::DataPack, &v(&["1.21.4"]), &v(&["datapack"]));
    assert!(
        old.reason().unwrap().starts_with("Made for 1.21.4"),
        "{old:?}"
    );
    assert!(old.installable());

    assert_eq!(
        modrinth::facets(&Query::new("", Kind::DataPack)),
        r#"[["project_type:datapack"],["versions:26.4.1"]]"#
    );
    // A data pack's hit says `mod`: the search for data packs marks it.
    let hit = serde_json::json!({
        "project_id": "bVrj3hwG", "project_type": "mod", "slug": "terralith",
        "title": "Terralith", "categories": ["datapack", "fabric", "worldgen"],
        "versions": [GAME],
    });
    let p = modrinth::parse_hit(&hit).unwrap();
    assert_eq!(p.kind, Kind::Mod);
    let p = p.as_datapack();
    assert_eq!(
        (p.kind, p.page.as_str()),
        (Kind::DataPack, "https://modrinth.com/datapack/terralith")
    );
    assert_eq!(Kind::DataPack.folder(), None);
}

#[test]
fn file_names_must_be_plain() {
    for good in [
        "Faithful 32x.zip",
        "FreshAnimations_v1.11.1_26.1+.zip",
        "Faithful_v10.zip",
        "Console.zip",
        "COM10.jar",
        "nullify.jar",
        "Ünïcode pack.zip",
    ] {
        assert_eq!(safe_name(good), Some(good));
    }
    for bad in [
        "",
        "../x.zip",
        "a/b.zip",
        "a\\b.zip",
        ".hidden.zip",
        "c:x.zip",
        "x.zip.",
        "x\n.zip",
        "CON",
        "nul.jar",
        "Com1.zip",
        "LPT9",
        "AUX .zip",
        "COM¹.jar",
        "fake\u{202E}gpj.zip",
        "a\u{200B}b.zip",
    ] {
        assert_eq!(safe_name(bad), None, "{bad:?}");
    }
}

#[test]
fn modrinth_search_asks_for_what_runs() {
    let q = Query::new("  faithful ", Kind::ResourcePack);
    assert_eq!(q.text, "faithful");
    assert_eq!(
        modrinth::facets(&q),
        r#"[["project_type:resourcepack"],["versions:26.4.1"],["categories!=modded"]]"#
    );
    let url = modrinth::search_url(&q);
    assert!(url.starts_with("https://api.modrinth.com/v2/search?facets=%5B%5B%22project_type"));
    assert!(
        url.contains("&index=relevance&") && url.ends_with("&query=faithful"),
        "{url}"
    );
    assert!(modrinth::search_url(&Query::new("", Kind::ResourcePack)).contains("&index=downloads&"));
    let everything = Query {
        everything: true,
        ..Query::new("", Kind::ResourcePack)
    };
    assert_eq!(
        modrinth::facets(&everything),
        r#"[["project_type:resourcepack"]]"#
    );
    let java = java_instance::Target {
        minecraft: "1.21.1".into(),
        loader: Some("fabric".into()),
    };
    assert_eq!(
        modrinth::facets(&java.query("", Kind::ResourcePack)),
        r#"[["project_type:resourcepack"],["versions:1.21.1"]]"#
    );
    assert_eq!(
        modrinth::facets(&Query::new("", Kind::Shader)),
        r#"[["project_type:shader"],["categories:iris","categories:optifine"]]"#
    );
    assert_eq!(
        modrinth::facets(&Query::new("", Kind::Modpack)),
        r#"[["project_type:modpack"]]"#
    );
    // Mods that run are content the server needs: only mods marked server-required (#18616).
    assert_eq!(
        modrinth::facets(&Query::new("", Kind::Mod)),
        r#"[["project_type:mod"],["versions:26.4.1"],["server_side:required"],["categories:neoforge","categories:fabric","categories:forge","categories:quilt"]]"#
    );
    let mut server = Query::new("", Kind::Mod);
    server.filters.environment = Some(details::Environment::Server);
    assert_eq!(
        modrinth::facets(&server),
        r#"[["project_type:mod"],["versions:26.4.1"],["server_side:required"],["categories:neoforge","categories:fabric","categories:forge","categories:quilt"]]"#
    );
    let mut client = Query::new("", Kind::Mod);
    client.filters.environment = Some(details::Environment::Client);
    assert!(
        modrinth::facets(&client)
            .ends_with(r#"["server_side:required"],["categories:neoforge","categories:fabric","categories:forge","categories:quilt"],["client_side!=unsupported"]]"#),
        "{}",
        modrinth::facets(&client)
    );
    // Show everything: no server facet of its own; the Server filter keeps its own.
    let mut all_server = Query {
        everything: true,
        ..Query::new("", Kind::Mod)
    };
    assert_eq!(
        modrinth::facets(&all_server),
        r#"[["project_type:mod"],["categories:neoforge","categories:fabric","categories:forge","categories:quilt"]]"#
    );
    all_server.filters.environment = Some(details::Environment::Server);
    assert_eq!(
        modrinth::facets(&all_server),
        r#"[["project_type:mod"],["categories:neoforge","categories:fabric","categories:forge","categories:quilt"],["server_side!=unsupported"]]"#
    );
}

#[test]
fn a_hash_names_one_project() {
    let named = |text| SourceId::Modrinth.named(text);
    assert_eq!(named("#pvc-plus"), Some("pvc-plus"));
    assert_eq!(named("  # oKsOeGEg "), Some("oKsOeGEg"));
    for text in ["", "#", " #  ", "pvc-plus", "pvc #plus"] {
        assert_eq!(named(text), None, "{text:?}");
    }
    // The registry has no unlisted projects: `#` is text like any other there.
    assert_eq!(SourceId::Horizon.named("#pvc-plus"), None);
}

#[test]
fn java_mods_are_checked_for_1_21_and_later() {
    assert_eq!(
        support(Kind::Mod, &v(&["1.20.1"]), &v(&["forge"])),
        Support::No("Made for 1.20.1: Horizon ports mods made for 1.21 and later.".into())
    );
    assert!(!support(Kind::Mod, &v(&[GAME]), &v(&["rift"])).installable());
    assert!(matches!(
        support(Kind::Mod, &v(&["1.21.1"]), &v(&["neoforge"])),
        Support::Partial(_)
    ));
    for (version, ok) in [
        ("1.21", true),
        ("1.21.11", true),
        ("26.3", true),
        ("1.20.6", false),
        ("26.1-snapshot-2", false),
        ("", false),
    ] {
        assert_eq!(portable_version(version), ok, "{version}");
    }
    let versions = [
        version("snapshot", &["26.4-snapshot-1"], &["fabric"]),
        version("plugin", &[GAME], &["bukkit"]),
        version("now", &[GAME], &["neoforge"]),
        version("older", &["1.21.1"], &["neoforge"]),
    ];
    assert_eq!(pick(Kind::Mod, &versions, false).unwrap().id, "now");
    assert_eq!(pick(Kind::Mod, &versions[3..], false), None);
    assert_eq!(pick(Kind::Mod, &versions[3..], true).unwrap().id, "older");
}

#[test]
fn modrinth_answers() {
    let hit = json!({
        "project_id": "50dA9Sha", "project_type": "resourcepack", "slug": "fresh-animations",
        "title": "Fresh Animations", "description": "Animated entities.", "author": "FreshLX",
        "downloads": 51404735, "icon_url": "https://cdn.modrinth.com/data/50dA9Sha/icon.webp",
        "license": "LicenseRef-See-Terms", "versions": ["1.21.11", "26.4.1"],
        "categories": ["16x", "minecraft"]
    });
    let p = modrinth::parse_hit(&hit).unwrap();
    assert_eq!(p.id, "50dA9Sha");
    assert_eq!(p.kind, Kind::ResourcePack);
    assert_eq!(p.page, "https://modrinth.com/resourcepack/fresh-animations");
    assert_eq!(p.support(), Support::Works);
    assert_eq!(p.downloads, 51404735);
    // A Java mod is a result, checked before it is offered.
    let jar = json!({"project_id": "AANobbMI", "project_type": "mod", "slug": "sodium",
        "versions": ["26.4.1"], "categories": ["fabric", "optimization"]});
    let sodium = modrinth::parse_hit(&jar).unwrap();
    assert_eq!(sodium.kind, Kind::Mod);
    assert_eq!(sodium.page, "https://modrinth.com/mod/sodium");
    assert!(matches!(sodium.support(), Support::Partial(_)));
    let shader = json!({"project_id": "x", "project_type": "shader", "slug": "p",
        "versions": ["1.21.1"], "categories": ["iris", "optifine"]});
    let shader = modrinth::parse_hit(&shader).unwrap();
    assert_eq!(shader.kind, Kind::Shader);
    assert_eq!(shader.page, "https://modrinth.com/shader/p");
    assert!(matches!(shader.support(), Support::Partial(_)));
    let plugin = json!({"project_id": "x", "project_type": "plugin", "slug": "p"});
    assert!(modrinth::parse_hit(&plugin).is_none());

    let project = json!({
        "id": "HVnmMxH1", "project_type": "resourcepack", "slug": "fresh-animations",
        "title": "Fresh Animations", "description": "d",
        "license": {"id": "LicenseRef-Custom", "name": ""},
        "game_versions": ["26.4.1"], "loaders": ["minecraft"]
    });
    let p = modrinth::parse_project(&project).unwrap();
    assert_eq!(p.kind, Kind::ResourcePack);
    assert_eq!(p.license, "LicenseRef-Custom");
    assert_eq!(p.page, "https://modrinth.com/resourcepack/fresh-animations");
    assert!(p.support().installable());
    let mut project = project;
    project["additional_categories"] = json!(["core-shaders"]);
    assert!(matches!(
        modrinth::parse_project(&project).unwrap().support(),
        Support::Partial(_)
    ));

    let version = json!({
        "id": "tvGVYMD4", "version_number": "1.11.1", "date_published": "2026-10-20T02:23:13Z",
        "game_versions": ["26.2", "26.4.1"], "loaders": ["minecraft"],
        "dependencies": [
            {"project_id": "need", "dependency_type": "required"},
            {"project_id": "maybe", "dependency_type": "optional"},
            {"version_id": "optional-version", "dependency_type": "optional"},
            {"version_id": "x", "project_id": null, "dependency_type": "required"}
        ],
        "files": [
            {"hashes": {"sha512": "AB12", "sha1": "cd34"}, "url": "https://cdn.modrinth.com/data/a/b.zip",
             "filename": "b.zip", "primary": false, "size": 10},
            {"hashes": {"sha512": "ef56", "sha1": "0789"}, "url": "https://cdn.modrinth.com/data/a/c.zip",
             "filename": "c.zip", "primary": true, "size": 20}
        ]
    });
    let ver = modrinth::parse_version(&version).unwrap();
    assert_eq!(ver.required, ["need"]);
    assert!(ver
        .blocked
        .as_deref()
        .unwrap()
        .contains("required dependency without a project ID"));
    assert_eq!(
        ver.optional,
        [
            modrinth::OptionalDependency::Project("maybe".into()),
            modrinth::OptionalDependency::Version("optional-version".into()),
        ]
    );
    assert!(pick(Kind::ResourcePack, std::slice::from_ref(&ver), true).is_none());
    assert_eq!(ver.files[0].sha512.as_deref(), Some("ab12"));
    let file = ver.file().unwrap();
    assert_eq!(file.name, "c.zip");
    assert_eq!(file.checksum(), Some(("SHA-512", "ef56")));
}

#[test]
fn curseforge_stays_off_without_a_key() {
    assert_eq!(curseforge::key(None, None), None);
    assert_eq!(curseforge::key(Some("  ".into()), None), None);
    assert_eq!(curseforge::key(None, Some("")), None);
    assert_eq!(
        curseforge::key(None, Some("built")).as_deref(),
        Some("built")
    );
    assert_eq!(
        curseforge::key(Some("env ".into()), Some("built")).as_deref(),
        Some("env")
    );
}

#[test]
fn curseforge_answers() {
    let q = Query::new("faithful", Kind::ResourcePack);
    let url = curseforge::search_url(&q);
    assert!(url.contains("gameId=432&classId=12&"), "{url}");
    assert!(
        url.contains("&gameVersion=26.4") && url.ends_with("&searchFilter=faithful"),
        "{url}"
    );

    let m = json!({
        "id": 238222, "classId": 6, "slug": "jei", "name": "Just Enough Items",
        "summary": "s", "authors": [{"name": "mezz"}], "downloadCount": 1.5e7,
        "links": {"websiteUrl": "https://www.curseforge.com/minecraft/mc-mods/jei"},
        "logo": {"thumbnailUrl": "https://media.forgecdn.net/avatars/thumbnails/x.png"},
        "latestFilesIndexes": [{"gameVersion": "1.21.1"}, {"gameVersion": "NeoForge"}]
    });
    let p = curseforge::parse_mod(&m).unwrap();
    assert_eq!(
        (p.source, p.id.as_str(), p.kind),
        (SourceId::CurseForge, "238222", Kind::Mod)
    );
    assert_eq!(p.game_versions, ["1.21.1"]);
    assert_eq!(p.loaders, ["neoforge"]);
    assert_eq!(p.author, "mezz");
    assert!(p.support().installable());
    // Shader packs (class 6552) are not offered.
    assert!(curseforge::parse_mod(&json!({"id": 1, "classId": 6552})).is_none());
    assert_eq!(
        curseforge::parse_mod(&json!({"id": 1, "classId": 6})).map(|p| p.kind),
        Some(Kind::Mod)
    );
    assert!(curseforge::parse_mod(&json!({"id": 1, "classId": 17})).is_none());

    let file = json!({
        "id": 5000, "displayName": "JEI 19", "fileName": "jei-19.jar", "fileLength": 300,
        "fileDate": "2026-01-01T00:00:00Z", "downloadUrl": "https://edge.forgecdn.net/files/5/0/jei-19.jar",
        "gameVersions": ["1.21.1", "NeoForge"],
        "hashes": [{"value": "D41D8CD9", "algo": 2}, {"value": "DA39A3EE", "algo": 1}],
        "dependencies": [{"modId": 7, "relationType": 3}, {"modId": 8, "relationType": 2}]
    });
    let ver = curseforge::parse_file(&file).unwrap();
    assert_eq!(ver.required, ["7"]);
    assert_eq!(ver.loaders, ["neoforge"]);
    assert_eq!(ver.file().unwrap().checksum(), Some(("SHA-1", "da39a3ee")));
    assert!(ver.blocked.is_none());
    let mut closed = file.clone();
    closed["downloadUrl"] = serde_json::Value::Null;
    let ver = curseforge::parse_file(&closed).unwrap();
    assert!(ver.files.is_empty() && ver.blocked.is_some());
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-browser-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn file_for(body: &[u8], sha512: bool) -> FileRef {
    FileRef {
        url: "https://cdn.modrinth.com/data/a/versions/b/pack.zip".into(),
        name: "pack.zip".into(),
        size: body.len() as u64,
        sha512: sha512.then(|| hex(&sha2::Sha512::digest(body))),
        sha256: None,
        sha1: (!sha512).then(|| hex(&sha1::Sha1::digest(body))),
        primary: true,
    }
}

#[test]
fn a_download_is_kept_only_when_its_checksum_matches() {
    let dir = scratch("save");
    let body = b"a resource pack";
    for strong in [true, false] {
        let file = file_for(body, strong);
        let path = download::save(&file, &body[..], &dir, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), body);
        std::fs::remove_file(path).unwrap();
    }
    // Another file than the one listed: refused, and nothing is left behind.
    let file = file_for(body, true);
    let other = b"a resource paCk";
    let e = download::save(&file, &other[..], &dir, &|_| {}).unwrap_err();
    assert!(e.contains("SHA-512 checksum doesn't match"), "{e}");
    let short = download::save(&file, &body[..4], &dir, &|_| {}).unwrap_err();
    assert!(short.starts_with("Got 4 bytes"), "{short}");
    let long = download::save(&file, &b"a resource pack and more"[..], &dir, &|_| {}).unwrap_err();
    assert!(long.contains("larger"), "{long}");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_download_keeps_only_its_own_checked_bytes_while_another_of_its_name_runs() {
    // A source whose first read runs a whole other download of the same name into the same
    // folder, as two installs at once do.
    struct Interleaved<'a> {
        body: &'a [u8],
        other: Option<Box<dyn FnOnce() + 'a>>,
    }
    impl std::io::Read for Interleaved<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if let Some(other) = self.other.take() {
                other();
            }
            let n = self.body.len().min(buf.len());
            buf[..n].copy_from_slice(&self.body[..n]);
            self.body = &self.body[n..];
            Ok(n)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let (first, second): (&[u8], &[u8]) = (b"the first version", b"another version");
    let reader = Interleaved {
        body: first,
        other: Some(Box::new(|| {
            let path = download::save(&file_for(second, true), second, dir.path(), &|_| {});
            assert_eq!(std::fs::read(path.unwrap()).unwrap(), second);
        })),
    };
    let path = download::save(&file_for(first, true), reader, dir.path(), &|_| {}).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), first);
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["pack.zip"]);
}

#[test]
fn downloads_refused_before_any_byte() {
    let body = b"x";
    let mut file = file_for(body, true);
    file.url = "https://example.com/pack.zip".into();
    assert!(download::refuse(&file).unwrap().contains("file servers"));
    // A mod's own repository's release asset, which the registry's index lists with its SHA-256.
    let mut file = file_for(body, true);
    file.url = "https://github.com/acme/zoom/releases/download/v1.0.0/zoom-1.0.0.hmod".into();
    assert_eq!(download::refuse(&file), None);
    for bad in [
        "http://github.com/acme/zoom/releases/download/v1/z.hmod",
        "https://github.com/acme/zoom/archive/main.zip",
        "https://github.com/acme/zoom/releases/download/v1/../z.hmod",
        "https://github.com/acme/zoom/releases/download/v1/z.hmod?x=1",
        "https://github.com.evil.example/a/b/releases/download/v1/z.hmod",
        "https://github.com/acme/zoom/releases/download/v1/a/z.hmod",
    ] {
        let mut file = file_for(body, true);
        file.url = bad.into();
        assert!(download::refuse(&file).is_some(), "{bad}");
    }
    let mut file = file_for(body, true);
    file.url = "http://cdn.modrinth.com/data/a/pack.zip".into();
    assert!(download::refuse(&file).is_some());
    let mut file = file_for(body, true);
    file.name = "../../options.txt".into();
    assert!(download::refuse(&file).unwrap().contains("plain file name"));
    let mut file = file_for(body, true);
    file.sha512 = None;
    assert!(download::refuse(&file).unwrap().contains("no checksum"));
    let mut file = file_for(body, false);
    file.url = "https://edge.forgecdn.net/files/1/2/pack.zip".into();
    assert_eq!(download::refuse(&file), None);
}

/// Against the real Modrinth: `cargo test --lib browser::tests::live -- --ignored`.
#[test]
#[ignore = "needs the network"]
fn live_modrinth_search_pick_and_download() {
    let source = modrinth::Modrinth;
    for kind in Kind::ALL {
        let found = source.search(&Query::new("", kind)).unwrap();
        assert!(!found.is_empty(), "{kind:?}");
        assert!(found
            .iter()
            .all(|p| p.kind == kind && p.support().installable()));
    }
    let packs = source
        .search(&Query::new("fresh animations", Kind::ResourcePack))
        .unwrap();
    let p = packs.iter().find(|p| p.slug == "fresh-animations").unwrap();
    assert_eq!(p.support(), Support::Works);
    let versions = source.versions(p).unwrap();
    let chosen = pick(p.kind, &versions, false).unwrap();
    assert!(chosen.game_versions.iter().any(|g| g == GAME));
    let dir = scratch("live");
    let path = download::fetch(chosen.file().unwrap(), &dir, &|_| {}).unwrap();
    assert!(path.is_file());
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(source.project(&p.id).unwrap().slug, p.slug);
}

#[test]
fn curseforge_is_unavailable_and_never_searched() {
    let ids: Vec<SourceId> = sources().iter().map(|s| s.id()).collect();
    assert_eq!(ids, [SourceId::Modrinth, SourceId::Horizon]);
    assert!(source(SourceId::CurseForge).is_none());
}

#[test]
fn a_curseforge_page_that_is_not_https_is_dropped() {
    let page = |url: &str| {
        curseforge::parse_mod(&json!({
            "id": 1, "classId": 6, "links": {"websiteUrl": url}
        }))
        .unwrap()
        .page
    };
    assert_eq!(
        page("https://www.curseforge.com/x"),
        "https://www.curseforge.com/x"
    );
    for bad in [
        "file:///etc/hosts",
        "smb://host/share",
        "http://x.y",
        "custom://run",
    ] {
        assert_eq!(page(bad), "", "{bad}");
    }
}
