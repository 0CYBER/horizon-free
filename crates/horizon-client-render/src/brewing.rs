//! Potions and the brewing stand: the `Potions` / `MobEffects` registries (code
//! in vanilla, ported as tables), data-driven `minecraft:brewing` recipes from
//! `data/minecraft/recipe/brewing`, potion colours and tooltips, and
//! `BrewingStandBlockEntity.serverTick`.
pub use crate::chunk::block_entity::BrewingStand;
use crate::{
    items::{ItemStack, Items},
    providers::Providers,
};
use horizon_core::identifier::parse_or_keep;
use horizon_world::loot::PackOverlay;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

pub use horizon_client_core::potions::{
    BASE_POTION_COLOR, Category, EFFECTS, EffectDef, EffectModifierDef, ModEffectModifier,
    ModEffectRegistration, POTIONS, PotionDef, all_effects, description_id, effect, is_mod_effect,
    mod_effect_modifiers, mod_effects, namespaced, potion, potion_color, register_mod_effects,
    register_mod_effects_full, register_mod_effects_owned, set_pack_colors,
};
/// `StringUtil.formatTickDuration`: mm:ss, or hh:mm:ss from an hour up, every
/// field two digits.
pub fn format_tick_duration(ticks: i32, tick_rate: f32) -> String {
    let secs = (ticks as f32 / tick_rate).floor() as i32;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}
/// `item.minecraft.potion.effect.<name>` style translation key for a potion item.
pub fn potion_name_key(item: &str, potion: Option<&str>) -> String {
    let prefix = item.trim_start_matches("minecraft:");
    let suffix = potion.and_then(self::potion).map_or("empty", |p| p.name);
    format!("item.minecraft.{prefix}.effect.{suffix}")
}
/// `PotionItem.getName` and `TippedArrowItem.getName`: a potion or a tipped
/// arrow is named by its contents (`PotionContents.getName`: their own
/// `custom_name`, else the potion's name, else `empty`), whatever its
/// `item_name`. None for other items, and for a stack whose contents were
/// taken off (`!minecraft:potion_contents`), which takes the item's name.
pub fn contents_name_key(stack: &ItemStack) -> Option<String> {
    use horizon_core::nbt::Tag;
    let item = &*stack.item;
    let named = matches!(
        item,
        "minecraft:potion"
            | "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:tipped_arrow"
    );
    let data = stack.data();
    if !named || data.is_some_and(|d| d.other("!minecraft:potion_contents").is_some()) {
        return None;
    }
    let prefix = item.trim_start_matches("minecraft:");
    let own = data
        .and_then(|d| d.potion_extra.iter().find(|(k, _)| k == "custom_name"))
        .and_then(|(_, name)| match name {
            Tag::String(s) => Some(s.to_string_lossy()),
            _ => None,
        });
    Some(match own {
        Some(suffix) => format!("item.minecraft.{prefix}.effect.{suffix}"),
        None => potion_name_key(item, stack.potion()),
    })
}
/// `PotionContents.getAllEffects`: the potion's effects, then the stack's
/// `custom_effects` (id, duration, amplifier). Unknown effect ids are dropped.
pub fn contents_effects(stack: &ItemStack) -> Vec<(&'static str, i32, i32)> {
    let potion = stack.potion().and_then(self::potion);
    let custom = stack.custom_potion_effects();
    potion
        .map_or(&[][..], |d| d.effects)
        .iter()
        .copied()
        .chain(
            custom
                .iter()
                .filter_map(|(id, duration, amp)| Some((effect(id)?.id, *duration, *amp))),
        )
        .collect()
}
/// `PotionContents.getAllEffects`, retaining each custom instance's flags as
/// `MobEffectInstance.Details.MAP_CODEC` reads them: `ambient` false,
/// `show_particles` true and `show_icon` following `show_particles` when absent.
pub fn contents_instances(stack: &ItemStack) -> Vec<crate::effects::EffectInstance> {
    use horizon_client_core::nbt_value::{number, text};
    use horizon_core::nbt::Tag;
    let mut effects: Vec<_> = stack
        .potion()
        .and_then(potion)
        .map_or(&[][..], |p| p.effects)
        .iter()
        .map(|(id, duration, amp)| crate::effects::EffectInstance::new(id, *duration, *amp))
        .collect();
    if let Some((_, Tag::List(custom))) = stack
        .data()
        .and_then(|d| d.potion_extra.iter().find(|(k, _)| k == "custom_effects"))
    {
        for e in custom {
            let Some(def) = text(e.get("id")).and_then(|id| effect(&id)) else {
                continue;
            };
            let mut instance = crate::effects::EffectInstance::from_def(
                def,
                number(e.get("duration")).unwrap_or(0) as i32,
                number(e.get("amplifier")).unwrap_or(0).clamp(0, 255) as i32,
            );
            instance.ambient = number(e.get("ambient")).unwrap_or(0) != 0;
            instance.visible = number(e.get("show_particles")) != Some(0);
            instance.show_icon = number(e.get("show_icon")).map_or(instance.visible, |v| v != 0);
            effects.push(instance);
        }
    }
    effects
}
/// `PotionContents.getColor`: an explicit colour wins; otherwise mix only
/// visible base and custom effects, with their amplifier weights.
pub fn contents_color(stack: &ItemStack) -> u32 {
    use horizon_client_core::nbt_value::number;
    if let Some(color) = stack
        .data()
        .and_then(|d| d.potion_extra.iter().find(|(k, _)| k == "custom_color"))
        .and_then(|(_, v)| number(Some(v)))
    {
        return color as u32;
    }
    0xFF00_0000
        | horizon_client_core::potions::effects_color(
            contents_instances(stack)
                .iter()
                .filter(|e| e.visible)
                .map(|e| (e.id, e.amplifier)),
        )
}
/// `PotionContents.equals(EMPTY)`: colour and custom name also make contents
/// nonempty, even when there is no registered potion or custom effect.
pub fn contents_empty(stack: &ItemStack) -> bool {
    use horizon_core::nbt::Tag;
    stack.potion().is_none()
        && stack.data().is_none_or(|d| {
            d.potion_extra
                .iter()
                .all(|(key, value)| match key.as_str() {
                    "custom_effects" => matches!(value, Tag::List(list) if list.is_empty()),
                    "custom_color" | "custom_name" => false,
                    _ => true,
                })
        })
}
/// Roman amplifier suffix (`potion.potency.N`) and duration lines of a potion's
/// effects and the stack's custom ones (`PotionContents.getAllEffects`), the
/// durations counted at `tick_rate` (`TooltipContext.tickRate`: the level's
/// `/tick rate`, 20 with no level).
pub fn tooltip(
    stack: &ItemStack,
    scale: f32,
    tick_rate: f32,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, Category)> {
    let effects = contents_effects(stack);
    if effects.is_empty() {
        if stack.potion().and_then(self::potion).is_none() {
            return vec![];
        }
        return vec![(
            translate("effect.none").unwrap_or_else(|| "No Effects".into()),
            Category::Neutral,
        )];
    }
    effect_lines(effects, scale, tick_rate, translate)
}
/// `PotionContents.addPotionTooltip`'s line per effect: its name, potency and
/// scaled duration, for (effect id, duration, amplifier) entries. The duration
/// shows unless the unscaled one ends within 20 ticks
/// (`MobEffectInstance.endsWithin(20)`), instant effects included, and reads
/// as `MobEffectUtil.formatDuration`: `floor(duration * scale)` at `tick_rate`.
pub fn effect_lines<'a>(
    effects: impl IntoIterator<Item = (&'a str, i32, i32)>,
    scale: f32,
    tick_rate: f32,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, Category)> {
    effects
        .into_iter()
        .map(|(e, duration, amp)| {
            let e = e.trim_start_matches("minecraft:");
            let mut line = translate(&description_id(e)).unwrap_or_else(|| e.to_owned());
            if amp > 0 {
                line.push(' ');
                line.push_str(
                    &translate(&format!("potion.potency.{amp}"))
                        .unwrap_or_else(|| crate::enchant::level_name(amp as u32 + 1)),
                );
            }
            // MobEffectInstance.isInfiniteDuration: -1.
            let infinite = duration == -1;
            if infinite || duration > 20 {
                let time = if infinite {
                    // MobEffectUtil.formatDuration says the infinite sign, not a time.
                    translate("effect.duration.infinite").unwrap_or_else(|| "∞".to_owned())
                } else {
                    format_tick_duration((duration as f32 * scale).floor() as i32, tick_rate)
                };
                let pattern = translate("potion.withDuration").unwrap_or_else(|| "%s (%s)".into());
                line = horizon_protocol::text::format_java(&pattern, &[line, time]);
            }
            (line, effect(e).map_or(Category::Neutral, |d| d.category))
        })
        .collect()
}

/// A `PotionIngredient`: item ids plus an optional potion filter.
#[derive(Clone, Debug)]
pub struct PotionIngredient {
    pub items: HashSet<String>,
    pub potions: Option<HashSet<String>>,
    /// The walked tree the stand tests concrete stacks against, as the typed
    /// snapshot's `Ingredient` does: shape children combine per shape, a
    /// components rule must match the stack, and a mod kind matches by the
    /// item list the load resolved for it. `None` only for hand-built
    /// ingredients, which test by `items` alone.
    ingredient: Option<BrewIngredient>,
}
/// The stand's matcher over one walked ingredient, mirroring the snapshot
/// `Ingredient`'s `test` without its match-time custom hook (the stand tick
/// holds no loop context to call it with): a custom leaf therefore matches
/// by its resolved item list, as the load answered it.
#[derive(Clone, Debug)]
struct BrewIngredient {
    items: HashSet<String>,
    custom: bool,
    children: Option<(mod_api::item::crafting::Shape, Vec<Self>)>,
    rule: Option<BrewRule>,
}
impl BrewIngredient {
    fn compile(walked: &mod_api::__private::WalkedIngredient, items: &Items) -> Option<Self> {
        let children = match &walked.children {
            Some((shape, kids)) => Some((
                shape.clone(),
                kids.iter()
                    .map(|kid| Self::compile(kid, items))
                    .collect::<Option<_>>()?,
            )),
            None => None,
        };
        let rule = walked
            .rule
            .as_ref()
            .and_then(|rule| BrewRule::compile(rule, &walked.set, items));
        Some(Self {
            items: walked.set.clone(),
            custom: walked.custom.is_some(),
            children,
            rule,
        })
    }
    fn test(&self, stack: &ItemStack) -> bool {
        use mod_api::item::crafting::Shape;
        match &self.children {
            Some((Shape::CustomDisplay, kids)) => kids.first().is_some_and(|base| base.test(stack)),
            Some((Shape::Compound, kids)) => kids.iter().any(|kid| kid.test(stack)),
            Some((Shape::Intersection, kids)) => kids.iter().all(|kid| kid.test(stack)),
            Some((Shape::Difference, kids)) => kids.first().is_some_and(|first| {
                first.test(stack)
                    && match kids.get(1) {
                        Some(second) => !second.test(stack),
                        None => true,
                    }
            }),
            None => {
                if (!self.custom || !self.items.is_empty())
                    && !self.items.contains(stack.item.as_ref())
                {
                    return false;
                }
                self.rule.as_ref().is_none_or(|rule| rule.matches(stack))
            }
        }
    }
}
/// A decoded `neoforge:components` rule: the snapshot predicate
/// (`ComponentPredicate`) recompiled against this load's items.
#[derive(Clone, Debug)]
struct BrewRule {
    expected: ItemStack,
    patched: HashSet<String>,
    removed: Vec<String>,
    strict: bool,
    defaults: HashMap<String, (ItemStack, Vec<String>)>,
}
fn brew_component_id(id: &str) -> Option<String> {
    horizon_core::identifier::Identifier::parse(id)
        .ok()
        .map(|id| id.to_string())
}
fn brew_decode(patch: horizon_core::nbt::Compound) -> ItemStack {
    use horizon_core::nbt::Tag;
    let (damage, extra) = crate::item_data::decode_components(Some(&Tag::Compound(patch)));
    let mut stack = ItemStack::new("minecraft:air", 1);
    stack.damage = damage;
    stack.extra = extra;
    stack
}
impl BrewRule {
    fn compile(
        rule: &mod_api::item::crafting::IngredientRule,
        candidates: &HashSet<String>,
        items: &Items,
    ) -> Option<Self> {
        let mod_api::item::crafting::IngredientRule::Components {
            patch,
            removed,
            strict,
        } = rule;
        let mut decoded = horizon_core::nbt::Compound::default();
        for (id, value) in patch.iter() {
            let name = brew_component_id(&id.to_string_lossy())?;
            let value = if name.starts_with("minecraft:") {
                horizon_command::item::decoded_component_value(
                    &name,
                    value,
                    &items.component_registry,
                )
                .ok()?
            } else {
                value.clone()
            };
            decoded.insert(name.as_str().into(), value);
        }
        let defaults = candidates
            .iter()
            .map(|id| {
                let values = items
                    .component_defaults
                    .get(id)
                    .cloned()
                    .unwrap_or_default();
                let names = values.keys().map(|key| key.to_string_lossy()).collect();
                (id.clone(), (brew_decode(values), names))
            })
            .collect();
        Some(Self {
            expected: brew_decode(decoded),
            patched: patch
                .keys()
                .map(|key| brew_component_id(&key.to_string_lossy()))
                .collect::<Option<_>>()?,
            removed: removed
                .iter()
                .map(|id| brew_component_id(id))
                .collect::<Option<_>>()?,
            strict: *strict,
            defaults,
        })
    }
    fn matches(&self, stack: &ItemStack) -> bool {
        use horizon_items::item_data::ingredient_components;
        if stack.count == 0 || stack.item.as_ref() == "minecraft:air" {
            return false;
        }
        let default = self.defaults.get(stack.item.as_ref());
        let effective = |id: &str| {
            if stack.carries_component(None, id) {
                Some(stack)
            } else if ingredient_components::removed(stack, id) {
                None
            } else {
                default
                    .filter(|(_, names)| names.iter().any(|name| name == id))
                    .map(|(stack, _)| stack)
            }
        };
        if !self.patched.iter().all(|id| {
            effective(id).is_some_and(|actual| {
                ingredient_components::component_equal(id, &self.expected, actual)
            })
        }) || self.removed.iter().any(|id| effective(id).is_some())
        {
            return false;
        }
        if self.strict {
            let mut valid = true;
            ingredient_components::visit_components(stack, |id| {
                valid &= self.patched.contains(id);
            });
            if !valid
                || default.is_some_and(|(_, names)| {
                    names
                        .iter()
                        .any(|id| effective(id).is_some() && !self.patched.contains(id))
                })
            {
                return false;
            }
        }
        true
    }
}
impl PotionIngredient {
    fn parse(v: &Value, items: &Items) -> Self {
        // The same walk the typed snapshot uses (`Ingredient::parse` over
        // `WalkedIngredient`): strings, lists, tags and the NeoForge shapes,
        // so a snapshot's nonempty ingredient is one the stand can match.
        // The full walked tree is kept and compiled, so component rules and
        // shape children test the concrete stack as the snapshot does, and a
        // mod kind takes the load's resolved answer (`resolved_items`, the
        // snapshot hook) instead of failing the walk. A walk or compile that
        // fails (an unresolved tag or a malformed component patch) leaves an
        // empty set, matching the snapshot parse failing the file.
        let walked = mod_api::__private::WalkedIngredient::walk_resolved(
            &v["item"],
            &items.item_tag_order,
            &|tag| {
                items.block_tag_order.get(tag).map(|blocks| {
                    blocks
                        .iter()
                        .filter_map(|block| {
                            let item = items
                                .block_items
                                .get(block)
                                .map(String::as_str)
                                .unwrap_or(block);
                            (item != "minecraft:air" && items.get(item).is_some())
                                .then(|| item.to_owned())
                        })
                        .collect()
                })
            },
            &mod_api::__private::resolved_items,
            &|data| horizon_core::json_nbt::json_to_compound(data).ok(),
            &|id| Some(parse_or_keep(id)),
        );
        let (set, ingredient) = match walked {
            Some(walked) => match BrewIngredient::compile(&walked, items) {
                Some(ingredient) => (walked.set, Some(ingredient)),
                None => (HashSet::new(), None),
            },
            None => (HashSet::new(), None),
        };
        // A bare potion id names `minecraft`'s (`Item.CODEC`'s reader, as the
        // typed parser qualifies it), so it compares with the stack's
        // qualified potion id.
        let potions = match &v["potion_contents"]["potions"] {
            Value::String(s) => Some([parse_or_keep(s)].into_iter().collect()),
            Value::Array(a) => Some(
                a.iter()
                    .filter_map(|x| x.as_str().map(parse_or_keep))
                    .collect(),
            ),
            _ => None,
        };
        Self {
            items: set,
            potions,
            ingredient,
        }
    }
    pub fn test(&self, stack: &ItemStack) -> bool {
        let potion_ok = self
            .potions
            .as_ref()
            .is_none_or(|p| stack.potion().is_some_and(|x| p.contains(x)));
        if !potion_ok {
            return false;
        }
        match &self.ingredient {
            // A parsed ingredient tests its concrete stack against the
            // walked tree (component rules included), as the snapshot does.
            Some(ingredient) => ingredient.test(stack),
            None => self.items.contains(&*stack.item),
        }
    }
}
#[derive(Clone, Debug)]
pub struct BrewingRecipe {
    pub id: String,
    pub input: PotionIngredient,
    pub reagent: PotionIngredient,
    pub output: ItemStack,
}
#[derive(Clone)]
pub struct Brewing {
    pub recipes: Vec<BrewingRecipe>,
    /// `RecipePropertySet.BREWING_REAGENTS`.
    pub reagents: HashSet<String>,
    /// Items accepted in the bottle slots (`PotionIngredient.isPotionInput`).
    pub inputs: HashSet<String>,
}
impl Brewing {
    pub fn load(root: &Path, items: &Items, overlay: &PackOverlay) -> Self {
        let sources = horizon_items::recipe_sources::sources(root, overlay).unwrap_or_else(|e| {
            log::warn!("Horizon: brewing recipes not loaded: {e}");
            Vec::new()
        });
        Self::from_sources(sources, items)
    }
    /// The brewing table of `sources`, one load's recipe files (already
    /// through the ingredient pass when the caller has one).
    pub fn from_sources(mut sources: Vec<(String, Value)>, items: &Items) -> Self {
        // Vanilla loads every file under `recipe/**` and the `type` field
        // decides the recipe class (`BrewingRecipe`'s codec), so a brewing
        // recipe outside `recipe/brewing/` brews too; the type check below
        // keeps only `minecraft:brewing` files.
        for (id, _) in &mut sources {
            *id = horizon_items::recipe_sources::qualified(id);
        }
        sources.sort_by(|a, b| a.0.cmp(&b.0));
        let mut recipes = Vec::new();
        for (id, v) in sources {
            if v["type"] != "minecraft:brewing" {
                continue;
            }
            // BrewingRecipe.output is an ItemStackTemplate: decode the whole
            // stack, not just its potion id, so custom_name, custom_effects
            // and component removals from a data pack survive the brew.
            let tag = horizon_client_core::scoreboard::json_to_tag(&v["output"]);
            let output = crate::item_data::template_from(&tag)
                .unwrap_or_else(|| ItemStack::new("minecraft:potion", 1));
            recipes.push(BrewingRecipe {
                id,
                input: PotionIngredient::parse(&v["input"], items),
                reagent: PotionIngredient::parse(&v["reagent"], items),
                output,
            });
        }
        let reagents = recipes
            .iter()
            .flat_map(|r| r.reagent.items.iter().cloned())
            .collect();
        let inputs = recipes
            .iter()
            .flat_map(|r| r.input.items.iter().cloned())
            .chain(std::iter::once("minecraft:glass_bottle".to_owned()))
            .collect();
        Self {
            recipes,
            reagents,
            inputs,
        }
    }
    pub fn find(&self, input: &ItemStack, reagent: &ItemStack) -> Option<&BrewingRecipe> {
        self.recipes
            .iter()
            .find(|r| r.input.test(input) && r.reagent.test(reagent))
    }
    pub fn is_reagent(&self, stack: &ItemStack) -> bool {
        self.reagents.contains(&*stack.item)
    }
    pub fn is_bottle(&self, stack: &ItemStack) -> bool {
        self.inputs.contains(&*stack.item)
    }
}

/// What a brewing tick asks the world to do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BrewTick {
    /// New `has_bottle_0..2` block state values.
    pub bottles: Option<[bool; 3]>,
    /// Level event 1035 (brew sound).
    pub brewed: bool,
    /// A fuel item was taken: `serverTick` marks the stand changed for it even
    /// when its `brewing_fuel` gave no uses.
    pub fuel_taken: bool,
    /// Remainders dropped at the stand.
    pub drops: Vec<ItemStack>,
}
impl BrewingStand {
    /// `BrewingStandBlockEntity.<init>`: `totalBrewTime` and `totalFuel` start
    /// at 0 (`loadAdditional` applies the 400 / 20 defaults when reading NBT).
    pub fn new() -> Self {
        Self {
            speed: 1.0,
            ..Default::default()
        }
    }
    fn brewable(&self, brewing: &Brewing) -> bool {
        let Some(ingredient) = &self.items[3] else {
            return false;
        };
        if !brewing.is_reagent(ingredient) {
            return false;
        }
        self.items[..3]
            .iter()
            .flatten()
            .any(|b| brewing.find(b, ingredient).is_some())
    }
    /// `BrewingStandBlockEntity.serverTick`.
    pub fn tick(
        &mut self,
        brewing: &Brewing,
        items: &Items,
        providers: &Providers,
        remainder: &dyn Fn(&ItemStack) -> Option<ItemStack>,
    ) -> BrewTick {
        let (mut out, due) = self.tick_to_brew(brewing, items, providers, remainder);
        if due {
            self.brew(brewing, remainder, &mut out);
        }
        self.sync_bottles(&mut out);
        out
    }
    /// `serverTick` up to its `doBrew` call: true when the brew is due now.
    /// A caller asking mods around `doBrew` runs [`Self::brew`] itself, then
    /// [`Self::sync_bottles`].
    pub fn tick_to_brew(
        &mut self,
        brewing: &Brewing,
        items: &Items,
        providers: &Providers,
        remainder: &dyn Fn(&ItemStack) -> Option<ItemStack>,
    ) -> (BrewTick, bool) {
        let mut out = BrewTick::default();
        if self.fuel <= 0
            && let Some(fuel) = self.items[4].as_mut()
            && let Some((uses, speed)) = brewing_fuel(items, fuel)
        {
            self.fuel = providers.int_value(&uses);
            self.total_fuel = self.fuel;
            self.speed = providers.float_value(&speed, 1.0);
            let remainder = remainder(fuel);
            fuel.count -= 1;
            if fuel.count == 0 {
                self.items[4] = remainder;
            } else if let Some(r) = remainder {
                out.drops.push(r);
            }
            out.fuel_taken = true;
        }
        let brewable = self.brewable(brewing);
        let mut due = false;
        if self.brew_time > 0 {
            self.brew_time -= 1;
            let same = self.items[3].as_ref().map(|s| s.item.clone()) == self.ingredient;
            if self.brew_time == 0 && brewable {
                due = true;
            } else if !brewable || !same {
                self.brew_time = 0;
            }
        } else if brewable && self.fuel > 0 {
            let speed = if self.speed > 0.0 { self.speed } else { 1.0 };
            self.fuel -= 1;
            self.brew_time = (400.0 / speed).ceil() as i32;
            self.total_brew_time = self.brew_time;
            self.ingredient = self.items[3].as_ref().map(|s| s.item.clone());
        }
        (out, due)
    }
    /// The end of `serverTick`: the `has_bottle_*` block state when the
    /// bottle slots filled or emptied.
    pub fn sync_bottles(&mut self, out: &mut BrewTick) {
        let bottles = [
            self.items[0].is_some(),
            self.items[1].is_some(),
            self.items[2].is_some(),
        ];
        if self.last_bottles != Some(bottles) {
            self.last_bottles = Some(bottles);
            out.bottles = Some(bottles);
        }
    }
    pub fn idle(&self) -> bool {
        let bottles = [
            self.items[0].is_some(),
            self.items[1].is_some(),
            self.items[2].is_some(),
        ];
        self.brew_time <= 0
            && self.items[3].is_none()
            && (self.fuel > 0 || self.items[4].is_none())
            && self.last_bottles == Some(bottles)
    }
    /// `doBrew` once `PotionBrewEvent.Pre` asked the mods with `asked`, a
    /// copy of the five slots, and whether they cancelled: a cancel puts the
    /// mods' slots in and skips the brew (the caller then fires Post);
    /// otherwise vanilla brews and the copy is dropped. Without mods (`None`)
    /// this is `doBrew`.
    pub fn brew_after_pre(
        &mut self,
        asked: Option<([Option<ItemStack>; 5], bool)>,
        brewing: &Brewing,
        remainder: &dyn Fn(&ItemStack) -> Option<ItemStack>,
        out: &mut BrewTick,
    ) {
        match asked {
            Some((stacks, true)) => self.items = stacks,
            _ => self.brew(brewing, remainder, out),
        }
    }
    /// `BrewingStandBlockEntity.doBrew`.
    pub fn brew(
        &mut self,
        brewing: &Brewing,
        remainder: &dyn Fn(&ItemStack) -> Option<ItemStack>,
        out: &mut BrewTick,
    ) {
        let Some(ingredient) = self.items[3].clone() else {
            return;
        };
        for slot in 0..3 {
            if let Some(input) = &self.items[slot]
                && let Some(r) = brewing.find(input, &ingredient)
            {
                self.items[slot] = Some(r.output.clone());
            }
        }
        let remainder = remainder(&ingredient);
        if let Some(i) = self.items[3].as_mut() {
            i.count -= 1;
            if i.count == 0 {
                self.items[3] = remainder;
            } else if let Some(r) = remainder {
                out.drops.push(r);
            }
        }
        out.brewed = true;
    }
}
/// `ItemStack.get(BREWING_FUEL)`: the stack's providers (uses, speed_multiplier),
/// respecting component patches before falling back to the item's defaults.
pub fn brewing_fuel(items: &Items, stack: &ItemStack) -> Option<(Value, Value)> {
    if let Some(data) = stack.data() {
        if data.other("!minecraft:brewing_fuel").is_some() {
            return None;
        }
        if let Some(own) = data.other("minecraft:brewing_fuel") {
            use horizon_core::nbt::Tag;
            let uses = match own.get("uses")? {
                Tag::Byte(n) => Value::from(*n),
                Tag::Short(n) => Value::from(*n),
                Tag::Int(n) => Value::from(*n),
                Tag::Long(n) => Value::from(*n),
                // Named and structured providers remain supported.
                provider => horizon_core::json_nbt::tag_to_json(provider).ok()?,
            };
            let speed = horizon_core::json_nbt::tag_to_json(own.get("speed_multiplier")?).ok()?;
            return Some((uses, speed));
        }
    }
    items.get(&stack.item).and_then(|i| i.brewing_fuel.clone())
}

#[cfg(test)]
mod tests {
    fn data_remainder(items: &super::Items, stack: &super::ItemStack) -> Option<super::ItemStack> {
        items
            .get(&stack.item)?
            .crafting_remainder
            .as_deref()
            .map(|id| super::ItemStack::new(id, 1))
    }

    use super::*;

    fn content_brewing_root(name: &str, condition: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "horizon-content-brewing-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        std::fs::create_dir_all(root.join("data/example/recipe/brewing")).unwrap();
        std::fs::write(
            root.join(horizon_items::content_namespaces::MARKER),
            br#"["example"]"#,
        )
        .unwrap();
        std::fs::write(root.join("data/example/recipe/brewing/test.json"), format!(r#"{{"type":"minecraft:brewing","input":{{"item":"minecraft:potion"}},"reagent":{{"item":"minecraft:nether_wart"}},"output":{{"id":"minecraft:diamond"}}{condition}}}"#)).unwrap();
        root
    }

    #[test]
    fn crafting_remainder_brewing_fuel_and_ingredient_use_current_stack() {
        use horizon_core::nbt::Tag;
        let items = Items::for_tests(Default::default());
        let brewing = Brewing {
            recipes: Vec::new(),
            reagents: HashSet::new(),
            inputs: HashSet::new(),
        };
        let mut fuel = ItemStack {
            damage: 2,
            ..ItemStack::new("test:tool", 1)
        };
        fuel.data_mut().set_loot_component(
            "minecraft:brewing_fuel",
            &Some(Tag::compound([
                ("uses", Tag::Int(7)),
                ("speed_multiplier", Tag::Float(1.0_f32.to_bits())),
            ])),
        );
        let worn = |s: &ItemStack| {
            Some(ItemStack {
                count: 1,
                damage: s.damage + 1,
                ..s.clone()
            })
        };
        let mut stand = BrewingStand::new();
        stand.items[4] = Some(fuel);
        stand.tick_to_brew(&brewing, &items, &Providers::empty(), &worn);
        assert_eq!(
            stand.items[4].as_ref().map(|s| (s.damage, s.count)),
            Some((3, 1))
        );
        assert_eq!(stand.fuel, 7);
        stand.items[3] = Some(ItemStack {
            damage: 2,
            ..ItemStack::new("test:tool", 1)
        });
        let mut out = BrewTick::default();
        stand.brew(&brewing, &worn, &mut out);
        assert_eq!(
            stand.items[3].as_ref().map(|s| (s.damage, s.count)),
            Some((3, 1))
        );
        assert!(out.brewed);
        assert!(out.drops.is_empty());
    }

    #[test]
    fn content_brewing_recipe_is_loaded() {
        let root = content_brewing_root("loaded", "");
        std::fs::create_dir_all(root.join("data/minecraft/recipe/brewing")).unwrap();
        std::fs::write(
            root.join("data/minecraft/recipe/brewing/test.json"),
            br#"{"type":"minecraft:brewing","output":{"id":"minecraft:emerald"}}"#,
        )
        .unwrap();
        let items = Items::for_tests(Default::default());
        let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
        assert_eq!(recipes.recipes[0].id, "example:brewing/test");
        assert_eq!(&*recipes.recipes[0].output.item, "minecraft:diamond");
        assert_eq!(recipes.recipes[1].id, "minecraft:brewing/test");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Vanilla loads every `recipe/**` file and the `type` field decides:
    /// a brewing recipe outside `recipe/brewing/` brews, and its reagent is
    /// accepted in the stand's slot.
    #[test]
    fn brewing_type_outside_the_brewing_directory_loads() {
        let root = content_brewing_root("flat", "");
        std::fs::write(
            root.join("data/example/recipe/flat.json"),
            br#"{"type":"minecraft:brewing","input":{"item":"minecraft:glass_bottle"},"reagent":{"item":"minecraft:sugar"},"output":{"id":"minecraft:emerald"}}"#,
        )
        .unwrap();
        let items = Items::for_tests(Default::default());
        let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
        let flat = recipes
            .recipes
            .iter()
            .find(|r| r.id == "example:flat")
            .expect("brewing-typed file outside brewing/ is loaded");
        assert_eq!(&*flat.output.item, "minecraft:emerald");
        let found = recipes
            .find(
                &ItemStack::new("minecraft:glass_bottle", 1),
                &ItemStack::new("minecraft:sugar", 1),
            )
            .expect("the flat recipe brews");
        assert_eq!(found.id, "example:flat");
        assert!(recipes.is_reagent(&ItemStack::new("minecraft:sugar", 1)));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The live matcher walks the same ingredient shapes as the typed
    /// snapshot (an intersection of two potion items) and qualifies a bare
    /// potion id, so the recipe the snapshot describes is the one that brews.
    #[test]
    fn brewing_bare_potion_and_intersection_ingredient_match() {
        let root = content_brewing_root("bare", "");
        std::fs::write(
            root.join("data/example/recipe/brewing/bare.json"),
            br#"{"type":"minecraft:brewing","input":{"item":{"type":"neoforge:intersection","children":["minecraft:potion","minecraft:potion"]},"potion_contents":{"potions":"water"}},"reagent":{"item":"minecraft:nether_wart"},"output":{"id":"minecraft:potion","components":{"minecraft:potion_contents":{"potion":"minecraft:awkward"}}}}"#,
        )
        .unwrap();
        let items = Items::for_tests(Default::default());
        let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
        let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
        let wart = ItemStack::new("minecraft:nether_wart", 1);
        let found = recipes
            .find(&water, &wart)
            .expect("the bare-potion intersection recipe brews");
        assert_eq!(found.id, "example:brewing/bare");
        assert_eq!(
            found
                .input
                .potions
                .as_ref()
                .map(|p| p.contains("minecraft:water")),
            Some(true)
        );
        let poison = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:poison");
        assert_ne!(
            recipes.find(&poison, &wart).map(|r| r.id.as_str()),
            Some("example:brewing/bare")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A `neoforge:components` reagent brews only with a stack carrying the
    /// named component, as the typed snapshot's ingredient tests it: a plain
    /// stack of the named item is refused.
    #[test]
    fn brewing_components_reagent_needs_the_component() {
        let root = content_brewing_root("components-reagent", "");
        std::fs::write(
            root.join("data/example/recipe/brewing/damaged.json"),
            br#"{"type":"minecraft:brewing","input":{"item":"minecraft:potion"},"reagent":{"item":{"type":"neoforge:components","items":["minecraft:diamond_sword"],"components":{"minecraft:damage":5}}},"output":{"id":"minecraft:emerald"}}"#,
        )
        .unwrap();
        let items = Items::for_tests(Default::default());
        let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
        let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
        let plain = ItemStack::new("minecraft:diamond_sword", 1);
        assert_ne!(
            recipes.find(&water, &plain).map(|r| r.id.as_str()),
            Some("example:brewing/damaged")
        );
        let mut damaged = plain.clone();
        damaged.damage = 5;
        let found = recipes
            .find(&water, &damaged)
            .expect("the damaged sword brews");
        assert_eq!(found.id, "example:brewing/damaged");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A mod kind brews by the answer the load resolved for it, the same
    /// list the typed snapshot carries, instead of failing to an empty set.
    #[test]
    fn brewing_custom_kind_uses_the_resolved_answer() {
        let items = Items::for_tests(Default::default());
        let sources = vec![(
            "example:brewing/custom".to_owned(),
            serde_json::json!({"type":"minecraft:brewing","input":{"item":"minecraft:glass_bottle"},"reagent":{"item":{"type":"fixture:thing","horizon:resolved_items":["minecraft:sugar"]}},"output":{"id":"minecraft:emerald"}}),
        )];
        let recipes = Brewing::from_sources(sources, &items);
        let found = recipes
            .find(
                &ItemStack::new("minecraft:glass_bottle", 1),
                &ItemStack::new("minecraft:sugar", 1),
            )
            .expect("the resolved custom kind brews");
        assert_eq!(found.id, "example:brewing/custom");
        let bottle = ItemStack::new("minecraft:glass_bottle", 1);
        let stone = ItemStack::new("minecraft:stone", 1);
        assert!(recipes.find(&bottle, &stone).is_none());
    }

    #[test]
    fn content_brewing_recipe_condition_is_applied() {
        let root = content_brewing_root(
            "condition",
            r#", "neoforge:conditions":[{"type":"neoforge:not","value":{"type":"neoforge:true"}}]"#,
        );
        let items = Items::for_tests(Default::default());
        let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
        assert!(recipes.recipes.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn overlay_replaces_content_brewing_recipe() {
        let root = content_brewing_root("overlay", "");
        let files = [("recipe/example:brewing/test".to_owned(), vec![br#"{"type":"minecraft:brewing","input":{"item":"minecraft:potion"},"reagent":{"item":"minecraft:nether_wart"},"output":{"id":"minecraft:emerald"}}"#.to_vec()])];
        let items = Items::for_tests(Default::default());
        let recipes = Brewing::load(&root, &items, &PackOverlay::new(&files));
        assert_eq!(recipes.recipes.len(), 1);
        assert_eq!(&*recipes.recipes[0].output.item, "minecraft:emerald");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `Ingredient.CODEC` (`HolderSetCodec`): a bare item id or `#tag` names
    /// `minecraft`'s, so `nether_wart` matches `minecraft:nether_wart` and
    /// `#planks` resolves the `minecraft:planks` tag.
    #[test]
    fn bare_ingredient_ids_name_minecrafts() {
        let mut tags = std::collections::HashMap::new();
        tags.insert(
            "minecraft:planks".to_owned(),
            ["minecraft:oak_planks".to_owned()]
                .into_iter()
                .collect::<HashSet<_>>(),
        );
        let items = Items::for_tests(tags);
        let item = PotionIngredient::parse(&serde_json::json!({"item": "nether_wart"}), &items);
        assert!(item.test(&ItemStack::new("minecraft:nether_wart", 1)));
        let tag = PotionIngredient::parse(&serde_json::json!({"item": "#planks"}), &items);
        assert!(tag.test(&ItemStack::new("minecraft:oak_planks", 1)));
        assert!(!tag.test(&ItemStack::new("minecraft:stone", 1)));
    }

    /// `ItemStackTemplate.CODEC` reads `output.id` via `Item.CODEC`: a bare id
    /// names `minecraft`'s.
    #[test]
    fn bare_output_id_names_minecrafts() {
        let root = content_brewing_root("bare-output", "");
        std::fs::create_dir_all(root.join("data/minecraft/recipe/brewing")).unwrap();
        std::fs::write(
            root.join("data/minecraft/recipe/brewing/bare.json"),
            br#"{"type":"minecraft:brewing","output":{"id":"emerald"}}"#,
        )
        .unwrap();
        let items = Items::for_tests(Default::default());
        let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
        let bare = recipes
            .recipes
            .iter()
            .find(|r| r.id == "minecraft:brewing/bare")
            .unwrap();
        assert_eq!(&*bare.output.item, "minecraft:emerald");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `BrewingRecipe.output` is a whole `ItemStackTemplate`: a pack's
    /// custom name and potion contents beyond the potion id reach the brew.
    #[test]
    fn output_keeps_its_components() {
        let root = content_brewing_root("components", "");
        std::fs::write(
            root.join("data/example/recipe/brewing/named.json"),
            br#"{"type":"minecraft:brewing","input":{"item":"minecraft:potion"},"reagent":{"item":"minecraft:sugar"},"output":{"id":"minecraft:splash_potion","count":2,"components":{"minecraft:custom_name":"Zoom","minecraft:potion_contents":{"potion":"minecraft:swiftness","custom_color":16711680,"custom_effects":[{"id":"minecraft:speed","duration":600,"amplifier":2}]}}}}"#,
        )
        .unwrap();
        let items = Items::for_tests(Default::default());
        let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
        let out = &recipes
            .recipes
            .iter()
            .find(|r| r.id == "example:brewing/named")
            .unwrap()
            .output;
        assert_eq!(&*out.item, "minecraft:splash_potion");
        assert_eq!(out.count, 2);
        assert_eq!(out.custom_name().as_deref(), Some("Zoom"));
        assert_eq!(out.potion(), Some("minecraft:swiftness"));
        assert_eq!(
            out.custom_potion_effects(),
            vec![("minecraft:speed".to_owned(), 600, 2)]
        );
        let color = out
            .data()
            .and_then(|d| d.potion_extra.iter().find(|(k, _)| k == "custom_color"))
            .and_then(|(_, t)| horizon_client_core::nbt_value::number(Some(t)));
        assert_eq!(color, Some(16711680));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stack_fuel_controls_brew_duration_and_consumption() {
        let items = Items::for_tests(Default::default());
        let brewing = Brewing {
            reagents: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
            inputs: HashSet::new(),
            recipes: vec![BrewingRecipe {
                id: "awkward".into(),
                input: PotionIngredient {
                    items: ["minecraft:potion".to_owned()].into_iter().collect(),
                    potions: Some(["minecraft:water".to_owned()].into_iter().collect()),
                    ingredient: None,
                },
                reagent: PotionIngredient {
                    items: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
                    potions: None,
                    ingredient: None,
                },
                output: ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"),
            }],
        };
        use horizon_core::nbt::Tag;
        for uses in [Tag::Byte(7), Tag::Short(7), Tag::Int(7), Tag::Long(7)] {
            let mut fuel = ItemStack::new("minecraft:stone", 2);
            fuel.data_mut().set_loot_component(
                "minecraft:brewing_fuel",
                &Some(Tag::compound([
                    ("uses", uses),
                    ("speed_multiplier", Tag::Float(2.5_f32.to_bits())),
                ])),
            );
            let mut stand = BrewingStand::new();
            stand.items[0] =
                Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"));
            stand.items[3] = Some(ItemStack::new("minecraft:nether_wart", 1));
            stand.items[4] = Some(fuel);
            let providers = Providers::empty();
            stand.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s));
            assert_eq!((stand.brew_time, stand.fuel, stand.total_fuel), (160, 6, 7));
            assert_eq!(stand.items[4].as_ref().unwrap().count, 1);
            for _ in 1..160 {
                assert!(
                    !stand
                        .tick(&brewing, &items, &providers, &|s| data_remainder(&items, s))
                        .brewed
                );
            }
            assert!(
                stand
                    .tick(&brewing, &items, &providers, &|s| data_remainder(&items, s))
                    .brewed
            );
            assert_eq!(
                stand.items[0].as_ref().unwrap().potion(),
                Some("minecraft:awkward")
            );
            assert_eq!(stand.fuel, 6);
            assert_eq!(stand.items[4].as_ref().unwrap().count, 1);
        }
    }

    #[test]
    fn potion_colours_and_names() {
        // Swiftness: speed colour 3402751 = 0x33EBFF.
        assert_eq!(potion_color(Some("minecraft:swiftness")), 0x33EBFF);
        assert_eq!(potion_color(Some("minecraft:water")), BASE_POTION_COLOR);
        // Turtle master mixes slowness x4 and resistance x3.
        let (s, r) = (9154528u32, 9520880u32);
        let mix = |sh: u32| ((s >> sh & 255) * 4 + (r >> sh & 255) * 3) / 7;
        assert_eq!(
            potion_color(Some("minecraft:turtle_master")),
            mix(16) << 16 | mix(8) << 8 | mix(0)
        );
        assert_eq!(
            potion_name_key("minecraft:splash_potion", Some("minecraft:long_swiftness")),
            "item.minecraft.splash_potion.effect.swiftness"
        );
        // A potion or a tipped arrow is named by its contents, over its
        // item_name; one whose contents were taken off is not.
        use horizon_core::nbt::Tag;
        let mut swift =
            ItemStack::new("minecraft:potion", 1).with_potion("minecraft:long_swiftness");
        swift
            .data_mut()
            .set_other("minecraft:item_name", Some(Tag::String("Bottle".into())));
        assert_eq!(
            contents_name_key(&swift).as_deref(),
            Some("item.minecraft.potion.effect.swiftness")
        );
        assert_eq!(
            contents_name_key(&ItemStack::new("minecraft:splash_potion", 1)).as_deref(),
            Some("item.minecraft.splash_potion.effect.empty")
        );
        let mut own = ItemStack::new("minecraft:tipped_arrow", 1).with_potion("minecraft:poison");
        own.data_mut()
            .potion_extra
            .push(("custom_name".into(), Tag::String("luck".into())));
        assert_eq!(
            contents_name_key(&own).as_deref(),
            Some("item.minecraft.tipped_arrow.effect.luck")
        );
        let mut taken = ItemStack::new("minecraft:potion", 1);
        taken.data_mut().set_other(
            "!minecraft:potion_contents",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(contents_name_key(&taken), None);
        assert_eq!(
            contents_name_key(&ItemStack::new("minecraft:stone", 1)),
            None
        );
        assert_eq!(format_tick_duration(9600, 20.0), "08:00");
        assert_eq!(format_tick_duration(450, 20.0), "00:22");
        assert_eq!(format_tick_duration(140, 20.0), "00:07");
        assert_eq!(format_tick_duration(1800, 20.0), "01:30");
        assert_eq!(format_tick_duration(72000, 20.0), "01:00:00");
        assert_eq!(format_tick_duration(9600, 40.0), "04:00");
        let poison = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:strong_poison");
        let t = tooltip(&poison, 1.0, 20.0, &|_| None);
        assert_eq!(t[0].0, "poison II (00:21)");
        assert_eq!(POTIONS.len(), 46);
    }

    #[test]
    fn brewing_stand_brews_after_400_ticks() {
        let mut item_tags = std::collections::HashMap::new();
        item_tags.insert("x".into(), HashSet::new());
        let items = Items::for_tests(item_tags);
        let recipe = BrewingRecipe {
            id: "awkward".into(),
            input: PotionIngredient {
                items: ["minecraft:potion".to_owned()].into_iter().collect(),
                potions: Some(["minecraft:water".to_owned()].into_iter().collect()),
                ingredient: None,
            },
            reagent: PotionIngredient {
                items: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
                potions: None,
                ingredient: None,
            },
            output: ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"),
        };
        let brewing = Brewing {
            reagents: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
            inputs: HashSet::new(),
            recipes: vec![recipe],
        };
        let providers = Providers::empty();
        let mut stand = BrewingStand::new();
        stand.fuel = 1;
        stand.items[0] = Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"));
        stand.items[2] =
            Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"));
        stand.items[3] = Some(ItemStack::new("minecraft:nether_wart", 2));
        let first = stand.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s));
        assert_eq!(first.bottles, Some([true, false, true]));
        assert_eq!((stand.brew_time, stand.fuel), (400, 0));
        let mut brewed_at = 0;
        for t in 1..=400 {
            if stand
                .tick(&brewing, &items, &providers, &|s| data_remainder(&items, s))
                .brewed
            {
                brewed_at = t;
            }
        }
        assert_eq!(brewed_at, 400);
        assert_eq!(
            stand.items[0].as_ref().unwrap().potion(),
            Some("minecraft:awkward")
        );
        // The awkward potion had no recipe and stays.
        assert_eq!(
            stand.items[2].as_ref().unwrap().potion(),
            Some("minecraft:awkward")
        );
        assert_eq!(stand.items[3].as_ref().unwrap().count, 1);
        // No fuel left: nothing more brews.
        stand.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s));
        assert_eq!(stand.brew_time, 0);
    }

    #[test]
    fn a_brewing_stand_is_idle_only_while_its_tick_changes_nothing() {
        let mut stand = BrewingStand::new();
        assert!(!stand.idle());
        stand.last_bottles = Some([false; 3]);
        assert!(stand.idle());
        stand.items[0] = Some(ItemStack::new("minecraft:potion", 1));
        assert!(!stand.idle());
        stand.last_bottles = Some([true, false, false]);
        assert!(stand.idle());
        stand.items[4] = Some(ItemStack::new("minecraft:blaze_powder", 1));
        assert!(!stand.idle());
        stand.fuel = 3;
        assert!(stand.idle());
        stand.items[3] = Some(ItemStack::new("minecraft:nether_wart", 1));
        assert!(!stand.idle());
        stand.items[3] = None;
        stand.brew_time = 5;
        assert!(!stand.idle());
    }

    /// The stand sleeps while `idle`, so its tick must change nothing then: run the real
    /// tick on idle stands and compare, and check a stand with fuel to take wakes.
    #[test]
    fn an_idle_brewing_stand_tick_changes_nothing() {
        let items = Items::for_tests(std::collections::HashMap::new());
        let brewing = Brewing {
            reagents: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
            inputs: HashSet::new(),
            recipes: vec![BrewingRecipe {
                id: "awkward".into(),
                input: PotionIngredient {
                    items: ["minecraft:potion".to_owned()].into_iter().collect(),
                    potions: Some(["minecraft:water".to_owned()].into_iter().collect()),
                    ingredient: None,
                },
                reagent: PotionIngredient {
                    items: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
                    potions: None,
                    ingredient: None,
                },
                output: ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"),
            }],
        };
        let providers = Providers::empty();
        let water = || Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"));
        let stand = |bottle: bool, fuel: i32, powder: bool| {
            let mut s = BrewingStand::new();
            s.fuel = fuel;
            if bottle {
                s.items[1] = water();
            }
            if powder {
                s.items[4] = Some(ItemStack::new("minecraft:blaze_powder", 1));
            }
            s.last_bottles = Some([false, bottle, false]);
            s
        };
        for before in [
            stand(false, 0, false),
            stand(true, 0, false),
            stand(true, 5, false),
            stand(true, 5, true),
        ] {
            assert!(before.idle(), "{before:?}");
            let mut after = before.clone();
            assert_eq!(
                after.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s)),
                BrewTick::default()
            );
            assert_eq!(format!("{after:?}"), format!("{before:?}"));
        }
        // A brewable ingredient starts the brew: not idle, and the tick changes it.
        let mut brewing_now = stand(true, 5, false);
        brewing_now.items[3] = Some(ItemStack::new("minecraft:nether_wart", 1));
        assert!(!brewing_now.idle());
        brewing_now.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s));
        assert_eq!(brewing_now.brew_time, 400);
    }

    /// #3312: `PotionContents.getPotionDescription` names the effects with
    /// translatable components, so a Russian game reads them from ru_ru.json
    /// (the prepared one; skipped without it), as the tooltip's other lines.
    #[test]
    fn effect_lines_read_the_selected_language() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("assets/minecraft/lang/ru_ru.json").exists() {
            return;
        }
        let ru = crate::lang::Language::load(&[&root], "ru_ru");
        let translate = |key: &str| ru.get(key).map(str::to_owned);
        let master =
            ItemStack::new("minecraft:tipped_arrow", 1).with_potion("minecraft:turtle_master");
        let lines = tooltip(&master, 0.125, 20.0, &translate);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].0.starts_with("Замедление IV ("), "{lines:?}");
        assert!(lines[1].0.starts_with("Сопротивление III ("), "{lines:?}");
    }

    /// Cancelled pre-hook slots replace the brew without consuming an ingredient.
    /// Uncancelled pre-hook edits are discarded before vanilla brewing runs.
    #[test]
    fn a_cancelled_brew_takes_the_mods_slots_and_an_uncancelled_one_brews() {
        let set = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect();
        let brewing = Brewing {
            reagents: set(&["minecraft:nether_wart"]),
            inputs: Default::default(),
            recipes: vec![BrewingRecipe {
                id: "awkward".into(),
                input: PotionIngredient {
                    items: set(&["minecraft:potion"]),
                    potions: Some(set(&["minecraft:water"])),
                    ingredient: None,
                },
                reagent: PotionIngredient {
                    items: set(&["minecraft:nether_wart"]),
                    potions: None,
                    ingredient: None,
                },
                output: ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"),
            }],
        };
        let items = horizon_items::items::Items::for_tests(Default::default());
        let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
        let awkward = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward");
        let fresh = || {
            let mut stand = BrewingStand::new();
            stand.items[0] = Some(water.clone());
            stand.items[3] = Some(ItemStack::new("minecraft:nether_wart", 2));
            stand
        };
        for cancel in [true, false] {
            let mut stand = fresh();
            let mut edited = stand.items.clone();
            edited[0] = Some(ItemStack::new("minecraft:diamond", 1));
            let mut out = BrewTick::default();
            stand.brew_after_pre(
                Some((edited, cancel)),
                &brewing,
                &|s| data_remainder(&items, s),
                &mut out,
            );
            assert_eq!(out.brewed, !cancel);
            assert_eq!(
                stand.items[0],
                Some(if cancel {
                    ItemStack::new("minecraft:diamond", 1)
                } else {
                    awkward.clone()
                })
            );
            assert!(stand.items[1].is_none());
            assert_eq!(
                stand.items[3].as_ref().map(|s| s.count),
                Some(if cancel { 2 } else { 1 })
            );
        }
    }

    #[test]
    fn infinite_effects_say_the_infinite_sign() {
        // MobEffectInstance.isInfiniteDuration: a -1 duration says the
        // infinite sign, not a time; a short one still says nothing.
        let translate = |key: &str| (key == "effect.duration.infinite").then(|| "∞".to_owned());
        let lines = effect_lines([("minecraft:resistance", -1, 0)], 1.0, 20.0, &translate);
        assert_eq!(lines[0].0, "resistance (∞)");
        let lines = effect_lines([("minecraft:resistance", 15, 0)], 1.0, 20.0, &translate);
        assert_eq!(lines[0].0, "resistance");
    }
    /// `PotionContents.addPotionTooltip`: the duration counts at the level's
    /// tick rate, shows unless the *unscaled* duration ends within 20 ticks
    /// (instant effects too), and is `floor(duration * scale)`.
    #[test]
    fn durations_count_at_the_tick_rate_and_test_the_unscaled_duration() {
        let translate = |_: &str| None;
        let line = |e: &str, duration: i32, scale: f32, rate: f32| {
            effect_lines([(e, duration, 0)], scale, rate, &translate)
                .remove(0)
                .0
        };
        // Swiftness, 3600 ticks: 01:30 at 40 TPS, 03:00 at 20.
        assert_eq!(line("minecraft:speed", 3600, 1.0, 40.0), "speed (01:30)");
        assert_eq!(line("minecraft:speed", 3600, 1.0, 20.0), "speed (03:00)");
        // An instant effect with a duration shows it.
        assert_eq!(
            line("minecraft:instant_health", 200, 1.0, 20.0),
            "instant_health (00:10)"
        );
        // A tipped arrow's 100-tick effect: 12 ticks once scaled, still shown.
        assert_eq!(line("minecraft:speed", 100, 0.125, 20.0), "speed (00:00)");
        // 21 ticks shows, 20 doesn't (`endsWithin` is `duration <= 20`).
        assert_eq!(line("minecraft:speed", 21, 1.0, 20.0), "speed (00:01)");
        assert_eq!(line("minecraft:speed", 20, 1.0, 20.0), "speed");
    }
    /// `PotionContents.addPotionTooltip` lists `getAllEffects`: the potion's
    /// effects, then the custom ones, and a potion with only custom effects
    /// is no "No Effects".
    #[test]
    fn the_tooltip_lists_custom_effects_too() {
        use horizon_core::nbt::Tag;
        let custom = |id: &str, duration: i32, amplifier: i32| {
            Tag::compound([
                ("id", Tag::String(id.into())),
                ("duration", Tag::Int(duration)),
                ("amplifier", Tag::Int(amplifier)),
            ])
        };
        let mut stack = ItemStack::new("minecraft:potion", 1);
        assert!(tooltip(&stack, 1.0, 20.0, &|_| None).is_empty());
        stack.data_mut().potion_extra = vec![(
            "custom_effects".into(),
            Tag::List(vec![custom("minecraft:speed", 600, 1)]),
        )];
        let lines: Vec<_> = tooltip(&stack, 1.0, 20.0, &|_| None)
            .into_iter()
            .map(|l| l.0)
            .collect();
        assert_eq!(lines, ["speed II (00:30)"]);
        let stack = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:strong_poison");
        let mut mixed = stack.clone();
        mixed.data_mut().potion_extra = vec![(
            "custom_effects".into(),
            Tag::List(vec![custom("minecraft:glowing", 200, 0)]),
        )];
        let lines: Vec<_> = tooltip(&mixed, 1.0, 20.0, &|_| None)
            .into_iter()
            .map(|l| l.0)
            .collect();
        assert_eq!(lines, ["poison II (00:21)", "glowing (00:10)"]);
    }
    #[test]
    fn custom_contents_color_and_empty_semantics() {
        use horizon_core::nbt::Tag;
        let mut stack = ItemStack::new("minecraft:tipped_arrow", 1);
        assert!(contents_empty(&stack));
        stack
            .data_mut()
            .potion_extra
            .push(("custom_effects".into(), Tag::List(Vec::new())));
        assert!(contents_empty(&stack));
        stack.data_mut().potion_extra = vec![(
            "custom_effects".into(),
            Tag::List(vec![
                Tag::compound([
                    ("id", Tag::String("minecraft:glowing".into())),
                    ("amplifier", Tag::Int(1)),
                ]),
                Tag::compound([
                    ("id", Tag::String("minecraft:poison".into())),
                    ("show_particles", Tag::Byte(0)),
                ]),
            ]),
        )];
        assert!(!contents_empty(&stack));
        // Glowing's colour; hidden poison contributes no weight.
        assert_eq!(contents_color(&stack), 0xFF94_A061);
        stack
            .data_mut()
            .potion_extra
            .push(("custom_color".into(), Tag::Int(123456)));
        assert_eq!(contents_color(&stack), 123456);
        stack.data_mut().potion_extra = vec![("custom_name".into(), Tag::String("test".into()))];
        assert!(!contents_empty(&stack));
        assert_eq!(contents_color(&stack), 0xFF38_5DC6);
    }

    #[test]
    fn fresh_brewing_stand_starts_with_zero_totals() {
        let stand = BrewingStand::new();
        assert_eq!(stand.brew_time, 0);
        assert_eq!(stand.total_brew_time, 0);
        assert_eq!(stand.fuel, 0);
        assert_eq!(stand.total_fuel, 0);
        assert_eq!(stand.speed, 1.0);
    }
}
