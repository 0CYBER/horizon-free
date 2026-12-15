#[test]
fn item_names_read_selected_namespace_resources_without_files() {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "assets/aaa/lang/en_us.json".into(),
            Resource::bytes(br#"{"item.aaa.widget":"Selected widget"}"#.to_vec()),
        ),
        (
            "assets/minecraft/lang/en_us.json".into(),
            Resource::bytes(br#"{"item.aaa.widget":"Base widget"}"#.to_vec()),
        ),
    ]));
    let names = super::Names::load(&source);
    assert_eq!(names.item("aaa:widget"), "Selected widget");
}

#[test]
fn a_pack_over_a_mods_english_wins_in_item_names() {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    let base = ResourceSource::indexed(std::collections::BTreeMap::from([(
        "assets/reader/lang/en_us.json".into(),
        Resource::bytes(
            b"// mod comment\n{\"item.reader.widget\": \"Mod %d\", \"item.reader.keep\": 7}"
                .to_vec(),
        ),
    )]));
    let merged = horizon_client_core::lang::merge_lang_file(&[
        base.read("assets/reader/lang/en_us.json").unwrap(),
        b"# pack comment\n{\"item.reader.widget\": \"Pack %d\"}".to_vec(),
    ])
    .unwrap();
    let layered = ResourceSource::layered(
        std::collections::BTreeMap::from([(
            "assets/reader/lang/en_us.json".into(),
            Resource::bytes(merged),
        )]),
        base,
    );
    let names = super::Names::load(&layered);
    assert_eq!(names.item("reader:widget"), "Pack %s");
    assert_eq!(names.item("reader:keep"), "7");
}
