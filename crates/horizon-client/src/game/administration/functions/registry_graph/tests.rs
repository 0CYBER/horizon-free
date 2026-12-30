use super::*;
use serde_json::json;

fn predicate(graph: &mut Graph, id: &str, value: Value) {
    graph
        .values
        .insert(Key::element(Registry::Predicate, id.into()), value);
}

fn truth() -> Value {
    json!({"type": "minecraft:all_of", "terms": []})
}

#[test]
fn environment_providers_are_checked_in_the_numeric_context_of_nested_loot() {
    let mut graph = Graph {
        fields: fields::Fields::new(Registries::default()),
        ..Graph::default()
    };
    let key = Key::element(Registry::Modifier, "p:change".into());
    let attribute = |id: &str| json!({"type":"environment_attribute", "attribute":id});
    let from_float = |v: Value| json!({"type":"from_float", "input":v});
    for (count, valid) in [
        (from_float(attribute("gameplay/sky_light_level")), true),
        (from_float(attribute("minecraft:visual/sun_angle")), true),
        (attribute("gameplay/sky_light_level"), false),
        (from_float(attribute("gameplay/fast_lava")), false),
        (from_float(attribute("visual/sky_color")), false),
        (from_float(attribute("other:visual/sun_angle")), false),
        (from_float(json!({"type":"environment_attribute"})), false),
    ] {
        let modifier = json!({"type":"set_count", "count":count});
        graph.values.insert(key.clone(), modifier.clone());
        assert_eq!(graph.validate().is_ok(), valid, "{modifier}");
    }
}

#[test]
fn only_positional_environment_providers_require_an_origin_through_references() {
    let mut graph = Graph::default();
    let provider = Key::element(Registry::Float, "p:sample".into());
    let attribute = |id: &str| json!({"type":"environment_attribute", "attribute":id});
    graph.values.insert(
        Key::element(Registry::Table, "p:trade".into()),
        json!({"type":"minecraft:barter", "pools":[{
            "rolls":{"type":"from_float", "input":"p:sample"}, "entries":[]
        }]}),
    );
    graph
        .values
        .insert(provider.clone(), attribute("gameplay/sky_light_level"));
    assert!(graph.validate().is_ok());
    graph
        .values
        .insert(provider, attribute("visual/water_fog_end_distance"));
    let problem = graph.validate().err().unwrap();
    assert!(
        problem
            .lines
            .iter()
            .any(|line| line.contains("p:sample") && line.contains("minecraft:origin"))
    );
    // `LootItemRandomChanceCondition.validate` skips the chance provider.
    graph.values.insert(
        Key::element(Registry::Table, "p:trade".into()),
        json!({"type":"barter", "pools":[{
            "rolls":1, "condition":{"type":"random_chance", "chance":"p:sample"}, "entries":[]
        }]}),
    );
    assert!(graph.validate().is_ok());
}

#[test]
fn shared_targets_and_unknown_fields_are_not_cycles_or_references() {
    let mut graph = Graph::default();
    predicate(&mut graph, "minecraft:target", truth());
    predicate(
        &mut graph,
        "p:left",
        json!({"type":"any_of", "terms":"target"}),
    );
    predicate(
        &mut graph,
        "p:right",
        json!({"type":"inverted", "term":"target"}),
    );
    predicate(
        &mut graph,
        "p:diamond",
        json!({"type":"all_of", "terms":["p:left", "p:right"],
        "unused": {"condition":"p:missing"}}),
    );
    assert!(graph.validate().is_ok());
}

#[test]
fn malformed_conditions_refuse_binding_and_identify_the_pack_and_path() {
    let mut graph = Graph::default();
    let key = Key::element(Registry::Predicate, "p:ref".into());
    graph.from.insert(key.clone(), "file/test".into());
    let env = "minecraft:environment_attribute_check";
    for (condition, problem) in [
        (json!({"type":"minecraft:no_such"}), "minecraft:no_such"),
        (json!({"type":"no_such"}), "minecraft:no_such"),
        (json!({"type":":no_such"}), "minecraft:no_such"),
        (json!({"type":env, "value":false}), "No key attribute"),
        (
            json!({"type":env, "attribute":"gameplay/fast_lava"}),
            "No key value",
        ),
        (
            json!({"type":env, "attribute":"missing", "value":1}),
            "minecraft:missing",
        ),
        (
            json!({"type":env, "attribute":"gameplay/fast_lava", "value":"true"}),
            "boolean",
        ),
        (
            json!({"type":env, "attribute":"gameplay/sky_light_level", "value":16}),
            "not in range",
        ),
        (json!({"type":"enchantment_active_check"}), "No key active"),
        (
            json!({"type":":enchantment_active_check", "active":1}),
            "Not a boolean",
        ),
    ] {
        graph
            .values
            .insert(key.clone(), json!({"type":"inverted", "term":condition}));
        let error = graph.validate().err().expect("condition was accepted");
        assert!(error.binding);
        assert!(
            error.lines.iter().any(|line| {
                line.contains("data/p/predicate/ref.json from pack file/test")
                    && line.contains("{p:ref@minecraft:predicate}.term")
                    && line.contains(problem)
            }),
            "{condition}: {:?}",
            error.lines
        );
    }
}

#[test]
fn valid_conditions_accept_false_zero_and_extension_types() {
    let mut graph = Graph::default();
    predicate(
        &mut graph,
        "p:ref",
        json!({"type":"all_of", "terms":[
            {"type":"enchantment_active_check", "active":false},
            {"type":"environment_attribute_check", "attribute":":gameplay/fast_lava", "value":false},
            {"type":"environment_attribute_check", "attribute":"gameplay/sky_light_level", "value":0},
            {"type":"mymod:anything"},
            {"type":"random_chance", "chance":1}
        ]}),
    );
    assert!(graph.validate().is_ok());
}

#[test]
fn binding_errors_precede_cycles_and_include_inline_holders() {
    let mut graph = Graph::default();
    predicate(
        &mut graph,
        "p:bad",
        json!({"type":"all_of", "terms":[
        {"type":"inverted", "term":"p:missing"}, "p:absent"]}),
    );
    predicate(
        &mut graph,
        "p:loop",
        json!({"type":"inverted", "term":"p:loop"}),
    );
    let error = graph.validate().err().unwrap();
    assert!(error.binding);
    assert_eq!(
        error.lines,
        [
            "Unbound values in registry ResourceKey[minecraft:root / minecraft:predicate]: [p:absent, p:missing]"
        ]
    );
}

#[test]
fn cycles_keep_the_vanilla_field_paths_from_each_root() {
    let mut graph = Graph::default();
    predicate(
        &mut graph,
        "prg:ref",
        json!({"type":"all_of", "terms":"prg:loop"}),
    );
    predicate(
        &mut graph,
        "prg:loop",
        json!({"type":"inverted", "term":"prg:ref"}),
    );
    let error = graph.validate().err().unwrap();
    assert!(!error.binding);
    assert_eq!(
        error.lines,
        [concat!(
            "Found validation problems in loot data: :\n",
            "  {prg:loop@minecraft:predicate}.term->{prg:ref@minecraft:predicate}.terms[0]: ",
            "[Error] prg:loop of type minecraft:predicate is recursively called\n",
            "  {prg:ref@minecraft:predicate}.terms[0]->{prg:loop@minecraft:predicate}.term: ",
            "[Error] prg:ref of type minecraft:predicate is recursively called",
        )]
    );
}

#[test]
fn cycles_with_a_shared_prefix_branch_at_the_first_distinct_path_element() {
    let mut graph = Graph::default();
    predicate(
        &mut graph,
        "prg:ref",
        json!({"type":"inverted", "term":{"type":"any_of", "terms":[
            {"type":"inverted", "term":"prg:ref"}, "prg:ref"
        ]}}),
    );
    let error = graph.validate().err().unwrap();
    assert_eq!(
        error.lines,
        [concat!(
            "Found validation problems in loot data: {prg:ref@minecraft:predicate}.term.terms:\n",
            "  [0].term: [Error] prg:ref of type minecraft:predicate is recursively called\n",
            "  [1]: [Error] prg:ref of type minecraft:predicate is recursively called",
        )]
    );
}

#[test]
fn tags_expand_nested_optional_entries_and_detect_predicate_recursion() {
    let mut graph = Graph::default();
    predicate(&mut graph, "p:target", truth());
    predicate(
        &mut graph,
        "p:ref",
        json!({"type":"any_of", "terms":"#p:yes"}),
    );
    let yes = Key {
        registry: Registry::Predicate,
        id: "p:yes".into(),
        tag: true,
    };
    let nested = Key {
        id: "p:nested".into(),
        ..yes.clone()
    };
    graph.tags.insert(
        yes.clone(),
        vec![("#p:nested".into(), true), ("p:absent".into(), false)],
    );
    graph
        .tags
        .insert(nested.clone(), vec![("p:target".into(), true)]);
    let tags = graph.validate().ok().unwrap();
    let mut predicates = BTreeMap::from([(
        "p:ref".into(),
        graph.values[&Key::element(Registry::Predicate, "p:ref".into())].clone(),
    )]);
    tags.expand_predicates(&mut predicates);
    assert_eq!(predicates["p:ref"]["terms"], json!(["p:target"]));
    graph.tags.insert(nested, vec![("p:ref".into(), true)]);
    let error = graph.validate().err().unwrap();
    assert!(!error.binding);
    assert_eq!(
        error.lines,
        [concat!(
            "Found validation problems in loot data: {p:ref@minecraft:predicate}.terms",
            "->{#p:yes@ResourceKey[minecraft:root / minecraft:predicate]}[0]: ",
            "[Error] p:ref of type minecraft:predicate is recursively called",
        )]
    );
}

#[test]
fn required_tag_entries_bind_even_when_no_predicate_uses_the_tag() {
    let mut graph = Graph::default();
    let tag = Key {
        registry: Registry::Predicate,
        id: "p:tag".into(),
        tag: true,
    };
    graph.tags.insert(tag, vec![("p:missing".into(), true)]);
    let error = graph.validate().err().unwrap();
    assert_eq!(
        error.lines,
        [
            "Unbound values in registry ResourceKey[minecraft:root / minecraft:predicate]: [p:missing]"
        ]
    );
}

#[test]
fn an_undefined_tag_is_not_an_empty_valid_holder_set() {
    let mut graph = Graph::default();
    predicate(
        &mut graph,
        "p:ref",
        json!({"type":"all_of", "terms":"#p:none"}),
    );
    assert_eq!(
        graph.validate().err().unwrap().lines,
        ["Unbound tags in registry ResourceKey[minecraft:root / minecraft:predicate]: [p:none]"]
    );
}

#[test]
fn missing_predicates_in_other_registries_and_number_providers_refuse_the_candidate() {
    let cases = [
        (
            Registry::Table,
            json!({"pools":[{"rolls":1, "entries":[{
                "type":"loot_table", "value":{"pools":[{"condition":"p:missing", "rolls":1, "entries":[]}]}
            }]}]}),
        ),
        (
            Registry::Modifier,
            json!({"type":"filtered", "item_filter":{}, "on_pass":{
                "type":"set_count", "count":1, "condition":"p:missing"
            }}),
        ),
        (
            Registry::Predicate,
            json!({"type":"int_value_check", "value":1, "test":{
                "type":"conditional", "condition":"p:missing", "on_true":1
            }}),
        ),
        (
            Registry::Float,
            json!({"type":"number_dispatcher", "cases":[{
                "condition":"p:missing", "value":1
            }]}),
        ),
        (
            Registry::Advancement,
            json!({"criteria":{"child":{
                "trigger":"bred_animals", "conditions":{"parent":"p:missing"}
            }}}),
        ),
    ];
    for (registry, value) in cases {
        let mut graph = Graph::default();
        graph
            .values
            .insert(Key::element(registry, "p:root".into()), value);
        assert_eq!(
            graph.validate().err().unwrap().lines,
            [
                "Unbound values in registry ResourceKey[minecraft:root / minecraft:predicate]: [p:missing]"
            ],
            "{}",
            registry.directory()
        );
    }
}

#[test]
fn a_number_and_predicate_can_form_a_cross_registry_cycle() {
    let mut graph = Graph::default();
    predicate(
        &mut graph,
        "p:chance",
        json!({"type":"float_value_check", "value":"p:number", "test":1}),
    );
    graph.values.insert(
        Key::element(Registry::Float, "p:number".into()),
        json!({
            "type":"conditional", "condition":"p:chance", "on_true":1
        }),
    );
    let error = graph.validate().err().unwrap();
    assert!(!error.binding);
    assert!(
        error
            .lines
            .iter()
            .any(|line| line.contains("minecraft:context_float_provider"))
    );
}

#[test]
fn table_entries_bind_appended_items_and_runtime_loot_kinds_only() {
    struct CustomLoot;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for CustomLoot {
        fn loot_function(&self, event: &mut mod_api::LootFunctionEvent<'_>) {
            event.stack.count = 2;
        }
        fn loot_condition(&self, event: &mut mod_api::LootConditionEvent<'_>) {
            event.holds = true;
        }
    }
    let mut registries = Registries::default();
    for (name, ids) in [
        (
            "minecraft:item",
            vec!["minecraft:stone", "minecraft:torch", "aaa:widget"],
        ),
        ("minecraft:loot_condition_type", vec!["minecraft:inverted"]),
        ("minecraft:loot_function_type", vec!["minecraft:set_count"]),
    ] {
        registries.by_registry.entry(name.into()).or_default().ids =
            ids.into_iter().map(String::from).collect();
    }
    let mut graph = Graph {
        fields: fields::Fields::new(registries),
        ..Graph::default()
    };
    let table = Key::element(Registry::Table, "p:table".into());
    graph.values.insert(
        table.clone(),
        json!({"pools":[{"rolls":1,"entries":[{
            "type":"item","name":"aaa:widget","condition":{"type":"aaa:enabled"},
            "modifier":{"type":"aaa:double"}
        }]}]}),
    );
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("aaa", Box::new(CustomLoot))].into(),
        || {
            assert!(graph.validate().is_ok());
            let entry = &mut graph.values.get_mut(&table).unwrap()["pools"][0]["entries"][0];
            entry["name"] = json!("aaa:absent");
            entry["condition"]["type"] = json!("minecraft:no_condition");
            entry["modifier"]["type"] = json!("minecraft:no_function");
            let errors = graph.validate().err().unwrap().lines.join("\n");
            for missing in [
                "aaa:absent",
                "minecraft:no_condition",
                "minecraft:no_function",
            ] {
                assert!(errors.contains(missing), "{errors}");
            }
        },
    );
}

#[test]
fn a_future_container_loot_table_is_bound_without_being_called() {
    let mut graph = Graph::default();
    let table = Key::element(Registry::Table, "p:table".into());
    graph.values.insert(
        table.clone(),
        json!({"modifier":{
            "type":"set_loot_table", "loot_table_id":"p:table"
        }}),
    );
    assert!(graph.validate().is_ok());
    graph.values.get_mut(&table).unwrap()["modifier"]["loot_table_id"] = json!("p:missing");
    assert!(graph.validate().err().unwrap().binding);
}

#[test]
fn invalid_reference_identifiers_are_not_silently_ignored() {
    let mut graph = Graph::default();
    predicate(
        &mut graph,
        "p:ref",
        json!({"type":"inverted", "term":"Not An Id"}),
    );
    let error = graph.validate().err().unwrap();
    assert!(error.binding);
    assert!(error.lines[0].contains("Not An Id"));
}

#[test]
fn codec_only_references_bind_without_following_unchecked_cycles() {
    let mut graph = Graph::default();
    predicate(
        &mut graph,
        "p:chance",
        json!({"type":"random_chance", "chance":{
            "type":"conditional", "condition":"p:chance", "on_true":1
        }}),
    );
    assert!(graph.validate().is_ok());
    predicate(
        &mut graph,
        "p:chance",
        json!({"type":"random_chance", "chance":{
            "type":"conditional", "condition":"p:missing", "on_true":1
        }}),
    );
    assert!(graph.validate().err().unwrap().binding);
}

#[test]
fn only_the_highest_resource_and_replaced_tag_entries_are_admitted() {
    let dir = horizon_client::datapack::temp_folder().unwrap();
    let write = |pack: &str, path: &str, bytes: &[u8]| {
        let path = dir.join(pack).join("data/p").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    write("low", "predicate/target.json", b"not JSON");
    write(
        "low",
        "tags/predicate/yes.json",
        br#"{"values":["p:missing"]}"#,
    );
    write(
        "high",
        "predicate/target.json",
        br#"{"type":"all_of","terms":[]}"#,
    );
    write(
        "high",
        "predicate/ref.json",
        br##"{"type":"any_of","terms":"#p:yes"}"##,
    );
    write(
        "high",
        "tags/predicate/yes.json",
        br#"{"replace":true,"values":["p:target"]}"#,
    );
    let low = DataPack::builtin(&dir.join("low"));
    let high = DataPack::builtin(&dir.join("high"));
    let mod_data = ModData {
        source: &ResourceSource::default(),
        root: &dir,
        items: None,
    };
    let conditions = LoadConditions::default();
    let check = |packs: &[&DataPack]| {
        let none = BTreeMap::new();
        check(
            packs,
            None,
            Registries::default(),
            &conditions,
            &mod_data,
            &none,
        )
    };
    assert!(check(&[&low, &high]).is_ok());
    assert!(check(&[&high, &low]).is_err());
    write(
        "high",
        "tags/predicate/yes.json",
        br#"{"replace":false,"values":["p:target"]}"#,
    );
    assert!(
        check(&[&low, &high])
            .err()
            .unwrap()
            .lines
            .iter()
            .any(|line| line.contains("p:missing"))
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A content mod's bad files are left out, with what only they made valid, and the rest of the mod
/// stays. The same files in a world's pack refuse the load.
#[test]
fn a_mods_bad_files_are_skipped_and_a_world_packs_refuse_the_load() {
    use horizon_assets::resource_source::Resource;
    let vanilla = tempfile::tempdir().unwrap();
    let truth = r#"{"type":"minecraft:all_of","terms":[]}"#;
    let replaced = vanilla
        .path()
        .join("data/minecraft/predicate/replaced.json");
    std::fs::create_dir_all(replaced.parent().unwrap()).unwrap();
    std::fs::write(&replaced, truth).unwrap();
    let files = [
        ("p/predicate/good", truth),
        ("p/predicate/no_type", r#"{"terms":[]}"#),
        (
            "p/predicate/no_active",
            r#"{"type":"enchantment_active_check"}"#,
        ),
        (
            "p/predicate/unbound",
            r#"{"type":"inverted","term":"p:no_type"}"#,
        ),
        ("p/predicate/loop", r#"{"type":"inverted","term":"p:loop"}"#),
        (
            "p/tags/predicate/yes",
            r#"{"values":["p:good","p:missing"]}"#,
        ),
        ("p/loot_table/no_rolls", r#"{"pools":[{"entries":[]}]}"#),
        ("minecraft/predicate/replaced", "[]"),
    ];
    let source = ResourceSource::indexed(
        files
            .map(|(name, text)| {
                let file = Resource::bytes(text.into()).owned_by("doors".into());
                (format!("data/{name}.json"), file)
            })
            .into(),
    );
    let mod_data = ModData {
        source: &source,
        root: vanilla.path(),
        items: None,
    };
    let check = |id: &str| {
        let pack = DataPack::from_source(id.into(), source.clone());
        check(
            &[&pack],
            None,
            Registries::default(),
            &LoadConditions::default(),
            &mod_data,
            &BTreeMap::new(),
        )
    };
    let (_, skipped) = check("vanilla").unwrap();
    let mut predicates = BTreeMap::from(
        [
            "p:good",
            "p:no_type",
            "p:no_active",
            "p:loop",
            "p:unbound",
            "minecraft:replaced",
        ]
        .map(|id| (id.to_owned(), Value::Null)),
    );
    skipped.restore("predicate", &mut predicates);
    let truth = serde_json::from_str(truth).unwrap();
    assert_eq!(
        predicates,
        BTreeMap::from([
            ("p:good".to_owned(), Value::Null),
            ("minecraft:replaced".to_owned(), truth),
        ])
    );
    assert!(skipped.contains("loot_table/p:no_rolls"));
    assert!(check("world").is_err());
    // A data pack a mod registered is no part of the content mods' data, and is a mod's all the same.
    assert!(
        check("mod/p:datapack")
            .unwrap()
            .1
            .contains("loot_table/p:no_rolls")
    );
    assert!(check("file/p").is_err());
}

/// Vanilla's file of a tag and the mods' reach the check as one. Only the entries that name nothing
/// go: those vanilla has too stay, and so do the other mods'. A world pack's own still refuse.
#[test]
fn a_mods_tag_entries_that_name_nothing_leave_the_others() {
    use horizon_assets::resource_source::Resource;
    let truth = r#"{"type":"minecraft:all_of","terms":[]}"#;
    // `minecraft:x` is vanilla's and the first mod's, `one` and `two` are a mod's each.
    let merged = r##"{"values":["minecraft:x","minecraft:x","one:good","one:missing","#one:none",
        "two:good","two:missing","#two:loop","#two:partly"],"horizon:vanilla_entries":1}"##;
    let pack = |id: &str, files: &[(&str, &str)]| {
        let files = files.iter().map(|(name, text)| {
            let file = Resource::bytes((*text).into()).owned_by("one, two".into());
            (format!("data/{name}.json"), file)
        });
        let source = ResourceSource::indexed(files.collect());
        (DataPack::from_source(id.into(), source.clone()), source)
    };
    let (content, source) = pack(
        "vanilla",
        &[
            ("minecraft/predicate/x", truth),
            ("one/predicate/good", truth),
            ("two/predicate/good", truth),
            ("two/predicate/broken", "{}"),
            ("minecraft/tags/predicate/t", merged),
            ("two/tags/predicate/loop", r##"{"values":["#two:loop"]}"##),
            (
                "two/tags/predicate/partly",
                r##"{"values":["two:broken","#two:none","two:good"]}"##,
            ),
            (
                "one/predicate/user",
                r##"{"type":"minecraft:any_of","terms":"#minecraft:t"}"##,
            ),
        ],
    );
    let mod_data = ModData {
        source: &source,
        root: std::path::Path::new(""),
        items: None,
    };
    let conditions = LoadConditions::default();
    let check = |packs: &[&DataPack]| {
        let none = BTreeMap::new();
        check(
            packs,
            None,
            Registries::default(),
            &conditions,
            &mod_data,
            &none,
        )
    };
    let user = || json!({"type":"minecraft:any_of","terms":"#minecraft:t"});
    let (tags, skipped) = check(&[&content]).unwrap();
    let mut predicates = BTreeMap::from([("one:user".to_owned(), user())]);
    tags.expand_predicates(&mut predicates);
    assert_eq!(
        predicates["one:user"]["terms"],
        json!(["minecraft:x", "one:good", "two:good"])
    );
    assert!(skipped.contains("predicate/two:broken"));
    assert!(!skipped.contains("predicate/one:user"));
    let (append, _) = pack(
        "mod/three:pack",
        &[(
            "minecraft/tags/predicate/t",
            r#"{"values":["three:missing","two:good"]}"#,
        )],
    );
    let (tags, _) = check(&[&content, &append]).unwrap();
    let mut predicates = BTreeMap::from([("one:user".to_owned(), user())]);
    tags.expand_predicates(&mut predicates);
    assert_eq!(
        predicates["one:user"]["terms"],
        json!(["minecraft:x", "one:good", "two:good"])
    );

    let (world, _) = pack(
        "world",
        &[(
            "minecraft/tags/predicate/t",
            r#"{"values":["one:missing"]}"#,
        )],
    );
    let error = check(&[&content, &world]).err().unwrap();
    assert!(error.to_string().contains("one:missing"), "{error}");

    // A pack hides the predicate vanilla's own entry names: refused, though the mods name it too.
    let filter =
        r#"{"pack":{},"filter":{"block":[{"namespace":"minecraft","path":"predicate/x.json"}]}}"#;
    let filter = [("pack.mcmeta".to_owned(), Resource::bytes(filter.into()))];
    let hides = DataPack::from_source("world".into(), ResourceSource::indexed(filter.into()));
    let error = check(&[&content, &hides]).err().unwrap();
    assert!(error.to_string().contains("minecraft:x"), "{error}");
}

/// `SequenceFunction.INLINE_CODEC` and `GroupSlotSource.INLINE_CODEC`: a tag stands where one
/// modifier or slot source goes, but not in a list.
#[test]
fn a_modifier_or_slot_source_field_takes_a_tag() {
    let graph = |registry: Registry, element: &str, entry: Value| {
        let mut graph = Graph::default();
        graph.values.insert(
            Key::element(registry, "p:one".into()),
            json!({"type": element}),
        );
        graph.values.insert(
            Key::element(Registry::Table, "p:table".into()),
            json!({"pools": [{"rolls": 1, "entries": [entry]}]}),
        );
        let tag = Key {
            registry,
            id: "p:all".into(),
            tag: true,
        };
        graph.tags.insert(tag, vec![("p:one".into(), true)]);
        graph.validate().is_ok()
    };
    let modifier = |modifier: Value| {
        let entry =
            json!({"type": "minecraft:item", "name": "minecraft:stick", "modifier": modifier});
        graph(Registry::Modifier, "minecraft:discard", entry)
    };
    let slots = |source: Value| {
        let entry = json!({"type": "minecraft:slots", "slot_source": source});
        graph(Registry::Slots, "minecraft:empty", entry)
    };
    for accepts in [&modifier as &dyn Fn(Value) -> bool, &slots] {
        assert!(accepts(json!("#p:all")));
        assert!(!accepts(json!("#p:absent")));
        assert!(!accepts(json!(["#p:all"])));
    }
}

#[test]
fn a_skipped_registered_override_respects_the_packs_filter() {
    use horizon_assets::resource_source::Resource;
    let root = tempfile::tempdir().unwrap();
    let path = "data/minecraft/predicate/x.json";
    let file = root.path().join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, r#"{"type":"all_of","terms":[]}"#).unwrap();
    let vanilla = DataPack::builtin(root.path());
    let filter =
        r#"{"pack":{},"filter":{"block":[{"namespace":"minecraft","path":"predicate/x.json"}]}}"#;
    let upper = DataPack::from_source(
        "mod/p:pack".into(),
        ResourceSource::indexed(
            [
                ("pack.mcmeta".to_owned(), Resource::bytes(filter.into())),
                (path.to_owned(), Resource::bytes(b"{}".to_vec())),
            ]
            .into(),
        ),
    );
    let data = ModData {
        source: &ResourceSource::default(),
        root: root.path(),
        items: None,
    };
    let (_, skipped) = check(
        &[&vanilla, &upper],
        None,
        Registries::default(),
        &LoadConditions::default(),
        &data,
        &BTreeMap::new(),
    )
    .unwrap();
    let mut predicates = BTreeMap::from([("minecraft:x".to_owned(), Value::Null)]);
    skipped.restore("predicate", &mut predicates);
    assert!(predicates.is_empty());
}

#[test]
fn a_mod_predicate_leading_into_a_cycle_survives_the_override_being_skipped() {
    use horizon_assets::resource_source::Resource;
    let pack = |id: &str, files: [(&str, Value); 2]| {
        let files = files.map(|(name, value)| {
            (
                format!("data/p/predicate/{name}.json"),
                Resource::bytes(value.to_string().into_bytes()),
            )
        });
        DataPack::from_source(id.into(), ResourceSource::indexed(files.into()))
    };
    let refers = |id: &str| json!({"type":"inverted","term":id});
    let world = pack("world", [("b", truth()), ("c", refers("p:b"))]);
    let upper = pack("mod/p:pack", [("a", refers("p:b")), ("b", refers("p:c"))]);
    let (_, skipped) = check(
        &[&world, &upper],
        None,
        Registries::default(),
        &LoadConditions::default(),
        &ModData {
            source: &ResourceSource::indexed(Default::default()),
            root: std::path::Path::new(""),
            items: None,
        },
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(skipped.contains("predicate/p:b"));
    assert!(!skipped.contains("predicate/p:a"));
    let mut predicates = BTreeMap::from([("p:b".to_owned(), refers("p:c"))]);
    skipped.restore("predicate", &mut predicates);
    assert_eq!(predicates["p:b"], truth());
}

#[test]
fn loot_pack_binds_model_color_providers_alongside_rgb_triples() {
    use horizon_assets::resource_source::Resource;
    let load = |colors: Value| {
        let table = json!({"pools":[{"rolls":1,"entries":[{
            "type":"minecraft:item","name":"minecraft:stick",
            "modifier":{"type":"minecraft:set_custom_model_data",
                "colors":{"mode":"append","values":colors}}
        }]}]});
        let file = Resource::bytes(table.to_string().into_bytes());
        let source =
            ResourceSource::indexed([("data/p/loot_table/color.json".into(), file)].into());
        let world = DataPack::from_source("world".into(), source);
        check(
            &[&world],
            None,
            Registries::default(),
            &LoadConditions::default(),
            &ModData {
                source: &ResourceSource::default(),
                root: std::path::Path::new(""),
                items: None,
            },
            &BTreeMap::new(),
        )
    };
    load(json!([
        [1, 0, 0],
        [0, 1, 0],
        [0.2, 0.4, 0.6],
        [0.5, 0, 1],
        65280
    ]))
    .unwrap();
    for invalid in [
        json!([1, 0]),
        json!([1, 0, 0, 1]),
        json!([0, "red", 0]),
        json!("p:missing"),
    ] {
        assert!(load(json!([[1, 0, 0], invalid])).is_err(), "{invalid}");
    }
}

/// An advancement whose load conditions ask about items is checked when they hold, as its own
/// loader reads it then, and left alone when they don't.
#[test]
fn an_advancement_asking_about_items_is_checked_when_they_are_there() {
    use horizon_assets::resource_source::Resource;
    struct Cords {
        empty: bool,
    }
    impl ItemFacts for Cords {
        fn item_exists(&self, _: &str) -> Option<bool> {
            None
        }
        fn item_tag_empty(&self, tag: &str) -> Option<bool> {
            (tag == "p:cords").then_some(self.empty)
        }
    }
    let no_criteria = json!({"criteria":{},"neoforge:conditions":[
        {"type":"neoforge:not","value":{"type":"neoforge:tag_empty","tag":"p:cords"}}]});
    let file = Resource::bytes(no_criteria.to_string().into_bytes()).owned_by("p".into());
    let source = ResourceSource::indexed([("data/p/advancement/x.json".to_owned(), file)].into());
    for empty in [false, true] {
        let (_, skipped) = check(
            &[&DataPack::from_source("vanilla".into(), source.clone())],
            None,
            Registries::default(),
            &LoadConditions::default(),
            &ModData {
                source: &source,
                root: std::path::Path::new(""),
                items: Some(&Cords { empty }),
            },
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(skipped.contains("advancement/p:x"), !empty);
    }
}

/// The built-in pack's files read ahead stand for reading that pack, and for no other one.
#[test]
fn files_read_ahead_are_only_used_for_their_own_pack() {
    use horizon_assets::resource_source::Resource;
    let source = |json: Value| {
        let file = Resource::bytes(json.to_string().into_bytes());
        ResourceSource::indexed([("data/p/predicate/x.json".to_owned(), file)].into())
    };
    let good = source(json!({"type":"minecraft:random_chance","chance":0.5}));
    let bad = source(json!({"type":"minecraft:inverted","term":"p:missing"}));
    let valid = |pack: &ResourceSource, prepared: Option<&ResourceSource>| {
        check(
            &[&DataPack::from_source("vanilla".into(), pack.clone())],
            prepared.map(PreparedFiles::read),
            Registries::default(),
            &LoadConditions::default(),
            &ModData {
                source: &ResourceSource::default(),
                root: std::path::Path::new(""),
                items: None,
            },
            &BTreeMap::new(),
        )
        .is_ok()
    };
    for (pack, expected) in [(&good, true), (&bad, false)] {
        for (from, prepared) in [("none", None), ("good", Some(&good)), ("bad", Some(&bad))] {
            assert_eq!(valid(pack, prepared), expected, "read ahead: {from}");
        }
    }
}
