use super::*;

/// The item id standing for a chosen `minecraft:dynamic` entry, which emits
/// the block entity's stacks (`DynamicLoot`).
const DYNAMIC: &str = "#dynamic";
/// The item id standing for a chosen `minecraft:loot_table` entry, whose
/// table then rolls in full (`NestedLootTable`).
const NESTED: &str = "#loot_table";
/// The item id standing for an unexpanded `minecraft:tag` entry, which emits
/// a stack of every item in the tag when chosen (`TagEntry`).
const TAG: &str = "#tag";
thread_local! {
    /// The nested tables rolling now, outermost first: a table never rolls
    /// inside itself (`LootContext.pushVisitedElement`).
    pub(super) static NESTED_ROLLS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// `DataComponents.BLOCK_STATE`.
pub(super) const BLOCK_STATE: &str = "minecraft:block_state";
impl<R: RandomSource> LootContext<'_, R> {
    /// `LootTable.getRandomItems`: the table's stacks through
    /// `LootTable.createStackSplitter`, so none is larger than its stack size.
    /// The splitter draws nothing from `random`. A nested table entry rolls
    /// `getRandomItemsRaw` ([`Self::evaluate_into`]), unsplit. Appends to `out`; true when the
    /// roll aborted ([`Self::evaluate_inner`]).
    pub(super) fn roll_into(
        &self,
        table: &Value,
        random: &mut R,
        out: &mut Vec<ItemStack>,
    ) -> bool {
        let mut raw = Vec::new();
        let aborted = self.evaluate_into(table, random, &mut raw);
        for stack in raw {
            split_stack(self.items, stack, out);
        }
        aborted
    }
    #[cfg(test)]
    pub(super) fn evaluate(&self, table: &Value, random: &mut R) -> Vec<ItemStack> {
        let mut out = Vec::new();
        self.evaluate_into(table, random, &mut out);
        out
    }
    /// `LootTable.getRandomItemsRaw`, appended to `out`; true when the roll aborted.
    pub(super) fn evaluate_into(
        &self,
        table: &Value,
        random: &mut R,
        out: &mut Vec<ItemStack>,
    ) -> bool {
        let mut sink = |_random: &mut R, stack: ItemStack, _emitted: bool| -> bool {
            out.push(stack);
            false
        };
        self.evaluate_inner(table, random, &mut sink)
    }
    /// `LootTable.getRandomItemsRaw` into `sink`: each stack goes to the
    /// sink as soon as this table's pool and table modifiers have run on
    /// it (and the next stack is created only after), so modifiers down
    /// the chain draw in vanilla's order. Returns true when vanilla would
    /// have thrown out of the roll (see `choose`): stacks already sunk
    /// stay sunk (including a nested table's pre-throw stacks, with their
    /// modifiers applied), the throwing stack is discarded, and no later
    /// pool or roll draws -- the partial result stands in for the
    /// exception, which `evaluate_into`'s callers cannot receive.
    pub(super) fn evaluate_inner(
        &self,
        table: &Value,
        random: &mut R,
        sink: &mut LootSink<'_, R>,
    ) -> bool {
        let ctx = self;
        for pool in table["pools"].as_array().into_iter().flatten() {
            if !ctx.conditions(pool, random) {
                continue;
            }
            // LootPool.addRandomItems: base rolls before bonus_rolls.
            let base = Self::int_number(&pool["rolls"], random);
            let bonus = if pool["bonus_rolls"].is_null() {
                0.0
            } else {
                Self::number(&pool["bonus_rolls"], random)
            };
            let rolls = base.wrapping_add((bonus * ctx.luck).floor() as i32).max(0) as u32;
            for _ in 0..rolls {
                // A throw in this pool's or the table's functions unwinds
                // before the stack is accepted: discard it, roll no more.
                let mut pool_sink = |random: &mut R, mut stack: ItemStack, emitted: bool| -> bool {
                    if ctx.modify(&pool["modifier"], &mut stack, random)
                        || ctx.modify(&table["modifier"], &mut stack, random)
                    {
                        return true;
                    }
                    if &*stack.item == "minecraft:air" {
                        stack.count = 0;
                    }
                    if stack.count > 0 || (ctx.keep_empty && emitted) {
                        return sink(random, stack, emitted);
                    }
                    false
                };
                if ctx.choose(
                    pool["entries"].as_array().map_or(&[][..], Vec::as_slice),
                    random,
                    &mut pool_sink,
                ) {
                    return true;
                }
            }
        }
        false
    }
}

pub(super) struct LootContext<'a, R> {
    pub(super) query: std::rc::Rc<horizon_world::loot::query::LootQuery>,
    pub(super) items: &'a Items,
    pub(super) block: &'a str,
    pub(super) properties: &'a horizon_world::chunk::BlockProperties,
    pub(super) held: Option<&'a ItemStack>,
    pub(super) killed_by_player: bool,
    pub(super) luck: f32,
    /// `LootContextParams.EXPLOSION_RADIUS`: an explosion that decays drops.
    pub(super) explosion_radius: Option<f32>,
    /// `LootContextParams.THIS_ENTITY` is set (a player broke the block).
    pub(super) this_entity: bool,
    /// Asked only at entity enchantment readers; None keeps vanilla's level.
    pub(super) entity_levels: Option<&'a LootLevels<'a, R>>,
    /// Asked only at block enchantment readers; None keeps vanilla's level.
    pub(super) block_levels: Option<&'a LootLevels<'a, R>>,
    pub(super) target: Option<EntityTarget<'a>>,
    /// `ContextNbtProvider.EntitySource` for a target that can change mid-roll.
    pub(super) target_nbt: Option<&'a dyn Fn() -> Option<horizon_core::nbt::Tag>>,
    /// `LootContextParams.TARGET_ENTITY` (`"target_entity"`), under
    /// `LootContextParamSets.ENTITY_INTERACT`.
    pub(super) interact_target: Option<EntityTarget<'a>>,
    /// `LootContextParams.INTERACTING_ENTITY` (`"interacting_entity"`):
    /// who used on `interact_target`; none for a dispenser.
    pub(super) interact_actor: Option<EntityTarget<'a>>,
    /// [`BlockLootRoll::location`], or `ENTITY_INTERACT`'s missing ORIGIN.
    pub(super) location: Option<&'a dyn Fn(&Value) -> Option<bool>>,
    /// Command replacement consumes the emitted list positions, including empty stacks.
    pub(super) keep_empty: bool,
    /// [`BlockLootRoll::dynamic`]; other rolls have none.
    pub(super) dynamic: &'a [ItemStack],
    /// A command's test of a condition (`LootContextParamSets.COMMAND`): it answers every one.
    pub(super) command: Option<&'a dyn Fn(&Value) -> bool>,
}

/// `ContextIntProvider.getInt` outside a roll, for `/item modify`.
pub fn int_provider(v: &Value, random: &mut impl RandomSource) -> i32 {
    LootContext::int_number(v, random)
}

/// Evaluate an integer provider used by `/item modify`, including providers
/// that choose their value from command predicates.
pub fn int_provider_with(
    v: &Value,
    random: &mut impl RandomSource,
    mut condition: impl FnMut(&Value) -> bool,
) -> Option<i32> {
    let selected = resolve_number(
        v,
        true,
        random,
        &mut |predicate, _| condition(predicate),
        None,
    )?;
    Some(LootContext::int_number(&selected, random))
}

/// A named or composite chance in an enchantment requirement uses the
/// effect's place and draws from the same stream as the final chance test.
pub(crate) fn effect_chance(
    v: &Value,
    place: &horizon_world::loot::LootPlace,
    level: u32,
    random: &mut LegacyRandom,
    mut condition: impl FnMut(&Value, &mut LegacyRandom) -> bool,
) -> Option<f32> {
    horizon_world::loot::with_native_loot_place(place.clone(), || {
        let selected = resolve_number(v, false, random, &mut condition, Some(level))?;
        Some(LootContext::number(&selected, random))
    })
}

// Resolve only typed number fields. Identifiers elsewhere (e.g. the
// attribute name or a predicate's target) are not provider references.
pub(super) fn resolve_number<R: RandomSource>(
    value: &Value,
    int: bool,
    random: &mut R,
    condition: &mut impl FnMut(&Value, &mut R) -> bool,
    level: Option<u32>,
) -> Option<Value> {
    use horizon_world::loot::number_math;
    if value.is_number() {
        return Some(value.clone());
    }
    if let Some(name) = value.as_str() {
        return number_math::named(name, int, |v| {
            resolve_number(v, int, random, condition, level)
        })?;
    }
    let object = value.as_object()?;
    let kind = full(object.get("type")?.as_str()?);
    if kind == "minecraft:conditional" {
        let key = if condition(object.get("condition")?, random) {
            "on_true"
        } else {
            "on_false"
        };
        return match object.get(key) {
            Some(v) => resolve_number(v, int, random, condition, level),
            None if key == "on_false" => Some(Value::from(0)),
            None => None,
        };
    }
    if kind == "minecraft:number_dispatcher" {
        let selected = object
            .get("cases")
            .and_then(Value::as_array)
            .and_then(|cases| {
                cases
                    .iter()
                    .find(|case| case.get("condition").is_some_and(|c| condition(c, random)))
            })
            .and_then(|case| case.get("value"))
            .or_else(|| object.get("default"));
        return match selected {
            Some(v) => resolve_number(v, int, random, condition, level),
            None => Some(Value::from(0)),
        };
    }
    if kind == "minecraft:weighted_list" {
        let entries = object.get("distribution")?.as_array()?;
        let weight = |entry: &Value| {
            entry
                .get("weight")
                .and_then(Value::as_f64)
                .unwrap_or(1.0)
                .trunc()
                .max(0.0) as u64
        };
        let total = entries
            .iter()
            .map(weight)
            .try_fold(0u64, u64::checked_add)?;
        if total == 0 {
            return None;
        }
        let total = i32::try_from(total).ok()?;
        let mut pick = u64::try_from(random.next_int_bound(total).ok()?).ok()?;
        let chosen = entries.iter().find(|entry| {
            let weight = weight(entry);
            if pick < weight {
                true
            } else {
                pick -= weight;
                false
            }
        })?;
        return resolve_number(chosen.get("data")?, int, random, condition, level);
    }
    let fields: &[(&str, bool)] = match kind.as_ref() {
        "minecraft:enchantment_level" => {
            return Some(Value::from(crate::enchant::level_value(
                &value["amount"],
                level?,
            )));
        }
        "minecraft:environment_attribute" => {
            number_math::number_attribute(value["attribute"].as_str()?, int).ok()?;
            return Some(value.clone());
        }
        "minecraft:constant" => return value["value"].is_number().then(|| value.clone()),
        "minecraft:uniform" => &[("min", int), ("max", int)],
        "minecraft:from_float" if int => &[("input", false)],
        "minecraft:from_int" if !int => &[("input", true)],
        "minecraft:binomial" if int => &[("n", true), ("p", false)],
        "minecraft:add" | "minecraft:mul" | "minecraft:avg" | "minecraft:min" | "minecraft:max"
        | "minecraft:length"
            if !int || kind != "minecraft:length" =>
        {
            let mut copy = object.clone();
            let inputs = copy.get_mut("inputs")?;
            let values = match inputs {
                Value::Array(list) => list.as_mut_slice(),
                one => std::slice::from_mut(one),
            };
            for input in values {
                *input = resolve_number(input, int, random, condition, level)?;
            }
            return Some(Value::Object(copy));
        }
        // Float Modulus reads the divisor first and short-circuits on zero.
        "minecraft:mod" if !int => &[("right", false), ("left", false)],
        "minecraft:sub" | "minecraft:div" | "minecraft:mod" => &[("left", int), ("right", int)],
        "minecraft:floor_div" | "minecraft:floor_mod" if int => &[("left", true), ("right", true)],
        "minecraft:pow" => &[("base", int), ("exponent", int)],
        "minecraft:abs" | "minecraft:negate" => &[("input", int)],
        "minecraft:floor" | "minecraft:ceil" | "minecraft:round" | "minecraft:truncate"
        | "minecraft:sqrt" | "minecraft:sin" | "minecraft:cos"
            if !int =>
        {
            &[("input", false)]
        }
        _ => return None,
    };
    let mut copy = object.clone();
    for &(key, integer) in fields {
        let child = copy.get_mut(key)?;
        *child = resolve_number(child, integer, random, condition, level)?;
        if !int && kind == "minecraft:mod" && key == "right" {
            let divisor = LootContext::number(child, random);
            if divisor == 0.0 {
                return Some(Value::from(0));
            }
            *child = Value::from(divisor);
        }
    }
    // Finish each random draw before selecting a later sibling. Leaving
    // a uniform or binomial node for the arithmetic pass reverses their order.
    let resolved = Value::Object(copy);
    match kind.as_ref() {
        "minecraft:uniform" if !int => Some(Value::from(LootContext::number(&resolved, random))),
        "minecraft:uniform" | "minecraft:binomial" => {
            Some(Value::from(LootContext::int_number(&resolved, random)))
        }
        _ => Some(resolved),
    }
}

impl<'a, R> LootContext<'a, R> {
    pub(super) fn new(
        items: &'a Items,
        block: &'a str,
        properties: &'a horizon_world::chunk::BlockProperties,
    ) -> Self {
        Self {
            query: horizon_world::loot::query::current_query(),
            items,
            block,
            properties,
            held: None,
            killed_by_player: false,
            luck: 0.0,
            explosion_radius: None,
            this_entity: false,
            entity_levels: None,
            block_levels: None,
            target: None,
            target_nbt: None,
            interact_target: None,
            interact_actor: None,
            location: None,
            keep_empty: false,
            dynamic: &[],
            command: None,
        }
    }
}
/// Where a finished stack goes, with the roll's random for the modifiers
/// still to run on it. Returns true when a downstream modifier threw, so
/// the stack was discarded and the roll must abort without drawing more.
pub(super) type LootSink<'s, R> = dyn FnMut(&mut R, ItemStack, bool) -> bool + 's;
impl<R: RandomSource> LootContext<'_, R> {
    /// Level of an enchantment on the tool / killer's weapon.
    pub(super) fn enchantment_level(&self, id: &str) -> u32 {
        self.held.map_or(0, |h| h.enchantment_level(id))
    }
    /// The level `EnchantedCountIncreaseFunction` and
    /// `LootItemRandomChanceWithEnchantedBonusCondition` use: the attacker's
    /// (a player's, 0 without one), as `levels` leaves it, up to what a table
    /// reads.
    pub(super) fn attacker_level(&self, id: &str, random: &mut R) -> u32 {
        let id = &*full(id);
        let level = if self.killed_by_player && self.block.is_empty() {
            self.enchantment_level(id)
        } else {
            0
        };
        let level = self
            .entity_levels
            .map_or(level, |levels| levels(random, id, level));
        level.min(MAX_LOOT_LEVEL as u32)
    }
    /// The level `ApplyBonusCount.run` and `BonusLevelTableCondition.test`
    /// use: the tool's, as the game leaves it, up to what a table reads.
    pub(super) fn bonus_level(&self, id: &str, random: &mut R) -> i32 {
        let id = &*full(id);
        let level = self.enchantment_level(id);
        let level = self
            .block_levels
            .map_or(level, |levels| levels(random, id, level));
        level.min(MAX_LOOT_LEVEL as u32) as i32
    }
    pub(super) fn number(v: &Value, random: &mut R) -> f32 {
        match v {
            Value::String(id) => {
                horizon_world::loot::number_math::named(id, false, |v| Self::number(v, random))
                    .unwrap_or(0.0)
            }
            Value::Number(n) => n.as_f64().unwrap_or(0.0) as f32,
            Value::Object(o) => match &*full(
                o.get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("minecraft:uniform"),
            ) {
                "minecraft:constant" => {
                    o.get("value").and_then(Value::as_f64).unwrap_or(0.0) as f32
                }
                "minecraft:uniform" => {
                    let min = Self::number(o.get("min").unwrap_or(&Value::Null), random);
                    let max = Self::number(o.get("max").unwrap_or(&Value::Null), random);
                    // UniformGenerator.getFloatUnsafe / getIntUnsafe (Mth.nextInt) differ; use int for counts.
                    if max <= min {
                        min
                    } else {
                        min + random.next_float() * (max - min)
                    }
                }
                "minecraft:from_int" => {
                    Self::int_number(o.get("input").unwrap_or(&Value::Null), random) as f32
                }
                // An unknown type gives 0, as in loot.rs `int` and `float`.
                _ => horizon_world::loot::number_math::float(v, |x| Self::number(x, random))
                    .unwrap_or(0.0),
            },
            _ => 0.0,
        }
    }
    pub(super) fn int_number(v: &Value, random: &mut R) -> i32 {
        if let Some(id) = v.as_str() {
            return horizon_world::loot::number_math::named(id, true, |v| {
                Self::int_number(v, random)
            })
            .unwrap_or(0);
        }
        let kind = v["type"].as_str().map(full);
        if let Value::Object(o) = v
            && kind.as_deref().is_none_or(|k| k == "minecraft:uniform")
        {
            let min = Self::int_number(o.get("min").unwrap_or(&Value::Null), random);
            let max = Self::int_number(o.get("max").unwrap_or(&Value::Null), random);
            return if max <= min {
                min
            } else {
                min + random.next_int_bound(max - min + 1).unwrap_or(0)
            };
        }
        if kind.as_deref() == Some("minecraft:from_float") {
            return horizon_world::loot::number_math::from_float(Self::number(&v["input"], random));
        }
        if let Some(n) = horizon_world::loot::number_math::int(v, |x| Self::int_number(x, random)) {
            return n;
        }
        // An int provider only, whose `n` is one too.
        if kind.as_deref() == Some("minecraft:binomial") {
            let n = Self::int_number(&v["n"], random);
            let p = Self::number(&v["p"], random);
            return (0..n).filter(|_| random.next_float() < p).count() as i32;
        }
        // An int provider's constant goes through Codec.INT, which takes
        // `Number.intValue`: 2.5 is 2 and -2.5 is -2, not rounded.
        let constant = if kind.as_deref() == Some("minecraft:constant") {
            &v["value"]
        } else {
            v
        };
        if let Value::Number(n) = constant {
            // `intValue` keeps the low 32 bits of the integer (a decimal is
            // cut toward zero first); f64 holds that integer exactly up to 2^53.
            return match (n.as_i64(), n.as_u64()) {
                (Some(i), _) => i as i32,
                (_, Some(u)) => u as i32,
                _ => (n.as_f64().unwrap_or(0.0).trunc() as i128) as i32,
            };
        }
        Self::number(v, random).round() as i32
    }
    pub(super) fn condition(&self, c: &Value, random: &mut R) -> bool {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return false;
        };
        if let Some(holds) = self.command {
            return holds(c);
        }
        if let Some(holds) = self.stock_condition(c) {
            return holds;
        }
        let (kind, c) = match c {
            Value::Null => return true,
            Value::Array(list) => return list.iter().all(|c| self.condition(c, random)),
            // A string names a `Registries.PREDICATE` id (`LootItemCondition.CODEC`).
            Value::String(id) => return self.named_condition(id, random),
            Value::Object(o) => (o.get("type").and_then(Value::as_str).unwrap_or(""), c),
            _ => return false,
        };
        match &*full(kind) {
            // ExplosionCondition: 1 / radius under a decaying explosion.
            "minecraft:survives_explosion" => self
                .explosion_radius
                .is_none_or(|r| random.next_float() <= 1.0 / r),
            "minecraft:inverted" => !self.condition(&c["term"], random),
            "minecraft:any_of" => c["terms"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| self.condition(t, random)),
            "minecraft:all_of" => c["terms"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|t| self.condition(t, random)),
            "minecraft:int_value_check" => {
                horizon_world::loot::value_in_range(&c["test"], &c["value"], |v| {
                    Self::int_number(v, random)
                })
            }
            "minecraft:float_value_check" => {
                horizon_world::loot::value_in_range(&c["test"], &c["value"], |v| {
                    Self::number(v, random)
                })
            }
            "minecraft:random_chance" => {
                // The chance is drawn before the roll it is compared with.
                let chance = Self::number(&c["chance"], random);
                random.next_float() < chance
            }
            "minecraft:table_bonus" => {
                // BonusLevelTableCondition: chances[min(level, len - 1)].
                let level =
                    self.bonus_level(c["enchantment"].as_str().unwrap_or(""), random) as usize;
                let chances = c["chances"].as_array().map_or(&[][..], Vec::as_slice);
                let chance = chances
                    .get(level.min(chances.len().saturating_sub(1)))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0) as f32;
                random.next_float() < chance
            }
            "minecraft:match_block" | "minecraft:block_state_property" => self
                .items
                .matches_block_state(c, self.block, self.properties),
            "minecraft:match_tool" => self
                .held
                .is_some_and(|held| self.items.item_matches(&c["predicate"], held)),
            // `EnchantmentActiveCheck.test`: the ENCHANTMENT_ACTIVE
            // parameter, absent from every loot context vanilla builds
            // (only `Enchantment.locationContext` sets it), and absent
            // is false whatever `active` asks.
            "minecraft:enchantment_active_check" => false,
            "minecraft:killed_by_player" => self.killed_by_player,
            "minecraft:random_chance_with_enchanted_bonus" => {
                let level = self.attacker_level(c["enchantment"].as_str().unwrap_or(""), random);
                let chance = if level > 0 {
                    crate::enchant::level_value(&c["enchanted_chance"], level)
                } else {
                    c["unenchanted_chance"].as_f64().unwrap_or(0.0) as f32
                };
                random.next_float() < chance
            }
            "minecraft:entity_properties"
                if c["entity"].as_str() == Some("this") && self.target.is_some() =>
            {
                let (target, matcher) = self.target.unwrap();
                matcher(&c["predicate"], target)
            }
            // `ENTITY_INTERACT`: `target_entity` is who was used on and
            // `interacting_entity` who used; a dispenser names no
            // interactor, so that slot fails, as a missing parameter does.
            // (`this` has no slot here and falls through to false.)
            "minecraft:entity_properties"
                if matches!(
                    c["entity"].as_str(),
                    Some("target_entity" | "interacting_entity")
                ) =>
            {
                let slot = if c["entity"].as_str() == Some("target_entity") {
                    self.interact_target
                } else {
                    self.interact_actor
                };
                slot.is_some_and(|(entity, matcher)| matcher(&c["predicate"], entity))
            }
            // `this` with no checks (snow, chorus flower) holds when an entity
            // broke the block (LootItemEntityPropertyCondition needs the entity).
            "minecraft:entity_properties"
                if self.this_entity
                    && c["entity"].as_str() == Some("this")
                    && c["predicate"].as_object().is_none_or(|p| p.is_empty()) =>
            {
                true
            }
            // Entity flags, equipment and damage-source predicates: none hold
            // for an unenchanted player kill without fire or lightning.
            "minecraft:entity_properties" | "minecraft:damage_source_properties" => false,
            "minecraft:time_check" | "minecraft:weather_check" => {
                let place = horizon_world::loot::current_native_loot_place();
                horizon_world::loot::level_checks::evaluate_level_check(
                    c,
                    place.as_deref(),
                    &mut |v| Some(Self::int_number(v, random)),
                )
            }
            // The roll's reader answers from the level: `tall_grass` and
            // `large_fern` ask for the other half at an offset
            // (`BlockLootSubProvider.createDoublePlantWithSeedDrops`). What it
            // leaves open at the origin reads the place the game captured
            // around the roll, whose missing facts fail, as `loot.rs`
            // requires. The rest (a roll without a level, or an offset
            // predicate the reader does not cover) keeps this engine's
            // historical answer of true.
            "minecraft:location_check" => self
                .location
                .and_then(|location| location(c))
                .unwrap_or_else(|| {
                    ["offsetX", "offsetY", "offsetZ"]
                        .iter()
                        .any(|axis| c[*axis].as_i64().is_some_and(|n| n != 0))
                        || horizon_world::loot::current_native_loot_place()
                            .as_deref()
                            .is_none_or(|place| self.items.matches_loot_location(c, place))
                }),
            // A mod's own kind: the condition hook answers.
            k if !c.is_null() && k.contains(':') && !k.starts_with("minecraft:") => {
                let ctx = self.native_loot_context(random);
                let mut holds = false;
                horizon_world::loot::native_invoke_loot_condition(
                    k, c, &ctx, &mut holds, self.items,
                );
                holds
            }
            _ => false,
        }
    }
    /// `EntryBase.getWeight`: `max(floor(weight + quality * luck), 0)`. The
    /// pool consumer keeps a candidate iff this is positive, so expansion
    /// filters on it (never on the raw weight alone) and `choose` totals
    /// these effective weights.
    fn effective_weight(e: &Value, luck: f32) -> i32 {
        let w = e["weight"].as_i64().unwrap_or(1) as i32 as f32
            + e["quality"].as_i64().unwrap_or(0) as i32 as f32 * luck;
        w.floor().max(0.0) as i32
    }
    /// The entity a copy or fill source names, in this engine's slots:
    /// `this`, and the `ENTITY_INTERACT` pair. Damage-source roles and
    /// the block entity are not carried here (the block entity answers
    /// from the captured place instead).
    pub(super) fn source_entity(&self, name: &str) -> Option<&horizon_world::loot::LootEntity> {
        match name {
            "this" => self.target.map(|(e, _)| e),
            "target_entity" => self.interact_target.map(|(e, _)| e),
            "interacting_entity" => self.interact_actor.map(|(e, _)| e),
            _ => None,
        }
    }
    /// One `set_contents` entry expanded the way
    /// `LootPoolEntryContainer.expand` expands it for that function: each
    /// entry produces its stacks (weighted pools are not picked from),
    /// `alternatives` stops at the first producing child, a tag emits
    /// every item it expands to, a failed sequence child
    /// fails the sequence, an empty entry expands successfully and emits
    /// nothing, and produced stacks split at their max size
    /// (`LootTable.createStackSplitter`). Returns whether the entry
    /// expanded, or an error when a modifier or nested roll aborts.
    /// `dynamic` and `slots` entries produce nothing here.
    /// This walks entries itself rather than reusing the pool `expand`
    /// above, whose expanded tag instead contributes one weighted
    /// candidate per member for a pool pick.
    pub(super) fn contents_entry(
        &self,
        e: &Value,
        random: &mut R,
        out: &mut Vec<ItemStack>,
    ) -> std::result::Result<bool, ()> {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return Ok(false);
        };
        if !self.conditions(e, random) {
            return Ok(false);
        }
        match &*full(e["type"].as_str().unwrap_or("")) {
            "minecraft:item" => {
                let Some(name) = e["name"].as_str().filter(|s| !s.is_empty()) else {
                    return Ok(false);
                };
                let mut stack = ItemStack::new(&full(name), 1);
                if self.modify(&e["modifier"], &mut stack, random) {
                    return Err(());
                }
                split_stack(self.items, stack, out);
                Ok(true)
            }
            "minecraft:tag" => {
                let items = self.tag_items(&e["items"]);
                // Expanded, `expand` yields one singleton per item and the
                // contents function runs each; unexpanded, the one singleton
                // emits every item. Either way every item is emitted and no
                // draw is taken (pinned by loot_empty_positions), except an
                // expanded empty tag, which expands to nothing.
                if e["expand"].as_bool() == Some(true) && items.is_empty() {
                    return Ok(false);
                }
                for item in &items {
                    let mut stack = ItemStack::new(item, 1);
                    if self.modify(&e["modifier"], &mut stack, random) {
                        return Err(());
                    }
                    split_stack(self.items, stack, out);
                }
                Ok(true)
            }
            "minecraft:loot_table" => {
                let mut sink = |_random: &mut R, stack: ItemStack, _emitted: bool| {
                    split_stack(self.items, stack, out);
                    false
                };
                if self.nested(e, random, &mut sink) {
                    return Err(());
                }
                Ok(true)
            }
            "minecraft:alternatives" => {
                for c in e["children"].as_array().into_iter().flatten() {
                    if self.contents_entry(c, random, out)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            "minecraft:group" => {
                for c in e["children"].as_array().into_iter().flatten() {
                    self.contents_entry(c, random, out)?;
                }
                Ok(true)
            }
            "minecraft:sequence" => {
                for c in e["children"].as_array().into_iter().flatten() {
                    if !self.contents_entry(c, random, out)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            "minecraft:empty" => Ok(true),
            _ => Ok(false),
        }
    }
    /// Expand entries; returns whether an entry succeeded (for alternatives).
    /// The last candidate field distinguishes emitted items from empty/deferred
    /// placeholders, without changing existing selection/modifier draws.
    pub(super) fn expand(
        &self,
        e: &Value,
        random: &mut R,
        out: &mut Vec<(i32, ItemStack, Value, bool)>,
    ) -> bool {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return false;
        };
        if !self.conditions(e, random) {
            return false;
        }
        let weight = Self::effective_weight(e, self.luck);
        match &*full(e["type"].as_str().unwrap_or("")) {
            "minecraft:item" => {
                let Some(name) = e["name"].as_str().filter(|s| !s.is_empty()) else {
                    return false;
                };
                if weight > 0 {
                    let stack = ItemStack::new(&full(name), 1);
                    out.push((weight, stack, e["modifier"].clone(), true));
                }
                true
            }
            "minecraft:alternatives" => {
                for child in e["children"].as_array().into_iter().flatten() {
                    if self.expand(child, random, out) {
                        return true;
                    }
                }
                false
            }
            "minecraft:group" => {
                for child in e["children"].as_array().into_iter().flatten() {
                    self.expand(child, random, out);
                }
                true
            }
            "minecraft:sequence" => {
                for child in e["children"].as_array().into_iter().flatten() {
                    if !self.expand(child, random, out) {
                        return false;
                    }
                }
                true
            }
            // DynamicLoot: what the block entity adds (a cracked decorated
            // pot's sherds), which `choose` emits.
            "minecraft:dynamic" => {
                if weight > 0 {
                    out.push((
                        weight,
                        ItemStack::new(DYNAMIC, 1),
                        e["modifier"].clone(),
                        true,
                    ));
                }
                true
            }
            // NestedLootTable: chosen by its weight like an item; `choose`
            // then rolls its table (an id or inline) and applies its functions.
            "minecraft:loot_table" => {
                if weight > 0 {
                    out.push((weight, ItemStack::new(NESTED, 1), e.clone(), true));
                }
                true
            }
            "minecraft:empty" => {
                if weight > 0 {
                    out.push((
                        weight,
                        ItemStack::new("minecraft:air", 0),
                        Value::Null,
                        false,
                    ));
                }
                true
            }
            // TagEntry: expanded, one candidate per item in the tag; not
            // expanded, one candidate that emits every item when chosen.
            "minecraft:tag" => {
                if e["expand"].as_bool().unwrap_or(false) {
                    if weight > 0 {
                        for item in self.tag_items(&e["items"]) {
                            out.push((
                                weight,
                                ItemStack::new_arc(Arc::from(item), 1),
                                e["modifier"].clone(),
                                true,
                            ));
                        }
                    }
                } else if weight > 0 {
                    out.push((weight, ItemStack::new(TAG, 1), e.clone(), true));
                }
                true
            }
            _ => false,
        }
    }
    /// A tag entry's `items` (`HolderSet`): a tag's members in `TagLoader`
    /// order, one item id, or a list of ids.
    pub(super) fn tag_items(&self, v: &Value) -> Vec<String> {
        self.items.holder_set("item", v)
    }
    /// One `LootPool.addRandomItem`. Returns true when vanilla would have
    /// thrown out of the roll: the effective weights total in a wrapping
    /// Java `int`, and `nextInt` on a negative wrapped total throws
    /// "Bound must be positive" before drawing. The caller then aborts
    /// the roll, keeping the stacks emitted before the throw and drawing
    /// nothing for the throwing pick (see `evaluate_inner`).
    pub(super) fn choose(
        &self,
        entries: &[Value],
        random: &mut R,
        sink: &mut LootSink<'_, R>,
    ) -> bool {
        let mut candidates = Vec::new();
        for e in entries {
            self.expand(e, random, &mut candidates);
        }
        if candidates.is_empty() {
            return false;
        }
        let total = candidates
            .iter()
            .fold(0i32, |total, c| total.wrapping_add(c.0));
        if total == 0 {
            return false;
        }
        let pick = if candidates.len() == 1 {
            0
        } else if total < 0 {
            return true;
        } else {
            let mut r = random.next_int_bound(total).unwrap_or(0);
            let mut chosen = 0;
            for (i, c) in candidates.iter().enumerate() {
                r -= c.0;
                if r < 0 {
                    chosen = i;
                    break;
                }
            }
            chosen
        };
        let (_, mut stack, modifiers, emitted) = candidates.swap_remove(pick);
        if &*stack.item == NESTED {
            return self.nested(&modifiers, random, sink);
        }
        if &*stack.item == DYNAMIC {
            // Each stack takes the entry's, the pool's and the table's functions.
            for stack in self.dynamic {
                let mut stack = stack.clone();
                if self.modify(&modifiers, &mut stack, random) || sink(random, stack, true) {
                    return true;
                }
            }
            return false;
        }
        if &*stack.item == TAG {
            for item in self.tag_items(&modifiers["items"]) {
                let mut stack = ItemStack::new_arc(Arc::from(item), 1);
                if self.modify(&modifiers["modifier"], &mut stack, random) {
                    return true;
                }
                if sink(random, stack, true) {
                    return true;
                }
            }
            return false;
        }
        if self.modify(&modifiers, &mut stack, random) {
            return true;
        }
        sink(random, stack, emitted)
    }
    /// `NestedLootTable.createItemStack`: the entry's table rolls into
    /// `sink` wrapped with the entry's functions, so each stack takes the
    /// entry's functions (and everything downstream of them) before the
    /// next stack is created, as vanilla's stream does. A table already
    /// rolling further out adds nothing.
    pub(super) fn nested(&self, entry: &Value, random: &mut R, sink: &mut LootSink<'_, R>) -> bool {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return false;
        };
        let (name, table) = match &entry["value"] {
            Value::String(name) => {
                let name = full(name);
                let table = self.items.loot.get(&name);
                (Some(name), table)
            }
            // An inline table is its own node of the JSON that holds it: it cannot loop.
            inline @ Value::Object(_) => (None, Some(inline)),
            _ => return false,
        };
        let Some(table) = table else {
            return false;
        };
        let entered = name.as_deref().is_none_or(|name| {
            NESTED_ROLLS.with(|v| {
                let mut v = v.borrow_mut();
                let fresh = !v.iter().any(|n| n == name);
                if fresh {
                    v.push(name.to_owned());
                }
                fresh
            })
        });
        if !entered {
            return false;
        }
        // Stacks the nested roll emitted before throwing stay emitted
        // (each already took the entry's and downstream modifiers as it
        // was created, as in vanilla and the world engine); a throw from
        // any of them unwinds the inner roll and aborts the outer one.
        let mut entry_sink = |random: &mut R, mut stack: ItemStack, _emitted: bool| -> bool {
            if self.modify(&entry["modifier"], &mut stack, random) {
                return true;
            }
            sink(random, stack, true)
        };
        let aborted = self.evaluate_inner(table, random, &mut entry_sink);
        if name.is_some() {
            NESTED_ROLLS.with(|v| v.borrow_mut().pop());
        }
        aborted
    }
    /// An enchantment function's `options` (`HolderSet`): a tag, a list or
    /// one id; every enchantment when absent (`registryAccess().listElements`).
    pub(super) fn enchant_pool(e: &crate::enchant::Enchantments, options: &Value) -> Vec<Arc<str>> {
        match options {
            Value::String(s) => match s.strip_prefix('#') {
                Some(tag) => e.tag(&loot_namespaced(tag)).to_vec(),
                None => vec![Arc::from(loot_namespaced(s))],
            },
            Value::Array(a) => a
                .iter()
                .filter_map(|x| Some(Arc::from(loot_namespaced(x.as_str()?))))
                .collect(),
            _ => e.list.iter().map(|x| Arc::clone(&x.id)).collect(),
        }
    }
}
