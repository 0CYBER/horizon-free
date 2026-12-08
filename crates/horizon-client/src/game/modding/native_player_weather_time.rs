//! `Player#setPlayerWeather` and `Player#setPlayerTime` for native server mods: the weather and
//! the time of day one player's client shows, in place of the level's. The hub keeps them on the
//! guest (`Guest::weather_override`, `time_override`) and leaves the player out of the level's
//! weather and clock updates while they are set.
use super::Game;
use mod_api::PlayerRef;

impl Game<'_> {
    /// The hub's index of an online, non-fake player placed in the level in place: the players
    /// whose weather and time the game sends from here.
    fn weather_time_guest(&self, player: PlayerRef) -> Option<usize> {
        if self.remote.is_some() || self.native_lifecycle.epoch() != Some(player.entity().epoch()) {
            return None;
        }
        let host = self.lan.as_ref()?;
        let index = host
            .hub
            .guests
            .identity_index(player.uuid(), player.entity().id())?;
        let guest = &host.hub.guests[index];
        (guest.placed && guest.participates_online() && !guest.is_fake() && host.hub.here(guest))
            .then_some(index)
    }

    /// The level's weather as `set_guest_weather` takes it: raining, rain level, thunder level.
    fn level_weather_levels(&self) -> (bool, f32, f32) {
        let w = &self.world.weather;
        (w.raining, w.rain_level.1, w.thunder_level.1)
    }

    /// `Player#setPlayerWeather`: the player's client shows `rain` and `thunder` (each 0 to 1, rain
    /// above 0 is raining) whatever the level's weather does, until `player_reset_weather`, a change
    /// of level or the player leaving. False for a level value that is not finite, a stale, offline
    /// or fake player, a player in another level than the one in place, and a client.
    pub(super) fn player_set_weather(
        &mut self,
        player: PlayerRef,
        rain: f32,
        thunder: f32,
    ) -> bool {
        if !rain.is_finite() || !thunder.is_finite() {
            return false;
        }
        let Some(index) = self.weather_time_guest(player) else {
            return false;
        };
        let level = self.level_weather_levels();
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        host.hub.set_guest_weather(
            index,
            Some((rain.clamp(0.0, 1.0), thunder.clamp(0.0, 1.0))),
            level,
        );
        true
    }

    /// `Player#resetPlayerWeather`: the player is sent the level's weather again and follows it.
    /// False as `player_set_weather`'s false.
    pub(super) fn player_reset_weather(&mut self, player: PlayerRef) -> bool {
        let Some(index) = self.weather_time_guest(player) else {
            return false;
        };
        let level = self.level_weather_levels();
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        host.hub.set_guest_weather(index, None, level);
        true
    }

    /// `Player#setPlayerTime`: the player's day clock reads `ticks` more than the level's
    /// (`relative`) or stands at `ticks` (not relative, the clock stopped), whatever the level's
    /// clock does, until `player_reset_time`, a change of level or the player leaving. False for
    /// the same players as `player_set_weather`.
    pub(super) fn player_set_time(
        &mut self,
        player: PlayerRef,
        ticks: i64,
        relative: bool,
    ) -> bool {
        let Some(index) = self.weather_time_guest(player) else {
            return false;
        };
        let rate = self.network_clock_rate();
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        host.hub
            .set_guest_time(index, Some((ticks, relative)), &self.world, rate);
        true
    }

    /// `Player#resetPlayerTime`: the player is sent the level's clock again and follows it.
    pub(super) fn player_reset_time(&mut self, player: PlayerRef) -> bool {
        let Some(index) = self.weather_time_guest(player) else {
            return false;
        };
        let rate = self.network_clock_rate();
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        host.hub.set_guest_time(index, None, &self.world, rate);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;

    /// A player's own weather is sent at once, as stop-or-start rain and the two levels, a reset
    /// sends the level's again, and a stale handle or a non-finite level changes nothing.
    #[test]
    #[ignore = "daily"]
    fn a_players_weather_is_sent_to_that_player_and_reset_to_the_levels() {
        with_guests(|game| {
            let a = game.player(12).unwrap();
            game.as_guest(12, |game| {
                assert!(!game.player_set_weather(a, f32::NAN, 0.0));
                assert!(game.player_set_weather(a, 2.0, 0.5));
            })
            .unwrap();
            let host = game.lan.as_ref().unwrap();
            assert_eq!(host.hub.guests[0].weather_override, Some((1.0, 0.5)));
            assert!(game.player_reset_weather(a));
            let host = game.lan.as_ref().unwrap();
            assert_eq!(host.hub.guests[0].weather_override, None);
        });
    }

    /// A player's own time is kept on the guest until reset.
    #[test]
    #[ignore = "daily"]
    fn a_players_time_is_kept_until_reset() {
        with_guests(|game| {
            let a = game.player(12).unwrap();
            assert!(game.player_set_time(a, 6000, false));
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guests[0].time_override,
                Some((6000, false))
            );
            assert!(game.player_set_time(a, -500, true));
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guests[0].time_override,
                Some((-500, true))
            );
            assert!(game.player_reset_time(a));
            assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].time_override, None);
        });
    }
}
