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
    ModEffectRegistration, ModPotionRegistration, POTIONS, PotionDef, all_effects, all_potions,
    description_id, effect, is_mod_effect, mod_effect_modifiers, mod_effects, mod_potions,
    namespaced, potion, potion_color, register_mod_effects, register_mod_effects_full,
    register_mod_effects_owned, register_mod_potions, set_pack_colors,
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
            let tag = crate::item_data::item_json_to_tag(&v["output"]);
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
mod tests;
