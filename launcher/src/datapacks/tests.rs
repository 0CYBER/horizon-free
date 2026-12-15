use super::*;
use std::io::Write;

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horizon-launcher-datapacks-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn zip_file(path: &Path, files: &[(&str, &str)]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, text) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

const META: &str = r#"{"pack":{"pack_format":88,"description":"More trades"}}"#;

#[test]
fn lists_adds_and_removes_as_the_game_reads_them() {
    let root = scratch("all");
    let world = root.join("saves/My World");
    zip_file(
        &world.join("datapacks/Trades.zip"),
        &[
            ("pack.mcmeta", META),
            ("data/t/function/a.mcfunction", "say hi"),
        ],
    );
    fs::create_dir_all(world.join("datapacks/folder pack")).unwrap();
    fs::write(
        world.join("datapacks/folder pack/pack.mcmeta"),
        r#"{"pack":{"description":{"text":"Mine"}}}"#,
    )
    .unwrap();
    fs::write(world.join("datapacks/readme.txt"), "").unwrap();
    fs::write(
        world.join("datapacks.json"),
        r#"{"enabled":[],"disabled":["file/folder pack","file/Gone.zip"]}"#,
    )
    .unwrap();
    let packs = list(&world);
    let seen: Vec<(&str, &str, bool)> = packs
        .iter()
        .map(|p| (p.file.as_str(), p.description.as_str(), p.enabled))
        .collect();
    assert_eq!(
        seen,
        [
            ("folder pack", "Mine", false),
            ("Trades.zip", "More trades", true)
        ]
    );

    let drops = root.join("drops");
    zip_file(
        &drops.join("Gone.zip"),
        &[("pack.mcmeta", META), ("data/g/tags/x.json", "{}")],
    );
    zip_file(
        &drops.join("Trades.zip"),
        &[("pack.mcmeta", META), ("data/t/function/b.mcfunction", "")],
    );
    zip_file(
        &drops.join("Textures.zip"),
        &[
            ("pack.mcmeta", META),
            ("assets/minecraft/textures/a.png", ""),
        ],
    );
    // A pack disabled before it was taken out comes back on.
    let gone = add(&world, &drops.join("Gone.zip")).unwrap();
    assert!(gone.enabled);
    assert!(!fs::read_to_string(world.join("datapacks.json"))
        .unwrap()
        .contains("Gone.zip"));
    assert_eq!(
        add(&world, &drops.join("Trades.zip")).unwrap().file,
        "Trades (2).zip"
    );
    let refused = add(&world, &drops.join("Textures.zip")).unwrap_err();
    assert!(refused.contains("resource pack"), "{refused}");

    let folder = find(&world, "folder pack").unwrap();
    let trash = root.join("trash");
    std::env::set_var(crate::desktop_seams::TRASH_ENV, &trash);
    remove(&world, &folder).unwrap();
    std::env::remove_var(crate::desktop_seams::TRASH_ENV);
    assert!(trash.join("folder pack/pack.mcmeta").is_file());
    assert!(!fs::read_to_string(world.join("datapacks.json"))
        .unwrap()
        .contains("folder pack"));
    assert_eq!(find(&world, "Trades").unwrap().file, "Trades.zip");
    fs::remove_dir_all(&root).unwrap();
}

/// When the selection lists cannot be written, the add fails and the pack it
/// copied is taken back out: the game must not turn on a pack whose add was
/// reported as failed.
#[cfg(unix)]
#[test]
fn a_failed_add_takes_the_pack_back_out() {
    use std::os::unix::fs::PermissionsExt;
    // Root ignores the read-only mode below, so the write would succeed and
    // this case would test nothing (pattern as in data_location tests).
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    if unsafe { geteuid() } == 0 {
        eprintln!(
            "SKIP a_failed_add_takes_the_pack_back_out: root bypasses chmod;              run as an unprivileged user"
        );
        return;
    }
    let root = scratch("add-cleanup");
    let world = root.join("saves/My World");
    zip_file(
        &world.join("datapacks/Kept.zip"),
        &[
            ("pack.mcmeta", META),
            ("data/k/function/a.mcfunction", "say hi"),
        ],
    );
    fs::write(
        world.join("datapacks.json"),
        r#"{"enabled":[],"disabled":["file/Gone.zip"]}"#,
    )
    .unwrap();
    let drops = root.join("drops");
    zip_file(
        &drops.join("Gone.zip"),
        &[
            ("pack.mcmeta", META),
            ("data/g/function/a.mcfunction", "say hi"),
        ],
    );
    let settings = world.join("datapacks.json");
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o444)).unwrap();
    let result = add(&world, &drops.join("Gone.zip"));
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        result.is_err(),
        "the selection cannot be written: {result:?}"
    );
    assert!(
        !world.join("datapacks/Gone.zip").exists(),
        "the copied pack is gone again"
    );
    assert!(world.join("datapacks/Kept.zip").is_file(), "others stay");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_pack_disabled_in_level_dat_lists_as_off_and_forget_clears_it() {
    use horizon_platform::world::nbt::{Limits, NamedTag, Tag};
    let root = scratch("level-dat");
    let world = root.join("saves/My World");
    fs::create_dir_all(world.join("datapacks/folder pack")).unwrap();
    fs::write(
        world.join("datapacks/folder pack/pack.mcmeta"),
        r#"{"pack":{"description":"Mine"}}"#,
    )
    .unwrap();
    // No `datapacks.json`: the selection is level.dat's `DataPacks`, as a world
    // the migrated game (or vanilla) saved it.
    let ids = |ids: &[&str]| Tag::List(ids.iter().map(|id| Tag::String((*id).into())).collect());
    let root_tag = Tag::compound([(
        "Data",
        Tag::compound([(
            "DataPacks",
            Tag::compound([
                ("Enabled", ids(&["vanilla"])),
                ("Disabled", ids(&["file/folder pack"])),
            ]),
        )]),
    )]);
    let bytes = nbt::write_named(
        &NamedTag {
            name: "".into(),
            tag: root_tag,
        },
        Limits::default(),
    )
    .unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&bytes).unwrap();
    fs::write(world.join("level.dat"), gz.finish().unwrap()).unwrap();
    assert!(!list(&world)[0].enabled);
    forget(&world, "folder pack").unwrap();
    assert!(list(&world)[0].enabled);
    assert!(!world.join("datapacks.json").exists());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn coverage_says_what_runs() {
    let root = scratch("coverage");
    let file = root.join("p.zip");
    zip_file(
        &file,
        &[
            ("pack.mcmeta", META),
            ("data/a/function/x.mcfunction", ""),
            ("data/a/predicate/p.json", "{}"),
            ("data/a/item_modifier/m.json", "{}"),
            ("data/a/tags/item/i.json", "{}"),
            ("data/a/loot_table/l.json", "{}"),
            ("data/a/loot_table/k.json", "{}"),
            ("data/a/worldgen/biome/b.json", "{}"),
            ("data/a/worldgen/world_preset/w.json", "{}"),
            ("assets/a/lang/en_us.json", "{}"),
        ],
    );
    let c = coverage(&file).unwrap();
    assert_eq!(
        c.summary(),
        "Runs its 1 function, 1 item tag, 1 item modifier, 2 loot tables, 1 predicate, 1 \
         worldgen. Not read yet: 1 worldgen world preset."
    );
    let many = Coverage {
        read: Vec::new(),
        unread: (1..=8).map(|n| (format!("kind{n}"), n)).collect(),
    };
    assert_eq!(
        many.not_read(),
        "8 kind8s, 7 kind7s, 6 kind6s, 5 kind5s, 4 kind4s, 3 kind3s and 2 other kinds"
    );
    fs::remove_dir_all(&root).unwrap();
}
