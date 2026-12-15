use super::*;

#[test]
fn selected_language_and_english_fallback_read_resolved_resources() {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "assets/reader/lang/en_us.json".into(),
            Resource::bytes(
                br#"{"reader.hello":"Hello","reader.only":"English fallback"}"#.to_vec(),
            ),
        ),
        (
            "assets/reader/lang/fr_fr.json".into(),
            Resource::bytes(br#"{"reader.hello":"Bonjour"}"#.to_vec()),
        ),
        (
            "assets/mod_fixture/lang/fr_fr.json".into(),
            Resource::bytes(br#"{"mod_fixture.menu":"Mod layer"}"#.to_vec()),
        ),
    ]));
    let language = Language::load(&[&source], "fr_fr");
    assert_eq!(language.map["reader.hello"], "Bonjour");
    assert_eq!(language.map["reader.only"], "English fallback");
    assert_eq!(language.map["mod_fixture.menu"], "Mod layer");
}

#[test]
fn mod_entries_lie_over_the_packs_and_come_off_again() {
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            clear_mod_entries("mod_a");
            clear_mod_entries("mod_b");
        }
    }
    let _cleanup = Cleanup;
    let _isolated = isolate_publication(Language::of("en_us", []));

    // Publish an English pack language first.
    set(Language::of(
        "en_us",
        [
            ("pack.shared".into(), "Pack EN".into()),
            ("pack.only".into(), "Untouched EN".into()),
        ],
    ));
    assert_eq!(get("pack.shared"), "Pack EN");
    assert!(!has("mod.only"));

    // Mod A overlays a pack key and adds a new key in en_us + fr_fr.
    let gen_before = generation();
    set_mod_entries(
        "mod_a",
        "en_us",
        &[
            ("pack.shared".into(), "Mod A EN".into()),
            ("mod.only".into(), "Mod A Only EN".into()),
            ("mod.fallback".into(), "Fallback EN".into()),
        ],
    );
    assert!(generation() > gen_before);
    assert_eq!(get("pack.shared"), "Mod A EN");
    assert_eq!(get("pack.only"), "Untouched EN");
    assert!(has("mod.only"));
    assert_eq!(get("mod.only"), "Mod A Only EN");

    set_mod_entries(
        "mod_a",
        "fr_fr",
        &[
            ("pack.shared".into(), "Mod A FR".into()),
            ("mod.only".into(), "Mod A Only FR".into()),
        ],
    );
    // Active language is still en_us, so fr_fr doesn't override it.
    assert_eq!(get("pack.shared"), "Mod A EN");

    // Mod B sorts after Mod A, so its en_us entry wins over Mod A's en_us entry.
    set_mod_entries(
        "mod_b",
        "en_us",
        &[("pack.shared".into(), "Mod B EN".into())],
    );
    assert_eq!(get("pack.shared"), "Mod B EN");

    // Resource reload (re-publishing en_us) preserves mod overlays.
    set(Language::of(
        "en_us",
        [
            ("pack.shared".into(), "Pack EN Reloaded".into()),
            ("pack.only".into(), "Untouched EN".into()),
        ],
    ));
    assert_eq!(get("pack.shared"), "Mod B EN");
    assert_eq!(get("mod.only"), "Mod A Only EN");

    // Language switch to fr_fr applies en_us fallback, then fr_fr on top.
    set(Language::of(
        "fr_fr",
        [("pack.shared".into(), "Pack FR".into())],
    ));
    assert_eq!(get("pack.shared"), "Mod A FR");
    assert_eq!(get("mod.only"), "Mod A Only FR");
    assert_eq!(get("mod.fallback"), "Fallback EN");

    // Passing an empty list drops Mod A's fr_fr entries; en_us fallback takes over.
    set_mod_entries("mod_a", "fr_fr", &[]);
    assert_eq!(get("pack.shared"), "Mod B EN");
    assert_eq!(get("mod.only"), "Mod A Only EN");

    // Language switch back to en_us still has Mod A and Mod B.
    set(Language::of(
        "en_us",
        [("pack.shared".into(), "Pack EN Reloaded".into())],
    ));
    assert_eq!(get("pack.shared"), "Mod B EN");

    // Clearing Mod B restores Mod A's value.
    clear_mod_entries("mod_b");
    assert_eq!(get("pack.shared"), "Mod A EN");

    // Clearing Mod A restores the pack value and removes mod-only keys.
    clear_mod_entries("mod_a");
    assert_eq!(get("pack.shared"), "Pack EN Reloaded");
    assert!(!has("mod.only"));
    assert_eq!(get("mod.only"), "mod.only");
}
