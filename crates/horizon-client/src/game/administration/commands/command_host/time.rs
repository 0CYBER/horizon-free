use crate::game::Game;
use crate::game::global_tick::Change;
use horizon_gameplay::commands::time::TimeHost;

impl TimeHost for Game<'_> {
    fn game_time(&self) -> i64 {
        self.world.game_time
    }
    fn default_clock(&self) -> Option<String> {
        self.dimension_type().default_clock.clone()
    }
    fn dimension_id(&self) -> &'static str {
        self.dim.id()
    }
    fn clock_time(&self, clock: &str) -> i64 {
        self.command_clock_time(clock)
    }
    // A command run in a region changes the region's copy and tells the global tick, which owns the clock
    // (game/runtime/global_tick.rs); `global_change` does nothing on the server's own game.
    fn set_clock_time(&mut self, clock: &str, total: i64) {
        self.set_command_clock_time(clock, total);
        self.global_change(Change::ClockTime {
            clock: clock.to_owned(),
            total,
        });
        // `modifyClock` tells the guests the instance as it now stands.
        self.note_clock_mutation();
    }
    fn clock_paused(&mut self, clock: &str) -> bool {
        self.command_clock_state(clock).paused
    }
    fn set_clock_paused(&mut self, clock: &str, paused: bool) {
        self.command_clock_state(clock).paused = paused;
        self.global_change(Change::ClockPaused {
            clock: clock.to_owned(),
            paused,
        });
        self.note_clock_mutation();
    }
    fn clock_rate(&mut self, clock: &str) -> f32 {
        self.command_clock_state(clock).rate
    }
    fn set_clock_rate(&mut self, clock: &str, rate: f32) {
        self.command_clock_state(clock).rate = rate;
        self.global_change(Change::ClockRate {
            clock: clock.to_owned(),
            rate,
        });
        self.note_clock_mutation();
    }
    fn reset_clock_partial(&mut self, clock: &str) {
        self.command_clock_state(clock).partial = 0.0;
        self.global_change(Change::ClockPartial {
            clock: clock.to_owned(),
        });
        self.note_clock_mutation();
    }
    fn time_skip_canceled(&mut self, from: i64, to: i64) -> bool {
        let mut cancel = false;
        self.native_time_skip(self.dim.id(), from, to, "command", &mut cancel);
        cancel
    }
    fn time_marker(&self, clock: &str, marker: &str, total: i64) -> Option<(i64, bool)> {
        let m = self.world_marker(clock, marker)?;
        Some((m.resolve(total)?, m.occurs_at(total)))
    }
    fn timeline_period(&self, clock: &str, timeline: &str) -> Option<Option<i64>> {
        if let Some(tables) = &self.world_tables {
            let t = tables.bound.files.timelines.get(timeline)?;
            return (t.clock == clock).then(|| t.period.map(i64::from));
        }
        (clock == "minecraft:overworld")
            .then(|| self.ui.timelines.get(timeline).copied())
            .flatten()
    }
}
