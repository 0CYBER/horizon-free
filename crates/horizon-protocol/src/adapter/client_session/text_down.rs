//! A text component's click and hover events in the form 1.21.4 and older read, from 26.3's.
//!
//! Until 1.21.4 a style's keys are `clickEvent` (`action`, `value`) and `hoverEvent` (`action`, `contents`; checked on
//! the 1.21.4 client jar: `ClickEvent`, `HoverEvent`, `Style$Serializer`). 1.21.5 renamed them `click_event` and
//! `hover_event` and gave each action its own fields (26.3 jar: `ClickEvent$OpenUrl` has `url`, `$RunCommand` and
//! `$SuggestCommand` `command`, `$ChangePage` the int `page`, `$CopyToClipboard` `value`; `HoverEvent$ShowText` has
//! `value`, `$ShowItem` the stack's `id`/`count`/`components`, `$ShowEntity` `id` (the type), `uuid` and `name`).
//! An event 1.21.4 has no action for, or does not accept from a server (`open_file`), is left out.
//!
//! The text-bearing item components of a `show_item` are converted; the rest pass as they are.
use crate::buf::{Reader, Writer};
use horizon_core::nbt::{JavaString, Tag};
use horizon_world::datafix::json::{self, Json};

/// Rewrites the events of `tag` (a text component in NBT form) and of its `extra`, `with` and `separator`
/// components, and of the `show_text` and `show_entity` components of its hover events.
///
/// A tag the rewrite leaves too deep for the writer (it would go out as "no tag") falls
/// back per event: only its click events (which gain no depth) are converted, its hovers
/// stay as they were; a tag still unwritable then is kept as it was.
pub(crate) fn component_down(tag: &mut Tag) {
    let writable = |tag: &Tag| {
        horizon_core::nbt::write_network_into(
            tag,
            horizon_core::nbt::Limits::default(),
            &mut Vec::new(),
        )
        .is_ok()
    };
    let original = tag.clone();
    events_down(tag);
    if writable(tag) {
        return;
    }
    *tag = original.clone();
    clicks_down(tag);
    if !writable(tag) {
        *tag = original;
    }
}

/// Click events only, in place (the depth-neutral half of `events_down`).
fn clicks_down(tag: &mut Tag) {
    match tag {
        Tag::List(items) => items.iter_mut().for_each(clicks_down),
        Tag::Compound(c) => {
            if let Some(click) = c.remove(&JavaString::from("click_event"))
                && let Some(click) = click_down(&click)
            {
                c.insert(JavaString::from("clickEvent"), click);
            }
            for key in ["extra", "with", "separator", ""] {
                if let Some(child) = c.get_mut(&JavaString::from(key)) {
                    clicks_down(child);
                }
            }
        }
        _ => {}
    }
}

fn events_down(tag: &mut Tag) {
    match tag {
        Tag::List(items) => items.iter_mut().for_each(events_down),
        Tag::Compound(c) => {
            if let Some(click) = c.remove(&JavaString::from("click_event"))
                && let Some(click) = click_down(&click)
            {
                c.insert(JavaString::from("clickEvent"), click);
            }
            if let Some(hover) = c.remove(&JavaString::from("hover_event"))
                && let Some(hover) = hover_down(hover)
            {
                c.insert(JavaString::from("hoverEvent"), hover);
            }
            // `""` wraps an element of a list that mixes plain and styled text.
            for key in ["extra", "with", "separator", ""] {
                if let Some(child) = c.get_mut(&JavaString::from(key)) {
                    events_down(child);
                }
            }
        }
        _ => {}
    }
}

fn string(value: &str) -> Tag {
    Tag::String(JavaString::from(value))
}

fn text<'t>(tag: &'t Tag, key: &str) -> Option<&'t JavaString> {
    match tag.get(key)? {
        Tag::String(s) => Some(s),
        _ => None,
    }
}

fn click_down(click: &Tag) -> Option<Tag> {
    let action = text(click, "action")?.to_string_lossy();
    let value = match action.as_str() {
        "open_url" => Tag::String(text(click, "url")?.clone()),
        "run_command" | "suggest_command" => Tag::String(text(click, "command")?.clone()),
        "copy_to_clipboard" => Tag::String(text(click, "value")?.clone()),
        // 1.21.4 reads the page from a string.
        "change_page" => match click.get("page")? {
            Tag::Int(page) => string(&page.to_string()),
            _ => return None,
        },
        _ => return None,
    };
    Some(Tag::compound([
        ("action", string(&action)),
        ("value", value),
    ]))
}

fn hover_down(mut hover: Tag) -> Option<Tag> {
    let action = text(&hover, "action")?.to_string_lossy();
    let Tag::Compound(fields) = &mut hover else {
        return None;
    };
    fields.remove(&JavaString::from("action"));
    let contents = match action.as_str() {
        "show_text" => {
            let mut value = fields.remove(&JavaString::from("value"))?;
            events_down(&mut value);
            value
        }
        "show_item" => {
            let mut contents = std::mem::take(fields);
            show_item_text_down(&mut contents);
            Tag::Compound(contents)
        }
        "show_entity" => {
            let mut entity = std::mem::take(fields);
            if let Some(kind) = entity.remove(&JavaString::from("id")) {
                entity.insert(JavaString::from("type"), kind);
            }
            if let Some(uuid) = entity.remove(&JavaString::from("uuid")) {
                entity.insert(JavaString::from("id"), uuid);
            }
            if let Some(name) = entity.get_mut(&JavaString::from("name")) {
                events_down(name);
            }
            Tag::Compound(entity)
        }
        _ => return None,
    };
    Some(Tag::compound([
        ("action", string(&action)),
        ("contents", contents),
    ]))
}

/// Until 1.21.4 a block entity's text components are JSON strings in its NBT (`SignText` and `CustomName` read
/// `ComponentSerialization.FLAT_CODEC`); 1.21.5 made them NBT components, a bare string for plain text. A sign's
/// four `messages` and `filtered_messages` per side, and `CustomName`, become JSON text (the lines of a sign
/// that mixes plain and styled text arrive wrapped as `{"": line}`, which goes first).
///
/// Their click and hover events take 1.21.4's spelling first (`component_down`).
pub(crate) fn block_entity_text_down(tag: &mut Tag) {
    let Tag::Compound(root) = tag else {
        return;
    };
    for side in ["front_text", "back_text"] {
        let Some(Tag::Compound(text)) = root.get_mut(&JavaString::from(side)) else {
            continue;
        };
        for list in ["messages", "filtered_messages"] {
            if let Some(Tag::List(lines)) = text.get_mut(&JavaString::from(list)) {
                lines.iter_mut().for_each(|line| *line = json_text(line));
            }
        }
    }
    if let Some(name) = root.get_mut(&JavaString::from("CustomName")) {
        *name = json_text(name);
    }
}

/// A text component in NBT form as a string of its JSON.
fn json_text(tag: &Tag) -> Tag {
    let mut tag = tag.clone();
    component_down(&mut tag);
    Tag::String(JavaString(json::to_stable_string(&text_json(&tag))))
}

fn text_json(tag: &Tag) -> Json {
    match tag {
        Tag::String(s) => Json::Str(s.0.clone()),
        Tag::List(items) => Json::Arr(items.iter().map(text_json).collect()),
        Tag::Compound(c) => {
            // A list of mixed elements wraps each of them: `{"": element}`.
            if let (1, Some(wrapped)) = (c.len(), c.get(&JavaString::from(""))) {
                return text_json(wrapped);
            }
            Json::Obj(
                c.iter()
                    .map(|(key, value)| {
                        let flag = [
                            "bold",
                            "italic",
                            "underlined",
                            "strikethrough",
                            "obfuscated",
                        ]
                        .contains(&key.to_string_lossy().as_str());
                        let value = match value {
                            Tag::Byte(b) if flag => Json::Bool(*b != 0),
                            value => text_json(value),
                        };
                        (key.0.clone(), value)
                    })
                    .collect(),
            )
        }
        other => json::from_nbt(other),
    }
}

/// The JSON string `s` as a component tag, through the legacy component reader; `None`
/// when it does not parse as one (the string then stays as it is).
fn component_from_json(s: &str) -> Option<Tag> {
    let mut w = Writer::new();
    w.string(s);
    crate::adapter::translate::v1_20_2::text::read_component(&mut Reader::new(&w.data)).ok()
}

/// A pre-1.21.5 block entity tag's sign lines and `CustomName`, from JSON strings to
/// components (the mirror of `block_entity_text_down`).
pub(crate) fn sign_text_up(tag: &mut Tag) {
    let Tag::Compound(root) = tag else {
        return;
    };
    for side in ["front_text", "back_text"] {
        let Some(Tag::Compound(text)) = root.get_mut(&JavaString::from(side)) else {
            continue;
        };
        for list in ["messages", "filtered_messages"] {
            if let Some(Tag::List(lines)) = text.get_mut(&JavaString::from(list)) {
                for line in lines.iter_mut() {
                    if let Tag::String(s) = &*line
                        && let Some(tag) = component_from_json(&s.to_string_lossy())
                    {
                        *line = tag;
                    }
                }
            }
        }
    }
    if let Some(name) = root.get_mut(&JavaString::from("CustomName"))
        && let Tag::String(s) = &*name
        && let Some(tag) = component_from_json(&s.to_string_lossy())
    {
        *name = tag;
    }
}

/// The text-bearing components of a `show_item`'s contents in 1.21.4's form: JSON strings
/// (the persistent codec a hover uses), events in 1.21.4's spelling: names, lore lines,
/// written-book pages and sign messages. Every other component (nested stacks, custom
/// data, ...) passes as it is.
fn show_item_text_down(contents: &mut horizon_core::nbt::Compound) {
    let Some(Tag::Compound(components)) = contents.get_mut(&JavaString::from("components")) else {
        return;
    };
    for (kind, value) in components.iter_mut() {
        match kind.to_string_lossy().as_str() {
            "minecraft:custom_name" | "minecraft:item_name" => *value = json_text(value),
            "minecraft:lore" => {
                if let Tag::List(lines) = value {
                    lines.iter_mut().for_each(|line| *line = json_text(line));
                }
            }
            "minecraft:written_book_content" => {
                if let Tag::Compound(book) = value {
                    fn page(slot: &mut Tag) {
                        // A page is either a direct component or a {raw, filtered} pair.
                        let wrapped = matches!(slot, Tag::Compound(page)
                            if page.contains_key(&JavaString::from("raw"))
                                || page.contains_key(&JavaString::from("filtered")));
                        if wrapped {
                            if let Tag::Compound(page) = slot {
                                for key in ["raw", "filtered"] {
                                    if let Some(text) = page.get_mut(&JavaString::from(key)) {
                                        *text = json_text(text);
                                    }
                                }
                            }
                        } else {
                            *slot = json_text(slot);
                        }
                    }
                    // The title is a Filterable<String>, not a component: it
                    // stays a plain (length-limited) string, untouched.
                    if let Some(Tag::List(list)) = book.get_mut(&JavaString::from("pages")) {
                        list.iter_mut().for_each(page);
                    }
                }
            }
            "minecraft:sign_text_front" | "minecraft:sign_text_back" => {
                if let Tag::Compound(sign) = value {
                    for list in ["messages", "filtered_messages"] {
                        if let Some(Tag::List(lines)) = sign.get_mut(&JavaString::from(list)) {
                            lines.iter_mut().for_each(|line| *line = json_text(line));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(action: &str, field: &str, value: Tag) -> Tag {
        Tag::compound([("action", string(action)), (field, value)])
    }

    /// A `show_item` hover gains a level (`hoverEvent` > `contents` > the item). Where that pushes a component past
    /// the writer's depth limit, the component stays as it was: the writer would send "no tag" for it instead.
    #[test]
    fn a_rewrite_that_makes_a_component_too_deep_keeps_the_original() {
        use horizon_core::nbt::{Limits, write_network_into};
        let writable =
            |tag: &Tag| write_network_into(tag, Limits::default(), &mut Vec::new()).is_ok();
        let leaf = Tag::compound([
            ("text", string("x")),
            (
                "hover_event",
                Tag::compound([
                    ("action", string("show_item")),
                    ("id", string("minecraft:stone")),
                ]),
            ),
        ]);
        let mut kept = false;
        for levels in 0..Limits::default().max_depth + 2 {
            let mut tag = leaf.clone();
            for _ in 0..levels {
                tag = Tag::compound([("extra", Tag::List(vec![tag]))]);
            }
            if !writable(&tag) {
                break;
            }
            let original = tag.clone();
            component_down(&mut tag);
            assert!(writable(&tag), "{levels} levels");
            kept |= tag == original;
        }
        assert!(kept);
    }

    /// Past the writer's depth limit a hover that no longer fits stays unconverted, but
    /// the depth-neutral click conversion still lands.
    #[test]
    fn a_too_deep_hover_keeps_its_click_converted() {
        use horizon_core::nbt::{Limits, write_network_into};
        let writable =
            |tag: &Tag| write_network_into(tag, Limits::default(), &mut Vec::new()).is_ok();
        let leaf = Tag::compound([
            ("text", string("x")),
            ("click_event", click("run_command", "command", string("/a"))),
            (
                "hover_event",
                Tag::compound([
                    ("action", string("show_item")),
                    ("id", string("minecraft:stone")),
                ]),
            ),
        ]);
        let mut found = false;
        for levels in 0..Limits::default().max_depth + 2 {
            let mut tag = leaf.clone();
            for _ in 0..levels {
                tag = Tag::compound([("extra", tag)]);
            }
            if !writable(&tag) {
                break;
            }
            component_down(&mut tag);
            assert!(writable(&tag), "{levels} levels");
            fn has_key(tag: &Tag, key: &str) -> bool {
                match tag {
                    Tag::List(items) => items.iter().any(|item| has_key(item, key)),
                    Tag::Compound(c) => {
                        c.keys().any(|k| k.to_string_lossy() == key)
                            || c.values().any(|v| has_key(v, key))
                    }
                    _ => false,
                }
            }
            if has_key(&tag, "clickEvent") && has_key(&tag, "hover_event") {
                found = true;
            }
        }
        assert!(
            found,
            "some level keeps the click converted with its hover original"
        );
    }

    #[test]
    fn every_click_action_takes_the_old_value() {
        for (new, old) in [
            (
                click("open_url", "url", string("https://a.b/c")),
                "https://a.b/c",
            ),
            (
                click("run_command", "command", string("/say hi")),
                "/say hi",
            ),
            (click("suggest_command", "command", string("/me")), "/me"),
            (click("copy_to_clipboard", "value", string("text")), "text"),
            (click("change_page", "page", Tag::Int(12)), "12"),
        ] {
            let action = text(&new, "action").unwrap().to_string_lossy();
            let mut tag = Tag::compound([("text", string("x")), ("click_event", new)]);
            component_down(&mut tag);
            assert_eq!(
                tag,
                Tag::compound([
                    ("text", string("x")),
                    ("clickEvent", click(&action, "value", string(old))),
                ])
            );
        }
    }

    #[test]
    fn a_click_the_old_client_does_not_accept_is_left_out() {
        for action in ["open_file", "show_dialog", "custom"] {
            let mut tag = Tag::compound([
                ("text", string("x")),
                ("click_event", click(action, "path", string("a"))),
            ]);
            component_down(&mut tag);
            assert_eq!(tag, Tag::compound([("text", string("x"))]));
        }
    }

    #[test]
    fn show_item_text_components_take_the_old_spelling_other_components_stay() {
        let styled = || {
            Tag::compound([
                ("text", string("x")),
                ("click_event", click("run_command", "command", string("/a"))),
            ])
        };
        let mut tag = Tag::compound([
            ("text", string("x")),
            (
                "hover_event",
                Tag::compound([
                    ("action", string("show_item")),
                    ("id", string("minecraft:stone")),
                    ("count", Tag::Int(1)),
                    (
                        "components",
                        Tag::compound([
                            ("minecraft:custom_name", styled()),
                            ("minecraft:lore", Tag::List(vec![styled()])),
                            (
                                "minecraft:written_book_content",
                                Tag::compound([
                                    (
                                        "title",
                                        Tag::compound([
                                            ("raw", string("My Book")),
                                            ("filtered", string("My Book")),
                                        ]),
                                    ),
                                    (
                                        "pages",
                                        Tag::List(vec![
                                            Tag::compound([("raw", styled())]),
                                            styled(),
                                        ]),
                                    ),
                                ]),
                            ),
                            (
                                "minecraft:sign_text_front",
                                Tag::compound([("messages", Tag::List(vec![styled()]))]),
                            ),
                            (
                                "minecraft:custom_data",
                                Tag::compound([(
                                    "nested",
                                    Tag::compound([(
                                        "click_event",
                                        click("run_command", "command", string("/keep")),
                                    )]),
                                )]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ]);
        component_down(&mut tag);
        let contents = tag
            .get("hoverEvent")
            .unwrap()
            .get("contents")
            .unwrap()
            .clone();
        let converted = |value: &Tag| {
            let Tag::String(json) = value else {
                panic!("a JSON string text value: {value:?}");
            };
            let json = json.to_string_lossy();
            assert!(json.contains("clickEvent"), "{json}");
            assert!(!json.contains("click_event"), "{json}");
        };
        let components = contents.get("components").unwrap();
        converted(components.get("minecraft:custom_name").unwrap());
        let Tag::List(lore) = components.get("minecraft:lore").unwrap() else {
            panic!("lore list");
        };
        converted(&lore[0]);
        let book = components.get("minecraft:written_book_content").unwrap();
        let Tag::List(pages) = book.get("pages").unwrap() else {
            panic!("pages list");
        };
        converted(pages[0].get("raw").unwrap());
        converted(&pages[1]);
        let sign = components.get("minecraft:sign_text_front").unwrap();
        let Tag::List(messages) = sign.get("messages").unwrap() else {
            panic!("sign messages");
        };
        converted(&messages[0]);
        // The book title is a Filterable<String>: plain text, untouched.
        let title = book.get("title").unwrap();
        assert_eq!(title.get("raw").unwrap(), &string("My Book"));
        assert_eq!(title.get("filtered").unwrap(), &string("My Book"));
        // Custom data is not text: its coincidental click_event key is untouched.
        let custom = contents
            .get("components")
            .unwrap()
            .get("minecraft:custom_data")
            .unwrap();
        assert_eq!(
            custom.get("nested").unwrap().get("click_event").unwrap(),
            &click("run_command", "command", string("/keep"))
        );
    }

    #[test]
    fn hover_text_item_and_entity_take_the_old_contents() {
        let mut tag = Tag::compound([
            ("text", string("x")),
            (
                "hover_event",
                Tag::compound([
                    ("action", string("show_text")),
                    (
                        "value",
                        Tag::compound([
                            ("text", string("inner")),
                            ("click_event", click("run_command", "command", string("/a"))),
                        ]),
                    ),
                ]),
            ),
        ]);
        component_down(&mut tag);
        assert_eq!(
            tag,
            Tag::compound([
                ("text", string("x")),
                (
                    "hoverEvent",
                    Tag::compound([
                        ("action", string("show_text")),
                        (
                            "contents",
                            Tag::compound([
                                ("text", string("inner")),
                                ("clickEvent", click("run_command", "value", string("/a"))),
                            ])
                        ),
                    ])
                ),
            ])
        );
        let item = || [("id", string("minecraft:stone")), ("count", Tag::Int(3))];
        let mut tag = Tag::compound([(
            "hover_event",
            Tag::compound([("action", string("show_item"))].into_iter().chain(item())),
        )]);
        component_down(&mut tag);
        assert_eq!(
            tag,
            Tag::compound([(
                "hoverEvent",
                Tag::compound([
                    ("action", string("show_item")),
                    ("contents", Tag::compound(item())),
                ])
            )])
        );
        let mut tag = Tag::compound([(
            "hover_event",
            Tag::compound([
                ("action", string("show_entity")),
                ("id", string("minecraft:pig")),
                ("uuid", Tag::IntArray(vec![1, 2, 3, 4])),
                ("name", Tag::compound([("text", string("Pig"))])),
            ]),
        )]);
        component_down(&mut tag);
        assert_eq!(
            tag,
            Tag::compound([(
                "hoverEvent",
                Tag::compound([
                    ("action", string("show_entity")),
                    (
                        "contents",
                        Tag::compound([
                            ("type", string("minecraft:pig")),
                            ("id", Tag::IntArray(vec![1, 2, 3, 4])),
                            ("name", Tag::compound([("text", string("Pig"))])),
                        ])
                    ),
                ])
            )])
        );
    }

    #[test]
    fn events_are_found_in_extra_with_and_list_elements() {
        let ev = || click("open_url", "url", string("u"));
        let old = || click("open_url", "value", string("u"));
        let mut tag = Tag::List(vec![
            Tag::compound([("", string("plain"))]),
            Tag::compound([
                ("text", string("a")),
                (
                    "extra",
                    Tag::List(vec![Tag::compound([("click_event", ev())])]),
                ),
                (
                    "with",
                    Tag::List(vec![Tag::compound([("click_event", ev())]), string("s")]),
                ),
            ]),
        ]);
        component_down(&mut tag);
        assert_eq!(
            tag,
            Tag::List(vec![
                Tag::compound([("", string("plain"))]),
                Tag::compound([
                    ("text", string("a")),
                    (
                        "extra",
                        Tag::List(vec![Tag::compound([("clickEvent", old())])]),
                    ),
                    (
                        "with",
                        Tag::List(vec![Tag::compound([("clickEvent", old())]), string("s")]),
                    ),
                ]),
            ])
        );
    }
}
