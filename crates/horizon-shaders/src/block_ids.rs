//! `block.properties` (spec 4.1): `block.<id>=<block> <block> ...`, each block
//! `[namespace:]name` with optional state filters `:<property>=<v1>,<v2>`. Values in one filter
//! are alternatives; separate filters must all match. Names the game does not know are simply
//! never asked for. `%tag` selects members of the current world's block, item or entity type
//! tags, according to the file.

use crate::Properties;

#[derive(Clone, Debug, PartialEq)]
struct Rule {
    id: i32,
    /// `minecraft:stone`.
    name: String,
    filters: Vec<(String, Vec<String>)>,
    from_tag: bool,
    /// Its place in the file, a tag's members at the tag's.
    order: usize,
}

/// The ids `block.properties` gives block states.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockIds {
    rules: Vec<Rule>,
    /// Unexpanded declarations, retained so a reload can replace all tag members.
    tags: Vec<Rule>,
    /// Lines skipped and why.
    pub notes: Vec<String>,
    /// `id` takes the first matching rule in the file (`first_match`).
    first_match: bool,
}

impl BlockIds {
    pub fn parse(properties: &Properties) -> Self {
        Self::parse_kind(properties, "block")
    }

    /// The same for `<kind>.<id>=` lines: `entity` in `entity.properties`, `item` in
    /// `item.properties` (4.1); names there carry no state filters.
    pub fn parse_kind(properties: &Properties, kind: &str) -> Self {
        let mut out = Self::default();
        let prefix = format!("{kind}.");
        for e in &properties.entries {
            let Some(id) = e.key.strip_prefix(prefix.as_str()) else {
                continue;
            };
            let Ok(id) = id.parse::<i32>() else {
                // `layer.*` (4.2) and other keys are not ids.
                continue;
            };
            for word in e.value.split_whitespace() {
                let tag = word.strip_prefix('%');
                let word = tag.unwrap_or(word);
                let from_tag = tag.is_some();
                let (names, filters): (Vec<&str>, Vec<&str>) =
                    word.split(':').partition(|p| !p.contains('='));
                let name = match names[..] {
                    [name] => format!("minecraft:{name}"),
                    [namespace, name] => format!("{namespace}:{name}"),
                    _ => {
                        out.notes
                            .push(format!("line {}: not a block name: {word}", e.line));
                        continue;
                    }
                };
                let filters = filters
                    .iter()
                    .filter_map(|f| f.split_once('='))
                    .map(|(k, v)| (k.to_owned(), v.split(',').map(str::to_owned).collect()))
                    .collect();
                let rule = Rule {
                    id,
                    name,
                    filters,
                    from_tag,
                    order: out.rules.len() + out.tags.len(),
                };
                if from_tag {
                    out.tags.push(rule);
                } else {
                    out.rules.push(rule);
                }
            }
        }
        out
    }

    /// Resolve `%tag` declarations against a world's current block tags. Re-resolving
    /// replaces earlier members; missing tags contribute no assignments.
    pub fn with_block_tags(
        &self,
        tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    ) -> Self {
        let mut out = self.clone();
        out.rules.retain(|r| !r.from_tag);
        for rule in &self.tags {
            for member in tags.get(&rule.name).into_iter().flatten() {
                let mut expanded = rule.clone();
                expanded.name.clone_from(member);
                out.rules.push(expanded);
            }
        }
        // In the file's order, a tag's members where it stands: `id` ranks them after the
        // individual assignments all the same (`first_match` doesn't).
        out.rules.sort_by_key(|r| r.order);
        out
    }

    /// The same where the first entry that matches wins, filters or not, a tag's members where
    /// the tag stands: a Horizon pack's `[[materials]] blocks` (`docs/api/shaders.md`), so an
    /// earlier `#logs` beats a later `oak_log:axis=y`. `block.properties` keeps individual
    /// assignments first, then the most filters.
    pub fn first_match(mut self) -> Self {
        self.first_match = true;
        self
    }

    pub fn has_block_tags(&self) -> bool {
        !self.tags.is_empty()
    }

    /// The names of the block tags the file declares with `%tag`.
    pub fn block_tag_names(&self) -> impl Iterator<Item = &str> {
        self.tags.iter().map(|rule| rule.name.as_str())
    }

    /// The id of block `name` (`minecraft:stone`) in the state with `properties`. The rule with
    /// the most filters that all match wins, then the first in the file. Matching individual
    /// assignments take priority over tag assignments, regardless of filter count. Under
    /// `first_match`, the first matching rule in the file.
    pub fn id<'a>(&self, name: &str, properties: impl Fn(&str) -> Option<&'a str>) -> Option<i32> {
        let mut matching = self.rules.iter().filter(|r| r.name == name).filter(|r| {
            r.filters
                .iter()
                .all(|(k, vs)| properties(k).is_some_and(|v| vs.iter().any(|x| x == v)))
        });
        if self.first_match {
            return matching.next().map(|r| r.id);
        }
        matching
            .min_by_key(|r| (r.from_tag, std::cmp::Reverse(r.filters.len())))
            .map(|r| r.id)
    }

    /// Item and entity IDs have no state filters. Keep the tag declarations for rebinding,
    /// but index individual names once, first assignment winning.
    pub fn into_plain(self) -> PlainIds {
        let mut ids = std::collections::HashMap::new();
        for rule in self.rules {
            if !rule.from_tag && rule.filters.is_empty() {
                ids.entry(rule.name)
                    .or_insert(Assignment::Individual(rule.id));
            }
        }
        PlainIds {
            ids,
            tags: self.tags,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.tags.is_empty()
    }
}

enum Assignment {
    Individual(i32),
    Tagged(i32),
}

/// The name lookup used for item and entity uniforms. A tag change replaces only the
/// assignments it supplied, without rebuilding the pack's programs.
#[derive(Default)]
pub struct PlainIds {
    ids: std::collections::HashMap<String, Assignment>,
    tags: Vec<Rule>,
}

impl PlainIds {
    /// Resolve only the declared tags, in file order. Individual names always win.
    pub fn bind_tags<'a, I: IntoIterator<Item = &'a str>>(&mut self, members: impl Fn(&str) -> I) {
        if self.tags.is_empty() {
            return;
        }
        self.ids
            .retain(|_, id| matches!(id, Assignment::Individual(_)));
        for rule in self.tags.iter().filter(|r| r.filters.is_empty()) {
            for name in members(&rule.name) {
                if !self.ids.contains_key(name) {
                    self.ids
                        .insert(name.to_owned(), Assignment::Tagged(rule.id));
                }
            }
        }
    }

    pub fn id(&self, name: &str) -> Option<i32> {
        match self.ids.get(name)? {
            Assignment::Individual(id) | Assignment::Tagged(id) => Some(*id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Macros;

    #[test]
    fn names_states_and_precedence() {
        let text = "block.10=stone minecraft:dirt mod:thing \\\n grass_block:snowy=false\n\
                    block.11=grass_block\nblock.12=oak_leaves:persistent=true:distance=1,2 %leaves\n\
                    layer.translucent=glass\n";
        let ids = BlockIds::parse(&Properties::parse(text, &Macros::standard()));
        let none = |_: &str| None;
        assert_eq!(ids.id("minecraft:stone", none), Some(10));
        assert_eq!(ids.id("mod:thing", none), Some(10));
        assert_eq!(ids.id("minecraft:glass", none), None);
        let snowy = |s: &'static str| move |k: &str| (k == "snowy").then_some(s);
        // The filtered entry is the more specific one.
        assert_eq!(ids.id("minecraft:grass_block", snowy("false")), Some(10));
        assert_eq!(ids.id("minecraft:grass_block", snowy("true")), Some(11));
        let leaves = |p: &'static str, d: &'static str| {
            move |k: &str| match k {
                "persistent" => Some(p),
                "distance" => Some(d),
                _ => None,
            }
        };
        assert_eq!(
            ids.id("minecraft:oak_leaves", leaves("true", "2")),
            Some(12)
        );
        assert_eq!(ids.id("minecraft:oak_leaves", leaves("true", "3")), None);
        assert_eq!(ids.id("minecraft:oak_leaves", leaves("false", "1")), None);
        assert!(ids.notes.is_empty(), "{:?}", ids.notes);
    }

    #[test]
    fn block_tags_resolve_current_members_with_individual_priority() {
        use std::collections::{HashMap, HashSet};

        let parse = |text| BlockIds::parse(&Properties::parse(text, &Macros::standard()));
        // A tag-only file is still an ID mapping file, even before its members are known.
        assert!(!parse("block.20=%grove").is_empty());
        let declared = parse(
            "block.30=oak_log\n\
            block.20=%grove:axis=y,z:waterlogged=false\n\
            block.31=birch_log:axis=x\n\
            block.21=%demo:grove\nblock.90=%missing\n",
        );
        assert!(declared.notes.is_empty(), "{:?}", declared.notes);
        let mut tags: HashMap<String, HashSet<String>> = HashMap::from([
            (
                "minecraft:grove".into(),
                HashSet::from(["minecraft:oak_log".into(), "minecraft:birch_log".into()]),
            ),
            ("demo:grove".into(), HashSet::from(["demo:stem".into()])),
        ]);
        let ids = declared.with_block_tags(&tags);
        let state = |axis| {
            move |key: &str| match key {
                "axis" => Some(axis),
                "waterlogged" => Some("false"),
                _ => None,
            }
        };
        // Individuals before and after tag declarations win when they match.
        // The unfiltered individual also beats a tag with two matching filters.
        assert_eq!(ids.id("minecraft:oak_log", state("y")), Some(30));
        assert_eq!(ids.id("minecraft:birch_log", state("x")), Some(31));
        assert_eq!(ids.id("minecraft:birch_log", state("z")), Some(20));
        assert_eq!(ids.id("minecraft:birch_log", |_| None), None);
        assert_eq!(
            ids.id("minecraft:birch_log", |k| match k {
                "axis" => Some("y"),
                "waterlogged" => Some("true"),
                _ => None,
            }),
            None
        );
        assert_eq!(ids.id("demo:stem", |_| None), Some(21));
        assert_eq!(ids.id("minecraft:missing", |_| None), None);
        assert_eq!(ids.id("minecraft:stone", |_| None), None);

        // A datapack replacement removes old members as well as adding new ones.
        tags.insert(
            "minecraft:grove".into(),
            HashSet::from(["minecraft:spruce_log".into()]),
        );
        tags.remove("demo:grove");
        let reloaded = ids.with_block_tags(&tags);
        assert_eq!(reloaded.id("minecraft:birch_log", state("y")), None);
        assert_eq!(reloaded.id("minecraft:spruce_log", state("y")), Some(20));
        assert_eq!(reloaded.id("demo:stem", |_| None), None);
        assert_eq!(reloaded.id("minecraft:oak_log", state("y")), Some(30));
        assert_eq!(reloaded.id("minecraft:birch_log", state("x")), Some(31));
        assert_eq!(declared.id("minecraft:spruce_log", state("y")), None);
    }

    /// A Horizon pack's `[[materials]] blocks` take the first entry that matches, filters or
    /// not, a tag's members as if written in its place; `block.properties` keeps the individual
    /// first, then the most filters.
    #[test]
    fn first_match_ranks_by_the_file() {
        use std::collections::{HashMap, HashSet};
        let text = "block.3=%logs\nblock.4=oak_log\nblock.5=birch_log\nblock.6=%logs\n\
                    block.7=birch_log:axis=y\n";
        let ids = BlockIds::parse(&Properties::parse(text, &Macros::standard()));
        let tags: HashMap<String, HashSet<String>> = HashMap::from([(
            "minecraft:logs".into(),
            HashSet::from(["minecraft:oak_log".into(), "minecraft:spruce_log".into()]),
        )]);
        let classic = ids.with_block_tags(&tags);
        assert_eq!(classic.id("minecraft:oak_log", |_| None), Some(4));
        assert_eq!(classic.id("minecraft:spruce_log", |_| None), Some(3));
        let axis_y = |k: &str| (k == "axis").then_some("y");
        assert_eq!(classic.id("minecraft:birch_log", axis_y), Some(7));
        let native = classic.first_match();
        assert_eq!(native.id("minecraft:oak_log", |_| None), Some(3));
        assert_eq!(native.id("minecraft:spruce_log", |_| None), Some(3));
        assert_eq!(native.id("minecraft:birch_log", |_| None), Some(5));
        // A filtered entry after a matching one doesn't win by its filters.
        assert_eq!(native.id("minecraft:birch_log", axis_y), Some(5));
        assert_eq!(native.id("minecraft:oak_log", axis_y), Some(3));
    }

    #[test]
    fn entity_lines_by_name() {
        let text = "entity.10=zombie minecraft:husk\nentity.11=zombie mod:thing\nblock.5=stone\n";
        let ids = BlockIds::parse_kind(&Properties::parse(text, &Macros::standard()), "entity");
        let plain = ids.into_plain();
        assert_eq!(plain.id("minecraft:zombie"), Some(10));
        assert_eq!(plain.id("minecraft:husk"), Some(10));
        assert_eq!(plain.id("mod:thing"), Some(11));
        assert_eq!(plain.id("minecraft:stone"), None);
    }

    #[test]
    fn plain_tags_keep_individual_priority_and_replace_members() {
        for kind in ["item", "entity"] {
            let text = format!(
                "{kind}.1=%group %missing\n{kind}.2=%pack:other\n{kind}.3=direct\n{kind}.4=direct"
            );
            let mut ids =
                BlockIds::parse_kind(&Properties::parse(&text, &Macros::standard()), kind)
                    .into_plain();
            ids.bind_tags(|tag| {
                match tag {
                    "minecraft:group" => &["minecraft:direct", "pack:both"][..],
                    "pack:other" => &["pack:both", "pack:only"],
                    _ => &[],
                }
                .iter()
                .copied()
            });
            assert_eq!(ids.id("minecraft:direct"), Some(3));
            assert_eq!(ids.id("pack:both"), Some(1));
            assert_eq!(ids.id("pack:only"), Some(2));
            ids.bind_tags(|tag| (tag == "pack:other").then_some("pack:both"));
            assert_eq!(ids.id("minecraft:direct"), Some(3));
            assert_eq!(ids.id("pack:both"), Some(2));
            assert_eq!(ids.id("pack:only"), None);
        }
    }
}
