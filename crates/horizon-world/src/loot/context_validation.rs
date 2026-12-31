//! Checks of loot tables: their context for the loot command, and their structure at load.

use super::{LootData, loot_id};
use crate::lazy_json::LazyJson;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

impl LootData {
    /// `ValidationWrapper.validateAndGet`: validate against CHEST or FISHING.
    /// Both allow ORIGIN and THIS_ENTITY. FISHING also provides TOOL.
    pub fn valid_command_loot_context(&self, table: &Value, fishing: bool) -> bool {
        let result = Validation::new(self, fishing).table(table);
        if let Err(problem) = result {
            log::warn!("Failed to validate loot table for the command: {problem}");
        }
        result.is_ok()
    }

    /// Logs the tables a data pack got wrong. Vanilla refuses the whole reload for them;
    /// Horizon loads them and rolls what it can.
    pub fn warn_faulty_tables(&self) {
        for line in self.faulty_table_report() {
            log::warn!("{line}");
        }
    }

    /// One line for each of the first [`REPORTED`] faulty tables, then a count of the rest.
    fn faulty_table_report(&self) -> Vec<String> {
        let mut names: Vec<&String> = self.tables.0.keys().collect();
        names.sort_unstable();
        // One walk for all, so a resource many tables share is checked once.
        // FISHING's parameters are a superset of CHEST's, and a table of another type has its
        // own: only what is wrong in every context is reported.
        let mut walk = Validation::new(self, true);
        walk.any_context = true;
        let (mut report, mut faulty, mut unchecked, mut visits) = (Vec::new(), 0, 0, 0);
        for name in names {
            // A pack of huge tables must not hold up the load.
            if visits > MAX_VISITS * 16 {
                unchecked += 1;
                continue;
            }
            walk.visits = 0;
            walk.culprit = None;
            match walk.reference(Registry::Table, name) {
                Ok(_) => {}
                Err(OVER_BUDGET) => unchecked += 1,
                Err(problem) => {
                    faulty += 1;
                    if faulty <= REPORTED {
                        let culprit = walk
                            .culprit
                            .take()
                            .map_or_else(String::new, |id| format!(" ({id})"));
                        report.push(format!("Faulty loot table {name}: {problem}{culprit}"));
                    }
                }
            }
            visits += walk.visits;
        }
        if faulty > REPORTED {
            report.push(format!("{} more faulty loot tables", faulty - REPORTED));
        }
        if unchecked > 0 {
            report.push(format!(
                "Loot tables not checked, the check's budget being used up: {unchecked}"
            ));
        }
        report
    }
}

/// The faulty tables the load names one by one.
const REPORTED: usize = 20;

/// What an older version's table says by keys that nothing reads. Vanilla drops them silently too.
const OLD_CONDITIONS: &str = "the old key `conditions` is not read, it is `condition` now";
const OLD_FUNCTIONS: &str = "the old key `functions` is not read, it is `modifier` now";
const UNTYPED_CONDITION: &str = "a condition has no `type`";
const UNTYPED_MODIFIER: &str = "a modifier has no `type`";
const UNTYPED_NUMBER: &str = "a number provider has no `type`, so it is 0";

type Check<T = ()> = Result<T, &'static str>;

/// The most nested steps of the walk: tables, entries, modifiers, conditions and number
/// providers, inline or referred to. The walk recurses, and this many fit a 2 MiB stack (the
/// server thread has 136 MiB).
const MAX_DEPTH: u32 = 512;
/// The most steps one walk takes. A tag is walked member by member each time it is named, so a
/// few small files could otherwise ask for any amount of work.
const MAX_VISITS: u32 = 1 << 18;
const TOO_DEEP: &str = "the loot resources nest too deeply";
const OVER_BUDGET: &str = "the check's budget is used up";

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Registry {
    Table,
    Modifier,
    Predicate,
}

struct Validation<'a> {
    data: &'a LootData,
    fishing: bool,
    visiting: HashSet<(Registry, String)>,
    /// What passed, with how many steps deep its walk went.
    completed: HashMap<(Registry, String), (Option<bool>, u32)>,
    /// What failed whatever met it, with the culprit: a resource many tables share is read once.
    failed: HashMap<(Registry, String), (&'static str, Option<String>)>,
    depth: u32,
    /// The deepest step since the resource being walked was entered.
    peak: u32,
    visits: u32,
    /// Every context parameter counts as present and no branch as dead: the check at load.
    any_context: bool,
    /// The missing or looping resource a failed walk met.
    culprit: Option<String>,
}

impl<'a> Validation<'a> {
    fn new(data: &'a LootData, fishing: bool) -> Self {
        Self {
            data,
            fishing,
            visiting: HashSet::new(),
            completed: HashMap::new(),
            failed: HashMap::new(),
            depth: 0,
            peak: 0,
            visits: 0,
            any_context: false,
            culprit: None,
        }
    }

    /// Every cycle of the recursion passes through here.
    fn step<T>(&mut self, walk: impl FnOnce(&mut Self) -> Check<T>) -> Check<T> {
        if self.depth == MAX_DEPTH {
            return Err(TOO_DEEP);
        }
        self.visit()?;
        self.depth += 1;
        self.peak = self.peak.max(self.depth);
        let result = walk(self);
        self.depth -= 1;
        result
    }

    fn visit(&mut self) -> Check {
        if self.visits == MAX_VISITS {
            return Err(OVER_BUDGET);
        }
        self.visits += 1;
        Ok(())
    }

    fn reference(&mut self, registry: Registry, id: &str) -> Check<Option<bool>> {
        // Counted before the memo: each member of a tag costs a visit.
        self.visit()?;
        let id = (registry, loot_id(id));
        if let Some(&(known, height)) = self.completed.get(&id) {
            // Met further in than where it passed, it may no longer fit.
            if self.depth + height > MAX_DEPTH {
                return Err(TOO_DEEP);
            }
            self.peak = self.peak.max(self.depth + height);
            return Ok(known);
        }
        if let Some((problem, culprit)) = self.failed.get(&id) {
            self.culprit.clone_from(culprit);
            return Err(*problem);
        }
        let data = self.data;
        let value = match registry {
            // Read and dropped again: the load walks every table, and keeping each one parsed
            // would undo their lazy storage.
            Registry::Table => data.tables.0.get(&id.1).map(LazyJson::read),
            Registry::Modifier => data.modifiers.get(&id.1).map(Cow::Borrowed),
            Registry::Predicate => data.predicates.get(&id.1).map(Cow::Borrowed),
        };
        let Some(value) = value else {
            self.culprit = Some(named(registry, &id.1));
            return Err("a referenced loot resource is missing");
        };
        if !self.visiting.insert(id.clone()) {
            self.culprit = Some(named(registry, &id.1));
            return Err("a loot resource refers to itself");
        }
        let outer = std::mem::replace(&mut self.peak, self.depth);
        let result = match registry {
            Registry::Table => self.table(&value).map(|()| None),
            Registry::Modifier => self.modifier(&value).map(|()| None),
            Registry::Predicate => self.condition(&value),
        };
        self.visiting.remove(&id);
        match result {
            Ok(known) => {
                self.completed.insert(id, (known, self.peak - self.depth));
            }
            // Met from elsewhere, these two may pass.
            Err(TOO_DEEP | OVER_BUDGET) => {}
            Err(problem) => {
                self.failed.insert(id, (problem, self.culprit.clone()));
            }
        }
        self.peak = self.peak.max(outer);
        result
    }

    /// At load, `value` has none of the keys that older versions gave tables, pools, entries
    /// and modifiers.
    fn current_keys(&self, value: &Value) -> Check {
        match value {
            _ if !self.any_context => Ok(()),
            _ if value.get("conditions").is_some() => Err(OLD_CONDITIONS),
            _ if value.get("functions").is_some() => Err(OLD_FUNCTIONS),
            _ => Ok(()),
        }
    }

    /// At load, an object that a `type` tells how to read has one.
    fn typed(&self, value: &Value, untyped: &'static str) -> Check {
        match value.is_object() && value.get("type").is_none() {
            true if self.any_context => Err(untyped),
            _ => Ok(()),
        }
    }

    fn table(&mut self, value: &Value) -> Check {
        self.step(|walk| walk.table_step(value))
    }

    fn table_step(&mut self, value: &Value) -> Check {
        if let Some(id) = value.as_str() {
            if let Some(tag) = id.strip_prefix('#') {
                for member in self.data.tag("loot_table", &loot_id(tag)) {
                    self.reference(Registry::Table, &member).map(drop)?;
                }
                return Ok(());
            }
            return self.reference(Registry::Table, id).map(drop);
        }
        if let Some(values) = value.as_array() {
            return values.iter().try_for_each(|table| self.table(table));
        }
        self.current_keys(value)?;
        for pool in values(&value["pools"]) {
            self.current_keys(pool)?;
            if self.condition(&pool["condition"])? != Some(false) {
                self.modifier(&pool["modifier"])?;
                self.provider(&pool["rolls"])?;
                self.provider(&pool["bonus_rolls"])?;
                for entry in values(&pool["entries"]) {
                    self.entry(entry)?;
                }
            }
        }
        self.modifier(&value["modifier"])
    }

    fn entry(&mut self, value: &Value) -> Check {
        self.step(|walk| walk.entry_step(value))
    }

    fn entry_step(&mut self, value: &Value) -> Check {
        let entry_kind = kind(value);
        if !entry_kind.is_empty() {
            self.current_keys(value)?;
        }
        let can_pass = self.condition(&value["condition"])? != Some(false);
        // UniformContainerBase validates its modifier even when its entry cannot expand.
        if can_pass
            || matches!(
                entry_kind,
                "item" | "empty" | "dynamic" | "loot_table" | "tag" | "slots"
            )
        {
            self.modifier(&value["modifier"])?;
        }
        match entry_kind {
            "loot_table" => self.table(&value["value"])?,
            "alternatives" | "group" | "sequence" => {
                for child in values(&value["children"]) {
                    self.entry(child)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn modifier(&mut self, value: &Value) -> Check {
        self.step(|walk| walk.modifier_step(value))
    }

    fn modifier_step(&mut self, value: &Value) -> Check {
        if let Some(id) = value.as_str() {
            if let Some(tag) = id.strip_prefix('#') {
                return self
                    .tag_members("item_modifier", tag)?
                    .iter()
                    .try_for_each(|member| self.reference(Registry::Modifier, member).map(drop));
            }
            return self.reference(Registry::Modifier, id).map(drop);
        }
        if let Some(values) = value.as_array() {
            let tag = |modifier: &Value| modifier.as_str().is_some_and(|id| id.starts_with('#'));
            if values.iter().any(tag) {
                return Err("a tag stands in a list of modifiers");
            }
            return values
                .iter()
                .try_for_each(|modifier| self.modifier(modifier));
        }
        self.typed(value, UNTYPED_MODIFIER)?;
        match kind(value) {
            // A mod's modifier may use these names for its own.
            "" => {}
            // Its `functions` are what it runs.
            "sequence" if value.get("conditions").is_none() => {}
            _ => self.current_keys(value)?,
        }
        if self.condition(&value["condition"])? == Some(false) {
            return Ok(());
        }
        match kind(value) {
            "enchanted_count_increase" if !self.any_context => {
                Err("attacking_entity is unavailable")
            }
            "enchanted_count_increase" => self.provider(&value["count"]),
            "copy_state" if !self.any_context => Err("block_state is unavailable"),
            "apply_bonus" if !self.fishing => Err("tool is unavailable"),
            "copy_name" | "copy_components" if !self.has_target(&value["source"]) => {
                Err("the modifier's source is unavailable")
            }
            "fill_player_head" | "set_name" | "set_lore" if !self.has_target(&value["entity"]) => {
                Err("the modifier's entity is unavailable")
            }
            "copy_custom_data" => {
                let source = &value["source"];
                let target = if kind(source) == "context" {
                    &source["target"]
                } else {
                    source
                };
                self.has_target(target)
                    .then_some(())
                    .ok_or("the source of custom data is unavailable")
            }
            "enchant_randomly" | "enchant_with_levels"
                if !self.any_context
                    && value["include_additional_cost_component"].as_bool() == Some(true) =>
            {
                Err("additional_cost_component_allowed is unavailable")
            }
            "enchant_with_levels" => self.provider(&value["levels"]),
            "set_enchantments" => match value["enchantments"].as_object() {
                Some(enchantments) => enchantments
                    .values()
                    .try_for_each(|level| self.provider(level)),
                None => Ok(()),
            },
            "set_custom_model_data" => {
                self.provider(&value["floats"]["values"])?;
                self.provider(&value["colors"]["values"])
            }
            "set_count" => self.provider(&value["count"]),
            "set_damage" => self.provider(&value["damage"]),
            "set_ominous_bottle_amplifier" => self.provider(&value["amplifier"]),
            "set_random_dyes" => self.provider(&value["number_of_dyes"]),
            "limit_count" => self.range(&value["limit"]),
            "set_attributes" => values(&value["modifiers"])
                .iter()
                .try_for_each(|modifier| self.provider(&modifier["amount"])),
            "set_stew_effect" => values(&value["effects"])
                .iter()
                .try_for_each(|effect| self.provider(&effect["duration"])),
            "modify_contents" => self.modifier(&value["modifier"]),
            "sequence" => self.modifier(&value["functions"]),
            "filtered" => {
                self.modifier(&value["on_pass"])?;
                self.modifier(&value["on_fail"])
            }
            "set_contents" => values(&value["entries"])
                .iter()
                .try_for_each(|entry| self.entry(entry)),
            _ => Ok(()),
        }
    }

    /// Only statically known conditions can hide unavailable parameters.
    /// `LootItemCondition.canPass` treats an unknown result as reachable.
    fn condition(&mut self, value: &Value) -> Check<Option<bool>> {
        let known = self.step(|walk| walk.condition_step(value))?;
        Ok(if self.any_context { None } else { known })
    }

    fn condition_step(&mut self, value: &Value) -> Check<Option<bool>> {
        if let Some(id) = value.as_str() {
            return self.reference(Registry::Predicate, id);
        }
        if let Some(terms) = value.as_array() {
            return combine(terms.iter().map(|term| self.condition(term)), false);
        }
        self.typed(value, UNTYPED_CONDITION)?;
        match kind(value) {
            "all_of" | "any_of" => self.condition_set(&value["terms"], kind(value) == "any_of"),
            "inverted" => Ok(self.condition(&value["term"])?.map(|matches| !matches)),
            "match_tool" if !self.fishing => Ok(Some(false)),
            "survives_explosion" => Ok(Some(true)),
            "damage_source_properties"
            | "killed_by_player"
            | "match_block"
            | "enchantment_active_check" => Ok(Some(false)),
            "entity_properties" | "entity_scores" if !self.has_target(&value["entity"]) => {
                Ok(Some(false))
            }
            "entity_scores" if self.any_context => {
                for score in value["scores"]
                    .as_object()
                    .into_iter()
                    .flat_map(|s| s.values())
                {
                    match score.get("type") {
                        Some(_) => self.provider(score)?,
                        None => self.range(score)?,
                    }
                }
                Ok(None)
            }
            "random_chance" if self.any_context => {
                self.provider(&value["chance"])?;
                Ok(None)
            }
            "int_value_check" | "float_value_check" => {
                self.provider(&value["value"])?;
                self.range(&value["test"])?;
                Ok(None)
            }
            "time_check" => {
                self.range(&value["value"])?;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    fn condition_set(&mut self, terms: &Value, any: bool) -> Check<Option<bool>> {
        if let Some(tag) = terms.as_str().and_then(|id| id.strip_prefix('#')) {
            let members = self.tag_members("predicate", tag)?;
            return combine(
                members
                    .iter()
                    .map(|member| self.reference(Registry::Predicate, member)),
                any,
            );
        }
        let terms = match terms {
            Value::Array(terms) => terms.as_slice(),
            Value::Null => &[],
            term => std::slice::from_ref(term),
        };
        combine(terms.iter().map(|term| self.condition(term)), any)
    }

    fn tag_members(&self, registry: &str, tag: &str) -> Check<Vec<String>> {
        let name = loot_id(tag);
        if self
            .data
            .tags
            .get(registry)
            .is_none_or(|tags| !tags.contains_key(&name))
        {
            return Err("a referenced loot tag is missing");
        }
        Ok(self.data.tag(registry, &name))
    }

    fn provider(&mut self, value: &Value) -> Check {
        self.step(|walk| walk.provider_step(value))
    }

    fn provider_step(&mut self, value: &Value) -> Check {
        self.typed(value, UNTYPED_NUMBER)?;
        let fields: &[&str] = match kind(value) {
            "enchantment_level" if !self.any_context => {
                return Err("enchantment_level is unavailable");
            }
            "score" => {
                if kind(&value["target"]) == "context"
                    && !self.has_target(&value["target"]["target"])
                {
                    return Err("the scoreboard target is unavailable");
                }
                &["fallback"]
            }
            "storage" => &["fallback"],
            "constant" if self.any_context => &["value"],
            "uniform" => &["min", "max"],
            "binomial" => &["n", "p"],
            "sub" | "div" | "mod" | "floor_div" | "floor_mod" => &["left", "right"],
            "pow" => &["base", "exponent"],
            "add" | "mul" | "avg" | "min" | "max" | "length" => &["inputs"],
            "abs" | "negate" | "ceil" | "floor" | "round" | "truncate" | "sin" | "cos" | "sqrt"
            | "from_int" | "from_float" => &["input"],
            "conditional" => {
                let condition = self.condition(&value["condition"])?;
                if condition != Some(false) {
                    self.provider(&value["on_true"])?;
                }
                if condition != Some(true) {
                    self.provider(&value["on_false"])?;
                }
                return Ok(());
            }
            "number_dispatcher" => {
                for case in values(&value["cases"]) {
                    let condition = self.condition(&case["condition"])?;
                    if condition != Some(false) {
                        self.provider(&case["value"])?;
                    }
                    if condition == Some(true) {
                        return Ok(());
                    }
                }
                &["default"]
            }
            "weighted_list" => {
                return values(&value["distribution"])
                    .iter()
                    .try_for_each(|entry| self.provider(&entry["data"]));
            }
            _ => &[],
        };
        if let Some(values) = value.as_array() {
            return values.iter().try_for_each(|value| self.provider(value));
        }
        for field in fields {
            self.provider(&value[field])?;
        }
        Ok(())
    }

    fn range(&mut self, value: &Value) -> Check {
        self.provider(&value["min"])?;
        self.provider(&value["max"])
    }

    fn has_target(&self, value: &Value) -> bool {
        if self.any_context {
            return true;
        }
        match value.as_str() {
            Some("tool") => self.fishing,
            None | Some("this") => true,
            Some(_) => false,
        }
    }
}

fn named(registry: Registry, id: &str) -> String {
    let kind = match registry {
        Registry::Table => "table",
        Registry::Modifier => "item modifier",
        Registry::Predicate => "predicate",
    };
    format!("{kind} {id}")
}

fn combine(terms: impl IntoIterator<Item = Check<Option<bool>>>, any: bool) -> Check<Option<bool>> {
    let mut state = Some(!any);
    for term in terms {
        match term? {
            Some(value) if value == any => state = Some(any),
            None if state != Some(any) => state = None,
            _ => {}
        }
    }
    Ok(state)
}

fn kind(value: &Value) -> &str {
    match value["type"].as_str().unwrap_or("").split_once(':') {
        Some(("" | "minecraft", name)) => name,
        Some(_) => "",
        None => value["type"].as_str().unwrap_or(""),
    }
}

fn values(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn command_validates_each_member_of_a_nested_loot_table_tag() {
        let root = std::env::temp_dir().join(format!("loot-command-tags-{}", std::process::id()));
        let data = root.join("data/minecraft");
        for (path, contents) in [
            ("loot_table/empty.json", r#"{"pools":[]}"#),
            (
                "loot_table/with_tool.json",
                r#"{"pools":[],"modifier":{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:ore_drops"}}"#,
            ),
            (
                "tags/loot_table/empty_only.json",
                r#"{"values":["minecraft:empty"]}"#,
            ),
            (
                "tags/loot_table/mixed.json",
                r#"{"values":["minecraft:empty","minecraft:with_tool"]}"#,
            ),
        ] {
            let file = data.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, contents).unwrap();
        }
        fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let loot = LootData::load(&root, &crate::loot::PackOverlay::NONE, &defaults).unwrap();
        fs::remove_dir_all(&root).unwrap();

        let nested = |value| json!({"pools": [{"rolls": 1, "entries": [{"type": "minecraft:loot_table", "value": value}]}]});
        assert!(loot.valid_command_loot_context(&nested("#minecraft:empty_only"), false));
        assert!(!loot.valid_command_loot_context(&nested("#minecraft:mixed"), false));
        assert!(loot.valid_command_loot_context(&nested("#minecraft:mixed"), true));
    }

    fn loot_with(name: &str, files: impl IntoIterator<Item = (String, Value)>) -> LootData {
        let root = std::env::temp_dir().join(format!("loot-command-{name}-{}", std::process::id()));
        for (path, contents) in files {
            let file = root.join("data/minecraft").join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, contents.to_string()).unwrap();
        }
        fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let loot = LootData::load(&root, &crate::loot::PackOverlay::NONE, &defaults).unwrap();
        fs::remove_dir_all(&root).unwrap();
        loot
    }

    #[test]
    fn each_member_of_a_modifier_tag_is_checked() {
        let tool = json!({"type": "minecraft:apply_bonus", "enchantment": "minecraft:fortune",
            "formula": "minecraft:ore_drops"});
        let naming = |id: &str| json!({"pools": [], "modifier": id});
        let files = [
            (
                "item_modifier/four.json",
                json!({"type": "minecraft:set_count", "count": 4}),
            ),
            ("item_modifier/tool.json", tool),
            (
                "tags/item_modifier/four.json",
                json!({"values": ["minecraft:four"]}),
            ),
            (
                "tags/item_modifier/tool.json",
                json!({"values": ["minecraft:tool"]}),
            ),
            ("loot_table/four.json", naming("#minecraft:four")),
            ("loot_table/tool.json", naming("#minecraft:tool")),
            ("loot_table/missing.json", naming("#minecraft:missing")),
        ];
        let loot = loot_with(
            "modifiers",
            files.map(|(path, value)| (path.to_owned(), value)),
        );
        let valid = |modifier: Value| {
            loot.valid_command_loot_context(&json!({"pools": [], "modifier": modifier}), false)
        };
        assert!(valid(json!("#minecraft:four")));
        assert!(!valid(json!("#minecraft:tool")));
        assert!(!valid(json!("#minecraft:missing")));
        assert!(!valid(json!(["#minecraft:four"])));
        assert_eq!(
            loot.faulty_table_report(),
            ["Faulty loot table minecraft:missing: a referenced loot tag is missing"]
        );
    }

    #[test]
    fn command_refuses_nested_entries_chained_past_the_depth_limit() {
        // Only 100 references, but each table nests 20 groups around its own.
        let files = (0..100).map(|i| {
            let next = format!("minecraft:{}", i + 1);
            let mut entry = json!({"type": "minecraft:loot_table", "value": next});
            for _ in 0..20 {
                entry = json!({"type": "minecraft:group", "children": [entry]});
            }
            let table = json!({"pools": [{"rolls": 1, "entries": [entry]}]});
            (format!("loot_table/{i}.json"), table)
        });
        let last = ("loot_table/100.json".to_owned(), json!({"pools": []}));
        let loot = loot_with("deep", files.chain([last]));

        // The test thread's stack is far smaller than the server thread's.
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let from = |first: u32| json!(format!("minecraft:{first}"));
                assert!(loot.valid_command_loot_context(&from(80), false));
                assert!(!loot.valid_command_loot_context(&from(0), false));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn command_refuses_a_tag_fanned_out_past_the_visit_limit() {
        let members: Vec<_> = (0..1000).map(|i| format!("minecraft:{i}")).collect();
        let tag = (
            "tags/loot_table/wide.json".to_owned(),
            json!({"values": members}),
        );
        let files = (0..1000).map(|i| (format!("loot_table/{i}.json"), json!({"pools": []})));
        let loot = loot_with("wide", files.chain([tag]));

        let naming_the_tag = |times| {
            let entry = json!({"type": "minecraft:loot_table", "value": "#minecraft:wide"});
            json!({"pools": [{"rolls": 1, "entries": vec![entry; times]}]})
        };
        assert!(loot.valid_command_loot_context(&naming_the_tag(10), false));
        assert!(!loot.valid_command_loot_context(&naming_the_tag(1000), false));
    }

    #[test]
    fn the_load_names_faulty_tables_up_to_a_limit() {
        let naming = |id: String| json!({"pools": [{"rolls": 1, "entries": [{"type": "minecraft:loot_table", "value": id}]}]});
        // Fine in some context, so nothing to report, though no chest could run it.
        let block = json!({"pools": [{"rolls": 1, "entries": [{
            "type": "minecraft:item", "name": "minecraft:stone",
            "modifier": {"type": "minecraft:copy_state", "block": "minecraft:stone"}}]}]});
        let files = [
            ("loot_table/block.json".to_owned(), block),
            (
                "loot_table/a_loop.json".to_owned(),
                naming("minecraft:a_loop".into()),
            ),
        ]
        .into_iter()
        .chain((10..35).map(|i| {
            (
                format!("loot_table/broken_{i}.json"),
                naming(format!("minecraft:gone_{i}")),
            )
        }));
        let report = loot_with("report", files).faulty_table_report();

        assert_eq!(report.len(), 21);
        assert_eq!(
            report[0],
            "Faulty loot table minecraft:a_loop: a loot resource refers to itself \
             (table minecraft:a_loop)"
        );
        assert_eq!(
            report[1],
            "Faulty loot table minecraft:broken_10: a referenced loot resource is missing \
             (table minecraft:gone_10)"
        );
        assert_eq!(report[20], "6 more faulty loot tables");
    }

    /// A table in an older version's format drops the wrong items or none, and the load says why.
    #[test]
    fn the_load_names_tables_in_an_older_format() {
        let pool = |pool: Value| json!({"pools": [pool]});
        let item = |key: &str, value: Value| {
            json!({"rolls": 1, "entries": [{
                "type": "minecraft:item", "name": "minecraft:dirt", key: value}]})
        };
        let survives = json!([{"condition": "minecraft:survives_explosion"}]);
        let count = json!({"min": 1, "max": 2});
        let files = [
            (
                "a_pool",
                pool(json!({"rolls": 1, "entries": [], "conditions": survives})),
            ),
            ("b_entry", pool(item("conditions", survives.clone()))),
            (
                "c_functions",
                pool(item(
                    "functions",
                    json!([{"function": "minecraft:set_count", "count": count}]),
                )),
            ),
            ("d_condition", pool(item("condition", survives))),
            (
                "e_modifier",
                pool(item(
                    "modifier",
                    json!({"function": "minecraft:set_count", "count": 2}),
                )),
            ),
            (
                "f_count",
                pool(item(
                    "modifier",
                    json!({"type": "minecraft:set_count", "count": count}),
                )),
            ),
            ("g_rolls", pool(json!({"rolls": count, "entries": []}))),
            (
                "ga_constant",
                pool(json!({"rolls": {"type": "minecraft:constant", "value": count}})),
            ),
            (
                "gb_looting",
                pool(item(
                    "modifier",
                    json!({"type": "minecraft:enchanted_count_increase", "count": count}),
                )),
            ),
            (
                "gc_sequence",
                pool(item(
                    "modifier",
                    json!({"type": "minecraft:sequence", "conditions": [], "functions": []}),
                )),
            ),
            (
                "gd_chance",
                pool(item(
                    "condition",
                    json!({"type": "minecraft:random_chance", "chance": count}),
                )),
            ),
            (
                "ge_scores",
                pool(item(
                    "condition",
                    json!({"type": "minecraft:entity_scores", "entity": "this",
                        "scores": {"fine": {"min": 1, "max": 2}, "old": {"min": count}}}),
                )),
            ),
            (
                "h_current",
                pool(item(
                    "modifier",
                    json!([{"type": "minecraft:sequence", "functions": [{
                        "type": "minecraft:set_count",
                        "condition": {"type": "minecraft:survives_explosion"},
                        "count": {"type": "minecraft:uniform", "min": 1, "max": 2}}]}]),
                )),
            ),
            (
                "i_modded",
                pool(item(
                    "modifier",
                    json!({"type": "demo:own", "conditions": [], "functions": []}),
                )),
            ),
        ]
        .map(|(name, table)| (format!("loot_table/{name}.json"), table));
        let loot = loot_with("old-format", files);

        let faulty =
            |name: &str, problem: &str| format!("Faulty loot table minecraft:{name}: {problem}");
        assert_eq!(
            loot.faulty_table_report(),
            [
                faulty("a_pool", OLD_CONDITIONS),
                faulty("b_entry", OLD_CONDITIONS),
                faulty("c_functions", OLD_FUNCTIONS),
                faulty("d_condition", UNTYPED_CONDITION),
                faulty("e_modifier", UNTYPED_MODIFIER),
                faulty("f_count", UNTYPED_NUMBER),
                faulty("g_rolls", UNTYPED_NUMBER),
                faulty("ga_constant", UNTYPED_NUMBER),
                faulty("gb_looting", UNTYPED_NUMBER),
                faulty("gc_sequence", OLD_CONDITIONS),
                faulty("gd_chance", UNTYPED_NUMBER),
                faulty("ge_scores", UNTYPED_NUMBER),
            ]
        );
        // The loot command still takes them, as vanilla's does.
        assert!(loot.valid_command_loot_context(&json!("minecraft:b_entry"), false));
    }

    #[test]
    fn the_load_checks_a_shared_table_once_and_sets_the_budget_apart() {
        let naming = |id: &str| json!({"type": "minecraft:loot_table", "value": id});
        let table = |entries: Vec<Value>| json!({"pools": [{"rolls": 1, "entries": entries}]});
        // 1,100 valid tables that all use one of 1,000 entries.
        let item = json!({"type": "minecraft:item", "name": "minecraft:stone"});
        let shared = ("loot_table/shared.json".to_owned(), table(vec![item; 1000]));
        let users = (0..1100).map(|i| {
            let user = table(vec![naming("minecraft:shared")]);
            (format!("loot_table/user_{i}.json"), user)
        });
        let loot = loot_with("shared", users.chain([shared]));
        assert_eq!(loot.faulty_table_report(), Vec::<String>::new());

        // One table that names a tag of 1,000 tables 1,000 times: too much work, not a fault.
        let members: Vec<_> = (0..1000).map(|i| format!("minecraft:{i}")).collect();
        let tag = (
            "tags/loot_table/wide.json".to_owned(),
            json!({"values": members}),
        );
        let files = (0..1000).map(|i| (format!("loot_table/{i}.json"), json!({"pools": []})));
        let fan = table(vec![naming("#minecraft:wide"); 1000]);
        let fan = ("loot_table/fan.json".to_owned(), fan);
        let loot = loot_with("fan", files.chain([tag, fan]));
        assert_eq!(
            loot.faulty_table_report(),
            ["Loot tables not checked, the check's budget being used up: 1"]
        );
    }

    #[test]
    fn the_load_walks_a_shared_broken_table_once() {
        let naming = |id: &str| json!({"type": "minecraft:loot_table", "value": id});
        let table = |entries: Vec<Value>| json!({"pools": [{"rolls": 1, "entries": entries}]});
        // 1,100 tables that use one of 1,000 entries, the last of them naming nothing.
        let item = json!({"type": "minecraft:item", "name": "minecraft:stone"});
        let mut entries = vec![item; 1000];
        entries.push(naming("minecraft:gone"));
        let shared = ("loot_table/shared.json".to_owned(), table(entries));
        let users = (0..1100).map(|i| {
            let user = table(vec![naming("minecraft:shared")]);
            (format!("loot_table/user_{i:04}.json"), user)
        });
        let report = loot_with("broken-shared", users.chain([shared])).faulty_table_report();
        // Every one is checked, and each names what is missing.
        assert_eq!(report.len(), REPORTED + 1, "{report:?}");
        assert_eq!(report[REPORTED], "1081 more faulty loot tables");
        assert!(
            report
                .iter()
                .take(REPORTED)
                .all(|line| line.contains("gone")),
            "{report:?}"
        );
    }

    #[test]
    fn the_load_reports_a_deep_chain_whatever_was_checked_before_it() {
        // Sorted from the end of the chain: each table finds the next one already checked.
        let files = (0..400).map(|i| {
            let entries = match i {
                0 => json!([]),
                _ => json!([{"type": "minecraft:loot_table", "value": format!("minecraft:{:03}", i - 1)}]),
            };
            let table = json!({"pools": [{"rolls": 1, "entries": entries}]});
            (format!("loot_table/{i:03}.json"), table)
        });
        let report = loot_with("deep-report", files).faulty_table_report();
        assert!(report[0].contains("nest too deeply"), "{report:?}");
    }
}
