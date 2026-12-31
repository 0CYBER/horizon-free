use super::{EffectContext, Enchantments, apply_value_effect, level_value, loader::string_list};
use crate::items::{ItemStack, Items};
use horizon_core::random::{LegacyRandom, RandomSource};
use serde_json::Value;
use std::sync::Arc;

impl Enchantments {
    /// The longest `minecraft:ignite` the attacker's `minecraft:post_attack`
    /// effects (Fire Aspect) set on the victim, in seconds: the effects whose
    /// requirements hold for `ctx` (0 when none).
    pub fn ignite_seconds(
        &self,
        enchants: &[(Arc<str>, u32)],
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
    ) -> f32 {
        let mut seconds = 0.0f32;
        for (id, level) in enchants {
            let Some(def) = self.get(id) else { continue };
            for effect in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let e = &effect["effect"];
                let is_ignite = matches!(e["type"].as_str(), Some("minecraft:ignite" | "ignite"));
                let mut scoped = *ctx;
                scoped.enchantment_level = *level;
                if !is_ignite
                    || effect["enchanted"] != "attacker"
                    || effect["affected"] != "victim"
                    || !effect
                        .get("requirements")
                        .is_none_or(|r| self.condition(r, *level, &scoped, random))
                {
                    continue;
                }
                seconds = seconds.max(level_value(&e["duration"], *level));
            }
        }
        seconds
    }
    // ---- Effect components ----

    /// Run `component` value effects of every enchantment on `stack` over `value`.
    pub fn modify_value(
        &self,
        stack: Option<&ItemStack>,
        component: &str,
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
        value: f32,
    ) -> f32 {
        let Some(stack) = stack else { return value };
        let mut value = value;
        for (id, level) in stack.all_enchantments().iter() {
            value = self.modify_value_with(id, *level, component, ctx, random, value);
        }
        value
    }
    pub fn modify_value_with(
        &self,
        id: &str,
        level: u32,
        component: &str,
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
        value: f32,
    ) -> f32 {
        let Some(e) = self.get(id) else { return value };
        self.apply_filtered_value(&e.effects[component], level, ctx, (random, None), value)
    }

    /// [`Self::modify_value`] with nobody to ask about: an effect whose requirements read a
    /// victim, an attacker, a damage source or a place is left out, also under an `inverted`,
    /// which would pass for the missing one.
    pub fn modify_value_without_target(
        &self,
        stack: &ItemStack,
        component: &str,
        random: &mut LegacyRandom,
        mut value: f32,
    ) -> f32 {
        for (id, level) in stack.all_enchantments().iter() {
            let Some(effects) = self.get(id).and_then(|e| e.effects[component].as_array()) else {
                continue;
            };
            let alone = effects.iter().filter(|e| !asks_context(&e["requirements"]));
            let alone = Value::Array(alone.cloned().collect());
            let ctx = EffectContext::default();
            value = self.apply_filtered_value(&alone, *level, &ctx, (random, None), value);
        }
        value
    }

    /// `Enchantment.modifyEntityFilteredValue`: requirements use the loot
    /// context's level random and the value effect uses the entity's random.
    pub fn modify_entity_value(
        &self,
        stack: &ItemStack,
        component: &str,
        ctx: &EffectContext<'_>,
        level_random: &mut horizon_core::random::LevelRandom,
        entity_random: &mut horizon_core::random::EntityRandom,
        mut value: f32,
    ) -> f32 {
        for (id, level) in stack.all_enchantments().iter() {
            value = self.modify_entity_value_with(
                id,
                *level,
                component,
                ctx,
                level_random,
                entity_random,
                value,
            );
        }
        value
    }
    /// [`Self::modify_entity_value`] of one enchantment at `level`.
    pub fn modify_entity_value_with(
        &self,
        id: &str,
        level: u32,
        component: &str,
        ctx: &EffectContext<'_>,
        level_random: &mut horizon_core::random::LevelRandom,
        entity_random: &mut horizon_core::random::EntityRandom,
        value: f32,
    ) -> f32 {
        let Some(e) = self.get(id) else { return value };
        self.apply_filtered_value(
            &e.effects[component],
            level,
            ctx,
            (entity_random, Some(level_random)),
            value,
        )
    }

    fn apply_filtered_value(
        &self,
        effects: &Value,
        level: u32,
        ctx: &EffectContext<'_>,
        (random, mut requirement_random): (&mut LegacyRandom, Option<&mut LegacyRandom>),
        mut value: f32,
    ) -> f32 {
        for effect in effects.as_array().into_iter().flatten() {
            // Each effect is evaluated with its own enchantment's level as
            // `ENCHANTMENT_LEVEL`, as vanilla builds the loot context.
            let mut scoped = *ctx;
            scoped.enchantment_level = level;
            if let Some(req) = effect.get("requirements")
                && !self.condition(
                    req,
                    level,
                    &scoped,
                    requirement_random.as_deref_mut().unwrap_or(&mut *random),
                )
            {
                continue;
            }
            value = apply_value_effect(&effect["effect"], level as i32, random, value);
        }
        value
    }
    /// `Enchantment.modifyUnfilteredValue`: the component itself is a value
    /// effect, with no requirements or loot context.
    pub fn modify_unfiltered_value(
        &self,
        stack: &ItemStack,
        component: &str,
        random: &mut horizon_core::random::EntityRandom,
        mut value: f32,
    ) -> f32 {
        for (id, level) in stack.all_enchantments().iter() {
            if let Some(effect) = self.get(id).and_then(|e| e.effects.get(component)) {
                value = apply_value_effect(effect, *level as i32, random, value);
            }
        }
        value
    }

    /// Bounds of [`Self::modify_unfiltered_value`] over every random draw of the
    /// component's effects: equal for deterministic effects, and widened where a
    /// `remove_binomial` can change the value. Reads no random stream.
    pub fn modify_unfiltered_value_bounds(
        &self,
        stack: &ItemStack,
        component: &str,
        value: f32,
    ) -> (f32, f32) {
        let (mut lo, mut hi) = (value, value);
        for (id, level) in stack.all_enchantments().iter() {
            if let Some(effect) = self.get(id).and_then(|e| e.effects.get(component)) {
                (lo, hi) = value_effect_bounds(effect, *level, (lo, hi));
            }
        }
        (lo, hi)
    }

    /// `EnchantmentHelper.pickHighestLevel`: choose the highest-level
    /// enchantment providing the component, then clamp the level to its list.
    /// The lookup reads the stack's own enchantment component.
    pub fn pick_highest_level(&self, stack: &ItemStack, component: &str) -> Option<&Value> {
        let mut highest = None;
        for (id, level) in stack.enchantments() {
            if highest.is_none_or(|(_, best)| *level > best)
                && let Some(list) = self
                    .get(id)
                    .and_then(|e| e.effects[component].as_array())
                    .filter(|list| !list.is_empty())
            {
                highest = Some((list, *level));
            }
        }
        let (list, level) = highest?;
        list.get((level as usize).min(list.len()).checked_sub(1)?)
    }

    /// `EnchantmentHelper.processAmmoUse`: run the weapon's `ammo_use`
    /// effects over `amount` (the ammo item handed to their requirements as
    /// the tool, as `Enchantment.modifyAmmoCount` does) and read the result
    /// back as an `int` — `MutableFloat.intValue()`, truncating toward zero.
    /// Infinity's `set 0.0` with its plain-arrow requirement is the vanilla
    /// case; a data pack's fraction below 1 uses no arrow, one above the
    /// stack's count draws none.
    pub fn process_ammo_use(
        &self,
        weapon: &ItemStack,
        ammo: &ItemStack,
        items: &Items,
        random: &mut LegacyRandom,
        amount: i32,
    ) -> i32 {
        if !self.has_component(weapon, "minecraft:ammo_use") {
            return amount;
        }
        self.process_ammo_use_at(weapon, ammo, items, random, amount, None)
    }

    /// `Enchantment.itemContext` has the level even without an ORIGIN.
    pub fn process_ammo_use_at(
        &self,
        weapon: &ItemStack,
        ammo: &ItemStack,
        items: &Items,
        random: &mut LegacyRandom,
        amount: i32,
        place: Option<&horizon_world::loot::LootPlace>,
    ) -> i32 {
        let ctx = EffectContext {
            tool: Some(ammo),
            items: Some(items),
            place,
            ..Default::default()
        };
        self.modify_value(
            Some(weapon),
            "minecraft:ammo_use",
            &ctx,
            random,
            amount as f32,
        ) as i32
    }

    /// Evaluate damage with a gameplay-owned callback for resolved custom nodes.
    pub fn modify_damage(
        &self,
        levels: &[(Arc<str>, u32)],
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
        mut value: f32,
        custom: &mut impl FnMut(usize, &horizon_core::nbt::Tag, u32, f32) -> f32,
    ) -> f32 {
        for (id, level) in levels.iter() {
            let Some(nodes) = self.custom_damage.get(id.as_ref()) else {
                value = self.modify_value_with(id, *level, "minecraft:damage", ctx, random, value);
                continue;
            };
            let enchantment = self.get(id).expect("compiled enchantment exists");
            for (entry, node) in enchantment.effects["minecraft:damage"]
                .as_array()
                .into_iter()
                .flatten()
                .zip(nodes)
            {
                let mut scoped = *ctx;
                scoped.enchantment_level = *level;
                if entry
                    .get("requirements")
                    .is_none_or(|req| self.condition(req, *level, &scoped, random))
                {
                    value = node.apply(*level, random, value, custom);
                }
            }
        }
        value
    }
    /// Whether this stack needs the gameplay callback evaluator. Keys were resolved at load.
    pub fn has_custom_damage(&self, levels: &[(Arc<str>, u32)]) -> bool {
        if self.custom_damage.is_empty() {
            return false;
        }
        levels
            .iter()
            .any(|(id, _)| self.custom_damage.contains_key(id.as_ref()))
    }
    /// Whether loaded content contains any custom damage nodes.
    pub fn has_custom_damage_effects(&self) -> bool {
        !self.custom_damage.is_empty()
    }
    /// Whether any loaded enchantment declares a mod-owned `minecraft:post_attack`
    /// effect payload (for `Hooks::enchant_effect`).
    pub fn has_native_post_attack(&self) -> bool {
        self.list.iter().any(|e| !e.native_post_attack.is_empty())
    }
    /// `EnchantmentHelper.has`: whether `stack` has any enchantment providing
    /// `component`. It reads the stack's own component.
    pub fn has_component(&self, stack: &ItemStack, component: &str) -> bool {
        stack.enchantments().iter().any(|(id, _)| {
            self.get(id)
                .is_some_and(|e| e.effects.get(component).is_some())
        })
    }
    /// `EnchantmentHelper.has(stack, PREVENT_ARMOR_CHANGE)`: whether an enchantment on `stack`
    /// keeps it on as worn armour (Curse of Binding, or a data pack's own).
    pub fn prevents_armor_change(&self, stack: &ItemStack) -> bool {
        self.has_component(stack, "minecraft:prevent_armor_change")
    }
    /// `minecraft:attributes` contributions of `stack`: (attribute, id, amount, operation).
    pub fn attributes(&self, stack: &ItemStack) -> Vec<(String, String, f64, String)> {
        let mut out = Vec::new();
        for (id, level) in stack.all_enchantments().iter() {
            let Some(e) = self.get(id) else { continue };
            for a in e.effects["minecraft:attributes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                out.push((
                    a["attribute"].as_str().unwrap_or("").to_owned(),
                    a["id"].as_str().unwrap_or("").to_owned(),
                    f64::from(level_value(&a["amount"], *level)),
                    a["operation"].as_str().unwrap_or("add_value").to_owned(),
                ));
            }
        }
        out
    }
    /// `EnchantmentHelper.forEachModifier` as an item's tooltip lists them: the
    /// `minecraft:attributes` effects of `stack`'s enchantments, one row per
    /// slot group the enchantment lists.
    pub fn modifier_rows(&self, stack: &ItemStack) -> Vec<crate::item_data::ModifierRow> {
        let mut rows = Vec::new();
        for (id, level) in stack.all_enchantments().iter() {
            let Some(e) = self.get(id) else { continue };
            for a in e.effects["minecraft:attributes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                for slot in &e.slots {
                    rows.push(crate::item_data::ModifierRow::new(
                        a["attribute"].as_str().unwrap_or(""),
                        a["id"].as_str().unwrap_or(""),
                        f64::from(level_value(&a["amount"], *level)),
                        a["operation"].as_str().unwrap_or("add_value"),
                        slot,
                    ));
                }
            }
        }
        rows
    }
    /// `EnchantmentHelper.forEachModifier(ItemStack, EquipmentSlot, ...)`: the
    /// `minecraft:attributes` effects of `stack`'s enchantments that apply in a slot, each
    /// once (`Enchantment.matchingSlot`). `covers` answers whether a slot group holds the
    /// slot; a row takes the first group of its enchantment that does.
    pub fn modifier_rows_in_slot(
        &self,
        stack: &ItemStack,
        covers: impl Fn(&str) -> bool,
    ) -> Vec<crate::item_data::ModifierRow> {
        let mut rows = Vec::new();
        for (id, level) in stack.all_enchantments().iter() {
            let Some(e) = self.get(id) else { continue };
            let Some(slot) = e.slots.iter().find(|slot| covers(slot)) else {
                continue;
            };
            for a in e.effects["minecraft:attributes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                rows.push(crate::item_data::ModifierRow::new(
                    a["attribute"].as_str().unwrap_or(""),
                    a["id"].as_str().unwrap_or(""),
                    f64::from(level_value(&a["amount"], *level)),
                    a["operation"].as_str().unwrap_or("add_value"),
                    slot,
                ));
            }
        }
        rows
    }
    /// Sum of `add_value` amounts of one attribute from enchantments on `stack`.
    pub fn attribute_add(&self, stack: Option<&ItemStack>, attribute: &str) -> f64 {
        stack.map_or(0.0, |s| {
            self.attributes(s)
                .iter()
                .filter(|a| a.0 == attribute && a.3 == "add_value")
                .map(|a| a.2)
                .sum()
        })
    }
    fn entity_matches(&self, spec: &Value, entity: Option<&str>) -> bool {
        let Some(entity) = entity else { return false };
        match spec.as_str() {
            Some(s) => match s.strip_prefix('#') {
                Some(tag) => self
                    .entity_tags
                    .get(tag)
                    .is_some_and(|t| t.contains(entity)),
                None => s == entity,
            },
            None => string_list(spec).iter().any(|s| s == entity),
        }
    }
    /// The loot-condition subset enchantment `requirements` use.
    pub fn condition(
        &self,
        c: &Value,
        level: u32,
        ctx: &EffectContext<'_>,
        random: &mut LegacyRandom,
    ) -> bool {
        // The level the evaluated effect belongs to: the context's when a
        // value-effect loop scoped one in, else the caller's.
        let level = if ctx.enchantment_level != 0 {
            ctx.enchantment_level
        } else {
            level
        };
        match c["type"].as_str().or(c["condition"].as_str()).unwrap_or("") {
            "minecraft:inverted" => !self.condition(&c["term"], level, ctx, random),
            "minecraft:all_of" => c["terms"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|t| self.condition(t, level, ctx, random)),
            "minecraft:any_of" => c["terms"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| self.condition(t, level, ctx, random)),
            "minecraft:match_tool" => ctx
                .tool
                .zip(ctx.items)
                .is_some_and(|(tool, items)| items.item_matches(&c["predicate"], tool)),
            "minecraft:damage_source_properties" => {
                let p = &c["predicate"];
                if let Some(direct) = p["is_direct"].as_bool()
                    && direct != ctx.is_direct
                {
                    return false;
                }
                if let Some(direct_pred) = p.get("direct_entity").filter(|v| !v.is_null())
                    && !self.entity_predicate_matches(
                        direct_pred,
                        ctx.direct_attacker,
                        ctx.direct_motion,
                    )
                {
                    return false;
                }
                if let Some(source_pred) = p.get("source_entity").filter(|v| !v.is_null())
                    && !self.entity_predicate_matches(
                        source_pred,
                        ctx.attacker,
                        ctx.attacker_motion,
                    )
                {
                    return false;
                }
                p["tags"].as_array().into_iter().flatten().all(|t| {
                    let tag = t["id"].as_str().unwrap_or("").trim_start_matches('#');
                    let has = ctx
                        .damage_type
                        .is_some_and(|d| self.damage_tags.get(tag).is_some_and(|s| s.contains(d)));
                    has == t["expected"].as_bool().unwrap_or(true)
                })
            }
            "minecraft:entity_properties" => {
                let (entity, motion) = match c["entity"].as_str().unwrap_or("this") {
                    "this" => (ctx.this, ctx.this_motion),
                    "attacker" => (ctx.attacker, ctx.attacker_motion),
                    "direct_attacker" => (ctx.direct_attacker, ctx.direct_motion),
                    _ => (None, None),
                };
                self.entity_predicate_matches(&c["predicate"], entity, motion)
            }
            "minecraft:random_chance" | "random_chance" => {
                let chance = match &c["chance"] {
                    v if matches!(
                        v["type"].as_str(),
                        Some("minecraft:environment_attribute" | "environment_attribute")
                    ) =>
                    {
                        horizon_world::loot::number_math::environment_float(v, ctx.place)
                            .unwrap_or(0.0)
                    }
                    Value::Object(o)
                        if o.get("type").and_then(Value::as_str)
                            == Some("minecraft:enchantment_level") =>
                    {
                        level_value(&c["chance"]["amount"], level)
                    }
                    v if chance_uses_place(v) => ctx
                        .place
                        .and_then(|place| {
                            crate::items::effect_chance(v, place, level, random, |p, rng| {
                                self.condition(p, level, ctx, rng)
                            })
                        })
                        .unwrap_or(0.0),
                    v => v
                        .as_f64()
                        .map_or_else(|| level_value(v, level), |f| f as f32),
                };
                random.next_float() < chance
            }
            // `LocationCheck.test`: the predicate at ORIGIN (the entity's
            // position, or the captured place's origin). Without either the
            // check fails, as a loot roll's does.
            "minecraft:location_check" => {
                let mut owned = horizon_world::loot::LootPlace::default();
                let place = match ctx.place {
                    Some(p) => Some(p),
                    None => ctx.origin.map(|origin| {
                        owned = horizon_world::loot::LootPlace {
                            origin: Some(origin),
                            ..Default::default()
                        };
                        &owned
                    }),
                };
                let items = ctx.items;
                horizon_world::loot::evaluate_location_check(c, place, None, &|registry, value| {
                    location_holder_set(items, registry, value)
                })
            }
            // `EnchantmentActiveCheck.test`: absent (every context but
            // `Enchantment.locationContext`, whose per-effect flag this
            // evaluator does not carry) is false whatever `active` asks.
            "minecraft:enchantment_active_check" => false,
            _ => false,
        }
    }

    /// `EntityPredicate` match for `entity_properties` and `damage_source_properties`
    /// (`direct_entity`, `source_entity`): entity type (when specified) and movement/flying.
    fn entity_predicate_matches(
        &self,
        predicate: &Value,
        entity: Option<&str>,
        motion: Option<(f64, bool)>,
    ) -> bool {
        let spec = &predicate["minecraft:entity_type"];
        let spec = if spec.is_null() {
            &predicate["type"]
        } else {
            spec
        };
        (spec.is_null() && entity.is_some() || self.entity_matches(spec, entity))
            && movement_matches(predicate, motion)
    }
}

/// An attribute can be nested in arithmetic or in a named provider.
/// A cached or targetless effect cannot assume a named chance is constant.
pub fn chance_uses_place(chance: &Value) -> bool {
    match chance {
        Value::String(_) => true,
        Value::Array(list) => list.iter().any(chance_uses_place),
        Value::Object(fields) => {
            matches!(
                chance["type"].as_str(),
                Some("minecraft:environment_attribute" | "environment_attribute")
            ) || fields
                .iter()
                .any(|(key, v)| key != "type" && chance_uses_place(v))
        }
        _ => false,
    }
}

/// Whether an effect's `requirements` need more than the enchantment's level and a random draw.
fn asks_context(c: &Value) -> bool {
    match c["type"].as_str().or(c["condition"].as_str()) {
        Some("minecraft:random_chance" | "random_chance") => chance_uses_place(&c["chance"]),
        Some("minecraft:inverted") => asks_context(&c["term"]),
        Some("minecraft:all_of" | "minecraft:any_of") => c["terms"]
            .as_array()
            .into_iter()
            .flatten()
            .any(asks_context),
        _ => !c.is_null(),
    }
}

/// A `location_check`'s HolderSet (the block, fluid, biome and structure
/// sets a `LocationPredicate` names) against the item tables the context
/// carries: block and fluid tags resolve there. A biome or structure tag
/// has no table here and resolves to nothing, so the check fails on it, as
/// an unknown tag does; a bare id or list still names its entries.
fn location_holder_set(items: Option<&Items>, registry: &str, value: &Value) -> Vec<String> {
    let members = |tag: &str| -> Vec<String> {
        let tags = match registry {
            "block" => items.map(|i| &i.block_tag_order),
            "fluid" => items.map(|i| &i.fluid_tag_order),
            _ => None,
        };
        tags.and_then(|t| t.get(tag.trim_start_matches('#')))
            .cloned()
            .unwrap_or_default()
    };
    match value {
        Value::String(s) if s.starts_with('#') => members(s),
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// `EntityPredicate`'s `minecraft:movement` fall distance and
/// `minecraft:flags` is_flying (the parts enchantment requirements use); an
/// entity whose state is unknown matches neither.
fn movement_matches(predicate: &Value, state: Option<(f64, bool)>) -> bool {
    let fall = &predicate["minecraft:movement"]["fall_distance"];
    let flying = predicate["minecraft:flags"]["is_flying"].as_bool();
    if fall.is_null() && flying.is_none() {
        return true;
    }
    let Some((distance, is_flying)) = state else {
        return false;
    };
    // MinMaxBounds.Doubles: a number is an exact bound.
    let bound = |key: &str| {
        fall.as_f64()
            .or_else(|| fall.get(key).and_then(Value::as_f64))
    };
    // MinMaxBounds.Doubles.matches
    bound("min").is_none_or(|min| min <= distance)
        && bound("max").is_none_or(|max| distance <= max)
        && flying.is_none_or(|f| f == is_flying)
}

/// Bounds of a value effect's result over every random outcome, for an input
/// known only to be in `value`: contains every value [`apply_value_effect`] can
/// return for any random state.
pub(super) fn value_effect_bounds(effect: &Value, level: u32, value: (f32, f32)) -> (f32, f32) {
    let (lo, hi) = value;
    let span = |c: f32| {
        let (a, b) = (lo * c, hi * c);
        if a <= b { (a, b) } else { (b, a) }
    };
    match effect["type"].as_str().unwrap_or("") {
        "minecraft:add" => {
            let c = level_value(&effect["value"], level);
            (lo + c, hi + c)
        }
        "minecraft:multiply" => span(level_value(&effect["factor"], level)),
        "minecraft:exponential" => {
            let factor = exponential_factor(effect, level);
            let (a, b) = (
                (f64::from(lo) * factor) as f32,
                (f64::from(hi) * factor) as f32,
            );
            if a <= b { (a, b) } else { (b, a) }
        }
        "minecraft:set" => {
            let c = level_value(&effect["value"], level);
            (c, c)
        }
        "minecraft:remove_binomial" => {
            // `remove_binomial` keeps `n - removed`: a negative `n` is unchanged,
            // and a fraction of a non-negative one can lose a whole one.
            let p = level_value(&effect["chance"], level);
            if p <= 0.0 || hi < 0.0 {
                (lo, hi)
            } else {
                (lo.min(-1.0), hi)
            }
        }
        "minecraft:all_of" => effect["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .fold(value, |v, e| value_effect_bounds(e, level, v)),
        _ => value,
    }
}

/// What `ScaleExponentially.process` multiplies a value by: `base` to the power
/// `exponent`, both read at the enchantment's level.
fn exponential_factor(effect: &Value, level: u32) -> f64 {
    horizon_core::jmath::pow(
        f64::from(level_value(&effect["base"], level)),
        f64::from(level_value(&effect["exponent"], level)),
    )
}
