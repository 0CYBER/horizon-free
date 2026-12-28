use super::*;
use serde_json::json;

#[test]
#[ignore = "daily"]
fn failed_pack_selection_keeps_the_live_library_and_saved_selection() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let dir = datapack::temp_folder().unwrap();
        let write_pack = |name: &str, predicate: serde_json::Value| {
            let pack = dir.join("datapacks").join(name);
            std::fs::create_dir_all(pack.join("data/prg/predicate")).unwrap();
            let metadata = json!({
                "pack": {
                    "description": "registry admission test",
                    "min_format": [121, 0],
                    "max_format": [121, 0]
                }
            });
            std::fs::write(pack.join("pack.mcmeta"), metadata.to_string()).unwrap();
            std::fs::write(
                pack.join(format!("data/prg/predicate/{name}.json")),
                predicate.to_string(),
            )
            .unwrap();
        };
        write_pack("base", json!({"type":"all_of", "terms":[]}));
        write_pack("extra", json!({"type":"inverted", "term":"prg:missing"}));
        let settings =
            json!({"enabled":["vanilla", "file/base"], "disabled":["file/extra"]}).to_string();
        let settings_path = dir.join("datapacks.json");
        std::fs::write(&settings_path, &settings).unwrap();
        game.world_root = dir.clone();
        game.reload_datapacks(false, &game.level.enabled_features.clone())
            .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        game.fns.schedule.schedule("prg:later", 100);
        let expected = vec![("prg:later", 100, 1)];
        // The first successful discovery records disabled built-in experiments.
        // A refused activation must retain that exact saved selection.
        let settings = std::fs::read_to_string(&settings_path).unwrap();

        assert!(!game.run_command("datapack enable \"file/extra\""));
        assert_eq!(game.fns.enabled, ["file/base"]);
        assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), settings);
        assert!(game.fns.store.predicates.contains_key("prg:base"));
        assert!(!game.fns.store.predicates.contains_key("prg:extra"));
        assert_eq!(game.fns.schedule.iter().collect::<Vec<_>>(), expected);

        // The references bind now, but a later recipe failure must roll back
        // the very same state as the registry graph failure.
        write_pack("extra", json!({"type":"all_of", "terms":["prg:base"]}));
        let recipe = dir.join("datapacks/extra/data/prg/recipe/bad.json");
        std::fs::create_dir_all(recipe.parent().unwrap()).unwrap();
        std::fs::write(
            &recipe,
            r#"{"type":"stonecutting","ingredient":"stone","result":"prg:missing"}"#,
        )
        .unwrap();
        assert!(!game.run_command("datapack enable \"file/extra\""));
        assert_eq!(game.fns.enabled, ["file/base"]);
        assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), settings);
        assert!(game.fns.store.predicates.contains_key("prg:base"));
        assert!(!game.fns.store.predicates.contains_key("prg:extra"));
        assert_eq!(game.fns.schedule.iter().collect::<Vec<_>>(), expected);

        // Repair the available pack. Enabling now commits both its library and selected id.
        std::fs::remove_file(recipe).unwrap();
        assert!(game.run_command("datapack enable \"file/extra\""));
        assert_eq!(game.fns.enabled, ["file/base", "file/extra"]);
        assert!(game.fns.store.predicates.contains_key("prg:extra"));
        let committed = std::fs::read_to_string(&settings_path).unwrap();
        assert_ne!(committed, settings);

        // Disabling the provider would break the newly admitted dependent pack, so retain both.
        assert!(!game.run_command("datapack disable \"file/base\""));
        assert_eq!(game.fns.enabled, ["file/base", "file/extra"]);
        assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), committed);
        assert!(game.fns.store.predicates.contains_key("prg:base"));
        assert_eq!(game.fns.schedule.iter().collect::<Vec<_>>(), expected);
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// `DataPackCommand.listAvailablePacks` runs `PackRepository.reload` first: a
/// pack copied into the world while it runs becomes available (and
/// `/datapack enable` finds it), and a removed one leaves the list.
#[test]
#[ignore = "daily"]
fn datapack_list_rescans_the_world_folder() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let dir = datapack::temp_folder().unwrap();
        let write_pack = |name: &str| {
            let pack = dir.join("datapacks").join(name);
            std::fs::create_dir_all(pack.join("data/prl/predicate")).unwrap();
            let metadata = json!({
                "pack": {
                    "description": "list rescan test",
                    "min_format": [121, 0],
                    "max_format": [121, 0]
                }
            });
            std::fs::write(pack.join("pack.mcmeta"), metadata.to_string()).unwrap();
            std::fs::write(
                pack.join(format!("data/prl/predicate/{name}.json")),
                json!({"type":"all_of", "terms":[]}).to_string(),
            )
            .unwrap();
        };
        write_pack("base");
        write_pack("gone");
        std::fs::write(
            dir.join("datapacks.json"),
            json!({"enabled":["vanilla", "file/base", "file/gone"], "disabled":[]}).to_string(),
        )
        .unwrap();
        game.world_root = dir.clone();
        game.reload_datapacks(false, &game.level.enabled_features.clone())
            .unwrap();
        game.build_registries();
        game.set_allow_commands(true);

        write_pack("new");
        std::fs::remove_dir_all(dir.join("datapacks/gone")).unwrap();
        // Before a list the repository is the one loaded, as vanilla's is.
        assert!(!game.run_command("datapack enable \"file/new\""));

        assert!(game.run_command("datapack list"));
        assert_eq!(game.fns.enabled, ["file/base"]);
        assert!(game.fns.packs.iter().any(|pack| pack.id == "file/new"));
        assert!(!game.fns.packs.iter().any(|pack| pack.id == "file/gone"));
        // So do the `enable` and `disable` suggestions.
        let reg = &game.ui.registries;
        assert!(reg.datapacks_disabled.iter().any(|id| id == "file/new"));
        assert!(!reg.datapacks_enabled.iter().any(|id| id == "file/gone"));
        assert!(game.run_command("datapack enable \"file/new\""));
        assert_eq!(game.fns.enabled, ["file/base", "file/new"]);
        assert!(game.fns.store.predicates.contains_key("prl:new"));
        let _ = std::fs::remove_dir_all(&dir);
    });
}

mod recipes {
    //! Which layer's invalid recipe refuses a load.
    use super::*;
    use horizon_client::{
        crafting::Recipes,
        items::{ItemInfo, Items},
    };
    use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};

    const GOOD: &str = r#"{"type":"minecraft:crafting_shaped","pattern":["A"],
        "key":{"A":"minecraft:stone"},"result":{"id":"minecraft:stick"}}"#;
    const UNUSED_KEY: &str = r#"{"type":"minecraft:crafting_shaped","pattern":["A"],
        "key":{"A":"minecraft:stone","T":"minecraft:stone"},"result":{"id":"minecraft:stick"}}"#;
    const BAD_STATION: &str = r#"{"type":"minecraft:stonecutting","ingredient":"minecraft:stone",
        "result":{"id":"voltz:missing"}}"#;
    /// A file its pack lists but can't read.
    const UNREADABLE: &str = "";

    /// Recipe files by id, `voltz`'s unless the id says otherwise.
    type Files<'a> = &'a [(&'a str, &'a str)];

    fn source(files: Files) -> ResourceSource {
        let missing = ResourceSource::directory("no-such-folder".into());
        ResourceSource::indexed(
            files
                .iter()
                .map(|&(id, text)| {
                    let (namespace, name) = id.split_once(':').unwrap_or(("voltz", id));
                    let path = format!("data/{namespace}/recipe/{name}.json");
                    let file = match text {
                        UNREADABLE => Resource::file(missing.clone(), path.clone()),
                        text => Resource::bytes(text.as_bytes().to_vec()),
                    };
                    (path, file.owned_by("voltz".into()))
                })
                .collect(),
        )
    }

    /// The errors of a load, the files its tables read, and those tables. `below_vanilla` puts the
    /// world's pack under the mods.
    fn load(
        vanilla: Files,
        in_mod: Files,
        in_world: Files,
        below_vanilla: bool,
    ) -> (Vec<String>, Vec<String>, horizon_client::Result<Recipes>) {
        load_over("world", vanilla, in_mod, in_world, below_vanilla)
    }

    /// [`load`] with `id` as the id of the pack that holds `in_world`.
    fn load_over(
        id: &str,
        vanilla: Files,
        in_mod: Files,
        in_world: Files,
        below_vanilla: bool,
    ) -> (Vec<String>, Vec<String>, horizon_client::Result<Recipes>) {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let folder = root.join("data/minecraft/recipe");
        std::fs::create_dir_all(&folder).unwrap();
        for (name, text) in vanilla {
            std::fs::write(folder.join(format!("{name}.json")), text).unwrap();
        }
        let none = ResourceSource::default();
        let mut stack = pack_stack(root, root, &none, &source(in_mod), true, &[], &[]);
        let world = DataPack::from_source(id.into(), source(in_world));
        stack.packs = vec![Arc::new(world)];
        stack.enabled = vec![id.into()];
        stack.below_vanilla = usize::from(below_vanilla);

        let mut items = Items::empty();
        items.items = Arc::new(
            ["minecraft:stone", "minecraft:stick"]
                .map(|id| {
                    let id: Arc<str> = id.into();
                    let info = ItemInfo {
                        id: id.clone(),
                        max_stack: 64,
                        ..Default::default()
                    };
                    (id, info)
                })
                .into_iter()
                .collect(),
        );
        let conditions = horizon_world::conditions::LoadConditions::new([]);
        let errors = stack.check_recipes(root, &conditions, &[], &items);
        let files = content_overlay(&stack);
        let overlay = horizon_world::loot::PackOverlay::new(&files);
        let inputs = Arc::new(LoadInputs::new(Default::default(), Default::default()));
        let context = LoadContext::new(DataLoadOrigin::ServerDataLoad, inputs, [] as [&str; 0]);
        let recipes = Recipes::load(root, &items, &overlay, &context);
        (
            errors,
            files.into_iter().map(|(key, _)| key).collect(),
            recipes,
        )
    }

    /// A content mod's invalid recipe is skipped and its others load. The same file in a world's
    /// pack refuses the load, also when it only replaces a valid one of the mod.
    #[test]
    fn an_invalid_recipe_is_skipped_in_a_mod_and_refused_in_a_world_pack() {
        let in_mod = [
            ("bad", UNUSED_KEY),
            ("bad_station", BAD_STATION),
            ("broken", "{broken"),
            ("good", GOOD),
        ];
        let (errors, files, recipes) = load(&[], &in_mod, &[], false);
        assert_eq!(errors, [""; 0]);
        assert_eq!(files, ["recipe/voltz:good"]);
        assert!(recipes.unwrap().recipe("voltz:good").is_some());

        let in_world = [("bad", UNUSED_KEY), ("broken", "{")];
        let (errors, _, recipes) = load(&[], &[("good", GOOD)], &in_world, false);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors.iter().any(|e| e.contains("unused key symbol 'T'")));
        assert!(errors.iter().any(|e| e.contains("broken.json")));
        assert!(recipes.is_err());

        for text in [GOOD, UNUSED_KEY] {
            let (errors, _, recipes) = load(&[], &[("gear", text)], &[("gear", UNUSED_KEY)], false);
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(errors[0].contains("data/voltz/recipe/gear.json"));
            assert!(recipes.is_err());
        }
    }

    #[test]
    fn an_invalid_recipe_of_a_pack_a_mod_registered_is_skipped() {
        let pack = [("bad", UNUSED_KEY), ("good", GOOD)];
        let (errors, files, recipes) = load_over("mod/voltz:datapack", &[], &[], &pack, false);
        assert_eq!(errors, [""; 0]);
        assert_eq!(files, ["recipe/voltz:good"]);
        assert!(recipes.unwrap().recipe("voltz:good").is_some());
    }

    #[test]
    fn two_invalid_mod_versions_leave_the_vanilla_recipe() {
        let bad = [("minecraft:gear", UNUSED_KEY)];
        let (errors, files, recipes) =
            load_over("mod/voltz:datapack", &[("gear", GOOD)], &bad, &bad, false);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(files.is_empty());
        assert!(recipes.unwrap().recipe("gear").is_some());
    }

    #[test]
    fn an_invalid_recipe_of_a_mods_own_pack_leaves_the_good_one_under_it() {
        let over = [("gear", UNUSED_KEY)];
        let (errors, files, recipes) =
            load_over("mod/voltz:datapack", &[], &[("gear", GOOD)], &over, false);
        assert_eq!(errors, [""; 0]);
        assert_eq!(files, ["recipe/voltz:gear"]);
        assert!(recipes.unwrap().recipe("voltz:gear").is_some());
    }

    /// A recipe a mod replaces is never read, so it can't refuse the load.
    #[test]
    fn a_vanilla_recipe_a_mod_replaces_is_not_checked() {
        let vanilla = [("planks", UNUSED_KEY)];
        let (errors, _, recipes) = load(&vanilla, &[("minecraft:planks", GOOD)], &[], false);
        assert_eq!(errors, [""; 0]);
        assert!(recipes.unwrap().recipe("minecraft:planks").is_some());
    }

    /// The layer whose version was read owns the recipe, not one that only lists the file.
    #[test]
    fn an_unreadable_file_does_not_change_whose_recipe_it_is() {
        let bad = [("gear", UNUSED_KEY)];
        let unreadable = [("gear", UNREADABLE)];
        let (errors, files, _) = load(&[], &bad, &unreadable, false);
        assert_eq!(errors, [""; 0]);
        assert_eq!(files, [""; 0]);

        let (errors, _, recipes) = load(&[], &unreadable, &bad, true);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(recipes.is_err());
    }
}

mod broken_mod_files {
    //! What a load leaves out of the content mods' data, and what it refuses.
    use super::*;
    use horizon_world::conditions::LoadConditions;

    /// The mods' data comes from the built-in pack and as content of its own; a pack below them
    /// brings the built-in one's shared files once more.
    fn stack(
        root: &std::path::Path,
        files: &[(&str, &str)],
        in_world: &[(&str, &str)],
    ) -> PackStack {
        let source = |files: &[(&str, &str)]| {
            let files = files.iter().map(|(name, text)| {
                let file = Resource::bytes((*text).into()).owned_by("voltz".into());
                (format!("data/voltz/{name}.json"), file)
            });
            ResourceSource::indexed(files.collect())
        };
        let mods = source(files);
        let mut stack = pack_stack(root, root, &mods, &mods, false, &[], &[]);
        stack.packs = vec![Arc::new(DataPack::from_source(
            "world".into(),
            source(in_world),
        ))];
        stack.enabled = vec!["world".into()];
        stack
    }

    #[test]
    fn every_copy_of_a_skipped_file_leaves_the_tables() {
        let root = tempfile::tempdir().unwrap();
        let files = [
            ("loot_table/bad", r#"{"pools":[{"entries":[]}]}"#),
            ("loot_table/good", r#"{"pools":[]}"#),
        ];
        let mut stack = stack(root.path(), &files, &files);
        stack.below_vanilla = 1;
        let mod_data = registry_graph::ModData {
            source: stack.content.source(),
            root: root.path(),
            items: None,
        };
        let (_, skipped) = registry_graph::check(
            &stack.selected_packs(),
            None,
            Default::default(),
            &LoadConditions::new([]),
            &mod_data,
            &Default::default(),
            &mut Default::default(),
        )
        .unwrap();
        assert!(stack.skipped_files.set(skipped).is_ok());
        let files: Vec<_> = content_overlay(&stack)
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(files, ["loot_table/voltz:good"]);
    }

    /// A mod's own pack above the built-in one gives way to the good file under it, also with
    /// what mods contribute merged between the two.
    #[test]
    fn a_skipped_file_of_a_mods_own_pack_leaves_the_one_under_it() {
        let root = tempfile::tempdir().unwrap();
        let good = r#"{"pools":[]}"#;
        let id = "mod/voltz:datapack";
        let path = "data/voltz/loot_table/x.json";
        let missing = Resource::file(ResourceSource::default(), path.to_owned());
        let bad = Resource::bytes(br#"{"pools":[{"entries":[]}]}"#.to_vec());
        for file in [bad, missing] {
            let upper = ResourceSource::indexed([(path.to_owned(), file)].into());
            let mut stack = stack(root.path(), &[("loot_table/x", good)], &[]);
            stack.packs = vec![Arc::new(DataPack::from_source(id.into(), upper))];
            stack.enabled = vec![id.into()];
            let mod_data = registry_graph::ModData {
                source: stack.content.source(),
                root: root.path(),
                items: None,
            };
            let (_, skipped) = registry_graph::check(
                &stack.selected_packs(),
                None,
                Default::default(),
                &LoadConditions::new([]),
                &mod_data,
                &Default::default(),
                &mut Default::default(),
            )
            .unwrap();
            assert!(stack.skipped_files.set(skipped).is_ok());
            let other = ("loot_table/voltz:y".to_owned(), good.as_bytes().to_vec());
            for contributed in [Vec::new(), vec![other]] {
                let files = overlay_files(&stack, contributed);
                let (_, versions) = files
                    .iter()
                    .find(|(key, _)| key == "loot_table/voltz:x")
                    .unwrap();
                assert_eq!(versions.last().unwrap(), good.as_bytes());
            }
        }
    }

    /// A slot source only its codec refuses goes, with the one that needs it. A world pack's same
    /// file refuses the load.
    #[test]
    #[ignore = "daily"]
    fn a_mods_bad_slot_source_is_skipped_and_a_world_packs_refuses_the_load() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let bad = r#"{"type":"slot_range","slots":"no_such_slot"}"#;
            let files = [
                (
                    "slot_source/good",
                    r#"{"type":"slot_range","slots":"container.0"}"#,
                ),
                ("slot_source/bad", bad),
                (
                    "slot_source/user",
                    r#"{"type":"group","terms":["voltz:bad"]}"#,
                ),
                (
                    "tags/slot_source/all",
                    r#"{"values":["voltz:good","voltz:bad"]}"#,
                ),
            ];
            let root = game.options.resources.clone();
            let conditions = LoadConditions::new([]);
            let load = |files: &[(&str, &str)], in_world: &[(&str, &str)]| {
                let stack = stack(&root, files, in_world);
                let packs = stack.selected_packs();
                let mut store = DataStore::load_with_conditions(&packs, &conditions);
                let result = stack.validate(game, &mut store, &conditions, &root);
                (store, result.map_err(|error| error.to_string()))
            };
            let (store, result) = load(&files, &[]);
            assert_eq!(result, Ok(()));
            assert_eq!(
                store.slot_sources.into_keys().collect::<Vec<_>>(),
                ["voltz:good"]
            );
            assert_eq!(store.slot_source_tags["voltz:all"].len(), 1);

            let (_, result) = load(&files[..1], &[("slot_source/bad", bad)]);
            let error = result.unwrap_err();
            assert!(error.contains("voltz:bad"), "{error}");
        });
    }
}
