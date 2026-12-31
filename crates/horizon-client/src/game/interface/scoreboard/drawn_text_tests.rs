use super::Game;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_client::{held::Source, hud::HudBatch, options_file::V};
use horizon_core::nbt::Tag;
use horizon_protocol::{
    connection::Pipe,
    packets::play::{self, Clientbound as C},
};
use mod_api::{
    ClientHost, DrawnTextEvent, DrawnTextKind as Kind, Hooks, ModEntry, text::TextContent,
};
use std::sync::{Arc, Mutex};
use winit::keyboard::KeyCode;

type Heard = Arc<Mutex<Vec<(Kind, String)>>>;

struct Hide(Heard);

fn rename(text: &mut mod_api::Text) {
    if let TextContent::Literal(s) = &mut text.content {
        *s = s.replace("Zed", "A far longer stand-in");
    }
    text.children.iter_mut().for_each(rename);
}

fn plain(text: &mod_api::Text) -> String {
    let own = match &text.content {
        TextContent::Literal(s) => s.clone(),
        _ => String::new(),
    };
    own + &text.children.iter().map(plain).collect::<String>()
}

#[mod_api::__subscriptions]
impl Hooks for Hide {
    fn drawn_text(&self, _: &dyn ClientHost, event: &mut DrawnTextEvent<'_>) {
        self.0.lock().unwrap().push((event.kind, plain(event.text)));
        rename(event.text);
    }
}

fn draw(game: &mut Game<'_>) -> [HudBatch; 2] {
    let mut tab = HudBatch::scratch([1920, 1080]);
    game.gui_layer("minecraft:tab_list", &mut tab, |game, batch| {
        game.draw_tab_list(batch);
    })
    .unwrap();
    let mut sidebar = HudBatch::scratch([1920, 1080]);
    game.draw_scoreboard(&mut sidebar);
    [tab, sidebar]
}

fn bytes(batch: &HudBatch) -> &[u8] {
    bytemuck::cast_slice(&batch.vertices)
}

fn width(batch: &HudBatch) -> f32 {
    let x = batch.vertices.iter().map(|v| v.pos[0]);
    x.clone().fold(f32::MIN, f32::max) - x.fold(f32::MAX, f32::min)
}

#[test]
#[ignore = "daily"]
fn a_mod_replaces_tab_list_and_sidebar_text_only_as_drawn() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "DrawnText").unwrap();
        game.screen = crate::game::Screen::Playing;
        game.keys.press(KeyCode::Tab, Source::Keyboard);
        game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 1 | 8,
            entries: vec![play::PlayerInfo {
                uuid: 1,
                name: Some("Zed".into()),
                listed: Some(true),
                ..Default::default()
            }],
        }))
        .unwrap();
        game.handle_packet(C::SetObjective(play::SetObjective {
            name: "wins".into(),
            method: 0,
            display: Some((Tag::String("Zed's wins".into()), 0, None)),
        }))
        .unwrap();
        game.handle_packet(C::SetDisplayObjective(play::SetDisplayObjective {
            slot: 1,
            objective: "wins".into(),
        }))
        .unwrap();
        game.handle_packet(C::SetScore(play::SetScore {
            owner: "Zed".into(),
            objective: "wins".into(),
            score: 7,
            display: None,
            number_format: None,
        }))
        .unwrap();

        let stock = draw(game);
        let heard = Heard::default();
        let replaced = mod_platform::testing::with_mods(
            vec![ModEntry::new("hide", Box::new(Hide(Arc::clone(&heard))))].into(),
            || draw(game),
        );
        // What the client stores, and reads from, is still the server's.
        assert_eq!(game.sidebar_status()["title"], "Zed's wins");
        assert_eq!(game.sidebar_status()["scores"]["Zed"], 7);
        for (before, after) in stock.iter().zip(&replaced) {
            assert!(width(after) > width(before), "measured from the new text");
        }
        for (before, after) in stock.iter().zip(&draw(game)) {
            assert_eq!(bytes(before), bytes(after));
        }
        assert_eq!(
            *heard.lock().unwrap(),
            [
                (Kind::TabListName, "Zed".into()),
                (Kind::SidebarTitle, "Zed's wins".into()),
                (Kind::SidebarLine, "Zed".into()),
                (Kind::SidebarScore, "7".into()),
            ]
        );
    });
}

#[test]
#[ignore = "daily"]
fn removing_the_sidebar_or_leaving_the_server_releases_its_draws() {
    use horizon_client::scoreboard::{RenderType, SLOT_SIDEBAR, literal};

    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "Sidebar").unwrap();
        let batch = HudBatch::scratch([1920, 1080]);
        game.score.board.add_objective(
            "wins",
            "dummy",
            literal("Wins"),
            RenderType::Integer,
            false,
            None,
        );
        let show = |game: &mut Game<'_>| {
            game.score
                .board
                .set_display_objective(SLOT_SIDEBAR, Some("wins"));
            let draws = Arc::downgrade(&game.scoreboard_draws(&batch).unwrap());
            assert!(draws.upgrade().is_some());
            draws
        };
        let first = show(game);
        game.score.board.set_display_objective(SLOT_SIDEBAR, None);
        assert!(game.scoreboard_draws(&batch).is_none());
        assert!(first.upgrade().is_none());

        let second = show(game);
        game.leave_server(None).unwrap();
        assert!(second.upgrade().is_none());
    });
}

/// Answers a text that is only a legacy code, which draws as nothing.
struct Blank;

#[mod_api::__subscriptions]
impl Hooks for Blank {
    fn drawn_text(&self, _: &dyn ClientHost, event: &mut DrawnTextEvent<'_>) {
        *event.text = mod_api::Text::literal("\u{a7}c");
    }
}

fn draw_hud_text(game: &mut Game<'_>) -> [HudBatch; 3] {
    let mut batches = std::array::from_fn(|_| HudBatch::scratch([1920, 1080]));
    let [action_bar, title, bars] = &mut batches;
    game.draw_overlay_message(action_bar);
    game.draw_title(title);
    game.draw_boss_bars(bars);
    batches
}

#[test]
#[ignore = "daily"]
fn a_mod_replaces_the_action_bar_titles_and_boss_bar_names_only_as_drawn() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "DrawnText").unwrap();
        game.screen = crate::game::Screen::Playing;
        let text = |t: &str| Tag::String(t.into());
        // With the text background on, an emptied text must lose its backdrop too.
        game.settings
            .file
            .set("backgroundForChatOnly", V::Bool(false));
        let mut blanked = None;
        game.handle_packet(C::SetTitleText(play::Text { text: text("Zed") }))
            .unwrap();
        game.handle_packet(C::SetSubtitleText(play::Text {
            text: text("Zed below"),
        }))
        .unwrap();
        // Past the fade-in, so the title is opaque.
        game.titles.time = 50;
        game.handle_packet(C::BossEvent(play::BossEvent {
            id: 1,
            action: play::BossAction::Add {
                name: text("Zed's boss"),
                progress: 0.5,
                color: 5,
                overlay: 0,
                darken: false,
                music: false,
                fog: false,
            },
        }))
        .unwrap();

        // The action bar reaches the HUD as its own packet or as a system message.
        for packet in [
            C::SetActionBarText(play::Text {
                text: text("Zed bar"),
            }),
            C::SystemChat(play::SystemChat {
                content: text("Zed bar"),
                overlay: true,
            }),
        ] {
            game.titles.overlay = None;
            game.handle_packet(packet).unwrap();
            let stock = draw_hud_text(game);
            let heard = Heard::default();
            let replaced = mod_platform::testing::with_mods(
                vec![ModEntry::new("hide", Box::new(Hide(Arc::clone(&heard))))].into(),
                || draw_hud_text(game),
            );
            for (before, after) in stock.iter().zip(&replaced).take(2) {
                assert!(width(after) > width(before), "measured from the new text");
            }
            // A boss bar is wider than its name, so count the glyphs.
            assert!(replaced[2].vertices.len() > stock[2].vertices.len());
            assert_eq!(
                *heard.lock().unwrap(),
                [
                    (Kind::ActionBar, "Zed bar".into()),
                    (Kind::Title, "Zed".into()),
                    (Kind::Subtitle, "Zed below".into()),
                    (Kind::BossBarName, "Zed's boss".into()),
                ]
            );
            for (before, after) in stock.iter().zip(&draw_hud_text(game)) {
                assert_eq!(bytes(before), bytes(after));
            }
            let titles = &game.titles;
            assert_eq!(titles.overlay.as_ref().unwrap().plain(), "Zed bar");
            assert_eq!(titles.title.as_ref().unwrap().plain(), "Zed");
            assert_eq!(titles.subtitle.as_ref().unwrap().plain(), "Zed below");

            let blank = mod_platform::testing::with_mods(
                vec![ModEntry::new("blank", Box::new(Blank))].into(),
                || draw_hud_text(game),
            );
            assert!(
                blank[0].vertices.is_empty(),
                "an emptied action bar has no backdrop"
            );
            blanked = Some(blank);
        }

        // An emptied title and boss bar name draw as the server's empty ones do: the title
        // keeps its small backdrop and the bar stays.
        game.handle_packet(C::SetTitleText(play::Text { text: text("") }))
            .unwrap();
        game.titles.subtitle = None;
        game.titles.time = 50;
        game.handle_packet(C::BossEvent(play::BossEvent {
            id: 1,
            action: play::BossAction::UpdateName { name: text("") },
        }))
        .unwrap();
        let empty = draw_hud_text(game);
        let blanked = blanked.unwrap();
        for index in [1, 2] {
            assert!(!empty[index].vertices.is_empty());
            assert_eq!(bytes(&blanked[index]), bytes(&empty[index]));
        }
    });
}
