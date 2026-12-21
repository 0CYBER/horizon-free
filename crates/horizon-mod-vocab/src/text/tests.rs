use super::*;
#[test]
fn plain_text_joins_content_then_children_without_style() {
    let text = Text::literal("Hi ")
        .append(Text::literal("there"))
        .append(Text::translate("missing.key", vec![Text::literal("x")]));
    assert_eq!(text.plain(), "Hi theremissing.key");
    let filled = Text::translate_with_fallback(
        "greet",
        "Hello %s, you have %s.",
        vec![Text::literal("Ada"), Text::literal("3")],
    );
    assert_eq!(filled.plain(), "Hello Ada, you have 3.");
    assert_eq!(Text::literal("a").append(Text::literal("b")).plain(), "ab");
}

#[test]
fn plain_text_of_deeply_nested_arguments_does_not_recurse() {
    let mut inner = Text::literal("core");
    for _ in 0..100_000 {
        inner = Text::translate_with_fallback("wrap", "<%s>", vec![inner]);
    }
    let plain = inner.plain();
    assert_eq!(plain.len(), 4 + 2 * 100_000);
    assert!(plain.starts_with("<<") && plain.ends_with(">>"));
    // Drop iteratively: a recursive drop of this depth would overflow the test's own stack.
    std::mem::forget(inner);
    let mixed = Text::translate_with_fallback(
        "k",
        "a%sb%sc",
        vec![
            Text::literal("1").append(Text::literal("2")),
            Text::literal("3"),
        ],
    )
    .append(Text::literal("!"));
    assert_eq!(mixed.plain(), "a12b3c!");
}

fn named(name: &str) -> TextProfile {
    TextProfile {
        name: Some(name.into()),
        ..Default::default()
    }
}
#[test]
fn recursive_fields_styles_and_metadata_survive_typed_rows() {
    let mut root = Text::translate("key", vec![Text::literal("first"), Text::literal("second")]);
    let mut player = Text::new(TextContent::Object(TextObject::Player {
        profile: TextProfile {
            name: Some("Test".into()),
            id: Some([1, 2]),
            properties: vec![TextProfileProperty {
                name: "textures".into(),
                value: "data".into(),
                signature: Some("signed".into()),
                metadata: Tag::compound([("property-extra", Tag::Int(8))]),
            }],
            metadata: Tag::compound([(
                "future-profile",
                Tag::List(vec![Tag::String("kept".into())]),
            )]),
        },
        hat: false,
        fallback: Some(Box::new(Text::translate("head", vec![]))),
    }));
    player.style.hover = Some(TextHover::Text(Box::new(Text::literal("hover"))));
    let mut atlas = Text::new(TextContent::Object(TextObject::Atlas {
        atlas: "minecraft:blocks".into(),
        sprite: "test:icon".into(),
        fallback: None,
    }));
    atlas.style.hover = Some(TextHover::Entity {
        kind: "test:entity".into(),
        id: [3, 4],
        name: Some(Box::new(Text::literal("name"))),
    });
    root.children = vec![
        Text::new(TextContent::Selector {
            pattern: "@a".into(),
            separator: Some(Box::new(Text::literal(", "))),
        }),
        Text::new(TextContent::Nbt {
            path: "x".into(),
            interpret: true,
            source: TextNbtSource::Storage("test:data".into()),
            separator: Some(Box::new(Text::literal("/"))),
        }),
        player,
        atlas,
    ];
    root.style.bold = Some(false);
    root.metadata = Tag::compound([("future", Tag::Byte(7))]);
    root.style.metadata = Tag::compound([("future-style", Tag::IntArray(vec![1, 2]))]);
    let form = TextForm::try_from(&root).unwrap();
    assert!(matches!(
        form.nodes[0].content,
        TextNodeContent::Translatable { .. }
    ));
    assert_eq!(Text::try_from(form).unwrap(), root);
}
#[test]
fn malformed_relations_duplicates_and_missing_hover_markers_refuse() {
    let form = TextForm::try_from(&Text::literal("root").append(Text::literal("child"))).unwrap();
    for relation in [
        TextRelation::Argument,
        TextRelation::Separator,
        TextRelation::Fallback,
        TextRelation::HoverText,
        TextRelation::HoverEntityName,
    ] {
        let mut bad = form.clone();
        bad.nodes[1].relation = relation;
        assert_eq!(Text::try_from(bad), Err(TextFormError::Malformed));
    }
    for parent in [Some(0), Some(1), None] {
        let mut bad = form.clone();
        bad.nodes[1].parent = parent;
        if parent == Some(0) {
            continue;
        }
        assert_eq!(Text::try_from(bad), Err(TextFormError::Malformed));
    }
    let mut bad = form.clone();
    bad.nodes[0].parent = Some(0);
    assert_eq!(Text::try_from(bad), Err(TextFormError::Malformed));
    let mut valid = form;
    valid.nodes[0].style.hover = Some(TextNodeHover::Text);
    valid.nodes[1].relation = TextRelation::HoverText;
    assert!(Text::try_from(valid.clone()).is_ok());
    let mut duplicate = valid.clone();
    duplicate.nodes.push(valid.nodes[1].clone());
    assert_eq!(Text::try_from(duplicate), Err(TextFormError::Malformed));
    valid.nodes.pop();
    assert_eq!(Text::try_from(valid), Err(TextFormError::Malformed));
}
#[test]
fn fallback_absence_and_component_styles_remain_distinct() {
    for fallback in [
        None,
        Some(Text::literal("styled").with_style(TextStyle {
            bold: Some(false),
            ..Default::default()
        })),
        Some(Text::translate("test.head", vec![])),
    ] {
        for player in [true, false] {
            let object = if player {
                TextObject::Player {
                    profile: named("Test"),
                    hat: true,
                    fallback: fallback.clone().map(Box::new),
                }
            } else {
                TextObject::Atlas {
                    atlas: "minecraft:blocks".into(),
                    sprite: "test:icon".into(),
                    fallback: fallback.clone().map(Box::new),
                }
            };
            let text = Text::new(TextContent::Object(object));
            assert_eq!(
                Text::try_from(TextForm::try_from(&text).unwrap()).unwrap(),
                text
            );
        }
    }
}
#[test]
fn profile_limits_cover_both_vanilla_property_codecs() {
    let mut profile = named("Test");
    profile.properties = (0..17)
        .map(|_| TextProfileProperty {
            name: "textures".into(),
            value: "v".into(),
            ..Default::default()
        })
        .collect();
    let text = |profile| {
        Text::new(TextContent::Object(TextObject::Player {
            profile,
            hat: true,
            fallback: None,
        }))
    };
    assert!(TextForm::try_from(&text(profile.clone())).is_ok()); // one unsigned map key, not17 signed entries
    profile.properties[0].signature = Some("signed".into());
    assert_eq!(
        TextForm::try_from(&text(profile.clone())),
        Err(TextFormError::Malformed)
    );
    profile.properties.clear();
    profile.name = Some("seventeen-chars!!!".into());
    assert_eq!(
        TextForm::try_from(&text(profile)),
        Err(TextFormError::Malformed)
    );
}
fn nested_tag(depth: usize) -> Tag {
    (0..depth).fold(Tag::Byte(7), |t, _| Tag::List(vec![t]))
}
#[test]
fn every_opaque_slot_obeys_the_512_container_boundary() {
    for depth in [512, 513] {
        for slot in 0..7 {
            let mut text = Text::literal("root");
            let metadata = || Tag::compound([("test:deep", nested_tag(depth - 1))]);
            match slot {
                0 => text.metadata = metadata(),
                1 => text.style.metadata = metadata(),
                2 | 3 => {
                    let mut profile = named("Test");
                    if slot == 2 {
                        profile.metadata = metadata();
                    } else {
                        let property = TextProfileProperty {
                            name: "textures".into(),
                            value: "value".into(),
                            metadata: metadata(),
                            ..Default::default()
                        };
                        profile.properties.push(property);
                    }
                    text.content = TextContent::Object(TextObject::Player {
                        profile,
                        hat: true,
                        fallback: None,
                    });
                }
                4 => {
                    text.style.click = Some(TextClick::Custom {
                        id: "test:x".into(),
                        payload: Some(nested_tag(depth)),
                    })
                }
                5 => text.style.click = Some(TextClick::ShowDialog(nested_tag(depth))),
                _ => {
                    text.style.hover = Some(TextHover::Item {
                        id: "minecraft:stone".into(),
                        count: 1,
                        components: Some(nested_tag(depth)),
                    })
                }
            }
            let form = TextForm::try_from(&text);
            if depth == 512 {
                assert_eq!(Text::try_from(form.unwrap()).unwrap(), text, "slot {slot}");
            } else {
                assert_eq!(form, Err(TextFormError::TooDeep), "slot {slot}");
            }
        }
    }
    let mut row = TextNode::new(TextNodeContent::Literal("root".into()));
    row.metadata = Tag::compound([("test:deep", nested_tag(512))]);
    assert_eq!(
        Text::try_from(TextForm { nodes: vec![row] }),
        Err(TextFormError::TooDeep)
    );
}
#[test]
fn mixed_component_and_tag_depths_have_no_100_container_gap() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut tree = Text::literal("leaf");
            tree.metadata = Tag::compound([("deep", nested_tag(511))]);
            tree.style.metadata = Tag::compound([("deep-style", nested_tag(511))]);
            tree.style.click = Some(TextClick::Custom {
                id: "test:click".into(),
                payload: Some(nested_tag(512)),
            });
            tree.style.hover = Some(TextHover::Item {
                id: "test:item".into(),
                count: 1,
                components: Some(nested_tag(512)),
            });
            for _ in 1..512 {
                tree = Text::literal("parent").append(tree);
            }
            let form = TextForm::try_from(&tree).unwrap();
            assert_eq!(form.nodes.len(), 512);
            let decoded = Text::try_from(form).unwrap();
            let mut leaf = &decoded;
            for _ in 1..512 {
                leaf = &leaf.children[0];
            }
            assert!(matches!(leaf.metadata.get("deep"), Some(Tag::List(_))));
            let too_deep = Text::literal("root").append(tree);
            assert_eq!(TextForm::try_from(&too_deep), Err(TextFormError::TooDeep));
            std::mem::forget(too_deep);
            std::mem::forget(decoded);
            let mut bad = TextNode::new(TextNodeContent::Literal("bad".into()));
            bad.metadata = Tag::compound([("deep", nested_tag(4096))]);
            // The consuming decoder must iteratively release refused input too.
            assert_eq!(
                Text::try_from(TextForm { nodes: vec![bad] }),
                Err(TextFormError::TooDeep)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
#[test]
fn opaque_nonfinite_and_surrogates_are_data_until_json_emission() {
    let mut text = Text::literal("data");
    text.metadata = Tag::compound([
        ("number", Tag::Float(f32::NAN.to_bits())),
        (
            "string",
            Tag::String(horizon_core::nbt::JavaString(vec![0xd800])),
        ),
    ]);
    assert_eq!(
        Text::try_from(TextForm::try_from(&text).unwrap()).unwrap(),
        text
    );
}
