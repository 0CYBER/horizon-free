use super::*;

const PATTERNS: [(&str, &str); 10] = [
    ("white", r#""{h:1b}""#),
    ("orange", r#""{h:1}""#),
    ("magenta", r#""{nested:{k:7}}""#),
    ("light_blue", r#""{entries:[{k:2b}]}""#),
    ("yellow", r#""{entries:[{k:2b},{k:1b}]}""#),
    ("lime", r#""{entries:[]}""#),
    ("pink", r#""{wide:9007199254740993L}""#),
    ("gray", r#""{wide:9007199254740992L}""#),
    ("light_gray", r#""{}""#),
    ("cyan", r#"{"h":1}"#),
];

/// One pool per pattern: its wool, given `data` by `set_components`,
/// doubled by `filtered` when the pattern matches. The wools doubled.
fn doubled(data: Option<&str>) -> Vec<&'static str> {
    doubled_component(data.map(|s| Value::String(s.to_owned())))
}

fn doubled_component(data: Option<Value>) -> Vec<&'static str> {
    let set = data.as_ref().map_or(String::new(), |d| {
        let d = serde_json::to_string(d).unwrap();
        format!(
            r#"{{"type":"minecraft:set_components","components":{{"minecraft:custom_data":{d}}}}},"#
        )
    });
    let pools: Vec<String> = PATTERNS
        .iter()
        .map(|(wool, pattern)| {
            format!(
                r#"{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:{wool}_wool","modifier":[{set}{{"type":"minecraft:filtered","item_filter":{{"items":"minecraft:{wool}_wool","predicates":{{"minecraft:custom_data":{pattern}}}}},"on_pass":{{"type":"minecraft:set_count","count":2}}}}]}}]}}"#
            )
        })
        .collect();
    // One directory per call: tests run in parallel, and two payloads of the same length shared one.
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "loot-custom-data-{}-{}",
        std::process::id(),
        CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("test.json"),
        format!(r#"{{"pools":[{}]}}"#, pools.join(",")),
    )
    .unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let loot = load_test_loot(&root);
    let _ = std::fs::remove_dir_all(&root);
    let drops = loot.roll("minecraft:test", &mut LegacyRandom::new(1), 0.0, None, None);
    assert_eq!(drops.len(), PATTERNS.len());
    PATTERNS
        .iter()
        .zip(&drops)
        .filter(|(_, stack)| stack.count == 2)
        .map(|((wool, _), _)| *wool)
        .collect()
}

/// What vanilla 26.3 doubles for the same tables (an entity table rolled
/// by `loot give @s kill`, VanillaCommandExecOracle, #12196): a typed NBT
/// subset (`NbtUtils.compareNbt`), lists matched element by element, no
/// custom data read as `{}`, and a JSON pattern's whole numbers as bytes.
#[test]
fn object_custom_data_keeps_json_ops_numeric_typing() {
    // JsonOps→NbtOps narrows 1 to Byte, unchanged from json_to_tag.
    // The int-only orange predicate must not match this object.
    assert_eq!(
        doubled_component(Some(serde_json::json!({"h": 1}))),
        ["white", "light_gray", "cyan"]
    );
}

#[test]
fn data_file_custom_data_snbt_matches_a_nonempty_predicate() {
    // doubled writes and loads a real loot-table data file, including
    // set_components followed by filtered, rather than calling the matcher.
    assert_eq!(doubled(Some("{nested:{k:7}}")), ["magenta", "light_gray"]);
}

#[test]
fn filtered_matches_custom_data_as_vanilla() {
    let rich = r#"{h:1b,nested:{k:7,extra:9},entries:[{k:1b,extra:2b},{k:2b}],wide:9007199254740993L,spare:"keep"}"#;
    assert_eq!(
        doubled(Some(rich)),
        [
            "white",
            "magenta",
            "light_blue",
            "yellow",
            "pink",
            "light_gray",
            "cyan"
        ]
    );
    assert_eq!(doubled(Some("{h:2b}")), ["light_gray"]);
    assert_eq!(doubled(Some("{h:1}")), ["orange", "light_gray"]);
    assert_eq!(doubled(Some("{entries:[]}")), ["lime", "light_gray"]);
    assert_eq!(doubled(None), ["light_gray"]);
}
