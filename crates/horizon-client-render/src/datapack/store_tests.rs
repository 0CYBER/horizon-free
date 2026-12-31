use super::*;
use horizon_core::nbt::parse_snbt;

#[test]
fn parses_comments_continuations_and_macros() {
    let f = parse_function(
        "a:b",
        "# a comment\n\nsay hi\n  say \\\n  there  \n$say $(who) is $(n)\n$tell $(who) $(who)\n",
    )
    .unwrap();
    assert_eq!(
        f.lines,
        vec![
            FunctionLine::Command("say hi".into()),
            FunctionLine::Command("say there".into()),
            FunctionLine::Macro("say $(who) is $(n)".into()),
            FunctionLine::Macro("tell $(who) $(who)".into()),
        ]
    );
    assert_eq!(f.parameters, ["who", "n"]);
    assert!(
        parse_function("a:b", "/say hi")
            .unwrap_err()
            .contains("did you mean 'say'")
    );
    assert!(
        parse_function("a:b", "//x")
            .unwrap_err()
            .contains("use '#'")
    );
    assert!(parse_function("a:b", "say \\").is_err());
    assert!(parse_function("a:b", "$say $(bad name)").is_err());
}

/// `CommandFunction.checkCommandLineLength`: a line over 2,000,000
/// (UTF-16 units) refuses the whole function, however good the lines
/// around it are; at the limit it still loads.
#[test]
fn a_line_over_the_limit_fails_the_whole_function() {
    let at_limit = "a".repeat(2_000_000);
    assert!(parse_function("a:b", &at_limit).is_ok());
    let over = "a".repeat(2_000_001);
    assert!(parse_function("a:b", &format!("say ok\n{over}")).is_err());
    // A continuation joins into one line before the check.
    let joined = format!("{} \\\n{}", "a".repeat(1_500_000), "a".repeat(600_000));
    assert!(parse_function("a:b", &joined).is_err());
    // An astral character counts as the two UTF-16 units Java counts.
    assert!(parse_function("a:b", &"😀".repeat(1_000_001)).is_err());
    // The check precedes the comment skip.
    assert!(parse_function("a:b", &format!("#{}", "a".repeat(2_000_000))).is_err());
}

#[test]
fn macros_substitute_vanilla_text() {
    let f = parse_function("a:b", "$say $(s) $(i) $(d) $(l) $(b) $(c)\nsay plain").unwrap();
    let args = parse_snbt("{s:\"hi\",i:5,d:1.5d,l:7L,b:1b,c:{x:1}}")
        .unwrap()
        .0;
    let out = f.instantiate(Some(&args)).unwrap();
    assert_eq!(out, ["say hi 5 1.5 7 1 {x:1}", "say plain"]);
    let args = parse_snbt("{s:\"x\",i:1,d:3.0d,l:1L,b:0b,c:{}}").unwrap().0;
    assert_eq!(f.instantiate(Some(&args)).unwrap()[0], "say x 1 3 1 0 {}");
    assert_eq!(
        f.instantiate(None).unwrap_err().0,
        "commands.function.error.missing_arguments"
    );
    let partial = parse_snbt("{s:\"x\"}").unwrap().0;
    assert_eq!(
        f.instantiate(Some(&partial)).unwrap_err().0,
        "commands.function.error.missing_argument"
    );
    // A plain function needs no arguments.
    let plain = parse_function("a:p", "say 1").unwrap();
    assert_eq!(plain.instantiate(None).unwrap(), ["say 1"]);
}

/// `StringTemplate.fromString` throws "No variables in macro" for a `$`
/// line with no `$(…)`, so `FunctionBuilder.addMacro` fails and
/// `ServerFunctionLibrary.reload` leaves the whole file out: `/function`
/// reports it unknown instead of running the line unchanged.
#[test]
fn a_macro_line_without_a_variable_drops_the_whole_file() {
    let dir = std::env::temp_dir().join(format!("hz-datapack-macro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks/macros");
    let write = |p: &str, t: &str| {
        let path = pack.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    };
    write(
        "pack.mcmeta",
        "{\"pack\":{\"description\":\"Macros\",\"pack_format\":1}}",
    );
    // A plain line before and after does not save the file.
    write(
        "data/t/function/novar.mcfunction",
        "say before\n$say hello\nsay after\n",
    );
    write("data/t/function/lone.mcfunction", "$\n");
    // A `$` not followed by `(` is text, not a variable.
    write(
        "data/t/function/dollar.mcfunction",
        "$say $(who) costs $5\n",
    );
    write("data/t/function/plain.mcfunction", "say plain\n");
    let packs = discover(&dir);
    let store = DataStore::load(&[&packs[0]]);
    for id in ["t:novar", "t:lone"] {
        assert!(!store.functions.contains_key(id), "{id} was registered");
        assert!(
            store
                .errors
                .iter()
                .any(|(e, m)| e == id && m.contains("No variables in macro")),
            "{id} has no load error: {:?}",
            store.errors
        );
    }
    let dollar = &store.functions["t:dollar"];
    assert_eq!(dollar.parameters, ["who"]);
    assert!(store.functions.contains_key("t:plain"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn overlays_that_match_the_data_format_lie_over_the_pack() {
    // `Pack.readPackMetadata` keeps the `overlays` entries for the data pack
    // format, and `OverlayedPackResources` reads the last of them first.
    let dir = tempfile::tempdir().unwrap();
    let write = |p: &str, t: &str| {
        let path = dir.path().join("datapacks").join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    };
    write(
        "ov/pack.mcmeta",
        r#"{"pack":{"description":"base","min_format":[94,0],"max_format":[200,0]},
            "overlays":{"entries":[
                {"min_format":[94,0],"max_format":[200,0],"directory":"new"},
                {"min_format":[95,0],"max_format":[100,0],"directory":"old"},
                {"min_format":129,"max_format":129,"directory":"newer"}]}}"#,
    );
    write("ov/data/ov/function/hello.mcfunction", "say base");
    write("ov/data/ov/function/kept.mcfunction", "say kept");
    write(
        "ov/new/pack.mcmeta",
        r#"{"pack":{"description":"overlay"}}"#,
    );
    write("ov/new/data/ov/function/hello.mcfunction", "say overlay");
    write("ov/new/data/ov/function/only.mcfunction", "say only");
    write("ov/new/data/ov/function/both.mcfunction", "say new");
    write("ov/newer/data/ov/function/both.mcfunction", "say newer");
    write("ov/old/data/ov/function/kept.mcfunction", "say old");
    // An overlay section the codec refuses drops the pack.
    write(
        "broken/pack.mcmeta",
        r#"{"pack":{"description":"broken","min_format":94,"max_format":200},
            "overlays":{"entries":[{"min_format":94,"max_format":200,"directory":"a/b"}]}}"#,
    );
    write("broken/data/broken/function/f.mcfunction", "say broken");

    let packs = discover(dir.path());
    assert_eq!(
        packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["file/ov"]
    );
    assert_eq!(packs[0].description(), "base");
    let store = DataStore::load(&[&packs[0]]);
    let said = |id: &str| store.functions.get(id).map(|f| f.lines.clone());
    let say = |text: &str| Some(vec![FunctionLine::Command(format!("say {text}"))]);
    assert_eq!(said("ov:hello"), say("overlay"));
    assert_eq!(said("ov:only"), say("only"));
    assert_eq!(said("ov:both"), say("newer"));
    assert_eq!(said("ov:kept"), say("kept"));
    assert_eq!(store.functions.len(), 4);
}

#[test]
fn an_overlay_cannot_leave_its_pack() {
    // `DIR_VALIDATOR` accepts `..`: the overlay must not read the folder
    // that holds the pack.
    let dir = tempfile::tempdir().unwrap();
    let write = |p: &str, t: &str| {
        let path = dir.path().join("datapacks").join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    };
    write(
        "up/pack.mcmeta",
        r#"{"pack":{"description":"up","min_format":[94,0],"max_format":[200,0]},
            "overlays":{"entries":[{"min_format":[94,0],"max_format":[200,0],"directory":".."}]}}"#,
    );
    write("up/data/up/function/own.mcfunction", "say own");
    write("data/up/function/outside.mcfunction", "say outside");

    let packs = discover(dir.path());
    assert_eq!(
        packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["file/up"]
    );
    let store = DataStore::load(&[&packs[0]]);
    assert!(store.functions.contains_key("up:own"));
    assert!(!store.functions.contains_key("up:outside"));
}

#[test]
fn only_the_top_packs_function_file_counts() {
    let dir = std::env::temp_dir().join(format!("hz-datapack-top-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |pack: &str, p: &str, t: &str| {
        let path = dir.join("datapacks").join(pack).join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    };
    for pack in ["lib", "patch"] {
        write(
            pack,
            "pack.mcmeta",
            "{\"pack\":{\"description\":\"\",\"pack_format\":1}}",
        );
    }
    write("lib", "data/lib/function/tick.mcfunction", "say lib\n");
    write("lib", "data/lib/function/greet.mcfunction", "say lib\n");
    write(
        "lib",
        "data/lib/function/fixed.mcfunction",
        "say broken \\\n",
    );
    write(
        "patch",
        "data/lib/function/tick.mcfunction",
        "say patch \\\n",
    );
    write("patch", "data/lib/function/greet.mcfunction", "$say hi\n");
    write("patch", "data/lib/function/fixed.mcfunction", "say fixed\n");
    let packs = discover(&dir);
    let pack = |id: &str| packs.iter().find(|p| p.id == id).unwrap();
    let store = DataStore::load(&[pack("file/lib"), pack("file/patch")]);
    // The higher pack's broken override removes the function.
    for (id, error) in [
        ("lib:tick", "Line continuation at end of file"),
        ("lib:greet", "No variables in macro"),
    ] {
        assert!(
            !store.functions.contains_key(id),
            "{id} kept the lower copy"
        );
        assert!(
            store
                .errors
                .iter()
                .any(|(e, m)| e == id && m.contains(error)),
            "{id} has no load error: {:?}",
            store.errors
        );
    }
    // A lower pack's broken copy, overridden, is never compiled.
    assert_eq!(
        store.functions["lib:fixed"].lines,
        [FunctionLine::Command("say fixed".into())]
    );
    assert!(
        !store.errors.iter().any(|(e, _)| e == "lib:fixed"),
        "{:?}",
        store.errors
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn packs_provide_functions_and_tags() {
    let dir = std::env::temp_dir().join(format!("hz-datapack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks/mypack");
    let write = |p: &str, t: &str| {
        let path = pack.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    };
    write(
        "pack.mcmeta",
        "{\"pack\":{\"description\":\"Hello\",\"pack_format\":1}}",
    );
    write(
        "data/mine/function/a.mcfunction",
        "say a\nfunction mine:sub/b\n",
    );
    write("data/mine/function/sub/b.mcfunction", "say b");
    write(
        "data/minecraft/tags/function/tick.json",
        "{\"values\":[\"mine:a\",\"#mine:more\",{\"id\":\"mine:gone\",\"required\":false}]}",
    );
    write(
        "data/mine/tags/function/more.json",
        "{\"values\":[\"mine:sub/b\",\"mine:a\"]}",
    );
    write(
        "data/mine/predicate/p.json",
        "{\"condition\":\"minecraft:random_chance\",\"chance\":1}",
    );
    write(
        "data/mine/dialog/config/points.json",
        "{\"type\":\"minecraft:notice\",\"title\":\"Points\"}",
    );
    write("data/mine/dimension_type/pocket.json", "{\"min_y\":-128}");
    let packs = discover(&dir);
    assert_eq!(packs.len(), 1);
    assert_eq!(packs[0].id, "file/mypack");
    assert_eq!(packs[0].description(), "Hello");
    let store = DataStore::load(&[&packs[0]]);
    assert_eq!(store.functions.len(), 2);
    assert!(store.functions.contains_key("mine:sub/b"));
    assert_eq!(
        store.tag_functions("minecraft:tick"),
        ["mine:a", "mine:sub/b"]
    );
    assert!(store.predicates.contains_key("mine:p"));
    // Dialogs reach the synchronized registry through the content files.
    assert_eq!(
        store.files["dialog/mine:config/points"],
        [b"{\"type\":\"minecraft:notice\",\"title\":\"Points\"}".to_vec()]
    );
    // So do dimension types: a client takes a level's build height from them.
    assert_eq!(
        store.files["dimension_type/mine:pocket"],
        [b"{\"min_y\":-128}".to_vec()]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn function_removals_use_finished_members_and_ignore_missing_ids() {
    let mut store = DataStore::default();
    store.functions.insert(
        "t:f".into(),
        Arc::new(Function {
            id: "t:f".into(),
            lines: Vec::new(),
            parameters: Vec::new(),
        }),
    );
    store.function_tags.insert(
        "t:child".into(),
        vec![("t:f".into(), true, false), ("t:f".into(), true, true)],
    );
    store.function_tags.insert(
        "t:parent".into(),
        vec![
            ("t:f".into(), true, false),
            ("#t:child".into(), true, true),
            ("t:missing".into(), true, true),
            ("#t:missing".into(), true, true),
        ],
    );
    assert_eq!(store.tag_functions("t:parent"), ["t:f"]);
    store
        .function_tags
        .insert("t:child".into(), vec![("t:f".into(), true, false)]);
    assert!(store.tag_functions("t:parent").is_empty());
}

#[test]
fn tag_resolution_dedupes_fast_ends_cycles_and_nests_deeply() {
    let mut store = DataStore::default();
    // Every referenced function exists; missing required ones invalidate a tag.
    for id in (0..25_000)
        .map(|i| format!("t:f{i}"))
        .chain(["t:x", "t:y", "t:deep"].map(str::to_owned))
    {
        store.functions.insert(
            id.clone(),
            Arc::new(Function {
                id,
                lines: Vec::new(),
                parameters: Vec::new(),
            }),
        );
    }
    let big: Vec<TagEntryOf> = (0..50_000)
        .map(|i| (format!("t:f{}", i % 25_000), true, false))
        .collect();
    store.function_tags.insert("t:big".into(), big);
    let start = std::time::Instant::now();
    let got = store.tag_functions("t:big");
    assert_eq!(got.len(), 25_000);
    assert_eq!(got[0], "t:f0");
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    // A cycle terminates and keeps first-seen order.
    store.function_tags.insert(
        "t:a".into(),
        vec![("#t:b".into(), true, false), ("t:x".into(), true, false)],
    );
    store.function_tags.insert(
        "t:b".into(),
        vec![("#t:a".into(), true, false), ("t:y".into(), true, false)],
    );
    assert_eq!(store.tag_functions("t:a"), ["t:y", "t:x"]);
    // Nesting deeper than the old cap of 16 still resolves.
    for i in 0..40 {
        store.function_tags.insert(
            format!("d:{i}"),
            vec![(format!("#d:{}", i + 1), true, false)],
        );
    }
    store
        .function_tags
        .insert("d:40".into(), vec![("t:deep".into(), true, false)]);
    assert_eq!(store.tag_functions("d:0"), ["t:deep"]);
}

#[test]
fn tag_resolution_expands_shared_tags_once_and_survives_long_chains() {
    let mut store = DataStore::default();
    for id in ["t:a", "t:b", "t:leaf"] {
        store.functions.insert(
            id.into(),
            Arc::new(Function {
                id: id.into(),
                lines: Vec::new(),
                parameters: Vec::new(),
            }),
        );
    }
    // Each level includes the next one twice: 2^24 visits without memoising.
    for i in 0..24 {
        let next = (format!("#d:{}", i + 1), true, false);
        store
            .function_tags
            .insert(format!("d:{i}"), vec![next.clone(), next]);
    }
    store.function_tags.insert(
        "d:24".into(),
        vec![("t:leaf".into(), true, false), ("t:a".into(), true, false)],
    );
    let start = std::time::Instant::now();
    assert_eq!(store.tag_functions("d:0"), ["t:leaf", "t:a"]);
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    // A shared tag keeps working for a later removal of its members.
    store.function_tags.insert(
        "s:shared".into(),
        vec![("t:a".into(), true, false), ("t:b".into(), true, false)],
    );
    store.function_tags.insert(
        "s:top".into(),
        vec![
            ("#s:shared".into(), true, false),
            ("#s:shared".into(), true, true),
            ("t:b".into(), true, false),
        ],
    );
    assert_eq!(store.tag_functions("s:top"), ["t:b"]);
    // A chain far deeper than any thread stack could recurse through.
    for i in 0..200_000 {
        store.function_tags.insert(
            format!("c:{i:06}"),
            vec![(format!("#c:{:06}", i + 1), true, false)],
        );
    }
    store
        .function_tags
        .insert("c:200000".into(), vec![("t:leaf".into(), true, false)]);
    assert_eq!(store.tag_functions("c:000000"), ["t:leaf"]);
}

/// Every tag adds a function and includes the next: finished lists must not pile up.
#[test]
fn a_chain_of_tags_that_each_add_a_function_resolves_in_order() {
    const N: usize = 3_000;
    let mut store = DataStore::default();
    for i in 0..N {
        let id = format!("f:{i}");
        store.functions.insert(
            id.clone(),
            Arc::new(Function {
                id,
                lines: Vec::new(),
                parameters: Vec::new(),
            }),
        );
        let mut entries = vec![(format!("f:{i}"), true, false)];
        if i + 1 < N {
            entries.push((format!("#c:{}", i + 1), true, false));
        }
        store.function_tags.insert(format!("c:{i}"), entries);
    }
    let got = store.tag_functions("c:0");
    let want: Vec<String> = (0..N).map(|i| format!("f:{i}")).collect();
    assert_eq!(got, want);
    // A root that reads the last 200 levels one after the other (each is a suffix of the
    // first) resolves to the same functions in first-seen order.
    let all: Vec<TagEntryOf> = (0..200)
        .map(|i| (format!("#c:{}", N - 200 + i), true, false))
        .collect();
    store.function_tags.insert("all".into(), all);
    let got = store.tag_functions("all");
    let want: Vec<String> = (N - 200..N).map(|i| format!("f:{i}")).collect();
    assert_eq!(got, want);
}

/// Every reference expanded afresh with the open tags disabled: what a cached list must equal.
fn expanded_afresh(
    store: &DataStore,
    tag: &str,
    open: &mut Vec<String>,
    invalid: &std::collections::HashSet<&str>,
) -> Vec<String> {
    let Some(entries) = store.function_tags.get(tag) else {
        return Vec::new();
    };
    if invalid.contains(tag) || open.iter().any(|o| o == tag) {
        return Vec::new();
    }
    open.push(tag.to_owned());
    let mut out: Vec<String> = Vec::new();
    for (entry, _, remove) in entries {
        if let Some(inner) = entry.strip_prefix('#') {
            let members = if invalid.contains(inner) {
                Vec::new()
            } else {
                expanded_afresh(store, inner, open, invalid)
            };
            if *remove {
                out.retain(|f| !members.contains(f));
            } else {
                for member in members {
                    if !out.contains(&member) {
                        out.push(member);
                    }
                }
            }
        } else if *remove {
            out.retain(|f| f != entry);
        } else if store.functions.contains_key(entry) && !out.contains(entry) {
            out.push(entry.clone());
        }
    }
    open.pop();
    out
}

/// Tags that reach each other, shared tags read by several parents and removals of tags: the
/// cached expansion gives what expanding every reference afresh gives, whatever the cache
/// holds (nothing, a few lists, all of them).
#[test]
fn cached_tag_expansion_matches_expanding_every_reference_afresh() {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % n
    };
    for _ in 0..600 {
        let mut store = DataStore::default();
        for i in 0..4 {
            let id = format!("f:{i}");
            store.functions.insert(
                id.clone(),
                Arc::new(Function {
                    id,
                    lines: Vec::new(),
                    parameters: Vec::new(),
                }),
            );
        }
        for t in 0..6 {
            let entries: Vec<TagEntryOf> = (0..next(6))
                .map(|_| {
                    // `f:4` and `t:6` are never defined.
                    let id = if next(5) < 2 {
                        format!("f:{}", next(5))
                    } else {
                        format!("#t:{}", next(7))
                    };
                    (id, next(6) != 0, next(4) == 0)
                })
                .collect();
            store.function_tags.insert(format!("t:{t}"), entries);
        }
        for root in 0..6 {
            let root = format!("t:{root}");
            let invalid = store.invalid_function_tags(&root);
            let want = expanded_afresh(&store, &root, &mut Vec::new(), &invalid);
            for cap in [0, 1, 2, 3, 5, 8, usize::MAX] {
                assert_eq!(
                    store.expand_with(&root, &invalid, cap),
                    want,
                    "{root} with room for {cap}: {:?}",
                    store.function_tags
                );
            }
        }
    }
}

/// A list reused later, in a removal, while a cycle cut it short on its first walk.
#[test]
fn a_tag_cut_by_an_open_ancestor_is_not_reused_as_whole() {
    let mut store = DataStore::default();
    for id in ["f:1", "f:2", "f:3"] {
        store.functions.insert(
            id.into(),
            Arc::new(Function {
                id: id.into(),
                lines: Vec::new(),
                parameters: Vec::new(),
            }),
        );
    }
    let entry = |id: &str, remove: bool| (id.to_owned(), true, remove);
    // `x` reaches `y`, which reaches `x` again: under `y` it is cut and gives [f:1].
    store.function_tags.insert(
        "t:y".into(),
        vec![entry("#t:x", false), entry("f:2", false)],
    );
    store.function_tags.insert(
        "t:x".into(),
        vec![
            entry("f:1", false),
            entry("#t:y", false),
            entry("f:3", false),
        ],
    );
    store.function_tags.insert(
        "t:root".into(),
        vec![
            entry("#t:y", false),
            entry("#t:x", true),
            entry("f:1", false),
        ],
    );
    let invalid = store.invalid_function_tags("t:root");
    let want = expanded_afresh(&store, "t:root", &mut Vec::new(), &invalid);
    assert_eq!(store.tag_functions("t:root"), want);
    // Reusing `x`'s first, cut list [f:1, f:3] would leave f:2 in front.
    assert_eq!(want, ["f:1"]);
}

#[test]
fn server_json_resources_keep_ordered_stacks_for_conditional_readers() {
    let root =
        std::env::temp_dir().join(format!("horizon-server-json-stacks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let kinds = [
        "enchantment",
        "enchantment_provider",
        "jukebox_song",
        "instrument",
        "predicate",
        "item_modifier",
    ];
    let mut packs = Vec::new();
    for name in ["low", "high"] {
        let folder = root.join(name);
        for kind in kinds {
            let file = folder.join(format!("data/demo/{kind}/nested/entry.json"));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                file,
                serde_json::json!({"layer":name,"neoforge:conditions":[{"type":"unsupported"}]})
                    .to_string(),
            )
            .unwrap();
        }
        packs.push(DataPack::from_source(
            name.into(),
            ResourceSource::directory(folder),
        ));
    }
    let store = DataStore::load(&packs.iter().collect::<Vec<_>>());
    for kind in kinds {
        let versions = &store.files[&format!("{kind}/demo:nested/entry")];
        assert_eq!(versions.len(), 2);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&versions[0]).unwrap()["layer"],
            "low"
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&versions[1]).unwrap()["layer"],
            "high"
        );
    }
    assert!(store.predicates.contains_key("demo:nested/entry"));
    assert!(store.item_modifiers.contains_key("demo:nested/entry"));
    let filtered = DataStore::load_with_conditions(
        &packs.iter().collect::<Vec<_>>(),
        &horizon_world::conditions::LoadConditions::vanilla(),
    );
    assert!(filtered.predicates.is_empty());
    assert!(filtered.item_modifiers.is_empty());
    assert_eq!(filtered.files, store.files);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn command_json_selects_before_conditions_and_function_tags_gate_each_layer() {
    let root =
        std::env::temp_dir().join(format!("horizon-command-conditions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut packs = Vec::new();
    for name in ["low", "high"] {
        let folder = root.join(name);
        let conditions = if name == "high" {
            serde_json::json!([{"type":"neoforge:mod_loaded","modid":"provider"}])
        } else {
            serde_json::json!([])
        };
        for kind in ["predicate", "item_modifier"] {
            let file = folder.join(format!("data/demo/{kind}/entry.json"));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                file,
                serde_json::json!({"layer":name,"neoforge:conditions":conditions}).to_string(),
            )
            .unwrap();
        }
        let dir = folder.join("data/demo/tags/function");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("load.json"), serde_json::json!({"replace":true,"values":[format!("demo:{name}")],"neoforge:conditions":conditions}).to_string()).unwrap();
        std::fs::write(
            dir.join("unknown.json"),
            r#"{"neoforge:conditions":[{"type":"unsupported"}],"replace":true}"#,
        )
        .unwrap();
        packs.push(DataPack::from_source(
            name.into(),
            ResourceSource::directory(folder),
        ));
    }
    let refs = packs.iter().collect::<Vec<_>>();
    let off = DataStore::load_with_conditions(
        &refs,
        &horizon_world::conditions::LoadConditions::vanilla(),
    );
    assert!(off.predicates.is_empty());
    assert!(off.item_modifiers.is_empty());
    assert_eq!(
        off.function_tags["demo:load"],
        [("demo:high".into(), true, false)]
    );
    assert!(off.function_tags["demo:unknown"].is_empty());
    let enabled = horizon_world::conditions::LoadConditions::new(["provider"]);
    let on = DataStore::load_with_conditions(&refs, &enabled);
    assert_eq!(on.predicates["demo:entry"]["layer"], "high");
    assert_eq!(on.item_modifiers["demo:entry"]["layer"], "high");
    assert_eq!(
        on.function_tags["demo:load"],
        [("demo:high".into(), true, false)]
    );
    assert_eq!(on.files, off.files);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn folder_packs_list_the_needed_kinds_in_walk_order() {
    let dir = std::env::temp_dir().join(format!("hz-datapack-kinds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks/p");
    let files = [
        "data/b/function/z.mcfunction",
        "data/b/function/a/y.mcfunction",
        "data/b/loot_table/l.json",
        "data/b/tags/block/t.json",
        "data/b/tags/function/load.json",
        "data/b/predicate/p.json",
        "data/a/item_modifier/m.json",
        "data/a/function/f.mcfunction",
        "data/a/functions/old.mcfunction",
        "data/a/recipe/r.json",
        "data/a/tags/function/tick.json",
        "data/c/worldgen/noise/n.json",
    ];
    for f in files {
        let path = pack.join(f);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "{}").unwrap();
    }
    std::fs::write(pack.join("pack.mcmeta"), "{}").unwrap();
    let p = DataPack::builtin(&pack);
    let kinds = ["function", "item_modifier", "predicate", "tags/function"];
    let wanted: Vec<String> = p
        .list("data/")
        .into_iter()
        .filter(|f| {
            let rest = f.splitn(3, '/').nth(2).unwrap_or_default();
            kinds.iter().any(|k| rest.starts_with(&format!("{k}/")))
        })
        .collect();
    assert_eq!(wanted.len(), 7);
    assert_eq!(p.list_kinds(&kinds), wanted);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn create_world_installs_its_packs() {
    let root = std::env::temp_dir().join(format!("hz-datapack-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (dir, world) = (root.join("mcworld"), root.join("world"));
    let write = |pack: &str, p: &str, t: &str| {
        let path = dir.join(pack).join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    };
    write(
        "fns",
        "pack.mcmeta",
        r#"{"pack":{"description":"fixture","min_format":129,"max_format":129}}"#,
    );
    write("fns", "data/x/function/f.mcfunction", "say hi");
    write(
        "off",
        "pack.mcmeta",
        r#"{"pack":{"description":"fixture","min_format":129,"max_format":129}}"#,
    );
    std::fs::create_dir_all(&dir).unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(dir.join("old.zip")).unwrap());
    zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
        .unwrap();
    std::io::Write::write_all(
        &mut zip,
        br#"{"pack":{"description":"fixture","pack_format":48}}"#,
    )
    .unwrap();
    zip.finish().unwrap();
    let infos = screen_packs(&dir, &root);
    let ids: Vec<&str> = infos.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["file/fns", "file/off", "file/old.zip", "vanilla"]);
    let compat: Vec<_> = infos.iter().map(|p| p.compat).collect();
    use crate::pack_screen::Compat;
    assert_eq!(
        compat,
        [
            Compat::Compatible,
            Compat::Compatible,
            Compat::TooOld,
            Compat::Compatible
        ]
    );
    install(&dir, &world).unwrap();
    let packs = discover(&world);
    let ids: Vec<&str> = packs.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["file/fns", "file/off", "file/old.zip"]);
    let _ = std::fs::remove_dir_all(&root);
}

/// `Pack.readMetaAndCreate` reads a zip pack's metadata as a folder
/// pack's: a zip whose `pack.mcmeta` does not parse, or parses without
/// a description, is dropped rather than loaded with the metadata
/// defaulted away, while a sound zip loads beside a sound folder. The
/// same gate keeps a dropped pack out of the data-pack screen. `install`
/// copies the whole folder, and the new world drops such a pack again.
#[test]
fn a_zip_pack_with_unreadable_metadata_is_dropped() {
    let root =
        std::env::temp_dir().join(format!("hz-datapack-zip-metadata-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let zip_pack = |name: &str, meta: &[u8]| {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(root.join(name)).unwrap());
        zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zip, meta).unwrap();
        zip.finish().unwrap();
    };
    zip_pack("corrupt.zip", b"{");
    zip_pack("nodescription.zip", br#"{"pack":{"pack_format":48}}"#);
    zip_pack(
        "baddescription.zip",
        br#"{"pack":{"description":{},"pack_format":48}}"#,
    );
    zip_pack(
        "sound.zip",
        br#"{"pack":{"description":"fixture","pack_format":48}}"#,
    );
    let folder = root.join("folderpack");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    let bare = root.join("barefolder");
    std::fs::create_dir_all(&bare).unwrap();
    std::fs::write(bare.join("pack.mcmeta"), r#"{"pack":{"pack_format":48}}"#).unwrap();
    let packs = discover_folder(&root);
    let ids: Vec<&str> = packs.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["file/folderpack", "file/sound.zip"]);
    let screened: Vec<String> = screen_packs(&root, &root)
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(screened, ["file/folderpack", "file/sound.zip", "vanilla"]);
    let world = std::env::temp_dir().join(format!(
        "hz-datapack-zip-metadata-world-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&world);
    install(&root, &world).unwrap();
    assert!(world.join("datapacks").join("baddescription.zip").is_file());
    let installed: Vec<String> = discover(&world).into_iter().map(|p| p.id).collect();
    assert_eq!(installed, ["file/folderpack", "file/sound.zip"]);
    let _ = std::fs::remove_dir_all(&world);
    let _ = std::fs::remove_dir_all(&root);
}

/// A mod's registry folders are listed per pack, lowest pack first, and only the declared
/// registries' `.json` files, in any entry namespace.
#[test]
fn registry_files_list_the_declared_folders_in_pack_order() {
    let root = std::env::temp_dir().join(format!("horizon-registry-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut packs = Vec::new();
    for name in ["low", "high"] {
        let folder = root.join(name);
        for file in [
            "data/example/example/spell/fire.json",
            "data/addon/example/spell/nested/ice.json",
            "data/addon/example/other/skip.json",
            "data/addon/example/spell/note.txt",
            "data/addon/example/spellbook/skip.json",
        ] {
            let path = folder.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, name).unwrap();
        }
        packs.push(DataPack::from_source(
            name.into(),
            ResourceSource::directory(folder),
        ));
    }
    let refs = packs.iter().collect::<Vec<_>>();
    let files = registry_files(&refs, &[("example", "spell")], true, |_, _, _| true).unwrap();
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "data/addon/example/spell/nested/ice.json",
            "data/example/example/spell/fire.json"
        ]
    );
    assert_eq!(
        files["data/example/example/spell/fire.json"],
        vec![("high".to_owned(), b"high".to_vec())]
    );
    assert!(
        registry_files(&refs, &[], true, |_, _, _| true)
            .unwrap()
            .is_empty()
    );
    // Oversized losing files are never read; an oversized winner is retained
    // only as the bounded refusal prefix, not as its full payload.
    let path = "data/example/example/spell/fire.json";
    std::fs::write(root.join("low").join(path), vec![b' '; 1_048_577]).unwrap();
    let files = registry_files(&refs, &[("example", "spell")], true, |_, _, _| true).unwrap();
    assert_eq!(files[path], vec![("high".to_owned(), b"high".to_vec())]);
    std::fs::write(root.join("high").join(path), vec![b' '; 1_048_578]).unwrap();
    let files = registry_files(&refs, &[("example", "spell")], true, |_, _, _| true).unwrap();
    assert_eq!(files[path].len(), 1);
    assert_eq!(files[path][0].1.len(), 1_048_577);
    let _ = std::fs::remove_dir_all(&root);
}
