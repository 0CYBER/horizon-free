/// `Codec.INT` reads any JSON number through `Number.intValue`: a decimal such as
/// `97.1` counts as its whole part (97), as it does for the game.
fn codec_int(v: &serde_json::Value) -> Option<i64> {
    v.as_i64().or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite())
            .map(|f| f.trunc() as i64)
    })
}
fn format_of(v: &serde_json::Value) -> Option<(i64, i64)> {
    match v {
        serde_json::Value::Number(n) => Some((n.as_i64()?, 0)),
        serde_json::Value::Array(a) => Some((
            a.first()?.as_i64()?,
            a.get(1).and_then(|m| m.as_i64()).unwrap_or(0),
        )),
        _ => None,
    }
}
/// `PackFormat`: major and minor.
type Format = (i64, i64);
/// `PackFormat.lastPreMinorVersion`: the last major without minor versions,
/// for the resource pack format (64) or the data pack one (81).
fn last_pre_minor(current: Format) -> i64 {
    if current.0 == horizon_core::version::DATA_PACK_FORMAT.0 {
        81
    } else {
        64
    }
}
/// `PackFormat.fullCodec(default_minor)`: an int, or a list of 1 to 256
/// non-negative ints whose second is the minor. None: it does not parse.
fn format_codec(v: &serde_json::Value, default_minor: i64) -> Option<Format> {
    let non_negative =
        |v: &serde_json::Value| codec_int(v).filter(|n| *n >= 0 && *n <= i64::from(i32::MAX));
    match v {
        serde_json::Value::Array(a) if (1..=256).contains(&a.len()) => {
            let list: Option<Vec<i64>> = a.iter().map(non_negative).collect();
            let list = list?;
            Some((list[0], list.get(1).copied().unwrap_or(default_minor)))
        }
        serde_json::Value::Array(_) => None,
        v => Some((non_negative(v)?, default_minor)),
    }
}
/// `InclusiveRange.codec(Codec.INT)`: `[min, max]` or
/// `{min_inclusive, max_inclusive}`, min not above max.
fn int_range_codec(v: &serde_json::Value) -> Option<(i64, i64)> {
    let int = |v: &serde_json::Value| codec_int(v).filter(|n| i32::try_from(*n).is_ok());
    let (min, max) = match v {
        serde_json::Value::Array(a) if a.len() == 2 => (int(&a[0])?, int(&a[1])?),
        serde_json::Value::Object(o) => {
            (int(o.get("min_inclusive")?)?, int(o.get("max_inclusive")?)?)
        }
        _ => return None,
    };
    (min <= max).then_some((min, max))
}
/// An `optionalFieldOf`: absent is `Ok(None)`, one that does not parse an error.
fn optional<T>(
    v: &serde_json::Value,
    parse: impl Fn(&serde_json::Value) -> Option<T>,
) -> Result<Option<T>, ()> {
    if v.is_null() {
        Ok(None)
    } else {
        parse(v).map(Some).ok_or(())
    }
}
/// `PackFormat.IntermediaryFormat.validatePackFormatForRange`.
fn validate_pack_format_for_range(main_format: i64, min: i64, max: i64) -> Option<String> {
    if main_format < min || main_format > max {
        Some(format!(
            "Pack declared support for versions {min} to {max} but declared main format is {main_format}"
        ))
    } else if main_format < 15 {
        Some("Multi-version packs cannot support minimum version of less than 15, since this will leave versions in range unable to load pack.".into())
    } else {
        None
    }
}
/// `PackFormat` as `toString` prints it.
fn format_text(f: Format) -> String {
    if f.1 == i64::from(i32::MAX) {
        format!("{}.*", f.0)
    } else {
        format!("{}.{}", f.0, f.1)
    }
}
/// `PackFormat.IntermediaryFormat.validate` for a pack's `pack` section
/// (`hasPackFormatField`, no `requireOldField`): the supported range, or why
/// vanilla refuses the metadata (it then falls back to a pack of unknown
/// format).
pub fn validate_pack_range(
    pack: &serde_json::Value,
    last_pre_minor: i64,
) -> Result<(Format, Format), String> {
    const CONTEXT: &str = "Pack";
    const OLD: &str = "supported_formats";
    let bad = |field: &str| format!("{CONTEXT} field {field} does not parse");
    let min =
        optional(&pack["min_format"], |v| format_codec(v, 0)).map_err(|()| bad("min_format"))?;
    let max = optional(&pack["max_format"], |v| {
        format_codec(v, i64::from(i32::MAX))
    })
    .map_err(|()| bad("max_format"))?;
    let format = optional(&pack["pack_format"], |v| {
        codec_int(v).filter(|n| i32::try_from(*n).is_ok())
    })
    .map_err(|()| bad("pack_format"))?;
    let supported = optional(&pack[OLD], int_range_codec).map_err(|()| bad(OLD))?;
    if min.is_some() != max.is_some() {
        return Err(format!(
            "{CONTEXT} missing field, must declare both min_format and max_format"
        ));
    }
    if let (Some(min), Some(max)) = (min, max) {
        return validate_new_format(min, max, format, supported, last_pre_minor);
    }
    if let Some(supported) = supported {
        return validate_old_format(supported, format, last_pre_minor);
    }
    match format {
        Some(main) if main > last_pre_minor => Err(format!(
            "{CONTEXT} declares support for version newer than {last_pre_minor}, but is missing mandatory fields min_format and max_format"
        )),
        Some(main) => Ok(((main, 0), (main, 0))),
        None => Err(format!(
            "{CONTEXT} could not be parsed, missing format version information"
        )),
    }
}
/// `PackFormat.IntermediaryFormat.validateNewFormat`.
fn validate_new_format(
    min: Format,
    max: Format,
    format: Option<i64>,
    supported: Option<(i64, i64)>,
    last_pre_minor: i64,
) -> Result<(Format, Format), String> {
    const OLD: &str = "supported_formats";
    let (major_min, major_max) = (min.0, max.0);
    if min > max {
        return Err(format!(
            "Pack min_format ({}) is greater than max_format ({})",
            format_text(min),
            format_text(max)
        ));
    }
    if major_min > last_pre_minor {
        if supported.is_some() {
            return Err(format!(
                "Pack key {OLD} is deprecated starting from pack format {}. Remove {OLD} from your pack.mcmeta.",
                last_pre_minor + 1
            ));
        }
        if let Some(main) = format
            && let Some(error) = validate_pack_format_for_range(main, major_min, major_max)
        {
            return Err(error);
        }
    } else {
        let Some(old) = supported else {
            return Err(format!(
                "Pack declares support for format {major_min}, but game versions supporting formats 15 to {last_pre_minor} require a {OLD} field. Add \"{OLD}\": [{major_min}, {last_pre_minor}] or require a version greater or equal to {}.0.",
                last_pre_minor + 1
            ));
        };
        if old.0 != major_min {
            return Err(format!(
                "Pack version declaration mismatch between {OLD} (from {}) and min_format ({})",
                old.0,
                format_text(min)
            ));
        }
        if old.1 != major_max && old.1 != last_pre_minor {
            return Err(format!(
                "Pack version declaration mismatch between {OLD} (up to {}) and max_format ({})",
                old.1,
                format_text(max)
            ));
        }
        let Some(main) = format else {
            return Err(format!(
                "Pack declares support for formats up to {last_pre_minor}, but game versions supporting formats 15 to {last_pre_minor} require a pack_format field. Add \"pack_format\": {major_min} or require a version greater or equal to {}.0.",
                last_pre_minor + 1
            ));
        };
        if let Some(error) = validate_pack_format_for_range(main, major_min, major_max) {
            return Err(error);
        }
    }
    Ok((min, max))
}
/// `PackFormat.IntermediaryFormat.validateOldFormat`.
fn validate_old_format(
    supported: (i64, i64),
    format: Option<i64>,
    last_pre_minor: i64,
) -> Result<(Format, Format), String> {
    let (min, max) = supported;
    if max > last_pre_minor {
        return Err(format!(
            "Pack declares support for version newer than {last_pre_minor}, but is missing mandatory fields min_format and max_format"
        ));
    }
    let Some(main) = format else {
        return Err(format!(
            "Pack declares support for formats up to {last_pre_minor}, but game versions supporting formats 15 to {last_pre_minor} require a pack_format field. Add \"pack_format\": {min} or require a version greater or equal to {}.0.",
            last_pre_minor + 1
        ));
    };
    if let Some(error) = validate_pack_format_for_range(main, min, max) {
        return Err(error);
    }
    Ok(((min, 0), (max, 0)))
}
/// PackCompatibility: inside the pack's declared range.
pub fn compatible(meta: &serde_json::Value) -> bool {
    compatibility(meta) == crate::pack_screen::Compat::Compatible
}
/// `PackCompatibility.forVersion`: too old, too new, compatible, or unknown
/// when the metadata names no (valid) format.
pub fn compatibility(meta: &serde_json::Value) -> crate::pack_screen::Compat {
    compatibility_for(meta, RESOURCE_FORMAT)
}
/// `compatibility` against `current`, the resource or the data pack format.
/// Metadata that fails `PackFormat.packCodec` parses as the fallback type,
/// whose format is `Integer.MAX_VALUE`: unknown.
pub fn compatibility_for(meta: &serde_json::Value, current: Format) -> crate::pack_screen::Compat {
    use crate::pack_screen::Compat;
    match validate_pack_range(&meta["pack"], last_pre_minor(current)) {
        Err(_) => Compat::Unknown,
        Ok((_, max)) if max < current => Compat::TooOld,
        Ok((min, _)) if current < min => Compat::TooNew,
        Ok(_) => Compat::Compatible,
    }
}
/// Whether an `overlays.entries[]` item applies to the current format
/// (OverlayMetadataSection: `formats` as an int, `[min, max]` or
/// `{min_inclusive, max_inclusive}`, or `min_format`/`max_format`).
fn overlay_applies(entry: &serde_json::Value) -> bool {
    let current = RESOURCE_FORMAT;
    if let (Some(min), Some(max)) = (
        format_of(&entry["min_format"]),
        format_of(&entry["max_format"]),
    ) {
        return min <= current && current <= (max.0, if max.1 == 0 { i64::MAX } else { max.1 });
    }
    let formats = &entry["formats"];
    if let Some(n) = formats.as_i64() {
        return n == current.0;
    }
    if let Some(a) = formats.as_array() {
        return match (
            a.first().and_then(|v| v.as_i64()),
            a.get(1).and_then(|v| v.as_i64()),
        ) {
            (Some(lo), Some(hi)) => lo <= current.0 && current.0 <= hi,
            _ => false,
        };
    }
    match (
        formats["min_inclusive"].as_i64(),
        formats["max_inclusive"].as_i64(),
    ) {
        (Some(lo), Some(hi)) => lo <= current.0 && current.0 <= hi,
        _ => false,
    }
}
/// `OverlayMetadataSection` for the pack type whose format is `current`, then
/// `overlaysForVersion(current)`: the `overlays.entries` directories that apply,
/// in the order the pack lists them. An error is a section the codec refuses,
/// which makes `Pack.readPackMetadata` drop the whole pack.
pub fn overlays_for(meta: &serde_json::Value, current: Format) -> Result<Vec<String>, String> {
    let section = &meta["overlays"];
    if section.is_null() {
        return Ok(Vec::new());
    }
    let Some(entries) = section["entries"].as_array() else {
        return Err("Overlay section field entries does not parse".into());
    };
    let last_pre_minor = last_pre_minor(current);
    // `IntermediateEntry.CODEC`: `PackFormat.IntermediaryFormat.OVERLAY_CODEC`
    // and a `directory` that `DIR_VALIDATOR` accepts.
    let mut parsed = Vec::with_capacity(entries.len());
    for entry in entries {
        let bad = |field: &str| format!("Overlay field {field} does not parse");
        let min = optional(&entry["min_format"], |v| format_codec(v, 0))
            .map_err(|()| bad("min_format"))?;
        let max = optional(&entry["max_format"], |v| {
            format_codec(v, i64::from(i32::MAX))
        })
        .map_err(|()| bad("max_format"))?;
        // `InclusiveRange.codec(Codec.INT)` also takes one int as `[n, n]`.
        let supported = optional(&entry["formats"], |v| {
            int_range_codec(v).or_else(|| {
                codec_int(v)
                    .filter(|n| i32::try_from(*n).is_ok())
                    .map(|n| (n, n))
            })
        })
        .map_err(|()| bad("formats"))?;
        let directory = entry["directory"]
            .as_str()
            .filter(|d| {
                !d.is_empty()
                    && d.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
            .ok_or_else(|| bad("directory"))?;
        parsed.push((min, max, supported, directory));
    }
    // `PackFormat.validateHolderList`.
    let min_version = parsed
        .iter()
        .map(|(min, _, supported, _)| match (min, supported) {
            (Some(min), Some(s)) => min.0.min(s.0),
            (Some(min), None) => min.0,
            (None, Some(s)) => s.0,
            (None, None) => i64::from(i32::MAX),
        })
        .min()
        .unwrap_or(i64::from(i32::MAX));
    let require_old = min_version <= last_pre_minor;
    let mut out = Vec::new();
    for (min, max, supported, directory) in parsed {
        let context = format!("Overlay \"{directory}\"");
        let range = match (min, max, supported) {
            (None, None, None) => {
                log::warn!("Unknown or broken overlay entry {directory}");
                continue;
            }
            (Some(_), None, _) | (None, Some(_), _) => {
                return Err(format!(
                    "{context} missing field, must declare both min_format and max_format"
                ));
            }
            (_, _, None) if require_old => {
                return Err(format!(
                    "{context} missing required field formats, must be present in all overlays for any overlays to work across game versions"
                ));
            }
            (Some(min), Some(max), supported) => {
                if min > max {
                    return Err(format!(
                        "{context} min_format ({}) is greater than max_format ({})",
                        format_text(min),
                        format_text(max)
                    ));
                }
                if min.0 > last_pre_minor && !require_old {
                    if supported.is_some() {
                        return Err(format!(
                            "{context} key formats is deprecated starting from pack format {}. Remove formats from your pack.mcmeta.",
                            last_pre_minor + 1
                        ));
                    }
                } else {
                    let Some((old_min, old_max)) = supported else {
                        return Err(format!(
                            "{context} declares support for format {}, but game versions supporting formats 15 to {last_pre_minor} require a formats field",
                            min.0
                        ));
                    };
                    if old_min != min.0 {
                        return Err(format!(
                            "{context} version declaration mismatch between formats (from {old_min}) and min_format ({})",
                            format_text(min)
                        ));
                    }
                    if old_max != max.0 && old_max != last_pre_minor {
                        return Err(format!(
                            "{context} version declaration mismatch between formats (up to {old_max}) and max_format ({})",
                            format_text(max)
                        ));
                    }
                }
                (min, max)
            }
            // `validateOldFormat`, with no `pack_format` field.
            (None, None, Some((old_min, old_max))) => {
                if old_max > last_pre_minor {
                    return Err(format!(
                        "{context} declares support for version newer than {last_pre_minor}, but is missing mandatory fields min_format and max_format"
                    ));
                }
                ((old_min, 0), (old_max, 0))
            }
        };
        // `OverlayEntry.isApplicable`.
        if range.0 <= current && current <= range.1 {
            // `DIR_VALIDATOR` lets `.` and `..` through, and vanilla's
            // `Path.resolve` then opens the pack or the folder holding it.
            // Keep every overlay inside the pack.
            if !stays_inside(directory) {
                log::warn!("Ignoring overlay \"{directory}\": not a folder inside the pack");
                continue;
            }
            out.push(directory.to_owned());
        }
    }
    Ok(out)
}
fn overlays_of(meta: &serde_json::Value, configs: &horizon_polytone::pack::Configs) -> Vec<String> {
    meta["overlays"]["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| horizon_polytone::pack::overlay_active(e, configs, overlay_applies(e)))
        .filter_map(|e| e["directory"].as_str().map(str::to_owned))
        // OverlayMetadataSection's DIR_VALIDATOR: one folder of the pack, `[-_a-zA-Z0-9.]+`.
        .filter(|d| {
            stays_inside(d)
                && !d.contains('/')
                && d.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
        .collect()
}
fn filter_of(meta: &serde_json::Value) -> Vec<Filter> {
    meta["filter"]["block"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|b| Filter {
            namespace: b["namespace"].as_str().and_then(Pattern::new),
            path: b["path"].as_str().and_then(Pattern::new),
        })
        .collect()
}
