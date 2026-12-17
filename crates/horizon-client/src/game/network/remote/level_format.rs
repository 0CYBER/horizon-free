//! A level's shape, chunk format and facts, from the dimension type its server synced: what the
//! player's level takes on entering it (`enter_remote_dimension`), and a viewed level's world on
//! its `open` (`viewed_worlds`).
use super::Remote;
use crate::game::{Dim, remote_chunks::ChunkFormat};
use horizon_client::{chunk::LevelShape, environment::Environment};
use horizon_protocol::{packets::play, registry::DimensionType};
use horizon_world::dimension_type::DimensionFacts;
use std::sync::Arc;

/// What a level of the server is, from its synced dimension type.
pub(in crate::game) struct LevelFormat {
    pub(in crate::game) dimension: DimensionType,
    pub(in crate::game) shape: LevelShape,
    /// The format its chunk packets decode with.
    pub(in crate::game) chunk_format: Arc<ChunkFormat>,
    /// Its facts (what it does to fluids, mobs, beds and time); `None` when the server sent no
    /// type the game takes.
    pub(in crate::game) facts: Option<Arc<DimensionFacts>>,
    /// The joined level's sky, fog and cloud attributes (and bound timelines),
    /// before client resource packs. Terrain-only views and travel shape checks
    /// don't need an attribute stack.
    pub(in crate::game) environment: Option<Environment>,
    /// Keep the synced type for reapplying client packs without another registry decode.
    pub(super) type_data: Option<serde_json::Value>,
    /// Bound server timelines for reapplying client packs without dropping synced tracks.
    pub(super) timelines: Option<(
        Arc<horizon_client::lan::data::world::Definitions>,
        Vec<String>,
    )>,
}

pub(in crate::game) struct LevelEnvironment {
    pub(in crate::game) base: Environment,
    packed: Option<Environment>,
    type_data: serde_json::Value,
    timelines: Option<(
        Arc<horizon_client::lan::data::world::Definitions>,
        Vec<String>,
    )>,
}

impl LevelEnvironment {
    /// Apply client resource packs over the joined level's synced type for rendering only.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn new(
        base: Environment,
        type_data: serde_json::Value,
        level: &str,
        packed: Option<&Environment>,
    ) -> Self {
        Self::with_timelines(base, type_data, None, level, packed)
    }

    pub(super) fn with_timelines(
        base: Environment,
        type_data: serde_json::Value,
        timelines: Option<(
            Arc<horizon_client::lan::data::world::Definitions>,
            Vec<String>,
        )>,
        level: &str,
        packed: Option<&Environment>,
    ) -> Self {
        let mut env = Self {
            base,
            packed: None,
            type_data,
            timelines,
        };
        env.reload_packs(level, packed);
        env
    }

    pub(in crate::game) fn reload_packs(&mut self, level: &str, packed: Option<&Environment>) {
        self.packed = packed.and_then(|pack| match &self.timelines {
            Some((files, ids)) => {
                let layers: Vec<_> = ids.iter().map(|id| &files.timelines[id]).collect();
                self.base
                    .with_level_timelines(&self.type_data, Some(level), Some(pack), &layers, &[])
                    .map_err(|e| log::warn!("the server's dimension type: attributes refused: {e}"))
                    .ok()
            }
            None => {
                Environment::with_level_type(&self.base, &self.type_data, Some(level), Some(pack))
            }
        });
    }

    pub(in crate::game) fn view(&self) -> &Environment {
        self.packed.as_ref().unwrap_or(&self.base)
    }
}

impl crate::game::Game<'_> {
    /// The client's table of the server's levels on entering `entered`: a level past vanilla's
    /// three that the process does not know yet is added, so that [`Dim::from_id`] finds it, and
    /// the level left is dropped when the server opened it after Login (a runtime level), so that a
    /// long session through many of them keeps none. A viewed world of such a level needs no
    /// entry: it keeps its own name. Only a level this connection added leaves the table: in single
    /// player the integrated server shares the table, and a runtime level it opened is its own
    /// until it closes it (`runtime_levels.rs`).
    pub(in crate::game) fn track_remote_levels(&mut self, entered: &str) {
        if let Some(r) = self.remote.as_mut()
            && r.level != entered
            && !Dim::is_vanilla(&r.level)
            && !r.levels.contains(&r.level)
        {
            if r.added_levels.remove(&r.level) {
                Dim::remove_extra(&r.level);
            }
            r.facts_cache.remove(&r.level);
        }
        if !Dim::is_vanilla(entered)
            && !Dim::exists(entered)
            && let Some(r) = self.remote.as_mut()
        {
            Dim::add_extra(entered);
            r.added_levels.insert(entered.to_owned());
        }
    }
}

impl Remote {
    /// The format and facts of the level `spawn` names, from the server's dimension type.
    /// The facts are cached by level and named type.
    pub(in crate::game) fn level_format(
        &mut self,
        spawn: &play::SpawnInfo,
        base: &Environment,
    ) -> LevelFormat {
        level_format_from(
            &self.registries,
            self.definitions.as_ref(),
            &self.chunk_format,
            &mut self.facts_cache,
            spawn,
            Some(base),
        )
    }

    pub(in crate::game) fn terrain_format(&mut self, spawn: &play::SpawnInfo) -> LevelFormat {
        level_format_from(
            &self.registries,
            self.definitions.as_ref(),
            &self.chunk_format,
            &mut self.facts_cache,
            spawn,
            None,
        )
    }
}

type FactsCache =
    std::collections::HashMap<String, (String, serde_json::Value, Arc<DimensionFacts>)>;

fn level_format_from(
    registries: &horizon_protocol::registry::Dynamic,
    definitions: Option<&Arc<horizon_client::lan::data::world::Definitions>>,
    base_chunk_format: &ChunkFormat,
    facts_cache: &mut FactsCache,
    spawn: &play::SpawnInfo,
    base: Option<&Environment>,
) -> LevelFormat {
    let dimension = registries.dimension(spawn.dimension_type);
    // The server's dimension type gives the level's shape, and its
    // chunks the shape's column.
    let shape = LevelShape::new(
        dimension.min_y,
        dimension.height,
        dimension.logical_height,
        dimension.has_skylight,
        dimension.has_ceiling,
    )
    .unwrap_or_else(|_| Dim::from_id(&dimension.name).shape());
    let chunk_format = Arc::new(
        base_chunk_format
            .with_dimension(&dimension)
            .in_column(shape.column()),
    );
    // The server's dimension type gives the level's facts (what it does to fluids, mobs,
    // beds and time), not only its shape: a level of a mod the server runs is no
    // longer taken for the Overworld.
    let mut facts = None;
    let mut environment = None;
    let mut timelines = None;
    let mut type_data = None;
    if let Some((name, json)) = registries.dimension_json(spawn.dimension_type) {
        let mut timeline_ids = None;
        if let Some(files) = definitions
            && registries.registries.contains_key("minecraft:timeline")
        {
            let bind = || -> horizon_client::Result<_> {
                let ids = files.bind_dimension(&json)?;
                let env = base
                    .map(|base| {
                        let layers: Vec<_> = ids.iter().map(|id| &files.timelines[id]).collect();
                        base.with_level_timelines(
                            &json,
                            Some(&spawn.dimension),
                            None,
                            &layers,
                            &[],
                        )
                    })
                    .transpose()?;
                Ok((env, ids))
            };
            match bind() {
                Ok((env, ids)) => {
                    environment = env;
                    timelines = Some((files.clone(), ids.clone()));
                    timeline_ids = Some(ids);
                }
                Err(why) => log::warn!("dimension_type {name}: {why}"),
            }
        } else if let Some(base) = base {
            environment = Environment::with_level_type(base, &json, Some(&spawn.dimension), None);
        }
        let cached = facts_cache
            .get(&spawn.dimension)
            .filter(|(old_name, old, facts)| {
                *old_name == name
                    && *old == json
                    && timeline_ids
                        .as_ref()
                        .is_none_or(|ids| &facts.timelines == ids)
            })
            .map(|(_, _, facts)| facts.clone());
        facts = cached.or_else(|| {
            let base = DimensionFacts::base_for_type(&name);
            let facts = (|| {
                for field in ["coordinate_scale", "ambient_light"] {
                    if json.get(field).is_some()
                        && !json[field].as_f64().is_some_and(f64::is_finite)
                    {
                        return Err(format!("invalid {field}"));
                    }
                }
                if json.get("monster_spawn_block_light_limit").is_some()
                    && json["monster_spawn_block_light_limit"].as_i64().is_none()
                {
                    return Err("invalid monster_spawn_block_light_limit".into());
                }
                let mut facts = DimensionFacts::patched(base, &name, &json)?;
                if let Some(ids) = timeline_ids {
                    facts.timelines = ids;
                    facts.default_clock = json["default_clock"]
                        .as_str()
                        .and_then(horizon_client_core::identifier::parse_identifier);
                }
                Ok(facts)
            })()
            .map_err(|why| log::warn!("the server's dimension type {name} is refused ({why})"))
            .unwrap_or_else(|_| base.clone());
            if !sane_facts(&facts) {
                log::warn!("the server's dimension type {name} is refused (a value out of range)");
                return Some(Arc::new(base.clone()));
            }
            let facts = Arc::new(facts);
            facts_cache.insert(
                spawn.dimension.clone(),
                (name.clone(), json.clone(), facts.clone()),
            );
            Some(facts)
        });
        type_data = Some(json);
    }
    LevelFormat {
        dimension,
        shape,
        chunk_format,
        facts,
        environment,
        type_data,
        timelines,
    }
}

/// Whether a synchronized dimension type's values are inside the codec's ranges
/// (`DimensionType.java`: a coordinate scale of `1.0E-5F` to `3.0E7`, a monster spawn block light
/// limit of 0 to 15; the ambient light has no range), so a portal's ratio of two scales is finite.
fn sane_facts(facts: &DimensionFacts) -> bool {
    (f64::from(1.0e-5_f32)..=3.0e7).contains(&facts.coordinate_scale)
        && (0..=15).contains(&facts.monster_spawn_block_light_limit)
        && facts.ambient_light.is_finite()
}

#[cfg(test)]
mod tests {
    use super::sane_facts;
    use horizon_world::dimension_type::DimensionFacts;

    /// A type outside the codec's ranges is not taken; the vanilla ones are.
    #[test]
    fn a_type_outside_the_codecs_ranges_is_refused() {
        let mut facts = DimensionFacts::overworld().clone();
        assert!(sane_facts(&facts));
        assert!(sane_facts(DimensionFacts::of_builtin_level(
            horizon_core::LevelKey::NETHER
        )));
        for scale in [0.0, f64::from_bits(1), -1.0, 3.1e7, f64::NAN] {
            facts.coordinate_scale = scale;
            assert!(!sane_facts(&facts), "{scale}");
        }
        facts.coordinate_scale = 1.0;
        // the codec sets no range on the ambient light
        facts.ambient_light = 1.5;
        assert!(sane_facts(&facts));
        facts.monster_spawn_block_light_limit = 16;
        assert!(!sane_facts(&facts));
    }

    #[test]
    fn builtin_dimension_seeds_environment_from_server_dimension_type() {
        use super::{FactsCache, LevelEnvironment, level_format_from};
        use crate::game::remote_chunks::ChunkFormat;
        use horizon_assets::resource_source::{Resource, ResourceSource};
        use horizon_client::environment::{Environment, PackModifiers, Sample};
        use horizon_protocol::{
            packets::play::SpawnInfo,
            registry::{DimensionType, Dynamic},
        };
        use std::collections::BTreeMap;

        let source = ResourceSource::indexed(BTreeMap::from([
            (
                "assets/minecraft/polytone/dimension_modifiers/overworld.json".into(),
                Resource::bytes(
                    br#"{"attributes_modifiers":{"post_process":{
                        "visual/cloud_height":"v * 0.5 + c.y"
                    }}}"#
                        .to_vec(),
                ),
            ),
            (
                "data/minecraft/dimension_type/overworld.json".into(),
                Resource::bytes(
                    br##"{"has_skylight":true,"has_ceiling":false,"attributes":{"minecraft:visual/cloud_color":"#ccffffff","minecraft:visual/cloud_height":192.33}}"##
                        .to_vec(),
                ),
            ),
            (
                "data/minecraft/dimension_type/the_nether.json".into(),
                Resource::bytes(
                    br#"{"has_skylight":false,"has_ceiling":true,"attributes":{}}"#.to_vec(),
                ),
            ),
        ]));
        let overworld_base = Environment::load_dimension(&source, "overworld").unwrap();
        let nether_base = Environment::load_dimension(&source, "the_nether").unwrap();

        let overworld_json = serde_json::json!({
            "min_y": -64,
            "height": 384,
            "logical_height": 384,
            "has_skylight": true,
            "has_ceiling": false,
            "attributes": {
                "minecraft:visual/cloud_height": 120.5
            }
        });
        let nether_json = serde_json::json!({
            "min_y": 0,
            "height": 256,
            "logical_height": 128,
            "has_skylight": false,
            "has_ceiling": true,
            "attributes": {}
        });
        let mut registries = Dynamic::default();
        registries.registries.insert(
            "minecraft:dimension_type".into(),
            vec![
                (
                    "minecraft:overworld".into(),
                    Some(horizon_client::scoreboard::json_to_tag(&overworld_json)),
                ),
                (
                    "minecraft:the_nether".into(),
                    Some(horizon_client::scoreboard::json_to_tag(&nether_json)),
                ),
            ],
        );

        let chunk_format =
            ChunkFormat::new(&DimensionType::vanilla("minecraft:overworld"), vec![], 0);
        let mut facts_cache = FactsCache::new();
        let spawn = SpawnInfo {
            dimension_type: 0,
            dimension: "minecraft:overworld".into(),
            seed: 0,
            game_type: 1,
            previous_game_type: None,
            debug: false,
            flat: false,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        };
        let format = level_format_from(
            &registries,
            None,
            &chunk_format,
            &mut facts_cache,
            &spawn,
            Some(&overworld_base),
        );
        let packed =
            Environment::load_dimension_with(&source, "overworld", &PackModifiers::read(&source))
                .unwrap();
        let base = format.environment.unwrap();
        let sky = base.sample(&Sample::default());
        let mut env = LevelEnvironment::new(
            base,
            format.type_data.unwrap(),
            &spawn.dimension,
            Some(&packed),
        );
        assert_eq!(sky.cloud_height, 120.5);
        assert!(sky.cloud_color[3] > 0.0);
        // A post-process sees the synced base, not the local default, and uses the
        // camera's position rather than the player's.
        assert_eq!(env.view().sample(&Sample::default()).cloud_height, 60.25);
        env.view().set_frame(horizon_client::environment::Frame {
            camera: [0.0, 64.0, 0.0],
            ..Default::default()
        });
        assert_eq!(env.view().sample(&Sample::default()).cloud_height, 124.25);
        env.reload_packs(&spawn.dimension, None);
        assert_eq!(env.view().sample(&Sample::default()).cloud_height, 120.5);

        let nether_spawn = SpawnInfo {
            dimension_type: 1,
            dimension: "minecraft:the_nether".into(),
            ..spawn
        };
        let format = level_format_from(
            &registries,
            None,
            &chunk_format,
            &mut facts_cache,
            &nether_spawn,
            Some(&nether_base),
        );
        let env = LevelEnvironment::new(
            format.environment.unwrap(),
            format.type_data.unwrap(),
            &nether_spawn.dimension,
            None,
        );
        assert_eq!(env.view().sample(&Sample::default()).cloud_color[3], 0.0);

        // A Nether type on an Overworld level can opt in to weather. Use the level's
        // post-process on entry and reload without inheriting the Overworld's clouds.
        let data = serde_json::json!({
            "has_skylight": true, "has_ceiling": false,
            "attributes": {"minecraft:visual/cloud_height": 112.0,
                           "minecraft:visual/fog_color": "#ffffff"}
        });
        let level = "minecraft:overworld";
        let base = Environment::with_level_type(&nether_base, &data, Some(level), None).unwrap();
        let mut env = LevelEnvironment::new(base, data, level, Some(&packed));
        let wet = Sample {
            rain: 1.0,
            ..Default::default()
        };
        assert_ne!(env.base.sample(&wet).fog_color, [1.0; 3]);
        let check = |env: &LevelEnvironment| {
            let sky = env.view().sample(&wet);
            assert_eq!(sky.cloud_height, 56.0);
            assert_eq!(sky.cloud_color[3], 0.0);
            assert_eq!(sky.fog_color, env.base.sample(&wet).fog_color);
        };
        check(&env);
        env.reload_packs(level, Some(&packed));
        check(&env);
    }

    #[test]
    #[ignore = "daily"]
    fn same_level_respawn_changes_sky_without_advancing_the_clock() {
        use crate::game::viewed_worlds::tests::{client, spawn};
        use horizon_protocol::{packets::play, registry::Dynamic};
        use std::sync::Arc;

        let mut resources = None;
        let mut game = client(&mut resources);
        let mut registries = Dynamic::default();
        let types = [("test:day", 15), ("test:night", 0)].map(|(name, light)| {
            let data = serde_json::json!({
                "attributes": {"minecraft:gameplay/sky_light_level": light},
                "timelines": []
            });
            (
                name.into(),
                Some(horizon_client::scoreboard::json_to_tag(&data)),
            )
        });
        registries
            .registries
            .insert("minecraft:dimension_type".into(), types.into());
        game.remote.as_mut().unwrap().registries = Arc::new(registries);
        for (dimension_type, darken) in [(0, 0), (1, 15), (0, 0)] {
            game.handle_packet(play::Clientbound::Respawn(play::Respawn {
                spawn: play::SpawnInfo {
                    dimension_type,
                    ..spawn("minecraft:overworld")
                },
                keep: 3,
            }))
            .unwrap();
            assert_eq!(game.sky_darken(), darken);
        }
    }
}
