//! Text component normalization and equality for exact item component predicates.

use super::{float_of, optional_field};
use horizon_client::item_data::component_bool;
use horizon_core::nbt::{Compound, Tag};
use horizon_world::item_predicate::{MAX_NESTING_DEPTH, canonical_id, int_of, list_slice, tag_str};

fn parse_text_color(raw: &str) -> Option<u32> {
    if let Some(hex) = raw.strip_prefix('#') {
        let digits = hex.strip_prefix(['+', '-']).unwrap_or(hex);
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let value = i64::from_str_radix(hex, 16).ok()?;
        (0..=0xFF_FFFF).contains(&value).then_some(value as u32)
    } else {
        horizon_client_core::text::named_color(raw)
    }
}

fn parse_shadow_color(tag: &Tag) -> Option<u32> {
    if let Some(packed) = int_of(tag) {
        return i32::try_from(packed).ok().map(|n| n as u32);
    }
    let items = list_slice(tag)?;
    if items.len() != 4 {
        return None;
    }
    let mut rgba = [0u32; 4];
    for (slot, item) in rgba.iter_mut().zip(items) {
        let f = float_of(item)?;
        if !f.is_finite() {
            return None;
        }
        *slot = (f.clamp(0.0, 1.0) * 255.0).floor() as u32;
    }
    Some((rgba[3] << 24) | (rgba[0] << 16) | (rgba[1] << 8) | rgba[2])
}

#[derive(PartialEq, Eq)]
enum NormArg {
    String(String),
    Component(NormComponent),
    Primitive(Tag),
}

#[derive(PartialEq, Eq)]
enum NormContents {
    Plain(String),
    Translatable {
        key: String,
        fallback: Option<String>,
        args: Vec<NormArg>,
    },
    Keybind(String),
    Score {
        name: String,
        objective: String,
    },
    Selector {
        pattern: String,
        separator: Option<Box<NormComponent>>,
    },
    Nbt {
        path: String,
        interpret: bool,
        separator: Option<Box<NormComponent>>,
        source_kind: &'static str,
        source: String,
    },
    Object {
        kind: &'static str,
        primary: Tag,
        secondary: Option<String>,
        hat: bool,
        fallback: Option<Box<NormComponent>>,
    },
}

#[derive(PartialEq, Eq)]
enum NormHover {
    ShowText(Box<NormComponent>),
    Other(Tag),
}

#[derive(Default, PartialEq, Eq)]
struct NormStyle {
    color: Option<u32>,
    shadow_color: Option<u32>,
    bold: Option<bool>,
    italic: Option<bool>,
    underlined: Option<bool>,
    strikethrough: Option<bool>,
    obfuscated: Option<bool>,
    font: Option<String>,
    insertion: Option<String>,
    click_event: Option<Tag>,
    hover_event: Option<NormHover>,
}

#[derive(PartialEq, Eq)]
pub(super) struct NormComponent {
    contents: NormContents,
    siblings: Vec<NormComponent>,
    style: NormStyle,
}

fn norm_click_event(tag: &Tag) -> Option<Tag> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let action = tag_str(c.get(&"action".into())?)?;
    let mut out = Compound::new();
    out.insert("action".into(), Tag::String(action.as_str().into()));
    match action.as_str() {
        "open_url" => {
            let url = tag_str(c.get(&"url".into())?)?;
            out.insert("url".into(), Tag::String(url.as_str().into()));
        }
        "open_file" => {
            let path = tag_str(c.get(&"path".into())?)?;
            out.insert("path".into(), Tag::String(path.as_str().into()));
        }
        "run_command" | "suggest_command" => {
            let cmd = tag_str(c.get(&"command".into())?)?;
            out.insert("command".into(), Tag::String(cmd.as_str().into()));
        }
        "change_page" => {
            let page = int_of(c.get(&"page".into())?)? as i32;
            out.insert("page".into(), Tag::Int(page));
        }
        "copy_to_clipboard" => {
            let value = tag_str(c.get(&"value".into())?)?;
            out.insert("value".into(), Tag::String(value.as_str().into()));
        }
        "show_dialog" => {
            let dialog = c.get(&"dialog".into())?;
            out.insert("dialog".into(), dialog.clone());
        }
        "custom" => {
            let id = canonical_id(&tag_str(c.get(&"id".into())?)?);
            out.insert("id".into(), Tag::String(id.as_str().into()));
            if let Some(payload) = c.get(&"payload".into()) {
                out.insert("payload".into(), payload.clone());
            }
        }
        _ => return None,
    }
    Some(Tag::Compound(out))
}

fn norm_hover_event(tag: &Tag, depth: usize) -> Option<NormHover> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let action = tag_str(c.get(&"action".into())?)?;
    match action.as_str() {
        "show_text" => {
            let value = norm_text_component(c.get(&"value".into())?, depth + 1)?;
            Some(NormHover::ShowText(Box::new(value)))
        }
        "show_item" | "show_entity" => {
            let mut out = c.clone();
            let id = canonical_id(&tag_str(c.get(&"id".into())?)?);
            out.insert("id".into(), Tag::String(id.as_str().into()));
            Some(NormHover::Other(Tag::Compound(out)))
        }
        _ => None,
    }
}

fn norm_text_contents(c: &Compound, depth: usize) -> Option<NormContents> {
    let kind = optional_field(c, "type", tag_str)?;
    let kind_name = match kind.as_deref() {
        Some(
            k @ ("text" | "translatable" | "keybind" | "score" | "selector" | "nbt" | "object"),
        ) => k,
        Some(_) => return None,
        None => {
            if c.contains_key(&"text".into()) {
                "text"
            } else if c.contains_key(&"translate".into()) {
                "translatable"
            } else if c.contains_key(&"keybind".into()) {
                "keybind"
            } else if c.contains_key(&"score".into()) {
                "score"
            } else if c.contains_key(&"selector".into()) {
                "selector"
            } else if c.contains_key(&"nbt".into()) {
                "nbt"
            } else if c.contains_key(&"sprite".into())
                || c.contains_key(&"player".into())
                || c.contains_key(&"object".into())
            {
                "object"
            } else {
                return None;
            }
        }
    };
    match kind_name {
        "text" => Some(NormContents::Plain(tag_str(c.get(&"text".into())?)?)),
        "translatable" => {
            let key = tag_str(c.get(&"translate".into())?)?;
            let fallback = optional_field(c, "fallback", tag_str)?;
            let args = match c.get(&"with".into()) {
                Some(v) => list_slice(v)?
                    .iter()
                    .map(|arg| match arg {
                        Tag::String(s) => Some(NormArg::String(s.to_string_lossy())),
                        Tag::Compound(_) | Tag::List(_) => {
                            Some(NormArg::Component(norm_text_component(arg, depth + 1)?))
                        }
                        other => Some(NormArg::Primitive(other.clone())),
                    })
                    .collect::<Option<Vec<_>>>()?,
                None => Vec::new(),
            };
            Some(NormContents::Translatable {
                key,
                fallback,
                args,
            })
        }
        "keybind" => Some(NormContents::Keybind(tag_str(c.get(&"keybind".into())?)?)),
        "score" => {
            let Tag::Compound(sc) = c.get(&"score".into())? else {
                return None;
            };
            Some(NormContents::Score {
                name: tag_str(sc.get(&"name".into())?)?,
                objective: tag_str(sc.get(&"objective".into())?)?,
            })
        }
        "selector" => {
            let pattern = tag_str(c.get(&"selector".into())?)?;
            let separator = optional_field(c, "separator", |v| {
                norm_text_component(v, depth + 1).map(Box::new)
            })?;
            Some(NormContents::Selector { pattern, separator })
        }
        "nbt" => {
            let path = tag_str(c.get(&"nbt".into())?)?;
            let interpret = match c.get(&"interpret".into()) {
                Some(v) => component_bool(v)?,
                None => false,
            };
            let separator = optional_field(c, "separator", |v| {
                norm_text_component(v, depth + 1).map(Box::new)
            })?;
            let (source_kind, source) = if let Some(v) = c.get(&"block".into()) {
                ("block", tag_str(v)?)
            } else if let Some(v) = c.get(&"entity".into()) {
                ("entity", tag_str(v)?)
            } else {
                let v = c.get(&"storage".into())?;
                ("storage", canonical_id(&tag_str(v)?))
            };
            Some(NormContents::Nbt {
                path,
                interpret,
                separator,
                source_kind,
                source,
            })
        }
        "object" => {
            let obj_kind = optional_field(c, "object", tag_str)?;
            let fallback = optional_field(c, "fallback", |v| {
                norm_text_component(v, depth + 1).map(Box::new)
            })?;
            match obj_kind.as_deref() {
                Some("atlas") | None if c.contains_key(&"sprite".into()) => {
                    let sprite = canonical_id(&tag_str(c.get(&"sprite".into())?)?);
                    let atlas = match c.get(&"atlas".into()) {
                        Some(v) => canonical_id(&tag_str(v)?),
                        None => "minecraft:blocks".to_owned(),
                    };
                    Some(NormContents::Object {
                        kind: "atlas",
                        primary: Tag::String(sprite.as_str().into()),
                        secondary: Some(atlas),
                        hat: false,
                        fallback,
                    })
                }
                Some("player") | None if c.contains_key(&"player".into()) => {
                    let profile = c.get(&"player".into())?.clone();
                    let hat = match c.get(&"hat".into()) {
                        Some(v) => component_bool(v)?,
                        None => true,
                    };
                    Some(NormContents::Object {
                        kind: "player",
                        primary: profile,
                        secondary: None,
                        hat,
                        fallback,
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Normalize any `ComponentSerialization.CODEC` NBT form (bare string, non-empty
/// list `[first, sib...]`, or full compound `{...}`) into vanilla's decoded
/// `MutableComponent(contents, siblings, style)` representation.
pub(super) fn norm_text_component(tag: &Tag, depth: usize) -> Option<NormComponent> {
    if depth > MAX_NESTING_DEPTH {
        return None;
    }
    match tag {
        Tag::String(s) => Some(NormComponent {
            contents: NormContents::Plain(s.to_string_lossy()),
            siblings: Vec::new(),
            style: NormStyle::default(),
        }),
        Tag::List(items) => {
            let (first, rest) = items.split_first()?;
            let mut base = norm_text_component(first, depth + 1)?;
            for sib in rest {
                base.siblings.push(norm_text_component(sib, depth + 1)?);
            }
            Some(base)
        }
        Tag::Compound(c) => {
            let contents = norm_text_contents(c, depth)?;
            let siblings = match c.get(&"extra".into()) {
                Some(v) => list_slice(v)?
                    .iter()
                    .map(|child| norm_text_component(child, depth + 1))
                    .collect::<Option<Vec<_>>>()?,
                None => Vec::new(),
            };
            let color = optional_field(c, "color", |v| parse_text_color(&tag_str(v)?))?;
            let shadow_color = optional_field(c, "shadow_color", parse_shadow_color)?;
            let opt_bool = |key| optional_field(c, key, component_bool);
            let font = optional_field(c, "font", tag_str)?.map(|id| canonical_id(&id));
            let insertion = optional_field(c, "insertion", tag_str)?;
            let click_event = optional_field(c, "click_event", norm_click_event)?;
            let hover_event = optional_field(c, "hover_event", |v| norm_hover_event(v, depth))?;
            Some(NormComponent {
                contents,
                siblings,
                style: NormStyle {
                    color,
                    shadow_color,
                    bold: opt_bool("bold")?,
                    italic: opt_bool("italic")?,
                    underlined: opt_bool("underlined")?,
                    strikethrough: opt_bool("strikethrough")?,
                    obfuscated: opt_bool("obfuscated")?,
                    font,
                    insertion,
                    click_event,
                    hover_event,
                },
            })
        }
        _ => None,
    }
}

pub(super) fn text_component_equal(a: &Tag, b: &Tag) -> bool {
    matches!(
        (norm_text_component(a, 0), norm_text_component(b, 0)),
        (Some(x), Some(y)) if x == y
    )
}
