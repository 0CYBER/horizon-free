//! `TestEnvironmentDefinition`: what a game test batch changes in the world
//! while it runs (game rules, weather, the day time, difficulty, functions,
//! all of them), set up when the batch starts and torn down after it. The
//! definitions are the data pack's `test_environment` entries, or inline.
use super::{Dim, Game};
use horizon_client::gamerules::{GameRules, Value};
use serde_json::Value as Json;

/// `Weather.Type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WeatherType {
    Clear,
    Rain,
    Thunder,
}

impl WeatherType {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "clear" => Some(Self::Clear),
            "rain" => Some(Self::Rain),
            "thunder" => Some(Self::Thunder),
            _ => None,
        }
    }

    /// (clearTime, rainTime, raining, thundering).
    fn parameters(self) -> (i32, i32, bool, bool) {
        match self {
            Self::Clear => (100_000, 0, false, false),
            Self::Rain => (0, 100_000, true, false),
            Self::Thunder => (0, 100_000, true, true),
        }
    }
}

/// A `TestEnvironmentDefinition`.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Environment {
    AllOf(Vec<Environment>),
    ClockTime {
        clock: String,
        time: i64,
    },
    Difficulty(u8),
    Functions {
        setup: Option<String>,
        teardown: Option<String>,
    },
    GameRules(Vec<(String, Value)>),
    /// `timeline_attributes`: Horizon has no environment attribute system to
    /// layer timelines on, so it changes nothing.
    Timelines,
    Weather(WeatherType),
}

/// The `SavedDataType` of an activated definition.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Saved {
    AllOf(Vec<(Environment, Saved)>),
    Clock(i64),
    Difficulty(u8),
    Unit,
    GameRules(Vec<(String, Value)>),
    Weather(WeatherType),
}

/// `TestEnvironmentDefinition.Activation`: the definition, what it
/// replaced, and the batch's level its functions run in.
#[derive(Clone, Debug)]
pub(super) struct Activation {
    environment: Environment,
    saved: Saved,
    dim: Dim,
}

/// Reads a definition from its JSON (`DIRECT_CODEC`); a string is the id of
/// a registry entry, read by `load`.
pub(super) fn parse(
    json: &Json,
    load: &dyn Fn(&str) -> Option<Json>,
    depth: u32,
    rules: &GameRules,
) -> Option<Environment> {
    if depth > 16 {
        return None;
    }
    if let Some(id) = json.as_str() {
        return parse(&load(id)?, load, depth + 1, rules);
    }
    let kind = json.get("type")?.as_str()?;
    let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
    Some(match kind {
        "all_of" => Environment::AllOf(
            json.get("definitions")?
                .as_array()?
                .iter()
                .map(|d| parse(d, load, depth + 1, rules))
                .collect::<Option<_>>()?,
        ),
        "clock_time" => Environment::ClockTime {
            clock: json.get("clock")?.as_str()?.to_owned(),
            time: json.get("time")?.as_i64().filter(|t| *t >= 0)?,
        },
        "difficulty" => Environment::Difficulty(
            ["peaceful", "easy", "normal", "hard"]
                .iter()
                .position(|d| Some(*d) == json.get("difficulty").and_then(Json::as_str))?
                as u8,
        ),
        "function" => Environment::Functions {
            setup: json.get("setup").and_then(Json::as_str).map(str::to_owned),
            teardown: json
                .get("teardown")
                .and_then(Json::as_str)
                .map(str::to_owned),
        },
        "game_rules" => Environment::GameRules(
            json.get("rules")?
                .as_object()?
                .iter()
                .map(|(name, v)| {
                    let rule = rules.rule(name)?;
                    let value = match (v.as_bool(), v.as_i64()) {
                        (Some(b), _) => Value::Bool(b),
                        (_, Some(i)) => Value::Int(i32::try_from(i).ok()?),
                        _ => return None,
                    };
                    Some((rule.name.to_owned(), value))
                })
                .collect::<Option<_>>()?,
        ),
        "timeline_attributes" => Environment::Timelines,
        "weather" => Environment::Weather(WeatherType::from_name(json.get("weather")?.as_str()?)?),
        _ => return None,
    })
}

impl Game<'_> {
    /// The data pack entry `data/<ns>/test_environment/<path>.json`.
    fn read_test_environment_json(&self, id: &str) -> Option<Json> {
        let (ns, path) = id.split_once(':').unwrap_or(("minecraft", id));
        let file = self
            .options
            .resources
            .join("data")
            .join(ns)
            .join("test_environment")
            .join(format!("{path}.json"));
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    }

    /// The definition of a batch's environment (`batch()` of its tests).
    pub(super) fn test_environment(&self, id: &str) -> Option<Environment> {
        parse(
            &Json::String(id.to_owned()),
            &|i| self.read_test_environment_json(i),
            0,
            &self.ui.rules,
        )
    }

    /// `TestEnvironmentDefinition.activate(server, level)`: `level` is the
    /// batch's dimension, the one its functions run in.
    pub(super) fn activate_test_environment(
        &mut self,
        environment: Environment,
        dim: Dim,
    ) -> Activation {
        let saved = self.set_up_environment(&environment, dim);
        Activation {
            environment,
            saved,
            dim,
        }
    }

    /// `Activation.teardown`: the teardown functions run in the level the
    /// batch activated in.
    pub(super) fn tear_down_test_environment(&mut self, activation: Activation) {
        let dim = activation.dim;
        self.tear_down_environment(&activation.environment, activation.saved, dim);
    }

    fn set_up_environment(&mut self, environment: &Environment, dim: Dim) -> Saved {
        match environment {
            Environment::AllOf(all) => Saved::AllOf(
                all.iter()
                    .map(|e| (e.clone(), self.set_up_environment(e, dim)))
                    .collect(),
            ),
            Environment::ClockTime { clock, time } => {
                // Only the overworld clock runs in Horizon.
                let previous = self.world.day_time;
                if clock == "minecraft:overworld" {
                    self.world.day_time = *time;
                    self.ui.clock.partial = 0.0;
                }
                Saved::Clock(previous)
            }
            Environment::Difficulty(d) => {
                let previous = self.ui.difficulty;
                self.set_difficulty_forced(*d);
                Saved::Difficulty(previous)
            }
            Environment::Functions { setup, .. } => {
                if let Some(id) = setup {
                    self.run_environment_function(id, dim);
                }
                Saved::Unit
            }
            Environment::GameRules(rules) => {
                let original = rules
                    .iter()
                    .filter_map(|(name, _)| {
                        let rule = self.ui.rules.rule(name)?;
                        Some((
                            rule.name.to_owned(),
                            self.ui.rules.get(&rule.name).unwrap_or(rule.default),
                        ))
                    })
                    .collect();
                self.set_environment_rules(rules);
                Saved::GameRules(original)
            }
            Environment::Timelines => Saved::Unit,
            Environment::Weather(kind) => {
                let w = &self.world.weather;
                let previous = if w.thundering {
                    WeatherType::Thunder
                } else if w.raining {
                    WeatherType::Rain
                } else {
                    WeatherType::Clear
                };
                self.set_weather_type(*kind);
                Saved::Weather(previous)
            }
        }
    }

    fn tear_down_environment(&mut self, environment: &Environment, saved: Saved, dim: Dim) {
        match (environment, saved) {
            (Environment::AllOf(_), Saved::AllOf(all)) => {
                for (e, s) in all.into_iter().rev() {
                    self.tear_down_environment(&e, s, dim);
                }
            }
            (Environment::ClockTime { clock, .. }, Saved::Clock(previous)) => {
                if clock == "minecraft:overworld" {
                    self.world.day_time = previous;
                    self.ui.clock.partial = 0.0;
                }
            }
            (_, Saved::Difficulty(d)) => self.set_difficulty_forced(d),
            (
                Environment::Functions {
                    teardown: Some(id), ..
                },
                Saved::Unit,
            ) => self.run_environment_function(id, dim),
            (_, Saved::GameRules(original)) => self.set_environment_rules(&original),
            (_, Saved::Weather(previous)) => {
                // resetWeatherCycle, then the saved type.
                let w = &mut self.world.weather;
                w.rain_time = 0;
                w.raining = false;
                w.thunder_time = 0;
                w.thundering = false;
                self.set_weather_type(previous);
            }
            _ => {}
        }
    }

    /// `GameRules.setAll`.
    fn set_environment_rules(&mut self, rules: &[(String, Value)]) {
        for (name, value) in rules {
            if let Some(rule) = self.ui.rules.rule(name).cloned()
                && self.ui.rules.set(&rule.name, *value)
            {
                self.game_rule_changed(&rule.name, *value, None);
            }
        }
        self.sync_rules();
    }

    /// `Weather.Type.apply`: `MinecraftServer.setWeatherParameters`.
    fn set_weather_type(&mut self, kind: WeatherType) {
        let (clear, rain, raining, thundering) = kind.parameters();
        let w = &mut self.world.weather;
        w.clear_time = clear;
        w.rain_time = rain;
        w.thunder_time = rain;
        w.raining = raining;
        w.thundering = thundering;
    }

    /// `Functions.run`: `server.createCommandSourceStack()` with game
    /// master permission and suppressed output, `withLevel(level)` for the
    /// batch's dimension — which also scales the source position by the
    /// teleportation scale, as `execute in` does. A missing function is
    /// logged.
    fn run_environment_function(&mut self, id: &str, dim: Dim) {
        let id = if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        };
        let found = self
            .functions_named(&id)
            .ok()
            .and_then(|f| f.into_iter().next());
        match found {
            Some(function) => {
                let base = self.server_source();
                let scale = horizon_world::dimension_type::DimensionFacts::teleportation_scale(
                    self.dimension_type_of(Dim::Overworld),
                    self.dimension_type_of(dim),
                );
                let source = crate::game::commands::execute::Source {
                    silent: true,
                    pos: [base.pos[0] * scale, base.pos[1], base.pos[2] * scale],
                    dimension: dim,
                    level: Some(dim),
                    ..base
                };
                self.exec.commands = 0;
                let _ = self.run_function(&function, None, source);
            }
            None => log::error!("Test Batch failed for non-existent function {id}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn load(id: &str) -> Option<Json> {
        match id {
            "minecraft:night" => Some(
                json!({"type": "minecraft:clock_time", "clock": "minecraft:overworld", "time": 18000}),
            ),
            _ => None,
        }
    }

    #[test]
    fn definitions_parse_with_references_and_nesting() {
        let json = json!({
            "type": "minecraft:all_of",
            "definitions": [
                "minecraft:night",
                {"type": "minecraft:weather", "weather": "thunder"},
                {"type": "minecraft:game_rules", "rules": {"minecraft:advance_time": false}},
                {"type": "minecraft:difficulty", "difficulty": "hard"},
                {"type": "minecraft:function", "setup": "test:on"}
            ]
        });
        let Some(Environment::AllOf(all)) = parse(&json, &load, 0, &GameRules::default()) else {
            panic!("not all_of");
        };
        assert_eq!(
            all[0],
            Environment::ClockTime {
                clock: "minecraft:overworld".into(),
                time: 18000
            }
        );
        assert_eq!(all[1], Environment::Weather(WeatherType::Thunder));
        assert!(matches!(&all[2], Environment::GameRules(r) if r.len() == 1));
        assert_eq!(all[3], Environment::Difficulty(3));
        assert_eq!(
            all[4],
            Environment::Functions {
                setup: Some("test:on".into()),
                teardown: None
            }
        );
    }

    #[test]
    fn unknown_or_invalid_definitions_do_not_parse() {
        assert_eq!(
            parse(&json!("minecraft:missing"), &load, 0, &GameRules::default()),
            None
        );
        assert_eq!(
            parse(
                &json!({"type": "minecraft:nothing"}),
                &load,
                0,
                &GameRules::default()
            ),
            None
        );
        assert_eq!(
            parse(
                &json!({"type": "minecraft:clock_time", "clock": "c", "time": -1}),
                &load,
                0,
                &GameRules::default()
            ),
            None
        );
    }

    #[test]
    fn weather_types_set_vanillas_timers() {
        assert_eq!(WeatherType::Clear.parameters(), (100_000, 0, false, false));
        assert_eq!(WeatherType::Thunder.parameters(), (0, 100_000, true, true));
    }

    /// `Functions.run` builds its source `withLevel(level)` for the batch's
    /// dimension: activation from the Overworld with a Nether batch runs
    /// the setup (and, at teardown, the teardown) function in the Nether,
    /// and the level in place is restored afterwards.
    #[test]
    #[ignore = "daily"]
    fn environment_functions_run_in_the_batch_dimension() {
        use horizon_client::datapack::{Function, FunctionLine};
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("scoreboard objectives add envdim dummy"));
        let add = |game: &mut Game<'_>, id: &str, holder: &str| {
            game.fns.store.functions.insert(
                id.into(),
                Function {
                    id: id.into(),
                    lines: vec![FunctionLine::Command(format!(
                        "execute if dimension minecraft:the_nether run \
                         scoreboard players set {holder} envdim 1"
                    ))],
                    parameters: Vec::new(),
                },
            );
        };
        add(&mut game, "test:env_setup", "setup");
        add(&mut game, "test:env_teardown", "teardown");
        assert_eq!(game.dim, Dim::Overworld);
        let activation = game.activate_test_environment(
            Environment::Functions {
                setup: Some("test:env_setup".into()),
                teardown: Some("test:env_teardown".into()),
            },
            Dim::Nether,
        );
        assert_eq!(
            game.score.board.score("setup", "envdim").unwrap().value,
            1,
            "setup ran in the batch dimension"
        );
        assert_eq!(game.dim, Dim::Overworld, "the level in place is restored");
        game.tear_down_test_environment(activation);
        assert_eq!(
            game.score.board.score("teardown", "envdim").unwrap().value,
            1,
            "teardown ran in the batch dimension"
        );
        assert_eq!(game.dim, Dim::Overworld);
    }
}
