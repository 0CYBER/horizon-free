//! Villager trading: the data-driven `trade_set` / `villager_trade` registries,
//! offer generation (`AbstractVillager.addOffersFromTradeSet` with each
//! set's `RandomSequence`), `MerchantOffer` pricing, demand and stock, and the
//! `VillagerData` level thresholds. The villager entity itself is not part of
//! this module; anything that can trade calls [`Merchant`].
use crate::{
    enchant::Enchantments,
    items::{ItemStack, Items},
};
use horizon_core::identifier::full;
use horizon_core::random::{RandomSource, XoroshiroRandom, mix_stafford13, seed_from_hash};
use horizon_world::loot::PackOverlay;
mod offer;
pub use offer::{ItemCost, MerchantOffer};
use serde_json::Value;
use std::{collections::HashMap, path::Path, sync::Arc};

/// `VillagerData.NEXT_LEVEL_XP_THRESHOLDS`.
pub const LEVEL_XP: [i32; 5] = [0, 10, 70, 150, 250];
pub fn can_level_up(level: i32) -> bool {
    (1..5).contains(&level)
}
pub fn min_xp(level: i32) -> i32 {
    if can_level_up(level) {
        LEVEL_XP[level as usize - 1]
    } else {
        0
    }
}
pub fn max_xp(level: i32) -> i32 {
    if can_level_up(level) {
        LEVEL_XP[level as usize]
    } else {
        0
    }
}
/// A villager's or wandering trader's trading state (`AbstractVillager.offers`
/// and `Villager.villagerXp`); `None` on the mob until its offers are first asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trader {
    pub xp: i32,
    pub offers: Vec<MerchantOffer>,
    /// `lastRestockGameTime`, `numberOfRestocksToday` and `lastRestockCheckDay`.
    pub last_restock: i64,
    pub restocks_today: i32,
    pub check_day: i64,
    /// The offers are not made yet (vanilla's `offers` is null): they are
    /// generated when first asked for, keeping the experience.
    pub unset: bool,
}
impl Trader {
    fn update_demand(&mut self) {
        for o in &mut self.offers {
            o.update_demand();
        }
    }
    /// `Villager.shouldRestock`'s new-day test, before `lastRestockCheckDay`
    /// is stamped.
    pub fn restock_is_new_day(&self, game_time: i64, day: i64) -> bool {
        game_time > self.last_restock + 12000 || (self.check_day > 0 && day > self.check_day)
    }
    /// `Villager.allowedToRestock`.
    pub fn allowed_to_restock(&self, game_time: i64) -> bool {
        self.restocks_today == 0 || self.restocks_today < 2 && game_time > self.last_restock + 2400
    }
    /// Whether `shouldRestock` asks for the offers (`getOffers`, rolling a
    /// not-yet-made list): catch-up demand on a new day, or `needsToRestock`
    /// when restocking is allowed. When neither holds it returns without
    /// asking, so a never-traded villager's offers stay unrolled.
    pub fn restock_rolls_offers(&self, game_time: i64, day: i64) -> bool {
        self.restock_is_new_day(game_time, day) || self.allowed_to_restock(game_time)
    }
    /// `Villager.shouldRestock`.
    pub fn should_restock(&mut self, game_time: i64, day: i64) -> bool {
        let new_day = self.restock_is_new_day(game_time, day);
        self.check_day = day;
        if new_day {
            self.last_restock = game_time;
            // resetNumberOfRestocks / catchUpDemand.
            let missed = 2 - self.restocks_today;
            if missed > 0 {
                for o in &mut self.offers {
                    o.uses = 0;
                }
            }
            for _ in 0..missed {
                self.update_demand();
            }
            self.restocks_today = 0;
        }
        self.allowed_to_restock(game_time) && self.offers.iter().any(|o| o.uses > 0)
    }
    /// `Villager.restock`.
    pub fn restock(&mut self, game_time: i64) {
        self.update_demand();
        for o in &mut self.offers {
            o.uses = 0;
        }
        self.last_restock = game_time;
        self.restocks_today += 1;
    }
}

/// `Villager.updateSpecialPrices`: the reputation and Hero of the Village
/// discounts of a player, from scratch.
pub fn update_special_prices(offers: &mut [MerchantOffer], reputation: i32, hero: Option<i32>) {
    // 0.3F + 0.0625F * amplifier, widened from float.
    let hero_modifier = hero.map_or(0.0, |a| f64::from(0.3f32 + 0.0625f32 * a as f32));
    for offer in offers {
        offer.special_price_diff = 0;
        if reputation != 0 {
            offer.special_price_diff -= (reputation as f32 * offer.price_multiplier).floor() as i32;
        }
        if hero_modifier > 0.0 {
            let reduction =
                (hero_modifier * f64::from(offer.base_cost_a.stack.count)).floor() as i32;
            offer.special_price_diff -= reduction.max(1);
        }
    }
}
/// `MerchantOffers.getRecipeFor`: a hint past the first offer names the only
/// offer that may match; otherwise the first offer that fits.
pub fn recipe_for(
    offers: &[MerchantOffer],
    items: &Items,
    a: Option<&ItemStack>,
    b: Option<&ItemStack>,
    hint: Option<usize>,
) -> Option<usize> {
    if let Some(h) = hint
        && h > 0
        && h < offers.len()
    {
        return offers[h].satisfied_by(items, a, b).then_some(h);
    }
    offers.iter().position(|o| o.satisfied_by(items, a, b))
}
/// `MerchantContainer.updateSellItem`: (active offer, result).
pub fn sell_item(
    offers: &[MerchantOffer],
    items: &Items,
    a: Option<&ItemStack>,
    b: Option<&ItemStack>,
    hint: Option<usize>,
) -> (Option<usize>, Option<ItemStack>) {
    let (a, b) = if a.is_none() { (b, None) } else { (a, b) };
    if a.is_none() {
        return (None, None);
    }
    let mut found = recipe_for(offers, items, a, b, hint);
    let mut active = found;
    if found.is_none_or(|i| offers[i].out_of_stock()) {
        active = found;
        found = recipe_for(offers, items, b, a, hint);
    }
    match found {
        Some(i) if !offers[i].out_of_stock() => (Some(i), Some(offers[i].result.clone())),
        _ => (active, None),
    }
}

/// `RandomSequence(worldSeed ^ salt, id)` with the default salt 0.
pub fn sequence_random(world_seed: i64, id: &str) -> XoroshiroRandom {
    const SILVER: u64 = 0x6a09_e667_f3bc_c909;
    const GOLDEN: u64 = 0x9e37_79b9_7f4a_7c15;
    let lo = world_seed as u64 ^ SILVER;
    let hi = lo.wrapping_add(GOLDEN);
    let key = seed_from_hash(id);
    XoroshiroRandom::from_state(mix_stafford13(lo ^ key[0]), mix_stafford13(hi ^ key[1]))
}

/// What a trade screen's session changes besides the menu, for the caller.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// An experience orb of this value at the merchant (`rewardTradeXp`).
    Orb(i32),
    /// The villager reached this level (regeneration for 200 ticks).
    LevelUp(i32),
    /// A level-up rolled the offers from `start` on, which a mod wants to hear.
    OffersRolled { start: usize },
    /// A level-up recomputed the trading player's special prices.
    OffersRefreshed,
    /// `notifyTradeUpdated`: the merchant says yes (a result) or no, at
    /// this pitch.
    TradeUpdated(bool, f32),
    /// `MerchantMenu.playTradeSound` (a shift-clicked trade).
    TradeSound,
    /// A trade of this offer was made (`notifyTrade`), with the offer as
    /// it was right after that trade's use (before a level-up's prices).
    Traded(usize, Box<MerchantOffer>),
}
/// What the world lends a trading session for offers made while it is open.
#[derive(Clone, Copy)]
pub struct TradeEnv<'a> {
    pub trades: &'a Trades,
    pub enchantments: &'a Enchantments,
    pub maps: Option<&'a dyn MapMaker>,
}
/// The merchant side of an open trading screen: `AbstractVillager` /
/// `Villager` / `WanderingTrader` as `MerchantMenu` sees it (offers,
/// experience, level-ups, special prices for the trading player) and the
/// `MerchantContainer` state (selection hint, active offer, future xp).
#[derive(Clone, Debug)]
pub struct Session {
    pub offers: Vec<MerchantOffer>,
    pub xp: i32,
    pub level: i32,
    /// A villager (progress bar, restocks, level-ups), not a wandering trader.
    pub villager: bool,
    /// `Merchant.isClientSide`: a server's merchant on its client
    /// (`ClientSideMerchant`), which only predicts a trade's use and xp.
    pub client_side: bool,
    /// `minecraft:` ids of the profession and villager type.
    pub profession: String,
    pub variant: String,
    /// The merchant's own random (`rewardTradeXp`).
    pub random: horizon_core::random::LegacyRandom,
    pub origin: [f64; 3],
    /// The trading player's reputation and Hero of the Village amplifier.
    pub reputation: i32,
    pub hero: Option<i32>,
    /// Handles to the level's trade sets. Only levelling up draws from them.
    pub sequences: std::collections::BTreeMap<String, crate::random_sequences::Sequence>,
    pub selection_hint: usize,
    pub active: Option<usize>,
    pub future_xp: i32,
    /// `Mob.ambientSoundTime`.
    pub ambient_sound_time: i32,
    /// `Mob.getAmbientSoundInterval`.
    pub ambient_sound_interval: i32,
    /// `Villager.lastTradedPlayer` is set: the TRADE reputation event is due.
    pub last_traded: bool,
    /// A level-up's offers wait for the mods (`merchant_offers_rolled`): nothing is sold until
    /// they have been heard.
    pub unheard: bool,
    pub events: Vec<Event>,
}
impl Session {
    pub fn new(offers: Vec<MerchantOffer>, villager: bool) -> Self {
        Self {
            offers,
            xp: 0,
            level: 1,
            villager,
            client_side: false,
            profession: String::new(),
            variant: "minecraft:plains".into(),
            random: horizon_core::random::LegacyRandom::new(0),
            origin: [0.0; 3],
            reputation: 0,
            hero: None,
            sequences: Default::default(),
            selection_hint: 0,
            active: None,
            future_xp: 0,
            ambient_sound_time: 0,
            ambient_sound_interval: 80,
            last_traded: false,
            unheard: false,
            events: Vec::new(),
        }
    }
    /// Copy the trading mob's ambient sound clock and interval into this session.
    pub fn take_mob_clock(&mut self, mob: &crate::mobs::Mob) {
        self.ambient_sound_time = mob.ambient_timer;
        self.ambient_sound_interval = mob.ambient_interval();
    }
    /// `Merchant.showProgressBar` / `canRestock`.
    pub fn show_progress(&self) -> bool {
        self.villager
    }
    /// The trade sets whose sequences a villager of `profession` at `level`
    /// may draw while trading: those of the levels above it.
    pub fn sequences_needed(trades: &Trades, profession: &str, level: i32) -> Vec<String> {
        (level.saturating_add(1)..=5)
            .filter_map(|l| trades.sequence(&trades.set_for(profession, l)))
            .collect()
    }
    /// `Villager.updateSpecialPrices` for the trading player.
    pub fn update_special_prices(&mut self) {
        if self.villager {
            update_special_prices(&mut self.offers, self.reputation, self.hero);
        }
    }
    /// `AbstractVillager.notifyTrade`: the offer's use, then `rewardTradeXp`
    /// (and a level-up with its offers). True when the special prices were
    /// recomputed (the menu then updates its result).
    pub fn notify_trade(
        &mut self,
        index: usize,
        env: Option<&TradeEnv<'_>>,
        items: &Items,
    ) -> bool {
        let Some(offer) = self.offers.get_mut(index) else {
            return false;
        };
        offer.uses += 1;
        if self.client_side {
            // `ClientSideMerchant.notifyTrade`, then `MerchantResultSlot.onTake`'s
            // `overrideXp`: the server rewards the trade and says so.
            self.xp += offer.xp;
            return false;
        }
        let offer = offer.clone();
        self.ambient_sound_time = self.ambient_sound_interval.wrapping_neg();
        self.events
            .push(Event::Traded(index, Box::new(offer.clone())));
        let mut prices = false;
        if self.villager {
            let mut pop = 3 + self.random.next_int_bound(4).unwrap_or(0);
            self.xp += offer.xp;
            self.last_traded = true;
            if can_level_up(self.level) && self.xp >= max_xp(self.level) {
                self.level += 1;
                let start = self.offers.len();
                if let Some(env) = env {
                    let set = env.trades.set_for(&self.profession, self.level);
                    if env.trades.sets.contains_key(&set) {
                        let more = self.offers_from_set(env, items, &set);
                        self.offers.extend(more);
                        self.update_special_prices();
                        self.events.push(Event::OffersRefreshed);
                        prices = true;
                    }
                }
                if mod_api::__private::listened(mod_api::HookId::MerchantOffersRolled) {
                    self.unheard = true;
                    self.events.push(Event::OffersRolled { start });
                }
                self.events.push(Event::LevelUp(self.level));
                pop += 5;
            }
            if offer.reward_exp {
                self.events.push(Event::Orb(pop));
            }
        } else if offer.reward_exp {
            let pop = 3 + self.random.next_int_bound(4).unwrap_or(0);
            self.events.push(Event::Orb(pop));
        }
        prices
    }
    fn offers_from_set(
        &mut self,
        env: &TradeEnv<'_>,
        items: &Items,
        set: &str,
    ) -> Vec<MerchantOffer> {
        let Some(sequence) = env.trades.sequence(set) else {
            return Vec::new();
        };
        let Some(mut random) = self.sequences.remove(&sequence) else {
            return Vec::new();
        };
        let ctx = TradeContext {
            items,
            enchantments: env.enchantments,
            variant: &self.variant,
            origin: self.origin,
            maps: env.maps,
        };
        let out = env.trades.offers_from_set(&ctx, set, &mut random);
        self.sequences.insert(sequence, random);
        out
    }
    /// `AbstractVillager.notifyTradeUpdated` (`ClientSideMerchant`'s says nothing).
    pub fn notify_trade_updated(&mut self, has_result: bool) {
        let reset = self.ambient_sound_interval.wrapping_neg();
        if !self.client_side && self.ambient_sound_time > reset.wrapping_add(20) {
            self.ambient_sound_time = reset;
            let pitch = self.voice_pitch();
            self.events.push(Event::TradeUpdated(has_result, pitch));
        }
    }
    /// `LivingEntity.getVoicePitch` of an adult merchant.
    pub fn voice_pitch(&mut self) -> f32 {
        (self.random.next_float() - self.random.next_float()) * 0.2 + 1.0
    }
}

/// The trade registries.
#[derive(Clone)]
pub struct Trades {
    pub professions: std::sync::Arc<crate::mobs::villager::ResolvedProfessions>,
    pub trades: HashMap<String, Value>,
    /// villager_trade tags, ordered.
    pub tags: HashMap<String, Vec<String>>,
    pub sets: HashMap<String, Value>,
    /// potion tags, ordered (`set_random_potion` options).
    pub potion_tags: HashMap<String, Vec<String>>,
}
/// The `.json` files under `dir` as `minecraft:<path>` ids, through `json_folder` (from the
/// prepared data file when there is one); a file that doesn't parse is left out.
fn walk(dir: &Path, out: &mut HashMap<String, Value>) {
    let Ok(folder) = horizon_world::json_folder::read(dir) else {
        return;
    };
    for file in &folder.files {
        if let Ok(value) = serde_json::from_slice(file.bytes().unwrap_or_default()) {
            out.insert(format!("minecraft:{}", file.name), value);
        }
    }
}
impl Trades {
    /// Load from a resource root; `overlay` (the world's data packs'
    /// content files) merges over it, the way a pack stack layers
    /// (`SimpleJsonResourceReloadListener`, `TagLoader`).
    pub fn load(root: &Path, overlay: &horizon_world::loot::PackOverlay) -> Self {
        let data = root.join("data/minecraft");
        let (mut trades, mut sets) = (HashMap::new(), HashMap::new());
        walk(&data.join("villager_trade"), &mut trades);
        walk(&data.join("trade_set"), &mut sets);
        // A pack's filter hides the game's own files (`FallbackResourceManager`).
        trades.retain(|id, _| !overlay.hides_id("villager_trade", id));
        sets.retain(|id, _| !overlay.hides_id("trade_set", id));
        // The packs' trade files: a trade or set's top pack file replaces
        // the game's own (`SimpleJsonResourceReloadListener` sees one
        // resource per id), a tag's entries join in pack order with a
        // `replace` file dropping the lower sources' (`TagLoader.load`).
        for (id, files) in overlay.kind("villager_trade") {
            if let Ok(v) = serde_json::from_slice(PackOverlay::top(files)) {
                trades.insert(id.to_owned(), v);
            }
        }
        for (id, files) in overlay.kind("trade_set") {
            if let Ok(v) = serde_json::from_slice(PackOverlay::top(files)) {
                sets.insert(id.to_owned(), v);
            }
        }
        let tags =
            horizon_world::tag_layers::load_with_overlay(root, "villager_trade", overlay, |id| {
                trades.contains_key(id)
            })
            .unwrap_or_else(|e| {
                log::warn!("villager trade tags: {e}");
                HashMap::new()
            });
        let potion_tags =
            crate::items::load_tag_lists(root, "potion", overlay).unwrap_or_else(|e| {
                log::warn!("potion tags: {e}");
                HashMap::new()
            });
        Self {
            trades,
            tags,
            professions: std::sync::Arc::new(crate::mobs::villager::ResolvedProfessions::vanilla()),
            sets,
            potion_tags,
        }
    }
    /// The random sequence of a trade set (`TradeSet.randomSequence`).
    pub fn sequence(&self, set_id: &str) -> Option<String> {
        self.sets
            .get(set_id)?
            .get("random_sequence")?
            .as_str()
            .map(|id| full(id).into_owned())
    }
    /// Every trade set's random sequence, sorted.
    pub fn sequences(&self) -> Vec<String> {
        let mut v: Vec<String> = self.sets.keys().filter_map(|k| self.sequence(k)).collect();
        v.sort();
        v
    }
    /// `VillagerProfession.getTrades(level)`.
    pub fn set_for(&self, profession: &str, level: i32) -> String {
        self.professions
            .trade_key(profession, level)
            .unwrap_or("")
            .to_owned()
    }
    fn trade_list(&self, spec: &Value) -> Vec<String> {
        match spec {
            Value::String(s) => match s.strip_prefix('#') {
                Some(tag) => self.tags.get(tag).cloned().unwrap_or_default(),
                None => vec![s.clone()],
            },
            Value::Array(a) => a
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            _ => vec![],
        }
    }
    /// `AbstractVillager.addOffersFromTradeSet`.
    pub fn offers_from_set<R: RandomSource>(
        &self,
        ctx: &TradeContext<'_>,
        set_id: &str,
        random: &mut R,
    ) -> Vec<MerchantOffer> {
        let Some(set) = self.sets.get(set_id) else {
            return vec![];
        };
        let mut potential = self.trade_list(&set["trades"]);
        let amount = int_provider(&set["amount"], random);
        let duplicates = set["allow_duplicates"].as_bool().unwrap_or(false);
        let mut out = Vec::new();
        while (out.len() as i32) < amount && !potential.is_empty() {
            let roll = random.next_int_bound(potential.len() as i32).unwrap_or(0) as usize;
            let id = if duplicates {
                potential[roll].clone()
            } else {
                potential.remove(roll)
            };
            match self
                .trades
                .get(&id)
                .and_then(|t| self.offer_from(ctx, t, random))
            {
                Some(o) => out.push(o),
                None if duplicates => {
                    potential.remove(roll);
                }
                None => {}
            }
        }
        out
    }
}
/// What a villager trade's loot context provides.
pub struct TradeContext<'a> {
    pub items: &'a Items,
    pub enchantments: &'a Enchantments,
    /// Villager type (`minecraft:plains`, ...), for `merchant_predicate`.
    pub variant: &'a str,
    /// The merchant's position (the loot context's origin).
    pub origin: [f64; 3],
    /// Finds structures for exploration maps; None finds nothing.
    pub maps: Option<&'a dyn MapMaker>,
}
/// `ExplorationMapFunction`: `ServerLevel.findNearestMapStructure` and the
/// map it makes, for the world the merchant is in.
pub trait MapMaker {
    /// Stage maps and id reservations with a menu edit.
    fn with_staged(&self, edit: &mut dyn FnMut(&dyn MapMaker) -> bool) -> bool;
    /// The map for the nearest structure in `destination` (a structure tag)
    /// within `radius` chunks of `origin`, or the stack unchanged when none is
    /// found.
    fn exploration_map(
        &self,
        stack: ItemStack,
        map: &ExplorationMap,
        origin: [f64; 3],
    ) -> ItemStack;
}
/// An `exploration_map` function's settings.
pub use horizon_world::loot::ExplorationMap;
fn int_provider<R: RandomSource>(v: &Value, random: &mut R) -> i32 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0) as i32,
        Value::Object(o) => match &*full(o.get("type").and_then(Value::as_str).unwrap_or("")) {
            "minecraft:uniform" => {
                let (min, max) = (
                    o["min"].as_i64().unwrap_or(0) as i32,
                    o["max"].as_i64().unwrap_or(0) as i32,
                );
                if min >= max {
                    min
                } else {
                    min + random.next_int_bound(max - min + 1).unwrap_or(0)
                }
            }
            "minecraft:constant" => o["value"].as_i64().unwrap_or(0) as i32,
            // Sum: inputs in order, summed in a long and clamped.
            "minecraft:add" => {
                let mut total = 0i64;
                for input in o["inputs"].as_array().into_iter().flatten() {
                    total += i64::from(int_provider(input, random));
                }
                total.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
            }
            "minecraft:binomial" => {
                let n = int_provider(&o["n"], random);
                let p = float_provider(&o["p"], random);
                (0..n).filter(|_| random.next_float() < p).count() as i32
            }
            _ => o.get("value").and_then(Value::as_i64).unwrap_or(0) as i32,
        },
        _ => 0,
    }
}
fn float_provider<R: RandomSource>(v: &Value, random: &mut R) -> f32 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0) as f32,
        Value::Object(o) => match &*full(o.get("type").and_then(Value::as_str).unwrap_or("")) {
            "minecraft:uniform" => {
                let min = float_provider(&o["min"], random);
                let max = float_provider(&o["max"], random);
                // Mth.randomBetween
                random.next_float() * (max - min) + min
            }
            _ => o.get("value").and_then(Value::as_f64).unwrap_or(0.0) as f32,
        },
        _ => 0.0,
    }
}
/// `MobEffect.isInstantaneous`.
fn instantaneous(effect: &str) -> bool {
    matches!(
        effect,
        "minecraft:saturation" | "minecraft:instant_health" | "minecraft:instant_damage"
    )
}
fn cost<R: RandomSource>(items: &Items, v: &Value, additional: i32, random: &mut R) -> ItemCost {
    let id = v["id"].as_str().unwrap_or("minecraft:air");
    let max = items.get(id).map_or(64, |i| i.max_stack) as i32;
    // TradeCost.toItemCost evaluates the provider before adding the modifier's
    // price, including its random draws, then clamps to the item's stack size.
    let count = v.get("count").map_or(1, |v| int_provider(v, random));
    let count = count.wrapping_add(additional).clamp(0, max);
    let mut stack = ItemStack::new(id, count as u32);
    // `TradeCost.toItemCost` builds the payment stack from the trade's exact
    // component predicate (`DataComponentExactPredicate.asPatch`): potion
    // contents and stack limits both land on the cost, and the price clamp
    // reads the stack's own limit.
    if let Some(components) = v.get("components") {
        let (damage, extra) = crate::item_data::decode_components(Some(
            &crate::item_data::components_json_to_tag(components),
        ));
        stack.damage = damage;
        stack.extra = extra;
    }
    ItemCost { stack }
}
fn variant_ok(pred: &Value, variant: &str) -> bool {
    match &pred["predicate"]["minecraft:predicates"]["minecraft:villager/variant"] {
        Value::String(s) => s == variant,
        Value::Array(a) => a.iter().any(|x| x.as_str() == Some(variant)),
        _ => true,
    }
}
impl Trades {
    /// `VillagerTrade.getOffer`.
    pub fn offer_from<R: RandomSource>(
        &self,
        ctx: &TradeContext<'_>,
        t: &Value,
        random: &mut R,
    ) -> Option<MerchantOffer> {
        if let Some(p) = t.get("merchant_predicate")
            && !variant_ok(p, ctx.variant)
        {
            return None;
        }
        let gives = &t["gives"];
        let mut result = ItemStack::new(
            gives["id"].as_str()?,
            gives["count"].as_u64().unwrap_or(1) as u32,
        );
        let mut additional = 0;
        let modifiers: Vec<&Value> = match &t["given_item_modifier"] {
            Value::Array(a) => a.iter().collect(),
            v @ Value::Object(_) => vec![v],
            _ => vec![],
        };
        for m in modifiers {
            let (stack, extra) = self.apply_modifier(ctx, m, result, random)?;
            result = stack;
            additional += extra;
        }
        if let Some(Value::String(tag)) = t.get("double_trade_price_enchantments")
            && result
                .stored_enchantments()
                .iter()
                .any(|(e, _)| ctx.enchantments.in_tag(tag, e))
        {
            additional *= 2;
        }
        let a = cost(ctx.items, &t["wants"], additional, random);
        if a.stack.count < 1 {
            return None;
        }
        let b = t
            .get("additional_wants")
            .map(|w| cost(ctx.items, w, 0, random));
        if b.as_ref().is_some_and(|b| b.stack.count < 1) {
            return None;
        }
        let max_uses = match t.get("max_uses") {
            Some(v) => int_provider(v, random),
            None => 4,
        };
        let xp = match t.get("xp") {
            Some(v) => int_provider(v, random),
            None => 1,
        };
        let discount = match t.get("reputation_discount") {
            Some(v) => float_provider(v, random),
            None => 0.0,
        };
        Some(MerchantOffer {
            base_cost_a: a,
            cost_b: b,
            result,
            uses: 0,
            max_uses: max_uses.max(1),
            reward_exp: true,
            special_price_diff: 0,
            demand: 0,
            price_multiplier: discount.max(0.0),
            xp: xp.max(0),
        })
    }
    /// The loot functions trades use; None discards the offer.
    fn apply_modifier<R: RandomSource>(
        &self,
        ctx: &TradeContext<'_>,
        m: &Value,
        stack: ItemStack,
        random: &mut R,
    ) -> Option<(ItemStack, i32)> {
        let e = ctx.enchantments;
        let pool = |options: &Value| -> Vec<Arc<str>> {
            match options {
                Value::String(s) if s.starts_with('#') => e.tag(s).to_vec(),
                Value::String(s) => vec![Arc::from(s.as_str())],
                Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(Arc::from)).collect(),
                _ => e.list.iter().map(|x| x.id.clone()).collect(),
            }
        };
        match &*full(m["type"].as_str().or(m["function"].as_str()).unwrap_or("")) {
            "minecraft:set_enchantments" => {
                // SetEnchantmentsFunction.run: transmute books with their
                // count/components intact, then set (rather than upgrade) levels.
                let mut out = if &*stack.item == "minecraft:book" {
                    stack.transmute("minecraft:enchanted_book", stack.count)
                } else {
                    stack
                };
                let mut levels = out.crafting_enchantments().to_vec();
                let add = m["add"].as_bool().unwrap_or(false);
                for (id, provider) in m["enchantments"].as_object().into_iter().flatten() {
                    let level = int_provider(provider, random);
                    let previous = if add {
                        levels
                            .iter()
                            .find(|(e, _)| &**e == id)
                            .map_or(0, |(_, l)| *l as i32)
                    } else {
                        0
                    };
                    crate::item_data::set_level(
                        &mut levels,
                        id,
                        previous.wrapping_add(level).clamp(0, 255) as u32,
                    );
                }
                out.set_crafting_enchantments(levels);
                Some((out, 0))
            }
            "minecraft:enchant_with_levels" => {
                let levels = int_provider(&m["levels"], random);
                // EnchantmentHelper.enchantItem on the loot context's random.
                let chosen = e.select(ctx.items, random, &stack, levels, &pool(&m["options"]));
                let mut out = if &*stack.item == "minecraft:book" {
                    ItemStack::new("minecraft:enchanted_book", stack.count)
                } else {
                    stack
                };
                for (id, l) in chosen {
                    out.enchant(&id, l);
                }
                let extra = if m["include_additional_cost_component"]
                    .as_bool()
                    .unwrap_or(false)
                    && levels > 0
                {
                    levels
                } else {
                    0
                };
                Some((out, extra))
            }
            "minecraft:enchant_randomly" => {
                let book = &*stack.item == "minecraft:book";
                let only_compatible = m["only_compatible"].as_bool().unwrap_or(true);
                let options: Vec<Arc<str>> = pool(&m["options"])
                    .into_iter()
                    .filter(|id| {
                        book || !only_compatible || e.can_enchant(ctx.items, id, &stack.item)
                    })
                    .collect();
                if options.is_empty() {
                    return Some((stack, 0));
                }
                let id = options[random.next_int_bound(options.len() as i32).unwrap_or(0) as usize]
                    .clone();
                let max = e.get(&id).map_or(1, |d| d.max_level) as i32;
                let level = if max <= 1 {
                    1
                } else {
                    1 + random.next_int_bound(max).unwrap_or(0)
                };
                let mut out = if book {
                    ItemStack::new("minecraft:enchanted_book", 1)
                } else {
                    stack
                };
                out.enchant(&id, level as u32);
                let extra = if m["include_additional_cost_component"]
                    .as_bool()
                    .unwrap_or(false)
                {
                    2 + random.next_int_bound(5 + level * 10).unwrap_or(0) + 3 * level
                } else {
                    0
                };
                Some((out, extra))
            }
            "minecraft:filtered" => {
                let filter = &m["item_filter"];
                let item_ok = filter["items"].as_str().is_none_or(|i| i == &*stack.item);
                let needs = |key: &str, have: bool| filter["predicates"].get(key).is_none() || have;
                let data = stack.data();
                let ok = item_ok
                    && needs("minecraft:enchantments", !stack.enchantments().is_empty())
                    && needs(
                        "minecraft:stored_enchantments",
                        !stack.stored_enchantments().is_empty(),
                    )
                    && needs(
                        "minecraft:dyed_color",
                        data.is_some_and(|d| d.dyed_color.is_some()),
                    )
                    && needs("minecraft:map_id", data.is_some_and(|d| d.map_id.is_some()));
                if ok {
                    Some((stack, 0))
                } else if m["on_fail"]["type"]
                    .as_str()
                    .is_some_and(|k| full(k) == "minecraft:discard")
                {
                    None
                } else {
                    Some((stack, 0))
                }
            }
            "minecraft:set_potion" => Some((
                stack.with_potion(m["id"].as_str().unwrap_or("minecraft:water")),
                0,
            )),
            "minecraft:discard" => None,
            "minecraft:set_random_dyes" => {
                let rolls = int_provider(&m["number_of_dyes"], random);
                if rolls <= 0 {
                    return Some((stack, 0));
                }
                let dyes: Vec<usize> = (0..rolls)
                    .map(|_| random.next_int_bound(16).unwrap_or(0) as usize)
                    .collect();
                // DyedItemColor.applyDyes: one item, the colours mixed in.
                let current = stack.data().and_then(|d| d.dyed_color);
                let mut out = ItemStack { count: 1, ..stack };
                out.data_mut().dyed_color = Some(crate::crafting::apply_dyes(current, &dyes));
                Some((out, 0))
            }
            "minecraft:set_random_potion" => {
                let options: Vec<String> = match &m["options"] {
                    Value::String(s) => match s.strip_prefix('#') {
                        Some(tag) => self.potion_tags.get(tag).cloned().unwrap_or_default(),
                        None => vec![s.clone()],
                    },
                    Value::Array(a) => a
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect(),
                    _ => vec![],
                };
                if options.is_empty() {
                    return Some((stack, 0));
                }
                let pick = random.next_int_bound(options.len() as i32).unwrap_or(0) as usize;
                Some((stack.with_potion(&options[pick]), 0))
            }
            "minecraft:set_stew_effect" => {
                let effects = m["effects"].as_array().cloned().unwrap_or_default();
                if &*stack.item != "minecraft:suspicious_stew" || effects.is_empty() {
                    return Some((stack, 0));
                }
                let entry =
                    &effects[random.next_int_bound(effects.len() as i32).unwrap_or(0) as usize];
                let effect = entry["type"].as_str().unwrap_or("").to_owned();
                let mut duration = int_provider(&entry["duration"], random);
                if !instantaneous(&effect) {
                    duration *= 20;
                }
                let mut out = stack;
                let d = out.data_mut();
                // SuspiciousStewEffects.withEffectAdded
                d.stew_effects.push((Arc::from(effect.as_str()), duration));
                Some((out, 0))
            }
            "minecraft:exploration_map" => {
                let Some(maps) = ctx.maps else {
                    return Some((stack, 0));
                };
                let map = ExplorationMap::from_json(m);
                Some((maps.exploration_map(stack, &map, ctx.origin), 0))
            }
            _ => Some((stack, 0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn items() -> Items {
        Items::for_tests(HashMap::new())
    }
    fn offer(cost: u32, b: Option<u32>) -> MerchantOffer {
        MerchantOffer {
            base_cost_a: ItemCost {
                stack: ItemStack::new("minecraft:emerald", cost),
            },
            cost_b: b.map(|n| ItemCost {
                stack: ItemStack::new("minecraft:book", n),
            }),
            result: ItemStack::new("minecraft:iron_boots", 1),
            uses: 0,
            max_uses: 12,
            reward_exp: true,
            special_price_diff: 0,
            demand: 0,
            price_multiplier: 0.2,
            xp: 1,
        }
    }

    /// A shift-click trades several times in one session: each `Traded`
    /// event keeps the offer as it was right after its own trade, which is
    /// what the mods hear (`TradeWithVillagerEvent` per `onTake`).
    #[test]
    fn each_trade_event_keeps_its_own_offer() {
        let items = items();
        let mut s = Session::new(vec![offer(4, None), offer(2, None)], false);
        s.notify_trade(1, None, &items);
        s.notify_trade(1, None, &items);
        s.notify_trade(0, None, &items);
        let seen: Vec<_> = s
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Traded(i, o) => Some((*i, o.uses, o.base_cost_a.stack.count)),
                _ => None,
            })
            .collect();
        assert_eq!(seen, [(1, 1, 2), (1, 2, 2), (0, 1, 4)]);
        assert_eq!((s.offers[0].uses, s.offers[1].uses), (1, 2));
    }

    #[test]
    fn demand_raises_prices() {
        let items = items();
        let mut o = offer(4, None);
        assert_eq!(o.cost_a_count(&items), 4);
        o.uses = 12;
        o.update_demand();
        assert_eq!(o.demand, 12);
        // 4 + floor(4 * 12 * 0.2) = 13.
        assert_eq!(o.cost_a_count(&items), 13);
        o.special_price_diff = -20;
        assert_eq!(o.cost_a_count(&items), 1);
    }

    /// `MerchantOffer.getModifiedCostCount` clamps to the payment stack's own
    /// `getMaxStackSize`, which a saved or networked offer can override.
    #[test]
    fn cost_clamps_to_the_payments_own_stack_limit() {
        let items = items();
        let mut o = offer(10, None);
        // 10 + floor(10 * 20 * 0.2) = 50.
        o.demand = 20;
        assert_eq!(o.cost_a_count(&items), 50);
        o.base_cost_a.stack.data_mut().set_other(
            "minecraft:max_stack_size",
            Some(horizon_core::nbt::Tag::Int(16)),
        );
        assert_eq!(o.cost_a_count(&items), 16);
        // A removed limit is `getOrDefault(MAX_STACK_SIZE, 1)`: one, not the item's.
        o.base_cost_a
            .stack
            .data_mut()
            .set_other("minecraft:max_stack_size", None);
        o.base_cost_a.stack.data_mut().set_other(
            "!minecraft:max_stack_size",
            Some(horizon_core::nbt::Tag::compound(Vec::<(
                &str,
                horizon_core::nbt::Tag,
            )>::new())),
        );
        assert_eq!(o.cost_a_count(&items), 1);
    }

    /// A trade takes the item a recipe made with the same custom data, numbers and all.
    #[test]
    fn a_trade_takes_the_crafted_item_it_names() {
        let items = Items::for_tests(Default::default());
        let named = |data: Value| json!({"id": "minecraft:stick", "components": {"minecraft:custom_data": data}});
        let mut random = sequence_random(1, "cost");
        for data in [
            json!({"a": 1}),
            json!({"a": 0.5}),
            json!({"a": "x", "b": [300, 0.1]}),
        ] {
            let wanted = cost(&items, &named(data.clone()), 0, &mut random);
            let made = crate::crafting::Template::parse(&named(data.clone())).unwrap();
            assert!(wanted.test(&made.create()), "{data}");
        }
        let wanted = cost(&items, &named(json!({"a": 1})), 0, &mut random);
        let made = crate::crafting::Template::parse(&named(json!({"a": 2}))).unwrap();
        assert!(!wanted.test(&made.create()));
    }

    /// `TradeCost.toItemCost` builds the payment with the trade's exact
    /// component predicate (`DataComponentExactPredicate.asPatch`), so the
    /// payment must match it and the price clamp reads its stack limit.
    #[test]
    fn trade_costs_keep_their_exact_components() {
        let items = items();
        let mut random = sequence_random(1, "cost");
        let t = json!({
            "id": "minecraft:emerald",
            "count": 4,
            "components": {"minecraft:max_stack_size": 16}
        });
        let c = cost(&items, &t, 0, &mut random);
        assert_eq!(c.stack.count, 4);
        assert_eq!(
            c.stack
                .data()
                .and_then(|d| d.other("minecraft:max_stack_size")),
            Some(&horizon_core::nbt::Tag::Int(16))
        );
        let mut priced = offer(4, None);
        priced.base_cost_a = c;
        priced.demand = 20;
        assert_eq!(priced.cost_a_count(&items), 16);
        let plain = ItemStack::new("minecraft:emerald", 16);
        assert!(!priced.base_cost_a.test(&plain));
        let mut matching = plain.clone();
        matching.data_mut().set_other(
            "minecraft:max_stack_size",
            Some(horizon_core::nbt::Tag::Int(16)),
        );
        assert!(priced.base_cost_a.test(&matching));
        assert_eq!(
            priced
                .cost_a(&items)
                .data()
                .and_then(|d| d.other("minecraft:max_stack_size")),
            Some(&horizon_core::nbt::Tag::Int(16))
        );
        // The one exact component vanilla's own trade data uses stays modelled.
        let potion = json!({
            "id": "minecraft:potion",
            "components": {"minecraft:potion_contents": {"potion": "minecraft:swiftness"}}
        });
        assert_eq!(
            cost(&items, &potion, 0, &mut random).stack.potion(),
            Some("minecraft:swiftness")
        );
    }

    #[test]
    fn restocks_twice_a_day() {
        let mut t = Trader {
            offers: vec![offer(4, None)],
            ..Default::default()
        };
        assert!(!t.should_restock(100, 0), "nothing used yet");
        t.offers[0].uses = 12;
        assert!(t.should_restock(100, 0));
        t.restock(100);
        assert_eq!(
            (t.offers[0].uses, t.offers[0].demand, t.restocks_today),
            (0, 12, 1)
        );
        t.offers[0].uses = 1;
        // The second restock needs 2400 ticks since the first.
        assert!(!t.should_restock(2000, 0));
        assert!(t.should_restock(2600, 0));
        t.restock(2600);
        t.offers[0].uses = 1;
        assert!(!t.should_restock(6000, 0), "two a day");
        // A new day resets the count and catches up on demand.
        assert!(t.should_restock(30000, 1));
        assert_eq!(t.restocks_today, 0);
    }

    #[test]
    fn payment_and_selection() {
        let items = items();
        let offers = vec![offer(5, None), offer(1, Some(1))];
        let mut a = Some(ItemStack::new("minecraft:emerald", 6));
        let mut b = None;
        assert_eq!(
            sell_item(&offers, &items, a.as_ref(), b.as_ref(), None).0,
            Some(0)
        );
        assert!(offers[0].take(&items, &mut a, &mut b));
        assert_eq!(a.as_ref().unwrap().count, 1);
        // Payment in the second slot only still matches (A and B swap).
        let book = Some(ItemStack::new("minecraft:book", 1));
        let (i, r) = sell_item(
            &offers,
            &items,
            None,
            Some(&ItemStack::new("minecraft:emerald", 5)),
            None,
        );
        assert_eq!(
            (i, r.map(|r| r.item)),
            (Some(0), Some(Arc::from("minecraft:iron_boots")))
        );
        assert_eq!(
            sell_item(&offers, &items, a.as_ref(), book.as_ref(), Some(1)).0,
            Some(1)
        );
        let mut out = offers[0].clone();
        out.uses = 12;
        assert_eq!(
            sell_item(
                &[out],
                &items,
                Some(&ItemStack::new("minecraft:emerald", 5)),
                None,
                None
            )
            .1,
            None
        );
    }

    #[test]
    fn sequence_random_is_stable() {
        let mut a = sequence_random(12345, "minecraft:trade_set/armorer/level_1");
        let mut b = sequence_random(12345, "minecraft:trade_set/armorer/level_1");
        let mut c = sequence_random(12345, "minecraft:trade_set/butcher/level_1");
        let (x, y, z) = (a.next_long(), b.next_long(), c.next_long());
        assert_eq!(x, y);
        assert_ne!(x, z);
        assert_eq!(min_xp(2), 10);
        assert_eq!(max_xp(2), 70);
        assert!(!can_level_up(5));
    }

    #[test]
    fn reputation_and_heroes_lower_prices() {
        let items = items();
        let mut offers = vec![offer(10, None), offer(1, None)];
        // Reputation 50 with a 0.2 multiplier: 10 off, floored per offer.
        update_special_prices(&mut offers, 50, None);
        assert_eq!(offers[0].special_price_diff, -10);
        assert_eq!(offers[0].cost_a_count(&items), 1);
        assert_eq!(offers[1].special_price_diff, -10);
        // Bad reputation raises the price (-30 * 0.2 = -6 floors to -6).
        update_special_prices(&mut offers, -30, None);
        assert_eq!(offers[0].special_price_diff, 6);
        assert_eq!(offers[0].cost_a_count(&items), 16);
        // Hero of the Village I: 0.3 * 10 = 3 off, at least 1.
        update_special_prices(&mut offers, 0, Some(0));
        assert_eq!(offers[0].special_price_diff, -3);
        assert_eq!(offers[1].special_price_diff, -1);
        // Level III: 0.3 + 0.125 = 0.425 -> 4 off a ten emerald price.
        update_special_prices(&mut offers, 0, Some(2));
        assert_eq!(offers[0].special_price_diff, -4);
        // Both stack, from scratch each time.
        update_special_prices(&mut offers, 25, Some(0));
        assert_eq!(offers[0].special_price_diff, -5 - 3);
        update_special_prices(&mut offers, 0, None);
        assert_eq!(offers[0].special_price_diff, 0);
    }
    #[test]
    fn trade_and_potion_tags_bind_the_world_stack_in_offer_order() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("command-registries.json"),
            r#"{"by_registry":{"minecraft:potion":{"ids":["water","awkward","mundane"]}}}"#,
        )
        .unwrap();
        let mut files = Vec::new();
        for (registry, first, second, third) in [
            ("villager_trade", "test:a", "test:b", "test:c"),
            (
                "potion",
                "minecraft:water",
                "minecraft:awkward",
                "minecraft:mundane",
            ),
        ] {
            let folder = root.path().join(format!("data/minecraft/tags/{registry}"));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("offers.json"), r##"{"values":["#broken"]}"##).unwrap();
            let mut add = |name, layers: Vec<Value>| {
                files.push((
                    format!("tags/minecraft:{registry}/{name}"),
                    layers
                        .into_iter()
                        .map(|v| v.to_string().into_bytes())
                        .collect(),
                ));
            };
            add(
                "offers",
                vec![
                    json!({"replace":true, "values":[first, "#nested", second]}),
                    json!({"values":[third], "remove":[first]}),
                    json!({"values":[first]}),
                ],
            );
            add(
                "nested",
                vec![json!({"values":[{"id":second, "required":false},
                {"id":"test:missing","required":false}, {"id":"#gone","required":false}]})],
            );
            add("invalid", vec![json!({"values":[first, "test:missing"]})]);
        }
        for id in ["test:a", "test:b", "test:c"] {
            files.push((format!("villager_trade/{id}"), vec![b"{}".to_vec()]));
        }
        let trades = Trades::load(root.path(), &PackOverlay::new(&files));
        assert_eq!(
            trades.tags["minecraft:offers"],
            ["test:b", "test:c", "test:a"]
        );
        assert_eq!(
            trades.potion_tags["minecraft:offers"],
            ["minecraft:awkward", "minecraft:mundane", "minecraft:water"]
        );
        assert!(!trades.tags.contains_key("minecraft:invalid"));
        assert!(!trades.potion_tags.contains_key("minecraft:invalid"));
    }

    #[test]
    fn regional_cartographers_continue_after_other_menus_close_and_the_world_reopens() {
        use crate::random_sequences::RandomSequences;
        const ID: &str = "minecraft:trade_set/cartographer/level_2";
        const SEED: i64 = 1234;
        let items = items();
        let enchantments = crate::enchant::tests::sample();
        let choices = ["minecraft:glass_pane", "minecraft:map", "minecraft:paper"];
        let trades = Trades {
            professions: std::sync::Arc::new(crate::mobs::villager::ResolvedProfessions::vanilla()),
            trades: choices
                .iter()
                .map(|id| {
                    (
                        id.to_string(),
                        json!({
                            "wants": {"id": id}, "gives": {"id": "minecraft:emerald"}
                        }),
                    )
                })
                .collect(),
            sets: HashMap::from([(
                "minecraft:cartographer/level_2".into(),
                json!({"amount": 2, "trades": choices, "random_sequence": ID}),
            )]),
            tags: HashMap::new(),
            potion_tags: HashMap::new(),
        };
        let env = TradeEnv {
            trades: &trades,
            enchantments: &enchantments,
            maps: None,
        };
        let open = |region: &mut RandomSequences| {
            let mut session = Session::new(vec![offer(1, None)], true);
            session.profession = "minecraft:cartographer".into();
            session.xp = 9;
            for id in Session::sequences_needed(&trades, &session.profession, 1) {
                let random = region.lend(&id, SEED);
                session.sequences.insert(id, random);
            }
            session
        };
        let mut world = RandomSequences::default();
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        let mut vanilla = sequence_random(SEED, ID);
        for round in 0..4 {
            // The level keeps slot zero. A new worker can get slot one on every carve.
            let mut region = world.split(2).pop().unwrap();
            let idle = open(&mut region);
            let mut trader = open(&mut region);
            assert!(trader.notify_trade(0, Some(&env), &items));
            assert_eq!(trader.level, 2);
            actual.push(
                trader.offers[1..]
                    .iter()
                    .map(|o| o.base_cost_a.stack.item.to_string())
                    .collect::<Vec<_>>(),
            );
            let mut pool = choices.to_vec();
            expected.push([3, 2].map(|n| pool.remove(vanilla.next_int_bound(n).unwrap() as usize)));
            drop(trader);
            drop(idle);
            drop(region);
            if round == 1 {
                world = RandomSequences::from_nbt(&world.take_dirty_nbt().unwrap());
            }
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn offers_follow_the_trade_data() {
        let items = items();
        let e = crate::enchant::tests::sample();
        let mut trades = HashMap::new();
        trades.insert("minecraft:t/boots".into(), json!({"gives":{"id":"minecraft:iron_boots"},"max_uses":12,"reputation_discount":0.2,"wants":{"count":4,"id":"minecraft:emerald"}}));
        trades.insert("minecraft:t/helmet".into(), json!({"gives":{"id":"minecraft:iron_helmet"},"max_uses":12,"reputation_discount":0.2,"wants":{"count":5,"id":"minecraft:emerald"}}));
        trades.insert("minecraft:t/desert".into(), json!({"gives":{"id":"minecraft:sand"},"wants":{"id":"minecraft:emerald"},"merchant_predicate":{"entity":"this","predicate":{"minecraft:predicates":{"minecraft:villager/variant":"minecraft:desert"}},"type":"minecraft:entity_properties"}}));
        let mut tags = HashMap::new();
        tags.insert(
            "minecraft:t/level_1".into(),
            vec![
                "minecraft:t/boots".into(),
                "minecraft:t/helmet".into(),
                "minecraft:t/desert".into(),
            ],
        );
        let mut sets = HashMap::new();
        sets.insert(
            "minecraft:t/level_1".into(),
            json!({"amount": 5, "trades": "#minecraft:t/level_1"}),
        );
        let t = Trades {
            trades,
            tags,
            professions: std::sync::Arc::new(crate::mobs::villager::ResolvedProfessions::vanilla()),
            sets,
            potion_tags: HashMap::new(),
        };
        let ctx = TradeContext {
            items: &items,
            enchantments: &e,
            variant: "minecraft:plains",
            origin: [0.0; 3],
            maps: None,
        };
        let offers = t.offers_from_set(&ctx, "minecraft:t/level_1", &mut sequence_random(1, "x"));
        // The desert-only trade is skipped for a plains villager; no duplicates.
        assert_eq!(offers.len(), 2);
        assert_ne!(offers[0].result.item, offers[1].result.item);
        assert!(
            offers
                .iter()
                .all(|o| o.max_uses == 12 && (o.price_multiplier - 0.2).abs() < 1e-6)
        );
    }

    #[test]
    fn renamed_water_bottle_pays_but_changed_potion_contents_do_not() {
        let items = items();
        let mut o = offer(1, None);
        o.base_cost_a.stack = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
        let mut bottle = ItemStack::new("minecraft:potion", 2).with_potion("minecraft:water");
        bottle
            .data_mut()
            .set_loot_name("minecraft:custom_name", &json!("Bottle"));
        let mut payment = Some(bottle.clone());
        assert!(o.take(&items, &mut payment, &mut None));
        assert_eq!(payment.unwrap().count, 1);
        assert!(
            !o.base_cost_a
                .test(&bottle.clone().with_potion("minecraft:awkward"))
        );
        bottle
            .data_mut()
            .potion_extra
            .push(("custom_color".into(), horizon_core::nbt::Tag::Int(123)));
        assert!(!o.base_cost_a.test(&bottle));
    }

    #[test]
    fn generated_books_set_and_add_levels_and_evaluate_both_cost_providers() {
        let items = items();
        let e = crate::enchant::tests::sample();
        let t = Trades {
            trades: HashMap::new(),
            tags: HashMap::new(),
            professions: std::sync::Arc::new(crate::mobs::villager::ResolvedProfessions::vanilla()),
            sets: HashMap::new(),
            potion_tags: HashMap::new(),
        };
        let ctx = TradeContext {
            items: &items,
            enchantments: &e,
            variant: "minecraft:plains",
            origin: [0.0; 3],
            maps: None,
        };
        let trade = json!({"gives":{"id":"minecraft:book", "count":2}, "wants":{"id":"minecraft:emerald", "count":{"type":"minecraft:constant", "value":7}}, "additional_wants":{"id":"minecraft:book", "count":{"type":"minecraft:constant", "value":2}}, "given_item_modifier":[{"function":"minecraft:set_enchantments", "enchantments":{"minecraft:sharpness":3}}, {"function":"minecraft:set_enchantments", "enchantments":{"minecraft:sharpness":2}, "add":true}]});
        let o = t
            .offer_from(&ctx, &trade, &mut sequence_random(1, "x"))
            .unwrap();
        assert_eq!(
            (&*o.result.item, o.result.count),
            ("minecraft:enchanted_book", 2)
        );
        assert_eq!(
            o.result.stored_enchantments(),
            &[(Arc::from("minecraft:sharpness"), 5)]
        );
        assert_eq!(o.base_cost_a.stack.count, 7);
        assert_eq!(o.cost_b.unwrap().stack.count, 2);
    }

    #[test]
    fn a_trade_resets_the_mobs_ambient_clock_to_its_interval() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("entity-types.json"),
            serde_json::to_vec(&serde_json::json!({
                "bird:trader": {
                    "template": "minecraft:villager",
                    "sounds": {"ambient_interval": 200}
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let attributes =
            horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [],
                "entities": {},
            }))
            .unwrap();
        let types = crate::mobs::MobTypes::load_for_server(dir.path(), &attributes).unwrap();
        let mob = crate::mobs::Mob::new(
            1,
            Arc::new(types.types["bird:trader"].clone()),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        let mut session = Session::new(vec![offer(1, None)], true);
        session.take_mob_clock(&mob);
        assert_eq!(session.ambient_sound_interval, 200);
        let items = crate::enchant::tests::sample_items();
        session.notify_trade(0, None, &items);
        assert_eq!(session.ambient_sound_time, -200);

        session.events.clear();
        session.ambient_sound_time = -180;
        session.notify_trade_updated(true);
        assert!(session.events.is_empty());

        session.ambient_sound_time = -179;
        session.notify_trade_updated(true);
        assert_eq!(session.ambient_sound_time, -200);
        assert!(matches!(
            session.events.as_slice(),
            [Event::TradeUpdated(true, _)]
        ));
    }
}

#[cfg(test)]
mod enchant_select_tests {
    use super::*;
    use horizon_core::random::{LegacyRandom, RandomSource};
    use serde_json::json;

    /// A trade's number providers and item modifier are read by `Registry.byNameCodec`, so a
    /// type written without a namespace is `minecraft`'s.
    #[test]
    fn a_type_without_a_namespace_is_minecrafts() {
        let mut random = LegacyRandom::new(1);
        let count = json!({"type":"binomial","n":{"type":"constant","value":7},"p":1.0});
        assert_eq!(int_provider(&count, &mut random), 7);
        let discount = json!({"type":"uniform","min":2.0,"max":2.0});
        assert_eq!(float_provider(&discount, &mut random), 2.0);

        let items = crate::enchant::tests::sample_items();
        let e = crate::enchant::tests::sample();
        let trades = Trades {
            trades: HashMap::new(),
            tags: HashMap::new(),
            sets: HashMap::new(),
            professions: std::sync::Arc::new(crate::mobs::villager::ResolvedProfessions::vanilla()),
            potion_tags: HashMap::new(),
        };
        let ctx = TradeContext {
            items: &items,
            enchantments: &e,
            variant: "minecraft:plains",
            origin: [0.0; 3],
            maps: None,
        };
        let filtered = json!({"type":"filtered","item_filter":{"items":"minecraft:stone"},
            "on_fail":{"type":"discard"}});
        for discards in [json!({"type":"discard"}), filtered] {
            let stick = ItemStack::new("minecraft:stick", 1);
            assert!(
                trades
                    .apply_modifier(&ctx, &discards, stick, &mut random)
                    .is_none(),
                "{discards}"
            );
        }
    }

    #[test]
    fn trade_removed_enchantable_preserves_random() {
        let items = crate::enchant::tests::sample_items();
        let e = crate::enchant::tests::sample();
        let trades = Trades {
            trades: HashMap::new(),
            tags: HashMap::new(),
            sets: HashMap::new(),
            professions: std::sync::Arc::new(crate::mobs::villager::ResolvedProfessions::vanilla()),
            potion_tags: HashMap::new(),
        };
        let ctx = TradeContext {
            items: &items,
            enchantments: &e,
            variant: "minecraft:plains",
            origin: [0.0; 3],
            maps: None,
        };
        let mut random = LegacyRandom::new(11);
        let mut expected = random.clone();
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        stack.data_mut().set_other(
            "!minecraft:enchantable",
            Some(horizon_core::nbt::Tag::Compound(Default::default())),
        );
        let (stack, _) = trades
            .apply_modifier(
                &ctx,
                &json!({"function":"minecraft:enchant_with_levels","levels":30}),
                stack,
                &mut random,
            )
            .unwrap();
        assert!(stack.enchantments().is_empty());
        assert_eq!(random.next_long(), expected.next_long());
    }
}
