//! The server level's environment as read by loot number providers.
use super::LootPlace;
use crate::{
    environment_attributes::{Attribute, AttributeMap, Value},
    environment_system::{Conditions, System},
};
use std::{fmt, sync::Arc};

/// Share the immutable layers and the noise biome already read at ORIGIN.
/// The roll does no attribute lookup until a provider actually asks for one.
#[derive(Clone)]
pub struct LootEnvironment {
    pub system: Arc<System>,
    pub biome: Option<AttributeMap>,
    pub weather: (f32, f32),
    pub held_time: Option<i64>,
}

impl fmt::Debug for LootEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LootEnvironment")
            .field("biome", &self.biome)
            .field("weather", &self.weather)
            .field("held_time", &self.held_time)
            .finish_non_exhaustive()
    }
}

impl PartialEq for LootEnvironment {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.system, &other.system)
            && self.weather == other.weather
            && self.held_time == other.held_time
            && match (&self.biome, &other.biome) {
                (Some(a), Some(b)) => a.same_entries(b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl LootPlace {
    /// `EnvironmentAttributeReader.getValue(LootContext, EnvironmentAttribute)`:
    /// without ORIGIN a positional attribute returns its registered default.
    /// The dimension value always skips positional layers.
    pub fn environment_value(&self, attribute: &Attribute) -> Option<Value> {
        if attribute.positional() && self.origin.is_none() {
            return attribute.default_value();
        }
        let level = self.level.as_ref()?;
        let environment = level.environment.as_ref()?;
        let clock = |name: &str| {
            environment
                .held_time
                .or_else(|| crate::dimension_type::DimensionFacts::fixed_time_of_clock(name))
                .or_else(|| {
                    level
                        .clocks
                        .iter()
                        .find(|(id, _)| id == name)
                        .map(|(_, t)| *t)
                })
                .unwrap_or(0)
        };
        let conditions = Conditions {
            rain: environment.weather.0,
            thunder: environment.weather.1,
            blend: None,
            biome: &|_| environment.biome.as_ref(),
            clock: &clock,
            post_blend: None,
            post_biome: None,
        };
        if attribute.positional() {
            environment.system.value(attribute, &conditions)
        } else {
            environment.system.dimension_value(attribute, &conditions)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        environment_system::Builder,
        loot::{LootLevel, number_math::environment_float},
    };
    use serde_json::json;

    #[test]
    fn missing_origin_defaults_only_positional_attributes() {
        let mut builder = Builder::default();
        builder
            .constant_layer(
                &AttributeMap::parse(&json!({
                    "visual/water_fog_end_distance": 12.0,
                    "gameplay/sky_light_level": 8.0,
                }))
                .unwrap(),
            )
            .weather_layers();
        let mut place = LootPlace {
            level: Some(LootLevel {
                environment: Some(LootEnvironment {
                    system: Arc::new(builder.build()),
                    biome: None,
                    weather: (0.5, 0.0),
                    held_time: None,
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let fog =
            json!({"type":"environment_attribute", "attribute":"visual/water_fog_end_distance"});
        let sky = json!({"type":"environment_attribute", "attribute":"gameplay/sky_light_level"});
        assert_eq!(environment_float(&fog, Some(&place)), Some(96.0));
        // Rain at half strength blends 8 halfway toward 6.75.
        assert_eq!(environment_float(&sky, Some(&place)), Some(7.375));
        place.origin = Some([0.0, 0.0, 0.0]);
        assert_eq!(environment_float(&fog, Some(&place)), Some(12.0));
    }
}
