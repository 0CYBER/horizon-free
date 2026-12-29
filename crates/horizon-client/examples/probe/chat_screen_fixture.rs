//! The chat screen's input for tools/test_chat_screen_parity.py: reads one
//! JSON case per line (GUI size, history, options, typed text, keys,
//! clicks, mouse), runs `horizon_client::chat::ChatScreen` on the vanilla
//! command tree and writes the input's state and the screen's GUI calls in
//! the oracle's JSON form.
//!
//! usage: chat_screen_fixture RESOURCES REGISTRIES CASES OUTPUT
use crate::pack_screen_fixture;
use horizon_client::{
    chat::{ChatAbilities, ChatAction, ChatScreen, ChatVisibility, Commands},
    clipboard::{MemoryClipboard, edit_shortcut},
    command::vanilla,
    hud::HudAtlas,
    lang,
    screen_draw::Measure,
};
use serde_json::{Value, json};
use std::{collections::VecDeque, fmt::Write as _, fs, path::PathBuf};
use winit::keyboard::KeyCode as K;
#[path = "chat_screen_fixture/registries.rs"]
mod registries;

pub fn main() -> horizon_client::Result<()> {
    let args: Vec<PathBuf> = crate::args_os().skip(1).map(PathBuf::from).collect();
    let [root, registries, inputs, output] = args.as_slice() else {
        return Err("usage: chat_screen_fixture RESOURCES REGISTRIES CASES OUTPUT".into());
    };
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))?;
    lang::set(lang::Language::load(&[root], lang::DEFAULT));
    let m = Measure(&atlas.font);
    let reg = registries::registries(&serde_json::from_slice(&fs::read(registries)?)?, 4);
    let c = Commands {
        dispatcher: vanilla::release_dispatcher(),
        registries: &reg,
    };
    let mut out = String::new();
    for line in fs::read_to_string(inputs)?
        .lines()
        .filter(|l| !l.is_empty())
    {
        let case: Value = serde_json::from_str(line)?;
        let int = |v: &Value| v.as_i64().unwrap_or(0) as i32;
        let history: VecDeque<String> = case["history"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect();
        let (w, h) = (int(&case["width"]), int(&case["height"]));
        // `Minecraft.computeChatAbilities`' inputs (defaults as the oracle's:
        // single player, launcher and profile allow chat).
        let visibility = match case["chatVisibility"].as_str().unwrap_or("full") {
            "system" => ChatVisibility::System,
            "hidden" => ChatVisibility::Hidden,
            _ => ChatVisibility::Full,
        };
        let abilities = ChatAbilities::compute(
            visibility,
            case["multiplayer"] == true,
            case["allowsChat"] != false,
            case["chatAllowed"] != false,
        );
        let mut screen = ChatScreen::new(
            &m,
            &c,
            case["initial"].as_str().unwrap_or(""),
            false,
            history.len(),
            w,
            h,
            abilities,
        );
        screen.auto_suggestions = case["autoSuggest"] == true;
        let mut closed = false;
        for a in case["actions"].as_array().into_iter().flatten() {
            match a["type"].as_str().unwrap_or_default() {
                "type" => screen.type_text(&m, &c, a["text"].as_str().unwrap_or_default()),
                "click" => {
                    screen.click_event(
                        &m,
                        &c,
                        a["x"].as_f64().unwrap_or(0.0),
                        a["y"].as_f64().unwrap_or(0.0),
                        a["doubleClick"].as_bool().unwrap_or(false),
                    );
                    screen.release();
                }
                "press" => {
                    screen.click_event(
                        &m,
                        &c,
                        a["x"].as_f64().unwrap_or(0.0),
                        a["y"].as_f64().unwrap_or(0.0),
                        a["doubleClick"].as_bool().unwrap_or(false),
                    );
                }
                "drag" => screen.drag(&m, a["x"].as_f64().unwrap_or(0.0)),
                "release" => screen.release(),
                "key" => {
                    let mut name = a["key"].as_str().unwrap_or_default();
                    let (mut shift, mut ctrl) = (false, false);
                    loop {
                        if let Some(n) = name.strip_prefix("shift+") {
                            shift = true;
                            name = n;
                        } else if let Some(n) = name.strip_prefix("ctrl+") {
                            ctrl = true;
                            name = n;
                        } else {
                            break;
                        }
                    }
                    let key = match name {
                        "backspace" => K::Backspace,
                        "delete" => K::Delete,
                        "home" => K::Home,
                        "end" => K::End,
                        "right" => K::ArrowRight,
                        "left" => K::ArrowLeft,
                        "down" => K::ArrowDown,
                        "up" => K::ArrowUp,
                        "tab" => K::Tab,
                        "escape" => K::Escape,
                        _ => K::KeyA,
                    };
                    // InputQuirks.EDIT_SHORTCUT_KEY_MODIFIER: Cmd, not Ctrl, on macOS.
                    let ctrl = ctrl && !cfg!(target_os = "macos");
                    if key == K::KeyA {
                        if let Some(shortcut) = edit_shortcut(Some('a'), ctrl, shift, false) {
                            screen.shortcut(&m, &c, shortcut, &mut MemoryClipboard::default());
                        }
                        continue;
                    }
                    if screen.key(&m, &c, &history, key, shift, ctrl) != ChatAction::None {
                        closed = true;
                        break;
                    }
                }
                _ => {}
            }
        }
        if closed {
            writeln!(out, "{}", json!({"closed": true}))?;
            continue;
        }
        // Options.getBackgroundColor(Integer.MIN_VALUE).
        let background = if case["chatOnly"] == true {
            i32::MIN
        } else {
            let a = (case["opacity"].as_f64().unwrap_or(0.0) as f32 * 255.0).floor() as i32;
            a << 24
        };
        let mouse = (int(&case["mouse"][0]), int(&case["mouse"][1]));
        let draws = screen.draw(&m, mouse, case["blink"].as_u64().unwrap_or(0), background);
        let input = &screen.input;
        writeln!(
            out,
            "{}",
            json!({"sendMessages": abilities.send_messages, "sendCommands": abilities.send_commands,
                   "receivePlayerMessages": abilities.receive_player_messages,
                   "receiveSystemMessages": abilities.receive_system_messages,
                   "value": input.value, "cursor": input.cursor, "highlight": input.highlight, "display": input.display,
                   "draws": pack_screen_fixture::encode(&draws)})
        )?;
    }
    fs::write(output, out)?;
    Ok(())
}
