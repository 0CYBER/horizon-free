//! The `minecraft:jukebox_song` registry in a server's configuration.
use horizon_client::items::Song;
use horizon_client_core::{identifier::parse_identifier, nbt_value::float};
use horizon_core::nbt::Tag;
use horizon_items::properties::component_float;
use horizon_protocol::registry::Dynamic;
use serde_json::Value;
use std::collections::HashMap;

/// `RegistryDataLoader`: an omitted definition refers to a known pack. An
/// invalid definition is not an invitation to play a different local song.
pub(super) fn resolve(
    registries: &Dynamic,
    local: &HashMap<String, Song>,
    id: i32,
) -> Option<Song> {
    let Some(tag) = registries.data("minecraft:jukebox_song", id) else {
        let name = super::jukebox_song_name(Some(registries), id)?;
        return local.get(&name).cloned();
    };
    match decode(tag) {
        Ok(song) => Some(song),
        Err(field) => {
            let name = super::jukebox_song_name(Some(registries), id)?;
            log::warn!("Ignoring synced jukebox song {name} ({id}): invalid {field}");
            None
        }
    }
}

/// `JukeboxSong.DIRECT_CODEC` and `lengthInTicks`. Read numbers before
/// converting the description to JSON so the tick rounding uses Java floats.
fn decode(tag: &Tag) -> Result<Song, &'static str> {
    // SoundEvent.CODEC: a registry reference or an inline sound. The optional
    // range is lenient and does not participate in forJukeboxSong playback.
    let event = tag.get("sound_event").ok_or("sound_event")?;
    let Tag::String(sound) = event.get("sound_id").unwrap_or(event) else {
        return Err("sound_event");
    };
    let sound = sound
        .to_string()
        .ok()
        .and_then(|id| parse_identifier(&id))
        .filter(|id| !id.ends_with(':'))
        .ok_or("sound_event")?;
    let seconds = tag
        .get("length_in_seconds")
        .and_then(component_float)
        .filter(|&n| n > 0.0 && n * 20.0 < i32::MAX as f32)
        .ok_or("length_in_seconds")?;
    let comparator = float(tag.get("comparator_output"))
        .filter(|n| (0.0..=15.0).contains(n) && n.fract() == 0.0)
        .ok_or("comparator_output")?;
    let description =
        horizon_core::json_nbt::tag_to_json(tag.get("description").ok_or("description")?)
            .map_err(|_| "description")?;
    if !component(&description) {
        return Err("description");
    }
    Ok(Song {
        sound,
        length_ticks: (seconds * 20.0).ceil() as i64,
        comparator: comparator as i32,
        description,
    })
}

/// Check the description shape accepted by `ComponentSerialization.CODEC`:
/// literal, nonempty list or contents with optional siblings. The shared
/// component renderer handles styling and translation at playback.
fn component(value: &Value) -> bool {
    match value {
        Value::String(_) => true,
        Value::Array(list) => !list.is_empty() && list.iter().all(component),
        Value::Object(map) => {
            let string = |key: &str| map.get(key).is_some_and(Value::is_string);
            let content = |kind: &str| match kind {
                "text" | "selector" | "keybind" => string(kind),
                "translatable" => {
                    string("translate")
                        && map.get("fallback").is_none_or(Value::is_string)
                        && map.get("with").is_none_or(|args| {
                            args.as_array().is_some_and(|args| {
                                args.iter().all(|arg| arg.is_number() || component(arg))
                            })
                        })
                }
                "score" => map.get("score").is_some_and(|score| {
                    score["name"].is_string() && score["objective"].is_string()
                }),
                "nbt" => string("nbt") && ["block", "entity", "storage"].into_iter().any(string),
                "object" => horizon_client::component::inline_object_fields(map).is_some(),
                _ => false,
            };
            let valid = match map.get("type") {
                Some(kind) => kind.as_str().is_some_and(content),
                None => [
                    "text",
                    "translatable",
                    "keybind",
                    "score",
                    "selector",
                    "nbt",
                    "object",
                ]
                .into_iter()
                .any(content),
            };
            valid
                && map
                    .get("extra")
                    .is_none_or(|v| v.is_array() && component(v))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synced_song_numbers_preserve_float_rounding_and_reject_invalid_values() {
        let mut tag = Tag::compound([
            ("sound_event", Tag::String("pack:track".into())),
            ("description", Tag::String("Track".into())),
            ("length_in_seconds", Tag::Float(0.1_f32.to_bits())),
            ("comparator_output", Tag::Double(15.0_f64.to_bits())),
        ]);
        let song = decode(&tag).unwrap();
        assert_eq!(song.length_ticks, 2);
        assert_eq!(song.comparator, 15);
        for (field, invalid) in [
            ("length_in_seconds", Tag::Float(f32::NAN.to_bits())),
            ("length_in_seconds", Tag::Float(f32::INFINITY.to_bits())),
            ("length_in_seconds", Tag::Int(-1)),
            ("length_in_seconds", Tag::String("90".into())),
            ("comparator_output", Tag::Long(1 << 32)),
            ("comparator_output", Tag::Double(3.5_f64.to_bits())),
            ("comparator_output", Tag::Byte(-1)),
            ("description", Tag::List(Vec::new())),
        ] {
            let old = std::mem::replace(tag.get_mut(field).unwrap(), invalid);
            assert_eq!(decode(&tag).unwrap_err(), field);
            *tag.get_mut(field).unwrap() = old;
        }
    }
}
