//! The native mod the "Your first native mod" page builds: `cargo horizon-mod new greeter --template native`.
// ANCHOR: mod
use mod_api::{self, Hooks, PlayerLoggedInEvent, ServerHost, Text};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    /// A player joined the server: greet them.
    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        if let Some(player) = host.player(event.player) {
            let key = "message.greeter.greeting";
            let args = vec![Text::literal(event.name)];
            // Clients without the mod can use the server's translation.
            let line = match host.translate(key) {
                Some(template) => Text::translate_with_fallback(key, template, args),
                None => Text::translate(key, args),
            };
            let _ = player.tell(host, line);
        }
    }
}
// ANCHOR_END: mod
