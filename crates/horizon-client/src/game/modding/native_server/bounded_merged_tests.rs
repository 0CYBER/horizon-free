//! Unit tests for bounded numeric command arguments and mod usages merged into vanilla commands.
use super::*;
use horizon_client::command::{Registries, vanilla};

#[test]
fn bounded_numbers_keep_their_bounds_in_the_tree_and_the_dispatcher() {
    let commands = [
        mod_api::Command::new("num int <n:integer(0,1000)>"),
        mod_api::Command::new("num open <n:integer(0,)>"),
        mod_api::Command::new("num big <n:long>"),
        mod_api::Command::new("num range <n:long(-5,9000000000)>"),
        // Invalid bounds are rejected with reasons.
        mod_api::Command::new("num bad1 <n:integer(10,5)>"),
        mod_api::Command::new("num bad2 <n:integer(abc,1)>"),
        mod_api::Command::new("num bad3 <n:integer(0,3000000000)>"),
        mod_api::Command::new("num bad4 <n:long(5,-5)>"),
    ];
    let (tree, _, problems) = command_tree(&commands, |_| false, &HashMap::new());
    assert_eq!(problems.len(), 4, "{problems:?}");
    let int_node = &tree["children"]["num"]["children"]["int"]["children"]["n"];
    assert_eq!(int_node["parser"], "brigadier:integer");
    assert_eq!(int_node["properties"], json!({"min": 0, "max": 1000}));
    let open_node = &tree["children"]["num"]["children"]["open"]["children"]["n"];
    assert_eq!(open_node["properties"], json!({"min": 0}));
    let big_node = &tree["children"]["num"]["children"]["big"]["children"]["n"];
    assert_eq!(big_node["parser"], "brigadier:long");
    assert!(big_node.get("properties").is_none());
    let range_node = &tree["children"]["num"]["children"]["range"]["children"]["n"];
    assert_eq!(range_node["parser"], "brigadier:long");
    assert_eq!(
        range_node["properties"],
        json!({"min": -5, "max": 9_000_000_000i64})
    );

    let mut dispatcher = Dispatcher::new();
    register_dispatcher(
        &mut dispatcher,
        &tree,
        "native_mod_command",
        &HashMap::new(),
    );
    let reg = Registries::default();
    assert_eq!(
        dispatcher
            .parse("num int 1000", &reg)
            .executable()
            .unwrap()
            .0
            .get("n"),
        Some(&Arg::Int(1000))
    );
    assert!(dispatcher.parse("num int -1", &reg).executable().is_err());
    assert!(dispatcher.parse("num int 1001", &reg).executable().is_err());
    assert_eq!(
        dispatcher
            .parse("num range 9000000000", &reg)
            .executable()
            .unwrap()
            .0
            .get("n"),
        Some(&Arg::Long(9_000_000_000))
    );
    assert!(
        dispatcher
            .parse("num range 9000000001", &reg)
            .executable()
            .is_err()
    );
    assert!(dispatcher.parse("num range -6", &reg).executable().is_err());
}

#[test]
fn a_registered_integer_kind_goes_out_bounded() {
    struct StackSize;
    impl mod_api::CommandArgumentType for StackSize {
        fn kind(&self) -> mod_api::CommandArgumentKind {
            mod_api::CommandArgumentKind::Integer {
                min: Some(1),
                max: Some(64),
            }
        }
        fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
            Ok(format!("{input} items"))
        }
        fn suggest(
            &self,
            _: Option<&mod_api::CommandSender>,
            _: &str,
        ) -> Vec<mod_api::CommandSuggestion> {
            Vec::new()
        }
    }
    let mut arguments: CommandArguments = HashMap::new();
    arguments.insert("test:stack".into(), Arc::new(StackSize));
    let commands = [mod_api::Command::new("pack <count:test:stack>")];
    let (tree, _, problems) = command_tree(&commands, |_| false, &arguments);
    assert!(problems.is_empty(), "{problems:?}");
    let count_node = &tree["children"]["pack"]["children"]["count"];
    assert_eq!(count_node["parser"], "brigadier:integer");
    assert_eq!(count_node["properties"], json!({"min": 1, "max": 64}));

    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
    let reg = Registries::default();
    assert!(dispatcher.parse("pack 0", &reg).executable().is_err());
    assert!(dispatcher.parse("pack 65", &reg).executable().is_err());
    let parsed = dispatcher.parse("pack 64", &reg);
    let (ctx, _) = parsed.executable().unwrap();
    assert_eq!(
        ctx.get("count"),
        Some(&Arg::Custom {
            kind: "test:stack".into(),
            value: "64 items".into(),
        })
    );
}

#[test]
fn usages_under_a_vanilla_root_merge_beside_its_usages() {
    let mut dispatcher =
        vanilla::session_dispatcher(&horizon_client::gamerules::rule_registry(), &[]);
    let commands = [
        mod_api::Command::op("time season <name:word>", 2),
        mod_api::Command::op("seed", 2),
        // Clashes with vanilla literal `set` under `time` (argument on literal).
        mod_api::Command::new("time <set:word>"),
        // Clashes with vanilla argument `targets` under `give` (literal on argument).
        mod_api::Command::new("give targets"),
        // Session tools are never merged into.
        mod_api::Command::new("modprofile extra"),
        mod_api::Command::new("tp far"),
        mod_api::Command::new("tp"),
        mod_api::Command::new("execute run marker"),
        mod_api::Command::new("execute run"),
        mod_api::Command::new("say hello extra"),
    ];
    let taken = HashMap::new();
    let no_reserved = |_: &str| false;
    let (tree, levels, problems, rejected) = command_tree_for(
        &commands,
        BaseTree::Merged {
            dispatcher: &dispatcher,
            taken: &taken,
            reserved: &no_reserved,
        },
        &HashMap::new(),
    );
    assert_eq!(
        rejected,
        vec![1, 2, 3, 4, 5, 6, 7, 8, 9],
        "problems: {problems:?}"
    );
    assert!(
        !levels.contains_key("time") && !levels.contains_key("seed"),
        "merged vanilla roots have no entry in `levels`: {levels:?}"
    );

    register_dispatcher(
        &mut dispatcher,
        &tree,
        "native_mod_command",
        &HashMap::new(),
    );
    let op = Registries {
        permission: 2,
        ..Default::default()
    };
    let plain = Registries {
        permission: 0,
        ..Default::default()
    };

    // Vanilla's `time set day` keeps vanilla's executor.
    let parsed = dispatcher.parse("time set day", &op);
    let (_, cmd) = parsed.executable().unwrap();
    assert_ne!(cmd, "native_mod_command");
    // Mod's `time season spring` runs `native_mod_command` for ops, refused for level 0.
    let parsed = dispatcher.parse("time season spring", &op);
    let (_, cmd) = parsed.executable().unwrap();
    assert_eq!(cmd, "native_mod_command");
    assert!(
        dispatcher
            .parse("time season spring", &plain)
            .executable()
            .is_err(),
        "level 0 cannot traverse vanilla's `time` node"
    );
    let parsed = dispatcher.parse("seed", &plain);
    assert_ne!(parsed.executable().unwrap().1, "native_mod_command");
}
