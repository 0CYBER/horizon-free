use super::*;
use crate::browser::{download, modrinth, FileRef, SourceId};
use sha2::Digest;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// A source in memory: projects, their versions (newest first), and the bytes each URL serves.
#[derive(Default)]
struct Fake {
    projects: HashMap<String, Project>,
    versions: HashMap<String, Vec<Version>>,
    bytes: HashMap<String, Vec<u8>>,
}

impl Source for Fake {
    fn id(&self) -> SourceId {
        SourceId::Modrinth
    }
    fn search(&self, _: &Query) -> Result<Vec<Project>, String> {
        Ok(self.projects.values().cloned().collect())
    }
    fn project(&self, id: &str) -> Result<Project, String> {
        self.projects
            .get(id)
            .cloned()
            .ok_or_else(|| "not found".into())
    }
    fn versions(&self, p: &Project) -> Result<Vec<Version>, String> {
        Ok(self.versions.get(&p.id).cloned().unwrap_or_default())
    }
    fn fetch(
        &self,
        file: &FileRef,
        folder: &Path,
        progress: &dyn Fn(f32),
    ) -> Result<PathBuf, String> {
        download::save(file, &self.bytes[&file.url][..], folder, progress)
    }
}

impl Fake {
    /// A new newest version of `id` (a project added on first use).
    fn release(
        &mut self,
        id: &str,
        kind: Kind,
        number: &str,
        games: &[&str],
        loaders: &[&str],
        needs: &[&str],
    ) {
        self.projects.entry(id.into()).or_insert_with(|| Project {
            source: SourceId::Modrinth,
            id: id.into(),
            slug: format!("{id}-slug"),
            title: id.into(),
            summary: String::new(),
            author: String::new(),
            downloads: 0,
            page: String::new(),
            icon: None,
            license: String::new(),
            kind,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            built_for: None,
            blocked: None,
        });
        let body = format!("{id} {number}").into_bytes();
        let url = format!("https://cdn.modrinth.com/data/{id}/versions/{number}/{id}-{number}.jar");
        let file = FileRef {
            url: url.clone(),
            name: format!("{id}-{number}.jar"),
            size: body.len() as u64,
            sha512: Some(
                sha2::Sha512::digest(&body)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ),
            sha256: None,
            sha1: None,
            primary: true,
        };
        let strings = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        self.bytes.insert(url, body);
        self.versions.entry(id.into()).or_default().insert(
            0,
            Version {
                id: format!("{id}@{number}"),
                number: number.into(),
                published: String::new(),
                game_versions: strings(games),
                loaders: strings(loaders),
                files: vec![file],
                required: strings(needs),
                optional: Vec::new(),
                dependencies: Vec::new(),
                pinned: Vec::new(),
                blocked: None,
            },
        );
    }
}

fn target(minecraft: &str, loader: Option<&str>) -> Target {
    Target {
        minecraft: minecraft.into(),
        loader: loader.map(Into::into),
    }
}

fn home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "horizon-java-instance-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

const NONE: &dyn Fn(&str, f32) = &|_, _| {};

fn fabric_jar(metadata: &str) -> Vec<u8> {
    fabric_bundle(metadata, None)
}

fn fabric_bundle(metadata: &str, nested: Option<&[u8]>) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(metadata.as_bytes()).unwrap();
    if let Some(bytes) = nested {
        zip.start_file("nested.jar", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

impl Fake {
    fn fabric(&mut self, project: &str, number: &str, needs: &[&str], metadata: &str) {
        self.release(project, Kind::Mod, number, &["1.21.1"], &["fabric"], needs);
        let body = fabric_jar(metadata);
        let file = &mut self.versions.get_mut(project).unwrap()[0].files[0];
        file.size = body.len() as u64;
        file.sha512 = Some(format!("{:x}", sha2::Sha512::digest(&body)));
        self.bytes.insert(file.url.clone(), body);
    }
}

#[test]
fn fabric_batch_can_reuse_a_filename_released_by_a_dependency_update() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let t = target("1.21.1", Some("fabric"));
    let mut fake = Fake::default();
    fake.release("lib", Kind::Mod, "1", &["1.21.1"], &["fabric"], &[]);
    install(&fake, &t, &fake.project("lib").unwrap(), home, NONE).unwrap();
    fake.release("lib", Kind::Mod, "2", &["1.21.1"], &["fabric"], &[]);
    fake.release("addon", Kind::Mod, "1", &["1.21.1"], &["fabric"], &["lib"]);
    fake.versions.get_mut("addon").unwrap()[0].files[0].name = "lib-1.jar".into();
    install(&fake, &t, &fake.project("addon").unwrap(), home, NONE).unwrap();
    assert_eq!(fs::read(home.join("mods/lib-1.jar")).unwrap(), b"addon 1");
    assert_eq!(fs::read(home.join("mods/lib-2.jar")).unwrap(), b"lib 2");
}

#[test]
fn fabric_defers_to_loader_for_alternative_providers_and_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::create_dir(home.join("mods")).unwrap();
    fs::write(
        home.join("mods/lib.jar"),
        fabric_jar(r#"{"id":"lib","version":"1"}"#),
    )
    .unwrap();
    let addon = home.join("download");
    let changes = [installed::FileChange {
        old: None,
        new: Some(("mods/addon.jar", &addon)),
        directory: false,
    }];
    let metadata =
        r#"{"id":"addon","version":"1","depends":{"lib":">=2"},"jars":[{"file":"nested.jar"}]}"#;
    for bundled in [
        r#"{"id":"lib","version":"2"}"#,
        r#"{"id":"compat","version":"2","provides":["lib"]}"#,
    ] {
        fs::write(&addon, fabric_bundle(metadata, Some(&fabric_jar(bundled)))).unwrap();
        check_dependencies(home, &changes).unwrap();
    }
    let unrelated = fabric_jar(r#"{"id":"other","version":"2"}"#);
    fs::write(&addon, fabric_bundle(metadata, Some(&unrelated))).unwrap();
    assert!(check_dependencies(home, &changes)
        .unwrap_err()
        .contains("lib >=2"));
    fs::create_dir(home.join("config")).unwrap();
    fs::write(
        home.join("config/fabric_loader_dependencies.json"),
        r#"{"version":1,"overrides":{"addon":{"depends":{}}}}"#,
    )
    .unwrap();
    check_dependencies(home, &changes).unwrap();
}

#[test]
fn a_fabric_pin_conflict_rejects_the_whole_install_before_replacing_jars() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let t = target("1.21.1", Some("fabric"));
    let mut fake = Fake::default();
    fake.fabric(
        "base",
        "13",
        &[],
        r#"{"id":"sodium","version":"0.8.13+mc1.21.1"}"#,
    );
    fake.fabric("iris", "1", &[], r#"{"id":"iris","version":"1"}"#);
    fake.versions.get_mut("iris").unwrap()[0].pinned = vec![("base".into(), "base@13".into())];
    install(&fake, &t, &fake.project("iris").unwrap(), home, NONE).unwrap();
    let before = fs::read(home.join(installed::MANIFEST)).unwrap();
    fake.fabric("other", "1", &[], r#"{"id":"other","version":"1"}"#);
    fake.fabric(
        "base",
        "15",
        &[],
        r#"{"id":"sodium","version":"0.8.15+mc1.21.1"}"#,
    );
    fake.fabric(
        "extra",
        "1",
        &["other", "base"],
        r#"{
        "id":"sodium-extra","version":"0.9.7","depends":{"sodium":"0.8.15+mc1.21.1"}
    }"#,
    );
    let addon = fake.project("extra").unwrap();
    let error = install(&fake, &t, &addon, home, NONE).unwrap_err();
    for part in ["sodium-extra", "sodium 0.8.15", "0.8.13"] {
        assert!(error.contains(part), "{error}");
    }
    assert_eq!(fs::read(home.join(installed::MANIFEST)).unwrap(), before);
    assert!(!home.join("mods/other-1.jar").exists());
    assert!(!home.join("mods/extra-1.jar").exists());
    assert!(home.join("mods/base-13.jar").is_file());

    remove(home, "iris").unwrap();
    install(&fake, &t, &addon, home, NONE).unwrap();
    assert!(!home.join("mods/base-13.jar").exists());
    assert!(home.join("mods/base-15.jar").is_file());
    assert!(home.join("mods/extra-1.jar").is_file());
}

#[test]
fn fabric_updates_respect_enabled_manual_mods_and_alternative_ranges() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    fs::create_dir(home.join("mods")).unwrap();
    let jar = home.join("mods/manual.jar");
    fs::write(
        &jar,
        fabric_jar(
            r#"{
        "id":"manual","version":"1","depends":{"lib":["1.x",">=2.1 <3"]}
    }"#,
        ),
    )
    .unwrap();
    let t = target("1.21.1", Some("fabric"));
    let mut fake = Fake::default();
    fake.fabric("lib", "2", &[], r#"{"id":"lib","version":"2.2.0"}"#);
    let lib = fake.project("lib").unwrap();
    install(&fake, &t, &lib, home, NONE).unwrap();
    fake.fabric("lib", "3", &[], r#"{"id":"lib","version":"3.0.0"}"#);
    let error = install(&fake, &t, &lib, home, NONE).unwrap_err();
    assert!(error.contains("manual"), "{error}");
    assert!(home.join("mods/lib-2.jar").exists());
    fs::rename(jar, home.join("mods/manual.jar.disabled")).unwrap();
    install(&fake, &t, &lib, home, NONE).unwrap();
    assert!(home.join("mods/lib-3.jar").exists());
}

#[test]
fn picks_the_newest_file_for_the_version_and_loader() {
    let mut fake = Fake::default();
    fake.release("sodium", Kind::Mod, "1", &["1.21.1"], &["fabric"], &[]);
    fake.release("sodium", Kind::Mod, "2", &["1.21.1"], &["quilt"], &[]);
    fake.release("sodium", Kind::Mod, "3", &["1.21.1"], &["fabric"], &[]);
    fake.release(
        "sodium",
        Kind::Mod,
        "4",
        &["1.21.4"],
        &["fabric", "quilt"],
        &[],
    );
    let versions = &fake.versions["sodium"];
    let pick = |t: Target| t.pick(Kind::Mod, versions).map(|v| v.number.clone());

    assert_eq!(pick(target("1.21.1", Some("fabric"))).as_deref(), Some("3"));
    // Quilt's own file first, else a Fabric one.
    assert_eq!(pick(target("1.21.1", Some("quilt"))).as_deref(), Some("2"));
    fake.versions
        .get_mut("sodium")
        .unwrap()
        .retain(|v| v.number != "2");
    let versions = &fake.versions["sodium"];
    assert_eq!(
        target("1.21.1", Some("quilt"))
            .pick(Kind::Mod, versions)
            .unwrap()
            .number,
        "3"
    );
    assert!(target("1.21.1", Some("neoforge"))
        .pick(Kind::Mod, versions)
        .is_none());
    assert!(target("1.20.1", Some("fabric"))
        .pick(Kind::Mod, versions)
        .is_none());
    assert!(target("1.21.1", None).pick(Kind::Mod, versions).is_none());

    let mut packs = Fake::default();
    packs.release(
        "faithful",
        Kind::ResourcePack,
        "1",
        &["1.21.1"],
        &["minecraft"],
        &[],
    );
    let versions = &packs.versions["faithful"];
    assert!(target("1.21.1", None)
        .pick(Kind::ResourcePack, versions)
        .is_some());
    assert!(target("1.21.4", None)
        .pick(Kind::ResourcePack, versions)
        .is_none());
}

#[test]
fn searches_for_what_runs_in_the_instance() {
    let t = target("1.20.1", Some("quilt"));
    assert_eq!(
        modrinth::facets(&t.query("map", Kind::Mod)),
        r#"[["project_type:mod"],["versions:1.20.1"],["categories:quilt","categories:fabric"]]"#
    );
    assert_eq!(
        modrinth::facets(&t.query("", Kind::ResourcePack)),
        r#"[["project_type:resourcepack"],["versions:1.20.1"]]"#
    );
    assert_eq!(
        modrinth::facets(&target("1.21.1", Some("neoforge")).query("", Kind::Mod)),
        r#"[["project_type:mod"],["versions:1.21.1"],["categories:neoforge"]]"#
    );
}

#[test]
fn installs_jars_with_dependencies_then_updates_and_removes() {
    let home = home("cycle");
    let t = target("1.21.1", Some("fabric"));
    let mut fake = Fake::default();
    fake.release("fabric-api", Kind::Mod, "1", &["1.21.1"], &["fabric"], &[]);
    fake.release(
        "lib",
        Kind::Mod,
        "1",
        &["1.21.1"],
        &["fabric"],
        &["fabric-api"],
    );
    fake.release(
        "map",
        Kind::Mod,
        "1",
        &["1.21.1"],
        &["fabric"],
        &["lib", "fabric-api"],
    );
    let map = fake.project("map").unwrap();

    let steps = plan(&fake, &t, &map).unwrap();
    let names: Vec<_> = steps
        .iter()
        .map(|s| (s.project.id.as_str(), s.dependency))
        .collect();
    assert_eq!(names, [("fabric-api", true), ("lib", true), ("map", false)]);

    let done = install(&fake, &t, &map, &home, NONE).unwrap();
    assert_eq!(done.len(), 3);
    assert_eq!(fs::read(home.join("mods/map-1.jar")).unwrap(), b"map 1");
    assert!(home.join("mods/fabric-api-1.jar").is_file());
    assert_eq!(Installed::load(&home).unwrap().entries.len(), 3);

    fake.release("map", Kind::Mod, "2", &["1.21.1"], &["fabric"], &["lib"]);
    let entry = Installed::load(&home)
        .unwrap()
        .lookup("map")
        .cloned()
        .unwrap();
    assert_eq!(
        update_for(&fake, &t, &home, &entry)
            .unwrap()
            .unwrap()
            .number,
        "2"
    );
    // Turned off, the mod is kept as `.jar.disabled`, which the loaders skip.
    set_on(&home, &entry, false).unwrap();
    assert!(!is_on(&home, &entry));
    assert!(
        home.join("mods/map-1.jar.disabled").is_file() && !home.join("mods/map-1.jar").exists()
    );
    set_on(&home, &entry, false).unwrap();
    // It stays off through an update, and the old file goes.
    install(&fake, &t, &map, &home, NONE).unwrap();
    assert!(
        !home.join("mods/map-1.jar").exists() && !home.join("mods/map-1.jar.disabled").exists()
    );
    assert!(
        home.join("mods/map-2.jar.disabled").is_file() && !home.join("mods/map-2.jar").exists()
    );
    let entry = Installed::load(&home)
        .unwrap()
        .lookup("map")
        .cloned()
        .unwrap();
    assert!(!is_on(&home, &entry));
    assert!(update_for(&fake, &t, &home, &entry).unwrap().is_none());
    install(&fake, &t, &map, &home, NONE).unwrap();
    assert!(!is_on(&home, &entry));
    set_on(&home, &entry, true).unwrap();
    assert!(is_on(&home, &entry) && home.join("mods/map-2.jar").is_file());
    set_on(&home, &entry, false).unwrap();

    remove(&home, "map-slug").unwrap();
    assert!(
        !home.join("mods/map-2.jar").exists() && !home.join("mods/map-2.jar.disabled").exists()
    );
    assert!(Installed::load(&home).unwrap().lookup("map").is_none());
    assert!(home.join("mods/lib-1.jar").is_file());
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn a_newer_fabric_file_does_not_make_a_preferred_quilt_release_look_held() {
    let home = home("quilt-pin");
    let t = target("1.21.1", Some("quilt"));
    let mut fake = Fake::default();
    fake.release("lib", Kind::Mod, "2", &["1.21.1"], &["quilt"], &[]);
    fake.release("lib", Kind::Mod, "3", &["1.21.1"], &["fabric"], &[]);
    fake.release("app", Kind::Mod, "1", &["1.21.1"], &["quilt"], &[]);
    fake.versions.get_mut("app").unwrap()[0].pinned = vec![("lib".into(), "lib@2".into())];
    install(&fake, &t, &fake.project("app").unwrap(), &home, NONE).unwrap();
    let installed = Installed::load(&home).unwrap();
    let lib = installed.lookup("lib").unwrap();
    assert!(offer_for(&fake, &t, &home, lib).unwrap().is_none());
    let _ = fs::remove_dir_all(&home);
}

fn disabled_iris() -> (tempfile::TempDir, Fake, Target, Entry, Entry) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let t = target("1.21.1", Some("fabric"));
    let mut fake = Fake::default();
    for version in ["0.8.13", "0.8.14", "0.8.15"] {
        fake.release("Sodium", Kind::Mod, version, &["1.21.1"], &["fabric"], &[]);
    }
    fake.release("Iris", Kind::Mod, "1", &["1.21.1"], &["fabric"], &[]);
    fake.versions.get_mut("Iris").unwrap()[0].pinned =
        vec![("Sodium".into(), "Sodium@0.8.13".into())];
    let iris = fake.project("Iris").unwrap();
    let mut done = install(&fake, &t, &iris, home, NONE).unwrap();
    let iris = done.pop().unwrap();
    set_on(home, &iris, false).unwrap();
    // The next Iris release adds a dependency and changes its Sodium pin.
    fake.release("lib", Kind::Mod, "1", &["1.21.1"], &["fabric"], &[]);
    fake.release("Iris", Kind::Mod, "2", &["1.21.1"], &["fabric"], &["lib"]);
    fake.versions.get_mut("Iris").unwrap()[0].pinned =
        vec![("Sodium".into(), "Sodium@0.8.14".into())];
    (dir, fake, t, iris, done.pop().unwrap())
}

#[test]
fn a_disabled_mod_releases_the_update_and_its_held_label() {
    let (dir, fake, t, iris, sodium) = disabled_iris();
    let home = dir.path();
    let offer = || offer_for(&fake, &t, home, &sodium).unwrap().unwrap();
    assert_eq!(offer().held_label(), None);
    assert_eq!(offer().number, "0.8.15");

    set_on(home, &sodium, false).unwrap();
    assert_eq!(
        set_on(home, &iris, true).unwrap().as_deref(),
        Some("Iris needs Sodium, which is off or missing.")
    );
    set_on(home, &iris, false).unwrap();
    set_on(home, &sodium, true).unwrap();

    // Neither name, then both: only a loadable jar holds the pin.
    let jar = home.join(&iris.file);
    let disabled = home.join(format!("{}.disabled", iris.file));
    fs::remove_file(&disabled).unwrap();
    assert_eq!(offer().number, "0.8.15");
    fs::write(&jar, b"active").unwrap();
    fs::write(&disabled, b"off").unwrap();
    assert_eq!(
        offer().held_label().as_deref(),
        Some("Held at 0.8.13 by Iris")
    );
    assert!(remove(home, "Iris").is_err());
    assert_eq!(fs::read(jar).unwrap(), b"active");
    assert_eq!(fs::read(disabled).unwrap(), b"off");
}

#[test]
fn a_disabled_mod_skips_its_dependencies_until_enabled_again() {
    let (dir, fake, t, _, _) = disabled_iris();
    let home = dir.path();
    let sodium = fake.project("Sodium").unwrap();
    let newer = install(&fake, &t, &sodium, home, NONE).unwrap().remove(0);
    assert_eq!(newer.number, "0.8.15");
    install(&fake, &t, &fake.project("Iris").unwrap(), home, NONE).unwrap();
    assert!(home.join("mods/Iris-2.jar.disabled").is_file());
    assert!(!home.join("mods/lib-1.jar").exists());
    assert!(home.join("mods/Sodium-0.8.15.jar").is_file());
    let list = Installed::load(home).unwrap();
    let iris = list.lookup("Iris").unwrap();
    let warning = set_on(home, iris, true).unwrap().unwrap();
    assert_eq!(
        warning,
        "The launcher didn't install all the mods Iris needs. Check your mods folder.\n\
         Iris needs a different version of Sodium. 0.8.15 is installed."
    );
    let offer = offer_for(&fake, &t, home, &newer).unwrap().unwrap();
    assert_eq!(offer.label(), "Update to 0.8.14");
    install(&fake, &t, &sodium, home, NONE).unwrap();
    assert!(home.join("mods/Sodium-0.8.14.jar").is_file());
}

#[test]
fn a_shared_dependency_follows_its_pins_even_if_the_disabled_mod_comes_first() {
    let (dir, mut fake, t, _, _) = disabled_iris();
    let home = dir.path();
    fake.release("Sodium", Kind::Mod, "0.8.16", &["1.21.1"], &["fabric"], &[]);
    fake.versions.get_mut("lib").unwrap()[0].pinned =
        vec![("Sodium".into(), "Sodium@0.8.15".into())];
    let needs = ["Iris", "lib"];
    fake.release("A", Kind::Mod, "1", &["1.21.1"], &["fabric"], &needs);
    install(&fake, &t, &fake.project("A").unwrap(), home, NONE).unwrap();
    assert!(home.join("mods/Sodium-0.8.15.jar").is_file());
}

#[test]
fn resource_packs_still_hold_pins() {
    let (dir, mut fake, t, _, sodium) = disabled_iris();
    let home = dir.path();
    let pack = Kind::ResourcePack;
    fake.release("pack", pack, "1", &["1.21.1"], &["minecraft"], &[]);
    fake.versions.get_mut("pack").unwrap()[0].pinned =
        vec![("Sodium".into(), sodium.version.clone())];
    install(&fake, &t, &fake.project("pack").unwrap(), home, NONE).unwrap();
    assert!(update_for(&fake, &t, home, &sodium).unwrap().is_none());
}

/// Iris pins one Sodium version (#25546): that one is installed, kept when it is there already,
/// and put back over a newer one.
#[test]
fn installs_the_version_a_dependency_is_pinned_to() {
    let home = home("pinned");
    let t = target("26.4.1", Some("fabric"));
    let mut fake = Fake::default();
    fake.release("sodium", Kind::Mod, "0.9.4", &["26.4.1"], &["fabric"], &[]);
    fake.release("sodium", Kind::Mod, "0.9.5", &["26.4.1"], &["fabric"], &[]);
    fake.release("iris", Kind::Mod, "1.12.5", &["26.4.1"], &["fabric"], &[]);
    fake.versions.get_mut("iris").unwrap()[0].pinned =
        vec![("sodium".into(), "sodium@0.9.4".into())];
    let (iris, sodium) = (
        fake.project("iris").unwrap(),
        fake.project("sodium").unwrap(),
    );

    install(&fake, &t, &sodium, &home, NONE).unwrap();
    assert!(home.join("mods/sodium-0.9.5.jar").is_file());
    install(&fake, &t, &iris, &home, NONE).unwrap();
    assert!(home.join("mods/iris-1.12.5.jar").is_file());
    assert!(home.join("mods/sodium-0.9.4.jar").is_file());
    assert!(!home.join("mods/sodium-0.9.5.jar").exists());
    // Already at the pinned version: nothing to replace.
    let done = install(&fake, &t, &iris, &home, NONE).unwrap();
    assert_eq!(done.len(), 2);
    assert_eq!(
        fs::read(home.join("mods/sodium-0.9.4.jar")).unwrap(),
        b"sodium 0.9.4"
    );
    let entry = |id: &str| Installed::load(&home).unwrap().lookup(id).cloned().unwrap();
    assert_eq!(entry("iris").required_deps, ["sodium"]);

    // Iris's pin holds once installed: a mod that takes any Sodium, Sodium installed again or
    // its update, all keep 0.9.4.
    fake.release(
        "addon",
        Kind::Mod,
        "1",
        &["26.4.1"],
        &["fabric"],
        &["sodium"],
    );
    install(&fake, &t, &fake.project("addon").unwrap(), &home, NONE).unwrap();
    install(&fake, &t, &sodium, &home, NONE).unwrap();
    assert_eq!(entry("sodium").version, "sodium@0.9.4");
    assert!(update_for(&fake, &t, &home, &entry("sodium"))
        .unwrap()
        .is_none());
    let offer = |source: &Fake| offer_for(source, &t, &home, &entry("sodium")).unwrap();
    assert_eq!(
        offer(&fake).unwrap().held_label().as_deref(),
        Some("Held at 0.9.4 by iris")
    );
    fake.versions.get_mut("sodium").unwrap()[0].loaders = vec!["forge".into()];
    assert!(offer(&fake).is_none());
    fake.versions.get_mut("sodium").unwrap()[0].loaders = vec!["fabric".into()];
    // Without Iris, Sodium updates again.
    remove(&home, "iris").unwrap();
    let newer = update_for(&fake, &t, &home, &entry("sodium")).unwrap();
    assert_eq!(newer.unwrap().id, "sodium@0.9.5");

    // A pin to a version the source doesn't list, or one that doesn't run here, is refused.
    fake.versions.get_mut("iris").unwrap()[0].pinned =
        vec![("sodium".into(), "sodium@gone".into())];
    let err = plan(&fake, &t, &iris).unwrap_err();
    assert!(
        err.contains("version sodium@gone") && err.contains("doesn't list"),
        "{err}"
    );
    let err = plan(&fake, &target("26.3", Some("fabric")), &iris).unwrap_err();
    assert!(err.contains("iris has no version"), "{err}");
    fake.release("sodium", Kind::Mod, "0.9.0", &["26.3"], &["fabric"], &[]);
    fake.versions.get_mut("iris").unwrap()[0].pinned =
        vec![("sodium".into(), "sodium@0.9.0".into())];
    let err = plan(&fake, &t, &iris).unwrap_err();
    assert!(
        err.contains("doesn't run on Minecraft 26.4.1 with fabric"),
        "{err}"
    );
    let _ = fs::remove_dir_all(&home);
}

/// A pin deep in the tree counts for all of it, whichever branch is planned first; two pins
/// that disagree, also with a mod whose dependencies are being planned, are refused.
#[test]
fn settles_pins_across_the_dependency_tree() {
    let t = target("26.4.1", Some("fabric"));
    let mut fake = Fake::default();
    let mut mod_ = |id: &str, needs: &[&str]| {
        fake.release(id, Kind::Mod, "1", &["26.4.1"], &["fabric"], needs);
    };
    mod_("free", &["sodium"]);
    mod_("strict", &[]);
    mod_("app", &["free", "strict"]);
    fake.release("sodium", Kind::Mod, "0.9.4", &["26.4.1"], &["fabric"], &[]);
    fake.release("sodium", Kind::Mod, "0.9.5", &["26.4.1"], &["fabric"], &[]);
    let pin = |fake: &mut Fake, id: &str, pins: &[(&str, &str)]| {
        fake.versions.get_mut(id).unwrap()[0].pinned = pins
            .iter()
            .map(|(p, v)| (p.to_string(), v.to_string()))
            .collect();
    };
    pin(&mut fake, "strict", &[("sodium", "sodium@0.9.4")]);
    let app = fake.project("app").unwrap();

    let steps = plan(&fake, &t, &app).unwrap();
    let sodium = steps.iter().find(|s| s.project.id == "sodium").unwrap();
    assert_eq!(sodium.version.id, "sodium@0.9.4");
    assert_eq!(steps.len(), 4);

    pin(&mut fake, "free", &[("sodium", "sodium@0.9.5")]);
    let err = plan(&fake, &t, &app).unwrap_err();
    assert!(
        err.contains("sodium@0.9.5 by free") && err.contains("sodium@0.9.4 by strict"),
        "{err}"
    );

    // `app` pins `strict` 2, which pins Sodium 0.9.4, which pins `strict` back at 1: refused
    // while `strict`'s own dependencies are being planned.
    pin(&mut fake, "free", &[]);
    fake.release("strict", Kind::Mod, "2", &["26.4.1"], &["fabric"], &[]);
    pin(&mut fake, "strict", &[("sodium", "sodium@0.9.4")]);
    pin(&mut fake, "app", &[("strict", "strict@2")]);
    let sodium_094 = fake.versions.get_mut("sodium").unwrap().iter_mut();
    sodium_094
        .filter(|v| v.id == "sodium@0.9.4")
        .for_each(|v| v.pinned = vec![("strict".into(), "strict@1".into())]);
    let err = plan(&fake, &t, &app).unwrap_err();
    assert!(
        err.contains(
            "strict is needed at two different versions: strict@2 by app and strict@1 by sodium"
        ),
        "{err}"
    );

    // Picked freely, `strict` 2 needs Sodium 0.9.4, which pins `strict` 1: refused, not
    // swapped for `strict` 1 (which wouldn't need Sodium).
    let strict = fake.project("strict").unwrap();
    let err = plan(&fake, &t, &strict).unwrap_err();
    assert_eq!(
        err,
        "strict strict@2 needs sodium, which needs version strict@1 of strict instead."
    );
}

#[test]
fn refuses_what_the_instance_cannot_run() {
    let home = home("refuse");
    let mut fake = Fake::default();
    fake.release("forge-lib", Kind::Mod, "1", &["1.21.1"], &["forge"], &[]);
    fake.release(
        "map",
        Kind::Mod,
        "1",
        &["1.21.1"],
        &["fabric"],
        &["forge-lib"],
    );
    let map = fake.project("map").unwrap();

    let err = install(&fake, &target("1.21.1", Some("fabric")), &map, &home, NONE).unwrap_err();
    assert_eq!(
        err,
        "forge-lib has no version for Minecraft 1.21.1 with fabric."
    );
    // Nothing is downloaded when one dependency can't be installed.
    assert!(!home.join("mods").exists());

    let err = plan(&fake, &target("1.21.1", None), &map).unwrap_err();
    assert!(err.contains("vanilla Minecraft 1.21.1"), "{err}");
    let err = plan(&fake, &target("1.20.1", Some("fabric")), &map).unwrap_err();
    assert_eq!(err, "map has no version for Minecraft 1.20.1 with fabric.");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn the_page_search_keeps_the_players_filters_but_not_their_version() {
    let t = target("1.21.1", Some("fabric"));
    let picked = details::Filters {
        categories: vec!["optimization".into()],
        tags: Vec::new(),
        loader: Some("neoforge".into()),
        game_version: Some("26.3".into()),
        environment: Some(details::Environment::Client),
        sort: Some(details::Sort::Downloads),
        works_on: false,
    };
    let q = t.search("fps", Kind::Mod, &picked);
    assert_eq!(q.text, "fps");
    assert_eq!(
        q.filters,
        details::Filters {
            game_version: Some("1.21.1".into()),
            loader: Some("fabric".into()),
            ..picked
        }
    );
    assert!(t.takes(Kind::Mod) && t.takes(Kind::ResourcePack));
    assert!(!t.takes(Kind::Modpack) && !t.takes(Kind::Shader) && !t.takes(Kind::DataPack));
    assert_eq!(t.describe(Kind::Mod), "Minecraft 1.21.1 with fabric");
    assert_eq!(t.describe(Kind::ResourcePack), "Minecraft 1.21.1");
}

#[test]
fn a_planted_list_never_reaches_outside_the_instance() {
    let root = home("planted");
    let home = root.join("instance");
    let secret = root.join("outside/id_ed25519");
    fs::create_dir_all(secret.parent().unwrap()).unwrap();
    fs::write(&secret, b"key").unwrap();
    fs::create_dir_all(home.join("mods")).unwrap();
    fs::write(home.join("mods/x.jar"), b"jar").unwrap();
    let entry = |project: &str, file: &str| {
        serde_json::json!({
            "source": "modrinth", "project": project, "slug": project, "title": project,
            "kind": "mod", "version": "1", "number": "1", "file": file,
            "checksum": "SHA-512:00", "page": ""
        })
    };
    let absolute = secret.to_string_lossy().into_owned();
    let manifest = serde_json::json!({ "entries": [
        entry("absolute", &absolute),
        entry("up", "../outside/id_ed25519"),
        entry("through-mods", "mods/../../outside/id_ed25519"),
        entry("whole-folder", "horizon-mods"),
        entry("x", "mods/x.jar"),
    ]});
    fs::write(home.join("mod-browser.json"), manifest.to_string()).unwrap();

    let kept: Vec<_> = Installed::load(&home)
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.file)
        .collect();
    assert_eq!(kept, ["mods/x.jar"]);
    for name in ["absolute", "up", "through-mods"] {
        assert!(remove(&home, name).is_err(), "{name}");
    }
    // An entry handed in directly (not loaded) is refused where its file is touched, too.
    let mut planted = Installed::load(&home).unwrap().entries[0].clone();
    planted.file = absolute;
    assert!(set_on(&home, &planted, false).is_err());
    assert!(secret.is_file() && !root.join("outside/id_ed25519.disabled").exists());

    remove(&home, "x").unwrap();
    assert!(!home.join("mods/x.jar").exists());
    assert_eq!(fs::read(&secret).unwrap(), b"key");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_unmanaged_disabled_jar_blocks_an_update_without_losing_either_file() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let target = target("1.21.1", Some("fabric"));
    let mut fake = Fake::default();
    fake.release("map", Kind::Mod, "1", &["1.21.1"], &["fabric"], &[]);
    let map = fake.project("map").unwrap();
    let entries = install(&fake, &target, &map, home, NONE).unwrap();
    set_on(home, &entries[0], false).unwrap();
    let mine = home.join("mods/map-2.jar.disabled");
    fs::write(&mine, b"mine").unwrap();
    fake.release("map", Kind::Mod, "2", &["1.21.1"], &["fabric"], &[]);
    assert!(install(&fake, &target, &map, home, NONE).is_err());
    assert_eq!(fs::read(mine).unwrap(), b"mine");
    assert!(home.join("mods/map-1.jar.disabled").is_file());
    assert!(!home.join("mods/map-2.jar").exists());
    assert_eq!(Installed::load(home).unwrap().entries, entries);
}
