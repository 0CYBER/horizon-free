use crate::game::native_entity_refs::tests::with_game;
use mod_api::{ConsoleCommandEvent, Flow, Hooks, ModEntry, ServerHost};
use std::sync::{Arc, Mutex};

/// Hears every console line and cancels the ones that start with `secret`.
struct Probe(Arc<Mutex<Vec<(String, String)>>>);
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn console_command(&self, _: &mut dyn ServerHost, event: &mut ConsoleCommandEvent<'_>) -> Flow {
        self.0
            .lock()
            .unwrap()
            .push((event.line.to_string(), event.source.to_string()));
        if event.line.starts_with("secret") {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

/// The console line without its slash is heard with its source, and a cancel stops it.
#[test]
#[ignore = "daily"]
fn a_mod_hears_and_cancels_a_console_line() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "console-probe",
        Box::new(Probe(Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            assert!(game.console_line_allowed("list"));
            game.rcon_source = true;
            assert!(!game.console_line_allowed("secret setkey 1"));
            game.rcon_source = false;
            assert_eq!(
                *heard.lock().unwrap(),
                [
                    ("list".to_owned(), "console".to_owned()),
                    ("secret setkey 1".to_owned(), "rcon".to_owned()),
                ]
            );
        });
    });
}
