use super::*;

/// `WrittenBookContent.resolve`/`markResolved`: each page's selectors and
/// scores become their text, the book is marked resolved, and a resolved
/// book is left alone.
#[test]
fn a_written_books_pages_resolve_selectors_and_scores() {
    let selector = Tag::compound([("selector", Tag::String("@p".into()))]);
    let score = Tag::compound([(
        "score",
        Tag::compound([
            ("name", Tag::String("*".into())),
            ("objective", Tag::String("kills".into())),
        ]),
    )]);
    let mut book = WrittenBook {
        title: "t".into(),
        author: "a".into(),
        pages: vec!["@p".into(), "score".into(), "plain".into()],
        page_tags: vec![selector, score, Tag::String("plain".into())],
        resolved: false,
        ..Default::default()
    };
    let mut asked = 0;
    let changed = book.resolve(|tag| {
        asked += 1;
        if tag.get("selector").is_some() {
            return Some("Steve".into());
        }
        tag.get("score").map(|_| "7".into())
    });
    assert!(changed, "the pages were rewritten");
    assert!(book.resolved, "the book is marked resolved");
    assert_eq!(asked, 2, "a plain page is not asked");
    assert_eq!(book.pages, ["Steve", "7", "plain"]);
    assert_eq!(
        book.page_tags[0],
        Tag::compound([("text", Tag::String("Steve".into()))])
    );
    // A resolved book is never resolved again.
    assert!(!book.resolve(|_| Some("other".into())));
    assert_eq!(book.pages, ["Steve", "7", "plain"]);
}

/// `ComponentUtils.resolveStyle`: a selector inside a page's `show_text`
/// hover resolves to its text, like one in the page itself, keeping the
/// node's other fields and resolving its siblings.
#[test]
fn a_written_books_hover_selector_resolves() {
    let page = Tag::compound([
        ("text", Tag::String("Hi".into())),
        (
            "hover_event",
            Tag::compound([
                ("action", Tag::String("show_text".into())),
                (
                    "value",
                    Tag::compound([
                        ("selector", Tag::String("@p".into())),
                        ("color", Tag::String("gold".into())),
                        (
                            "extra",
                            Tag::List(vec![Tag::compound([(
                                "selector",
                                Tag::String("@a".into()),
                            )])]),
                        ),
                    ]),
                ),
            ]),
        ),
    ]);
    let mut book = WrittenBook {
        title: "t".into(),
        author: "a".into(),
        pages: vec!["Hi".into()],
        page_tags: vec![page],
        resolved: false,
        ..Default::default()
    };
    assert!(book.resolve(|tag| { tag.get("selector").is_some().then(|| "Steve".to_owned()) }));
    let hover = book.page_tags[0].get("hover_event").unwrap();
    assert_eq!(
        hover.get("value"),
        Some(&Tag::compound([
            ("text", Tag::String("Steve".into())),
            ("color", Tag::String("gold".into())),
            (
                "extra",
                Tag::List(vec![Tag::compound([("text", Tag::String("Steve".into()))])]),
            ),
        ]))
    );
}

/// `WrittenBookContent.resolvePage`: a page whose resolved text passes
/// 32767 characters cancels the resolution, and the raw pages stay.
#[test]
fn an_over_long_resolved_page_leaves_the_pages_raw() {
    let mut book = WrittenBook {
        pages: vec!["x".into()],
        page_tags: vec![Tag::compound([("selector", Tag::String("@p".into()))])],
        ..Default::default()
    };
    let changed = book.resolve(|_| Some("y".repeat(32768)));
    assert!(!changed);
    assert!(book.resolved, "the book is still marked resolved");
    assert_eq!(book.pages, ["x"], "the raw pages stay");
}

/// `WrittenBookContent.CODEC` keeps the resolved flag through a save and a
/// load.
#[test]
fn a_resolved_book_round_trips_its_flag() {
    let book = WrittenBook {
        title: "T".into(),
        author: "A".into(),
        pages: vec!["hi".into()],
        page_tags: vec![Tag::String("hi".into())],
        resolved: true,
        ..Default::default()
    };
    let tag = written_book_tag(&book);
    assert_eq!(tag.get("resolved"), Some(&Tag::Byte(1)));
    assert_eq!(written_book_from_tag(&tag), book);
    let unresolved = WrittenBook {
        resolved: false,
        ..book
    };
    assert_eq!(written_book_tag(&unresolved).get("resolved"), None);
}

/// `ItemStackTemplate.CODEC` reads `count` with `intRange(1, 99)`: outside it
/// the template is rejected, absent it is 1.
#[test]
fn a_template_count_outside_one_to_ninety_nine_is_rejected() {
    let template = |count: Option<i32>| {
        let mut fields = vec![("id", Tag::String("minecraft:stone".into()))];
        if let Some(count) = count {
            fields.push(("count", Tag::Int(count)));
        }
        template_from(&Tag::compound(fields)).map(|s| s.count)
    };
    assert_eq!(template(None), Some(1));
    assert_eq!(template(Some(1)), Some(1));
    assert_eq!(template(Some(99)), Some(99));
    assert_eq!(template(Some(0)), None);
    assert_eq!(template(Some(100)), None);
    assert_eq!(template(Some(-1)), None);
}

/// `ItemStack.isEmpty`: the air stack or a count of zero.
#[test]
fn an_item_stack_is_empty_after_air_or_a_zero_count() {
    assert!(ItemStack::new("minecraft:air", 1).is_empty());
    assert!(ItemStack::new("minecraft:stone", 0).is_empty());
    assert!(!ItemStack::new("minecraft:stone", 1).is_empty());
}
