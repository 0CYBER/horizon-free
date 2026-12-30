//! A registry checkout holding the sample index's mod, modpack and shader pack
//! builds the sample index (`tests/index/index-v1.json`) exactly.
use super::*;

const HMOD: &str = "f891bde88f4b841fd35c4f3305bc8904b671ebe9d5ad28d5aecc57e8b23fc3ce";
const HPACK: &str = "12a192331e5a2766b285f79cf750beec96beefd75679da2c8df97250aeb51ac0";
const HSHADER: &str = "9e7e2f54db26151ff30d4f39a0192b6f82144afa6507d4fffb3157977e15d178";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/index")
}

fn sample() -> Index {
    Index::parse(&std::fs::read_to_string(fixtures().join("index-v1.json")).unwrap()).unwrap()
}

fn hud_entry() -> String {
    let p = sample();
    let sig = p.project("coords_hud").unwrap().versions[0]
        .file
        .signature
        .clone()
        .unwrap();
    format!(
        r#"id = "coords_hud"
kind = "mod"
name = "Coordinates HUD"
summary = "Sample content: a resource translation."
description = "A signed content-only package with a resource translation for registry tests."
authors = ["Horizon"]
owners = ["ludovic111"]
license = "MIT"
source = "https://github.com/horizon-rust/horizon"
icon = "icons/coords_hud.png"
categories = ["utility"]
key = "RWS/AoT50ekAULLFG7HiTPTE4eTQEONCCMbKsPE7JBxt3XJ37BY4w7bp"

[[versions]]
version = "0.1.0"
published = "2026-10-24"
game = "26.4.1"
file = "coords_hud-0.1.0.hmod"
sha256 = "{HMOD}"
signature = """{sig}"""
"#
    )
}

const COZY: &str = r#"id = "cozy"
kind = "modpack"
name = "Cozy"
summary = "Coordinates and a calm render distance."
description = "Coordinates HUD with a calm render distance, played together as one profile."
categories = ["lightweight"]
icon = "icons/cozy.png"
authors = ["Horizon"]
owners = ["ludovic111"]
license = "MIT"
source = "https://github.com/horizon-rust/horizon-mods"

[[versions]]
version = "1.0.0"
published = "2026-10-24"
game = "26.4.1"
file = "cozy-1.0.0.hpack"
sha256 = "12a192331e5a2766b285f79cf750beec96beefd75679da2c8df97250aeb51ac0"
"#;

const GLOW: &str = r#"id = "glow"
kind = "shader"
name = "Soft Glow"
summary = "A post-processing pass over the world."
description = "A soft bloom drawn over the world after it renders, in Horizon's own shader format."
categories = ["bloom"]
icon = "icons/glow.png"
authors = ["Horizon"]
owners = ["ludovic111"]
license = "MIT"
source = "https://github.com/horizon-rust/horizon-mods"

[[versions]]
version = "1.0.0"
published = "2026-10-26"
game = "26.4.1"
file = "glow-1.0.0.hshader"
sha256 = "9e7e2f54db26151ff30d4f39a0192b6f82144afa6507d4fffb3157977e15d178"
"#;

const REVOKED_TOML: &str = r#"[[revoked]]
id = "bad_mod"
sha256 = "1111111111111111111111111111111111111111111111111111111111111111"
reason = "Sent chat messages it didn't declare."
date = "2026-10-24"
"#;

/// The header of a PNG of `w`×`h` pixels: what the registry reads of an image.
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    b.extend(w.to_be_bytes());
    b.extend(h.to_be_bytes());
    b.extend([8, 6, 0, 0, 0]);
    b
}

/// A registry checkout and its downloaded files, in a scratch folder.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("horizon-registry-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["repo/mods", "repo/icons", "files"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let s = Scratch(dir);
        s.write("mods/coords_hud.toml", &hud_entry());
        s.write("mods/cozy.toml", COZY);
        s.write("mods/glow.toml", GLOW);
        s.write("revoked.toml", REVOKED_TOML);
        for icon in ["coords_hud", "cozy", "glow"] {
            s.write_bytes(&format!("icons/{icon}.png"), &png(128, 128));
        }
        for (name, hash) in [
            ("coords_hud-0.1.0.hmod", HMOD),
            ("cozy-1.0.0.hpack", HPACK),
            ("glow-1.0.0.hshader", HSHADER),
        ] {
            std::fs::copy(fixtures().join(name), s.0.join("files").join(hash)).unwrap();
        }
        s
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.0.join("repo").join(path), text).unwrap();
    }

    fn write_bytes(&self, path: &str, bytes: &[u8]) {
        let path = self.0.join("repo").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn build(&self) -> Result<Index, Vec<String>> {
        let (repo, files) = (self.0.join("repo"), self.0.join("files"));
        build(&Sources {
            registry: &repo,
            files: &files,
            release: super::super::FILE_HOST,
            site: "https://horizon-rust.github.io/horizon-mods/",
            generated: "2026-10-24T18:00:00Z".into(),
        })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn builds_the_sample_index() {
    let s = Scratch::new("sample");
    let built = s.build().unwrap();
    let sample = sample();
    assert_eq!(built.projects, sample.projects[..3]);
    assert_eq!(built.revoked, sample.revoked);
    assert_eq!(built.generated, sample.generated);
    // What it writes reads back.
    assert_eq!(Index::parse(&encode(&built).unwrap()).unwrap(), built);
}

#[test]
fn publication_checks_the_encoded_document_before_writing() {
    let mut index = sample();
    index.projects[0].description = "\"\\".repeat(16 << 10);
    assert_eq!(Index::parse(&encode(&index).unwrap()).unwrap(), index);
    index.projects[0].description.push('x');
    assert!(encode(&index).unwrap_err().contains("64 KiB"));

    index.generated = " ".repeat(super::super::record::MAX_INDEX as usize);
    assert!(encode(&index).unwrap_err().contains("bytes"));
}

#[test]
fn a_companion_package_builds_under_its_primary() {
    let s = Scratch::new("companion");
    s.write(
        "mods/glow.toml",
        &GLOW.replace(
            "owners = [\"ludovic111\"]",
            "owners = [\"ludovic111\"]\ncompanion_of = \"coords_hud\"",
        ),
    );
    let built = s.build().unwrap();
    assert_eq!(
        built.project("glow").unwrap().companion_of.as_deref(),
        Some("coords_hud")
    );
    assert_eq!(
        built
            .companions_of("coords_hud")
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["glow"]
    );
    // Another publisher's package cannot join the group.
    s.write(
        "mods/glow.toml",
        &GLOW.replace(
            "owners = [\"ludovic111\"]",
            "owners = [\"someone\"]\ncompanion_of = \"coords_hud\"",
        ),
    );
    let errors = s.build().unwrap_err();
    assert!(
        errors.iter().any(|e| e.contains("does not share an owner")),
        "{errors:?}"
    );
}

#[test]
fn lists_every_problem_of_a_registry() {
    let s = Scratch::new("bad");
    // A file that isn't the one its hash names, an unsigned version of a
    // signed project, a shader pack, and a mod whose file is another mod.
    std::fs::write(s.0.join("files").join(HPACK), b"other bytes").unwrap();
    s.write(
        "mods/coords_hud.toml",
        &hud_entry().replace("signature = \"\"\"", "changelog = \"\"\""),
    );
    s.write(
        "mods/glow.toml",
        &COZY
            .replace("\"cozy\"", "\"glow\"")
            .replace("modpack", "shader"),
    );
    s.write(
        "mods/other.toml",
        &hud_entry()
            .replace("\"coords_hud\"", "\"other\"")
            .replace("key = ", "# key = ")
            .replace("signature = \"\"\"", "changelog = \"\"\""),
    );
    let errors = s.build().unwrap_err();
    let has = |part: &str| errors.iter().any(|e| e.contains(part));
    assert!(
        has("cozy 1.0.0: the file isn't the one its sha256 names"),
        "{errors:?}"
    );
    assert!(has("coords_hud 0.1.0: the project has a key"), "{errors:?}");
    // A shader entry is taken now, and checked like the others.
    assert!(
        has("glow 1.0.0: the file isn't the one its sha256 names"),
        "{errors:?}"
    );
    assert!(
        has("other 0.1.0: the file's id is \"coords_hud\""),
        "{errors:?}"
    );
    assert!(
        has("\"lightweight\" is not a category of a shader"),
        "{errors:?}"
    );
    assert!(has("glow: its icon \"icons/cozy.png\""), "{errors:?}");
    assert!(
        has("other: its icon \"icons/coords_hud.png\""),
        "{errors:?}"
    );
    assert_eq!(errors.len(), 7, "{errors:?}");
}

#[test]
fn an_entry_is_named_by_its_id_and_has_only_known_fields() {
    let s = Scratch::new("names");
    s.write("mods/hud.toml", &hud_entry());
    s.write("mods/notes.txt", "");
    s.write("mods/cozy.toml", &format!("{COZY}homepage = \"x\"\n"));
    let errors = load(&s.0.join("repo")).unwrap_err();
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(errors[0].contains("cozy.toml") && errors[0].contains("homepage"));
    assert!(errors[1].contains("must be mods/coords_hud.toml"));
    assert!(errors[2].contains("only <id>.toml"));
}

#[test]
fn a_versions_hash_is_nothing_but_a_hash() {
    let s = Scratch::new("hashes");
    assert_eq!(load(&s.0.join("repo")).unwrap().0.len(), 3);
    let long = format!("{HPACK}0");
    for sha256 in [
        "../../some/file",
        "/etc/hostname",
        "",
        &HPACK.to_uppercase(),
        &HPACK[1..],
        &long,
    ] {
        s.write("mods/cozy.toml", &COZY.replace(HPACK, sha256));
        let errors = load(&s.0.join("repo")).unwrap_err();
        assert_eq!(
            errors,
            [format!(
                "mods/cozy.toml: version 1.0.0: {sha256:?} is not a lowercase hex SHA-256"
            )]
        );
    }
}

#[test]
fn an_entry_written_reads_back() {
    let entry: Entry = toml::from_str(&hud_entry()).unwrap();
    let text = entry.to_toml().unwrap();
    assert_eq!(toml::from_str::<Entry>(&text).unwrap(), entry);
    assert!(text.contains("[[versions]]"), "{text}");
}

#[test]
fn owners_and_owner_ids_must_name_the_same_accounts() {
    let entry = |extra: &str| -> Entry {
        toml::from_str(&hud_entry().replacen("owners = [\"ludovic111\"]", extra, 1)).unwrap()
    };
    let mismatch = |e: &Entry| e.check_fields().iter().any(|m| m.contains("owner_ids"));
    // No IDs yet (older entries), or one ID per login: fine.
    assert!(!mismatch(&entry(r#"owners = ["ludovic111"]"#)));
    assert!(!mismatch(&entry(
        "owner_ids = [136255825, 583231]\nowners = [\"ludovic111\", \"someone\"]"
    )));
    // A co-owner added to `owners` alone would silently not be an owner: refused when it's made.
    assert!(mismatch(&entry(
        "owner_ids = [136255825]\nowners = [\"ludovic111\", \"someone\"]"
    )));
    assert!(mismatch(&entry(
        "owner_ids = [136255825, 583231]\nowners = [\"ludovic111\"]"
    )));
}

#[test]
fn companion_of_must_name_another_project() {
    let base: Entry = toml::from_str(&hud_entry()).unwrap();
    let mut grouped = base.clone();
    grouped.companion_of = Some("glow".into());
    assert!(
        grouped
            .check_fields()
            .iter()
            .all(|m| !m.contains("companion_of"))
    );
    let mut own = base.clone();
    own.companion_of = Some("coords_hud".into());
    assert!(
        own.check_fields()
            .iter()
            .any(|m| m.contains("companion_of is its own id"))
    );
    let mut invalid = base.clone();
    invalid.companion_of = Some("Glow!".into());
    assert!(
        invalid
            .check_fields()
            .iter()
            .any(|m| m.contains("companion_of"))
    );
    // A change of group is pointed out to reviewers (like owners and keys).
    let r = review(
        std::slice::from_ref(&base),
        std::slice::from_ref(&grouped),
        "ludovic111",
    );
    assert!(
        r.notes
            .iter()
            .any(|n| n.contains("its companion group (none) -> glow")),
        "{r:?}"
    );
}

#[test]
fn owner_ids_are_optional_and_kept() {
    // Entries from before IDs were recorded still read, and write no `owner_ids`.
    let old: Entry = toml::from_str(&hud_entry()).unwrap();
    assert!(old.owner_ids.is_empty());
    assert!(!old.to_toml().unwrap().contains("owner_ids"));
    let text = hud_entry().replacen("owners = ", "owner_ids = [583231]\nowners = ", 1);
    let new: Entry = toml::from_str(&text).unwrap();
    assert_eq!(new.owner_ids, [583231]);
    assert_eq!(
        toml::from_str::<Entry>(&new.to_toml().unwrap()).unwrap(),
        new
    );
    // A change of IDs is pointed out to reviewers.
    let r = review(
        std::slice::from_ref(&old),
        std::slice::from_ref(&new),
        "ludovic111",
    );
    assert!(
        r.notes
            .iter()
            .any(|n| n.contains("owner IDs (none) -> 583231")),
        "{r:?}"
    );
}

#[test]
fn a_review_protects_published_files() {
    let base: Entry = toml::from_str(&hud_entry()).unwrap();
    let cozy: Entry = toml::from_str(COZY).unwrap();
    let one = std::slice::from_ref(&base);
    let same = review(one, one, "someone");
    assert_eq!(same, Review::default());

    let mut update = base.clone();
    let mut next = update.versions[0].clone();
    next.version = "0.2.0".into();
    update.versions.insert(0, next);
    let r = review(one, std::slice::from_ref(&update), "ludovic111");
    assert!(r.errors.is_empty(), "{r:?}");
    assert_eq!(r.notes, ["coords_hud: 1 new version(s)"]);
    let r = review(one, &[update], "stranger");
    assert!(r.notes[0].contains("isn't one of its owners"), "{r:?}");

    let mut swapped = base.clone();
    swapped.versions[0].sha256 = HPACK.into();
    swapped.kind = Kind::ResourcePack;
    swapped.key = None;
    let r = review(&[base.clone(), cozy.clone()], &[swapped], "ludovic111");
    assert_eq!(r.errors.len(), 3, "{r:?}");
    assert!(r.errors.iter().any(|e| e.contains("cozy: removed")));
    assert!(r.errors.iter().any(|e| e.contains("never changes")));
    assert!(r.errors.iter().any(|e| e.contains("kind can't change")));
    assert!(r.notes.iter().any(|n| n.contains("signing key")));

    let r = review(&[], &[cozy], "newcomer");
    assert_eq!(r.notes, ["cozy: a new modpack by ludovic111"]);
}

#[test]
fn a_version_taken_down_by_hash_may_leave_its_entry() {
    // A lost signing key: the next version comes under a new key, and the old one is dropped.
    let base: Entry = toml::from_str(&hud_entry()).unwrap();
    let old = base.versions[0].clone();
    let mut rotated = base.clone();
    rotated.versions[0].version = "0.2.0".into();
    rotated.versions[0].sha256 = HPACK.into();
    let down = |id: &str, sha256: &str| Revoked {
        id: id.into(),
        sha256: Some(sha256.into()),
        reason: "signed with a lost key".into(),
        date: "2026-11-09".into(),
    };
    let one = std::slice::from_ref(&base);
    let next = std::slice::from_ref(&rotated);

    let r = review_with_revoked(one, next, &[down("coords_hud", &old.sha256)], "ludovic111");
    assert!(r.errors.is_empty(), "{r:?}");
    assert!(
        r.notes
            .iter()
            .any(|n| n == "coords_hud 0.1.0: leaves the entry, taken down in revoked.toml"),
        "{r:?}"
    );
    // Not taken down, another project's take-down, or a take-down of every version
    // without a hash: still refused.
    for revoked in [
        vec![],
        vec![down("other_mod", &old.sha256)],
        vec![Revoked {
            sha256: None,
            ..down("coords_hud", "")
        }],
    ] {
        let r = review_with_revoked(one, next, &revoked, "ludovic111");
        assert!(
            r.errors
                .iter()
                .any(|e| e.contains("coords_hud 0.1.0: removed")),
            "{revoked:?}: {r:?}"
        );
    }
}

#[test]
fn a_review_refuses_following_a_repository() {
    let pinned: Entry = toml::from_str(COZY).unwrap();
    let follows: Entry = toml::from_str(COZY_REPO).unwrap();
    // A new entry that follows a repository, and a pinned entry turned into one.
    for base in [vec![], vec![pinned.clone()]] {
        let r = review(&base, std::slice::from_ref(&follows), "acme");
        assert!(
            r.errors
                .iter()
                .any(|e| e.contains("doesn't follow repositories")),
            "{r:?}"
        );
    }
    // An entry from before keeps its repository until it is pinned, and may drop it.
    let r = review(
        std::slice::from_ref(&follows),
        std::slice::from_ref(&follows),
        "acme",
    );
    assert!(r.errors.is_empty(), "{r:?}");
    let r = review(&[follows], &[pinned], "acme");
    assert!(
        !r.errors.iter().any(|e| e.contains("repositories")),
        "{r:?}"
    );
}

#[test]
fn a_project_cannot_change_between_mod_and_native_mod() {
    let content: Entry = toml::from_str(&hud_entry()).unwrap();
    let mut native = content.clone();
    native.kind = Kind::NativeMod;
    for (old, new) in [(&content, &native), (&native, &content)] {
        let r = review(
            std::slice::from_ref(old),
            std::slice::from_ref(new),
            "ludovic111",
        );
        assert!(
            r.errors.iter().any(|e| e.contains("kind can't change")),
            "{r:?}"
        );
    }
}

#[test]
fn native_project_rejects_a_content_only_version() {
    let s = Scratch::new("native-kind");
    s.write(
        "mods/coords_hud.toml",
        &hud_entry().replace("kind = \"mod\"", "kind = \"native-mod\""),
    );
    let errors = s.build().unwrap_err();
    assert!(
        errors.iter().any(|e| e.contains("coords_hud 0.1.0:")),
        "{errors:?}"
    );
}

#[test]
fn a_new_icon_is_a_new_address() {
    let s = Scratch::new("icon-address");
    let icon = |s: &Scratch| {
        s.build()
            .unwrap()
            .project("coords_hud")
            .unwrap()
            .icon
            .clone()
            .unwrap()
    };
    let before = icon(&s);
    let (path, version) = before.split_once("?v=").unwrap();
    assert_eq!(
        path,
        "https://horizon-rust.github.io/horizon-mods/icons/coords_hud.png"
    );
    assert_eq!(version.len(), 12, "{before}");
    assert_eq!(icon(&s), before, "the same icon keeps its address");
    s.write_bytes("icons/coords_hud.png", &png(256, 256));
    let after = icon(&s);
    assert!(after.starts_with(path) && after != before, "{after}");
}

#[test]
fn page_fields_and_screenshots_reach_the_index() {
    let s = Scratch::new("page");
    let page = "tags = [\"hud\", \"coordinates\"]\n\
                screenshots = [\"screenshots/coords_hud/1.png\"]\n";
    s.write("mods/coords_hud.toml", &format!("{page}{}", hud_entry()));
    s.write_bytes("screenshots/coords_hud/1.png", &png(1280, 720));
    let built = s.build().unwrap();
    let p = built.project("coords_hud").unwrap();
    assert_eq!(p.categories, ["utility"]);
    assert_eq!(p.tags, ["hud", "coordinates"]);
    assert_eq!(
        p.screenshots,
        ["https://horizon-rust.github.io/horizon-mods/screenshots/coords_hud/1.png"]
    );
    Index::parse(&serde_json::to_string(&built).unwrap()).unwrap();

    // A category of another kind, a screenshot too small, one in another project's folder, one on
    // another host, and an icon that isn't square.
    let bad = "screenshots = [\"screenshots/coords_hud/1.png\", \"screenshots/other/2.png\", \
               \"https://x.test/3.jpg\"]\n";
    let entry = hud_entry().replace("[\"utility\"]", "[\"bloom\"]");
    s.write("mods/coords_hud.toml", &format!("{bad}{entry}"));
    s.write_bytes("screenshots/coords_hud/1.png", &png(100, 100));
    s.write_bytes("icons/coords_hud.png", &png(128, 64));
    let errors = s.build().unwrap_err();
    let has = |part: &str| errors.iter().any(|e| e.contains(part));
    assert!(has("\"bloom\" is not a category of a mod"), "{errors:?}");
    assert!(has("1.png: 100×100 pixels"), "{errors:?}");
    assert!(
        has("\"screenshots/other/2.png\" is neither screenshots/coords_hud/"),
        "{errors:?}"
    );
    assert!(has("the icon is 128×64"), "{errors:?}");
    assert!(
        has("\"https://x.test/3.jpg\" must be kept in the registry"),
        "{errors:?}"
    );
    assert_eq!(errors.len(), 5, "{errors:?}");
}

#[test]
fn only_open_kinds_are_taken() {
    assert!(open(&Kind::Mod).is_ok() && open(&Kind::ResourcePack).is_ok());
    assert!(open(&Kind::Shader).is_ok() && open(&Kind::ShaderPack).is_ok());
    assert!(open(&Kind::DataPack).is_ok());
    assert!(open(&Kind::Other("world".into())).is_err());
    let mut submit: Entry = toml::from_str(COZY).unwrap();
    submit.id = "submit".into();
    let dir = std::env::temp_dir();
    let src = Sources {
        registry: &dir,
        files: &dir,
        release: super::super::FILE_HOST,
        site: "https://x.test/",
        generated: String::new(),
    };
    assert!(project(&submit, &src).unwrap_err()[0].contains("reserved"));
    assert!(plain_version("1.0.0-beta.2") && !plain_version("../1") && !plain_version("1 0"));
    assert!(plain_date("2026-10-24") && !plain_date("24/10/2026"));
}

const COZY_REPO: &str = r#"id = "cozy"
kind = "modpack"
repo = "acme/cozy-pack"
owners = ["acme"]
description = "Coordinates HUD with a calm render distance, played together as one profile."
categories = ["lightweight"]
icon = "icons/cozy.png"
"#;

#[test]
fn the_pack_must_pin_the_release_that_satisfies_its_members() {
    let mut index = sample();
    let mut core = index.projects[0].clone();
    core.id = "core".into();
    core.versions[0].version = "1.0.0".into();
    let mut next = core.versions[0].clone();
    next.version = "2.0.0".into();
    next.file.sha256 = "b".repeat(64);
    core.versions.insert(0, next);
    index.projects.push(core);
    index.projects[0].versions[0]
        .dependencies
        .push(super::super::Requirement {
            id: "core".into(),
            version: "^1".into(),
            sha256: String::new(),
        });
    let pins = |n: usize| {
        let v = &index.project("core").unwrap().versions[n];
        super::super::Requirement {
            id: "core".into(),
            version: v.version.clone(),
            sha256: v.file.sha256.clone(),
        }
    };
    let (wrong, right) = (pins(0), pins(1));
    assert!(check_pack_pins(&index).unwrap_err().contains("core ^1"));
    index.projects[1].versions[0].requires.push(wrong);
    index.check().unwrap();
    assert!(check_pack_pins(&index).unwrap_err().contains("core ^1"));
    index.projects[1].versions[0].requires[1] = right;
    check_pack_pins(&index).unwrap();
}

#[test]
fn optional_libraries_survive_release_publication_without_becoming_requirements() {
    let s = Scratch::new("optional-libraries");
    let mut entry: Entry = toml::from_str(&hud_entry()).unwrap();
    entry.id = "overlay".into();
    entry.name = "Overlay".into();
    entry.repo = Some("acme/overlay".into());
    entry.source = "https://github.com/acme/overlay".into();
    entry.key = None;
    entry.icon = Some("icons/overlay.png".into());
    entry.versions.clear();
    s.write("mods/overlay.toml", &entry.to_toml().unwrap());
    s.write_bytes("icons/overlay.png", &png(128, 128));
    let path = s.0.join("overlay.hmod");
    let manifest = "id='overlay'\nname='Overlay'\nversion='1.0.0'\napi='0.2'\n\
        capabilities=['registries']\n[dependencies]\ncoords_hud='^0.1'\n\
        optional_lib={version='^2.3',optional=true}\n";
    std::fs::write(&path, crate::Package::write_files(manifest, &[]).unwrap()).unwrap();
    let release = Release {
        tag: "v1.0.0",
        asset: "overlay.hmod",
        published: "2026-10-30",
        game: "26.4.1",
        signature: None,
        notes: "",
    };
    let v = release_version(&entry, &release, &path).unwrap();
    let repo = s.0.join("repo");
    let (entries, revoked) = load(&repo).unwrap();
    check_release_dependencies(&repo, &entries, &revoked, &v).unwrap();
    std::fs::create_dir_all(repo.join(CACHE)).unwrap();
    let cache = Cache {
        versions: vec![v],
        ..Cache::default()
    };
    s.write(
        "versions/overlay.json",
        &serde_json::to_string(&cache).unwrap(),
    );
    let text = encode(&s.build().unwrap()).unwrap();
    let index = Index::parse(&text).unwrap();
    let p = index.project("overlay").unwrap();
    let v = index.installable(p, "26.4.1").unwrap();
    assert!(v.requires.is_empty());
    assert_eq!(v.dependencies.len(), 1);
    assert_eq!(v.dependencies[0].id, "coords_hud");
    assert_eq!(v.optional_dependencies.len(), 1);
    assert_eq!(v.optional_dependencies[0].id, "optional_lib");
    assert_eq!(v.optional_dependencies[0].version, "^2.3");
    super::super::check_file(&index, p, v, &path).unwrap();

    let mut changed = v.clone();
    changed.optional_dependencies[0].version = "^3".into();
    assert!(super::super::check_file(&index, p, &changed, &path).is_err());
    // An index written before optional metadata existed is still valid.
    changed.optional_dependencies.clear();
    super::super::check_file(&index, p, &changed, &path).unwrap();
}

#[test]
fn a_project_listed_by_its_repository_takes_its_versions_from_releases() {
    let s = Scratch::new("repo");
    s.write("mods/coords_hud.toml", &hud_entry());
    s.write("mods/cozy.toml", COZY_REPO);
    let hpack = fixtures().join("cozy-1.0.0.hpack");
    let entry: Entry = toml::from_str(COZY_REPO).unwrap();
    // Listed, nothing released yet: not in the index, and not an error.
    let built = s.build().unwrap();
    assert!(built.project("cozy").is_none());
    // The page file fills what the entry leaves out; the entry's own words win.
    let page = page(
        &entry,
        "name = \"Cozy\"\nsummary = \"Calm.\"\nlicense = \"MIT\"\nauthors = [\"Acme\"]\n",
    )
    .unwrap();
    assert!(
        self::page(&entry, "name = \"Cozy\"")
            .unwrap_err()
            .contains("summary")
    );
    assert!(self::page(&entry, "owners = [\"me\"]").is_err());
    let release = |tag, asset, notes| Release {
        tag,
        published: "2026-10-30",
        notes,
        asset,
        game: "26.4.1",
        signature: None,
    };
    let v = release_version(
        &entry,
        &release("v1.0.0", "cozy-1.0.0.hpack", "Notes."),
        &hpack,
    )
    .unwrap();
    assert_eq!(v.version, "1.0.0");
    assert_eq!(v.file.sha256, HPACK);
    assert_eq!(
        v.file.url,
        "https://github.com/acme/cozy-pack/releases/download/v1.0.0/cozy-1.0.0.hpack"
    );
    assert_eq!(v.changelog, "Notes.");
    // A name the launcher can't download, a wrong extension, a project with a key but no signature.
    assert!(release_version(&entry, &release("v1/x", "cozy-1.0.0.hpack", ""), &hpack).is_err());
    assert!(release_version(&entry, &release("v1", "cozy.zip", ""), &hpack).is_err());
    let mut keyed = entry.clone();
    keyed.key = Some("RWTVtuGb/GRXcBf3Re5hzM07EzoStr2sLTJjghJia0xX15ULoZRFFZDb".into());
    assert!(
        release_version(&keyed, &release("v1", "cozy-1.0.0.hpack", ""), &hpack)
            .unwrap_err()
            .contains("sign")
    );
    let cache = Cache {
        page,
        versions: vec![v.clone()],
    };
    std::fs::create_dir_all(s.0.join("repo").join(CACHE)).unwrap();
    s.write(
        "versions/cozy.json",
        &serde_json::to_string(&cache).unwrap(),
    );
    let built = s.build().unwrap();
    let p = built.project("cozy").unwrap();
    assert_eq!(
        (p.name.as_str(), p.authors.clone()),
        ("Cozy", vec!["Acme".to_string()])
    );
    assert_eq!(p.source, "https://github.com/acme/cozy-pack");
    assert_eq!(p.versions, vec![v]);
    // The registry's own words win over the repository's.
    s.write(
        "mods/cozy.toml",
        &format!("{COZY_REPO}name = \"Cozy Pack\"\n"),
    );
    assert_eq!(
        s.build().unwrap().project("cozy").unwrap().name,
        "Cozy Pack"
    );
    // A repository that is not owner/name is refused.
    s.write(
        "mods/cozy.toml",
        &COZY_REPO.replace("acme/cozy-pack", "acme"),
    );
    assert!(
        s.build()
            .unwrap_err()
            .iter()
            .any(|e| e.contains("owner/name"))
    );
}

#[test]
fn native_binaries_round_trip_and_exact_lookup() {
    let scratch = Scratch::new("native-binaries");
    let mut entry: Entry = toml::from_str(&hud_entry()).unwrap();
    let v = &mut entry.versions[0];
    let file = sample().project("coords_hud").unwrap().versions[0]
        .file
        .clone();
    for (build, target) in [
        ("build-a", "x86_64-unknown-linux-gnu"),
        ("build-a", "aarch64-apple-darwin"),
        ("build-b", "x86_64-unknown-linux-gnu"),
        ("build-b", "aarch64-apple-darwin"),
    ] {
        v.native_binaries.push(super::super::NativeBinary {
            build: build.into(),
            target: target.into(),
            file: file.clone(),
        });
    }
    scratch.write("mods/coords_hud.toml", &entry.to_toml().unwrap());
    let index = scratch.build().unwrap();
    assert_eq!(
        index.project("coords_hud").unwrap().versions[0].native_binaries,
        entry.versions[0].native_binaries
    );
    let text = serde_json::to_string(&index).unwrap();
    let decoded = Index::parse(&text).unwrap();
    let v = &decoded.project("coords_hud").unwrap().versions[0];
    assert_eq!(v.native_binaries, entry.versions[0].native_binaries);
    let mut repeated = entry.clone();
    repeated.versions[0]
        .native_binaries
        .push(entry.versions[0].native_binaries[0].clone());
    scratch.write("mods/coords_hud.toml", &repeated.to_toml().unwrap());
    assert!(
        scratch
            .build()
            .unwrap_err()
            .iter()
            .any(|e| e.contains("duplicate native"))
    );
    assert_eq!(
        v.native_binary("build-b", "aarch64-apple-darwin")
            .unwrap()
            .build,
        "build-b"
    );
    assert_eq!(
        v.native_binary("build-c", "aarch64-apple-darwin"),
        Err(super::super::NativeBinaryAbsent)
    );
    assert_eq!(
        v.native_binary("build-a", "x86_64-pc-windows-msvc"),
        Err(super::super::NativeBinaryAbsent)
    );
    let mut duplicate = decoded.clone();
    let v = &mut duplicate
        .projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap()
        .versions[0];
    v.native_binaries.push(v.native_binaries[0].clone());
    assert!(duplicate.check().unwrap_err().contains("duplicate native"));
    for field in ["hash", "signature", "file", "target"] {
        let mut bad = decoded.clone();
        let b = &mut bad
            .projects
            .iter_mut()
            .find(|p| p.id == "coords_hud")
            .unwrap()
            .versions[0]
            .native_binaries[0];
        match field {
            "hash" => b.file.sha256 = "bad".into(),
            "signature" => b.file.signature = Some("bad".into()),
            "file" => b.file.name = "../bad".into(),
            _ => b.target = "Linux".into(),
        }
        assert!(bad.check().is_err(), "{field}");
    }
}

#[test]
fn native_binary_build_limits() {
    let mut index = sample();
    let version = &mut index
        .projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap()
        .versions[0];
    version.native_binaries.push(super::super::NativeBinary {
        build: "a".repeat(128),
        target: "x86_64-unknown-linux-gnu".into(),
        file: version.file.clone(),
    });
    assert!(index.check().is_ok());
    for build in ["a".repeat(129), "build\nid".into()] {
        let mut bad = index.clone();
        bad.projects
            .iter_mut()
            .find(|p| p.id == "coords_hud")
            .unwrap()
            .versions[0]
            .native_binaries[0]
            .build = build;
        assert!(
            bad.check()
                .unwrap_err()
                .contains("invalid native build or canonical target triple")
        );
    }
}
