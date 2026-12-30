use super::*;
use crate::save::{read_dat, write_dat};

fn record(id: &str, version: &str) -> ModRecord {
    ModRecord {
        id: id.into(),
        version: version.into(),
    }
}

fn mods(list: &[(&str, &str)]) -> Tag {
    Tag::List(
        list.iter()
            .map(|(id, version)| {
                Tag::compound([
                    ("ModId", Tag::String((*id).into())),
                    ("ModVersion", Tag::String((*version).into())),
                ])
            })
            .collect(),
    )
}

/// A level.dat root saved with code mods `code`, content mods `content` and block namespaces
/// `namespaces`.
fn root(code: &[(&str, &str)], content: &[(&str, &str)], namespaces: &[&str]) -> Tag {
    Tag::compound([
        (
            "Data",
            Tag::compound([("LevelName", Tag::String("Test".into()))]),
        ),
        ("fml", Tag::compound([("LoadingModList", mods(code))])),
        (
            COMPOUND,
            Tag::compound([
                (CONTENT_MODS, mods(content)),
                (
                    BLOCK_NAMESPACES,
                    Tag::List(
                        namespaces
                            .iter()
                            .map(|n| Tag::String((*n).into()))
                            .collect(),
                    ),
                ),
            ]),
        ),
    ])
}

fn missing_mod(
    id: &str,
    version: &str,
    code: bool,
    content: bool,
    blocks: bool,
    registry: bool,
) -> MissingMod {
    MissingMod {
        id: id.into(),
        saved_version: version.into(),
        current_version: None,
        code,
        content,
        blocks,
        registry,
        plain: Default::default(),
    }
}

/// `root` with a `RegistryNamespaces` record and coverage for the saved mod ids, as a world
/// saved by this version writes.
fn root_with_registry(
    code: &[(&str, &str)],
    content: &[(&str, &str)],
    namespaces: &[&str],
    registry: &[&str],
) -> Tag {
    let mut covered: Vec<&str> = code.iter().chain(content).map(|(id, _)| *id).collect();
    covered.sort_unstable();
    covered.dedup();
    root_with_registry_mods(code, content, namespaces, registry, Some(&covered))
}

/// `root_with_registry` with the `RegistryMods` coverage given (or absent for an older
/// build's tag).
fn root_with_registry_mods(
    code: &[(&str, &str)],
    content: &[(&str, &str)],
    namespaces: &[&str],
    registry: &[&str],
    registry_mods: Option<&[&str]>,
) -> Tag {
    let mut entries = vec![
        (CONTENT_MODS, mods(content)),
        (
            BLOCK_NAMESPACES,
            Tag::List(
                namespaces
                    .iter()
                    .map(|n| Tag::String((*n).into()))
                    .collect(),
            ),
        ),
        (
            REGISTRY_NAMESPACES,
            Tag::List(registry.iter().map(|n| Tag::String((*n).into())).collect()),
        ),
    ];
    if let Some(mods) = registry_mods {
        entries.push((
            REGISTRY_MODS,
            Tag::List(mods.iter().map(|id| Tag::String((*id).into())).collect()),
        ));
    }
    Tag::compound([
        (
            "Data",
            Tag::compound([("LevelName", Tag::String("Test".into()))]),
        ),
        ("fml", Tag::compound([("LoadingModList", mods(code))])),
        (COMPOUND, Tag::compound(entries)),
    ])
}

/// A saved mod still loaded, at `current` instead of `saved`.
fn changed_mod(id: &str, saved: &str, current: &str) -> MissingMod {
    MissingMod {
        id: id.into(),
        saved_version: saved.into(),
        current_version: Some(current.into()),
        code: true,
        content: false,
        blocks: false,
        registry: false,
        plain: Default::default(),
    }
}

/// A code mod and a content mod no longer loaded, each named once with what is lost; a block
/// namespace nothing registers now joins its mod, or stands alone when no saved mod has its id.
/// A changed version, a mod loaded now in either list, and `minecraft` are no loss.
#[test]
fn missing_names_unloaded_mods_and_unregistered_block_namespaces() {
    let saved = root(
        &[
            ("minecraft", "26.3"),
            ("machines", "1.0.0"),
            ("kept", "1.0.0"),
            ("bumped", "1.0.0"),
        ],
        &[("decor", "2.1.0"), ("moved", "1.0.0")],
        &["machines", "decor", "kept", "orphan", "minecraft"],
    );
    let loaded = Loaded {
        code: vec![record("kept", "1.0.0"), record("bumped", "2.0.0")],
        content: vec![record("moved", "1.0.0")],
        namespaces: vec!["kept".into()],
        registry_namespaces: Vec::new(),
        left_out: Vec::new(),
    };
    assert_eq!(
        missing(&saved, &loaded),
        vec![
            missing_mod("decor", "2.1.0", false, true, true, false),
            missing_mod("machines", "1.0.0", true, false, true, false),
            missing_mod("orphan", "", false, false, true, false),
        ]
    );
    // Everything back: nothing is missing.
    let all = Loaded {
        code: vec![
            record("machines", "1.0.0"),
            record("kept", "1.0.0"),
            record("bumped", "2.0.0"),
        ],
        content: vec![record("decor", "2.1.0"), record("moved", "1.0.0")],
        namespaces: vec![
            "decor".into(),
            "kept".into(),
            "machines".into(),
            "orphan".into(),
        ],
        registry_namespaces: Vec::new(),
        left_out: Vec::new(),
    };
    assert!(missing(&saved, &all).is_empty());
}

/// A mod still loaded at another version is named with the version it has now; one missing is
/// not repeated there, `minecraft` and an unchanged version are left out, and [`problems`] lists
/// both kinds by id.
#[test]
fn changed_names_loaded_mods_at_other_versions_with_the_one_now() {
    let saved = root(
        &[
            ("minecraft", "26.3"),
            ("bumped", "1.0.0"),
            ("same", "1.0.0"),
            ("gone", "0.1.0"),
        ],
        &[("content_bumped", "2.0.0")],
        &[],
    );
    let loaded = Loaded {
        code: vec![
            record("bumped", "2.0.0"),
            record("same", "1.0.0"),
            record("content_bumped", "1.5.0"),
        ],
        content: vec![],
        namespaces: vec![],
        registry_namespaces: vec![],
        left_out: Vec::new(),
    };
    assert_eq!(
        changed(&saved, &loaded),
        vec![
            changed_mod("bumped", "1.0.0", "2.0.0"),
            MissingMod {
                code: false,
                content: true,
                ..changed_mod("content_bumped", "2.0.0", "1.5.0")
            },
        ]
    );
    assert!(changed(&Tag::Compound(Default::default()), &loaded).is_empty());
    assert_eq!(
        problems(&saved, &loaded)
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["bumped", "content_bumped", "gone"]
    );
}

/// A mod loaded at another version whose saved block namespace nothing registers now is one
/// entry in problems(), keeping both the version change and the lost blocks.
#[test]
fn problems_combine_a_changed_version_and_lost_blocks_by_mod() {
    let saved = root(&[("machines", "1.0.0")], &[], &["machines"]);
    let loaded = Loaded {
        code: vec![record("machines", "2.0.0")],
        content: vec![],
        namespaces: vec![],
        registry_namespaces: vec![],
        left_out: Vec::new(),
    };
    let combined = problems(&saved, &loaded);
    assert_eq!(
        combined,
        vec![MissingMod {
            current_version: Some("2.0.0".into()),
            blocks: true,
            ..missing_mod("machines", "1.0.0", false, false, true, false)
        }]
    );
    crate::lang::scoped(crate::lang::Language::load(&[], "en_us"), || {
        assert_eq!(
            describe(&changed_mod("machines", "1.0.0", "2.0.0")),
            "machines, saved with 1.0.0, now 2.0.0"
        );
        assert_eq!(
            describe(&combined[0]),
            "machines, saved with 1.0.0, now 2.0.0 (its blocks)"
        );
    });

    // A persistent registry namespace nothing registers now combines the same way.
    let saved = root_with_registry(&[("items", "1.0.0")], &[], &[], &["items"]);
    let loaded = Loaded {
        code: vec![record("items", "2.0.0")],
        content: vec![],
        namespaces: vec![],
        registry_namespaces: vec![],
        left_out: Vec::new(),
    };
    assert_eq!(
        problems(&saved, &loaded),
        vec![MissingMod {
            current_version: Some("2.0.0".into()),
            registry: true,
            plain: Default::default(),
            ..missing_mod("items", "1.0.0", false, false, false, true)
        }]
    );
}

/// A world with neither record (vanilla, or saved before Horizon kept them) has nothing missing,
/// and one with only the code list is checked on that list alone.
#[test]
fn worlds_without_the_records_are_checked_on_what_they_have() {
    let vanilla = Tag::compound([(
        "Data",
        Tag::compound([("LevelName", Tag::String("Vanilla".into()))]),
    )]);
    assert!(missing(&vanilla, &Loaded::default()).is_empty());
    let code_only = Tag::compound([(
        "fml",
        Tag::compound([("LoadingModList", mods(&[("machines", "1.0.0")]))]),
    )]);
    assert_eq!(
        missing(&code_only, &Loaded::default()),
        vec![missing_mod("machines", "1.0.0", true, false, false, false)]
    );
}

/// A world saved with `RegistryNamespaces` counts a gone mod as a loss only when the coverage
/// record names it and none of its namespaces registered persistent content; a HUD-only mod
/// was recorded as code and content, but nothing in the world holds its ids.
#[test]
fn hud_only_mods_are_no_loss_once_registry_namespaces_are_recorded() {
    let saved = root_with_registry(&[("hud", "1.0.0")], &[("hud", "1.0.0")], &[], &[]);
    assert_eq!(
        horizon_records(&saved).registry_mods,
        Some(vec!["hud".into()])
    );
    assert!(missing(&saved, &Loaded::default()).is_empty());
}

/// A save from a build that preserved a stale `RegistryNamespaces` without recording its
/// coverage counts every saved mod as uncovered: a newly added registry-only mod is a loss even
/// though its namespace is absent from the stale tag.
#[test]
fn missing_registry_coverage_counts_saved_mods_as_losses() {
    let stale = root_with_registry_mods(&[("hud", "1.0.0")], &[("hud", "1.0.0")], &[], &[], None);
    assert_eq!(
        missing(&stale, &Loaded::default()),
        vec![missing_mod("hud", "1.0.0", true, true, false, false)]
    );
    let uncovered = root_with_registry_mods(
        &[("hud", "1.0.0"), ("added", "1.0.0")],
        &[],
        &[],
        &[],
        Some(&["hud"]),
    );
    assert_eq!(
        missing(&uncovered, &Loaded::default()),
        vec![missing_mod("added", "1.0.0", true, false, false, false)]
    );
}

/// A namespace with entries in a persistent registry is still a loss, even when it registered
/// no blocks.
#[test]
fn persistent_registry_namespaces_are_still_a_loss() {
    let saved = root_with_registry(&[("items", "1.0.0")], &[], &[], &["items"]);
    assert_eq!(
        missing(&saved, &Loaded::default()),
        vec![missing_mod("items", "1.0.0", true, false, false, true)]
    );
}

/// Data-driven registry files in world registry folders record their namespace; recipes, tags
/// and vanilla files do not.
#[test]
fn registry_entry_namespaces_records_only_world_registry_files() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-registry-entry-namespaces-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    for file in [
        "data/variants/wolf_variant/pale.json",
        "data/variants/cow_sound_variant/moo.json",
        "data/biomes/worldgen/biome/meadow.json",
        "data/recipes_only/recipe/craft.json",
        "data/recipes_only/tags/item/planks.json",
        "data/minecraft/wolf_variant/pale.json",
    ] {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "{}").unwrap();
    }
    let source = horizon_assets::resource_source::ResourceSource::directory(dir.clone());
    assert_eq!(registry_entry_namespaces(&source), ["biomes", "variants"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A world saved before `RegistryNamespaces` existed keeps the old check on every saved mod,
/// HUD-only ones included.
#[test]
fn worlds_saved_before_the_registry_record_keep_the_old_check() {
    let saved = root(&[("hud", "1.0.0")], &[("hud", "1.0.0")], &[]);
    assert_eq!(
        missing(&saved, &Loaded::default()),
        vec![missing_mod("hud", "1.0.0", true, true, false, false)]
    );
}

/// The records and the build marker round-trip through `level.dat` beside the other keys of the
/// compound; a build that does not know its commit removes the marker, and a malformed marker
/// reads as none.
#[test]
fn the_records_and_build_marker_round_trip() {
    let mut data = Tag::compound([(
        COMPOUND,
        Tag::compound([
            ("Other", Tag::Int(7)),
            (BUILD_COMMIT, Tag::String("old".into())),
        ]),
    )]);
    write_with(
        &mut data,
        Some(&[record("decor", "2.1.0")]),
        Some(&["decor".to_owned()]),
        Some(&["decor".to_owned()]),
        Some(&["decor".to_owned()]),
        Some("0123abcd"),
    );
    assert_eq!(
        horizon_records(&data),
        HorizonRecords {
            content_mods: Some(vec![record("decor", "2.1.0")]),
            block_namespaces: Some(vec!["decor".into()]),
            registry_namespaces: Some(vec!["decor".into()]),
            registry_mods: Some(vec!["decor".into()]),
            build_commit: Some("0123abcd".into()),
        }
    );
    assert_eq!(
        data.get(COMPOUND).and_then(|c| c.get("Other")),
        Some(&Tag::Int(7))
    );
    // Before startup says what is loaded, the lists stay; an unknown build drops the marker.
    write_with(&mut data, None, None, None, None, None);
    let kept = horizon_records(&data);
    assert_eq!(kept.content_mods, Some(vec![record("decor", "2.1.0")]));
    assert_eq!(kept.registry_namespaces, Some(vec!["decor".into()]));
    assert_eq!(kept.registry_mods, Some(vec!["decor".into()]));
    assert_eq!(kept.build_commit, None);
    let malformed = Tag::compound([(COMPOUND, Tag::compound([(BUILD_COMMIT, Tag::Int(3))]))]);
    assert_eq!(horizon_records(&malformed).build_commit, None);
    assert_eq!(
        horizon_records(&Tag::Compound(Default::default())),
        HorizonRecords::default()
    );
}

/// An empty registry list is kept for a modded world, so a later open can tell it was checked
/// by this version, while an unmodded save still omits the record.
#[test]
fn an_empty_registry_record_is_kept_only_for_a_modded_world() {
    let mut modded = Tag::compound([(
        COMPOUND,
        Tag::compound([(CONTENT_MODS, list(&[record("hud", "1.0.0")]))]),
    )]);
    write_with(
        &mut modded,
        Some(&[record("hud", "1.0.0")]),
        Some(&[]),
        Some(&[]),
        Some(&["hud".to_owned()]),
        None,
    );
    let records = horizon_records(&modded);
    assert_eq!(records.registry_namespaces, Some(Vec::new()));
    assert_eq!(records.registry_mods, Some(vec!["hud".into()]));

    let mut unmodded = Tag::compound([(
        "Data",
        Tag::compound([("LevelName", Tag::String("Test".into()))]),
    )]);
    write_with(
        &mut unmodded,
        Some(&[]),
        Some(&[]),
        Some(&[]),
        Some(&[]),
        None,
    );
    let records = horizon_records(&unmodded);
    assert_eq!(records.registry_namespaces, None);
    assert_eq!(records.registry_mods, None);
}

/// Checking a world reads it and writes nothing: every byte of its level.dat stays.
#[test]
fn checking_a_world_leaves_its_files_alone() {
    let dir = std::env::temp_dir().join(format!("horizon-world-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("level.dat");
    write_dat(&file, root(&[("machines", "1.0.0")], &[], &["machines"])).unwrap();
    let before = std::fs::read(&file).unwrap();
    assert_eq!(
        missing_in(&dir, &Loaded::default()),
        vec![missing_mod("machines", "1.0.0", true, false, true, false)]
    );
    assert_eq!(
        mismatches_in(&dir, &Loaded::default()).map(|m| m.len()),
        Some(1)
    );
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert!(read_dat(&file).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A resolution of a missing mod takes it off the list; an answer kept for one world is not
/// another's.
#[test]
fn resolutions_and_kept_answers_belong_to_their_mod_and_world() {
    let _answer = TEST_ANSWER.lock().unwrap_or_else(|e| e.into_inner());
    let list = vec![
        missing_mod("decor", "1", false, true, false, false),
        missing_mod("machines", "1", true, false, true, false),
    ];
    let resolved = vec![mod_api::ModMismatchResolution {
        mod_id: "machines".into(),
        resolver: "migrator".into(),
    }];
    assert_eq!(
        unresolved(list, &resolved),
        vec![missing_mod("decor", "1", false, true, false, false)]
    );
    let here = std::env::temp_dir().join(format!("horizon-answer-a-{}", std::process::id()));
    let there = std::env::temp_dir().join(format!("horizon-answer-b-{}", std::process::id()));
    remember_answer(&here, Vec::new(), resolved.clone());
    assert!(!is_confirmed(&here));
    confirm(&there);
    assert!(!is_confirmed(&here));
    confirm(&here);
    assert!(is_confirmed(&here) && !is_confirmed(&there));
    assert_eq!(take_answer(&there), None);
    remember_answer(&here, Vec::new(), resolved.clone());
    assert_eq!(take_answer(&here), Some((Vec::new(), resolved)));
    assert_eq!(take_answer(&here), None);
}

/// A world that keeps no records may hold the blocks of any mod the start left out; one saved since the
/// records exist, or a start that left nothing out, has nothing to ask.
#[test]
fn a_world_without_records_counts_every_mod_left_out() {
    let left_out = Loaded {
        code: vec![record("kept", "1.0.0")],
        left_out: vec!["addon".into(), "extra".into()],
        ..Loaded::default()
    };
    let data = || ("Data", Tag::Compound(Default::default()));
    let old = Tag::compound([data()]);
    let unknown = [
        missing_mod("addon", "", false, false, false, false),
        missing_mod("extra", "", false, false, false, false),
    ];
    assert_eq!(problems(&old, &left_out), unknown);
    assert!(unknown.iter().all(|m| m.unknown() && m.loses_content()));
    crate::lang::scoped(crate::lang::Language::load(&[], "en_us"), || {
        let lines = refusal_lines(&unknown);
        assert_eq!(lines[0], "addon, left out of this start");
        assert!(lines[2].contains("doesn't say which mods") && lines[2].contains(ALLOW_FLAG));
    });

    assert!(problems(&old, &Loaded::default()).is_empty());
    let commit = Tag::compound([(BUILD_COMMIT, Tag::String("abc".into()))]);
    let unmodded = Tag::compound([data(), (COMPOUND, commit)]);
    assert!(problems(&unmodded, &left_out).is_empty());
    // One that names its mods is asked about those alone.
    let named = root(&[("addon", "1.0.0")], &[], &["addon"]);
    assert_eq!(
        problems(&named, &left_out),
        [missing_mod("addon", "1.0.0", true, false, true, false)]
    );
}

/// `without_mod` replacements stay in `level.dat` after their mod is gone, its blocks and items
/// read as the vanilla ones with what they hold, and the question says so (#30612).
#[test]
fn a_removed_mods_blocks_and_items_read_as_the_vanilla_ones_it_named() {
    let pairs = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect::<BTreeMap<_, _>>()
    };
    let declared = Replacements {
        blocks: pairs(&[
            ("plainwoods:barrel", "minecraft:barrel"),
            ("plainwoods:typo", "minecraft:no_such_block"),
        ]),
        items: pairs(&[("plainwoods:barrel", "minecraft:barrel")]),
        partial: Default::default(),
    };
    let blocks = ["minecraft:barrel", "plainwoods:barrel"];
    let items = ["minecraft:barrel", "plainwoods:barrel"];
    let all = declared.resolve(blocks, items, []);
    assert!(!all.blocks.contains_key("plainwoods:typo"));
    assert_eq!(all.coverage("plainwoods"), Plain::All);
    for (blocks, others) in [
        (["plainwoods:barrel", "plainwoods:other"], None),
        (
            ["plainwoods:barrel", "minecraft:barrel"],
            Some("plainwoods"),
        ),
    ] {
        let all_blocks = blocks.into_iter().chain(["minecraft:barrel"]);
        let some = declared.resolve(all_blocks, items, others);
        assert_eq!(some.coverage("plainwoods"), Plain::Some);
    }

    // Saved while the mod is loaded, and again once it is gone.
    let mut saved = root(&[], &[("plainwoods", "1.0.0")], &["plainwoods"]);
    write_replacements(&mut saved, &all, &["plainwoods".to_owned()]);
    write_replacements(&mut saved, &Replacements::default(), &[]);
    assert_eq!(replacements_in(&saved), all);
    let loss = missing(&saved, &Loaded::default());
    assert_eq!(loss.len(), 1);
    assert_eq!(loss[0].plain, Plain::All);

    let dir = std::env::temp_dir().join(format!("horizon-without-mod-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    write_dat(&dir.join("level.dat"), saved.clone()).unwrap();
    let text = |s: &str| Tag::String(s.into());
    let stack = Tag::compound([
        ("id", text("plainwoods:barrel")),
        ("count", Tag::Int(3)),
        (
            "components",
            Tag::compound([("minecraft:custom_name", text("Apples"))]),
        ),
    ]);
    let read = || horizon_items::item_nbt::item_from_nbt(&stack).unwrap();

    install_replacements(&dir, &Loaded::default());
    assert_eq!(
        horizon_world::replaced_ids::block("plainwoods:barrel").as_deref(),
        Some("minecraft:barrel")
    );
    let plain = read();
    assert_eq!((&*plain.item, plain.count), ("minecraft:barrel", 3));
    assert!(plain.extra.is_some(), "the components stay");

    // A stack inside another stack's components reads the same way.
    let bundle = Tag::compound([
        ("id", text("minecraft:bundle")),
        (
            "components",
            Tag::compound([("minecraft:bundle_contents", Tag::List(vec![stack.clone()]))]),
        ),
    ]);
    let saved_bundle = horizon_items::item_nbt::item_to_nbt(
        &horizon_items::item_nbt::item_from_nbt(&bundle).unwrap(),
    );
    let inside = format!("{saved_bundle:?}");
    assert!(!inside.contains("plainwoods"), "{inside}");

    // With the mod loaded, its ids are its own.
    let loaded = Loaded {
        namespaces: vec!["plainwoods".to_owned()],
        ..Loaded::default()
    };
    install_replacements(&dir, &loaded);
    assert_eq!(&*read().item, "plainwoods:barrel");

    // Loaded again without the fields, the record goes.
    write_replacements(
        &mut saved,
        &Replacements::default(),
        &["plainwoods".to_owned()],
    );
    assert_eq!(replacements_in(&saved), Replacements::default());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A replacement without the block's own block entity type is what the load warns about.
#[test]
fn a_replacement_with_another_block_entity_cannot_use_what_the_block_holds() {
    let lost = |id, to| unreadable_block_entity(id, to);
    assert_eq!(
        lost("minecraft:chest", "minecraft:barrel").as_deref(),
        Some("minecraft:chest")
    );
    assert_eq!(
        lost("minecraft:chest", "minecraft:stone").as_deref(),
        Some("minecraft:chest")
    );
    assert_eq!(lost("minecraft:barrel", "minecraft:barrel"), None);
    assert_eq!(lost("minecraft:stone", "minecraft:barrel"), None);

    // Every block has a stand-in either way, but one that cannot use what the block holds leaves
    // the namespace partly covered, so the prompt does not say the contents are kept.
    for (to, coverage) in [
        ("minecraft:chest", Plain::All),
        ("minecraft:barrel", Plain::Some),
    ] {
        let declared = Replacements {
            blocks: [
                ("minecraft:chest", to),
                ("minecraft:barrel", "minecraft:barrel"),
            ]
            .map(|(id, to)| (id.to_owned(), to.to_owned()))
            .into(),
            ..Replacements::default()
        };
        let resolved = declared.resolve(["minecraft:chest", "minecraft:barrel"], [], []);
        assert_eq!(resolved.coverage("minecraft"), coverage, "{to}");
    }
}
