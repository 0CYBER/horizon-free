//! Holder fields from the 26.3 loot/number/advancement codecs. Unknown JSON fields are not codecs.
use super::{Registries, Registry, parse_identifier};
use serde_json::Value;

pub(super) fn kind(name: &str) -> &str {
    name.strip_prefix("minecraft:")
        .or_else(|| name.strip_prefix(':'))
        .unwrap_or(name)
}

fn loot_extension(registry: &str, id: &str) -> bool {
    if id.starts_with("minecraft:") {
        return false;
    }
    match registry {
        "minecraft:loot_condition_type" => {
            matches!(
                id,
                "neoforge:loot_table_id" | "neoforge:can_item_perform_ability"
            ) || mod_api::__private::listened(mod_api::HookId::LootCondition)
        }
        "minecraft:loot_function_type" => {
            mod_api::__private::listened(mod_api::HookId::LootFunction)
        }
        _ => false,
    }
}

fn value_kind(value: &Value) -> &str {
    value
        .get("type")
        .and_then(Value::as_str)
        .map(kind)
        .unwrap_or("")
}

/// A field can refer to a registry holder or require a parameter from the
/// caller. Both are meaningful only after the entire entry decodes.
pub(super) enum Reference {
    Holder(super::Reference),
    Origin(String),
}

pub(super) fn references<'a>(
    value: &Value,
    registry: Registry,
    visitor: &'a mut Fields,
) -> Result<std::vec::Drain<'a, Reference>, Vec<String>> {
    visitor.follow = true;
    visitor.value(value, registry, "");
    if visitor.errors.is_empty() {
        Ok(visitor.references.drain(..))
    } else {
        visitor.references.clear();
        Err(std::mem::take(&mut visitor.errors))
    }
}

/// One visitor per candidate, owning the checked slot-source registries
/// and reusing its reference buffer across entries.
#[derive(Default)]
pub(super) struct Fields {
    registries: Option<Registries>,
    references: Vec<Reference>,
    errors: Vec<String>,
    follow: bool,
}

impl Fields {
    pub(super) fn new(registries: Registries) -> Self {
        Self {
            registries: Some(registries),
            ..Self::default()
        }
    }

    fn registered(&mut self, value: &Value, key: &str, registry: &str, path: &str) -> bool {
        let Some(name) = value.get(key).and_then(Value::as_str) else {
            self.errors
                .push(format!("{path}: No key {key} in {registry} {value}"));
            return false;
        };
        let Some(id) = parse_identifier(name) else {
            self.errors
                .push(format!("{path}.{key}: Invalid identifier {name}"));
            return false;
        };
        if let Some(registries) = &self.registries {
            let ids = registries.ids(registry);
            // Content packs append items in protocol order, not name order.
            // Loot hooks dispatch non-vanilla types at roll time.
            if !ids.is_empty() && !ids.contains(&id) && !loot_extension(registry, &id) {
                self.errors
                    .push(format!("{path}.{key}: Unknown {registry} {id}"));
                return false;
            }
        }
        true
    }

    fn require(&mut self, value: &Value, path: &str, keys: &[&str]) {
        for key in keys {
            if value.get(*key).is_none_or(Value::is_null) {
                self.errors.push(format!("{path}: No key {key} in {value}"));
            }
        }
    }

    fn holder(&mut self, value: &Value, registry: Registry, path: &str) {
        match value {
            Value::String(name) => self.references.push(Reference::Holder(super::Reference {
                registry,
                name: name.clone(),
                path: path.to_owned(),
                tag: false,
                follow: self.follow,
            })),
            Value::Array(_) if matches!(registry, Registry::Modifier | Registry::Slots) => {
                let field = if registry == Registry::Modifier {
                    "functions"
                } else {
                    "terms"
                };
                self.set(value, registry, &format!("{path}.{field}"));
            }
            _ => self.value(value, registry, path),
        }
    }

    fn field(&mut self, value: &Value, field: &str, registry: Registry, path: &str) {
        let Some(child) = value.get(field) else {
            return;
        };
        let path = format!("{path}.{field}");
        // `LootItemFunctions.DIRECT_CODEC` also reads `SequenceFunction.INLINE_CODEC`, and
        // `SlotSources.DIRECT_CODEC` a group's: a tag where one modifier or source goes.
        let inline = match registry {
            Registry::Modifier => Some("functions"),
            Registry::Slots => Some("terms"),
            _ => None,
        };
        if let Some(list) = inline
            && child.as_str().is_some_and(|s| s.starts_with('#'))
        {
            self.set(child, registry, &format!("{path}.{list}"));
        } else {
            self.holder(child, registry, &path);
        }
    }

    /// Some codecs bind a holder that their `validate` method never visits. This also applies
    /// to references inside an inline value at that position, not just a named outer holder.
    fn bind_field(&mut self, value: &Value, field: &str, registry: Registry, path: &str) {
        let previous = self.follow;
        self.follow = false;
        self.field(value, field, registry, path);
        self.follow = previous;
    }

    fn set(&mut self, value: &Value, registry: Registry, path: &str) {
        match value {
            Value::String(name) if name.starts_with('#') => {
                self.references.push(Reference::Holder(super::Reference {
                    registry,
                    name: name[1..].to_owned(),
                    path: path.to_owned(),
                    tag: true,
                    follow: self.follow,
                }))
            }
            Value::Array(values) => {
                for (index, child) in values.iter().enumerate() {
                    self.holder(child, registry, &format!("{path}[{index}]"));
                }
            }
            Value::Null => {}
            child => self.holder(child, registry, &format!("{path}[0]")),
        }
    }

    fn value(&mut self, value: &Value, registry: Registry, path: &str) {
        // `RegistryDataLoader.RELOADABLE_REGISTRIES` uses the typed
        // modifier/slot codecs, not the holder codecs' inline list shortcut.
        let dispatch = match registry {
            Registry::Predicate => Some("minecraft:loot_condition_type"),
            Registry::Modifier => Some("minecraft:loot_function_type"),
            Registry::Slots => Some("minecraft:slot_source_type"),
            Registry::Int | Registry::Float if value.is_number() => return,
            Registry::Int => Some("minecraft:context_int_provider_type"),
            Registry::Float => Some("minecraft:context_float_provider_type"),
            Registry::Table | Registry::Advancement => None,
        };
        if let Some(dispatch) = dispatch
            && !self.registered(value, "type", dispatch, path)
        {
            return;
        }
        if !value.is_object() {
            self.errors.push(format!(
                "{path}: expected {} object, got {value}",
                registry.directory()
            ));
            return;
        }
        match registry {
            Registry::Predicate => self.condition(value, path),
            Registry::Modifier => self.modifier(value, path),
            Registry::Table => self.table(value, path),
            Registry::Float | Registry::Int => self.number(value, registry, path),
            Registry::Slots => match value_kind(value) {
                "group" => self.set(&value["terms"], Registry::Slots, &format!("{path}.terms")),
                "filtered" | "limit_slots" | "contents" => {
                    self.field(value, "slot_source", Registry::Slots, path)
                }
                _ => {}
            },
            Registry::Advancement => self.advancement(value, path),
        }
    }

    fn condition(&mut self, value: &Value, path: &str) {
        let kind = value_kind(value);
        let required: &[&str] = match kind {
            "all_of" | "any_of" => &["terms"],
            "inverted" => &["term"],
            "random_chance" => &["chance"],
            "int_value_check" | "float_value_check" => &["test"],
            "time_check" => &["value", "clock"],
            "entity_scores" => &["entity", "scores"],
            "entity_properties" => &["entity"],
            "table_bonus" => &["enchantment", "chances"],
            "random_chance_with_enchanted_bonus" => {
                &["enchantment", "enchanted_chance", "unenchanted_chance"]
            }
            "environment_attribute_check" => &["attribute", "value"],
            "enchantment_active_check" => &["active"],
            "killed_by_player"
            | "match_block"
            | "match_tool"
            | "survives_explosion"
            | "damage_source_properties"
            | "location_check"
            | "weather_check" => &[],
            // A mod can supply its own type. Without registry data, still enforce
            // `LootItemConditionTypes` for the default namespace.
            _ if kind.contains(':') => return,
            _ => {
                self.errors.push(format!(
                    "{path}.type: Unknown minecraft:loot_condition_type minecraft:{kind}"
                ));
                return;
            }
        };
        self.require(value, path, required);
        match kind {
            "environment_attribute_check" => self.environment_check(value, path),
            "enchantment_active_check" => {
                let active = &value["active"];
                if !active.is_null() && !active.is_boolean() {
                    self.errors
                        .push(format!("{path}.active: Not a boolean: {active}"));
                }
            }
            "all_of" | "any_of" => self.set(
                &value["terms"],
                Registry::Predicate,
                &format!("{path}.terms"),
            ),
            "inverted" => self.field(value, "term", Registry::Predicate, path),
            "random_chance" => self.bind_field(value, "chance", Registry::Float, path),
            "int_value_check" | "float_value_check" => {
                let registry = if kind == "int_value_check" {
                    Registry::Int
                } else {
                    Registry::Float
                };
                self.field(value, "value", registry, path);
                self.range(&value["test"], registry, &format!("{path}.range"));
            }
            "time_check" => self.range(&value["value"], Registry::Int, &format!("{path}.value")),
            "entity_scores" => {
                if let Some(scores) = value["scores"].as_object() {
                    for (name, range) in scores {
                        self.range(range, Registry::Int, &format!("{path}.scores[{name}]"));
                    }
                }
            }
            _ => {}
        }
    }

    /// `EnvironmentAttributeCheck.createCodec` decodes the expected value with
    /// the selected attribute's value codec, without map-entry modifiers.
    fn environment_check(&mut self, value: &Value, path: &str) {
        let name = &value["attribute"];
        if name.is_null() || value["value"].is_null() {
            return;
        }
        let Some(id) = name.as_str().and_then(parse_identifier) else {
            self.errors
                .push(format!("{path}.attribute: Invalid identifier {name}"));
            return;
        };
        let Some(attribute) = horizon_world::environment_attributes::attribute(&id) else {
            self.errors.push(format!(
                "{path}.attribute: Unknown minecraft:environment_attribute {id}"
            ));
            return;
        };
        if let Err(error) = attribute.value(&value["value"]) {
            self.errors.push(format!("{path}.value: {error}"));
        }
    }

    fn range(&mut self, value: &Value, registry: Registry, path: &str) {
        if value.is_string() || value.get("type").is_some() {
            self.holder(value, registry, path);
        } else {
            self.field(value, "min", registry, path);
            self.field(value, "max", registry, path);
        }
    }

    fn modifier(&mut self, value: &Value, path: &str) {
        let required: &[&str] = match value_kind(value) {
            "sequence" => &["functions"],
            "set_count" => &["count"],
            "set_item" => &["item"],
            "set_components" => &["components"],
            "set_damage" => &["damage"],
            "set_attributes" => &["modifiers"],
            "set_custom_data" => &["tag"],
            "enchant_with_levels" => &["levels"],
            "enchanted_count_increase" => &["enchantment", "count"],
            "limit_count" => &["limit"],
            "filtered" => &["item_filter"],
            "modify_contents" => &["component", "modifier"],
            "set_contents" => &["component", "entries"],
            "set_loot_table" => &["loot_table_id"],
            "set_ominous_bottle_amplifier" => &["amplifier"],
            "set_random_dyes" => &["number_of_dyes"],
            _ => &[],
        };
        self.require(value, path, required);
        self.field(value, "condition", Registry::Predicate, path);
        match value_kind(value) {
            "sequence" => self.set(
                &value["functions"],
                Registry::Modifier,
                &format!("{path}.functions"),
            ),
            "filtered" => {
                self.field(value, "on_pass", Registry::Modifier, path);
                self.field(value, "on_fail", Registry::Modifier, path);
            }
            "modify_contents" => self.field(value, "modifier", Registry::Modifier, path),
            "set_contents" => self.entries(&value["entries"], &format!("{path}.entries")),
            "set_loot_table" => {
                if let Some(name) = value["loot_table_id"].as_str() {
                    self.references.push(Reference::Holder(super::Reference {
                        registry: Registry::Table,
                        name: name.to_owned(),
                        path: format!("{path}.loot_table_id"),
                        tag: false,
                        follow: false,
                    }));
                }
            }
            "set_count" => self.field(value, "count", Registry::Int, path),
            "enchant_with_levels" => self.field(value, "levels", Registry::Int, path),
            "set_ominous_bottle_amplifier" => self.field(value, "amplifier", Registry::Int, path),
            "set_random_dyes" => self.bind_field(value, "number_of_dyes", Registry::Int, path),
            "enchanted_count_increase" => self.field(value, "count", Registry::Float, path),
            "set_damage" => self.field(value, "damage", Registry::Float, path),
            "limit_count" => self.range(&value["limit"], Registry::Int, &format!("{path}.limit")),
            "set_enchantments" => {
                if let Some(entries) = value["enchantments"].as_object() {
                    for (id, provider) in entries {
                        self.holder(
                            provider,
                            Registry::Int,
                            &format!("{path}.enchantments[{id}]"),
                        );
                    }
                }
            }
            "set_attributes" | "set_stew_effect" => {
                let (field, provider, registry) = if value_kind(value) == "set_attributes" {
                    ("modifiers", "amount", Registry::Float)
                } else {
                    ("effects", "duration", Registry::Int)
                };
                if let Some(entries) = value[field].as_array() {
                    for (index, entry) in entries.iter().enumerate() {
                        self.field(
                            entry,
                            provider,
                            registry,
                            &format!("{path}.{field}[{index}]"),
                        );
                    }
                }
            }
            "set_custom_model_data" => {
                for (field, registry) in [("floats", Registry::Float), ("colors", Registry::Int)] {
                    if let Some(entries) = value[field]["values"].as_array() {
                        for (index, entry) in entries.iter().enumerate() {
                            // COLOR_PROVIDER_CODEC also accepts a literal RGB vector.
                            if field == "colors"
                                && let Some(rgb) = entry.as_array()
                                && rgb.len() == 3
                                && rgb.iter().all(Value::is_number)
                            {
                                continue;
                            }
                            self.holder(
                                entry,
                                registry,
                                &format!("{path}.{field}.values[{index}]"),
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn table(&mut self, value: &Value, path: &str) {
        // LootTable's optional context `type` is lenient. Its pools are not.
        if value.get("pools").is_some_and(|pools| !pools.is_array()) {
            self.errors.push(format!("{path}.pools: expected a list"));
        }
        self.field(value, "modifier", Registry::Modifier, path);
        if let Some(pools) = value["pools"].as_array() {
            for (index, pool) in pools.iter().enumerate() {
                let here = format!("{path}.pools[{index}]");
                self.require(pool, &here, &["rolls"]);
                self.field(pool, "condition", Registry::Predicate, &here);
                self.field(pool, "modifier", Registry::Modifier, &here);
                self.field(pool, "rolls", Registry::Int, &here);
                self.field(pool, "bonus_rolls", Registry::Float, &here);
                self.entries(&pool["entries"], &format!("{here}.entries"));
            }
        }
    }

    fn entries(&mut self, values: &Value, path: &str) {
        let Some(entries) = values.as_array() else {
            self.errors.push(format!("{path}: expected a list"));
            return;
        };
        for (index, entry) in entries.iter().enumerate() {
            let here = format!("{path}[{index}]");
            if !self.registered(entry, "type", "minecraft:loot_pool_entry_type", &here) {
                continue;
            }
            match value_kind(entry) {
                "item" => {
                    self.registered(entry, "name", "minecraft:item", &here);
                }
                "dynamic" => self.require(entry, &here, &["name"]),
                "loot_table" => self.require(entry, &here, &["value"]),
                "slots" => self.require(entry, &here, &["slot_source"]),
                "tag" => self.require(entry, &here, &["items"]),
                _ => {}
            }
            self.field(entry, "condition", Registry::Predicate, &here);
            self.field(entry, "modifier", Registry::Modifier, &here);
            match value_kind(entry) {
                "loot_table" => {
                    self.set(&entry["value"], Registry::Table, &format!("{here}.value"))
                }
                "slots" => self.field(entry, "slot_source", Registry::Slots, &here),
                "alternatives" | "sequence" | "group" => {
                    self.entries(&entry["children"], &format!("{here}.children"))
                }
                _ => {}
            }
        }
    }

    fn number(&mut self, value: &Value, registry: Registry, path: &str) {
        if let Some(registries) = &self.registries {
            let name = if registry == Registry::Int {
                "minecraft:context_int_provider"
            } else {
                "minecraft:context_float_provider"
            };
            if let Err(error) = horizon_client::command::codec::decode(
                name,
                &horizon_client::lan::data::json_to_nbt(value),
                registries,
            ) {
                self.errors.push(format!("{path}: {error}"));
                return;
            }
        }
        match value_kind(value) {
            // `EnvironmentAttributeProvider.getRequiredParams`. A bind-only
            // field such as random_chance.chance never calls validate.
            "environment_attribute" if self.follow => {
                if value["attribute"]
                    .as_str()
                    .and_then(|id| {
                        horizon_world::loot::number_math::number_attribute(id, false).ok()
                    })
                    .is_some_and(|a| a.positional())
                {
                    self.references.push(Reference::Origin(path.to_owned()));
                }
            }
            "conditional" => {
                self.field(value, "condition", Registry::Predicate, path);
                self.field(value, "on_true", registry, path);
                self.field(value, "on_false", registry, path);
            }
            "number_dispatcher" => {
                if let Some(cases) = value["cases"].as_array() {
                    for (index, case) in cases.iter().enumerate() {
                        let here = format!("{path}.cases[{index}]");
                        self.field(case, "condition", Registry::Predicate, &here);
                        self.field(case, "value", registry, &here);
                    }
                }
                self.field(value, "default", registry, path);
            }
            "avg" | "min" | "max" | "add" | "mul" | "length" => {
                self.set(&value["inputs"], registry, &format!("{path}.inputs"));
            }
            "sub" | "div" | "mod" | "floor_div" | "floor_mod" => {
                self.field(value, "left", registry, path);
                self.field(value, "right", registry, path);
            }
            "pow" => {
                self.field(value, "base", registry, path);
                self.field(value, "exponent", registry, path);
            }
            "abs" | "ceil" | "floor" | "negate" | "round" | "truncate" | "cos" | "sin" | "sqrt" => {
                self.field(value, "input", registry, path);
            }
            "from_int" => self.field(value, "input", Registry::Int, path),
            "from_float" => self.field(value, "input", Registry::Float, path),
            "uniform" => {
                self.field(value, "min", registry, path);
                self.field(value, "max", registry, path);
            }
            "binomial" => {
                self.field(value, "n", Registry::Int, path);
                self.field(value, "p", Registry::Float, path);
            }
            "storage" | "score" => self.field(value, "fallback", registry, path),
            "weighted_list" => {
                if let Some(entries) = value["distribution"].as_array() {
                    for (index, entry) in entries.iter().enumerate() {
                        self.field(
                            entry,
                            "data",
                            registry,
                            &format!("{path}.distribution[{index}]"),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn advancement(&mut self, value: &Value, path: &str) {
        let Some(criteria) = value["criteria"]
            .as_object()
            .filter(|criteria| !criteria.is_empty())
        else {
            self.errors
                .push(format!("{path}: advancement requires non-empty criteria"));
            return;
        };
        if let Some(requirements) = value.get("requirements") {
            let mut required = std::collections::BTreeSet::new();
            let valid = requirements.as_array().is_some_and(|groups| {
                groups.iter().all(|group| {
                    group.as_array().is_some_and(|members| {
                        members.iter().all(|id| {
                            id.as_str().is_some_and(|id| {
                                required.insert(id);
                                criteria.contains_key(id)
                            })
                        })
                    })
                })
            });
            if !valid || required.len() != criteria.len() {
                self.errors.push(format!(
                    "{path}.requirements: must name exactly the advancement criteria"
                ));
            }
        }
        for (name, criterion) in criteria {
            if !self.registered(
                criterion,
                "trigger",
                "minecraft:trigger_type",
                &format!("{path}.criteria[{name}]"),
            ) {
                continue;
            }
            let conditions = &criterion["conditions"];
            let here = format!("{path}.criteria[{name}].conditions");
            let trigger = criterion["trigger"].as_str().map(kind).unwrap_or("");
            if trigger == "impossible" {
                continue;
            }
            self.field(conditions, "player", Registry::Predicate, &here);
            let fields: &[&str] = match trigger {
                "bred_animals" => &["parent", "partner", "child"],
                "cured_zombie_villager" => &["zombie", "villager"],
                "effects_changed" => &["source"],
                "fall_after_explosion" => &["cause"],
                "lightning_strike" => &["lightning", "bystander"],
                "target_hit" => &["projectile"],
                "villager_trade" => &["villager"],
                "fishing_rod_hooked"
                | "player_killed_entity"
                | "entity_killed_player"
                | "kill_mob_near_sculk_catalyst"
                | "thrown_item_picked_up_by_entity"
                | "thrown_item_picked_up_by_player"
                | "player_hurt_entity"
                | "player_interacted_with_entity"
                | "player_sheared_equipment"
                | "summoned_entity"
                | "tame_animal" => &["entity"],
                "any_block_use"
                | "default_block_use"
                | "item_used_on_block"
                | "placed_block"
                | "allay_drop_item_on_block" => &["location"],
                _ => &[],
            };
            for field in fields {
                self.field(conditions, field, Registry::Predicate, &here);
            }
            if matches!(trigger, "channeled_lightning" | "killed_by_arrow")
                && let Some(victims) = conditions["victims"].as_array()
            {
                for (index, victim) in victims.iter().enumerate() {
                    self.holder(
                        victim,
                        Registry::Predicate,
                        &format!("{here}.victims[{index}]"),
                    );
                }
            }
        }
    }
}
