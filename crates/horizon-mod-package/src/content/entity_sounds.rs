//! Declarative sound selection; omission remains distinct from explicit silence.
use serde::{Deserialize, Deserializer, Serialize, de};
use std::fmt;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EntitySounds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambient: Option<SoundOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hurt: Option<SoundOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub death: Option<SoundOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<StepOverride>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_volume"
    )]
    pub volume: Option<f32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_voice_pitch"
    )]
    pub voice_pitch: Option<f32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_ambient_interval"
    )]
    pub ambient_interval: Option<i32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum SoundOverride {
    Mute(Mute),
    Id(String),
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(untagged)]
pub enum StepOverride {
    Mute(Mute),
    Id(String),
    Sound(StepSound),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StepSound {
    pub sound: String,
    #[serde(deserialize_with = "deserialize_step_volume")]
    pub volume: f32,
    #[serde(deserialize_with = "deserialize_step_pitch")]
    pub pitch: f32,
}

impl<'de> Deserialize<'de> for StepOverride {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = StepOverride;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("sounds.step: a sound id, \"none\", or { sound, volume, pitch }")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                if value == "none" {
                    Ok(StepOverride::Mute(Mute::None))
                } else {
                    Ok(StepOverride::Id(value.to_owned()))
                }
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                if value == "none" {
                    Ok(StepOverride::Mute(Mute::None))
                } else {
                    Ok(StepOverride::Id(value))
                }
            }

            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let step = StepSound::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map_err(|error| {
                        let msg = error.to_string();
                        if msg.starts_with("sounds.step.") {
                            de::Error::custom(msg)
                        } else {
                            de::Error::custom(format!("sounds.step: {msg}"))
                        }
                    })?;
                Ok(StepOverride::Sound(step))
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub enum Mute {
    #[serde(rename = "none")]
    None,
}

fn deserialize_finite_f32<'de, D: Deserializer<'de>>(d: D, key: &str) -> Result<f32, D::Error> {
    let raw = f64::deserialize(d)
        .map_err(|error| de::Error::custom(format!("{key}: invalid number ({error})")))?;
    let value = raw as f32;
    if !value.is_finite() {
        return Err(de::Error::custom(format!("{key}: must be a finite number")));
    }
    Ok(value)
}

fn deserialize_opt_finite_f32<'de, D: Deserializer<'de>>(
    d: D,
    key: &str,
) -> Result<Option<f32>, D::Error> {
    deserialize_finite_f32(d, key).map(Some)
}

fn deserialize_volume<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    deserialize_opt_finite_f32(d, "sounds.volume")
}

fn deserialize_voice_pitch<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    deserialize_opt_finite_f32(d, "sounds.voice_pitch")
}

fn deserialize_step_volume<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    deserialize_finite_f32(d, "sounds.step.volume")
}

fn deserialize_step_pitch<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    deserialize_finite_f32(d, "sounds.step.pitch")
}

fn deserialize_ambient_interval<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i32>, D::Error> {
    i32::deserialize(d)
        .map(Some)
        .map_err(|error| de::Error::custom(format!("sounds.ambient_interval: {error}")))
}

fn is_valid_sound_id(id: &str) -> bool {
    id.split_once(':').is_some_and(|(n, p)| {
        !n.is_empty()
            && !p.is_empty()
            && n.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-/".contains(&b))
    })
}

impl EntitySounds {
    pub fn validate(&self, entity: &str) -> Result<(), String> {
        for (slot, value) in [
            ("ambient", &self.ambient),
            ("hurt", &self.hurt),
            ("death", &self.death),
        ] {
            if let Some(SoundOverride::Id(id)) = value
                && !is_valid_sound_id(id)
            {
                return Err(format!(
                    "{entity}: sounds.{slot}: invalid full sound id {id:?}"
                ));
            }
        }
        match &self.step {
            Some(StepOverride::Id(id)) if !is_valid_sound_id(id) => {
                return Err(format!(
                    "{entity}: sounds.step: invalid full sound id {id:?}"
                ));
            }
            Some(StepOverride::Sound(step)) => {
                if !is_valid_sound_id(&step.sound) {
                    return Err(format!(
                        "{entity}: sounds.step: invalid full sound id {:?}",
                        step.sound
                    ));
                }
                if !step.volume.is_finite() {
                    return Err(format!(
                        "{entity}: sounds.step.volume: must be a finite number"
                    ));
                }
                if !step.pitch.is_finite() {
                    return Err(format!(
                        "{entity}: sounds.step.pitch: must be a finite number"
                    ));
                }
            }
            _ => {}
        }
        if self.volume.is_some_and(|v| !v.is_finite()) {
            return Err(format!("{entity}: sounds.volume: must be a finite number"));
        }
        if self.voice_pitch.is_some_and(|v| !v.is_finite()) {
            return Err(format!(
                "{entity}: sounds.voice_pitch: must be a finite number"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "entity_sounds_tests.rs"]
mod tests;
