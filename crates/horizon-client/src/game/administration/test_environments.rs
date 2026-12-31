//! `TestEnvironmentDefinition`: what a game test batch changes in the world
//! while it runs (game rules, weather, the day time, difficulty, functions,
//! all of them), set up when the batch starts and torn down after it. The
//! definitions are the data pack's `test_environment` entries, or inline.
use super::{Dim, Game};
use horizon_client::gamerules::{GameRules, Value};
use horizon_client_core::identifier::parse_identifier;
use serde_json::Value as Json;
use std::{borrow::Cow, collections::HashMap, sync::Arc};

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
    AllOf(Vec<Arc<Environment>>),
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
    Timelines(Vec<String>),
    Weather(WeatherType),
}

/// The `SavedDataType` of an activated definition.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Saved {
    AllOf(Vec<Saved>),
    Clock(i64),
    Timelines(Option<Vec<String>>),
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

/// One holder per registry key. A pending entry is a back edge, not another
/// request to decode the same subtree. Inline definitions have no key.
pub(super) struct Resolver<'a> {
    load: &'a dyn Fn(&str) -> Option<Cow<'a, Json>>,
    rules: &'a GameRules,
    files: Option<&'a horizon_client::lan::data::world::Definitions>,
    holders: HashMap<String, Option<Arc<Environment>>>,
}

impl<'a> Resolver<'a> {
    pub(super) fn new(
        load: &'a dyn Fn(&str) -> Option<Cow<'a, Json>>,
        rules: &'a GameRules,
        files: Option<&'a horizon_client::lan::data::world::Definitions>,
    ) -> Self {
        Self {
            load,
            rules,
            files,
            holders: HashMap::new(),
        }
    }

    pub(super) fn holder(&mut self, id: &str, depth: u32) -> Option<Arc<Environment>> {
        if let Some(known) = self.holders.get(id) {
            return known.clone();
        }
        self.holders.insert(id.to_owned(), None);
        let json = (self.load)(id)?;
        let holder = parse(&json, self, depth)?;
        *self.holders.get_mut(id)? = Some(holder.clone());
        Some(holder)
    }
}

/// `TestEnvironmentDefinition.DIRECT_CODEC` and its registry references.
pub(super) fn parse(
    json: &Json,
    resolver: &mut Resolver<'_>,
    depth: u32,
) -> Option<Arc<Environment>> {
    if depth > 16 {
        return None;
    }
    if let Some(id) = json.as_str() {
        return resolver.holder(&parse_identifier(id)?, depth + 1);
    }
    let kind = json.get("type")?.as_str()?;
    let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
    let env = match kind {
        "all_of" => Environment::AllOf(
            json.get("definitions")?
                .as_array()?
                .iter()
                .map(|d| parse(d, resolver, depth + 1))
                .collect::<Option<_>>()?,
        ),
        "clock_time" => Environment::ClockTime {
            clock: parse_identifier(json.get("clock")?.as_str()?)?,
            time: json
                .get("time")?
                .as_i64()
                .filter(|t| (0..=i64::from(i32::MAX)).contains(t))?,
        },
        "difficulty" => Environment::Difficulty(
            ["peaceful", "easy", "normal", "hard"]
                .iter()
                .position(|d| Some(*d) == json.get("difficulty").and_then(Json::as_str))?
                as u8,
        ),
        "function" => {
            let optional = |key| match json.get(key) {
                Some(v) => Some(Some(parse_identifier(v.as_str()?)?)),
                None => Some(None),
            };
            Environment::Functions {
                setup: optional("setup")?,
                teardown: optional("teardown")?,
            }
        }
        "game_rules" => Environment::GameRules(
            json.get("rules")?
                .as_object()?
                .iter()
                .map(|(name, v)| {
                    let rule = resolver.rules.rule(name)?;
                    let value = match rule.default {
                        Value::Bool(_) => Value::Bool(v.as_bool()?),
                        Value::Int(_) => Value::Int(
                            i32::try_from(v.as_i64()?)
                                .ok()
                                .filter(|n| (rule.min..=rule.max).contains(n))?,
                        ),
                    };
                    Some((rule.name.to_owned(), value))
                })
                .collect::<Option<_>>()?,
        ),
        "timeline_attributes" => Environment::Timelines(
            json["timelines"]
                .as_array()?
                .iter()
                .map(|id| parse_identifier(id.as_str()?))
                .collect::<Option<_>>()?,
        ),
        "weather" => Environment::Weather(WeatherType::from_name(json.get("weather")?.as_str()?)?),
        _ => return None,
    };
    resolver
        .files
        .is_none_or(|files| env.bound(files))
        .then(|| Arc::new(env))
}

impl Environment {
    pub(super) fn bound(&self, files: &horizon_client::lan::data::world::Definitions) -> bool {
        match self {
            // Each child is checked before publishing its holder. Walking
            // children again here would expand the graph for every parent.
            Self::ClockTime { clock, .. } => files.contains("world_clock", clock),
            Self::Timelines(names) => names.iter().all(|name| files.timelines.contains_key(name)),
            _ => true,
        }
    }
}

impl Game<'_> {
    /// Standalone test queries before the first world has opened.
    fn read_test_environment_json(&self, id: &str) -> Option<Json> {
        self.prepared_test_json("test_environment", id)
    }

    pub(super) fn test_environment(&self, id: &str) -> Option<Environment> {
        if let Some(tests) = self.active_tests() {
            return tests.environments.get(id).map(|env| env.as_ref().clone());
        }
        let load = |name: &str| self.read_test_environment_json(name).map(Cow::Owned);
        Resolver::new(&load, &self.ui.rules, None)
            .holder(id, 0)
            .map(|env| env.as_ref().clone())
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
                    .map(|e| self.set_up_environment(e, dim))
                    .collect(),
            ),
            Environment::ClockTime { clock, time } => {
                let previous = self.command_clock_time(clock);
                self.set_command_clock_time(clock, *time);
                self.command_clock_state(clock).partial = 0.0;
                self.note_clock_mutation();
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
            Environment::Timelines(ids) => {
                Saved::Timelines(self.set_test_timelines(dim, Some(ids.clone())))
            }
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
            (Environment::AllOf(children), Saved::AllOf(all)) => {
                for (e, s) in children.iter().zip(all).rev() {
                    self.tear_down_environment(e, s, dim);
                }
            }
            (Environment::ClockTime { clock, .. }, Saved::Clock(previous)) => {
                self.set_command_clock_time(clock, previous);
                self.command_clock_state(clock).partial = 0.0;
                self.note_clock_mutation();
            }
            (_, Saved::Timelines(previous)) => {
                self.set_test_timelines(dim, previous);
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

    fn read(json: &Json) -> Option<Arc<Environment>> {
        let load = |id: &str| {
            (id == "minecraft:night").then(|| Cow::Owned(
            json!({"type": "minecraft:clock_time", "clock": "minecraft:overworld", "time": 18000})
        ))
        };
        parse(
            json,
            &mut Resolver::new(&load, &GameRules::default(), None),
            0,
        )
    }

    #[test]
    fn repeated_holders_share_their_definition_and_cycles_are_refused() {
        let mut files = HashMap::from([(
            "example:e0".to_owned(),
            json!({"type":"difficulty","difficulty":"easy"}),
        )]);
        for n in 1..=4 {
            files.insert(
                format!("example:e{n}"),
                json!({"type":"all_of","definitions":vec![format!("example:e{}", n - 1); 100]}),
            );
        }
        files.insert(
            "example:a".into(),
            json!({"type":"all_of","definitions":["example:b"]}),
        );
        files.insert(
            "example:b".into(),
            json!({"type":"all_of","definitions":["example:a"]}),
        );
        let load = |id: &str| files.get(id).map(Cow::Borrowed);
        let rules = GameRules::default();
        let mut resolver = Resolver::new(&load, &rules, None);
        let env = resolver.holder("example:e4", 0).unwrap();
        let Environment::AllOf(children) = env.as_ref() else {
            panic!("expected a batch")
        };
        assert_eq!(children.len(), 100);
        assert!(children.iter().all(|e| Arc::ptr_eq(e, &children[0])));
        assert!(resolver.holder("example:a", 0).is_none());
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
        let env = read(&json).unwrap();
        let Environment::AllOf(all) = env.as_ref() else {
            panic!("not all_of");
        };
        assert_eq!(
            *all[0],
            Environment::ClockTime {
                clock: "minecraft:overworld".into(),
                time: 18000
            }
        );
        assert_eq!(*all[1], Environment::Weather(WeatherType::Thunder));
        assert!(matches!(all[2].as_ref(), Environment::GameRules(r) if r.len() == 1));
        assert_eq!(*all[3], Environment::Difficulty(3));
        assert_eq!(
            *all[4],
            Environment::Functions {
                setup: Some("test:on".into()),
                teardown: None
            }
        );
    }

    #[test]
    fn unknown_or_invalid_definitions_do_not_parse() {
        assert_eq!(read(&json!("minecraft:missing")), None);
        assert_eq!(read(&json!({"type": "minecraft:nothing"})), None);
        assert_eq!(
            read(&json!({"type": "minecraft:clock_time", "clock": "c", "time": -1})),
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
                Arc::new(Function {
                    id: id.into(),
                    lines: vec![FunctionLine::Command(format!(
                        "execute if dimension minecraft:the_nether run \
                         scoreboard players set {holder} envdim 1"
                    ))],
                    parameters: Vec::new(),
                }),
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
        let child = Arc::new(Environment::ClockTime {
            clock: "minecraft:overworld".into(),
            time: 12,
        });
        game.set_command_clock_time("minecraft:overworld", 42);
        let repeated = game.activate_test_environment(
            Environment::AllOf(vec![child.clone(), child]),
            Dim::Overworld,
        );
        let Saved::AllOf(saved) = &repeated.saved else {
            panic!("expected a batch")
        };
        assert_eq!(saved, &[Saved::Clock(42), Saved::Clock(12)]);
        game.tear_down_test_environment(repeated);
        assert_eq!(game.command_clock_time("minecraft:overworld"), 42);
        assert_eq!(
            game.score.board.score("teardown", "envdim").unwrap().value,
            1,
            "teardown ran in the batch dimension"
        );
        assert_eq!(game.dim, Dim::Overworld);
    }
}
