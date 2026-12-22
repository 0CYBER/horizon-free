use super::*;
use crate::browser::{download, FileRef, Query, GAME};
use sha2::Digest;
use std::collections::HashMap;
use std::sync::Mutex;

/// A source in memory: projects, their versions, and the bytes each file URL serves.
#[derive(Default)]
struct Fake {
    projects: HashMap<String, Project>,
    versions: Mutex<HashMap<String, Vec<Version>>>,
    bytes: Mutex<HashMap<String, Vec<u8>>>,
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
            .ok_or_else(|| "not a pack".into())
    }
    fn versions(&self, p: &Project) -> Result<Vec<Version>, String> {
        Ok(self
            .versions
            .lock()
            .unwrap()
            .get(&p.id)
            .cloned()
            .unwrap_or_default())
    }
    fn fetch(
        &self,
        file: &FileRef,
        folder: &Path,
        progress: &dyn Fn(f32),
    ) -> Result<PathBuf, String> {
        let body = self
            .bytes
            .lock()
            .unwrap()
            .get(&file.url)
            .cloned()
            .unwrap_or_default();
        download::save(file, &body[..], folder, progress)
    }
}

fn project(id: &str, kind: Kind) -> Project {
    Project {
        source: SourceId::Modrinth,
        id: id.into(),
        slug: format!("{id}-slug"),
        title: format!("Pack {id}"),
        summary: String::new(),
        author: String::new(),
        downloads: 0,
        page: format!("https://modrinth.com/resourcepack/{id}-slug"),
        icon: None,
        license: "MIT".into(),
        kind,
        game_versions: vec![GAME.into()],
        loaders: vec!["minecraft".into()],
        built_for: None,
        blocked: None,
    }
}

impl Fake {
    fn add(&mut self, p: Project) {
        self.projects.insert(p.id.clone(), p);
    }
    /// A new newest version of `id`, its file serving `body`; `tamper` serves other bytes.
    fn release(&self, id: &str, number: &str, needs: &[&str], body: &[u8], tamper: bool) {
        let url = format!("https://cdn.modrinth.com/data/{id}/versions/{number}/{id}-{number}.zip");
        let file = FileRef {
            url: url.clone(),
            name: format!("{id}-{number}.zip"),
            size: body.len() as u64,
            sha512: Some(
                sha2::Sha512::digest(body)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ),
            sha256: None,
            sha1: None,
            primary: true,
        };
        let version = Version {
            id: format!("{id}@{number}"),
            number: number.into(),
            published: number.into(),
            game_versions: vec![GAME.into()],
            loaders: self.projects[id].loaders.clone(),
            files: vec![file],
            required: needs.iter().map(|s| s.to_string()).collect(),
            optional: Vec::new(),
            dependencies: Vec::new(),
            pinned: Vec::new(),
            blocked: None,
        };
        let mut served = body.to_vec();
        if tamper {
            served[0] ^= 1;
        }
        self.bytes.lock().unwrap().insert(url, served);
        let mut versions = self.versions.lock().unwrap();
        versions.entry(id.into()).or_default().insert(0, version);
    }
}

fn home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-installed-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Manifest staging does not use predictable names that a planted link can occupy.
#[cfg(unix)]
#[test]
fn manifest_save_does_not_write_through_predictable_part_names() {
    let home = home("manifest-links");
    let outside = home.join("outside");
    fs::write(&outside, b"keep").unwrap();
    for id in 0..1024 {
        std::os::unix::fs::symlink(
            &outside,
            home.join(format!(".{MANIFEST}.{}-{id}.part", std::process::id())),
        )
        .unwrap();
    }

    Installed::default().save(&home).unwrap();
    assert_eq!(fs::read(&outside).unwrap(), b"keep");
    assert!(home.join(MANIFEST).is_file());
    fs::remove_dir_all(&home).unwrap();
}

const NONE: &dyn Fn(&str, f32) = &|_, _| {};

/// A recorded version whose file was deleted is installed again instead of
/// being reported as already there.
#[test]
fn a_missing_file_is_installed_again_at_the_same_version() {
    let home = home("missing-file");
    let mut fake = Fake::default();
    fake.add(project("pack", Kind::ResourcePack));
    fake.release("pack", "1", &[], b"pack body", false);
    let pack = fake.project("pack").unwrap();
    let done = install(&fake, &pack, false, &home, NONE).unwrap();
    let file = home.join(&done[0].file);
    assert!(file.is_file());
    fs::remove_file(&file).unwrap();
    let again = install(&fake, &pack, false, &home, NONE).unwrap();
    assert!(file.is_file(), "the deleted file comes back");
    assert_eq!(again[0].version, done[0].version);
    // Still there: the second call keeps the file as it is.
    fs::write(&file, b"the player's own bytes").unwrap();
    let kept = install(&fake, &pack, false, &home, NONE).unwrap();
    assert_eq!(kept[0].file, done[0].file);
    assert_eq!(fs::read(&file).unwrap(), b"the player's own bytes");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn installs_with_dependencies_then_updates_and_removes() {
    let home = home("cycle");
    let mut fake = Fake::default();
    fake.add(project("base", Kind::ResourcePack));
    fake.add(project("addon", Kind::ResourcePack));
    fake.release("base", "1", &[], b"base pack", false);
    fake.release("addon", "1", &["base"], b"addon pack", false);
    let addon = fake.project("addon").unwrap();

    let done = install(&fake, &addon, false, &home, NONE).unwrap();
    let files: Vec<&str> = done.iter().map(|e| e.file.as_str()).collect();
    assert_eq!(
        files,
        ["resourcepacks/base-1.zip", "resourcepacks/addon-1.zip"]
    );
    assert!(done[0].dependency && !done[1].dependency);
    assert!(done[1].checksum.starts_with("SHA-512:"));
    assert_eq!(
        fs::read(home.join("resourcepacks/addon-1.zip")).unwrap(),
        b"addon pack"
    );
    assert_eq!(Installed::load(&home).unwrap().entries.len(), 2);

    // A dependency whose file went missing is fetched again; one still there
    // is left alone (checked by the test above).
    fs::remove_file(home.join("resourcepacks/base-1.zip")).unwrap();
    install(&fake, &addon, false, &home, NONE).unwrap();
    assert!(home.join("resourcepacks/base-1.zip").is_file());

    // An update replaces the old file.
    fake.release("addon", "2", &["base"], b"addon pack v2", false);
    let entry = Installed::load(&home)
        .unwrap()
        .lookup("addon")
        .cloned()
        .unwrap();
    assert_eq!(
        update_for(&fake, &home, &entry).unwrap().unwrap().number,
        "2"
    );
    install(&fake, &addon, false, &home, NONE).unwrap();
    assert!(!home.join("resourcepacks/addon-1.zip").exists());
    assert_eq!(
        fs::read(home.join("resourcepacks/addon-2.zip")).unwrap(),
        b"addon pack v2"
    );
    let entry = Installed::load(&home)
        .unwrap()
        .lookup("addon-slug")
        .cloned()
        .unwrap();
    assert_eq!(entry.number, "2");
    assert!(update_for(&fake, &home, &entry).unwrap().is_none());

    let removed = remove(&home, "addon").unwrap();
    assert_eq!(removed.project, "addon");
    assert!(!home.join("resourcepacks/addon-2.zip").exists());
    assert!(remove(&home, "addon").is_err());
    assert_eq!(Installed::load(&home).unwrap().entries.len(), 1);
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn resource_pack_update_reviews_the_version_it_will_install() {
    let dir = tempfile::tempdir().unwrap();
    let ports = dir.path().join("ports");
    let work = ports.join("cozy");
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(ports.join("downloads")).unwrap();
    let manifest = horizon_port_pack::import::Pack {
        name: "Cozy".into(),
        ..Default::default()
    };
    horizon_port_pack::pipeline::write_json(&work.join("pack.json"), &manifest).unwrap();
    let home = &work.join("home");
    let mut fake = Fake::default();
    fake.add(project("pack", Kind::ResourcePack));
    fake.release("pack", "1", &[], b"original", false);
    let pack = fake.project("pack").unwrap();
    let original = install(&fake, &pack, false, home, NONE).unwrap().remove(0);

    fake.add(project("dependency", Kind::ResourcePack));
    let mut java_mod = project("java-mod", Kind::Mod);
    java_mod.loaders = vec!["fabric".into()];
    fake.add(java_mod);

    let no_prompt = |_: &Version, _: &str| panic!("this update must not ask");

    fake.release(
        "dependency",
        "1",
        &["java-mod"],
        b"required dependency",
        false,
    );
    fake.release("pack", "2", &["dependency"], b"required", false);
    let error =
        update_modrinth_resource_pack(&fake, &original, home, &no_prompt, NONE).unwrap_err();
    assert!(error.contains("requires Java mods"), "{error}");
    assert_eq!(fs::read(home.join(&original.file)).unwrap(), b"original");

    fake.release("dependency", "2", &[], b"reviewed dependency", false);
    fake.versions.lock().unwrap().get_mut("dependency").unwrap()[0]
        .optional
        .push(crate::browser::modrinth::OptionalDependency::Project(
            "java-mod".into(),
        ));
    fake.release("pack", "3", &["dependency"], b"optional", false);
    let decline = |version: &Version, reason: &str| {
        assert_eq!(version.number, "3");
        assert!(reason.contains("optional Java mods"), "{reason}");
        false
    };
    assert!(update_modrinth_resource_pack(&fake, &original, home, &decline, NONE).is_err());
    assert_eq!(fs::read(home.join(&original.file)).unwrap(), b"original");

    let approve = |version: &Version, _: &str| {
        assert_eq!(version.number, "3");
        assert_eq!(fs::read(home.join(&original.file)).unwrap(), b"original");
        fake.release("pack", "4", &[], b"plain", false);
        fake.release("dependency", "3", &[], b"unreviewed dependency", false);
        true
    };
    let approved = update_modrinth_resource_pack(&fake, &original, home, &approve, NONE)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        fs::read(home.join("resourcepacks/dependency-2.zip")).unwrap(),
        b"reviewed dependency"
    );
    assert!(!home.join("resourcepacks/dependency-3.zip").exists());
    assert_eq!(approved.number, "3");
    assert_eq!(fs::read(home.join(&approved.file)).unwrap(), b"optional");
    assert!(!home.join(&original.file).exists());

    let latest = update_modrinth_resource_pack(&fake, &approved, home, &no_prompt, NONE)
        .unwrap()
        .remove(0);
    assert_eq!(latest.number, "4");
    assert_eq!(fs::read(home.join(&latest.file)).unwrap(), b"plain");
    assert!(!home.join("mods").exists());
    let listed = crate::modpacks::listed_checked_in(&ports).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].work, work);
}

#[test]
fn resource_pack_review_refuses_a_transitive_required_version_pin() {
    let mut fake = Fake::default();
    let pack = project("pack", Kind::ResourcePack);
    fake.add(pack.clone());
    fake.add(project("dependency", Kind::ResourcePack));
    fake.add(project("pinned", Kind::ResourcePack));
    fake.release("pack", "1", &["dependency"], b"pack", false);
    fake.release("pinned", "2", &[], b"newer release", false);
    let version = crate::browser::modrinth::parse_version(&serde_json::json!({
        "id": "dependency-1",
        "game_versions": [GAME],
        "loaders": ["minecraft"],
        "files": [{"url": "https://cdn.modrinth.com/data/dependency/versions/1/dependency.zip", "filename": "dependency.zip"}],
        "dependencies": [{"project_id": "pinned", "version_id": "pinned-1", "dependency_type": "required"}],
    }))
    .unwrap();
    fake.versions
        .lock()
        .unwrap()
        .insert("dependency".into(), vec![version]);
    let versions = fake.versions(&pack).unwrap();
    let error = review_resource_pack(&fake, &pack, &versions, true)
        .err()
        .unwrap();
    assert!(
        error.contains("required dependency pinned to a specific version"),
        "{error}"
    );
}

#[test]
fn resource_pack_review_uses_the_selected_release_without_prompting_for_category_warnings() {
    let mut pack = project("pack", Kind::ResourcePack);
    pack.loaders.push("core-shaders".into());
    let mut fake = Fake::default();
    fake.add(pack.clone());
    fake.release("pack", "1", &[], b"pack", false);
    let mut versions = fake.versions(&pack).unwrap();
    versions[0].loaders = vec!["minecraft".into()];
    let current = review_resource_pack(&fake, &pack, &versions, false).unwrap();
    assert!(!current.support.reason().unwrap().contains("Made for"));
    versions[0].game_versions = vec!["1.21.1".into()];
    let old = review_resource_pack(&fake, &pack, &versions, true).unwrap();
    let reason = old.support.reason().unwrap();
    assert!(reason.contains("Made for 1.21.1") && reason.contains("Core shaders"));
    assert!(old.confirm_optional_mods(|_, _| panic!("category warning must not prompt")));
    pack.blocked = Some("explicit block".into());
    assert!(review_resource_pack(&fake, &pack, &versions, true)
        .err()
        .unwrap()
        .contains("explicit block"));
}

#[test]
fn nothing_is_installed_when_a_check_fails() {
    let home = home("refuse");
    let mut fake = Fake::default();
    fake.add(project("good", Kind::ResourcePack));
    fake.add(project("bad", Kind::ResourcePack));
    fake.add(project("needs-mod", Kind::ResourcePack));
    fake.release("good", "1", &[], b"good", false);
    fake.release("bad", "1", &[], b"tampered", true);
    fake.release("needs-mod", "1", &["sodium"], b"x", false);

    let e = install(&fake, &fake.project("bad").unwrap(), false, &home, NONE).unwrap_err();
    assert!(e.contains("checksum doesn't match"), "{e}");
    let e = install(
        &fake,
        &fake.project("needs-mod").unwrap(),
        false,
        &home,
        NONE,
    )
    .unwrap_err();
    assert!(e.contains("needs sodium"), "{e}");
    assert!(
        !home.join("resourcepacks").exists()
            || fs::read_dir(home.join("resourcepacks")).unwrap().count() == 0
    );
    assert!(Installed::load(&home).unwrap().entries.is_empty());

    // The player's own file of the same name is never replaced.
    fs::create_dir_all(home.join("resourcepacks")).unwrap();
    fs::write(home.join("resourcepacks/good-1.zip"), b"mine").unwrap();
    let e = install(&fake, &fake.project("good").unwrap(), false, &home, NONE).unwrap_err();
    assert!(e.contains("wasn't installed by the browser"), "{e}");
    assert_eq!(
        fs::read(home.join("resourcepacks/good-1.zip")).unwrap(),
        b"mine"
    );
    assert!(remove(&home, "good").is_err());
    assert!(home.join("resourcepacks/good-1.zip").exists());

    let pack = project("pack", Kind::Modpack);
    assert!(plan(&fake, &pack, false)
        .unwrap_err()
        .contains("imported, not installed"));
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn modpacks_download_checked() {
    let home = home("kinds");
    let mut fake = Fake::default();
    fake.add(project("atm", Kind::Modpack));
    fake.release("atm", "1", &[], b"mrpack", false);
    let downloads = home.join("downloads");
    let path = fetch_modpack(&fake, &fake.project("atm").unwrap(), &downloads, &|_| {}).unwrap();
    assert_eq!(fs::read(path).unwrap(), b"mrpack");
    fake.release("atm", "2", &[], b"mrpack 2", true);
    assert!(fetch_modpack(&fake, &fake.project("atm").unwrap(), &downloads, &|_| {}).is_err());
    assert!(!downloads.join("atm-2.zip").exists());
    fs::remove_dir_all(&home).unwrap();
}

impl Fake {
    /// Gives `id`'s newest file the name its source lists.
    fn name_newest(&self, id: &str, name: &str) {
        self.versions.lock().unwrap().get_mut(id).unwrap()[0].files[0].name = name.into();
    }
}

#[test]
fn a_source_name_with_a_colon_is_saved_and_recorded_under_a_plain_name() {
    let home = home("colon");
    let mut fake = Fake::default();
    // Modrinth names a pack's file after its project: "Yet Another Bingo: Ultimate" (#18263).
    fake.add(project("bingo", Kind::Modpack));
    fake.release("bingo", "2.15.1", &[], b"mrpack", false);
    fake.name_newest("bingo", "Yet Another Bingo: Ultimate-2.15.1.mrpack");
    let downloads = home.join("downloads");
    let path = fetch_modpack(&fake, &fake.project("bingo").unwrap(), &downloads, &|_| {}).unwrap();
    assert_eq!(
        path,
        downloads.join("Yet Another Bingo- Ultimate-2.15.1.mrpack")
    );
    assert_eq!(fs::read(&path).unwrap(), b"mrpack");

    fake.add(project("tools", Kind::ResourcePack));
    fake.release("tools", "1", &[], b"pack", false);
    fake.name_newest("tools", "Tools: \"Extra\"?-1.zip");
    let done = install(&fake, &fake.project("tools").unwrap(), false, &home, NONE).unwrap();
    assert_eq!(done[0].file, "resourcepacks/Tools- -Extra---1.zip");
    assert_eq!(fs::read(home.join(&done[0].file)).unwrap(), b"pack");
    assert_eq!(
        Installed::load(&home).unwrap().entries[0].file,
        done[0].file
    );
    fs::remove_dir_all(&home).unwrap();
}

/// A NeoForge jar with `files` beside its `neoforge.mods.toml` for mod `id`.
fn mod_jar(id: &str, files: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let toml = format!(
        "modLoader = \"javafml\"\nlicense = \"MIT\"\n[[mods]]\nmodId = \"{id}\"\nversion = \"1.0\"\ndisplayName = \"{id}\"\n"
    );
    for (name, text) in [("META-INF/neoforge.mods.toml", toml.as_str())]
        .into_iter()
        .chain(files.iter().copied())
    {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn java_mods_are_ported_turned_on_refused_on_clashes_and_removed() {
    let home = home("java");
    let mut fake = Fake::default();
    for id in ["ruby", "lib", "gem"] {
        let mut p = project(id, Kind::Mod);
        p.loaders = vec!["neoforge".into()];
        fake.add(p);
    }
    let block = r#"{"variants": {"": {"model": "ruby:block/ruby_block"}}}"#;
    let recipe = r#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:red_dye"], "result": {"id": "ruby:ruby_block"}}"#;
    let ruby = mod_jar(
        "ruby",
        &[
            ("assets/ruby/blockstates/ruby_block.json", block),
            ("data/ruby/recipe/ruby_block.json", recipe),
        ],
    );
    // A library: nothing to port.
    let lib = mod_jar("lib", &[]);
    // Another project with the same mod id.
    let gem = mod_jar("ruby", &[("assets/ruby/blockstates/gem.json", block)]);
    fake.release("ruby", "1", &["lib"], &ruby, false);
    fake.release("lib", "1", &[], &lib, false);
    fake.release("gem", "1", &[], &gem, false);

    let done = install(&fake, &fake.project("ruby").unwrap(), false, &home, NONE).unwrap();
    assert_eq!(done.len(), 1, "the library isn't installed");
    let entry = &done[0];
    assert_eq!(entry.file, "horizon-mods/ruby");
    assert_eq!(entry.verdict.as_deref(), Some("Works"));
    assert!(
        entry
            .skipped
            .iter()
            .any(|s| s.starts_with("needs Pack lib")),
        "{:?}",
        entry.skipped
    );
    assert!(entry.namespaces.contains(&"ruby".to_owned()));
    assert!(home.join("horizon-mods/ruby/horizon-mod.toml").is_file());
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        "mod.ruby:true\n"
    );
    // The jar isn't kept, its check is.
    assert!(!home
        .join("mod-browser/checks-1/.downloads/ruby-1.zip")
        .exists());

    let clash = install(&fake, &fake.project("gem").unwrap(), false, &home, NONE).unwrap_err();
    assert!(clash.contains("shares its id or namespace"), "{clash}");
    assert!(!home.join("horizon-mods/gem").exists());

    let removed = remove(&home, "ruby").unwrap();
    assert_eq!(removed.kind, Kind::Mod);
    assert!(!home.join("horizon-mods/ruby").exists());
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        ""
    );
    fs::remove_dir_all(&home).unwrap();
}

/// A source with Fabric mod `a-b` (one block, so it Works), and the jar's bytes.
fn hyphenated_mod() -> (Fake, Vec<u8>) {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in [
        (
            "fabric.mod.json",
            r#"{"schemaVersion": 1, "id": "a-b", "version": "1.0"}"#,
        ),
        (
            "assets/a-b/blockstates/chair.json",
            r#"{"variants": {"": {"model": "a-b:block/chair"}}}"#,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    let jar = zip.finish().unwrap().into_inner();
    let mut fake = Fake::default();
    let mut p = project("ab", Kind::Mod);
    p.loaders = vec!["fabric".into()];
    fake.add(p);
    fake.release("ab", "1", &[], &jar, false);
    (fake, jar)
}

#[test]
fn a_cached_refusal_of_a_hyphenated_id_is_checked_again() {
    let home = home("hyphen-cache");
    let (fake, jar) = hyphenated_mod();
    // The check an older launcher kept for this jar: refused for its id.
    let sha: String = sha2::Sha512::digest(&jar)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let dir = home.join("mod-browser/checks-1").join(&sha[..40]);
    let jar_path = home.join("a-b.jar");
    fs::write(&jar_path, &jar).unwrap();
    let mut old = horizon_port_pack::check::check(&jar_path, &dir).unwrap();
    let _ = fs::remove_dir_all(dir.join("carry"));
    old.verdict = horizon_port_pack::check::Verdict::No;
    old.summary = "Can't be carried over: mod id \"a-b\" is not [a-z0-9_]{1,64}: rename it before carrying over".into();
    fs::write(dir.join("check.json"), serde_json::to_string(&old).unwrap()).unwrap();
    let file = fake.versions.lock().unwrap()["ab"][0].files[0].clone();
    assert!(super::super::java::cached(&home, &file).is_none());

    let done = install(&fake, &fake.project("ab").unwrap(), false, &home, NONE).unwrap();
    assert_eq!(done[0].file, "horizon-mods/a_b");
    assert_eq!(done[0].verdict.as_deref(), Some("Works"));
    assert!(home
        .join("horizon-mods/a_b/assets/a-b/blockstates/chair.json")
        .is_file());

    // Any other cached refusal stands.
    old.summary = "Nothing in it ports.".into();
    fs::write(dir.join("check.json"), serde_json::to_string(&old).unwrap()).unwrap();
    assert!(super::super::java::cached(&home, &file).is_some());
    fs::remove_dir_all(&home).unwrap();
}

/// A valid `.hmod` at `horizon-mods/.backup.hmod` whose manifest says mod id `a_b`: the game
/// finds it by its manifest, not its name.
fn backup_archive(home: &Path) {
    use std::io::Write;
    let path = home.join("horizon-mods/.backup.hmod");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    zip.start_file("horizon-mod.toml", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(
        b"id = \"a_b\"
name = \"Backup\"
version = \"1.0\"
api = \"0.2\"
side = \"both\"
capabilities = [\"registries\"]
",
    )
    .unwrap();
    zip.finish().unwrap();
    let found = horizon_platform::mod_package::find(&home.join("horizon-mods"));
    assert_eq!(found, std::slice::from_ref(&path));
    let package = horizon_platform::mod_package::Package::read(&path).unwrap();
    assert_eq!(package.manifest.id, "a_b");
    fs::write(
        home.join("horizon-mods.txt"),
        "mod.a_b:true
",
    )
    .unwrap();
}

#[test]
fn a_hyphenated_id_that_another_installed_mod_has_is_refused() {
    let home = home("hyphen-clash");
    let (fake, _) = hyphenated_mod();
    backup_archive(&home);
    let refused = install(&fake, &fake.project("ab").unwrap(), false, &home, NONE).unwrap_err();
    assert!(
        refused.contains("Another mod already uses the id a_b"),
        "{refused}"
    );
    assert!(!home.join("horizon-mods/a_b").exists());
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        "mod.a_b:true
"
    );
    assert!(Installed::load(&home).unwrap().entries.is_empty());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn an_install_interrupted_before_publishing_can_be_retried() {
    let home = home("hyphen-retry");
    let (fake, _) = hyphenated_mod();
    // What a failed move into place leaves: the staging copy, with its manifest.
    let part = home.join("horizon-mods/.a_b.part");
    fs::create_dir_all(&part).unwrap();
    fs::write(
        part.join("horizon-mod.toml"),
        "id = \"a_b\"
name = \"a-b\"
version = \"1.0\"
api = \"0.2\"
side = \"both\"
capabilities = [\"registries\"]
",
    )
    .unwrap();
    let found = horizon_platform::mod_package::find(&home.join("horizon-mods"));
    assert_eq!(found, std::slice::from_ref(&part));
    assert_eq!(
        horizon_platform::mod_package::Package::read(&part)
            .unwrap()
            .manifest
            .id,
        "a_b"
    );
    let done = install(&fake, &fake.project("ab").unwrap(), false, &home, NONE).unwrap();
    assert_eq!(done[0].file, "horizon-mods/a_b");
    assert!(home.join("horizon-mods/a_b/horizon-mod.toml").is_file());
    assert!(!part.exists());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_refused_install_installs_none_of_its_dependencies() {
    let home = home("hyphen-clash-deps");
    let (mut fake, jar) = hyphenated_mod();
    // `a-b` needs `ruby`, a mod that runs.
    let mut ruby = project("ruby", Kind::Mod);
    ruby.loaders = vec!["neoforge".into()];
    fake.add(ruby);
    let block = r#"{"variants": {"": {"model": "ruby:block/ruby_block"}}}"#;
    fake.release(
        "ruby",
        "1",
        &[],
        &mod_jar(
            "ruby",
            &[("assets/ruby/blockstates/ruby_block.json", block)],
        ),
        false,
    );
    fake.release("ab", "2", &["ruby"], &jar, false);
    backup_archive(&home);
    let refused = install(&fake, &fake.project("ab").unwrap(), false, &home, NONE).unwrap_err();
    assert!(
        refused.contains("Another mod already uses the id a_b"),
        "{refused}"
    );
    assert!(!home.join("horizon-mods/ruby").exists());
    assert!(!home.join("horizon-mods/a_b").exists());
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        "mod.a_b:true
"
    );
    assert!(Installed::load(&home).unwrap().entries.is_empty());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn shader_packs_older_launchers_installed_are_left_alone() {
    let home = home("old-shader-pack");
    fs::create_dir_all(home.join("shaderpacks")).unwrap();
    fs::write(home.join("shaderpacks/old-pack.zip"), b"shaders").unwrap();
    let entry = |kind: &str, file: &str| {
        serde_json::json!({
            "source": "modrinth", "project": file, "slug": file, "title": file, "kind": kind,
            "version": "1", "number": "1", "file": file, "checksum": "SHA-512:00", "page": ""
        })
    };
    let manifest = serde_json::json!({ "entries": [
        entry("shader-pack", "shaderpacks/old-pack.zip"),
        entry("resource-pack", "resourcepacks/faithful-1.zip"),
    ]});
    fs::write(home.join("mod-browser.json"), manifest.to_string()).unwrap();
    let installed = Installed::load(&home).unwrap();
    assert_eq!(installed.entries.len(), 1);
    assert_eq!(installed.entries[0].kind, Kind::ResourcePack);
    installed.save(&home).unwrap();
    assert!(home.join("shaderpacks/old-pack.zip").is_file());
    fs::remove_dir_all(&home).unwrap();
}

/// A data pack zip with these files.
fn datapack_zip(files: &[&str]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("pack.mcmeta", options).unwrap();
    zip.write_all(br#"{"pack":{"pack_format":94,"description":"Test"}}"#)
        .unwrap();
    for name in files {
        zip.start_file(*name, options).unwrap();
        zip.write_all(b"{}").unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn data_packs_go_into_a_world_when_something_in_them_runs() {
    let world = home("datapack").join("saves/New World");
    fs::create_dir_all(&world).unwrap();
    let mut fake = Fake::default();
    let mut tools = project("tools", Kind::DataPack);
    tools.loaders = vec!["datapack".into()];
    fake.add(tools);
    let mut terrain = project("terrain", Kind::Mod);
    terrain.loaders = vec!["datapack".into(), "fabric".into()];
    fake.add(terrain);
    let mut jar = project("jar", Kind::Mod);
    jar.loaders = vec!["fabric".into()];
    fake.add(jar);
    let runs = datapack_zip(&[
        "data/t/function/a.mcfunction",
        "data/t/function/b.mcfunction",
        "data/minecraft/tags/function/load.json",
        "data/t/recipe/r.json",
    ]);
    fake.release("tools", "2.0", &[], &runs, false);
    fake.release(
        "terrain",
        "1.0",
        &[],
        &datapack_zip(&["data/t/worldgen/world_preset/w.json"]),
        false,
    );
    let tools = fake.project("tools").unwrap();
    let off = &|_: f32| {};

    let done = install_datapack(&fake, &tools, false, &world, off).unwrap();
    assert_eq!(done.pack.file, "tools-2.0.zip");
    assert!(done.pack.enabled);
    assert_eq!(done.number, "2.0");
    assert_eq!(
        done.coverage.summary(),
        "Runs its 2 functions, 1 function tag, 1 recipe."
    );
    assert!(world.join("datapacks/tools-2.0.zip").is_file());
    // Nothing of it in the browser's own list.
    assert!(Installed::load(world.parent().unwrap().parent().unwrap())
        .unwrap()
        .entries
        .is_empty());
    let again = install_datapack(&fake, &tools, false, &world, off).unwrap();
    assert_eq!(again.pack.file, "tools-2.0 (2).zip");

    let terrain = fake.project("terrain").unwrap();
    let refused = install_datapack(&fake, &terrain, false, &world, off)
        .err()
        .unwrap();
    assert_eq!(
        refused,
        "Pack terrain would change nothing in Horizon yet: Horizon doesn't read its 1 worldgen \
         world preset."
    );
    // A pack of only recipes, or only worldgen, now does something.
    for (slug, file) in [
        ("recipes", "data/t/recipe/r.json"),
        ("biomes", "data/t/worldgen/biome/b.json"),
    ] {
        let mut only = project(slug, Kind::DataPack);
        only.loaders = vec!["datapack".into()];
        fake.add(only);
        fake.release(slug, "1", &[], &datapack_zip(&[file]), false);
        let only = fake.project(slug).unwrap();
        assert!(
            install_datapack(&fake, &only, false, &world, off).is_ok(),
            "{slug}"
        );
    }
    let jar = fake.project("jar").unwrap();
    assert!(install_datapack(&fake, &jar, false, &world, off).is_err());

    let mut bad = project("bad", Kind::DataPack);
    bad.loaders = vec!["datapack".into()];
    fake.add(bad);
    fake.release("bad", "1", &[], &runs, true);
    let bad = fake.project("bad").unwrap();
    assert!(install_datapack(&fake, &bad, false, &world, off).is_err());
    // A combined version (mod jar primary, data-pack zip beside it)
    // installs the zip, not the jar.
    let mut combined = project("combined", Kind::Mod);
    combined.loaders = vec!["datapack".into(), "fabric".into()];
    fake.add(combined);
    fake.release("combined", "1", &[], &runs, false);
    let jar_url = "https://cdn.modrinth.com/data/combined/versions/1/combined-1.jar";
    let jar_bytes = b"jar-bytes".to_vec();
    fake.bytes
        .lock()
        .unwrap()
        .insert(jar_url.into(), jar_bytes.clone());
    {
        use sha2::Digest;
        let mut versions = fake.versions.lock().unwrap();
        let files = &mut versions.get_mut("combined").unwrap()[0].files;
        files[0].primary = false;
        files.push(FileRef {
            url: jar_url.into(),
            name: "combined-1.jar".into(),
            size: jar_bytes.len() as u64,
            sha512: Some(
                sha2::Sha512::digest(&jar_bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ),
            sha256: None,
            sha1: None,
            primary: true,
        });
    }
    let combined = fake.project("combined").unwrap();
    let done = install_datapack(&fake, &combined, false, &world, off).unwrap();
    assert_eq!(done.pack.file, "combined-1.zip");
    assert!(world.join("datapacks/combined-1.zip").is_file());
    assert!(!world.join("datapacks/combined-1.jar").exists());
    let names: Vec<String> = fs::read_dir(world.join("datapacks"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 5, "{names:?}");
    fs::remove_dir_all(world.parent().unwrap().parent().unwrap()).unwrap();
}

fn upgrade(home: &Path, same_name: bool) -> (Fake, Project, Entry) {
    let mut fake = Fake::default();
    let pack = project("pack", Kind::ResourcePack);
    fake.add(pack.clone());
    fake.release("pack", "1", &[], b"working", false);
    let old = install(&fake, &pack, false, home, NONE).unwrap().remove(0);
    fake.release("pack", "2", &[], b"replacement", false);
    if same_name {
        fake.name_newest("pack", "pack-1.zip");
    }
    (fake, pack, old)
}

#[test]
fn failed_publication_or_replacement_restores_the_previous_install_and_allows_retry() {
    for same in [true, false] {
        for fault in ["save", "replace"] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path();
            let (fake, pack, old) = upgrade(home, same);
            let before = fs::read(home.join(MANIFEST)).unwrap();
            transaction::FAULT.set(Some(fault));
            assert!(install(&fake, &pack, false, home, NONE).is_err());
            assert_eq!(fs::read(home.join(&old.file)).unwrap(), b"working");
            assert!(!home.join("resourcepacks/pack-2.zip").exists());
            assert_eq!(fs::read(home.join(MANIFEST)).unwrap(), before);
            let new = install(&fake, &pack, false, home, NONE).unwrap().remove(0);
            assert_eq!(fs::read(home.join(&new.file)).unwrap(), b"replacement");
            assert_eq!(Installed::load(home).unwrap().entries, [new]);
            assert_eq!(fs::read_dir(home.join("resourcepacks")).unwrap().count(), 1);
        }
    }
}

#[test]
fn interrupted_update_recovers_according_to_manifest_publication() {
    for same in [true, false] {
        for fault in ["crash", "cleanup"] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path();
            let (fake, pack, old) = upgrade(home, same);
            transaction::FAULT.set(Some(fault));
            assert!(std::panic::catch_unwind(|| install(&fake, &pack, false, home, NONE)).is_err());
            recover_pending(home).unwrap();
            let entries = Installed::load(home).unwrap().entries;
            assert_eq!(entries.len(), 1);
            if fault == "crash" {
                assert_eq!(entries, [old]);
                assert_eq!(fs::read(home.join(&entries[0].file)).unwrap(), b"working");
            } else {
                assert_eq!(entries[0].number, "2");
                assert_eq!(
                    fs::read(home.join(&entries[0].file)).unwrap(),
                    b"replacement"
                );
            }
            assert_eq!(fs::read_dir(home.join("resourcepacks")).unwrap().count(), 1);
        }
    }
}

#[test]
fn rollback_never_overwrites_a_file_added_during_an_interruption() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let (fake, pack, old) = upgrade(home, false);
    transaction::FAULT.set(Some("crash"));
    assert!(std::panic::catch_unwind(|| install(&fake, &pack, false, home, NONE)).is_err());
    let path = home.join(&old.file);
    fs::write(&path, b"mine").unwrap();
    assert!(Installed::load(home).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"mine");
    fs::rename(&path, home.join("mine.zip")).unwrap();
    assert_eq!(Installed::load(home).unwrap().entries, [old]);
    assert_eq!(fs::read(path).unwrap(), b"working");
}

#[test]
fn rollback_restored_before_detach_is_recognised_on_retry() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let (fake, pack, old) = upgrade(home, true);
    transaction::FAULT.set(Some("crash"));
    assert!(std::panic::catch_unwind(|| install(&fake, &pack, false, home, NONE)).is_err());
    // A first rollback that restored the backup and died before detaching
    // the journal: the replacement was moved away and old-0 put back, but
    // pending (journal + unpublished manifest) is still there.
    let target = home.join(&old.file);
    fs::remove_file(&target).unwrap();
    let pending = home.join(transaction::PENDING);
    fs::rename(pending.join("old-0"), &target).unwrap();
    assert_eq!(Installed::load(home).unwrap().entries, [old]);
    assert_eq!(fs::read(&target).unwrap(), b"working");
    assert!(!pending.exists());
}

#[test]
fn moves_never_replace_what_arrived_late() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from");
    let to = dir.path().join("to");
    fs::write(&from, b"new").unwrap();
    fs::write(&to, b"mine").unwrap();
    let e = transaction::move_new(&from, &to).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&to).unwrap(), b"mine");
    assert_eq!(fs::read(&from).unwrap(), b"new");
    fs::remove_file(&to).unwrap();
    transaction::move_new(&from, &to).unwrap();
    assert_eq!(fs::read(&to).unwrap(), b"new");
    assert!(!from.exists());
    // Directories claim the same way.
    let from_dir = dir.path().join("from-dir");
    let to_dir = dir.path().join("to-dir");
    fs::create_dir_all(from_dir.join("sub")).unwrap();
    fs::write(from_dir.join("sub/file"), b"payload").unwrap();
    fs::create_dir_all(&to_dir).unwrap();
    fs::write(to_dir.join("mine"), b"mine").unwrap();
    assert!(transaction::move_new(&from_dir, &to_dir).is_err());
    assert_eq!(fs::read(to_dir.join("mine")).unwrap(), b"mine");
    assert!(from_dir.join("sub/file").is_file());
    fs::remove_dir_all(&to_dir).unwrap();
    transaction::move_new(&from_dir, &to_dir).unwrap();
    assert_eq!(fs::read(to_dir.join("sub/file")).unwrap(), b"payload");
}

#[cfg(unix)]
#[test]
fn claim_move_cleans_up_destination_when_source_cannot_be_removed() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let ro = dir.path().join("readonly");
    let dst = dir.path().join("writable");
    fs::create_dir_all(&ro).unwrap();
    fs::create_dir_all(&dst).unwrap();

    let file_from = ro.join("file.txt");
    let file_to = dst.join("file.txt");
    fs::write(&file_from, b"keep").unwrap();

    let dir_from = ro.join("folder");
    let dir_to = dst.join("folder");
    fs::create_dir_all(dir_from.join("sub")).unwrap();
    fs::write(dir_from.join("sub/data"), b"nested").unwrap();

    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(ro.join("probe"), "").is_ok() {
        eprintln!("skipped: permissions don't stop this user (root?)");
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }

    let file_err = transaction::claim_move(&file_from, &file_to);
    let dir_err = transaction::claim_move(&dir_from, &dir_to);
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(
        file_err.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(
        !file_to.exists(),
        "failed claim_move must not leave destination file"
    );
    assert_eq!(fs::read(&file_from).unwrap(), b"keep");

    assert_eq!(
        dir_err.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(
        !dir_to.exists(),
        "failed claim_move must not leave destination dir"
    );
    assert_eq!(fs::read(dir_from.join("sub/data")).unwrap(), b"nested");
}

#[test]
fn recovery_reclaims_abandoned_staging_and_detached_journals() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let dead = home.join("mod-browser/downloads/.tmp-dead");
    fs::create_dir_all(&dead).unwrap();
    fs::write(dead.join("payload"), b"abandoned").unwrap();
    let discarded = home.join("mod-browser/discarded/old-0");
    fs::create_dir_all(&discarded).unwrap();
    fs::write(discarded.join("backup"), b"abandoned").unwrap();
    let stage = staging(home).unwrap();
    fs::write(stage.path().join("payload"), b"live").unwrap();
    assert!(Installed::load(home).unwrap().entries.is_empty());
    assert!(!dead.exists());
    assert!(!home.join("mod-browser/discarded").exists());
    assert_eq!(fs::read(stage.path().join("payload")).unwrap(), b"live");
}

#[cfg(unix)]
#[test]
fn committed_cleanup_failure_does_not_block_loading() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let (_, _, old) = upgrade(home, false);
    let browser = home.join("mod-browser");
    let pending = browser.join("pending");
    fs::create_dir_all(&pending).unwrap();
    fs::write(
        pending.join("moves.json"),
        r#"[{"old":null,"new":null,"digest":null}]"#,
    )
    .unwrap();
    // No manifest in pending: the install committed, only cleanup remains.
    // Make the detach rename fail.
    fs::set_permissions(&browser, fs::Permissions::from_mode(0o555)).unwrap();
    let loaded = Installed::load(home);
    fs::set_permissions(&browser, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(loaded.unwrap().entries, [old]);
    assert!(pending.exists(), "the detach is retried, not lost");
    assert!(Installed::load(home).is_ok());
    assert!(!pending.exists());
}

#[test]
fn failed_removal_keeps_the_entry_and_never_deletes_a_directory_in_place_of_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let (_, _, old) = upgrade(home, false);
    let path = home.join(&old.file);
    transaction::FAULT.set(Some("save"));
    assert!(remove(home, "pack").is_err());
    assert_eq!(fs::read(&path).unwrap(), b"working");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("mine"), b"mine").unwrap();
    assert!(remove(home, "pack").is_err());
    assert_eq!(Installed::load(home).unwrap().entries, [old]);
    assert_eq!(fs::read(path.join("mine")).unwrap(), b"mine");
}

#[test]
fn only_a_missing_manifest_allows_starting_from_an_empty_list() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    assert!(Installed::load(home).unwrap().entries.is_empty());
    let (fake, pack, old) = upgrade(home, false);
    let manifest = home.join(MANIFEST);
    for bad in ["{", r#"{"entries":[{}]}"#, "null"] {
        fs::write(&manifest, bad).unwrap();
        assert!(Installed::load(home).is_err());
        assert!(install(&fake, &pack, false, home, NONE).is_err());
        assert!(remove(home, "pack").is_err());
        assert_eq!(fs::read_to_string(&manifest).unwrap(), bad);
    }
    fs::remove_file(&manifest).unwrap();
    fs::create_dir(&manifest).unwrap();
    assert!(Installed::load(home).is_err());
    assert!(install(&fake, &pack, false, home, NONE).is_err());
    assert!(remove(home, "pack").is_err());
    assert!(manifest.is_dir());
    assert_eq!(fs::read(home.join(old.file)).unwrap(), b"working");
}

#[test]
fn failed_port_removal_restores_the_folder_and_enabled_list_together() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let (fake, _) = hyphenated_mod();
    let entries = install(&fake, &fake.project("ab").unwrap(), false, home, NONE).unwrap();
    let package = home.join("horizon-mods/a_b/horizon-mod.toml");
    let before = fs::read(&package).unwrap();
    transaction::FAULT.set(Some("save"));
    assert!(remove(home, "ab").is_err());
    assert_eq!(fs::read(package).unwrap(), before);
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        "mod.a_b:true\n"
    );
    assert_eq!(Installed::load(home).unwrap().entries, entries);
}

#[test]
fn a_damaged_cached_port_cannot_replace_a_working_mod() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let (fake, jar) = hyphenated_mod();
    let project = fake.project("ab").unwrap();
    let entries = install(&fake, &project, false, home, NONE).unwrap();
    let path = home.join("horizon-mods/a_b/horizon-mod.toml");
    let before = fs::read(&path).unwrap();
    let hash = format!("{:x}", sha2::Sha512::digest(&jar));
    let cache = home.join("mod-browser/checks-1").join(&hash[..40]);
    fs::write(cache.join("carry/horizon-mod.toml"), "broken").unwrap();
    fake.release("ab", "2", &[], &jar, false);
    assert!(install(&fake, &project, false, home, NONE).is_err());
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(Installed::load(home).unwrap().entries, entries);
}

#[test]
fn tampered_or_oversized_journal_is_refused_without_touching_outside_files() {
    let outer = tempfile::tempdir().unwrap();
    let home = outer.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let outside = outer.path().join("escape.txt");
    fs::write(&outside, b"keep").unwrap();

    let pending = home.join(transaction::PENDING);
    fs::create_dir_all(&pending).unwrap();
    fs::write(pending.join(MANIFEST), r#"{"entries":[]}"#).unwrap();

    // Oversized journal is rejected before parsing.
    let huge = vec![b' '; 70 * 1024];
    fs::write(pending.join("moves.json"), &huge).unwrap();
    assert!(Installed::load(&home).is_err());
    assert_eq!(fs::read(&outside).unwrap(), b"keep");

    // Path-escaping journal entry is rejected before any move runs, even when paired
    // with an otherwise valid entry.
    fs::create_dir_all(home.join("resourcepacks")).unwrap();
    fs::write(home.join("resourcepacks/pack-1.zip"), b"existing").unwrap();
    fs::write(pending.join("old-0"), b"tampered").unwrap();
    fs::write(
        pending.join("moves.json"),
        serde_json::json!([
            {
                "old": "../escape.txt",
                "new": null,
                "digest": null,
                "old_digest": null
            },
            {
                "old": null,
                "new": "resourcepacks/pack-1.zip",
                "digest": format!("{:x}", sha2::Sha256::digest(b"existing")),
                "old_digest": null
            }
        ])
        .to_string(),
    )
    .unwrap();
    assert!(Installed::load(&home).is_err());
    assert_eq!(fs::read(&outside).unwrap(), b"keep");
    assert_eq!(
        fs::read(home.join("resourcepacks/pack-1.zip")).unwrap(),
        b"existing"
    );
}

#[test]
fn computes_required_by_and_missing_deps_including_disabled_mods() {
    let mods = vec![
        InstalledModDeps {
            source: SourceId::Horizon,
            ids: vec!["core".into(), "core-slug".into()],
            title: "Core".into(),
            active: true,
            requires: vec![],
        },
        InstalledModDeps {
            source: SourceId::Horizon,
            ids: vec!["disabled_lib".into()],
            title: "Disabled Lib".into(),
            active: false,
            requires: vec![],
        },
        InstalledModDeps {
            source: SourceId::Horizon,
            ids: vec!["app".into()],
            title: "App".into(),
            active: true,
            requires: vec!["core".into(), "disabled_lib".into(), "absent_lib".into()],
        },
        InstalledModDeps {
            source: SourceId::Horizon,
            ids: vec!["plugin".into()],
            title: "Plugin".into(),
            active: true,
            requires: vec!["core-slug".into()],
        },
    ];
    let statuses = compute_dependency_status(&mods, &|source, id| {
        (source == SourceId::Horizon && id == "absent_lib").then(|| "Absent Lib".into())
    });
    assert_eq!(statuses[0].required_by, ["App", "Plugin"]);
    assert!(statuses[0].missing_deps.is_empty());
    assert_eq!(statuses[1].required_by, ["App"]);
    assert!(statuses[1].missing_deps.is_empty());
    assert!(statuses[2].required_by.is_empty());
    assert_eq!(statuses[2].missing_deps, ["Absent Lib", "Disabled Lib"]);
    assert!(statuses[3].required_by.is_empty());
    assert!(statuses[3].missing_deps.is_empty());
}

#[test]
fn compute_dependency_status_scopes_ids_by_source() {
    let mods = vec![
        InstalledModDeps {
            source: SourceId::Modrinth,
            ids: vec!["mr-zoom".into(), "zoom".into()],
            title: "Modrinth Zoom".into(),
            active: true,
            requires: vec![],
        },
        InstalledModDeps {
            source: SourceId::Horizon,
            ids: vec!["zoom".into()],
            title: "Horizon Zoom".into(),
            active: false,
            requires: vec![],
        },
        InstalledModDeps {
            source: SourceId::Horizon,
            ids: vec!["app".into()],
            title: "Horizon App".into(),
            active: true,
            requires: vec!["zoom".into()],
        },
    ];
    let statuses = compute_dependency_status(&mods, &|_, _| None);
    assert!(statuses[0].required_by.is_empty());
    assert_eq!(statuses[1].required_by, ["Horizon App"]);
    assert_eq!(statuses[2].missing_deps, ["Horizon Zoom"]);
}

#[test]
fn removing_last_jar_owner_deletes_cached_jar_while_shared_owner_keeps_it() {
    use horizon_platform::mod_package::{manifest::JarRef, Package};

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::create_dir_all(home.join("horizon-mods")).unwrap();
    let cache = home.join("jars");
    fs::create_dir_all(&cache).unwrap();

    let shared = JarRef::new("shared_orig".into(), "1.0".into(), "a".repeat(128)).unwrap();
    let only_alpha = JarRef::new("alpha_orig".into(), "1.0".into(), "b".repeat(128)).unwrap();
    let unrelated = JarRef::new("other_orig".into(), "1.0".into(), "c".repeat(128)).unwrap();
    for jar in [&shared, &only_alpha, &unrelated] {
        fs::write(jar.cache_path(&cache), b"cached-jar").unwrap();
    }

    let write_mod = |id: &str, jars: &[&JarRef]| {
        let mut manifest = format!(
            "id = '{id}'\nname = '{id}'\nversion = '1.0.0'\napi = '0.2'\ncapabilities = ['registries']\n"
        );
        for jar in jars {
            manifest.push_str(&format!(
                "[[jar]]\nid = '{}'\nversion = '{}'\nsha512 = '{}'\n",
                jar.id(),
                jar.version(),
                jar.sha512()
            ));
        }
        let bytes = Package::write_files(&manifest, &[]).unwrap();
        fs::write(home.join(format!("horizon-mods/{id}.hmod")), bytes).unwrap();
    };
    write_mod("alpha", &[&shared, &only_alpha]);
    write_mod("beta", &[&shared]);

    let entry = |id: &str| Entry {
        source: SourceId::Horizon,
        project: id.into(),
        slug: id.into(),
        title: id.into(),
        kind: Kind::Mod,
        version: "1.0.0".into(),
        number: "1.0.0".into(),
        file: format!("horizon-mods/{id}.hmod"),
        checksum: String::new(),
        page: String::new(),
        dependency: false,
        verdict: None,
        skipped: Vec::new(),
        namespaces: Vec::new(),
        required_deps: Vec::new(),
        pinned_deps: Default::default(),
    };
    Installed {
        entries: vec![entry("alpha"), entry("beta")],
    }
    .save(home)
    .unwrap();

    remove(home, "alpha").unwrap();
    assert!(
        !only_alpha.cache_path(&cache).exists(),
        "jar owned only by removed mod must be deleted"
    );
    assert!(
        shared.cache_path(&cache).exists(),
        "jar still listed by beta must be kept"
    );
    assert!(
        unrelated.cache_path(&cache).exists(),
        "unrelated cached jar must not be touched"
    );

    remove(home, "beta").unwrap();
    assert!(
        !shared.cache_path(&cache).exists(),
        "jar must be deleted once its last owner is removed"
    );
    assert!(
        unrelated.cache_path(&cache).exists(),
        "unrelated cached jar must still be untouched"
    );
}

#[test]
fn publish_batch_rolls_back_all_files_and_settings_on_mid_batch_fault() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mods_dir = home.join("horizon-mods");
    fs::create_dir_all(&mods_dir).unwrap();

    // Existing working set: core v1 installed and enabled.
    let core_path = mods_dir.join("core.hmod");
    fs::write(&core_path, b"core-v1").unwrap();
    super::super::java::set_enabled(home, "core", true).unwrap();
    let entry = |id: &str, ver: &str| Entry {
        source: SourceId::Horizon,
        project: id.into(),
        slug: id.into(),
        title: id.into(),
        kind: Kind::Mod,
        version: ver.into(),
        number: ver.into(),
        file: format!("horizon-mods/{id}.hmod"),
        checksum: String::new(),
        page: String::new(),
        dependency: false,
        verdict: None,
        skipped: Vec::new(),
        namespaces: Vec::new(),
        required_deps: Vec::new(),
        pinned_deps: Default::default(),
    };
    let initial = Installed {
        entries: vec![entry("core", "1.0.0")],
    };
    initial.save(home).unwrap();

    // Stage an update to core (v2) together with a new mod app (v1), and inject a
    // fault when placing the second file (after core v1 has already been replaced).
    let stage = staging(home).unwrap();
    let staged_core = stage.path().join("core-v2.hmod");
    let staged_app = stage.path().join("app-v1.hmod");
    fs::write(&staged_core, b"core-v2").unwrap();
    fs::write(&staged_app, b"app-v1").unwrap();

    let next = Installed {
        entries: vec![entry("core", "2.0.0"), entry("app", "1.0.0")],
    };
    let settings =
        super::super::java::settings_many(home, &[("core", true), ("app", true)]).unwrap();
    transaction::FAULT.set(Some("replace-second"));
    let err = next
        .publish_batch(
            home,
            &[
                FileChange {
                    old: Some("horizon-mods/core.hmod"),
                    new: Some(("horizon-mods/core.hmod", &staged_core)),
                    directory: false,
                },
                FileChange {
                    old: None,
                    new: Some(("horizon-mods/app.hmod", &staged_app)),
                    directory: false,
                },
            ],
            Some(settings),
        )
        .unwrap_err();
    assert!(err.contains("Could not update"), "{err}");

    // Previous working set must be completely intact after rollback.
    assert_eq!(fs::read(&core_path).unwrap(), b"core-v1");
    assert!(!mods_dir.join("app.hmod").exists());
    assert!(super::super::java::is_enabled(home, "core"));
    assert!(!super::super::java::is_enabled(home, "app"));
    let loaded = Installed::load(home).unwrap();
    assert_eq!(loaded.entries.len(), 1);
    assert_eq!(loaded.entries[0].project, "core");
    assert_eq!(loaded.entries[0].version, "1.0.0");
}

#[test]
fn publish_batch_lets_a_later_change_take_the_place_an_earlier_one_left() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::create_dir_all(home.join("resourcepacks")).unwrap();
    fs::write(home.join("resourcepacks/shared.zip"), b"a-v1").unwrap();
    let stage = staging(home).unwrap();
    let (a, b) = (stage.path().join("a"), stage.path().join("b"));
    fs::write(&a, b"a-v2").unwrap();
    fs::write(&b, b"b-v1").unwrap();
    let change = |old, new, source| FileChange {
        old,
        new: Some((new, source)),
        directory: false,
    };
    Installed::default()
        .publish_batch(
            home,
            &[
                change(
                    Some("resourcepacks/shared.zip"),
                    "resourcepacks/a-new.zip",
                    &a,
                ),
                change(None, "resourcepacks/shared.zip", &b),
            ],
            None,
        )
        .unwrap();
    let read = |f: &str| fs::read(home.join("resourcepacks").join(f)).unwrap();
    assert_eq!(read("a-new.zip"), b"a-v2");
    assert_eq!(read("shared.zip"), b"b-v1");
}
