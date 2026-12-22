//! Vanilla `ComponentSerialization.CODEC` JSON decoding and encoding for [`Text`].
//!
//! Used by mod datapack registry fields (`DatapackFieldKind::RichText`) so data packs can carry
//! translatable, styled component trees without depending on engine crates.
use super::{
    MAX_TEXT_DEPTH, Text, TextClick, TextContent, TextHover, TextNbtSource, TextObject,
    TextProfile, TextProfileProperty, TextStyle,
};
use horizon_core::{identifier::Identifier, json_nbt, nbt::Tag, text::parse_java_uuid};
use serde_json::{Map, Number, Value};
use std::cell::OnceCell;

/// Content kinds in the order vanilla's `ComponentSerialization.CODEC` tries them without `type`.
const KINDS: [&str; 7] = [
    "text",
    "translatable",
    "keybind",
    "score",
    "selector",
    "nbt",
    "object",
];

const NAMED_COLORS: [&str; 16] = [
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];

/// Decodes one JSON value as a vanilla text component, returning `None` when the JSON is not a
/// valid component or exceeds [`MAX_TEXT_DEPTH`].
pub(crate) fn from_json_value(value: &Value) -> Option<Text> {
    // `validate` holds the payload limits (profile properties, NBT depth) every
    // `Text` must meet to cross the mod boundary.
    decode_component(value, 1).filter(|text| text.validate().is_ok())
}

/// Encodes a [`Text`] component tree to its compact vanilla JSON representation.
pub(crate) fn to_json_value(text: &Text) -> Option<Value> {
    encode_component(text, 1)
}

/// Compact JSON byte length of `text`, or `usize::MAX` if it cannot be serialized.
pub(crate) fn compact_json_len(text: &Text) -> usize {
    to_json_value(text)
        .and_then(|value| serde_json::to_string(&value).ok())
        .map(|s| s.len())
        .unwrap_or(usize::MAX)
}

fn present<'a>(fields: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    fields.get(key).filter(|v| !v.is_null())
}

fn decode_component(value: &Value, depth: usize) -> Option<Text> {
    if depth > MAX_TEXT_DEPTH {
        return None;
    }
    match value {
        Value::String(s) => Some(Text::literal(s.clone())),
        Value::Array(items) if !items.is_empty() => {
            let mut root = decode_component(&items[0], depth)?;
            for item in &items[1..] {
                root.children.push(decode_component(item, depth + 1)?);
            }
            Some(root)
        }
        Value::Object(fields) => decode_object(fields, depth),
        _ => None,
    }
}

/// An object's `separator`, decoded at most once however many content kinds read
/// it: decoding it again per kind is exponential in the nesting depth.
type Separator = OnceCell<Option<Option<Box<Text>>>>;

fn decode_separator(
    fields: &Map<String, Value>,
    depth: usize,
    cache: &Separator,
) -> Option<Option<Box<Text>>> {
    cache
        .get_or_init(|| match present(fields, "separator") {
            Some(sep) => decode_component(sep, depth + 1).map(|text| Some(Box::new(text))),
            None => Some(None),
        })
        .clone()
}

fn decode_object(fields: &Map<String, Value>, depth: usize) -> Option<Text> {
    let separator = Separator::new();
    let content = match fields.get("type") {
        None | Some(Value::Null) => KINDS
            .iter()
            .find_map(|kind| decode_content(kind, fields, depth, &separator))?,
        Some(Value::String(kind)) => decode_content(kind, fields, depth, &separator)?,
        Some(_) => return None,
    };
    let style = decode_style(fields, depth)?;
    let mut children = Vec::new();
    if let Some(extra) = present(fields, "extra") {
        let items = extra.as_array().filter(|items| !items.is_empty())?;
        children.reserve(items.len());
        for item in items {
            children.push(decode_component(item, depth + 1)?);
        }
    }
    Some(Text {
        content,
        style,
        children,
        metadata: Tag::Compound(Default::default()),
    })
}

fn decode_content(
    kind: &str,
    fields: &Map<String, Value>,
    depth: usize,
    separator: &Separator,
) -> Option<TextContent> {
    let string = |key: &str| fields.get(key).and_then(Value::as_str);
    match kind {
        "text" => Some(TextContent::Literal(string("text")?.to_owned())),
        "translatable" => {
            let key = string("translate")?.to_owned();
            let fallback = match present(fields, "fallback") {
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => return None,
                None => None,
            };
            let mut arguments = Vec::new();
            if let Some(with) = present(fields, "with") {
                let items = with.as_array()?;
                arguments.reserve(items.len());
                for arg in items {
                    let text = if let Some(component) = decode_component(arg, depth + 1) {
                        component
                    } else if arg.is_boolean() || arg.is_number() {
                        Text::literal(arg.to_string())
                    } else {
                        return None;
                    };
                    arguments.push(text);
                }
            }
            Some(TextContent::Translatable {
                key,
                fallback,
                arguments,
            })
        }
        "keybind" => Some(TextContent::Keybind(string("keybind")?.to_owned())),
        "score" => {
            let score = fields.get("score")?.as_object()?;
            let name = score.get("name")?.as_str()?.to_owned();
            let objective = score.get("objective")?.as_str()?.to_owned();
            Some(TextContent::Score { name, objective })
        }
        "selector" => {
            let pattern = string("selector")?.to_owned();
            let separator = decode_separator(fields, depth, separator)?;
            Some(TextContent::Selector { pattern, separator })
        }
        "nbt" => {
            let path = string("nbt")?.to_owned();
            let source = match present(fields, "source") {
                Some(Value::String(kind)) => decode_nbt_source(kind, fields)?,
                Some(_) => return None,
                None => ["entity", "block", "storage"]
                    .into_iter()
                    .find_map(|kind| decode_nbt_source(kind, fields))?,
            };
            // `NbtContents` drops an invalid `interpret` or separator, while
            // `SelectorContents` refuses the latter.
            let interpret = present(fields, "interpret")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let separator = decode_separator(fields, depth, separator).flatten();
            Some(TextContent::Nbt {
                path,
                interpret,
                source,
                separator,
            })
        }
        "object" => decode_object_content(fields, depth).map(TextContent::Object),
        _ => None,
    }
}

fn decode_nbt_source(kind: &str, fields: &Map<String, Value>) -> Option<TextNbtSource> {
    let value = fields.get(kind)?.as_str()?;
    match kind {
        "block" => Some(TextNbtSource::Block(value.to_owned())),
        "entity" => Some(TextNbtSource::Entity(value.to_owned())),
        "storage" => Identifier::parse(value)
            .ok()
            .map(|id| TextNbtSource::Storage(id.to_string())),
        _ => None,
    }
}

fn decode_object_content(fields: &Map<String, Value>, depth: usize) -> Option<TextObject> {
    let kind = match present(fields, "object") {
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return None,
        None => {
            if fields.contains_key("player") {
                "player"
            } else if fields.contains_key("sprite") {
                "atlas"
            } else {
                return None;
            }
        }
    };
    let fallback = match present(fields, "fallback") {
        Some(fb) => Some(Box::new(decode_component(fb, depth + 1)?)),
        None => None,
    };
    match kind {
        "player" => {
            let profile = decode_profile(fields.get("player")?)?;
            let hat = match present(fields, "hat") {
                Some(v) => v.as_bool()?,
                None => true,
            };
            Some(TextObject::Player {
                profile,
                hat,
                fallback,
            })
        }
        "atlas" => {
            let sprite = Identifier::parse(fields.get("sprite")?.as_str()?)
                .ok()?
                .to_string();
            let atlas = match present(fields, "atlas") {
                Some(v) => Identifier::parse(v.as_str()?).ok()?.to_string(),
                None => "minecraft:blocks".to_owned(),
            };
            Some(TextObject::Atlas {
                atlas,
                sprite,
                fallback,
            })
        }
        _ => None,
    }
}

fn valid_player_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 16
        && name.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn decode_profile(value: &Value) -> Option<TextProfile> {
    match value {
        Value::String(name) if valid_player_name(name) => Some(TextProfile {
            name: Some(name.clone()),
            ..TextProfile::default()
        }),
        Value::Object(map) => {
            let name = match present(map, "name") {
                Some(Value::String(s)) if valid_player_name(s) => Some(s.clone()),
                Some(_) => return None,
                None => None,
            };
            let id = match present(map, "id") {
                Some(v) => Some(decode_uuid(v)?),
                None => None,
            };
            let mut properties = Vec::new();
            if let Some(props) = present(map, "properties") {
                match props {
                    Value::Array(list) if list.len() <= 16 => {
                        for item in list {
                            let obj = item.as_object()?;
                            let prop_name = obj.get("name")?.as_str()?.to_owned();
                            let prop_value = obj.get("value")?.as_str()?.to_owned();
                            let signature = match present(obj, "signature") {
                                Some(Value::String(s)) => Some(s.clone()),
                                Some(_) => return None,
                                None => None,
                            };
                            properties.push(TextProfileProperty {
                                name: prop_name,
                                value: prop_value,
                                signature,
                                metadata: Tag::Compound(Default::default()),
                            });
                        }
                    }
                    Value::Object(obj) if obj.len() <= 16 => {
                        for (prop_name, val) in obj {
                            let values = val.as_array()?;
                            for entry in values {
                                properties.push(TextProfileProperty {
                                    name: prop_name.clone(),
                                    value: entry.as_str()?.to_owned(),
                                    signature: None,
                                    metadata: Tag::Compound(Default::default()),
                                });
                            }
                        }
                    }
                    _ => return None,
                }
            }
            if name.is_none() && id.is_none() {
                return None;
            }
            Some(TextProfile {
                name,
                id,
                properties,
                metadata: Tag::Compound(Default::default()),
            })
        }
        _ => None,
    }
}

fn decode_style(fields: &Map<String, Value>, depth: usize) -> Option<TextStyle> {
    let mut style = TextStyle::default();
    if let Some(v) = present(fields, "color") {
        style.color = Some(decode_color(v.as_str()?)?);
    }
    if let Some(v) = present(fields, "shadow_color") {
        style.shadow_color = Some(decode_shadow_color(v)?);
    }
    if let Some(v) = present(fields, "bold") {
        style.bold = Some(v.as_bool()?);
    }
    if let Some(v) = present(fields, "italic") {
        style.italic = Some(v.as_bool()?);
    }
    if let Some(v) = present(fields, "underlined") {
        style.underlined = Some(v.as_bool()?);
    }
    if let Some(v) = present(fields, "strikethrough") {
        style.strikethrough = Some(v.as_bool()?);
    }
    if let Some(v) = present(fields, "obfuscated") {
        style.obfuscated = Some(v.as_bool()?);
    }
    if let Some(v) = present(fields, "insertion") {
        style.insertion = Some(v.as_str()?.to_owned());
    }
    if let Some(v) = present(fields, "font") {
        style.font = Some(Identifier::parse(v.as_str()?).ok()?.to_string());
    }
    if let Some(v) = present(fields, "click_event") {
        style.click = Some(decode_click(v.as_object()?)?);
    }
    if let Some(v) = present(fields, "hover_event") {
        style.hover = Some(decode_hover(v.as_object()?, depth)?);
    }
    Some(style)
}

/// `TextColor.parseColor` and `serialize`: a name, or `Integer.parseInt(rest, 16)`
/// kept in 0..=0xFFFFFF and written back as six upper-case digits.
fn decode_color(color: &str) -> Option<String> {
    if NAMED_COLORS.contains(&color) {
        return Some(color.to_owned());
    }
    let rgb = i64::from_str_radix(color.strip_prefix('#')?, 16).ok()?;
    (0..=0xFF_FFFF)
        .contains(&rgb)
        .then(|| format!("#{rgb:06X}"))
}

fn decode_shadow_color(value: &Value) -> Option<u32> {
    if let Some(n) = value.as_i64() {
        return i32::try_from(n).ok().map(|v| v as u32);
    }
    if let Some(n) = value.as_u64() {
        return u32::try_from(n).ok();
    }
    let array = value.as_array()?;
    if array.len() != 4 {
        return None;
    }
    let channel = |v: &Value| -> Option<u32> {
        // `ARGB.as8BitChannel` floors the float channel times 255.
        let f = v.as_f64()? as f32;
        (f.is_finite() && (0.0..=1.0).contains(&f)).then_some((f * 255.0).floor() as u32)
    };
    let r = channel(&array[0])?;
    let g = channel(&array[1])?;
    let b = channel(&array[2])?;
    let a = channel(&array[3])?;
    Some((a << 24) | (r << 16) | (g << 8) | b)
}

fn decode_click(event: &Map<String, Value>) -> Option<TextClick> {
    match event.get("action")?.as_str()? {
        "open_url" => {
            let url = event.get("url")?.as_str()?;
            let http = url
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                || url
                    .get(..8)
                    .is_some_and(|p| p.eq_ignore_ascii_case("https://"));
            http.then(|| TextClick::OpenUrl(url.to_owned()))
        }
        "change_page" => {
            let page = i32::try_from(event.get("page")?.as_i64()?).ok()?;
            (page >= 1).then_some(TextClick::ChangePage(page))
        }
        "suggest_command" => Some(TextClick::SuggestCommand(
            event.get("command")?.as_str()?.to_owned(),
        )),
        "run_command" => Some(TextClick::RunCommand(
            event.get("command")?.as_str()?.to_owned(),
        )),
        "copy_to_clipboard" => Some(TextClick::CopyToClipboard(
            event.get("value")?.as_str()?.to_owned(),
        )),
        "show_dialog" => {
            let dialog = event.get("dialog")?;
            if !dialog.is_string() && !dialog.is_object() {
                return None;
            }
            json_nbt::json_to_tag(dialog).ok().map(TextClick::ShowDialog)
        }
        "custom" => {
            let id = Identifier::parse(event.get("id")?.as_str()?)
                .ok()?
                .to_string();
            let payload = match present(event, "payload") {
                Some(v) => Some(json_nbt::json_to_tag(v).ok()?),
                None => None,
            };
            Some(TextClick::Custom { id, payload })
        }
        _ => None,
    }
}

fn decode_hover(event: &Map<String, Value>, depth: usize) -> Option<TextHover> {
    match event.get("action")?.as_str()? {
        "show_text" => Some(TextHover::Text(Box::new(decode_component(
            event.get("value")?,
            depth + 1,
        )?))),
        "show_item" => {
            let id = Identifier::parse(event.get("id")?.as_str()?)
                .ok()?
                .to_string();
            let count = match present(event, "count") {
                Some(v) => {
                    let c = u32::try_from(v.as_i64()?).ok()?;
                    (c >= 1).then_some(c)?
                }
                None => 1,
            };
            let components = match present(event, "components") {
                Some(v) if v.is_object() => Some(json_nbt::json_to_tag(v).ok()?),
                Some(_) => return None,
                None => None,
            };
            Some(TextHover::Item {
                id,
                count,
                components,
            })
        }
        "show_entity" => {
            let kind = Identifier::parse(event.get("id")?.as_str()?)
                .ok()?
                .to_string();
            let id = decode_uuid(event.get("uuid")?)?;
            let name = match present(event, "name") {
                Some(v) => Some(Box::new(decode_component(v, depth + 1)?)),
                None => None,
            };
            Some(TextHover::Entity { kind, id, name })
        }
        _ => None,
    }
}

fn decode_uuid(value: &Value) -> Option<[u64; 2]> {
    match value {
        Value::String(s) => {
            let u = parse_java_uuid(s)?;
            Some([(u >> 64) as u64, u as u64])
        }
        Value::Array(words) if words.len() == 4 => {
            let mut ints = [0u32; 4];
            for (slot, word) in ints.iter_mut().zip(words) {
                *slot = i32::try_from(word.as_i64()?).ok()? as u32;
            }
            let hi = (u64::from(ints[0]) << 32) | u64::from(ints[1]);
            let lo = (u64::from(ints[2]) << 32) | u64::from(ints[3]);
            Some([hi, lo])
        }
        _ => None,
    }
}

/// `UUIDUtil.CODEC`: four signed ints, most significant first.
fn encode_uuid([hi, lo]: [u64; 2]) -> Value {
    [(hi >> 32) as i32, hi as i32, (lo >> 32) as i32, lo as i32]
        .into_iter()
        .map(Value::from)
        .collect()
}

fn encode_component(text: &Text, depth: usize) -> Option<Value> {
    if depth > MAX_TEXT_DEPTH {
        return None;
    }
    let no_metadata = matches!(&text.metadata, Tag::Compound(c) if c.is_empty());
    if let TextContent::Literal(s) = &text.content
        && text.style == TextStyle::default()
        && text.children.is_empty()
        && no_metadata
    {
        return Some(Value::String(s.clone()));
    }
    let mut map = Map::new();
    match &text.content {
        TextContent::Literal(s) => {
            map.insert("text".into(), Value::String(s.clone()));
        }
        TextContent::Translatable {
            key,
            fallback,
            arguments,
        } => {
            map.insert("translate".into(), Value::String(key.clone()));
            if let Some(fb) = fallback {
                map.insert("fallback".into(), Value::String(fb.clone()));
            }
            if !arguments.is_empty() {
                let mut with = Vec::with_capacity(arguments.len());
                for arg in arguments {
                    with.push(encode_component(arg, depth + 1)?);
                }
                map.insert("with".into(), Value::Array(with));
            }
        }
        TextContent::Keybind(k) => {
            map.insert("keybind".into(), Value::String(k.clone()));
        }
        TextContent::Selector { pattern, separator } => {
            map.insert("selector".into(), Value::String(pattern.clone()));
            if let Some(sep) = separator {
                map.insert("separator".into(), encode_component(sep, depth + 1)?);
            }
        }
        TextContent::Score { name, objective } => {
            let mut score = Map::new();
            score.insert("name".into(), Value::String(name.clone()));
            score.insert("objective".into(), Value::String(objective.clone()));
            map.insert("score".into(), Value::Object(score));
        }
        TextContent::Nbt {
            path,
            interpret,
            source,
            separator,
        } => {
            map.insert("nbt".into(), Value::String(path.clone()));
            match source {
                TextNbtSource::Block(b) => {
                    map.insert("block".into(), Value::String(b.clone()));
                }
                TextNbtSource::Entity(e) => {
                    map.insert("entity".into(), Value::String(e.clone()));
                }
                TextNbtSource::Storage(s) => {
                    map.insert("storage".into(), Value::String(s.clone()));
                }
            }
            if *interpret {
                map.insert("interpret".into(), Value::Bool(true));
            }
            if let Some(sep) = separator {
                map.insert("separator".into(), encode_component(sep, depth + 1)?);
            }
        }
        TextContent::Object(obj) => match obj {
            TextObject::Player {
                profile,
                hat,
                fallback,
            } => {
                map.insert("player".into(), encode_profile(profile)?);
                if !hat {
                    map.insert("hat".into(), Value::Bool(false));
                }
                if let Some(fb) = fallback {
                    map.insert("fallback".into(), encode_component(fb, depth + 1)?);
                }
            }
            TextObject::Atlas {
                atlas,
                sprite,
                fallback,
            } => {
                if atlas != "minecraft:blocks" {
                    map.insert("atlas".into(), Value::String(atlas.clone()));
                }
                map.insert("sprite".into(), Value::String(sprite.clone()));
                if let Some(fb) = fallback {
                    map.insert("fallback".into(), encode_component(fb, depth + 1)?);
                }
            }
        },
    }
    encode_style(&text.style, &mut map, depth)?;
    if !text.children.is_empty() {
        let mut extra = Vec::with_capacity(text.children.len());
        for child in &text.children {
            extra.push(encode_component(child, depth + 1)?);
        }
        map.insert("extra".into(), Value::Array(extra));
    }
    if !no_metadata
        && let Ok(Value::Object(extra_meta)) = json_nbt::tag_to_json(&text.metadata)
    {
        for (k, v) in extra_meta {
            map.entry(k).or_insert(v);
        }
    }
    Some(Value::Object(map))
}

fn encode_profile(profile: &TextProfile) -> Option<Value> {
    let mut map = Map::new();
    if let Some(name) = &profile.name {
        map.insert("name".into(), Value::String(name.clone()));
    }
    if let Some(id) = profile.id {
        map.insert("id".into(), encode_uuid(id));
    }
    if !profile.properties.is_empty() {
        // Records hold at most 16 bounded properties; a larger unsigned
        // property map only round-trips in its map form.
        let use_map = profile.properties.iter().all(|p| p.signature.is_none())
            && (profile.properties.len() > 16
                || profile.properties.iter().any(|p| {
                    p.name.encode_utf16().count() > 64 || p.value.encode_utf16().count() > 32767
                }));
        if use_map {
            let mut by_name = Map::new();
            for p in &profile.properties {
                by_name
                    .entry(p.name.clone())
                    .or_insert_with(|| Value::Array(Vec::new()))
                    .as_array_mut()?
                    .push(Value::String(p.value.clone()));
            }
            map.insert("properties".into(), Value::Object(by_name));
            return Some(Value::Object(map));
        }
        let mut props = Vec::with_capacity(profile.properties.len());
        for p in &profile.properties {
            let mut obj = Map::new();
            obj.insert("name".into(), Value::String(p.name.clone()));
            obj.insert("value".into(), Value::String(p.value.clone()));
            if let Some(sig) = &p.signature {
                obj.insert("signature".into(), Value::String(sig.clone()));
            }
            props.push(Value::Object(obj));
        }
        map.insert("properties".into(), Value::Array(props));
    }
    Some(Value::Object(map))
}

fn encode_style(style: &TextStyle, map: &mut Map<String, Value>, depth: usize) -> Option<()> {
    if let Some(color) = &style.color {
        map.insert("color".into(), Value::String(color.clone()));
    }
    if let Some(shadow) = style.shadow_color {
        map.insert("shadow_color".into(), Value::Number(Number::from(shadow as i32)));
    }
    if let Some(bold) = style.bold {
        map.insert("bold".into(), Value::Bool(bold));
    }
    if let Some(italic) = style.italic {
        map.insert("italic".into(), Value::Bool(italic));
    }
    if let Some(underlined) = style.underlined {
        map.insert("underlined".into(), Value::Bool(underlined));
    }
    if let Some(strikethrough) = style.strikethrough {
        map.insert("strikethrough".into(), Value::Bool(strikethrough));
    }
    if let Some(obfuscated) = style.obfuscated {
        map.insert("obfuscated".into(), Value::Bool(obfuscated));
    }
    if let Some(insertion) = &style.insertion {
        map.insert("insertion".into(), Value::String(insertion.clone()));
    }
    if let Some(font) = &style.font {
        map.insert("font".into(), Value::String(font.clone()));
    }
    if let Some(click) = &style.click {
        let mut ev = Map::new();
        match click {
            TextClick::OpenUrl(url) => {
                ev.insert("action".into(), Value::String("open_url".into()));
                ev.insert("url".into(), Value::String(url.clone()));
            }
            TextClick::ChangePage(page) => {
                ev.insert("action".into(), Value::String("change_page".into()));
                ev.insert("page".into(), Value::Number(Number::from(*page)));
            }
            TextClick::SuggestCommand(cmd) => {
                ev.insert("action".into(), Value::String("suggest_command".into()));
                ev.insert("command".into(), Value::String(cmd.clone()));
            }
            TextClick::RunCommand(cmd) => {
                ev.insert("action".into(), Value::String("run_command".into()));
                ev.insert("command".into(), Value::String(cmd.clone()));
            }
            TextClick::CopyToClipboard(val) => {
                ev.insert("action".into(), Value::String("copy_to_clipboard".into()));
                ev.insert("value".into(), Value::String(val.clone()));
            }
            TextClick::ShowDialog(tag) => {
                ev.insert("action".into(), Value::String("show_dialog".into()));
                ev.insert("dialog".into(), json_nbt::tag_to_json(tag).ok()?);
            }
            TextClick::Custom { id, payload } => {
                ev.insert("action".into(), Value::String("custom".into()));
                ev.insert("id".into(), Value::String(id.clone()));
                if let Some(tag) = payload {
                    ev.insert("payload".into(), json_nbt::tag_to_json(tag).ok()?);
                }
            }
        }
        map.insert("click_event".into(), Value::Object(ev));
    }
    if let Some(hover) = &style.hover {
        let mut ev = Map::new();
        match hover {
            TextHover::Text(inner) => {
                ev.insert("action".into(), Value::String("show_text".into()));
                ev.insert("value".into(), encode_component(inner, depth + 1)?);
            }
            TextHover::Item {
                id,
                count,
                components,
            } => {
                ev.insert("action".into(), Value::String("show_item".into()));
                ev.insert("id".into(), Value::String(id.clone()));
                if *count != 1 {
                    ev.insert("count".into(), Value::Number(Number::from(*count)));
                }
                if let Some(tag) = components {
                    ev.insert("components".into(), json_nbt::tag_to_json(tag).ok()?);
                }
            }
            TextHover::Entity { kind, id, name } => {
                ev.insert("action".into(), Value::String("show_entity".into()));
                ev.insert("id".into(), Value::String(kind.clone()));
                ev.insert("uuid".into(), encode_uuid(*id));
                if let Some(n) = name {
                    ev.insert("name".into(), encode_component(n, depth + 1)?);
                }
            }
        }
        map.insert("hover_event".into(), Value::Object(ev));
    }
    Some(())
}
