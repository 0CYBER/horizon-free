//! Terrain render-layer declarations in `block.properties` (spec 4.2).
//! Kept separate from material IDs: changing a layer must not change a block's ID.

use crate::Properties;
use std::collections::{HashMap, HashSet};

/// The terrain pass and alpha handling requested by a pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderLayer {
    Solid,
    /// Both `cutout` and `cutout_mipped` use the terrain atlas's mipmaps.
    Cutout,
    Translucent,
}

#[derive(Clone, Debug)]
struct Selection {
    name: String,
    filters: Vec<(String, Vec<String>)>,
    layer: RenderLayer,
    from_tag: bool,
}

/// Named and `%tag` block-state selections; unknown registry names simply never match.
#[derive(Clone, Debug, Default)]
pub struct BlockLayers {
    selections: Vec<Selection>,
    /// Unexpanded `%tag` declarations, retained so a reload can replace all tag members.
    tags: Vec<Selection>,
    pub notes: Vec<String>,
}

impl BlockLayers {
    pub fn parse(properties: &Properties) -> Self {
        let mut out = Self::default();
        for entry in &properties.entries {
            let Some(key) = entry.key.strip_prefix("layer.") else {
                continue;
            };
            let layer = match key {
                "solid" => RenderLayer::Solid,
                "cutout" | "cutout_mipped" => RenderLayer::Cutout,
                "translucent" => RenderLayer::Translucent,
                _ => {
                    out.notes
                        .push(format!("line {}: unknown render layer {key}", entry.line));
                    continue;
                }
            };
            for token in entry.value.split_whitespace() {
                let (word, from_tag) = match token.strip_prefix('%') {
                    Some(tag) => (tag, true),
                    None => (token, false),
                };
                if let Some((name, filters)) = selection(word) {
                    let list = if from_tag {
                        &mut out.tags
                    } else {
                        &mut out.selections
                    };
                    list.push(Selection {
                        name,
                        filters,
                        layer,
                        from_tag,
                    });
                } else {
                    out.notes.push(format!(
                        "line {}: invalid layer block selection {token}",
                        entry.line
                    ));
                }
            }
        }
        out
    }

    /// Resolve `%tag` declarations against a world's current block tags. Re-resolving
    /// replaces earlier members; missing tags select nothing.
    pub fn with_block_tags(&self, tags: &HashMap<String, HashSet<String>>) -> Self {
        let mut out = self.clone();
        out.selections.retain(|s| !s.from_tag);
        for tag in &self.tags {
            for member in tags.get(&tag.name).into_iter().flatten() {
                out.selections.push(Selection {
                    name: member.clone(),
                    ..tag.clone()
                });
            }
        }
        out
    }

    pub fn has_block_tags(&self) -> bool {
        !self.tags.is_empty()
    }

    /// The names of the block tags the file declares with `%tag`.
    pub fn block_tag_names(&self) -> impl Iterator<Item = &str> {
        self.tags.iter().map(|selection| selection.name.as_str())
    }

    /// All filters must match; values within one filter are alternatives. Ranked as the ID
    /// rules are: individual entries beat tags, then the most filters, then file order.
    pub fn layer<'a>(
        &self,
        name: &str,
        property: impl Fn(&str) -> Option<&'a str>,
    ) -> Option<RenderLayer> {
        let mut best = None;
        for selection in &self.selections {
            if selection.name != name
                || !selection.filters.iter().all(|(key, values)| {
                    property(key).is_some_and(|value| values.iter().any(|v| v == value))
                })
            {
                continue;
            }
            let rank = (!selection.from_tag, selection.filters.len());
            if best.is_none_or(|(n, _)| rank > n) {
                best = Some((rank, selection.layer));
            }
        }
        best.map(|(_, layer)| layer)
    }
}

fn selection(token: &str) -> Option<(String, Vec<(String, Vec<String>)>)> {
    let mut parts = token.split(':').peekable();
    let first = parts.next()?;
    let (namespace, name) = if parts.peek().is_some_and(|part| !part.contains('=')) {
        (first, parts.next()?)
    } else {
        ("minecraft", first)
    };
    let name_part = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_./-".contains(&b))
    };
    if !name_part(namespace) || !name_part(name) {
        return None;
    }
    let mut filters = Vec::new();
    for part in parts {
        let (key, values) = part.split_once('=')?;
        if key.is_empty() || values.split(',').any(|v| v.is_empty() || v.contains('=')) {
            return None;
        }
        filters.push((
            key.to_owned(),
            values.split(',').map(str::to_owned).collect(),
        ));
    }
    Some((format!("{namespace}:{name}"), filters))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Macros;

    #[test]
    fn layers_match_names_and_all_state_filters() {
        let p = Properties::parse(
            "block.7=example:panel\n\
             layer.translucent=example:panel:half=upper,lower:wet=false glass\n\
             layer.solid=example:panel:half=upper:wet=true\n\
             layer.cutout=example:leaf\n\
             layer.cutout_mipped=example:grate\n\
             layer.unknown=example:panel\n",
            &Macros::standard(),
        );
        let layers = BlockLayers::parse(&p);
        let pick = |name, half, wet| {
            layers.layer(name, |key| match key {
                "half" => Some(half),
                "wet" => Some(wet),
                _ => None,
            })
        };
        assert_eq!(
            pick("example:panel", "upper", "false"),
            Some(RenderLayer::Translucent)
        );
        assert_eq!(
            pick("example:panel", "lower", "false"),
            Some(RenderLayer::Translucent)
        );
        assert_eq!(
            pick("example:panel", "upper", "true"),
            Some(RenderLayer::Solid)
        );
        assert_eq!(pick("example:panel", "lower", "true"), None);
        assert_eq!(layers.layer("example:panel", |_| None), None);
        assert_eq!(
            layers.layer("minecraft:glass", |_| None),
            Some(RenderLayer::Translucent)
        );
        assert_eq!(
            layers.layer("example:leaf", |_| None),
            Some(RenderLayer::Cutout)
        );
        assert_eq!(
            layers.layer("example:grate", |_| None),
            Some(RenderLayer::Cutout)
        );
        assert_eq!(layers.layer("example:missing", |_| None), None);
        assert_eq!(layers.notes.len(), 1);
        assert_eq!(
            BlockLayers::default().layer("example:panel", |_| None),
            None
        );
    }

    #[test]
    fn block_tags_resolve_current_members_below_individual_entries() {
        let parse = |text| BlockLayers::parse(&Properties::parse(text, &Macros::standard()));
        let declared = parse(
            "layer.cutout=%grove:axis=y,z:wet=false\n\
             layer.solid=oak_log %demo:grove\n\
             layer.translucent=%grove:axis=y,z:wet=false birch_log:axis=x %missing\n",
        );
        assert!(declared.notes.is_empty(), "{:?}", declared.notes);
        // Tag lines alone depend on the world's tags, before any are known.
        assert!(parse("layer.cutout=%grove").has_block_tags());
        assert!(!parse("layer.cutout=oak_log").has_block_tags());
        let mut tags: HashMap<String, HashSet<String>> = HashMap::from([
            (
                "minecraft:grove".into(),
                HashSet::from(["minecraft:oak_log".into(), "minecraft:birch_log".into()]),
            ),
            (
                "demo:grove".into(),
                HashSet::from(["demo:stem".into(), "minecraft:birch_log".into()]),
            ),
        ]);
        let layers = declared.with_block_tags(&tags);
        let state = |axis| {
            move |key: &str| match key {
                "axis" => Some(axis),
                "wet" => Some("false"),
                _ => None,
            }
        };
        // An unfiltered individual entry beats a tag with two matching filters.
        assert_eq!(
            layers.layer("minecraft:oak_log", state("y")),
            Some(RenderLayer::Solid)
        );
        assert_eq!(
            layers.layer("minecraft:birch_log", state("x")),
            Some(RenderLayer::Translucent)
        );
        // Between tags the most filters win, then the earlier line.
        assert_eq!(
            layers.layer("minecraft:birch_log", state("z")),
            Some(RenderLayer::Cutout)
        );
        assert_eq!(
            layers.layer("minecraft:birch_log", |_| None),
            Some(RenderLayer::Solid)
        );
        assert_eq!(
            layers.layer("demo:stem", |_| None),
            Some(RenderLayer::Solid)
        );
        assert_eq!(layers.layer("minecraft:missing", |_| None), None);

        // Replaced tags drop old members and add new ones.
        tags.insert(
            "minecraft:grove".into(),
            HashSet::from(["minecraft:spruce_log".into()]),
        );
        tags.remove("demo:grove");
        let reloaded = layers.with_block_tags(&tags);
        assert_eq!(reloaded.layer("minecraft:birch_log", state("y")), None);
        assert_eq!(reloaded.layer("demo:stem", |_| None), None);
        assert_eq!(
            reloaded.layer("minecraft:spruce_log", state("y")),
            Some(RenderLayer::Cutout)
        );
        assert_eq!(
            reloaded.layer("minecraft:oak_log", state("y")),
            Some(RenderLayer::Solid)
        );
    }
}
