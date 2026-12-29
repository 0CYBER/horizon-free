//! The native mod: the launcher compiles this crate against the pinned game and calls `hooks()`.
//! Each method of `Hooks` is one moment in the game; implement the ones the mod needs
//! (docs/modding/src/start/writing-hooks.md). Need a moment no hook covers? See
//! docs/modding/src/concepts/native-route.md.
use mod_api::{self, Hooks, PlayerLoggedInEvent, ServerHost, Text};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    /// A player joined the server (NeoForge's `PlayerLoggedInEvent`): greet them.
    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        if let Some(player) = host.player(event.player) {
            let key = "message.{id}.greeting";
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
