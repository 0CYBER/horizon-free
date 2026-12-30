use super::EntityType;
use std::collections::BTreeMap;

/// Preserve template number text while adding content attributes, box and sound selections.
pub(super) fn mod_entity_row(
    row: &serde_json::value::RawValue,
    t: &EntityType,
) -> std::result::Result<Vec<u8>, String> {
    use serde_json::value::{RawValue, to_raw_value};
    type Raw = BTreeMap<String, Box<RawValue>>;
    let fail = |e: serde_json::Error| format!("{}: {e}", t.template);
    let mut fields: Raw = serde_json::from_str(row.get()).map_err(fail)?;
    if !t.attributes.is_empty() {
        let mut attributes: Raw = fields.get("attributes").map_or(Ok(Raw::new()), |a| {
            serde_json::from_str(a.get()).map_err(fail)
        })?;
        for (id, value) in &t.attributes {
            // Refused rather than added: the mob reads the template's class attributes.
            let Some(base) = attributes.get_mut(id) else {
                return Err(format!(
                    "{}: attribute {id} is not one of {}'s",
                    t.id, t.template
                ));
            };
            *base = to_raw_value(value).map_err(fail)?;
        }
        fields.insert(
            "attributes".into(),
            to_raw_value(&attributes).map_err(fail)?,
        );
    }
    if !t.passenger_attachments.is_empty() {
        let raw = to_raw_value(&t.passenger_attachments).map_err(fail)?;
        fields.insert("passenger_attachments".into(), raw);
    } else if let Some(height) = t.width.and(t.height) {
        // `EntityAttachments.createDefault(width, height)`, which `scalable` gives a declared
        // box: the passenger seat at the top of the box, not the template's.
        let seat = to_raw_value(&[[0.0, height, 0.0]]).map_err(fail)?;
        fields.insert("passenger_attachments".into(), seat);
    }
    for (key, value) in [
        ("shadow_radius", t.shadow_radius),
        ("shadow_strength", t.shadow_strength),
    ] {
        if let Some(value) = value {
            fields.insert(key.into(), to_raw_value(&value).map_err(fail)?);
        }
    }
    // `EntityType.Builder.sized(width, height)`: the box, with vanilla's default eyes for it.
    if let (Some(width), Some(height), Some(eyes)) = (t.width, t.height, t.eye_height()) {
        for (key, value) in [("width", width), ("height", height), ("eye_height", eyes)] {
            fields.insert(key.into(), to_raw_value(&value).map_err(fail)?);
        }
    }
    fields.insert("template".into(), to_raw_value(&t.template).map_err(fail)?);
    for (key, value) in [
        ("allowed_in_peaceful", t.allowed_in_peaceful),
        ("is_pushable", t.is_pushable),
        ("do_push", t.do_push),
    ] {
        if let Some(value) = value {
            fields.insert(key.into(), to_raw_value(&value).map_err(fail)?);
        }
    }
    if t.baby == Some(true) {
        fields.insert("baby".into(), to_raw_value(&true).map_err(fail)?);
    }
    if let Some(multiplier) = t.experience_multiplier {
        fields.insert(
            "experience_multiplier".into(),
            to_raw_value(&multiplier).map_err(fail)?,
        );
    }
    if let Some(waves) = t.raid_waves {
        fields.insert("raid_waves".into(), to_raw_value(&waves).map_err(fail)?);
    }
    if t.sounds != Default::default() {
        fields.insert("sounds".into(), to_raw_value(&t.sounds).map_err(fail)?);
    }
    serde_json::to_vec(&fields).map_err(fail)
}

#[cfg(test)]
#[path = "entity_sounds_tests.rs"]
mod tests;
