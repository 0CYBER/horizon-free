use super::*;
use crate::command::{Dispatcher, Suggests};
use crate::{font::Font, hud::Rect};
use std::collections::HashMap;
use winit::keyboard::KeyCode as K;

/// The Chat option's default: no restriction.
fn full() -> ChatAbilities {
    ChatAbilities::new(ChatVisibility::Full)
}

fn game_commands(registries: &Registries) -> Commands<'_> {
    Commands {
        dispatcher: crate::command::vanilla::game_dispatcher(),
        registries,
    }
}

fn press(screen: &mut ChatScreen, m: &Measure, c: &Commands, key: K) -> ChatAction {
    screen.key(m, c, &VecDeque::new(), key, false, false)
}

fn suggestion_dispatcher(path: [&str; 3], provider: Suggests) -> Dispatcher {
    let mut d = crate::command::vanilla::game_dispatcher().clone();
    let mut node = 0;
    for name in path {
        node = d.nodes[node]
            .children
            .iter()
            .copied()
            .find(|&child| d.nodes[child].name() == name)
            .expect(name);
    }
    d.suggests(node, provider);
    d
}

#[test]
fn ctrl_q_on_azerty_leaves_the_chat_draft_in_place() {
    use crate::clipboard::{MemoryClipboard, edit_shortcut, shortcut_letter};
    use winit::keyboard::{Key, PhysicalKey};

    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "abc");
    let history = VecDeque::new();
    let letter = shortcut_letter(&Key::Character("q".into()), PhysicalKey::Code(K::KeyA));
    assert_eq!(edit_shortcut(letter, true, false, false), None);
    screen.key(&m, &c, &history, K::KeyA, false, true);
    screen.type_text(&m, &c, "x");
    assert_eq!(screen.input.value, "abcx");

    // The layout's own A selects all.
    let letter = shortcut_letter(&Key::Character("a".into()), PhysicalKey::Code(K::KeyQ));
    let shortcut = edit_shortcut(letter, true, false, false).unwrap();
    screen.shortcut(&m, &c, shortcut, &mut MemoryClipboard::default());
    screen.type_text(&m, &c, "y");
    assert_eq!(screen.input.value, "y");
}

#[test]
fn a_multi_line_message_is_one_marked_log_line() {
    let line = chat_log_line("first\nsecond\r\n[12:00:00] [main/ERROR]: forged");
    assert_eq!(line.lines().count(), 1);
    assert_eq!(
        line,
        "[CHAT] first\\nsecond\\r\\n[12:00:00] [main/ERROR]: forged"
    );
}

#[test]
fn accepted_suggestions_report_utf16_ranges_and_tab_cycles() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries {
        players: vec!["Steve".into(), "Steven".into()],
        ..Registries::default()
    };
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "😀 hi st");
    assert!(screen.take_suggestion_completion().is_none());
    press(&mut screen, &m, &c, K::Tab);
    assert!(
        screen.take_suggestion_completion().is_none(),
        "opening is not accepting"
    );
    for (shift, text) in [(false, "Steve"), (false, "Steven"), (true, "Steve")] {
        screen.key(&m, &c, &VecDeque::new(), K::Tab, shift, false);
        assert_eq!(screen.value(), format!("😀 hi {text}"));
        assert_eq!(
            screen.take_suggestion_completion(),
            Some(SuggestionCompletion {
                original: "😀 hi st".into(),
                range: (6, 8),
                text: text.into(),
                input: format!("😀 hi {text}"),
            })
        );
        assert!(
            screen.take_suggestion_completion().is_none(),
            "reported once"
        );
    }
    press(&mut screen, &m, &c, K::ArrowDown);
    assert!(
        screen.take_suggestion_completion().is_none(),
        "selection is not accepting"
    );
    press(&mut screen, &m, &c, K::Escape);
    assert!(screen.take_suggestion_completion().is_none());
}

#[test]
fn clicked_suggestion_reports_the_actual_length_limited_input() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries {
        players: vec!["Steve".into()],
        ..Registries::default()
    };
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.input.max_length = 6;
    screen.type_text(&m, &c, "hi st");
    press(&mut screen, &m, &c, K::Tab);
    let [x, y, _, _] = screen.suggestions.as_ref().unwrap().rect;
    assert!(screen.click(&m, &c, f64::from(x + 1), f64::from(y + 1)));
    assert_eq!(screen.value(), "hi Ste");
    assert_eq!(
        screen.take_suggestion_completion(),
        Some(SuggestionCompletion {
            original: "hi st".into(),
            range: (3, 5),
            text: "Steve".into(),
            input: "hi Ste".into(),
        })
    );
    assert!(screen.take_suggestion_completion().is_none());
}

fn font() -> Font {
    // The missing-glyph metrics let these tests run without game assets.
    Font::load(
        &horizon_assets::resource_source::ResourceSource::default(),
        &HashMap::new(),
        &[],
        (1, 1),
        (0, 0),
        Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 1,
            h: 1,
        },
    )
}

/// `Text::copyable` with English's `chat.square_brackets`, so these tests need no game assets.
fn copyable(value: String) -> Text {
    let brackets = crate::lang::Language::of(
        crate::lang::DEFAULT,
        [("chat.square_brackets".to_owned(), "[%s]".to_owned())],
    );
    crate::lang::scoped(brackets, || Text::copyable(value)).0
}

fn add(chat: &mut Chat, font: &Font, content: Text) {
    for content in font.wrap_components(&content, chat.max_width()) {
        chat.lines.push_front(Line {
            added: 0,
            content,
            tag: None,
            message: "".into(),
            tint: None,
        });
    }
}

#[test]
fn smooth_chat_slides_a_line_in_and_can_hide_the_indicator() {
    let mut chat = Chat {
        smooth: true,
        ..Chat::default()
    };
    chat.lines.push_back(Line {
        added: 0,
        content: Text::literal("hi"),
        tag: Some(std::sync::Arc::new(Tag::system_single_player(
            SYSTEM_INDICATOR,
        ))),
        message: "hi".into(),
        tint: None,
    });
    let text_alpha = |draws: &[GuiDraw]| {
        draws.iter().find_map(|d| match d {
            GuiDraw::Text { color, .. } => Some(color >> 24),
            _ => None,
        })
    };
    // The slide is the negative translate the line carries while it moves.
    let slide = |draws: &[GuiDraw]| {
        draws.iter().find_map(|d| match d {
            GuiDraw::Push(ops) => ops.iter().find_map(|op| match op {
                PoseOp::Translate(x, _) if *x < 0.0 => Some(*x),
                _ => None,
            }),
            _ => None,
        })
    };
    // The tick it arrives: fully faded out, so nothing is drawn.
    assert_eq!(text_alpha(&chat.layout(361, 0.0, false)), None);
    // Halfway through the intro: left of its place and still faint.
    let halfway = chat.layout(361, INTRO_TICKS / 2.0, false);
    assert!(slide(&halfway).is_some_and(|x| (-INTRO_WIDTH..0.0).contains(&x)));
    let faded = text_alpha(&halfway).expect("the line shows halfway through");
    // Settled: in place and as opaque as vanilla's line.
    let settled = chat.layout(361, INTRO_TICKS, false);
    assert_eq!(slide(&settled), None);
    assert!(text_alpha(&settled).expect("settled") > faded);
    // The extra off draws the line whole on the tick it arrives, as vanilla.
    chat.smooth = false;
    let plain = chat.layout(361, 0.0, false);
    assert_eq!(slide(&plain), None);
    assert_eq!(text_alpha(&plain), text_alpha(&settled));
    // The indicator bar is the -4 to -2 fill at the left of the line.
    let bar = |draws: &[GuiDraw]| {
        draws
            .iter()
            .any(|d| matches!(d, GuiDraw::Fill { x0: -4, x1: -2, .. }))
    };
    assert!(bar(&plain));
    chat.hide_indicator = true;
    assert!(!bar(&chat.layout(361, 0.0, false)));
}

#[test]
fn clicking_seed_copies_the_raw_value_only_inside_the_link() {
    let font = font();
    for seed in [1, -42, i64::MIN, i64::MAX] {
        let mut chat = Chat::default();
        let seed_text = copyable(seed.to_string()).with_color(text::GOLD);
        assert_eq!(seed_text.plain(), format!("[{seed}]"));
        assert_eq!(seed_text.spans[0].style.color, Some(text::GOLD));
        assert_eq!(seed_text.spans[1].style.color, Some(text::GREEN));
        assert_eq!(seed_text.spans[2].style.color, Some(text::GOLD));
        add(&mut chat, &font, Text::literal("Seed: ").append(seed_text));
        let expected = Some(ClickEvent::CopyToClipboard(seed.to_string()));
        let start = 4.0 + f64::from(font.width("Seed: ["));
        let end = start + f64::from(font.width(&seed.to_string()));
        assert_eq!(chat.click_at(&font, 360, start, 315.0), expected);
        assert_eq!(chat.click_at(&font, 360, end - 0.5, 315.0), expected);
        for (x, y) in [
            (start - 0.5, 315.0),
            (end, 315.0),
            (3.0, 315.0),
            (start, 320.0),
            (start, 310.0),
        ] {
            assert_eq!(chat.click_at(&font, 360, x, y), None, "{x}, {y}");
        }
    }
}

#[test]
fn shift_clicking_the_seed_link_has_the_value_to_type() {
    let font = font();
    let seed = i64::MIN;
    let mut chat = Chat::default();
    // The `/seed` line as the command builds it: the link is the message's argument.
    add(
        &mut chat,
        &font,
        Text::literal("Seed: ").append(copyable(seed.to_string())),
    );
    let link = ClickEvent::CopyToClipboard(seed.to_string());
    let mut linked = 0;
    let mut x = 0.0;
    while x < 400.0 {
        if let Some(style) = chat.style_at(&font, 360, x, 315.0)
            && style.click == Some(link.clone())
        {
            // ChatScreen.handleComponentClicked with Shift held types this into the box.
            assert_eq!(
                style.insertion.as_deref(),
                Some(seed.to_string().as_str()),
                "at {x}"
            );
            linked += 1;
        }
        x += 0.5;
    }
    assert!(linked > 0, "the seed number is a link");
}

#[test]
fn click_targets_match_rendered_spans_when_scaled_wrapped_and_scrolled() {
    let font = font();
    let screenshot = ClickEvent::OpenFile("/tmp/My screenshots/世界.png".into());
    for scale in [0.5, 0.75, 1.0] {
        for line_spacing in [0.0, 0.5, 1.0] {
            let mut chat = Chat::default();
            chat.options.scale = scale;
            chat.options.width = 0.0;
            chat.options.line_spacing = line_spacing;
            for _ in 0..20 {
                add(
                    &mut chat,
                    &font,
                    Text::literal("Saved screenshot as ").append(Text::styled(
                        "2026-10-14_18.55.14.png",
                        Style {
                            click: Some(screenshot.clone()),
                            bold: Some(true),
                            underlined: Some(true),
                            ..Style::default()
                        },
                    )),
                );
            }
            for scroll in [0, 3, 12] {
                chat.scroll = scroll;
                let mut links = 0;
                for draw in chat.layout(361, 0.0, true) {
                    if let GuiDraw::Text { text, x, y, .. } = draw {
                        let mut at = x as f64;
                        for (c, style) in text.chars() {
                            let width = f64::from(font.advance(c, style));
                            let cursor_x = (4.0 + at + width / 2.0) * scale;
                            let cursor_y = (y as f64 + 3.0) * scale;
                            assert_eq!(
                                chat.click_at(&font, 361, cursor_x, cursor_y),
                                style.click,
                                "scale={scale}, spacing={line_spacing}, scroll={scroll}, char={c}"
                            );
                            links += usize::from(style.click.is_some());
                            at += width;
                        }
                    }
                }
                assert!(links > 0);
                // The history above the focused viewport is not clickable.
                let top = ((361 - 40) as f64 / scale).floor()
                    - chat.lines_per_page(true) as f64 * chat.options.line_height() as f64;
                assert_eq!(
                    chat.click_at(&font, 361, 10.0 * scale, (top - 1.0) * scale),
                    None
                );
            }
        }
    }
}

#[test]
fn locate_coordinates_fill_chat_with_teleport_without_submitting() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let commands = game_commands(&registries);
    // Structures and POIs use relative Y; biome results include absolute Y.
    for (y, expected) in [
        (None, "/tp @s -1136 ~ 848"),
        (Some(73), "/tp @s -1136 73 848"),
    ] {
        let link = Text::teleport_link(-1136, y, 848);
        assert_eq!(link.component()["click_event"]["action"], "suggest_command");
        assert_eq!(link.component()["click_event"]["command"], expected);
        let mut chat = Chat::default();
        add(&mut chat, &font, Text::literal("Found at ").append(link));
        let mut screen = ChatScreen::new(&m, &commands, "draft", false, 0, 640, 360, full());
        let x = 4.0 + f64::from(font.width("Found at "));
        assert!(!screen.click(&m, &commands, x, 315.0));
        let Some(ClickEvent::SuggestCommand(command)) = chat.click_at(&font, 360, x, 315.0) else {
            panic!("locate coordinates must suggest a command");
        };
        screen.suggest_command(&m, &commands, &command);
        assert_eq!(screen.value(), expected);
        assert_eq!(screen.input.cursor, expected.chars().count());
        assert_eq!(screen.input.highlight, screen.input.cursor);
        // Submission is a separate, explicit Enter press.
        assert_eq!(
            press(&mut screen, &m, &commands, K::Enter),
            ChatAction::Submit(expected.to_owned())
        );
    }
}

/// `EditBox.onClick`: a double click selects the word under the pointer; a
/// single click only places the caret there.
#[test]
fn a_double_click_in_the_chat_box_selects_the_word() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "hello world");
    // The pointer on the last letter: the first click places the caret there,
    // the second takes the word.
    let x = f64::from(screen.input.x) + f64::from(font.width("hello world")) - 1.0;
    let y = f64::from(screen.input.y) + 2.0;
    assert!(screen.click(&m, &c, x, y));
    assert!((10..=11).contains(&screen.input.cursor));
    assert_eq!(screen.input.highlight, screen.input.cursor);
    assert!(screen.click(&m, &c, x, y));
    assert_eq!((screen.input.highlight, screen.input.cursor), (6, 11));
    assert_eq!(screen.input.selected_text(), "world");
}

#[test]
fn explicit_single_clicks_do_not_turn_into_word_selection() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "hello world", false, 0, 640, 360, full());
    let x = f64::from(screen.input.x) + f64::from(font.width("hello world")) - 1.0;
    let y = f64::from(screen.input.y) + 2.0;
    for _ in 0..2 {
        assert!(screen.click_event(&m, &c, x, y, false));
        assert!((10..=11).contains(&screen.input.cursor));
        assert_eq!(screen.input.highlight, screen.input.cursor);
        assert_eq!(screen.input.selected_text(), "");
    }
    assert!(screen.click_event(&m, &c, x, y, true));
    assert_eq!(screen.input.selected_text(), "world");
}

#[test]
fn dragging_in_the_chat_box_selects_the_dragged_range() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "hello world", false, 0, 640, 360, full());
    let x0 = f64::from(screen.input.x);
    let x = |text: &str| x0 + f64::from(font.width(text));
    let y = f64::from(screen.input.y) + 2.0;

    assert!(screen.click_event(&m, &c, x("hello "), y, false));
    assert_eq!((screen.input.highlight, screen.input.cursor), (6, 6));
    screen.drag(&m, x("hello world"));
    assert_eq!((screen.input.highlight, screen.input.cursor), (6, 11));
    assert_eq!(screen.input.selected_text(), "world");

    screen.release();
    screen.drag(&m, x("he"));
    assert_eq!(screen.input.selected_text(), "world");

    assert!(screen.click_event(&m, &c, x(""), y, false));
    screen.drag(&m, 10_000.0);
    assert_eq!(screen.input.selected_text(), "hello world");
    screen.release();

    assert!(screen.click_event(&m, &c, x("hello world"), y, false));
    screen.drag(&m, -10_000.0);
    assert_eq!(screen.input.selected_text(), "hello world");
}

#[test]
fn a_drag_that_started_outside_the_chat_box_does_not_select() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "hello world", false, 0, 640, 360, full());
    let x0 = f64::from(screen.input.x);
    assert!(!screen.click_event(&m, &c, x0 + 4.0, 300.0, false));
    screen.drag(&m, x0);
    assert_eq!((screen.input.highlight, screen.input.cursor), (11, 11));
    assert_eq!(screen.input.selected_text(), "");
}

#[test]
fn history_arrows_recall_messages_and_restore_the_draft() {
    use winit::keyboard::KeyCode::{ArrowDown, ArrowUp};

    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let commands = game_commands(&registries);
    let history = VecDeque::from(["first message".to_owned(), "latest message".to_owned()]);
    let mut screen = ChatScreen::new(
        &m,
        &commands,
        "unfinished draft",
        false,
        history.len(),
        640,
        360,
        full(),
    );
    for (key, expected) in [
        (ArrowUp, "latest message"),
        (ArrowUp, "first message"),
        (ArrowUp, "first message"),
        (ArrowDown, "latest message"),
        (ArrowDown, "unfinished draft"),
        (ArrowDown, "unfinished draft"),
    ] {
        assert_eq!(
            screen.key(&m, &commands, &history, key, false, false),
            ChatAction::None
        );
        assert_eq!(screen.value(), expected);
    }
}

#[test]
fn chat_history_capacity_is_shared_by_messages_display_and_recall() {
    use winit::keyboard::KeyCode::{ArrowDown, ArrowUp};

    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let commands = game_commands(&registries);
    let shown = |chat: &Chat| {
        chat.layout(360, 0.0, true)
            .into_iter()
            .filter_map(|draw| match draw {
                GuiDraw::Text { text, .. } => Some(text.plain()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let emit = |chat: &mut Chat, i| {
        chat.add_message(
            &font,
            Text::literal(format!("upper-{i:05}\nlower-{i:05}")),
            None,
            ChatSource::Server,
            0,
            true,
        );
    };

    // Run vanilla after the extended instance to also catch leaked policy.
    for (request, cap) in [(Some(16_384), 16_384), (None, 100)] {
        let mut chat = Chat::default();
        if let Some(request) = request {
            chat.configure_history_capacity(request);
        }
        for i in 0..=cap {
            emit(&mut chat, i);
            let submitted = format!("sent-{i}");
            chat.add_recent(&submitted);
            chat.add_recent(&submitted);
        }

        let messages = chat.recent_lines(cap + 1);
        assert_eq!(messages.len(), cap);
        assert_eq!(messages[0], format!("upper-{cap:05}\nlower-{cap:05}"));
        assert_eq!(messages[cap - 1], "upper-00001\nlower-00001");

        chat.scroll_by(i32::MAX, true);
        let oldest = cap / 2 + 1;
        assert_eq!(shown(&chat)[0], format!("upper-{oldest:05}"));
        assert_eq!(shown(&chat)[1], format!("lower-{oldest:05}"));

        // Re-layout can recover a retained message outside the wrapped-line cap,
        // but an evicted message must not come back.
        chat.set_search_with(&font, Some("upper-00000"));
        assert!(shown(&chat).is_empty());
        chat.set_search_with(&font, Some("upper-00001"));
        assert_eq!(shown(&chat), ["upper-00001", "lower-00001"]);
        chat.set_search_with(&font, None);
        chat.scroll_by(7, true);
        let anchored = shown(&chat);
        emit(&mut chat, cap + 1);
        assert_eq!(shown(&chat), anchored);

        let mut screen = ChatScreen::new(
            &m,
            &commands,
            "draft",
            false,
            chat.recent.len(),
            640,
            360,
            full(),
        );
        for i in (1..=cap).rev() {
            screen.key(&m, &commands, &chat.recent, ArrowUp, false, false);
            assert_eq!(screen.value(), format!("sent-{i}"));
        }
        screen.key(&m, &commands, &chat.recent, ArrowUp, false, false);
        assert_eq!(screen.value(), "sent-1");
        screen.key(&m, &commands, &chat.recent, ArrowDown, false, false);
        assert_eq!(screen.value(), "sent-2");
    }
}

/// `ChatScreen.isDraft`: the box opens on the draft kept from last time
/// (`ChatComponent.createScreen` passes `true`, which `ChatScreen.init`
/// stores), so the text draws grey italic through `ChatScreen.formatChat`
/// and the first Backspace clears the whole draft instead of one character.
/// Editing the draft (`onEdited`) ends both.
#[test]
fn a_restored_draft_is_grey_italic_and_one_backspace_clears_it() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    // The input's own text as the game draws it: x 4, y height - 12.
    let input_text = |screen: &mut ChatScreen| -> Text {
        screen
            .draw(&m, (0, 0), 0, i32::MIN)
            .into_iter()
            .find_map(|draw| match draw {
                Draw::Text {
                    text, x: 4, y: 348, ..
                } => Some(text),
                _ => None,
            })
            .expect("the input draws its text")
    };
    let draft_style = |t: &Text| {
        t.spans
            .iter()
            .all(|s| s.style.color == Some(text::GRAY) && s.style.is_italic())
    };
    let mut screen = ChatScreen::new(&m, &c, "half-written", true, 0, 640, 360, full());
    assert_eq!(screen.value(), "half-written");
    assert!(
        draft_style(&input_text(&mut screen)),
        "the restored draft draws grey italic"
    );
    // Typing into the draft (`onEdited`) ends the draft style, and Backspace
    // eats one character again.
    screen.type_text(&m, &c, "!");
    assert_eq!(screen.value(), "half-written!");
    let typed = input_text(&mut screen);
    assert!(
        !typed.spans.iter().any(|s| s.style.is_italic()),
        "an edited draft is not grey italic"
    );
    assert_eq!(press(&mut screen, &m, &c, K::Backspace), ChatAction::None);
    assert_eq!(screen.value(), "half-written");
    // A draft left alone clears whole on its first Backspace.
    let mut screen = ChatScreen::new(&m, &c, "half-written", true, 0, 640, 360, full());
    assert_eq!(press(&mut screen, &m, &c, K::Backspace), ChatAction::None);
    assert_eq!(screen.value(), "", "the first Backspace clears the draft");
    // The flag is gone with it: typing is ordinary text, and Backspace eats
    // one character.
    screen.type_text(&m, &c, "hi");
    assert_eq!(screen.value(), "hi");
    let typed = input_text(&mut screen);
    assert!(!typed.spans.iter().any(|s| s.style.is_italic()));
    assert_eq!(press(&mut screen, &m, &c, K::Backspace), ChatAction::None);
    assert_eq!(screen.value(), "h");
    // A box opened on ordinary text deletes one character at a time.
    let mut screen = ChatScreen::new(&m, &c, "half-written", false, 0, 640, 360, full());
    assert!(!draft_style(&input_text(&mut screen)));
    assert_eq!(press(&mut screen, &m, &c, K::Backspace), ChatAction::None);
    assert_eq!(screen.value(), "half-writte");
    // A command draft is grey italic as a whole: `formatChat` is registered
    // before `CommandSuggestions.formatText`, so it wins over the argument
    // colours.
    let mut screen = ChatScreen::new(&m, &c, "/give @s stone", true, 0, 640, 360, full());
    assert!(draft_style(&input_text(&mut screen)));
}

#[test]
fn mod_commands_are_coloured_and_complete_like_vanilla_ones() {
    let font = font();
    let m = Measure(&font);
    // Allow Commands off: a mod's command needs no level.
    let registries = Registries::default();
    let vanilla = crate::command::vanilla::game_dispatcher();
    let modded = vanilla.with_mod_commands(["where", "coords"]);
    let red = |screen: &ChatScreen| {
        screen
            .format(screen.value(), 0)
            .spans
            .iter()
            .any(|s| s.style.color == Some(text::RED))
    };
    let typed = |dispatcher: &Dispatcher, line: &str| {
        let c = Commands {
            dispatcher,
            registries: &registries,
        };
        let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
        screen.type_text(&m, &c, line);
        screen
    };
    // Unknown without the mod's tree (#456).
    assert!(red(&typed(vanilla, "/coords")));
    for line in ["/coords", "/where", "/where me and you"] {
        assert!(!red(&typed(&modded, line)), "{line}");
    }
    let c = Commands {
        dispatcher: &modded,
        registries: &registries,
    };
    let mut screen = typed(&modded, "/coo");
    press(&mut screen, &m, &c, K::Tab);
    assert_eq!(screen.value(), "/coords");
}

#[test]
fn chat_completes_the_servers_custom_completions_with_the_players() {
    // CommandSuggestions.updateCommandInfo completes chat from
    // ClientSuggestionProvider.getCustomTabSuggestions: the online players
    // and what ClientboundCustomChatCompletionsPacket added.
    use crate::command::{CustomCompletionAction as Action, modify_custom_completions};
    let font = font();
    let m = Measure(&font);
    let mut registries = Registries {
        players: vec!["Steve".into()],
        ..Registries::default()
    };
    let entries = |e: &[&str]| e.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let set = &mut registries.custom_completions;
    modify_custom_completions(set, Action::from_id(0), &entries(&["Alex", "#trade"]));
    modify_custom_completions(set, Action::Add, &entries(&["Notch", "Steve"]));
    modify_custom_completions(set, Action::Remove, &entries(&["Alex"]));
    // An id past the last action is ADD (OutOfBoundsStrategy.ZERO).
    modify_custom_completions(set, Action::from_id(7), &entries(&["Zuri"]));
    assert_eq!(
        registries
            .custom_tab_suggestions()
            .into_iter()
            .collect::<Vec<_>>(),
        ["#trade", "Notch", "Steve", "Zuri"]
    );
    let completed = |registries: &Registries, line: &str| {
        let c = game_commands(registries);
        let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
        screen.type_text(&m, &c, line);
        // Chat shows no list by itself: Tab shows it, Tab again uses it.
        for _ in 0..2 {
            press(&mut screen, &m, &c, K::Tab);
        }
        screen.value().to_owned()
    };
    assert_eq!(completed(&registries, "hi no"), "hi Notch");
    assert_eq!(completed(&registries, "sell #tr"), "sell #trade");
    assert_eq!(completed(&registries, "hi st"), "hi Steve");
    assert_eq!(completed(&registries, "hi al"), "hi al");
    // SET replaces them all; the players stay.
    let set = &mut registries.custom_completions;
    modify_custom_completions(set, Action::Set, &entries(&["Alex"]));
    assert_eq!(completed(&registries, "hi no"), "hi no");
    assert_eq!(completed(&registries, "hi al"), "hi Alex");
    assert_eq!(completed(&registries, "hi st"), "hi Steve");
}

#[test]
fn mods_add_to_and_describe_a_completed_command_list() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries {
        permission: 4,
        ..Registries::default()
    };
    let d = suggestion_dispatcher(["bossbar", "get", "id"], Suggests::AskServer);
    let c = Commands {
        dispatcher: &d,
        registries: &registries,
    };
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "/bossbar get pt");
    // Not asked while the server's answer is awaited.
    let (request, _) = screen.take_request().expect("the server is asked");
    assert!(screen.take_command_query().is_none());
    screen.server_suggestions(&m, &c, request, (13, 2), vec![("pt6:check".into(), None)]);
    let query = screen.take_command_query().expect("the list is complete");
    assert_eq!(
        (query.input.as_str(), query.start, query.cursor),
        ("/bossbar get pt", 13, 15)
    );
    assert_eq!(query.offered.len(), 1);
    assert!(screen.take_command_query().is_none());

    let entry = |range: (usize, usize), text: &str, tooltip: Option<&str>| Suggestion {
        range,
        text: text.into(),
        tooltip: tooltip.map(str::to_owned),
        int_value: None,
    };
    screen.add_command_suggestions(
        &m,
        &c,
        &query.input,
        query.cursor,
        vec![
            // Describes the server's entry.
            entry((13, 15), "pt6:check", Some("the check bar")),
            entry((13, 15), "pt7:mine", None),
            // Past the cursor, and only the typed word: left out.
            entry((13, 16), "pt8:out", None),
            entry((13, 15), "pt", None),
        ],
    );
    let list = &screen.pending.as_ref().expect("a list").1;
    let shown: Vec<_> = list
        .iter()
        .map(|s| (s.text.as_str(), s.tooltip.as_deref()))
        .collect();
    assert_eq!(
        shown,
        [("pt6:check", Some("the check bar")), ("pt7:mine", None)]
    );
    // Nothing further goes to the server for them.
    assert_eq!(screen.take_request(), None);
    press(&mut screen, &m, &c, K::Tab);
    assert_eq!(screen.value(), "/bossbar get pt6:check");
}

#[test]
fn mods_are_not_merged_into_a_list_for_an_earlier_cursor() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries {
        permission: 4,
        ..Registries::default()
    };
    let d = suggestion_dispatcher(["bossbar", "get", "id"], Suggests::AskServer);
    let c = Commands {
        dispatcher: &d,
        registries: &registries,
    };
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "/bossbar get pt");
    let (request, _) = screen.take_request().expect("the server is asked");
    // The cursor moves before the reply, whose range ends past it.
    press(&mut screen, &m, &c, K::ArrowLeft);
    screen.server_suggestions(&m, &c, request, (13, 2), vec![("pt6:check".into(), None)]);
    assert!(screen.take_command_query().is_none());
    screen.add_command_suggestions(
        &m,
        &c,
        "/bossbar get pt",
        14,
        vec![Suggestion {
            range: (13, 14),
            text: "pt7:mine".into(),
            tooltip: None,
            int_value: None,
        }],
    );
    let list = &screen.pending.as_ref().expect("a list").1;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].text, "pt6:check");
}

#[test]
fn ask_server_nodes_wait_for_the_servers_completions() {
    // ClientSuggestionProvider.customSuggestion: an `ask_server` node at the
    // cursor sends the command so far, and the list is done with the reply.
    let font = font();
    let m = Measure(&font);
    let registries = Registries {
        permission: 4,
        ..Registries::default()
    };
    let d = suggestion_dispatcher(["bossbar", "get", "id"], Suggests::AskServer);
    let c = Commands {
        dispatcher: &d,
        registries: &registries,
    };
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "/bossbar get pt");
    let (request, sent) = screen.take_request().expect("the server is asked");
    assert_eq!(sent, "/bossbar get pt");
    assert_eq!(screen.take_request(), None);
    // Nothing to complete until the reply.
    press(&mut screen, &m, &c, K::Tab);
    assert_eq!(screen.value(), "/bossbar get pt");
    // A reply to an older request is dropped; the range is in UTF-16 units.
    let reply = |text: &str| vec![(text.to_owned(), None)];
    screen.server_suggestions(&m, &c, request - 1, (13, 2), reply("pt6:old"));
    press(&mut screen, &m, &c, K::Tab);
    assert_eq!(screen.value(), "/bossbar get pt");
    screen.server_suggestions(&m, &c, request, (13, 2), reply("pt6:check"));
    assert!(screen.take_suggestion_completion().is_none());
    press(&mut screen, &m, &c, K::Tab);
    assert_eq!(screen.value(), "/bossbar get pt6:check");
    assert_eq!(
        screen.take_suggestion_completion(),
        Some(SuggestionCompletion {
            original: "/bossbar get pt".into(),
            range: (13, 15),
            text: "pt6:check".into(),
            input: "/bossbar get pt6:check".into(),
        })
    );
    // Without the server's provider the local list is done at once.
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "/bossbar get pt");
    assert_eq!(screen.take_request(), None);
}

#[test]
fn legacy_codes_colour_the_line_or_vanish_without_chat_colours() {
    let mut chat = Chat::default();
    let red = Text::literal("\u{a7}cRED");
    let shown = chat.displayed(&red);
    assert_eq!(shown.plain(), "RED");
    assert!(shown.chars().all(|(_, s)| s.color == Some(0xFF5555)));
    chat.options.colors = false;
    let shown = chat.displayed(&red);
    assert_eq!(shown.plain(), "RED");
    assert!(shown.chars().all(|(_, s)| s.color.is_none()));
    // A lone section sign or an unknown code stays as written.
    assert_eq!(
        chat.displayed(&Text::literal("a\u{a7}zb")).plain(),
        "a\u{a7}zb"
    );
}

#[test]
fn a_server_component_keeps_its_click_and_hover_events() {
    let font = font();
    let json = serde_json::json!({
        "text": "CLICK", "color": "green", "bold": true,
        "click_event": {"action": "suggest_command", "command": "/say clicked"},
        "hover_event": {"action": "show_text", "value": {"text": "Tip", "color": "aqua"}},
    });
    let line = crate::component::to_text(&json, &mut |s| Text::literal(s));
    let mut chat = Chat::default();
    add(&mut chat, &font, line);
    let x = 4.0 + f64::from(font.width("CL"));
    let Some(ClickEvent::SuggestCommand(command)) = chat.click_at(&font, 360, x, 315.0) else {
        panic!("the line must suggest its command");
    };
    assert_eq!(command, "/say clicked");
    let hover = chat.hover_at(&font, 360, x, 315.0).expect("a hover text");
    assert_eq!(hover.plain(), "Tip");
    assert_eq!(hover.spans[0].style.color, Some(text::AQUA));
    // Past the (bold, so wider) text, nothing.
    let past = 4.0 + f64::from(font.width("CLICK")) + 20.0;
    assert!(chat.hover_at(&font, 360, past, 315.0).is_none());
}

/// `ChatVisiblity`: Commands Only keeps the chat out, Hidden takes the
/// commands too (`ChatAbilities`), and Enter sends nothing the option hides.
#[test]
fn the_chat_option_decides_what_may_be_sent() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    for (visibility, chat, command) in [
        (ChatVisibility::Full, true, true),
        (ChatVisibility::System, false, true),
        (ChatVisibility::Hidden, false, false),
    ] {
        let abilities = ChatAbilities::new(visibility);
        assert_eq!(abilities.allows("hi"), chat, "{visibility:?}");
        assert_eq!(abilities.allows("/time set day"), command, "{visibility:?}");
        for (line, allowed) in [("hi", chat), ("/time set day", command)] {
            let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, abilities);
            screen.type_text(&m, &c, line);
            match press(&mut screen, &m, &c, K::Enter) {
                ChatAction::Submit(sent) => {
                    assert!(allowed, "{visibility:?} sent {sent}");
                    assert_eq!(sent, line);
                }
                ChatAction::None => assert!(!allowed, "{visibility:?} kept {line}"),
                ChatAction::Close => panic!("Enter does not close the chat"),
            }
        }
    }
}

/// `Minecraft.computeChatAbilities`: on a multiplayer server the launcher
/// and profile restrictions take the messages and player messages (as
/// Commands Only does) and leave the commands and system messages; off one
/// they do not apply, whatever the launcher and profile say.
#[test]
fn the_launcher_and_profile_restrictions_take_only_the_chat() {
    let fields = |a: &ChatAbilities| {
        (
            a.send_messages,
            a.send_commands,
            a.receive_player_messages,
            a.receive_system_messages,
        )
    };
    // Single player: the option alone, profile and launcher flags aside.
    for (allows_chat, chat_allowed) in [(true, true), (false, true), (true, false), (false, false)]
    {
        let abilities =
            ChatAbilities::compute(ChatVisibility::Full, false, allows_chat, chat_allowed);
        assert_eq!(
            fields(&abilities),
            (true, true, true, true),
            "single player"
        );
        assert!(!abilities.any_restriction());
    }
    // Multiplayer with chat allowed by both: the option alone.
    let abilities = ChatAbilities::compute(ChatVisibility::Full, true, true, true);
    assert_eq!(fields(&abilities), (true, true, true, true));
    assert!(!abilities.any_restriction());
    // Either restriction alone takes the chat and player messages only.
    for (allows_chat, chat_allowed) in [(false, true), (true, false), (false, false)] {
        let abilities =
            ChatAbilities::compute(ChatVisibility::Full, true, allows_chat, chat_allowed);
        assert_eq!(
            fields(&abilities),
            (false, true, false, true),
            "launcher {allows_chat}, profile {chat_allowed}"
        );
        assert!(abilities.any_restriction());
        assert!(!abilities.allows("hi"));
        assert!(abilities.allows("/time set day"));
        assert!(!abilities.shows(ChatSource::Player));
        assert!(abilities.shows(ChatSource::Server));
    }
    // The option's stronger restrictions still take what they take on top.
    let abilities = ChatAbilities::compute(ChatVisibility::Hidden, true, true, false);
    assert_eq!(fields(&abilities), (false, false, false, false));
    let abilities = ChatAbilities::compute(ChatVisibility::System, true, false, true);
    assert_eq!(fields(&abilities), (false, true, false, true));
}

/// The restriction the option sets is a usage line: red, under the input, for
/// a command the Chat option takes and for a message it takes.
#[test]
fn restricted_input_says_why_it_will_not_send() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    let usage = |visibility, line: &str| {
        let mut screen = ChatScreen::new(
            &m,
            &c,
            "",
            false,
            0,
            640,
            360,
            ChatAbilities::new(visibility),
        );
        screen.type_text(&m, &c, line);
        screen.usage.iter().map(|t| t.plain()).collect::<Vec<_>>()
    };
    assert_eq!(usage(ChatVisibility::Full, "hi"), Vec::<String>::new());
    // The font has no language files here, so the line is its key.
    assert_eq!(
        usage(ChatVisibility::System, "hi"),
        ["chat_screen.messages_not_allowed"]
    );
    // A command the option allows says nothing about the restriction.
    assert!(
        !usage(ChatVisibility::System, "/time set day")
            .iter()
            .any(|line| line == "chat_screen.commands_not_allowed")
    );
    assert!(
        usage(ChatVisibility::Hidden, "/time set day")
            .iter()
            .any(|line| line == "chat_screen.commands_not_allowed")
    );
}

/// `ChatComponent.setVisibleMessageFilter`: a message the Chat option hides
/// on arrival is dropped; one already in the chat leaves it while the option
/// hides its kind and comes back when it shows it again.
#[test]
fn the_chat_option_filters_the_lines_both_ways() {
    let font = font();
    let mut chat = Chat::default();
    let says = |chat: &mut Chat, text: &str, source| {
        chat.add_message(&font, Text::literal(text), None, source, 0, false);
    };
    says(&mut chat, "player", ChatSource::Player);
    says(&mut chat, "server", ChatSource::Server);
    chat.set_abilities(&font, ChatAbilities::new(ChatVisibility::System));
    assert_eq!(stored(&chat), ["server"]);
    says(&mut chat, "dropped", ChatSource::Player);
    chat.set_abilities(&font, ChatAbilities::new(ChatVisibility::Hidden));
    says(&mut chat, "client", ChatSource::Client);
    assert_eq!(stored(&chat), ["client"]);
    chat.set_abilities(&font, ChatAbilities::new(ChatVisibility::Full));
    assert_eq!(stored(&chat), ["client", "server", "player"]);
}

/// A server's own chat: a guest's line is a player message, so the
/// Chat option's player-message permission hides it at Commands Only and
/// Hidden; command feedback (`/list`, `/tp`) is a system message and stays
/// at Commands Only.
#[test]
fn a_guests_line_follows_the_player_message_permission() {
    let font = font();
    let shown = |visibility, source| {
        let mut chat = Chat::default();
        chat.set_abilities(&font, ChatAbilities::new(visibility));
        chat.add_message(&font, Text::literal("line"), None, source, 0, false);
        chat.messages.len()
    };
    for (visibility, player, system) in [
        (ChatVisibility::Full, 1, 1),
        (ChatVisibility::System, 0, 1),
        (ChatVisibility::Hidden, 0, 0),
    ] {
        assert_eq!(
            shown(visibility, ChatSource::Player),
            player,
            "{visibility:?}"
        );
        assert_eq!(
            shown(visibility, ChatSource::Server),
            system,
            "{visibility:?}"
        );
    }
}

/// `ChatComponent.deleteMessageOrDelay`: a deleted message shows for 60
/// ticks from when it was added, then becomes the grey italic
/// `chat.deleted_marker` line with the system bar; the other lines stay.
#[test]
fn a_deleted_message_shows_60_ticks_then_becomes_the_marker() {
    let font = font();
    let mut chat = Chat::default();
    let secret = [7; 256];
    chat.add_signed_message(
        &font,
        Text::literal("<Steve> secret"),
        Some(secret),
        100,
        false,
    );
    chat.add_signed_message(
        &font,
        Text::literal("<Alex> hi"),
        Some([8; 256]),
        110,
        false,
    );
    let marker = Chat::deleted_marker().plain();
    chat.delete_message_with(&font, &secret, 130);
    assert_eq!(
        stored(&chat),
        ["<Alex> hi", "<Steve> secret"],
        "too new: delayed"
    );
    chat.process_deletions(&font, 159);
    assert_eq!(stored(&chat), ["<Alex> hi", "<Steve> secret"]);
    chat.process_deletions(&font, 160);
    assert_eq!(stored(&chat), ["<Alex> hi".to_owned(), marker.clone()]);
    assert!(chat.deletions.is_empty());
    let line = &chat.lines[1];
    let tag = line.tag.as_ref().unwrap();
    assert_eq!(tag.color, SYSTEM_INDICATOR);
    assert_eq!(tag.text.translation_key(), Some("chat.tag.system"));
    assert_eq!(line.added, 100, "the marker keeps the message's time");
    assert!(
        line.content
            .spans
            .iter()
            .all(|s| s.style.color == Some(text::GRAY) && s.style.is_italic())
    );
    assert_eq!(
        chat.messages[1].content.translation_key(),
        Some("chat.deleted_marker")
    );
    // A message shown 60 ticks already is replaced at once; an unknown or
    // already deleted signature changes nothing.
    chat.delete_message_with(&font, &[8; 256], 170);
    assert_eq!(stored(&chat), [marker.clone(), marker.clone()]);
    chat.delete_message_with(&font, &secret, 200);
    chat.delete_message_with(&font, &[9; 256], 200);
    assert_eq!(stored(&chat), [marker.clone(), marker]);
    assert!(chat.deletions.is_empty());
}

/// `SuggestionsList.select` says an entry once (`lastNarratedEntry`), as
/// "suggestion N out of M", with its tooltip when it has one.
#[test]
fn a_suggestion_is_narrated_by_its_place_once() {
    let suggestion = |text: &str, tooltip: Option<&str>| Suggestion {
        range: (1, 1),
        text: text.into(),
        tooltip: tooltip.map(str::to_owned),
        int_value: None,
    };
    let mut l = SuggestionList {
        rect: [0; 4],
        original: "/".into(),
        list: vec![
            suggestion("give", None),
            suggestion("gamemode", Some("Mode")),
        ],
        offset: 0,
        current: 1,
        last_mouse: (0, 0),
        tab_cycles: false,
        last_narrated: 0,
    };
    let said = l.narration_message().component();
    assert_eq!(l.last_narrated, 1);
    assert_eq!(said["translate"], "narration.suggestion.tooltip");
    assert_eq!(said["with"].as_array().map(Vec::len), Some(4));
    l.current = 0;
    let said = l.narration_message().component();
    assert_eq!(said["translate"], "narration.suggestion");
    assert_eq!(said["with"].as_array().map(Vec::len), Some(3));
}

#[test]
fn a_chat_message_is_trimmed_and_its_whitespace_runs_collapsed() {
    // ChatScreen.normalizeChatMessage: String.trim, then StringUtils
    // .normalizeSpace, so a command gets the arguments the player meant.
    assert_eq!(normalize_chat_message("  hello   there  "), "hello there");
    assert_eq!(normalize_chat_message("/msg  Alex\thi"), "/msg Alex hi");
    assert_eq!(normalize_chat_message("a\n\nb\r\nc"), "a b c");
    assert_eq!(normalize_chat_message("\t \n"), "");
    assert_eq!(normalize_chat_message(""), "");
    // Character.isWhitespace is not str::trim's Unicode whitespace: U+00A0 is
    // no Java whitespace, so it is neither trimmed nor collapsed, while the
    // ideographic space U+3000 and Java's U+001C separators are.
    assert_eq!(normalize_chat_message(" \u{a0} hi"), "\u{a0} hi");
    assert_eq!(normalize_chat_message("a\u{a0}\u{a0}b"), "a\u{a0}\u{a0}b");
    assert_eq!(normalize_chat_message("a\u{3000}\u{3000}b"), "a b");
    assert_eq!(normalize_chat_message("a\u{1c}b"), "a b");
}

#[test]
fn a_chat_message_is_cut_to_the_256_utf16_units_the_packet_holds() {
    // StringUtil.trimChatMessage counts String.length(), UTF-16 code units:
    // 256 ASCII characters are all kept, 257 are cut to 256.
    assert_eq!(normalize_chat_message(&"a".repeat(256)).len(), 256);
    assert_eq!(normalize_chat_message(&"a".repeat(300)).len(), 256);
    // An emoji is two units, so 128 of them fill the packet and the 129th is
    // dropped: chars().take(256) would keep all 129 and the server would
    // reject the message.
    let emoji = normalize_chat_message(&"\u{1f600}".repeat(129));
    assert_eq!(emoji, "\u{1f600}".repeat(128));
    assert_eq!(emoji.encode_utf16().count(), 256);
    // A cut between the halves of a pair keeps the character below it.
    let mixed = format!("{}\u{1f600}", "b".repeat(255));
    assert_eq!(normalize_chat_message(&mixed), "b".repeat(255));
}

/// PvP & HUD's chat options: the time before each message, and a repeated message counted on
/// its own lines instead of filling the chat.
#[test]
fn timestamps_and_compact_chat_change_the_lines_not_the_messages() {
    let font = font();
    let mut chat = Chat {
        clock: Some((9, 5)),
        ..Chat::default()
    };
    chat.qol.compact = true;
    let says = |chat: &mut Chat, text: &str| {
        chat.add_message(
            &font,
            Text::literal(text),
            None,
            ChatSource::Server,
            0,
            false,
        );
    };
    says(&mut chat, "gg");
    says(&mut chat, "gg");
    says(&mut chat, "gg");
    assert_eq!(stored(&chat), ["gg (x3)"]);
    says(&mut chat, "wp");
    says(&mut chat, "gg");
    assert_eq!(stored(&chat), ["gg", "wp", "gg (x3)"]);
    assert_eq!(chat.received, 5, "every message still counts as received");
    chat.qol.timestamps = true;
    chat.rewrap(&font);
    assert_eq!(
        stored(&chat),
        ["[09:05] gg", "[09:05] wp", "[09:05] gg (x3)"]
    );
    // Copying takes the message as it came: no time, no count.
    assert_eq!(&*chat.lines[2].message, "gg");
    // Turned off, the history shows each repeat as it was counted.
    chat.qol = ChatQol::default();
    chat.rewrap(&font);
    assert_eq!(stored(&chat), ["gg", "wp", "gg (x3)"]);
}

/// PvP & HUD's chat search: only the messages holding the query show, in any case; clearing
/// it brings every line back.
#[test]
fn the_chat_search_keeps_the_matching_messages() {
    let font = font();
    let mut chat = Chat::default();
    for text in ["Alpha one", "beta", "ALPHABET soup"] {
        chat.add_message(
            &font,
            Text::literal(text),
            None,
            ChatSource::Server,
            0,
            false,
        );
    }
    chat.set_search_with(&font, Some("alpha"));
    assert!(chat.searching());
    assert_eq!(stored(&chat), ["ALPHABET soup", "Alpha one"]);
    // A new message that doesn't match stays out of sight until the search ends.
    chat.add_message(
        &font,
        Text::literal("gamma"),
        None,
        ChatSource::Server,
        0,
        false,
    );
    assert_eq!(stored(&chat).len(), 2);
    chat.set_search_with(&font, Some("  "));
    assert!(!chat.searching());
    assert_eq!(
        stored(&chat),
        ["gamma", "ALPHABET soup", "beta", "Alpha one"]
    );
}

/// Search and copy read a message as the chat shows it: legacy `§` codes format it, they
/// aren't text.
#[test]
fn the_chat_search_and_copy_skip_legacy_codes() {
    let font = font();
    let mut chat = Chat::default();
    for text in ["He§cllo", "§aplain"] {
        chat.add_message(
            &font,
            Text::literal(text),
            None,
            ChatSource::Server,
            0,
            false,
        );
    }
    assert_eq!(&*chat.lines[1].message, "Hello");
    chat.set_search_with(&font, Some("hello"));
    assert_eq!(chat.lines.len(), 1);
    // `c` and `a` are codes here, not letters of either message.
    chat.set_search_with(&font, Some("c"));
    assert_eq!(chat.lines.len(), 0);
}

/// `ChatComponent`'s queue row: the pending count, the click that shows the
/// next held message, and the hover text that says so.
#[test]
fn the_queue_row_counts_held_messages_and_opens_the_next() {
    use crate::text::ClickEvent;
    let line = queue_line(3);
    assert_eq!(line.plain(), "chat.queue");
    let style = line.chars().next().unwrap().1;
    assert!(matches!(
        &style.click,
        Some(ClickEvent::Custom { id, payload: None }) if id.as_str() == QUEUE_EXPAND_ID
    ));
    assert_eq!(
        style.hover.as_deref().map(Text::plain),
        Some("chat.queue.tooltip".to_string())
    );
}

/// The row sits in the band below the messages (`chatBottom .. +9`) and is
/// only there while the queue holds something.
#[test]
fn the_queue_row_is_drawn_under_the_messages_only_while_queued() {
    let font = font();
    let mut chat = Chat::default();
    add(&mut chat, &font, Text::literal("hi"));
    chat.queue = 3;
    let draws = chat.layout(361, 0.0, false);
    assert!(
        draws
            .iter()
            .any(|d| matches!(d, GuiDraw::Text { text, .. } if text.plain() == "chat.queue"))
    );
    assert!(draws.iter().any(|d| matches!(
        d,
        GuiDraw::Fill {
            x0: -2,
            y0: 321,
            x1: 324,
            y1: 330,
            ..
        }
    )));
    chat.queue = 0;
    assert!(
        !chat
            .layout(361, 0.0, false)
            .iter()
            .any(|d| matches!(d, GuiDraw::Text { text, .. } if text.plain() == "chat.queue"))
    );
}

/// The row's glyphs take the click (a `ClickableStyleFinder` over the row),
/// and nothing above or below it does.
#[test]
fn a_click_on_the_queue_row_is_the_next_held_message() {
    let font = font();
    let mut chat = Chat::default();
    add(&mut chat, &font, Text::literal("hi"));
    chat.queue = 2;
    let height = 361;
    let scale = chat.options.scale;
    let bottom = ((height - 40) as f64 / scale).floor();
    let at = |chat: &Chat, gui_x: f64, gui_y: f64| {
        chat.queue_style_at(&font, height, (gui_x + 4.0) * scale, gui_y * scale)
    };
    assert!(at(&chat, 0.5, bottom + 1.0).is_some());
    assert!(at(&chat, 0.5, bottom + 2.0).is_some());
    assert!(at(&chat, 0.5, bottom).is_none());
    assert!(at(&chat, 0.5, bottom + 10.0).is_none());
    assert!(at(&chat, -1.0, bottom + 2.0).is_none());
    chat.queue = 0;
    assert!(at(&chat, 0.5, bottom + 2.0).is_none());
}

/// A piece of chat text that does `click` when pressed.
fn link(text: &str, click: &ClickEvent, color: Option<u32>) -> Text {
    Text::styled(
        text,
        Style {
            click: Some(click.clone()),
            color,
            ..Style::default()
        },
    )
}

fn middle([x, y, w, h]: [f32; 4]) -> (f64, f64) {
    (f64::from(x + w / 2.0), f64::from(y + h / 2.0))
}

/// What a controller's focus lands on in the open chat: each link, as wide as its text and as tall
/// as its line, and a press at its middle is that link's click.
#[test]
fn the_links_of_the_lines_in_view_are_press_targets() {
    let font = font();
    let run = ClickEvent::RunCommand("/say hi".into());
    let fill = ClickEvent::SuggestCommand("/tp 1 2 3".into());
    let height = 361;
    for scale in [0.5, 1.0] {
        let mut chat = Chat::default();
        chat.options.scale = scale;
        add(&mut chat, &font, Text::literal("no link here"));
        // One link in two colours, then another on the same line.
        let line = Text::literal("Run ")
            .append(link("[cli", &run, None))
            .append(link("ck]", &run, Some(text::GREEN)))
            .append(Text::literal(" or "))
            .append(link("[fill]", &fill, None));
        add(&mut chat, &font, line);

        let targets = chat.press_targets(&font, height, false);
        let texts: Vec<&str> = targets.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["[click]", "[fill]"]);
        let scale = scale as f32;
        let line_height = chat.options.line_height() as f32;
        let bottom = ((height - 40) as f32 / scale).floor();
        let mut left = 4.0 + font.width("Run ");
        for (target, click) in targets.iter().zip([&run, &fill]) {
            let text = &target.text;
            let width = font.width(text);
            // The text's own place from a pixel left of it; its outline a pixel past its
            // right and under the line.
            let top = bottom - line_height;
            let expected = [left - 1.0, top, width, line_height].map(|v| v * scale);
            assert_eq!(target.rect, expected, "{text} at scale {scale}");
            let outline = [left - 1.0, top, width + 1.0, line_height + 1.0].map(|v| v * scale);
            assert_eq!(target.outline, outline, "{text} at scale {scale}");
            let (x, y) = middle(target.rect);
            assert_eq!(chat.click_at(&font, height, x, y).as_ref(), Some(click));
            left += width + font.width(" or ");
        }

        // PvP & HUD's copy on click: the text between the links copies its message, so it is a
        // target too, on the older line above as well.
        let targets = chat.press_targets(&font, height, true);
        let texts: Vec<&str> = targets.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["Run ", "[click]", " or ", "[fill]", "no link here"]);
        for PressTarget { text, rect, .. } in &targets {
            let (x, y) = middle(*rect);
            let plain = !text.starts_with('[');
            assert_eq!(
                chat.click_at(&font, height, x, y).is_none(),
                plain,
                "{text}"
            );
            assert!(chat.message_at(height, x, y).is_some(), "{text}");
        }
    }
}

/// Lines scrolled out of the open chat are no targets, and the queue row under the messages is
/// one while it holds something.
#[test]
fn press_targets_follow_the_scroll_and_the_queue_row() {
    let font = font();
    let mut chat = Chat::default();
    let height = 361;
    let command = |i: usize| ClickEvent::RunCommand(format!("/line {i}"));
    for i in 0..30 {
        add(&mut chat, &font, link("[go]", &command(i), None));
    }
    let page = chat.lines_per_page(true);
    for scroll in [0, 5] {
        chat.scroll = scroll;
        let targets = chat.press_targets(&font, height, false);
        assert_eq!(targets.len(), page);
        // From the newest line in view up.
        for (row, target) in targets.iter().enumerate() {
            let (x, y) = middle(target.rect);
            let expected = Some(command(29 - scroll - row));
            assert_eq!(chat.click_at(&font, height, x, y), expected);
        }
    }

    chat.queue = 2;
    let targets = chat.press_targets(&font, height, false);
    assert_eq!(targets.len(), page + 1);
    let (x, y) = middle(targets[page].rect);
    let style = chat.queue_style_at(&font, height, x, y);
    assert!(matches!(
        style.and_then(|s| s.click),
        Some(ClickEvent::Custom { id, .. }) if id.as_str() == QUEUE_EXPAND_ID
    ));
    assert_eq!(chat.click_at(&font, height, x, y), None);
}

/// The D-pad steps between neighbouring targets, lines above and below and links side by side:
/// a step only goes to a rectangle that doesn't overlap the focused one.
#[test]
fn the_d_pad_steps_between_neighbouring_lines_and_links() {
    use horizon_client_input::gamepad::{Button, focus_step_strict};
    let font = font();
    let run = ClickEvent::RunCommand("/say hi".into());
    let fill = ClickEvent::SuggestCommand("/tp 1 2 3".into());
    for scale in [0.5, 1.0] {
        let mut chat = Chat::default();
        chat.options.scale = scale;
        add(&mut chat, &font, link("[go]", &run, None));
        add(
            &mut chat,
            &font,
            link("[go]", &run, None).append(link("[fill]", &fill, None)),
        );
        chat.queue = 1;
        // The newest line's two links, the older line's, then the queue row.
        let rects: Vec<[f32; 4]> = chat
            .press_targets(&font, 361, false)
            .into_iter()
            .map(|t| t.rect)
            .collect();
        assert_eq!(rects.len(), 4, "at scale {scale}");
        let step = |from: usize, button| focus_step_strict(rects[from], button, &rects);
        assert_eq!(step(0, Button::DPadRight), Some(1), "at scale {scale}");
        assert_eq!(step(1, Button::DPadLeft), Some(0), "at scale {scale}");
        assert_eq!(step(0, Button::DPadUp), Some(2), "at scale {scale}");
        assert_eq!(step(2, Button::DPadDown), Some(0), "at scale {scale}");
        assert_eq!(step(0, Button::DPadDown), Some(3), "at scale {scale}");
        assert_eq!(step(3, Button::DPadUp), Some(0), "at scale {scale}");
    }
}

/// A repeat merged by compact chat leaves a reader scrolled up where they were.
#[test]
fn a_compact_repeat_keeps_the_scrolled_view_still() {
    let font = font();
    let mut chat = Chat::default();
    chat.qol.compact = true;
    let says = |chat: &mut Chat, text: &str| {
        chat.add_message(
            &font,
            Text::literal(text),
            None,
            ChatSource::Server,
            0,
            true,
        );
    };
    for i in 0..60 {
        says(&mut chat, &format!("line {i}"));
    }
    says(&mut chat, "gg");
    chat.scroll_by(5, true);
    assert_eq!(chat.scroll, 5);
    says(&mut chat, "gg");
    assert_eq!(chat.lines[0].content.plain(), "gg (x2)");
    assert_eq!(chat.scroll, 5);
    // A new message still pushes the view up by its line.
    says(&mut chat, "new");
    assert_eq!(chat.scroll, 6);
}

/// `FilterMask.applyWithFormatting`: a pass-through mask keeps the message, a
/// fully filtered one hides it, and a partial one turns each masked UTF-16 unit
/// into a dark grey `#` whose hover reads `chat.filtered`.
#[test]
fn a_server_filter_mask_hides_or_masks_the_message() {
    let text = |v: &serde_json::Value| crate::component::to_text(v, &mut |s| Text::literal(s));
    let shown = |content: &str, mask: (i32, Vec<i64>)| {
        filtered_message(content, &mask).map(|v| text(&v).plain())
    };
    assert_eq!(shown("hello", (0, vec![])), Some("hello".to_owned()));
    assert_eq!(shown("hello", (1, vec![])), None);
    assert_eq!(shown("hello", (2, vec![0b0110])), Some("h##lo".to_owned()));
    assert_eq!(
        shown("hello", (2, vec![0b1_0001])),
        Some("#ell#".to_owned())
    );
    // An emoji is two UTF-16 units, so two bits and two `#`.
    assert_eq!(
        shown("a\u{1F600}b", (2, vec![0b0110])),
        Some("a##b".to_owned())
    );
    // Bit 65 is in the second word.
    let long = "x".repeat(70);
    let mut expected = long.clone();
    expected.replace_range(65..66, "#");
    assert_eq!(shown(&long, (2, vec![0, 0b10])), Some(expected));
    let masked = text(&filtered_message("hello", &(2, vec![0b0110])).unwrap());
    let hash = masked.spans.iter().find(|s| s.text == "##").unwrap();
    assert_eq!(hash.style.color, Some(text::DARK_GRAY));
    let hover = hash.style.hover.as_ref().unwrap();
    assert_eq!(hover.spans[0].text, "chat.filtered");
    assert!(
        masked
            .spans
            .iter()
            .filter(|s| s.text != "##")
            .all(|s| s.style.color.is_none())
    );
}

/// `ChatComponent.refreshTrimmedMessages`: a filter change lays the lines out
/// again but keeps `chatScrollbarPos` and `newMessageSinceScroll`; only
/// `rescaleChat` resets them, after `resetChatScroll`.
#[test]
fn a_chat_option_change_keeps_the_readers_place_but_a_rescale_does_not() {
    let font = font();
    let mut chat = Chat::default();
    for i in 0..60 {
        chat.add_message(
            &font,
            Text::literal(format!("line {i}")),
            None,
            ChatSource::Server,
            0,
            false,
        );
    }
    chat.scroll = 3;
    chat.new_since_scroll = true;
    chat.set_abilities(&font, ChatAbilities::new(ChatVisibility::System));
    assert_eq!(chat.scroll, 3);
    assert!(chat.new_since_scroll);
    let atlas = crate::hud::test_atlas();
    chat.rescale(&atlas);
    assert_eq!(chat.scroll, 0);
    assert!(!chat.new_since_scroll);
}

/// `SuggestionsList.extractRenderState`: the list's rectangle asks for the
/// pointing hand; outside it the cursor stays the arrow.
#[test]
fn the_suggestion_list_asks_for_the_pointing_hand() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "/");
    let rect = screen
        .suggestions
        .as_ref()
        .expect("the root commands are a suggestion list")
        .rect;
    let _ = crate::widgets::take_cursor();
    screen.draw(&m, (rect[0] + 2, rect[1] + 2), 0, 0);
    assert_eq!(
        crate::widgets::take_cursor(),
        crate::widgets::Cursor::PointingHand
    );
    let _ = crate::widgets::take_cursor();
    screen.draw(&m, (rect[0] - 1, rect[1] + 2), 0, 0);
    assert_eq!(crate::widgets::take_cursor(), crate::widgets::Cursor::Arrow);
}

/// The shown suggestion list, top to bottom.
fn shown(screen: &ChatScreen) -> Vec<&str> {
    screen.suggestions.as_ref().map_or_else(Vec::new, |l| {
        l.list.iter().map(|s| s.text.as_str()).collect()
    })
}

/// Mods' completions for plain chat (`take_chat_query`, `add_chat_suggestions`)
/// join the players' names as `Suggestions.merge` joins two lists: one of each,
/// sorted ignoring case; `CommandSuggestions.sortSuggestions` then puts first
/// those starting with the typed word, compared as typed.
#[test]
fn mods_chat_suggestions_join_the_players_in_vanillas_order() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries {
        players: vec!["Steve".into(), "Alex".into()],
        ..Registries::default()
    };
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "hi st");
    let (input, cursor) = screen.take_chat_query().expect("plain chat asks mods");
    assert_eq!((input.as_str(), cursor), ("hi st", 5));
    assert_eq!(screen.take_chat_query(), None, "asked once per change");
    let entries = ["stack", "Strider", "st", "Steve", ":star:"].map(String::from);
    screen.add_chat_suggestions(&input, cursor, entries.to_vec());
    press(&mut screen, &m, &c, K::Tab);
    // "st" only repeats the word and "Steve" is listed once.
    assert_eq!(shown(&screen), ["stack", ":star:", "Steve", "Strider"]);
    press(&mut screen, &m, &c, K::Tab);
    assert_eq!(screen.value(), "hi stack");
    assert_eq!(
        screen.take_suggestion_completion(),
        Some(SuggestionCompletion {
            original: "hi st".into(),
            range: (3, 5),
            text: "stack".into(),
            input: "hi stack".into(),
        })
    );
}

/// A mod's completion replaces the word before the cursor and keeps the text
/// after it, as a player's name does (`getLastWordIndex` of the text up to the
/// cursor). It is shown whether or not it starts with that word.
#[test]
fn a_mods_chat_suggestion_replaces_the_word_before_the_cursor() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries::default();
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "hi :sm there");
    screen.edit_input(&m, &c, |field| field.set_cursor_and_highlight(&m, 6));
    let (input, cursor) = screen.take_chat_query().expect("plain chat asks mods");
    assert_eq!((input.as_str(), cursor), ("hi :sm there", 6));
    screen.add_chat_suggestions(&input, cursor, vec!["😄".into()]);
    for _ in 0..2 {
        press(&mut screen, &m, &c, K::Tab);
    }
    assert_eq!(screen.value(), "hi 😄 there");
    assert_eq!(
        screen.take_suggestion_completion(),
        Some(SuggestionCompletion {
            original: "hi :sm there".into(),
            range: (3, 6),
            text: "😄".into(),
            input: "hi 😄 there".into(),
        })
    );
}

/// Commands keep vanilla's completions: mods are not asked about one and what
/// they offer never joins its list. Blank text asks nothing; a draft the chat
/// opens on does; an answer for text that has since changed joins nothing.
#[test]
fn chat_suggestions_leave_commands_blank_text_and_stale_answers_alone() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries {
        permission: 4,
        ..Registries::default()
    };
    let c = game_commands(&registries);
    let new =
        |initial: &str, draft: bool| ChatScreen::new(&m, &c, initial, draft, 0, 640, 360, full());

    let mut command = new("", false);
    command.type_text(&m, &c, "/gamem");
    assert_eq!(command.take_chat_query(), None, "a command");
    command.add_chat_suggestions("/gamem", 6, vec!["gamemodes".into()]);
    // Escape hides the list; Tab shows it again from what is pending.
    press(&mut command, &m, &c, K::Escape);
    press(&mut command, &m, &c, K::Tab);
    assert_eq!(shown(&command), ["gamemode"]);

    let mut blank = new("", false);
    assert_eq!(blank.take_chat_query(), None, "an empty box");
    blank.type_text(&m, &c, "   ");
    assert_eq!(blank.take_chat_query(), None, "spaces");

    let mut draft = new("hello", true);
    assert_eq!(draft.take_chat_query(), Some(("hello".into(), 5)));

    let mut stale = new("", false);
    stale.type_text(&m, &c, "hi st");
    let (input, cursor) = stale.take_chat_query().expect("plain chat asks mods");
    stale.type_text(&m, &c, "a");
    stale.add_chat_suggestions(&input, cursor, vec!["stack".into()]);
    assert_eq!(stale.take_chat_query(), Some(("hi sta".into(), 6)));
    press(&mut stale, &m, &c, K::Tab);
    assert!(shown(&stale).is_empty());
    assert_eq!(stale.value(), "hi sta");
}

/// A completion in the middle of the text works vanilla's list out again with
/// the cursor at the end (`EditBox.setValue`), then moves the cursor back to
/// the completion's end (`SuggestionsList.useSuggestion`). Mods are asked at
/// the cursor the list was worked out with, so their entries join the players'
/// names for the same word.
#[test]
fn after_a_completion_mods_are_asked_at_the_lists_cursor() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries {
        players: vec!["Alex".into(), "Theresa".into()],
        ..Registries::default()
    };
    let c = game_commands(&registries);
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "hi al ther");
    screen.edit_input(&m, &c, |field| field.set_cursor_and_highlight(&m, 5));
    for _ in 0..2 {
        press(&mut screen, &m, &c, K::Tab);
    }
    assert_eq!(screen.value(), "hi Alex ther");
    assert_eq!(
        screen.input.cursor, 7,
        "the cursor stays after the completion"
    );
    let (input, cursor) = screen.take_chat_query().expect("the completion asks mods");
    assert_eq!((input.as_str(), cursor), ("hi Alex ther", 12));
    screen.add_chat_suggestions(&input, cursor, vec!["Theo".into()]);
    // Escape hides the list; Tab shows it again from what is pending.
    press(&mut screen, &m, &c, K::Escape);
    press(&mut screen, &m, &c, K::Tab);
    assert_eq!(shown(&screen), ["Theo", "Theresa"]);
}

/// The lines a message adds, as the loop did before only the survivors were kept:
/// every wrapped line inserted at the front, the trim to 100 after the last.
fn reference_lines(chat: &Chat, font: &Font, content: &Text, previous: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = previous.to_vec();
    let shown = chat.displayed(content);
    for line in font.wrap_components(&shown, chat.max_width()) {
        lines.insert(0, line.plain());
    }
    lines.truncate(100);
    lines
}

fn stored(chat: &Chat) -> Vec<String> {
    chat.lines.iter().map(|l| l.content.plain()).collect()
}

#[test]
#[ignore = "daily"]
fn a_long_message_keeps_the_newest_hundred_lines_newest_first() {
    let font = font();
    let mut chat = Chat::default();
    let mut expected: Vec<String> = Vec::new();
    // Short messages, one of a few lines, then ones past the 100-line cap.
    let long = "abc ".repeat(40_000);
    let few = "abc ".repeat(chat.max_width() as usize / 2);
    let mut over_100 = false;
    let mut few_lines = 0;
    for text in ["first", &few, &long, "last", &long] {
        let content = Text::literal(text);
        expected = reference_lines(&chat, &font, &content, &expected);
        chat.add_message(&font, content, None, ChatSource::Server, 0, false);
        assert_eq!(stored(&chat), expected);
        assert!(chat.lines.len() <= 100);
        over_100 |= chat.messages[0].wrapped > 100;
        if text == few {
            few_lines = chat.messages[0].wrapped;
        }
    }
    assert!(over_100, "one message must wrap into more than 100 lines");
    assert!((2..100).contains(&few_lines), "got {few_lines}");
}

#[test]
fn a_keyed_chat_line_is_replaced_in_place_and_keeps_its_position() {
    let font = font();
    let mut chat = Chat::default();
    chat.add_message(
        &font,
        Text::literal("before"),
        None,
        ChatSource::Client,
        10,
        false,
    );
    chat.set_next_key("alpha", "status");
    chat.add_message(
        &font,
        Text::literal("LP: 100"),
        None,
        ChatSource::Client,
        20,
        false,
    );
    chat.add_message(
        &font,
        Text::literal("after"),
        None,
        ChatSource::Client,
        30,
        false,
    );
    assert_eq!(stored(&chat), ["after", "LP: 100", "before"]);
    assert_eq!(chat.received, 3);
    assert_eq!(chat.take_receipts(3), ["after", "LP: 100", "before"]);

    assert!(chat.replace_keyed_with(
        &font,
        "alpha",
        "status",
        Text::literal("LP: 250"),
        90,
        false,
    ));
    assert_eq!(stored(&chat), ["after", "LP: 250", "before"]);
    assert_eq!(chat.messages[1].added, 90);
    assert_eq!(chat.lines[1].added, 90);
    assert_eq!(chat.received, 4);
    assert_eq!(chat.take_receipts(1), ["LP: 250"]);

    assert!(
        !chat.replace_keyed_with(&font, "alpha", "missing", Text::literal("nope"), 100, false,)
    );
    assert_eq!(chat.received, 4);
}

#[test]
fn a_keyed_chat_line_can_be_removed() {
    let font = font();
    let mut chat = Chat::default();
    chat.add_message(
        &font,
        Text::literal("plain"),
        None,
        ChatSource::Client,
        10,
        false,
    );
    chat.set_next_key("alpha", "status");
    chat.add_message(
        &font,
        Text::literal("status 1"),
        None,
        ChatSource::Client,
        20,
        false,
    );
    chat.add_message(
        &font,
        Text::literal("newer"),
        None,
        ChatSource::Client,
        30,
        false,
    );

    assert_eq!(chat.remove_keyed_with(&font, "alpha", "status", false), 1);
    assert_eq!(stored(&chat), ["newer", "plain"]);
    assert_eq!(chat.remove_keyed_with(&font, "alpha", "status", false), 0);

    // Re-adding under the same key after removal places it at the newest position.
    chat.set_next_key("alpha", "status");
    chat.add_message(
        &font,
        Text::literal("status 2"),
        None,
        ChatSource::Client,
        40,
        false,
    );
    assert_eq!(stored(&chat), ["status 2", "newer", "plain"]);
}

#[test]
fn another_mods_chat_line_with_the_same_key_is_left_alone() {
    let font = font();
    let mut chat = Chat::default();
    chat.add_message(
        &font,
        Text::literal("untagged"),
        None,
        ChatSource::Client,
        10,
        false,
    );
    chat.set_next_key("alpha", "status");
    chat.add_message(
        &font,
        Text::literal("alpha 1"),
        None,
        ChatSource::Client,
        20,
        false,
    );
    chat.set_next_key("beta", "status");
    chat.add_message(
        &font,
        Text::literal("beta 1"),
        None,
        ChatSource::Client,
        30,
        false,
    );

    assert!(chat.replace_keyed_with(
        &font,
        "alpha",
        "status",
        Text::literal("alpha 2"),
        40,
        false,
    ));
    assert_eq!(stored(&chat), ["beta 1", "alpha 2", "untagged"]);

    assert_eq!(chat.remove_keyed_with(&font, "alpha", "status", false), 1);
    assert_eq!(stored(&chat), ["beta 1", "untagged"]);
    assert_eq!(chat.remove_keyed_with(&font, "alpha", "status", false), 0);
    assert_eq!(stored(&chat), ["beta 1", "untagged"]);
}

#[test]
fn compact_chat_does_not_merge_a_keyed_line() {
    let font = font();
    let mut chat = Chat::default();
    chat.qol.compact = true;

    chat.add_message(
        &font,
        Text::literal("same"),
        None,
        ChatSource::Client,
        10,
        false,
    );
    chat.set_next_key("alpha", "status");
    chat.add_message(
        &font,
        Text::literal("same"),
        None,
        ChatSource::Client,
        20,
        false,
    );
    chat.add_message(
        &font,
        Text::literal("same"),
        None,
        ChatSource::Client,
        30,
        false,
    );
    assert_eq!(stored(&chat), ["same", "same", "same"]);
    assert_eq!(chat.messages.len(), 3);

    assert!(chat.replace_keyed_with(
        &font,
        "alpha",
        "status",
        Text::literal("updated"),
        40,
        false,
    ));
    assert_eq!(stored(&chat), ["same", "updated", "same"]);
}

#[test]
fn a_keyed_replacement_that_wraps_to_more_or_fewer_lines_keeps_the_readers_place() {
    let font = font();
    let mut chat = Chat::default();
    for i in 0..30 {
        chat.add_message(
            &font,
            Text::literal(format!("msg {i}")),
            None,
            ChatSource::Client,
            i,
            true,
        );
    }
    chat.set_next_key("alpha", "status");
    chat.add_message(
        &font,
        Text::literal("short"),
        None,
        ChatSource::Client,
        30,
        true,
    );

    chat.scroll_by(5, true);
    assert_eq!(chat.scroll, 5);
    let anchor = chat.lines[chat.scroll].content.plain();
    assert!(!chat.new_since_scroll);

    let wide = "word ".repeat(chat.max_width() as usize / 2);
    assert!(chat.replace_keyed_with(&font, "alpha", "status", Text::literal(wide), 40, true,));
    let expanded = chat.messages[0].wrapped;
    assert!(expanded > 1, "replacement should wrap to multiple lines");
    assert_eq!(chat.lines[chat.scroll].content.plain(), anchor);
    assert!(chat.new_since_scroll);

    assert!(chat.replace_keyed_with(
        &font,
        "alpha",
        "status",
        Text::literal("short again"),
        50,
        true,
    ));
    assert_eq!(chat.messages[0].wrapped, 1);
    assert_eq!(chat.scroll, 5);
    assert_eq!(chat.lines[chat.scroll].content.plain(), anchor);
}

#[test]
fn a_keyed_replacement_follows_the_timestamps_and_the_search() {
    let font = font();
    let mut chat = Chat::default();
    chat.qol.timestamps = true;
    chat.clock = Some((9, 15));
    chat.set_next_key("alpha", "status");
    chat.add_message(
        &font,
        Text::literal("altar 10"),
        None,
        ChatSource::Client,
        10,
        false,
    );
    assert_eq!(stored(&chat), ["[09:15] altar 10"]);

    chat.clock = Some((9, 42));
    assert!(chat.replace_keyed_with(
        &font,
        "alpha",
        "status",
        Text::literal("altar 20"),
        20,
        false,
    ));
    assert_eq!(stored(&chat), ["[09:42] altar 20"]);

    chat.set_search_with(&font, Some("soul"));
    assert!(stored(&chat).is_empty());

    assert!(chat.replace_keyed_with(
        &font,
        "alpha",
        "status",
        Text::literal("soul 99"),
        30,
        false,
    ));
    assert_eq!(stored(&chat), ["[09:42] soul 99"]);
}

/// `ComponentRenderUtils.clipText`: a prompt wider than the chat width is cut
/// at the width left after the ellipsis and ends in "..."; one that fits is
/// drawn whole.
#[test]
fn an_overlong_prompt_is_clipped_with_an_ellipsis_at_the_chat_width() {
    let font = font();
    let chat = Chat::default();
    let plain = Style::default();
    let a = font.advance('a', &plain);
    let dot = font.advance('.', &plain);
    assert!(a > 0.0 && dot > 0.0, "the test font measures its glyphs");
    let max_width = chat.options.width_px() as f32;
    let kept = ((max_width - 3.0 * dot) / a).floor() as usize;
    let drawn = |prompt: Text| {
        chat.prompt_above(&font, 200, prompt, 1)
            .into_iter()
            .find_map(|d| match d {
                GuiDraw::Text { text, .. } => Some(text.plain()),
                _ => None,
            })
            .expect("the prompt row draws its text")
    };
    assert_eq!(
        drawn(Text::literal("Chat is restricted")),
        "Chat is restricted"
    );
    let text = drawn(Text::literal("a".repeat(kept + 5)));
    assert_eq!(text, format!("{}...", "a".repeat(kept)));
    let width: f32 = text.chars().map(|c| font.advance(c, &plain)).sum();
    assert!(width <= max_width, "{width} within {max_width}");
}

/// Lines a mod keeps across a change of server must not act on the next one.
#[test]
fn kept_lines_lose_the_clicks_that_act_on_a_server() {
    let font = font();
    let tag = std::sync::Arc::new(horizon_core::nbt::Tag::String("minecraft:quests".into()));
    let url = ClickEvent::OpenUrl("https://example.com".into());
    let copy = ClickEvent::CopyToClipboard("copied".into());
    let clicks = [
        (ClickEvent::RunCommand("/pay x 1000".into()), None),
        (ClickEvent::SuggestCommand("/pay x 1000".into()), None),
        (ClickEvent::ShowDialog(tag), None),
        (
            ClickEvent::Custom {
                id: "a:b".into(),
                payload: None,
            },
            None,
        ),
        (url.clone(), Some(url)),
        (copy.clone(), Some(copy)),
    ];
    for (click, kept) in clicks {
        let mut chat = Chat::default();
        let hover = std::sync::Arc::new(Text::literal("hover"));
        let line = Text::literal("press").with_style(&Style {
            click: Some(click.clone()),
            hover: Some(hover),
            ..Style::default()
        });
        chat.add_message(&font, line, None, ChatSource::Server, 0, true);
        assert_eq!(chat.click_at(&font, 360, 6.0, 315.0), Some(click));
        chat.retire_server_clicks();
        assert_eq!(chat.click_at(&font, 360, 6.0, 315.0), kept);
        // Laid out again from the kept message, as a resize does.
        chat.rewrap(&font);
        assert_eq!(chat.click_at(&font, 360, 6.0, 315.0), kept);
        assert_eq!(chat.recent_lines(1), ["press"]);
        assert!(chat.hover_at(&font, 360, 6.0, 315.0).is_some());
    }
}

#[test]
fn a_late_reply_does_not_change_an_accepted_completion() {
    let font = font();
    let m = Measure(&font);
    let registries = Registries {
        permission: 4,
        biomes: vec!["minecraft:plains".into()],
        ..Registries::default()
    };
    // The client completes biomes itself and asks the server as well.
    let d = suggestion_dispatcher(["locate", "biome", "biome"], Suggests::AskServerLocal);
    let c = Commands {
        dispatcher: &d,
        registries: &registries,
    };
    let done = "/locate biome minecraft:plains";
    let mut screen = ChatScreen::new(&m, &c, "", false, 0, 640, 360, full());
    screen.type_text(&m, &c, "/locate biome minecraft:plai");
    let (request, _) = screen.take_request().expect("the server is asked");
    press(&mut screen, &m, &c, K::Tab);
    assert_eq!(screen.value(), done);
    screen.server_suggestions(
        &m,
        &c,
        request,
        (14, 14),
        vec![("minecraft:plains".into(), None)],
    );
    press(&mut screen, &m, &c, K::Tab);
    assert_eq!(screen.value(), done);
    // The next edit asks again.
    screen.type_text(&m, &c, " ");
    press(&mut screen, &m, &c, K::Backspace);
    assert!(screen.take_request().is_some());
}

/// Mods' say over how retained messages show (`Chat::decide`): hidden, counted, replaced and
/// tinted lines, asked once per message, with the stored history untouched.
#[test]
fn a_display_decision_leaves_a_scrolled_reader_on_the_same_line() {
    let font = font();
    let mut chat = Chat::default();
    let add = |chat: &mut Chat, i: usize, focused: bool| {
        let text = Text::literal(i.to_string());
        chat.add_message(&font, text, None, ChatSource::Server, 0, focused);
    };
    for i in 0..40 {
        add(&mut chat, i, false);
    }
    chat.scroll_by(5, true);
    let line = stored(&chat)[chat.scroll].clone();
    add(&mut chat, 40, true);
    let id = chat.undecided().last().unwrap().0;
    let hidden = MessageDisplay {
        hidden: true,
        ..MessageDisplay::default()
    };
    chat.decide(&font, vec![(id, hidden)], true);
    assert_eq!(stored(&chat)[chat.scroll], line);
    chat.forget_displays(&font, true);
    assert_eq!(stored(&chat)[chat.scroll], line);
}

#[test]
fn a_decided_display_changes_the_lines_and_not_the_history() {
    let font = font();
    let mut chat = Chat::default();
    for text in ["one", "two", "three"] {
        chat.add_message(
            &font,
            Text::literal(text),
            None,
            ChatSource::Server,
            0,
            false,
        );
    }
    let pending = chat.undecided();
    assert_eq!(
        pending.iter().map(|m| m.2.plain()).collect::<Vec<_>>(),
        ["one", "two", "three"]
    );
    let [one, two, three] = [pending[0].0, pending[1].0, pending[2].0];
    let hidden = MessageDisplay {
        hidden: true,
        ..MessageDisplay::default()
    };
    let changed = MessageDisplay {
        repeats: 3,
        text: Some(Text::literal("TWO")),
        tint: Some(0x12_34_56),
        ..MessageDisplay::default()
    };
    chat.decide(
        &font,
        vec![
            (one, hidden),
            (two, changed),
            (three, MessageDisplay::default()),
        ],
        false,
    );
    assert!(chat.undecided().is_empty());
    assert_eq!(stored(&chat), ["three", "TWO (x3)"]);
    assert_eq!(chat.lines[1].tint, Some(0x12_34_56));
    assert_eq!(chat.lines[0].tint, None);
    let kept: Vec<_> = chat.retained().map(|m| (m.0, m.2.plain())).collect();
    assert_eq!(
        kept,
        [
            (one, "one".to_string()),
            (two, "two".to_string()),
            (three, "three".to_string())
        ]
    );
    // Asked again, the lines stay until answered.
    chat.redecide();
    assert_eq!(chat.undecided().len(), 3);
    assert_eq!(stored(&chat), ["three", "TWO (x3)"]);
    chat.forget_displays(&font, false);
    assert_eq!(stored(&chat), ["three", "two", "one"]);
}
