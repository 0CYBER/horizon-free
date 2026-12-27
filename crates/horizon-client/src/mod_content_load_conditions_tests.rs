use super::*;
use horizon_world::conditions::LoadConditions;
/// Only 26.3's canonical worldgen feature folder is admitted.
#[test]
fn worldgen_entry_reads_the_feature_folder() {
    assert_eq!(
        worldgen_entry("data/zinc/worldgen/feature/ore_zinc.json"),
        Some(("worldgen/features.json", "zinc:ore_zinc".to_owned()))
    );
    assert_eq!(
        worldgen_entry("data/zinc/worldgen/biome/foo.json"),
        Some(("worldgen/biomes.json", "zinc:foo".to_owned()))
    );
    // Vanilla's biomes are not read from mods.
    assert_eq!(
        worldgen_entry("data/minecraft/worldgen/biome/plains.json"),
        None
    );
    // A NeoForge data map on biomes is not a biome.
    assert_eq!(
        worldgen_entry("data/zinc/data_maps/worldgen/biome/map_color.json"),
        None
    );
    for folder in ["configured_feature", "nope"] {
        assert_eq!(
            worldgen_entry(&format!("data/zinc/worldgen/{folder}/ore_zinc.json")),
            None
        );
    }
}

#[test]
#[ignore = "daily"]
fn registered_conditions_select_content_root_tags_and_structure_modifiers() {
    let scratch = tempfile::tempdir().unwrap();
    let Some(base) = prepared() else {
        return;
    };
    let inventory =
        horizon_mod_package::enabled::EnabledMods::new([("testmod".into(), mod_api::Side::Both)]);
    let package = folder_mod(
        &scratch.path().join("mod"),
        &[
            ("horizon-mod.toml", &manifest("testmod", "")),
            (
                "data/testmod/tags/block/flag.json",
                r#"{"neoforge:conditions":[{"type":"testmod:flag","value":true}],"values":["minecraft:stone"]}"#,
            ),
            (
                "data/testmod/neoforge/structure_modifier/rabbits.json",
                r#"{"neoforge:conditions":[{"type":"testmod:flag","value":true}],"type":"neoforge:add_spawns","structures":"minecraft:swamp_hut","spawners":{"type":"minecraft:rabbit","weight":3,"minCount":1,"maxCount":1}}"#,
            ),
        ],
    );
    let mut previous: Option<PathBuf> = None;
    for enabled in [true, false] {
        let conditions = LoadConditions::new(["testmod"]).with_lookup(
            BTreeMap::from([("testmod".into(), "testmod".into())]),
            move |name, args| {
                (name == "testmod:flag").then(|| Ok(enabled && args["value"].as_bool().unwrap()))
            },
        );
        let out = super::super::resource_root_with_conditions(
            &base,
            Path::new(""),
            std::slice::from_ref(&package),
            &scratch.path().join("cache"),
            &inventory,
            &conditions,
        )
        .unwrap();
        let tag_file = out.join("data/testmod/tags/block/flag.json");
        assert!(tag_file.exists());
        if enabled {
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(tag_file).unwrap()).unwrap();
            assert_eq!(value["values"], serde_json::json!(["minecraft:stone"]));
            assert!(value.get("neoforge:conditions").is_none());
        }
        let spawns = crate::mobs::spawn_selection::StructureSpawns::load(&out);
        let rabbits = spawns
            .get("minecraft:swamp_hut", "creature")
            .is_some_and(|entry| {
                entry
                    .spawns
                    .iter()
                    .any(|spawn| spawn.entity == "minecraft:rabbit")
            });
        assert_eq!(rabbits, enabled);
        assert_eq!(conditions.check_errors(), Ok(()));
        if let Some(old) = &previous {
            assert_ne!(old, &out);
            assert!(
                old.join("data/testmod/tags/block/flag.json").exists(),
                "old usable root was overwritten"
            );
        }
        previous = Some(out);
    }
}

#[test]
fn code_only_mods_with_registered_conditions_reuse_their_root() {
    let scratch = tempfile::tempdir().unwrap();
    let base = scratch.path().join("base");
    fs::create_dir_all(base.join("assets")).unwrap();
    fs::write(base.join("horizon-resources.json"), b"{}").unwrap();
    let inventory =
        horizon_mod_package::enabled::EnabledMods::new([("codeonly".into(), mod_api::Side::Both)]);
    let roots: Vec<PathBuf> = (0..2)
        .map(|_| {
            let conditions = LoadConditions::new(["codeonly"]).with_lookup(
                BTreeMap::from([("codeonly".into(), "codeonly".into())]),
                |_, _| Some(Ok(true)),
            );
            assert!(conditions.has_registered());
            super::super::resource_root_with_conditions(
                &base,
                Path::new(""),
                &[],
                &scratch.path().join("cache"),
                &inventory,
                &conditions,
            )
            .unwrap()
        })
        .collect();
    assert_ne!(roots[0], base);
    assert_eq!(roots[0], roots[1]);
}

/// A content root, new or used again, reads a folder it only links to from the base's data file.
#[test]
fn a_content_root_reads_the_folders_it_links_to_from_the_base_file() {
    use horizon_core::prepared_files;
    let scratch = tempfile::tempdir().unwrap();
    let base = scratch.path().join("base");
    for folder in ["data/minecraft/recipe", "assets", "worldgen/structure"] {
        fs::create_dir_all(base.join(folder)).unwrap();
    }
    let recipe = "data/minecraft/recipe/stick.json";
    fs::write(base.join("horizon-resources.json"), b"{}").unwrap();
    fs::write(base.join(recipe), b"{}").unwrap();
    prepared_files::write(&base).unwrap();
    // Only the data file still has the first bytes, so a read from the disk shows.
    fs::write(base.join(recipe), b"disk").unwrap();
    let inventory =
        horizon_mod_package::enabled::EnabledMods::new([("codeonly".into(), mod_api::Side::Both)]);
    for start in ["new", "used again"] {
        let root = super::super::resource_root_with_conditions(
            &base,
            Path::new(""),
            &[],
            &scratch.path().join("cache"),
            &inventory,
            &LoadConditions::new(["codeonly"]),
        )
        .unwrap();
        assert_ne!(root, base);
        let read = prepared_files::read(&root.join(recipe)).unwrap();
        assert_eq!(read, b"{}", "{start}");
    }
}

#[test]
fn conditional_base_tag_does_not_gate_later_accepted_layers() {
    let base = r#"{"neoforge:conditions":[{"type":"neoforge:mod_loaded","modid":"code_only"}],"values":["minecraft:stone"]}"#;
    let more = [J::Str("minecraft:dirt".into())];
    for enabled in [false, true] {
        let merged: serde_json::Value = serde_json::from_str(
            &merge_tag(
                Some(base),
                &[TagLayers {
                    values: more.as_slice(),
                    remove: &[],
                }],
                false,
                "conditional",
                &horizon_world::conditions::LoadConditions::new(if enabled {
                    vec!["code_only"]
                } else {
                    vec![]
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            merged["values"],
            serde_json::json!(["minecraft:stone", "minecraft:dirt"])
        );
        assert!(merged.get("neoforge:conditions").is_none());
    }
}

#[test]
fn tags_merge_without_repeats() {
    let vanilla = r#"{"values": ["minecraft:stone"]}"#;
    let more = [
        J::Str("ruby:ruby_block".into()),
        J::Str("minecraft:stone".into()),
    ];
    let merged: serde_json::Value = serde_json::from_str(
        &merge_tag(
            Some(vanilla),
            &[TagLayers {
                values: more.as_slice(),
                remove: &[],
            }],
            false,
            "t",
            &horizon_world::conditions::LoadConditions::vanilla(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        merged["values"],
        serde_json::json!(["minecraft:stone", "ruby:ruby_block", "minecraft:stone"])
    );
    // The first is vanilla's own.
    assert_eq!(merged[super::VANILLA_ENTRIES], 1);
}

#[test]
#[ignore = "daily"]
fn failed_condition_build_removes_generated_staging() {
    let Some(base) = prepared() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let package = folder_mod(
        &scratch.path().join("module"),
        &[
            ("horizon-mod.toml", &manifest("testmod", "")),
            (
                "data/testmod/neoforge/structure_modifier/bad.json",
                r#"{"neoforge:conditions":[{"type":"testmod:flag","value":"bad"}],"values":["minecraft:stone"]}"#,
            ),
        ],
    );
    let conditions = LoadConditions::new([]).with_lookup(
        BTreeMap::from([("testmod".into(), "testmod".into())]),
        |name, _| (name == "testmod:flag").then(|| Err("bad value".into())),
    );
    let out = scratch.path().join("candidate");
    let error = super::super::build_with_conditions(
        &base,
        Path::new(""),
        &[package],
        &out,
        &horizon_mod_package::enabled::EnabledMods::default(),
        &conditions,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("data/testmod/neoforge/structure_modifier/bad.json"),
        "{error}"
    );
    assert!(!out.exists());
    assert!(!scratch.path().join("candidate-tables").exists());
}

#[test]
fn removals_follow_the_tag_file_and_a_replace_drops_them() {
    let vanilla =
        r#"{"values": ["minecraft:stone", "minecraft:dirt"], "remove": ["minecraft:sand"]}"#;
    let ids = |ids: &[&str]| -> Vec<J> { ids.iter().map(|i| J::Str((*i).into())).collect() };
    let merged: serde_json::Value = serde_json::from_str(
        &merge_tag(
            Some(vanilla),
            &[TagLayers {
                values: &ids(&["test:ruby"]),
                remove: &ids(&["minecraft:dirt"]),
            }],
            false,
            "t",
            &LoadConditions::vanilla(),
        )
        .unwrap(),
    )
    .unwrap();
    // The vanilla file's removals apply right after its values, then the
    // mods' adds and removals join `values` in load order, each removal
    // carried as `{"id", "remove": true}`.
    assert_eq!(
        merged["values"],
        serde_json::json!(["minecraft:stone", "minecraft:dirt",
            {"id": "minecraft:sand", "remove": true}, "test:ruby",
            {"id": "minecraft:dirt", "remove": true}])
    );
    assert_eq!(merged["remove"], serde_json::Value::Null);
    let file = "data/minecraft/tags/item/things.json";
    let mut merge = TagMerge::default();
    merge.add("a", file, false, true, &ids(&["a:x"]));
    if let Some((_, remove)) = merge.layers.last_mut() {
        remove.extend(ids(&["minecraft:dirt"]));
    }
    merge.add("b", file, true, true, &ids(&["b:y"]));
    assert!(merge.layers.iter().all(|(_, remove)| remove.is_empty()));
}

#[test]
fn replacing_a_content_tag_keeps_replace_for_lower_layers() {
    let file = "data/c/tags/item/ingots/iron.json";
    let values = [J::Str("minecraft:gold_ingot".into())];
    let mut merge = TagMerge::default();
    merge.add("fixture", file, true, true, &values);
    let merged: serde_json::Value = serde_json::from_str(
        &merge_tag(
            None,
            &merge.layers(),
            merge.replaced,
            file,
            &LoadConditions::vanilla(),
        )
        .unwrap(),
    )
    .unwrap();

    let seed = serde_json::json!({"values": ["minecraft:iron_ingot"]});
    let mut layers = horizon_world::tag_layers::TagLayers::from_file(&seed);
    layers.push(&merged);
    assert_eq!(layers.build(|_| Vec::new()), ["minecraft:gold_ingot"]);
}

/// The order the mods' layers keep: a lower mod's removal, then a higher
/// mod's add of the same entry, ends with the entry in the merged file, and
/// the folder walks it back in.
#[test]
fn a_higher_mod_adds_back_what_a_lower_one_removed() {
    let ids = |ids: &[&str]| -> Vec<J> { ids.iter().map(|i| J::Str((*i).into())).collect() };
    let file = "data/minecraft/tags/item/things.json";
    let mut merge = TagMerge::default();
    merge.add("low", file, false, true, &ids(&["a:x"]));
    if let Some((_, remove)) = merge.layers.last_mut() {
        remove.extend(ids(&["minecraft:sand"]));
    }
    merge.add("high", file, false, true, &ids(&["minecraft:sand", "b:y"]));
    merge.add("last", file, false, true, &[]);
    if let Some((_, remove)) = merge.layers.last_mut() {
        remove.extend(ids(&["minecraft:stone"]));
    }
    merge.add("restore", file, false, true, &ids(&["minecraft:stone"]));
    merge.add("remove-again", file, false, true, &[]);
    if let Some((_, remove)) = merge.layers.last_mut() {
        remove.extend(ids(&["minecraft:stone"]));
    }
    let merged: serde_json::Value = serde_json::from_str(
        &merge_tag(
            Some(r#"{"values": ["minecraft:stone", "minecraft:sand"]}"#),
            &merge.layers(),
            false,
            "t",
            &LoadConditions::vanilla(),
        )
        .unwrap(),
    )
    .unwrap();
    // The fold (TagLayers::build) reads the entries in order: x, sand out,
    // sand back in, y.
    let layers = horizon_world::tag_layers::TagLayers::from_file(&merged);
    assert_eq!(
        layers.build(|_| Vec::new()),
        ["a:x", "minecraft:sand", "b:y"]
    );
}

/// A content root over a made-up base with empty terrain registries: the mods'
/// files, the warnings and the root, kept by the returned folder.
fn terrain_root(mods: &[(&str, &[(&str, &str)])]) -> (tempfile::TempDir, PathBuf, Vec<String>) {
    let scratch = tempfile::tempdir().unwrap();
    let base = scratch.path().join("base");
    fs::create_dir_all(base.join("worldgen")).unwrap();
    for (name, text) in [
        (
            "facts.json",
            r#"{"states":[["minecraft:stone"]],"defaults":{"minecraft:stone":0}}"#,
        ),
        (
            "gameplay-facts.json",
            r#"{"states":[{"item":"minecraft:stone"}]}"#,
        ),
        ("items.json", r#"{"minecraft:stone":{}}"#),
        (
            "registries.json",
            r#"{"minecraft:item":{"entries":{"minecraft:stone":{"protocol_id":0}}},"minecraft:block":{"entries":{"minecraft:stone":{"protocol_id":0}}}}"#,
        ),
    ] {
        fs::write(base.join(name), text).unwrap();
    }
    for name in ["noises", "densities", "settings", "world_presets", "biomes"] {
        fs::write(base.join(format!("worldgen/{name}.json")), "{}").unwrap();
    }
    let mods: Vec<ContentMod> = mods
        .iter()
        .map(|(id, files)| {
            let mod_manifest = manifest(id, "");
            let mut all = vec![("horizon-mod.toml", mod_manifest.as_str())];
            all.extend_from_slice(files);
            folder_mod(&scratch.path().join(id), &all)
        })
        .collect();
    let out = scratch.path().join("root");
    let warnings = super::super::build(
        &base,
        Path::new(""),
        &mods,
        &out,
        &horizon_mod_package::enabled::EnabledMods::default(),
    )
    .unwrap();
    (scratch, out, warnings)
}

fn bundle(root: &Path, name: &str) -> BTreeMap<String, String> {
    let path = root.join(format!("worldgen/{name}.json"));
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn a_mods_own_terrain_reaches_the_generator() {
    let (_scratch, root, warnings) = terrain_root(&[(
        "litho",
        &[
            ("data/litho/worldgen/noise_settings/gameplay.json", "{}"),
            ("data/litho/worldgen/density_function/flat.json", "0.5"),
            ("data/litho/worldgen/world_preset/litho.json", "{}"),
            ("data/litho/dimension_type/tall.json", r#"{"min_y":-128}"#),
            ("data/litho/worldgen/unknown_kind/x.json", "{}"),
        ],
    )]);
    assert!(bundle(&root, "settings").contains_key("litho:gameplay"));
    assert_eq!(bundle(&root, "densities")["litho:flat"], "0.5");
    assert!(bundle(&root, "world_presets").contains_key("litho:litho"));
    assert_eq!(
        bundle(&root, "mod_dimension_types")["litho:tall"],
        r#"{"min_y":-128}"#
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("data/litho/worldgen/unknown_kind/x.json: not read")),
        "{warnings:?}"
    );
}

#[test]
fn a_mods_unreadable_density_function_is_left_out_alone() {
    let (_scratch, root, warnings) = terrain_root(&[
        (
            "alpha",
            &[("data/alpha/worldgen/density_function/a.json", "1.0")],
        ),
        (
            "broken",
            &[(
                "data/broken/worldgen/density_function/b.json",
                r#"{"type":"broken:missing"}"#,
            )],
        ),
        (
            "gamma",
            &[("data/gamma/worldgen/density_function/c.json", "2.0")],
        ),
    ]);
    let densities = bundle(&root, "densities");
    assert_eq!(densities.keys().collect::<Vec<_>>(), ["alpha:a", "gamma:c"]);
    assert!(
        warnings.iter().any(|w| w.starts_with("mod broken:")),
        "{warnings:?}"
    );
}

#[test]
fn a_mods_broken_worldgen_file_is_left_out_alone() {
    let broken = |kind: &str, text: &'static str| (format!("data/broken/{kind}/b.json"), text);
    let files = [
        broken("worldgen/biome", "[]"),
        broken("worldgen/template_pool", r#"{"horizon:add_to":"alpha:a"}"#),
        broken("neoforge/biome_modifier", "{}"),
        broken("neoforge/structure_modifier", "{}"),
    ];
    let files = files.each_ref().map(|(name, text)| (name.as_str(), *text));
    let good = [("data/alpha/worldgen/biome/a.json", "{}")];
    let (_scratch, root, warnings) = terrain_root(&[("alpha", &good), ("broken", &files)]);
    let biomes = bundle(&root, "biomes");
    assert_eq!(biomes.keys().collect::<Vec<_>>(), ["alpha:a"]);
    for (file, _) in files {
        let named = warnings
            .iter()
            .any(|w| w.starts_with(&format!("mod broken: {file}: ")));
        assert!(named, "{file}: {warnings:?}");
    }
}

/// A jar may ship files under `minecraft`: its terrain must not reach
/// vanilla's worlds.
#[test]
fn vanillas_terrain_is_not_read_from_mods() {
    for file in [
        "data/minecraft/worldgen/noise_settings/overworld.json",
        "data/minecraft/worldgen/density_function/overworld/base_3d_noise.json",
        "data/minecraft/dimension_type/overworld.json",
        "data/minecraft/dimension/overworld.json",
    ] {
        assert_eq!(worldgen_entry(file), None, "{file}");
        assert_eq!(mod_layer_entry(file), None, "{file}");
        assert!(ignored_worldgen(file).is_some(), "{file}");
    }
}

/// A mod may name a library mod's density function, whichever comes first.
#[test]
fn a_density_function_may_name_a_later_mods() {
    let (_scratch, root, warnings) = terrain_root(&[
        (
            "alpha",
            &[("data/alpha/worldgen/density_function/a.json", r#""beta:x""#)],
        ),
        (
            "beta",
            &[("data/beta/worldgen/density_function/x.json", "1.0")],
        ),
        (
            "broken",
            &[(
                "data/broken/worldgen/density_function/b.json",
                r#""broken:gone""#,
            )],
        ),
    ]);
    let densities = bundle(&root, "densities");
    assert_eq!(densities.keys().collect::<Vec<_>>(), ["alpha:a", "beta:x"]);
    assert!(
        warnings.iter().any(|w| w.starts_with("mod broken:")),
        "{warnings:?}"
    );
}

/// Two mods that name each other's density functions stay when a third is broken, also when
/// one mentions it in a field the decoder ignores.
#[test]
fn mods_that_need_each_other_survive_a_broken_one() {
    let (_scratch, root, warnings) = terrain_root(&[
        (
            "alpha",
            &[
                (
                    "data/alpha/worldgen/density_function/a.json",
                    r#"{"type":"minecraft:abs","input":"beta:b","comment":"broken:b"}"#,
                ),
                ("data/alpha/worldgen/density_function/d.json", "0.0"),
            ],
        ),
        (
            "beta",
            &[
                ("data/beta/worldgen/density_function/b.json", "1.0"),
                ("data/beta/worldgen/density_function/c.json", r#""alpha:d""#),
            ],
        ),
        (
            "broken",
            &[(
                "data/broken/worldgen/density_function/b.json",
                r#"{"type":"broken:missing"}"#,
            )],
        ),
    ]);
    assert_eq!(
        bundle(&root, "densities").keys().collect::<Vec<_>>(),
        ["alpha:a", "alpha:d", "beta:b", "beta:c"]
    );
    assert!(
        warnings.iter().any(|w| w.starts_with("mod broken:")),
        "{warnings:?}"
    );
}

/// A density function that is not JSON takes the rest of its mod's with it.
#[test]
fn a_malformed_density_function_leaves_out_all_of_its_mods() {
    let (_scratch, root, warnings) = terrain_root(&[
        (
            "alpha",
            &[("data/alpha/worldgen/density_function/a.json", "1.0")],
        ),
        (
            "broken",
            &[
                ("data/broken/worldgen/density_function/bad.json", "{"),
                ("data/broken/worldgen/density_function/good.json", "2.0"),
            ],
        ),
    ]);
    assert_eq!(
        bundle(&root, "densities").keys().collect::<Vec<_>>(),
        ["alpha:a"]
    );
    assert!(
        warnings.iter().any(|w| w.contains("bad.json: left out:")),
        "{warnings:?}"
    );
}

/// Another mod's file of the same id doesn't hide the malformed one, but the mod's own, over
/// its jar's, does.
#[test]
fn a_malformed_density_function_is_replaced_only_by_its_own_mod() {
    let entry = |id: &str, text: &str| (DENSITIES, id.to_owned(), text.to_owned());
    let scratch = tempfile::tempdir().unwrap();
    fs::create_dir_all(scratch.path().join("worldgen")).unwrap();
    for name in [NOISES, DENSITIES] {
        fs::write(scratch.path().join(name), "{}").unwrap();
    }
    let mods = vec![
        (
            "broken".to_owned(),
            vec![entry("shared:x", ""), entry("broken:good", "2.0")],
        ),
        (
            "alpha".to_owned(),
            vec![entry("shared:x", ""), entry("shared:x", "1.0")],
        ),
    ];
    let mut warnings = Vec::new();
    let taken = decodable_densities(scratch.path(), mods, &mut warnings).unwrap();
    assert_eq!(taken, [entry("shared:x", "1.0")]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

/// A broken mod's noise doesn't stand in for the density function of the same id that two mods
/// need of each other.
#[test]
fn a_noise_is_no_density_function_of_the_same_id() {
    let entry = |bundle, id: &str, text: &str| (bundle, id.to_owned(), text.to_owned());
    let scratch = tempfile::tempdir().unwrap();
    fs::create_dir_all(scratch.path().join("worldgen")).unwrap();
    for name in [NOISES, DENSITIES] {
        fs::write(scratch.path().join(name), "{}").unwrap();
    }
    let alpha = vec![
        entry(DENSITIES, "alpha:a", r#""library:b""#),
        entry(DENSITIES, "library:d", "0.0"),
    ];
    let beta = vec![
        entry(DENSITIES, "beta:c", r#""library:d""#),
        entry(DENSITIES, "library:b", "1.0"),
    ];
    let broken = vec![
        entry(NOISES, "library:b", "{}"),
        entry(NOISES, "library:d", "{}"),
    ];
    let mods = [("alpha", alpha), ("beta", beta), ("broken", broken)]
        .map(|(id, entries)| (id.to_owned(), entries));
    let mut warnings = Vec::new();
    let taken = decodable_densities(scratch.path(), mods.into(), &mut warnings).unwrap();
    let ids: Vec<&str> = taken.iter().map(|(_, id, _)| id.as_str()).collect();
    assert_eq!(ids, ["alpha:a", "library:d", "beta:c", "library:b"]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

/// A string the decoder ignores is no reference to the broken mod it names.
#[test]
fn a_mod_that_only_mentions_a_broken_ones_file_stays() {
    let (_scratch, root, _) = terrain_root(&[
        (
            "alpha",
            &[(
                "data/alpha/worldgen/density_function/a.json",
                r#"{"type":"minecraft:abs","input":-1.0,"comment":"broken:b"}"#,
            )],
        ),
        (
            "broken",
            &[(
                "data/broken/worldgen/density_function/b.json",
                r#"{"type":"broken:missing"}"#,
            )],
        ),
    ]);
    assert_eq!(
        bundle(&root, "densities").keys().collect::<Vec<_>>(),
        ["alpha:a"]
    );
}

/// A jar may hold files of any namespace, but not another mod's terrain.
#[test]
fn terrain_in_another_mods_namespace_is_its_owners() {
    let scratch = tempfile::tempdir().unwrap();
    let mods = ["alpha", "beta"].map(|id| {
        let mod_manifest = manifest(id, "");
        folder_mod(
            &scratch.path().join(id),
            &[("horizon-mod.toml", mod_manifest.as_str())],
        )
    });
    let owner = |file: &str| terrain_owner(&mods, &mods[0], file);
    assert_eq!(owner("data/beta/dimension_type/tall.json"), Some("beta"));
    assert_eq!(owner("data/alpha/dimension_type/tall.json"), None);
    assert_eq!(owner("data/library/worldgen/noise/a.json"), None);
}

#[test]
fn a_parameter_list_names_one_of_vanillas_presets() {
    let read = |preset: &str| {
        let text = format!(r#"{{"preset":"{preset}"}}"#);
        readable_terrain(MULTI_NOISE_PARAMETER_LISTS, text.into_bytes())
    };
    for preset in ["overworld", ":overworld", "minecraft:nether"] {
        assert!(read(preset).is_ok(), "{preset}");
    }
    for preset in ["", "minecraft:end", "litho:overworld"] {
        assert!(read(preset).is_err(), "{preset}");
    }
}

#[test]
fn terrain_that_is_not_utf_8_is_refused_with_a_reason() {
    assert!(readable_terrain(DIMENSION_TYPES, vec![b'"', 0xff, b'"']).is_err());
    assert_eq!(
        readable_terrain(DIMENSION_TYPES, b"{}".to_vec()).as_deref(),
        Ok("{}")
    );
}
