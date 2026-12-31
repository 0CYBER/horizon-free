use super::{
    Enchantment, EnchantmentProvider, Enchantments, ItemProps, NUMERIC_LEVELS, level_name,
};
use crate::item_data::Levels;
use crate::items::{ItemStack, Items};
use horizon_client_core::{lang, text::Text};
use horizon_core::nbt::Tag;
use horizon_core::random::{InvalidBound, RandomSource};
use std::sync::{Arc, atomic::Ordering};

impl Enchantments {
    pub fn tag(&self, name: &str) -> &[Arc<str>] {
        self.tag_members(name).unwrap_or(&[])
    }
    pub fn tag_members(&self, name: &str) -> Option<&[Arc<str>]> {
        self.tags
            .get(name.trim_start_matches('#'))
            .map(Vec::as_slice)
    }
    pub fn in_tag(&self, name: &str, id: &str) -> bool {
        self.tag(name).iter().any(|e| &**e == id)
    }
    /// `EnchantmentHelper.hasTag`: whether any enchantment on the stack is
    /// in the (data-driven) tag.
    pub fn has_tag(&self, stack: &ItemStack, name: &str) -> bool {
        stack
            .all_enchantments()
            .iter()
            .any(|(e, _)| self.in_tag(name, e))
    }
    pub fn is_curse(&self, id: &str) -> bool {
        self.in_tag("minecraft:curse", id)
    }
    pub fn translate(&self, key: &str) -> Option<&str> {
        self.lang.get(key).map(String::as_str)
    }
    pub fn props(&self, item: &str) -> Option<&ItemProps> {
        self.props.get(item)
    }
    pub fn enchantable(&self, item: &str) -> u32 {
        self.props(item).map_or(0, |p| p.enchantable)
    }
    /// `ItemStack.get(DataComponents.ENCHANTABLE)`: the stack's component,
    /// else the item's default; a removed component leaves none.
    pub fn enchantable_of(&self, stack: &ItemStack) -> u32 {
        let data = stack.data();
        if data.is_some_and(|d| d.other("!minecraft:enchantable").is_some()) {
            return 0;
        }
        if let Some(tag) = data.and_then(|d| d.other("minecraft:enchantable")) {
            return match tag.get("value") {
                Some(Tag::Byte(v)) => u32::try_from(i32::from(*v)),
                Some(Tag::Short(v)) => u32::try_from(i32::from(*v)),
                Some(Tag::Int(v)) => u32::try_from(*v),
                _ => Ok(0),
            }
            .unwrap_or(0);
        }
        self.enchantable(&stack.item)
    }
    /// Whether `item` matches an id / `#tag` list.
    pub fn item_in(items: &Items, specs: &[String], item: &str) -> bool {
        specs.iter().any(|spec| {
            crate::properties::item_matches(spec, item, |tag| items.item_in_tag(tag, item))
        })
    }
    /// `Enchantment.areCompatible`.
    pub fn compatible(&self, a: &str, b: &str) -> bool {
        if a == b {
            return false;
        }
        let excl = |x: &str, y: &str| self.get(x).is_some_and(|e| e.exclusive.contains(y));
        !excl(a, b) && !excl(b, a)
    }
    /// `Enchantment.getFullname` as plain text and whether it is a curse (red).
    pub fn full_name(&self, id: &str, level: u32) -> (String, bool) {
        let language = horizon_client_core::lang::current();
        self.full_name_in(language.as_deref(), id, level)
    }
    /// `Enchantment.getFullname` against `language`; `None` (no language loaded: a
    /// dedicated server, the probes) keeps the English names loaded above.
    pub fn full_name_in(
        &self,
        language: Option<&horizon_client_core::lang::Language>,
        id: &str,
        level: u32,
    ) -> (String, bool) {
        let numeric = NUMERIC_LEVELS.load(Ordering::Relaxed);
        self.full_name_with(language, id, level, numeric)
    }
    /// [`Enchantments::full_name_in`] with the level as a number when `numeric`.
    pub(super) fn full_name_with(
        &self,
        language: Option<&horizon_client_core::lang::Language>,
        id: &str,
        level: u32,
        numeric: bool,
    ) -> (String, bool) {
        let Some(e) = self.get(id) else {
            return (format!("{id} {}", level_name(level)), false);
        };
        let mut name = language
            .and_then(|language| language.get(&e.description_key))
            .unwrap_or(&e.description)
            .to_owned();
        if let Some(suffix) = self.level_suffix(e, language, level, numeric) {
            name.push(' ');
            name.push_str(&suffix);
        }
        (name, self.is_curse(id))
    }

    fn level_suffix(
        &self,
        enchantment: &Enchantment,
        language: Option<&lang::Language>,
        level: u32,
        numeric: bool,
    ) -> Option<String> {
        if level == 1 && enchantment.max_level == 1 {
            return None;
        }
        if numeric {
            return Some(level.to_string());
        }
        let key = format!("enchantment.level.{level}");
        if let Some(name) = language
            .and_then(|language| language.get(&key))
            .or_else(|| self.translate(&key))
        {
            Some(name.to_owned())
        } else if (1..=10).contains(&level) {
            Some(level_name(level))
        } else {
            Some(key)
        }
    }
    /// Tooltip lines for a level list, in `#tooltip_order` then remaining order.
    pub fn tooltip(&self, levels: &[(Arc<str>, u32)]) -> Vec<(String, bool)> {
        let language = lang::current();
        let numeric = NUMERIC_LEVELS.load(Ordering::Relaxed);
        self.ordered_tooltip(levels, |id, level| {
            self.full_name_with(language.as_deref(), id, level, numeric)
        })
    }

    /// The visible enchantment tooltip, with the description's translation key
    /// still on the root component so a mod can identify the line after localization.
    pub fn tooltip_text(&self, levels: &[(Arc<str>, u32)]) -> Vec<(Text, bool)> {
        let language = lang::current();
        let numeric = NUMERIC_LEVELS.load(Ordering::Relaxed);
        self.ordered_tooltip(levels, |id, level| {
            let Some(e) = self.get(id) else {
                return (Text::literal(format!("{id} {}", level_name(level))), false);
            };
            let mut name = if e.description_key.is_empty() {
                Text::literal(&e.description)
            } else {
                Text::translate_with_fallback(&e.description_key, &e.description, &[])
            };
            if let Some(suffix) = self.level_suffix(e, language.as_deref(), level, numeric) {
                name.push(format!(" {suffix}"));
            }
            (name, self.is_curse(id))
        })
    }

    fn ordered_tooltip<T>(
        &self,
        levels: &[(Arc<str>, u32)],
        mut line: impl FnMut(&str, u32) -> T,
    ) -> Vec<T> {
        let order = self.tag("minecraft:tooltip_order");
        let mut out = Vec::new();
        for id in order {
            if let Some((_, l)) = levels.iter().find(|(e, _)| e == id) {
                out.push(line(id, *l));
            }
        }
        for (id, l) in levels {
            if !order.contains(id) {
                out.push(line(id, *l));
            }
        }
        out
    }

    // ---- Enchanting table (EnchantmentHelper) ----

    /// `EnchantmentHelper.getEnchantmentCost`.
    pub fn enchantment_cost<R: RandomSource>(
        &self,
        random: &mut R,
        slot: usize,
        bookcases: i32,
        item: &str,
    ) -> i32 {
        self.enchantment_cost_with(random, slot, bookcases, self.enchantable(item))
    }
    /// `EnchantmentHelper.getEnchantmentCost` for a stack's own `ENCHANTABLE`.
    pub fn enchantment_cost_of<R: RandomSource>(
        &self,
        random: &mut R,
        slot: usize,
        bookcases: i32,
        stack: &ItemStack,
    ) -> i32 {
        self.enchantment_cost_with(random, slot, bookcases, self.enchantable_of(stack))
    }
    fn enchantment_cost_with<R: RandomSource>(
        &self,
        random: &mut R,
        slot: usize,
        bookcases: i32,
        enchantable: u32,
    ) -> i32 {
        if enchantable == 0 {
            return 0;
        }
        let bookcases = bookcases.min(15);
        let selected = next_int(random, 8) + 1 + (bookcases >> 1) + next_int(random, bookcases + 1);
        match slot {
            0 => (selected / 3).max(1),
            1 => selected * 2 / 3 + 1,
            _ => selected.max(bookcases * 2),
        }
    }
    /// `EnchantmentHelper.getAvailableEnchantmentResults`. A plain book defaults to eligible
    /// and a non-book defaults to `is_primary` (support checked before `primary_items`), both
    /// overridden by any `ItemPart::is_primary_item_for` answer stored on this snapshot
    /// ([`Self::primary_answers`]).
    pub fn available_results(
        &self,
        items: &Items,
        value: i32,
        item: &str,
        pool: &[Arc<str>],
    ) -> Vec<(Arc<str>, u32)> {
        let book = item == "minecraft:book";
        let mut out = Vec::new();
        for id in pool {
            let Some(e) = self.get(id) else { continue };
            if !self
                .primary_answers
                .answer(item, &e.id)
                .unwrap_or_else(|| book || self.is_primary(items, e, item))
            {
                continue;
            }
            for level in (1..=e.max_level).rev() {
                if value >= e.min_cost.calculate(level) && value <= e.max_cost.calculate(level) {
                    out.push((e.id.clone(), level));
                    break;
                }
            }
        }
        out
    }
    /// `WeightedRandom.getRandomItem`: the long total is checked before any
    /// draw -- over `i32::MAX` `getTotalWeight` throws, and a negative total
    /// throws in `getRandomItem`. Horizon has no exception to propagate on
    /// this surface, so those cases return `Err(InvalidBound)` with zero
    /// draws consumed and the caller aborts the selection.
    pub(super) fn weighted<R: RandomSource>(
        &self,
        random: &mut R,
        list: &[(Arc<str>, u32)],
    ) -> Result<Option<(Arc<str>, u32)>, InvalidBound> {
        let total: i64 = list
            .iter()
            .map(|(id, _)| self.get(id).map_or(0, |e| i64::from(e.weight)))
            .sum();
        if total < 0 || total > i64::from(i32::MAX) {
            return Err(InvalidBound);
        }
        if total == 0 {
            return Ok(None);
        }
        let mut index = i64::from(random.next_int_bound(total as i32)?);
        for (id, l) in list {
            index -= self.get(id).map_or(0, |e| i64::from(e.weight));
            if index < 0 {
                return Ok(Some((id.clone(), *l)));
            }
        }
        Ok(None)
    }
    /// `EnchantmentHelper.enchantItemFromProvider`: the provider named `id`
    /// enchants `stack`, as the picks its `upgrade`s leave. A missing
    /// provider leaves the stack unenchanted (vanilla's `lookupOrThrow`
    /// would fail the load, which the file parse already applied).
    /// `special` is the difficulty instance's special multiplier.
    pub fn enchant_from_provider<R: RandomSource>(
        &self,
        items: &Items,
        id: &str,
        random: &mut R,
        stack: &ItemStack,
        special: f32,
    ) -> Levels {
        let Some(provider) = self.providers.get(id) else {
            return Vec::new();
        };
        match provider {
            EnchantmentProvider::Single { enchantment, level } => {
                let Some(definition) = self.get(enchantment) else {
                    return Vec::new();
                };
                let sampled = level.sample(random).unwrap_or(1);
                // `Mth.clamp(sample, min, max)` on the signed sample: a
                // negative sample takes the minimum, never wraps to the
                // maximum through an unsigned cast.
                let lo = definition.min_level as i32;
                let hi = definition.max_level as i32;
                let level = if sampled < lo {
                    lo
                } else if sampled > hi {
                    hi
                } else {
                    sampled
                } as u32;
                vec![(enchantment.clone(), level)]
            }
            EnchantmentProvider::ByCost { pool, cost } => {
                let cost = cost.sample(random).unwrap_or(0);
                self.select(items, random, stack, cost, pool)
            }
            EnchantmentProvider::ByCostWithDifficulty {
                pool,
                min_cost,
                max_cost_span,
            } => {
                let top = min_cost + (special * *max_cost_span as f32) as i32;
                let cost = random
                    .next_int_between_inclusive(*min_cost, top)
                    .unwrap_or(*min_cost);
                self.select(items, random, stack, cost, pool)
            }
        }
    }
    /// Select enchantments using the stack's enchantable component.
    pub fn select<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        stack: &ItemStack,
        cost: i32,
        pool: &[Arc<str>],
    ) -> Levels {
        self.select_with_value(
            items,
            random,
            &stack.item,
            cost,
            pool,
            self.enchantable_of(stack),
        )
    }
    /// [`Self::select`] keeping the vanilla `WeightedRandom` throw: `Err`
    /// with zero draws consumed by the throwing pick, for loot modifier
    /// chains that abort the roll on it (see items `modifiers`).
    pub fn select_aborting<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        stack: &ItemStack,
        cost: i32,
        pool: &[Arc<str>],
    ) -> Result<Levels, InvalidBound> {
        self.select_with_value_aborting(
            items,
            random,
            &stack.item,
            cost,
            pool,
            self.enchantable_of(stack),
        )
    }
    /// Select with the enchantability of the stack after its component patch.
    pub fn select_with_value<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        item: &str,
        cost: i32,
        pool: &[Arc<str>],
        value: u32,
    ) -> Levels {
        self.select_with_value_aborting(items, random, item, cost, pool, value)
            .unwrap_or_default()
    }
    /// [`Self::select_with_value`] keeping the `WeightedRandom` throw.
    pub fn select_with_value_aborting<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        item: &str,
        cost: i32,
        pool: &[Arc<str>],
        value: u32,
    ) -> Result<Levels, InvalidBound> {
        let mut results = Vec::new();
        let Ok(value) = i32::try_from(value) else {
            return Ok(results);
        };
        if value == 0 {
            return Ok(results);
        }
        let bound = value / 4 + 1;
        let mut cost = cost
            .wrapping_add(1)
            .wrapping_add(next_int(random, bound))
            .wrapping_add(next_int(random, bound));
        let span = (random.next_float() + random.next_float() - 1.0) * 0.15;
        cost = ((cost as f32 + cost as f32 * span).round() as i32).max(1);
        let mut available = self.available_results(items, cost, item, pool);
        if !available.is_empty() {
            // A `WeightedRandom` throw propagates: the picks made so far
            // are discarded and no further draws happen.
            if let Some(first) = self.weighted(random, &available)? {
                results.push(first);
            }
            while next_int(random, 50) <= cost {
                if let Some((last, _)) = results.last() {
                    let last = last.clone();
                    available.retain(|(e, _)| self.compatible(&last, e));
                }
                if available.is_empty() {
                    break;
                }
                if let Some(next) = self.weighted(random, &available)? {
                    results.push(next);
                }
                cost /= 2;
            }
        }
        Ok(results)
    }
}

fn next_int<R: RandomSource>(random: &mut R, bound: i32) -> i32 {
    random.next_int_bound(bound.max(1)).unwrap_or(0)
}
