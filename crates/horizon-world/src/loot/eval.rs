//! Loot context evaluation: number providers, conditions, pool rolling and entry expansion.
use super::*;

/// Util.shuffle.
pub(super) fn shuffle<T>(list: &mut [T], random: &mut impl RandomSource) {
    for i in (2..=list.len()).rev() {
        let j = random.next_int_bound(i as i32).unwrap_or(0) as usize;
        list.swap(i - 1, j);
    }
}

/// Mth.nextInt.
pub(super) fn next_int(random: &mut impl RandomSource, min: i32, max: i32) -> i32 {
    if min >= max {
        min
    } else {
        random.next_int_bound(max - min + 1).unwrap_or(0) + min
    }
}
/// LootTable.shuffleAndSplitItems.
pub(super) fn shuffle_and_split(
    result: &mut Vec<LootStack>,
    slots: usize,
    random: &mut impl RandomSource,
) {
    let mut splittable = Vec::new();
    result.retain(|s| {
        if s.is_empty() {
            false
        } else if s.count > 1 {
            splittable.push(s.clone());
            false
        } else {
            true
        }
    });
    while slots as i64 - result.len() as i64 - splittable.len() as i64 > 0 && !splittable.is_empty()
    {
        let index = next_int(random, 0, splittable.len() as i32 - 1) as usize;
        let mut stack = splittable.remove(index);
        let remove = next_int(random, 1, stack.count / 2).min(stack.count);
        let mut copy = stack.clone();
        copy.count = remove;
        stack.count -= remove;
        if stack.count > 1 && random.next_boolean() {
            splittable.push(stack);
        } else {
            result.push(stack);
        }
        if copy.count > 1 && random.next_boolean() {
            splittable.push(copy);
        } else {
            result.push(copy);
        }
    }
    result.append(&mut splittable);
    shuffle(result, random);
}

pub(super) struct Context<'a, 'r, R> {
    pub(super) query: std::rc::Rc<query::LootQuery>,
    pub(super) data: &'a LootData,
    pub(super) random: &'r mut R,
    pub(super) biome: Option<&'a str>,
    pub(super) visited: Vec<String>,
    /// LootContext.getLuck.
    pub(super) luck: f32,
    /// A fishing hook's `is_open_water` for `entity_properties` (None: no entity).
    pub(super) open_water: Option<bool>,
    /// The entity, damage source and killer parameters.
    pub(super) entity: Option<&'a EntityLootParams>,
    /// Asked for a death's enchantment levels; None for every other roll.
    pub(super) enchanted_level: Option<&'a mut EnchantedLevel<'a, R>>,
    /// `LootContextParams.ORIGIN` of the roll when the parameters named
    /// one: the fallback `location_check` tests when no place was captured
    /// around the roll.
    pub(super) origin: Option<[f64; 3]>,
    /// `LootContextParams.ENCHANTMENT_LEVEL`: the level of the enchantment
    /// whose effect this roll is evaluating (0 outside one), read by the
    /// `enchantment_level` number provider.
    pub(super) enchant_level: i32,
    /// A vanilla throw out of the roll (`RandomSource.nextInt` on a
    /// non-positive wrapped weight total, `WeightedRandom` on an
    /// out-of-range enchantment total). Vanilla propagates the exception
    /// out of `getRandomItemsRaw`, so no further draws happen and stacks
    /// already handed to the consumer stay handed over. Horizon returns
    /// those partial stacks instead of unwinding: once set, every loop
    /// below stops, no further stack is emitted, and the random is left
    /// exactly where the throw point left it (zero draws consumed by the
    /// throwing draw itself).
    pub(super) thrown: bool,
}
pub(super) type Sink<'s, R> = dyn FnMut(&mut Context<'_, '_, R>, LootStack) + 's;

impl<'a, R: RandomSource> Context<'a, '_, R> {
    /// A `LootContext.EntityTarget` parameter.
    pub(super) fn target(&self, name: &str) -> Option<&'a LootEntity> {
        let p = self.entity?;
        match name {
            "this" => Some(&p.this),
            "attacker" => p.damage.as_ref()?.source.as_ref(),
            "direct_attacker" => p.damage.as_ref()?.direct.as_ref(),
            "attacking_player" => p.player.as_ref(),
            _ => None,
        }
    }
    /// The `ATTACKING_ENTITY` parameter when it is a living entity.
    pub(super) fn living_attacker(&self) -> Option<&LootEntity> {
        self.target("attacker").filter(|a| a.living)
    }
    /// The level `EnchantedCountIncreaseFunction` and
    /// `LootItemRandomChanceWithEnchantedBonusCondition` use: the living
    /// attacker's (0 without one), then what the death's `enchanted_level`
    /// makes of it, up to what a table reads.
    pub(super) fn attacker_level(&mut self, enchantment: &str) -> i32 {
        let enchantment = &*full(enchantment);
        let data = self.data;
        let level = self
            .living_attacker()
            .map_or(0, |a| data.enchantment_level(enchantment, a));
        let level = match &mut self.enchanted_level {
            Some(ask) => ask(self.random, enchantment, level),
            None => level,
        };
        level.min(MAX_LOOT_LEVEL)
    }
    /// The `equipment_drops` effects on one entity's equipment
    /// (`runIterationOnEquipment`), for the given `enchanted` target.
    pub(super) fn equipment_drops(
        &mut self,
        holder: &LootEntity,
        enchanted: &str,
        chance: &mut f32,
    ) {
        let data = self.data;
        for slot in EQUIPMENT_SLOTS {
            let Some(stack) = holder.item(slot) else {
                continue;
            };
            for (name, level) in &stack.enchantments {
                let Some(e) = data.enchantments.iter().find(|e| &e.name == name) else {
                    continue;
                };
                if !e.slots.iter().any(|g| slot_in_group(slot, g)) {
                    continue;
                }
                for effect in e.effects["minecraft:equipment_drops"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if effect["enchanted"].as_str() != Some(enchanted)
                        || effect["affected"].as_str().unwrap_or("victim") != "victim"
                    {
                        continue;
                    }
                    // The effect's own level is ENCHANTMENT_LEVEL here.
                    self.enchant_level = *level;
                    if !effect["requirements"].is_null() && !self.condition(&effect["requirements"])
                    {
                        continue;
                    }
                    *chance = apply_value_effect(&effect["effect"], *level, self.random, *chance);
                }
            }
        }
    }
    /// EntityPredicate.matches (false without an entity): vanilla's
    /// `LootItemEntityPropertyCondition.test` passes the roll's level and
    /// ORIGIN, which the captured place carries.
    pub(super) fn entity_matches(&self, p: &Value, e: Option<&LootEntity>) -> bool {
        let place = current_native_loot_place();
        self.data.entity_matches_at(p, e, place.as_deref())
    }

    /// `LocationCheck.test` / `LocationPredicate.matches`: the predicate at
    /// `ORIGIN + offset`. A field whose data the roll did not capture fails;
    /// it is never taken as unconstrained.
    pub(super) fn location_matches(&self, c: &Value) -> bool {
        // The captured place, else the parameters' ORIGIN alone: a death's
        // `damageContext` carries the victim's position even where no place
        // was captured around the roll, so a position predicate still tests
        // there (fields only a place can answer fail).
        let place = current_native_loot_place().or_else(|| {
            self.origin.map(|origin| {
                Arc::new(LootPlace {
                    origin: Some(origin),
                    ..Default::default()
                })
            })
        });
        evaluate_location_check(c, place.as_deref(), self.biome, &|registry, value| {
            self.data.holder_set(registry, value)
        })
    }
    /// A number provider. An unknown type gives 0, as in items.rs `number`
    /// (a data pack's typo yields nothing rather than a full roll).
    pub(super) fn int(&mut self, v: &Value) -> i32 {
        match v {
            Value::String(id) => number_math::named(id, true, |v| self.int(v)).unwrap_or(0),
            Value::Number(_) => int_value(v).unwrap_or(0) as i32,
            Value::Object(_) => match &*full(v["type"].as_str().unwrap_or("")) {
                "minecraft:conditional"
                | "minecraft:number_dispatcher"
                | "minecraft:weighted_list" => {
                    self.chosen_number(v).map_or(0, |(_level, v)| self.int(v))
                }
                "minecraft:constant" => self.int(&v["value"]),
                "minecraft:uniform" => {
                    let min = self.int(&v["min"]);
                    let max = self.int(&v["max"]);
                    next_int(self.random, min, max)
                }
                "minecraft:binomial" => {
                    let n = self.int(&v["n"]);
                    let p = self.float(&v["p"]);
                    (0..n).filter(|_| self.random.next_float() < p).count() as i32
                }
                // `EnchantmentLevelProvider`, rounded as `Math.round` does.
                "minecraft:enchantment_level" => {
                    horizon_core::jmath::round_f32(level_value(&v["amount"], self.enchant_level))
                }
                "minecraft:from_float" => number_math::from_float(self.float(&v["input"])),
                _ => number_math::int(v, |x| self.int(x)).unwrap_or(0),
            },
            _ => 0,
        }
    }
    /// The provider a `conditional`, a `number_dispatcher` or a
    /// `weighted_list` picks; none reads as 0. The level is held while the
    /// chosen provider is read, which may choose again.
    pub(super) fn chosen_number<'v>(
        &mut self,
        v: &'v Value,
    ) -> Option<(nesting::Level, &'v Value)> {
        let level = nesting::enter()?;
        let chosen = match &*full(v["type"].as_str()?) {
            "minecraft:conditional" if self.condition(&v["condition"]) => v.get("on_true"),
            "minecraft:conditional" => v.get("on_false"),
            "minecraft:number_dispatcher" => v["cases"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|case| self.condition(&case["condition"]))
                .map_or(v.get("default"), |case| case.get("value")),
            _ => {
                let entries = v["distribution"].as_array()?;
                // Codec.INT cuts a decimal weight, so 0.5 is 0.
                let weight = |e: &Value| match &e["weight"] {
                    Value::Null => 1,
                    weight => int_value(weight).unwrap_or(0).max(0),
                };
                // `WeightedRandom.getTotalWeight` refuses a total past an int.
                let total =
                    i32::try_from(entries.iter().map(weight).fold(0, i64::saturating_add)).ok()?;
                if total == 0 {
                    return None;
                }
                let mut pick = i64::from(self.random.next_int_bound(total).unwrap_or(0));
                let chosen = entries.iter().find(|e| {
                    pick -= weight(e);
                    pick < 0
                })?;
                chosen.get("data")
            }
        }?;
        Some((level, chosen))
    }
    pub(super) fn float(&mut self, v: &Value) -> f32 {
        match v {
            Value::String(id) => number_math::named(id, false, |v| self.float(v)).unwrap_or(0.0),
            Value::Number(n) => n.as_f64().unwrap_or(0.) as f32,
            Value::Object(_) => match &*full(v["type"].as_str().unwrap_or("")) {
                "minecraft:conditional"
                | "minecraft:number_dispatcher"
                | "minecraft:weighted_list" => self
                    .chosen_number(v)
                    .map_or(0., |(_level, v)| self.float(v)),
                "minecraft:constant" => self.float(&v["value"]),
                "minecraft:uniform" => {
                    let min = self.float(&v["min"]);
                    let max = self.float(&v["max"]);
                    if min >= max {
                        min
                    } else {
                        self.random.next_float() * (max - min) + min
                    }
                }
                // `EnchantmentLevelProvider`: its amount at the level the
                // evaluated enchantment carries as ENCHANTMENT_LEVEL.
                "minecraft:enchantment_level" => level_value(&v["amount"], self.enchant_level),
                "minecraft:from_int" => self.int(&v["input"]) as f32,
                _ => number_math::float(v, |x| self.float(x)).unwrap_or(0.),
            },
            _ => 0.,
        }
    }
    pub(super) fn condition(&mut self, c: &Value) -> bool {
        let Some(_level) = nesting::enter() else {
            return false;
        };
        if let Some(holds) =
            query::condition(c, &self.query, self.query.tool.as_ref(), |item, ability| {
                crate::native_load_hooks::item_ability_default(item, ability, self.data)
            })
        {
            return holds;
        }
        let data = self.data;
        match c {
            Value::Null => true,
            Value::Array(list) => list.iter().all(|c| self.condition(c)),
            Value::String(id) => {
                let id = &*full(id);
                data.predicates.get(id).is_some_and(|p| {
                    nesting::follow("predicate", id).is_some_and(|_active| self.condition(p))
                })
            }
            Value::Object(_) => match &*full(c["type"].as_str().unwrap_or("")) {
                "minecraft:inverted" => !self.condition(&c["term"]),
                "minecraft:all_of" => c["terms"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .all(|t| self.condition(t)),
                "minecraft:any_of" => c["terms"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|t| self.condition(t)),
                "minecraft:entity_properties" if self.entity.is_some() => {
                    let target = self.target(c["entity"].as_str().unwrap_or("this"));
                    c["predicate"].is_null() || self.entity_matches(&c["predicate"], target)
                }
                // FishingHookPredicate: the only entity property a hook has.
                "minecraft:entity_properties" => {
                    let predicate = &c["predicate"];
                    let fishing = &predicate["minecraft:type_specific/fishing_hook"];
                    let only_hook = predicate.as_object().is_some_and(|o| o.len() == 1);
                    match self.open_water {
                        Some(open) if only_hook && fishing.is_object() => fishing["in_open_water"]
                            .as_bool()
                            .is_none_or(|want| want == open),
                        _ => false,
                    }
                }
                "minecraft:killed_by_player" => self.entity.is_some_and(|p| p.player.is_some()),
                "minecraft:random_chance_with_enchanted_bonus" => {
                    let level = self.attacker_level(c["enchantment"].as_str().unwrap_or(""));
                    let chance = if level > 0 {
                        level_value(&c["enchanted_chance"], level)
                    } else {
                        c["unenchanted_chance"].as_f64().unwrap_or(0.) as f32
                    };
                    self.random.next_float() < chance
                }
                // DamageSourcePredicate (false without a damage source).
                "minecraft:damage_source_properties" => {
                    let Some(damage) = self.entity.and_then(|p| p.damage.as_ref()) else {
                        return false;
                    };
                    let p = &c["predicate"];
                    let tags_ok = p["tags"].as_array().into_iter().flatten().all(|t| {
                        let has = data
                            .holder_set("damage_type", &t["id"])
                            .iter()
                            .any(|id| loot_id(id) == damage.kind);
                        has == t["expected"].as_bool().unwrap_or(false)
                    });
                    tags_ok
                        && (p["direct_entity"].is_null()
                            || self.entity_matches(&p["direct_entity"], damage.direct.as_ref()))
                        && (p["source_entity"].is_null()
                            || self.entity_matches(&p["source_entity"], damage.source.as_ref()))
                        && p["is_direct"].as_bool().is_none_or(|want| {
                            let direct = damage.is_direct.unwrap_or_else(|| {
                                match (&damage.source, &damage.direct) {
                                    (Some(a), Some(b)) => a.kind == b.kind,
                                    (None, None) => true,
                                    _ => false,
                                }
                            });
                            direct == want
                        })
                }
                // EntityHasScoreCondition: the entity has a score in range in
                // each objective, tested in turn. No score fails, and so does a
                // bound this engine cannot read.
                "minecraft:entity_scores" => {
                    let target = self.target(c["entity"].as_str().unwrap_or(""));
                    let Some(entity) = target else {
                        return false;
                    };
                    let mut wanted = c["scores"].as_object().into_iter().flatten();
                    wanted.all(|(objective, range)| {
                        entity.scores.get(objective).is_some_and(|&score| {
                            number_math::readable_range(range)
                                && value_in_range(range, &score.into(), |v| self.int(v))
                        })
                    })
                }
                // IntValueCheck and FloatValueCheck: the value drawn first,
                // then the bounds it is tested against.
                "minecraft:int_value_check" => {
                    value_in_range(&c["test"], &c["value"], |v| self.int(v))
                }
                "minecraft:float_value_check" => {
                    value_in_range(&c["test"], &c["value"], |v| self.float(v))
                }
                "minecraft:random_chance" => {
                    let chance = self.float(&c["chance"]);
                    self.random.next_float() < chance
                }
                // ExplosionCondition: no roll of this engine carries an
                // EXPLOSION_RADIUS, and without one it always holds.
                "minecraft:survives_explosion" => true,
                "minecraft:location_check" => self.location_matches(c),
                "minecraft:time_check" | "minecraft:weather_check" => {
                    let place = current_native_loot_place();
                    level_checks::evaluate_level_check(c, place.as_deref(), &mut |v| {
                        Some(self.int(v))
                    })
                }
                // BonusLevelTableCondition: `chances[min(level, len - 1)]`, at level 0
                // when the roll has no tool.
                "minecraft:table_bonus" => {
                    let enchantment = loot_id(c["enchantment"].as_str().unwrap_or(""));
                    let tool = self.query.tool.as_ref();
                    let level = tool.map_or(0, |tool| item_level(tool, &enchantment));
                    let chances = c["chances"].as_array().map_or(&[][..], Vec::as_slice);
                    let at = (level.max(0) as usize).min(chances.len().saturating_sub(1));
                    let chance = chances.get(at).and_then(Value::as_f64).unwrap_or(0.) as f32;
                    self.random.next_float() < chance
                }
                // `EnchantmentActiveCheck.test`: the ENCHANTMENT_ACTIVE
                // parameter, absent from every loot context vanilla builds
                // (only `Enchantment.locationContext` sets it), and absent
                // is false whatever `active` asks.
                "minecraft:enchantment_active_check" => false,
                // A mod's own kind: the hook answers; a bare type name is
                // minecraft's own and an unknown one fails.
                k if k.contains(':') && !k.starts_with("minecraft:") => {
                    let mut holds = false;
                    let tags = self.data;
                    native_invoke_loot_condition(k, c, &self.native_ctx(), &mut holds, tags);
                    holds
                }
                // An unknown type fails, as in items.rs `condition`.
                _ => false,
            },
            _ => false,
        }
    }
    /// LootTable.getRandomItemsRaw.
    pub(super) fn table_raw(&mut self, name: &str, table: &Value, sink: &mut Sink<'_, R>) {
        let Some(_level) = nesting::enter() else {
            return;
        };
        // Only a named table can form a loop: an inline one is its own node of the JSON that
        // holds it, so nothing tracks it.
        let named = name != "<inline>";
        if self.thrown || named && self.visited.iter().any(|v| v == name) {
            return;
        }
        if named {
            self.visited.push(name.to_owned());
        }
        let table_modifier = &table["modifier"];
        for pool in table["pools"].as_array().into_iter().flatten() {
            if self.thrown {
                break;
            }
            if !pool["condition"].is_null() && !self.condition(&pool["condition"]) {
                continue;
            }
            // LootPool.addRandomItems: `rolls.getInt` draws before
            // `bonusRolls.getFloat`.
            let base = self.int(&pool["rolls"]);
            let bonus = if pool["bonus_rolls"].is_null() {
                0.0
            } else {
                self.float(&pool["bonus_rolls"])
            };
            let rolls = base + (bonus * self.luck).floor() as i32;
            for _ in 0..rolls {
                if self.thrown {
                    break;
                }
                self.add_random_item(pool, &mut |c, stack| {
                    let stack = c.modify(&pool["modifier"], stack);
                    if c.thrown {
                        return;
                    }
                    let stack = c.modify(table_modifier, stack);
                    if c.thrown {
                        return;
                    }
                    sink(c, stack);
                });
            }
        }
        if named {
            self.visited.pop();
        }
    }
    /// LootPool.addRandomItem.
    pub(super) fn add_random_item(&mut self, pool: &Value, sink: &mut Sink<'_, R>) {
        let mut valid: Vec<Choice<'_>> = Vec::new();
        for entry in pool["entries"].as_array().into_iter().flatten() {
            self.expand(entry, &mut valid);
        }
        // The pool consumer keeps an entry iff its effective weight is
        // positive (see `expand`) and totals those weights in a Java
        // `int` (`MutableInt`), so the sum wraps.
        let luck = self.luck;
        let weight = |c: &Choice<'_>| Self::effective_weight(c.entry, luck);
        let total = valid
            .iter()
            .fold(0i32, |total, e| total.wrapping_add(weight(e)));
        if total == 0 || valid.is_empty() {
            return;
        }
        let chosen = if valid.len() == 1 {
            valid.swap_remove(0)
        } else if total < 0 {
            // `random.nextInt(total)` throws "Bound must be positive"
            // before drawing; abort the roll with no draw consumed.
            self.thrown = true;
            return;
        } else {
            let mut index = self.random.next_int_bound(total).unwrap_or(0);
            let Some(at) = valid.iter().position(|e| {
                index -= weight(e);
                index < 0
            }) else {
                return;
            };
            valid.swap_remove(at)
        };
        self.create(&chosen, sink);
    }
    /// `EntryBase.getWeight`: `max(floor(weight + quality * luck), 0)`, the
    /// float-to-int conversion saturating as Java's does.
    pub(super) fn effective_weight(entry: &Value, luck: f32) -> i32 {
        let w = int_value(&entry["weight"]).unwrap_or(1) as f32
            + int_value(&entry["quality"]).unwrap_or(0) as f32 * luck;
        w.floor().max(0.0) as i32
    }
    /// LootPoolEntryContainer.expand: the singleton entries that can run.
    /// One `set_contents` entry expanded the way
    /// `LootPoolEntryContainer.expand` expands it for that function: each
    /// entry produces its stacks (weighted pools are not picked from),
    /// `alternatives` stops at the first producing child and `empty`
    /// produces nothing. Returns whether the entry produced, for
    /// `alternatives`. `dynamic` and `slots` entries are not expanded.
    pub(super) fn contents_entry(&mut self, entry: &Value, out: &mut Vec<LootStack>) -> bool {
        let Some(_level) = nesting::enter() else {
            return false;
        };
        if self.thrown {
            return false;
        }
        if !entry["condition"].is_null() && !self.condition(&entry["condition"]) {
            return false;
        }
        let data = self.data;
        let emit = |this: &mut Self, stack: LootStack, out: &mut Vec<LootStack>| {
            let stack = this.modify(&entry["modifier"], stack);
            data.split(stack, out);
        };
        match &*full(entry["type"].as_str().unwrap_or("")) {
            "minecraft:item" => {
                let name = full(entry["name"].as_str().unwrap_or("minecraft:air"));
                emit(self, LootStack::new(&name), out);
                true
            }
            "minecraft:tag" => {
                let items = data.holder_set("item", &entry["items"]);
                // Expanded, `expand` yields one singleton per item and the
                // contents function runs each; unexpanded, the one singleton
                // emits every item. Either way every item is emitted and no
                // draw is taken (pinned by loot_empty_positions), except an
                // expanded empty tag, which expands to nothing.
                if entry["expand"].as_bool().unwrap_or(false) && items.is_empty() {
                    return false;
                }
                for item in &items {
                    emit(self, LootStack::new(item), out);
                }
                true
            }
            "minecraft:loot_table" => {
                let mut rolled: Vec<LootStack> = Vec::new();
                match &entry["value"] {
                    Value::String(name) => {
                        let name = &*full(name);
                        if let Some(table) = data.tables.get(name) {
                            self.table_raw(name, table, &mut |_, stack| rolled.push(stack));
                        }
                    }
                    inline @ Value::Object(_) => {
                        self.table_raw("<inline>", inline, &mut |_, stack| rolled.push(stack))
                    }
                    _ => {}
                }
                for stack in rolled {
                    emit(self, stack, out);
                }
                true
            }
            "minecraft:alternatives" => entry["children"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|c| self.contents_entry(c, out)),
            "minecraft:group" => {
                for c in entry["children"].as_array().into_iter().flatten() {
                    self.contents_entry(c, out);
                }
                true
            }
            "minecraft:sequence" => {
                for c in entry["children"].as_array().into_iter().flatten() {
                    if !self.contents_entry(c, out) {
                        return false;
                    }
                }
                true
            }
            // An empty entry expands successfully and emits nothing, as
            // it does for a pool: expansion success is not stack count,
            // so `alternatives` stops here rather than falling through.
            "minecraft:empty" => true,
            _ => false,
        }
    }
    pub(super) fn expand<'v>(&mut self, entry: &'v Value, out: &mut Vec<Choice<'v>>) -> bool {
        let Some(_level) = nesting::enter() else {
            return false;
        };
        if !entry["condition"].is_null() && !self.condition(&entry["condition"]) {
            return false;
        }
        let children = || entry["children"].as_array().into_iter().flatten();
        match &*full(entry["type"].as_str().unwrap_or("")) {
            "minecraft:alternatives" => children().any(|c| self.expand(c, out)),
            "minecraft:group" => {
                for c in children() {
                    self.expand(c, out);
                }
                true
            }
            "minecraft:sequence" => {
                for c in children() {
                    if !self.expand(c, out) {
                        return false;
                    }
                }
                true
            }
            // The pool consumer keeps a singleton iff its effective weight
            // (`EntryBase.getWeight`, with luck) is positive, so the raw
            // weight must not pre-filter here: a raw-positive entry can be
            // lucked to zero, and a raw-zero entry can be lucked positive.
            "minecraft:item" | "minecraft:empty" | "minecraft:loot_table" => {
                if Self::effective_weight(entry, self.luck) > 0 {
                    out.push(Choice { entry, item: None });
                }
                true
            }
            // TagEntry: one choice per item when expanded, else one for all.
            "minecraft:tag" => {
                if entry["expand"].as_bool().unwrap_or(false) {
                    let items = self.data.holder_set("item", &entry["items"]);
                    if Self::effective_weight(entry, self.luck) > 0 {
                        for item in items {
                            out.push(Choice {
                                entry,
                                item: Some(item),
                            });
                        }
                    }
                    true
                } else {
                    if Self::effective_weight(entry, self.luck) > 0 {
                        out.push(Choice { entry, item: None });
                    }
                    true
                }
            }
            _ => false,
        }
    }
    /// LootPoolEntry.createItemStack with the entry's modifier.
    pub(super) fn create(&mut self, choice: &Choice<'_>, sink: &mut Sink<'_, R>) {
        let entry = choice.entry;
        let modifier = &entry["modifier"];
        let mut out = |c: &mut Context<'_, '_, R>, stack: LootStack| {
            if c.thrown {
                return;
            }
            let stack = c.modify(modifier, stack);
            if !c.thrown {
                sink(c, stack);
            }
        };
        match &*full(entry["type"].as_str().unwrap_or("")) {
            "minecraft:item" => {
                let name = full(entry["name"].as_str().unwrap_or("minecraft:air"));
                out(self, LootStack::new(&name));
            }
            "minecraft:tag" => match &choice.item {
                Some(item) => out(self, LootStack::new(item)),
                None => {
                    for item in self.data.holder_set("item", &entry["items"]) {
                        out(self, LootStack::new(&item));
                    }
                }
            },
            "minecraft:loot_table" => match &entry["value"] {
                Value::String(name) => {
                    let name = &*full(name);
                    if let Some(table) = self.data.tables.get(name) {
                        self.table_raw(name, table, &mut out);
                    }
                }
                inline @ Value::Object(_) => self.table_raw("<inline>", inline, &mut out),
                _ => {}
            },
            _ => {}
        }
    }
}
/// A pool entry that can be chosen (an expanded tag entry names its item).
pub(super) struct Choice<'v> {
    pub(super) entry: &'v Value,
    pub(super) item: Option<String>,
}
