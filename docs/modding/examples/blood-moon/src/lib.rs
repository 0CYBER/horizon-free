//! Blood Moon: some nights the moon rises red. More monsters spawn, move faster,
//! hit harder and drop double experience, and nobody can sleep until dawn.
//!
//! One crate holds both sides. The server decides when the moon rises and keeps that on the
//! overworld, saved and synced; each client reads it and turns its own sky red.

use mod_api::client::fog::FogType;
use mod_api::{
    AttachmentCodec, AttachmentError, AttachmentType, AttributeModifier, AttributeOperation,
    CanPlayerSleepEvent, ClientHost, Command, Compound, ComputeCloudColorEvent,
    ComputeFogColorEvent, Config, ConfigFile, ConfigKind, ConfigLoadingEvent, ConfigReloadingEvent,
    FinalizeSpawnEvent, Flow, Holder, Hooks, Host, HostSide, Identifier, LevelTickPostEvent,
    LivingExperienceDropEvent, PotentialSpawnsEvent, RandomSource, RegisterCommandsEvent,
    RegisterConfigsEvent, RunModCommandEvent, ServerAboutToStartEvent, ServerHost, SpawnReason,
    Tag, Text,
};
use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};

const ID: &str = "blood_moon";
const OVERWORLD: &str = "minecraft:overworld";

// ANCHOR: state
/// A day's length in ticks, and the part of it that is night.
const DAY: i64 = 24_000;
const NIGHT: Range<i64> = 13_000..23_000;

/// What the mod remembers about the overworld's moon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Moon {
    /// A blood moon is up.
    risen: bool,
    /// The last night the server decided about, so each night is decided once.
    night: i64,
}

impl Moon {
    const NEW: Self = Self {
        risen: false,
        night: -1,
    };

    /// The night `time` falls in, counted from the world's first; `None` by day.
    fn night_at(time: i64) -> Option<i64> {
        NIGHT
            .contains(&time.rem_euclid(DAY))
            .then(|| time.div_euclid(DAY))
    }

    /// The moon at `time`: down by day, decided by `roll` when a new night starts.
    fn at(self, time: i64, roll: impl FnOnce() -> bool) -> Self {
        match Self::night_at(time) {
            None => Self {
                risen: false,
                ..self
            },
            Some(night) if night == self.night => self,
            Some(night) => Self {
                risen: roll(),
                night,
            },
        }
    }
}
// ANCHOR_END: state

// ANCHOR: attachment
/// The moon, on the overworld: saved with the world and synced to every player in it.
static MOON: AttachmentType<Moon> = AttachmentType {
    namespace: ID,
    name: "moon",
    default: || Moon::NEW,
    codec: Some(AttachmentCodec {
        encode: |moon| {
            Ok(Compound::from([
                ("risen".into(), Tag::Byte(moon.risen.into())),
                ("night".into(), Tag::Long(moon.night)),
            ]))
        },
        decode: |data| match (data.get(&"risen".into()), data.get(&"night".into())) {
            (Some(Tag::Byte(risen)), Some(Tag::Long(night))) => Ok(Moon {
                risen: *risen != 0,
                night: *night,
            }),
            _ => Err(AttachmentError::Decode),
        },
    }),
    copy_on_death: false,
    sync: true,
};
// ANCHOR_END: attachment

// ANCHOR: mod
pub struct BloodMoon {
    /// Server: one night in this many is a blood moon, from the config file. 0 is never.
    one_night_in: AtomicI32,
    /// Server: a blood moon is up. A copy of `MOON` for the hooks that can't read attachments.
    risen: AtomicBool,
    /// Server: what `/bloodmoon` asked for, until the overworld's next tick does it.
    asked: Mutex<Option<bool>>,
    /// Client: how red the sky is, 0 to 1, as the bits of an `f32`.
    redness: AtomicU32,
}

impl Default for BloodMoon {
    fn default() -> Self {
        Self {
            one_night_in: AtomicI32::new(DEFAULT_ONE_NIGHT_IN),
            risen: AtomicBool::new(false),
            asked: Mutex::new(None),
            redness: AtomicU32::new(0),
        }
    }
}
// ANCHOR_END: mod

// ANCHOR: config
const DEFAULT_ONE_NIGHT_IN: i32 = 8;
const DEFAULT_CONFIG: &str = "# One night in this many is a blood moon. 1 is every night, 0 is never.\n\
    one_night_in = 8\n";

/// The `one_night_in` of a config file's text; the default when it is missing or not a number.
fn one_night_in(text: &str) -> i32 {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == "one_night_in")
        .and_then(|(_, value)| value.split('#').next()?.trim().parse().ok())
        .filter(|nights| *nights >= 0)
        .unwrap_or(DEFAULT_ONE_NIGHT_IN)
}
// ANCHOR_END: config

impl BloodMoon {
    fn read_config(&self, config: &ConfigFile) {
        // Every mod hears every config.
        if config.mod_id == ID {
            self.one_night_in.store(one_night_in(&config.text), Relaxed);
        }
    }

    // ANCHOR: change
    /// Stores the overworld's moon and tells the players when it rises or sets.
    fn change(
        &self,
        host: &mut dyn ServerHost,
        from: Moon,
        to: Moon,
    ) -> Result<(), AttachmentError> {
        if from != to {
            MOON.set(host, Holder::Level, to)?;
        }
        self.risen.store(to.risen, Relaxed);
        let line = match (from.risen, to.risen) {
            (false, true) => "message.blood_moon.rises",
            (true, false) => "message.blood_moon.sets",
            _ => return Ok(()),
        };
        let line = text(host, line, "dark_red");
        let _ = host.messages().broadcast(line);
        Ok(())
    }
    // ANCHOR_END: change

    // ANCHOR: server_tick
    fn tick_server(
        &self,
        host: &mut dyn ServerHost,
        event: &LevelTickPostEvent,
    ) -> Result<(), AttachmentError> {
        let level = event.level;
        if level.dimension_id() != OVERWORLD {
            return Ok(());
        }
        let Some(time) = level.day_time(host) else {
            return Ok(());
        };
        let moon = MOON.get(host, Holder::Level)?;
        let mut next = moon.at(time, || {
            let nights = self.one_night_in.load(Relaxed);
            // `next_int_bound` refuses 0, which is never.
            level
                .with_random(host, |random| random.next_int_bound(nights) == Ok(0))
                .unwrap_or(false)
        });
        if let Some(risen) = self.asked.lock().unwrap().take() {
            next.risen = risen && Moon::night_at(time).is_some();
        }
        self.change(host, moon, next)
    }
    // ANCHOR_END: server_tick

    // ANCHOR: client_tick
    /// Moves the sky's redness a little towards what the server last synced.
    fn tick_client(&self, host: &mut dyn ClientHost) {
        let moon = MOON.get_existing(host, Holder::Level);
        let target = if matches!(moon, Ok(Some(Moon { risen: true, .. }))) {
            1.0
        } else {
            0.0
        };
        let redness = self.redness();
        let redness = redness + (target - redness).clamp(-0.01, 0.01);
        self.redness.store(redness.to_bits(), Relaxed);
    }

    fn redness(&self) -> f32 {
        f32::from_bits(self.redness.load(Relaxed))
    }
    // ANCHOR_END: client_tick
}

// ANCHOR: text
/// A line in `color`. Players without the mod get the server's English.
fn text(host: &dyn ServerHost, key: &str, color: &str) -> Text {
    let mut text = match host.translate(key) {
        Some(english) => Text::translate_with_fallback(key, english, vec![]),
        None => Text::translate(key, vec![]),
    };
    text.style.color = Some(color.into());
    text
}
// ANCHOR_END: text

/// `from` moved towards `to` by `amount`, 0 to 1.
fn mix<const N: usize>(from: [f32; N], to: [f32; N], amount: f32) -> [f32; N] {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * amount)
}

/// The tag of a mob that spawned under a blood moon.
const MOONLIT: &str = "blood_moon.moonlit";

#[mod_api::horizon_mod]
impl Hooks for BloodMoon {
    // ANCHOR: config_hooks
    fn register_configs(&self, _: HostSide<'_>, event: &mut RegisterConfigsEvent<'_>) {
        event
            .configs
            .push(Config::new(ID, ConfigKind::Server, DEFAULT_CONFIG));
    }

    fn config_loading(&self, _: HostSide<'_>, event: &mut ConfigLoadingEvent<'_>) {
        self.read_config(event.config);
    }

    fn config_reloading(&self, _: HostSide<'_>, event: &mut ConfigReloadingEvent<'_>) {
        self.read_config(event.config);
    }
    // ANCHOR_END: config_hooks

    // ANCHOR: new_world
    /// The mod outlives a world: forget the last one's moon and command.
    fn server_about_to_start(&self, _: &mut dyn ServerHost, _: &mut ServerAboutToStartEvent) {
        self.risen.store(false, Relaxed);
        *self.asked.lock().unwrap() = None;
    }
    // ANCHOR_END: new_world

    // ANCHOR: tick
    fn level_tick_post(&self, host: HostSide<'_>, event: &mut LevelTickPostEvent) {
        match host {
            HostSide::Server(host) => {
                // Refused only while the level's storage is busy: the next tick tries again.
                let _ = self.tick_server(host, event);
            }
            HostSide::Client(host) => self.tick_client(host),
        }
    }
    // ANCHOR_END: tick

    // ANCHOR: spawns
    /// More monsters: each group gets more tries to spawn. A mob's own group limit still holds.
    fn potential_spawns(&self, _: &dyn Host, event: &mut PotentialSpawnsEvent<'_>) -> Flow {
        if self.risen.load(Relaxed) && event.dimension == OVERWORLD && event.category == "monster" {
            for entry in event.entries.iter_mut() {
                entry.max += 2;
                entry.constant = false;
            }
        }
        Flow::Continue
    }

    /// Faster, stronger monsters, tagged so that their death can tell.
    fn finalize_spawn(&self, host: &dyn Host, event: &mut FinalizeSpawnEvent<'_>) -> Flow {
        if self.risen.load(Relaxed)
            && event.dimension == OVERWORLD
            && matches!(event.reason, SpawnReason::Natural)
            && host.entity_type_is_enemy(event.kind)
        {
            let id = Identifier::parse("blood_moon:moonlit").expect("a valid id");
            for (attribute, amount) in [("movement_speed", 0.2), ("attack_damage", 0.5)] {
                let attribute = Identifier::parse(attribute).expect("a valid id");
                let modifier = AttributeModifier::new(
                    id.clone(),
                    amount,
                    AttributeOperation::AddMultipliedBase,
                );
                // A mob without the attribute refuses it.
                let _ = event
                    .edits
                    .add_attribute_modifier(event.mob, &attribute, modifier);
            }
            let _ = event.edits.add_tag(event.mob, MOONLIT);
        }
        Flow::Continue
    }

    /// Double experience from a monster of the blood moon, even after dawn.
    fn living_experience_drop(
        &self,
        host: &mut dyn ServerHost,
        event: &mut LivingExperienceDropEvent<'_>,
    ) -> Flow {
        let tags = host.entity(event.entity).and_then(|mob| mob.tags(host));
        if tags.is_some_and(|tags| tags.iter().any(|tag| tag == MOONLIT)) {
            event.amount *= 2;
        }
        Flow::Continue
    }
    // ANCHOR_END: spawns

    // ANCHOR: sleep
    fn can_player_sleep(&self, host: &mut dyn ServerHost, event: &mut CanPlayerSleepEvent<'_>) {
        if event.problem.is_some() || !self.risen.load(Relaxed) {
            return;
        }
        let Some(player) = host.player(event.player) else {
            return;
        };
        if player
            .level(host)
            .is_some_and(|level| level.dimension_id() == OVERWORLD)
        {
            // Refuses without a message of the game's, so the mod shows its own.
            *event.problem = Some("other_problem".into());
            let line = text(host, "message.blood_moon.no_sleep", "red");
            let _ = player.action_bar(host, line);
        }
    }
    // ANCHOR_END: sleep

    // ANCHOR: command
    fn register_commands(&self, _: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        event.commands.push(Command::op("bloodmoon start", 2));
        event.commands.push(Command::op("bloodmoon stop", 2));
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut RunModCommandEvent<'_>,
    ) -> Flow {
        let words: Vec<&str> = event.command.literals.iter().map(String::as_str).collect();
        let start = match words[..] {
            ["bloodmoon", "start"] => true,
            ["bloodmoon", "stop"] => false,
            _ => return Flow::Continue,
        };
        // The player may be in another dimension: ask the overworld by name.
        let time = host.level(OVERWORLD).and_then(|level| level.day_time(host));
        // A start that still waits for the overworld's tick can be stopped too.
        let asked = *self.asked.lock().unwrap();
        let up = asked.unwrap_or(self.risen.load(Relaxed));
        let refusal = if start && time.and_then(Moon::night_at).is_none() {
            Some("commands.blood_moon.not_night")
        } else if !start && !up {
            Some("commands.blood_moon.not_risen")
        } else {
            None
        };
        match refusal {
            Some(key) => {
                let line = text(host, key, "red");
                let _ = host.commands().failure(line);
            }
            None => {
                *self.asked.lock().unwrap() = Some(start);
                let line = if start {
                    "commands.blood_moon.start"
                } else {
                    "commands.blood_moon.stop"
                };
                let line = text(host, line, "gray");
                let _ = host.commands().feedback(line);
            }
        }
        Flow::Cancel
    }
    // ANCHOR_END: command

    // ANCHOR: sky
    fn compute_fog_color(&self, _: &dyn ClientHost, event: &mut ComputeFogColorEvent<'_>) {
        if event.fog_type == FogType::Atmospheric {
            *event.rgb = mix(*event.rgb, [0.3, 0.02, 0.02], self.redness());
        }
    }

    fn compute_cloud_color(&self, _: &dyn ClientHost, event: &mut ComputeCloudColorEvent<'_>) {
        let alpha = event.color[3];
        *event.color = mix(*event.color, [0.45, 0.05, 0.05, alpha], self.redness());
    }
    // ANCHOR_END: sky
}

#[cfg(test)]
mod tests {
    use super::*;

    // ANCHOR: tests
    #[test]
    fn a_night_is_decided_once_and_the_moon_sets_at_dawn() {
        let red = Moon::NEW.at(13_000, || true);
        assert!(red.risen);
        assert_eq!(red.at(22_999, || panic!("decided twice")), red);

        let dawn = red.at(23_000, || panic!("decided by day"));
        assert!(!dawn.risen);
        // Back to the same night with `/time`: it was decided already.
        assert!(!dawn.at(14_000, || panic!("decided twice")).risen);
        assert!(dawn.at(DAY + 13_000, || true).risen);
    }

    #[test]
    fn the_moon_is_saved_and_loaded() {
        let codec = MOON.codec.as_ref().unwrap();
        let moon = Moon {
            risen: true,
            night: 41,
        };
        assert_eq!((codec.decode)(&(codec.encode)(&moon).unwrap()), Ok(moon));
    }

    #[test]
    fn a_config_that_makes_no_sense_keeps_the_default() {
        assert_eq!(one_night_in(DEFAULT_CONFIG), DEFAULT_ONE_NIGHT_IN);
        assert_eq!(one_night_in("one_night_in = 1"), 1);
        assert_eq!(one_night_in("one_night_in = 0 # never"), 0);
        assert_eq!(one_night_in("one_night_in = -3"), DEFAULT_ONE_NIGHT_IN);
        assert_eq!(one_night_in("one_night_in = often"), DEFAULT_ONE_NIGHT_IN);
        assert_eq!(one_night_in(""), DEFAULT_ONE_NIGHT_IN);
    }
    // ANCHOR_END: tests
}
