use super::*;

fn data_with_pages(pages: &str) -> Arc<StackData> {
    let patch = Tag::compound([(
        "minecraft:writable_book_content",
        horizon_core::nbt::parse_snbt(&format!("{{pages:[{pages}]}}"))
            .unwrap()
            .0,
    )]);
    decode_components(Some(&patch)).1.expect("a writable book")
}

/// `Filterable.codec` reads a plain string, `{raw: ..}` and
/// `{raw: .., filtered: ..}` as the same page shape, and encodes always
/// in the record form, `filtered` added only when a page has one.
#[test]
fn writable_pages_round_trip_their_filtered_text() {
    let data = data_with_pages(r#""plain",{raw:"raw"},{raw:"hi",filtered:"**"}"#);
    assert_eq!(data.writable_pages, ["plain", "raw", "hi"]);
    assert_eq!(
        data.writable_filtered(),
        [None, None, Some("**".to_string())].as_slice()
    );
    let saved = components_tag(0, Some(&data)).expect("saved components");
    let pages = saved
        .get("minecraft:writable_book_content")
        .and_then(|b| b.get("pages"))
        .cloned();
    assert_eq!(
        pages,
        Some(Tag::List(vec![
            Tag::compound([("raw", Tag::String("plain".into()))]),
            Tag::compound([("raw", Tag::String("raw".into()))]),
            Tag::compound([
                ("raw", Tag::String("hi".into())),
                ("filtered", Tag::String("**".into())),
            ]),
        ]))
    );
    // And the saved form loads back to the same data.
    assert_eq!(decode_components(Some(&saved)).1, Some(data));
}

/// `Filterable` is a record: pages differing only in filtered text are
/// different books, so they do not compare (or stack) equal.
#[test]
fn writable_books_differing_only_in_filtered_text_are_not_equal() {
    let filtered = data_with_pages(r#"{raw:"hi",filtered:"**"}"#);
    let plain = data_with_pages(r#""hi""#);
    assert_eq!(plain.writable_pages, filtered.writable_pages);
    assert_ne!(plain, filtered);
    // The same book in the other two page shapes still compares equal.
    assert_eq!(plain, data_with_pages(r#"{raw:"hi"}"#));
    assert_eq!(filtered, data_with_pages(r#"{raw:"hi",filtered:"**"}"#));
}

/// Editing a writable book sets fresh pages: the filtered wording of the
/// pages they replace does not survive.
#[test]
fn setting_new_writable_pages_clears_the_filtered_text() {
    let mut data = Arc::unwrap_or_clone(data_with_pages(r#"{raw:"hi",filtered:"**"}"#));
    data.set_writable_pages(vec!["hi".into(), "again".into()]);
    assert_eq!(data.writable_pages, ["hi", "again"]);
    assert!(data.writable_filtered().is_empty(), "no filtered text");
    assert_eq!(
        data,
        Arc::unwrap_or_clone(data_with_pages(r#""hi","again""#))
    );
}
