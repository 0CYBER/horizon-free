//! A native fixture, linked as Horizon Inventory is. Only the server touches the
//! counter. Its command feedback crosses the play connection back to this screen.
#![forbid(unsafe_code)]

use mod_api::text::TextContent;
use mod_api::{
    ClientChatReceivedEvent, ClientHost, ClientTickPreEvent, Command, CommandSource, Flow, Hooks,
    KeyConflictContext, KeyRegistration, ModEntry, RegisterCommandsEvent, Registrar,
    RegistrationContext, RunModCommandEvent, ScreenMouseButtonPressedPostEvent,
    ScreenMouseButtonPressedPreEvent, ScreenRenderPostEvent, ServerHost, Side, Text,
};
use std::sync::Mutex;

const ID: &str = "agentprobe";
const REPLY: &str = "agentprobe count ";

#[derive(Default)]
struct Screen {
    button: [f32; 4],
    count: Option<i32>,
    canceled: bool,
    pending: usize,
}

impl Screen {
    fn hit(&self, [x, y]: [f32; 2]) -> bool {
        let [left, top, w, h] = self.button;
        self.count.is_some() && x >= left && x < left + w && y >= top && y < top + h
    }
}

#[derive(Default)]
struct Probe(Mutex<Screen>);

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn register(&self, reg: &mut dyn Registrar, _: &RegistrationContext) {
        reg.register_key_mapping(
            KeyRegistration::new("open", "key.keyboard.j").context(KeyConflictContext::InGame),
        );
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
        if host.playing() && host.consume_click(ID, "open") && host.mod_screen_open(ID) {
            *self.0.lock().unwrap() = Screen::default();
            host.send_chat("/agentprobe read").expect("joined world");
        }
        // Screen input hooks have read-only hosts. Send each accepted press
        // separately so an accidental duplicate will fail the score check.
        let pending = std::mem::take(&mut self.0.lock().unwrap().pending);
        for _ in 0..pending {
            host.send_chat("/agentprobe add").expect("joined world");
        }
    }

    fn register_commands(&self, _: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        event.commands.extend([
            Command::new("agentprobe read"),
            Command::new("agentprobe add"),
        ]);
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut RunModCommandEvent<'_>,
    ) -> Flow {
        if !event.command.literals.iter().any(|s| s == ID) {
            return Flow::Continue;
        }
        if host.scoreboard_score("Counter", ID).is_none() {
            let commands = host.commands();
            commands.run_command("scoreboard objectives add agentprobe dummy");
            assert!(commands.run_command("scoreboard players set Counter agentprobe 0"));
        }
        if event.command.literals.iter().any(|s| s == "add") {
            assert!(matches!(event.source, CommandSource::Player { .. }));
            assert!(
                host.commands()
                    .run_command("scoreboard players add Counter agentprobe 1")
            );
        }
        let count = host.scoreboard_score("Counter", ID).expect("server score");
        host.commands()
            .feedback(Text::literal(format!("{REPLY}{count}")))
            .expect("short response");
        Flow::Cancel
    }

    fn client_chat_received(
        &self,
        _: &mut dyn ClientHost,
        event: &mut ClientChatReceivedEvent<'_>,
    ) -> Flow {
        if event.system
            && let TextContent::Literal(line) = &event.message.content
            && let Some(value) = line.strip_prefix(REPLY)
            && let Ok(count) = value.parse()
        {
            self.0.lock().unwrap().count = Some(count);
        }
        Flow::Continue
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(ID) {
            return;
        }
        let [w, h] = event.draw.size();
        let [x, y] = [(w * 0.5).floor(), (h * 0.5).floor()];
        let mut screen = self.0.lock().unwrap();
        screen.button = [x - 90.0, y + 3.0, 180.0, 20.0];
        let count = screen.count.map_or_else(|| "...".into(), |n| n.to_string());
        let status = if screen.canceled && screen.count == Some(0) {
            "First press canceled"
        } else {
            "Server counter"
        };
        event
            .draw
            .fill([x - 100.0, y - 32.0, 200.0, 65.0], 0xff101820);
        event
            .draw
            .text(status, [x - 90.0, y - 20.0], 0xffe8f2ff, false);
        let color = if screen.count == Some(1) {
            0xff36ce85
        } else {
            0xffdfa33c
        };
        event.draw.fill([x + 80.0, y - 22.0, 10.0, 10.0], color);
        let label = format!("Agent probe  {count}  +1");
        event
            .draw
            .widget_button(
                screen.button,
                &Text::literal(label),
                screen.count.is_some(),
                screen.hit(event.screen.mouse),
            )
            .expect("short button label");
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() == Some(ID) && event.button == 0 {
            let mut screen = self.0.lock().unwrap();
            if screen.hit(event.screen.mouse) && !screen.canceled {
                screen.canceled = true;
                return Flow::Cancel;
            }
        }
        Flow::Continue
    }

    fn screen_mouse_button_pressed_post(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPostEvent<'_>,
    ) {
        if host.mod_screen() == Some(ID) && event.button == 0 {
            let mut screen = self.0.lock().unwrap();
            if screen.hit(event.screen.mouse) {
                screen.pending += 1;
            }
        }
    }
}

fn main() {
    horizon_game::run_main(|| {
        std::hint::black_box(&horizon_game::GAME_IDENTITY);
        horizon_game::register_builtin_mod(horizon_game::BuiltinMod {
            built: mod_api::__private::native::BuiltMod {
                id: ID,
                version: "1.0.0",
                side: Side::Both,
            },
            manifest_toml: include_str!("../horizon-mod.toml"),
            entry: || ModEntry::new(ID, Box::<Probe>::default()),
            legacy_preferences: |_, _, _| {},
        });
        horizon_game::main();
    });
}
