//! A generated stack's components as vanilla's functions read them.
use super::{LootData, LootStack, Tag, Value, json_tag, nbt_predicate_tag};
use crate::item_predicate::{
    ItemLookup, canonical_id, double_of, int_of, nbt_bool, tag_str, unsigned_byte_of,
};
use horizon_core::nbt::Compound;

const ENCHANTMENTS: &str = "minecraft:enchantments";
const STORED_ENCHANTMENTS: &str = "minecraft:stored_enchantments";

pub(super) fn levels_tag(levels: &[(String, i32)]) -> Tag {
    Tag::Compound(
        levels
            .iter()
            .map(|(id, level)| (id.as_str().into(), Tag::Int(*level)))
            .collect(),
    )
}

/// The entries of a saved `ItemEnchantments`.
pub(super) fn levels(tag: &Tag) -> Vec<(String, i32)> {
    let Tag::Compound(entries) = tag.get("levels").unwrap_or(tag) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|(id, level)| {
            let level = int_of(level).filter(|l| *l > 0)?;
            Some((canonical_id(&id.to_string_lossy()), level.min(255) as i32))
        })
        .collect()
}

impl LootStack {
    /// `ItemStack.EMPTY`: a later count doesn't bring it back.
    pub(super) fn empty() -> Self {
        Self {
            count: 0,
            ..Self::new("minecraft:air")
        }
    }
    /// The item, or air for an empty stack, as `ItemStack.typeHolder` gives it.
    pub(super) fn item(&self) -> &str {
        if self.is_empty() {
            "minecraft:air"
        } else {
            &self.item
        }
    }
    pub(super) fn is(&self, item: &str) -> bool {
        self.item() == item
    }
    /// The component `enchantments` holds, as `EnchantmentHelper.getComponentType` picks it.
    pub(super) fn enchantments_id(&self) -> &'static str {
        if self.item == "minecraft:enchanted_book" {
            STORED_ENCHANTMENTS
        } else {
            ENCHANTMENTS
        }
    }
    /// The last patch of `id`. `Some(None)` removes the component, as a `!id` entry does.
    fn patched(&self, id: &str) -> Option<Option<&Tag>> {
        self.components
            .iter()
            .rev()
            .find_map(|(k, value)| match k.strip_prefix('!') {
                Some(removed) => (removed == id).then_some(None),
                None => (k == id).then_some(value.as_ref()),
            })
    }
    /// Drop the removal of `id` and the field that holds its value.
    pub(super) fn forget(&mut self, id: &str) {
        self.names.retain(|(k, _)| k != id);
        self.components
            .retain(|(k, _)| k.strip_prefix('!') != Some(id));
        match id {
            "minecraft:damage" => self.damage = 0,
            "minecraft:potion_contents" => self.potion = None,
            "minecraft:ominous_bottle_amplifier" => self.ominous_amplifier = None,
            "minecraft:suspicious_stew_effects" => self.stew_effects.clear(),
            "minecraft:map_id" => {
                self.map = false;
                self.exploration = None;
            }
            id if id == self.enchantments_id() => self.enchantments.clear(),
            _ => {}
        }
    }
    /// Drop every patch of `id`: its value or its removal.
    pub(super) fn unpatch(&mut self, id: &str) {
        self.forget(id);
        self.components.retain(|(k, _)| k != id);
    }
    /// `PotionContents.withPotion` over the contents the stack has.
    pub(super) fn set_potion(&mut self, potion: String) {
        const ID: &str = "minecraft:potion_contents";
        // `ItemStack.getComponents` of an empty stack is empty.
        let old = self.patched(ID).flatten().filter(|_| !self.is_empty());
        let old = old.cloned();
        self.unpatch(ID);
        if let Some(Tag::Compound(mut contents)) = old {
            contents.insert("potion".into(), Tag::String(potion.as_str().into()));
            let entry = (ID.to_owned(), Some(Tag::Compound(contents)));
            self.components.push(entry);
        }
        self.potion = Some(potion);
    }
    /// Take patched stew effects into `stew_effects`.
    pub(super) fn own_stew_effects(&mut self) {
        const ID: &str = "minecraft:suspicious_stew_effects";
        let Some(patch) = self.patched(ID) else {
            return;
        };
        let effects = match patch.map(|tag| decoded(ID, tag)) {
            Some(Tag::List(effects)) => effects,
            _ => Vec::new(),
        };
        let effect = |tag: &Tag| {
            let id = tag_str(tag.get("id")?)?;
            Some((id, tag.get("duration").and_then(int_of)? as i32))
        };
        self.unpatch(ID);
        self.stew_effects = effects.iter().filter_map(effect).collect();
    }
    /// Take a patched enchantment component into `enchantments`. False when the stack has
    /// none to write to (`EnchantmentHelper.updateEnchantments` returns there).
    pub(super) fn own_enchantments(&mut self) -> bool {
        let id = self.enchantments_id();
        if self.is_empty() || matches!(self.patched(id), Some(None)) {
            return false;
        }
        if let Some(Some(tag)) = self.patched(id) {
            let levels = levels(tag);
            self.unpatch(id);
            self.enchantments = levels;
        }
        true
    }
}

impl LootData {
    fn default_component(&self, item: &str, id: &str) -> Option<Tag> {
        self.defaults.get(item)?.get(id).and_then(json_tag)
    }
    pub(super) fn is_default(&self, item: &str, id: &str, value: &Tag) -> bool {
        self.default_component(item, id)
            .is_some_and(|default| same_component(id, &default, value))
    }
    /// `PatchedDataComponentMap.set`: a value equal to the item's default is no patch.
    pub(super) fn set_component(&self, stack: &mut LootStack, id: &str, value: Tag) {
        stack.unpatch(id);
        if !self.is_default(&stack.item, id, &value) {
            stack.components.push((id.to_owned(), Some(value)));
        }
    }
    /// `PatchedDataComponentMap.remove`: only an item with a default keeps the removal.
    pub(super) fn remove_component(&self, stack: &mut LootStack, id: &str) {
        stack.unpatch(id);
        if self.default_component(&stack.item, id).is_some() {
            let removal = (format!("!{id}"), Some(Tag::Compound(Compound::default())));
            stack.components.push(removal);
        }
    }
    /// [`Self::set_component`] for the damage or an ominous bottle's amplifier, whose
    /// fields can't tell a 0 from no value.
    pub(super) fn set_number(&self, stack: &mut LootStack, id: &str, value: i32) {
        self.set_component(stack, id, Tag::Int(value));
        if value != 0 {
            stack.unpatch(id);
            match id {
                "minecraft:damage" => stack.damage = value,
                _ => stack.ominous_amplifier = Some(value),
            }
        }
    }
    /// `ItemStack.transmuteCopy`: another item with the same patch, so a sword's enchantments
    /// don't become a book's stored ones. `PatchedDataComponentMap.fromPatch` drops what the
    /// new item's defaults make redundant.
    pub(super) fn transmute(&self, stack: &mut LootStack, item: &str) {
        if stack.is_empty() {
            *stack = LootStack::empty();
            return;
        }
        let before = stack.enchantments_id();
        stack.item = item.to_owned();
        if stack.enchantments_id() != before {
            let kept = std::mem::take(&mut stack.enchantments);
            if !kept.is_empty() && stack.patched(before).is_none() {
                let entry = (before.to_owned(), Some(levels_tag(&kept)));
                stack.components.push(entry);
            }
            stack.own_enchantments();
        }
        let patches = stack.components.iter().map(|(id, _)| id);
        let ids: Vec<String> = patches
            .chain(stack.names.iter().map(|(id, _)| id))
            .map(|id| id.trim_start_matches('!').to_owned())
            .collect();
        for id in ids {
            let redundant = match self.component(stack, &id) {
                Some(value) => self.is_default(item, &id, &value),
                None => self.default_component(item, &id).is_none(),
            };
            if redundant {
                stack.unpatch(&id);
            }
        }
    }
    /// The compound component `id`, empty when the stack has none.
    pub(super) fn compound(&self, stack: &LootStack, id: &str) -> Compound {
        match self.component(stack, id) {
            Some(Tag::Compound(map)) => map,
            _ => Compound::default(),
        }
    }
    /// [`Self::compound`] for a list component.
    pub(super) fn list(&self, stack: &LootStack, id: &str) -> Vec<Tag> {
        match self.component(stack, id) {
            Some(Tag::List(values)) => values,
            _ => Vec::new(),
        }
    }
}

impl ItemLookup for LootData {
    type Stack = LootStack;
    fn item<'a>(&self, stack: &'a LootStack) -> &'a str {
        stack.item()
    }
    fn count(&self, stack: &LootStack) -> i64 {
        i64::from(stack.get_count())
    }
    /// `ItemStack.getComponents` is empty for an empty stack, though a write to it is kept.
    fn component(&self, stack: &LootStack, id: &str) -> Option<Tag> {
        if stack.is_empty() {
            return None;
        }
        if let Some(patch) = stack.patched(id) {
            return patch.cloned();
        }
        let text = |s: &String| Tag::String(s.as_str().into());
        let modelled = match id {
            "minecraft:damage" if stack.damage != 0 => Some(Tag::Int(stack.damage)),
            "minecraft:potion_contents" => {
                let potion = stack.potion.as_ref();
                potion.map(|p| Tag::compound([("potion", text(p))]))
            }
            "minecraft:map_id" if stack.map => Some(Tag::Int(0)),
            "minecraft:ominous_bottle_amplifier" => {
                stack.ominous_amplifier.map(|a| Tag::Int(a.clamp(0, 4)))
            }
            "minecraft:suspicious_stew_effects" if !stack.stew_effects.is_empty() => {
                let effect = |(id, duration): &(String, i32)| {
                    Tag::compound([("id", text(id)), ("duration", Tag::Int(*duration))])
                };
                Some(Tag::List(stack.stew_effects.iter().map(effect).collect()))
            }
            id if id == stack.enchantments_id() && !stack.enchantments.is_empty() => {
                Some(levels_tag(&stack.enchantments))
            }
            id => {
                let name = stack.names.iter().rev().find(|(k, _)| k == id);
                name.and_then(|(_, text)| json_tag(text))
            }
        };
        modelled.or_else(|| self.default_component(&stack.item, id))
    }
    fn stack(&self, template: &Tag) -> Option<LootStack> {
        self.stack_from_template(template)
    }
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        self.in_tag(registry, &canonical_id(tag), id)
    }
    fn snbt(&self, text: &str) -> Option<Tag> {
        snbt(text)
    }
    fn component_equals(&self, id: &str, have: &Tag, want: &Tag, _depth: usize) -> bool {
        same_component(id, have, want)
    }
    fn text_equals(&self, a: &Tag, b: &Tag) -> bool {
        same_text(a, b)
    }
}

fn snbt(text: &str) -> Option<Tag> {
    nbt_predicate_tag(&Value::String(text.to_owned()))
}

/// Two saved values of component `id` that decode alike (`Objects.equals` in
/// `DataComponentExactPredicate.test`).
pub fn same_component(id: &str, have: &Tag, want: &Tag) -> bool {
    let (saved, wanted) = (decoded(id, have), decoded(id, want));
    match (id, want) {
        ("minecraft:custom_data" | "minecraft:bucket_entity_data", Tag::String(text)) => {
            snbt(&text.to_string_lossy()).as_ref() == Some(have)
        }
        (
            "minecraft:custom_data"
            | "minecraft:bucket_entity_data"
            | "minecraft:entity_data"
            | "minecraft:block_entity_data",
            _,
        ) => saved == wanted,
        (
            "minecraft:container"
            | "minecraft:bundle_contents"
            | "minecraft:charged_projectiles"
            | "minecraft:pot_decorations"
            | "minecraft:sulfur_cube_content"
            | "minecraft:use_remainder",
            _,
        ) => stacks_equal(&saved, &wanted),
        ("minecraft:bees", _) => bees_equal(&saved, &wanted),
        // Codecs with plain strings: `decoded` names the ids beside them.
        (
            "minecraft:custom_name"
            | "minecraft:item_name"
            | "minecraft:lore"
            | "minecraft:written_book_content"
            | "minecraft:writable_book_content"
            | "minecraft:custom_model_data"
            | "minecraft:block_state"
            | "minecraft:profile"
            | "minecraft:potion_contents"
            | "minecraft:attribute_modifiers"
            | "minecraft:sign_text_front"
            | "minecraft:sign_text_back",
            _,
        ) => same_value(&saved, &wanted, false),
        _ => same_value(&saved, &wanted, true),
    }
}

/// Two saved stacks, their slots or lists of them, alike in every component.
fn stacks_equal(a: &Tag, b: &Tag) -> bool {
    match (a, b) {
        (Tag::List(a), Tag::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| stacks_equal(a, b))
        }
        (Tag::Compound(x), Tag::Compound(y)) => {
            let alike = |(key, a): (&horizon_core::nbt::JavaString, &Tag)| {
                y.get(key).is_some_and(|b| match &*key.to_string_lossy() {
                    "item" | "back" | "left" | "right" | "front" => stacks_equal(a, b),
                    "components" => patches_equal(a, b),
                    _ => same_value(a, b, false),
                })
            };
            x.len() == y.len() && x.iter().all(alike)
        }
        _ => a == b,
    }
}
/// Two lists of a hive's occupants: the ticks by value, the entity's raw NBT type for type.
fn bees_equal(a: &Tag, b: &Tag) -> bool {
    let (Tag::List(a), Tag::List(b)) = (a, b) else {
        return a == b;
    };
    let ticks = |bee: &Tag, key| bee.get(key).and_then(int_of);
    let alike = |(a, b): (&Tag, &Tag)| {
        a.get("entity_data") == b.get("entity_data")
            && ["ticks_in_hive", "min_ticks_in_hive"]
                .iter()
                .all(|key| ticks(a, key) == ticks(b, key))
    };
    a.len() == b.len() && a.iter().zip(b).all(alike)
}

fn patches_equal(a: &Tag, b: &Tag) -> bool {
    let (Tag::Compound(x), Tag::Compound(y)) = (a, b) else {
        return a == b;
    };
    let alike = |(id, a): (&horizon_core::nbt::JavaString, &Tag)| {
        let b = y.get(id);
        b.is_some_and(|b| same_component(&id.to_string_lossy(), a, b))
    };
    x.len() == y.len() && x.iter().all(alike)
}

/// A saved id with its default namespace.
fn named(tag: &Tag) -> Tag {
    match tag {
        Tag::String(id) => Tag::String(canonical_id(&id.to_string_lossy()).as_str().into()),
        _ => tag.clone(),
    }
}

/// A saved compound with the named fields that are there replaced.
fn with(tag: &Tag, fields: &[(&str, fn(&Tag) -> Tag)]) -> Tag {
    let mut tag = tag.clone();
    for (key, decode) in fields {
        if let Some(value) = tag.get_mut(key) {
            *value = decode(value);
        }
    }
    tag
}

/// A saved compound, or each of a list, with its `id` named.
fn with_ids(tag: &Tag) -> Tag {
    match tag {
        Tag::List(values) => Tag::List(values.iter().map(with_ids).collect()),
        _ => with(tag, &[("id", named)]),
    }
}

/// A saved set of ids, whose order doesn't count.
fn set(tag: &Tag) -> Tag {
    let Tag::List(ids) = tag else {
        return tag.clone();
    };
    let ids: std::collections::BTreeSet<String> = ids
        .iter()
        .map(named)
        .filter_map(|id| tag_str(&id))
        .collect();
    Tag::List(
        ids.iter()
            .map(|id| Tag::String(id.as_str().into()))
            .collect(),
    )
}

/// [`with`], and the fields that aren't there at their codec's default.
fn filled<const N: usize>(tag: &Tag, fields: [(&str, fn(&Tag) -> Tag, Tag); N]) -> Tag {
    let mut tag = tag.clone();
    if let Tag::Compound(saved) = &mut tag {
        for (key, decode, default) in fields {
            let value = saved.get(&key.into()).map_or(default, decode);
            saved.insert(key.into(), value);
        }
    }
    tag
}

/// A saved `FireworkExplosion`.
fn explosion(tag: &Tag) -> Tag {
    let colors = |tag: &Tag| match tag {
        Tag::IntArray(colors) => Tag::List(colors.iter().map(|c| Tag::Int(*c)).collect()),
        _ => tag.clone(),
    };
    let flag = |tag: &Tag| nbt_bool(tag).map_or_else(|| tag.clone(), |b| Tag::Byte(i8::from(b)));
    let fields: [(&str, fn(&Tag) -> Tag, Tag); 4] = [
        ("colors", colors, Tag::List(Vec::new())),
        ("fade_colors", colors, Tag::List(Vec::new())),
        ("has_trail", flag, Tag::Byte(0)),
        ("has_twinkle", flag, Tag::Byte(0)),
    ];
    filled(tag, fields)
}

/// A saved `Fireworks`.
fn fireworks(tag: &Tag) -> Tag {
    let flight = |tag: &Tag| {
        unsigned_byte_of(tag).map_or_else(|| tag.clone(), |flight| Tag::Int(flight.into()))
    };
    let explosions = |tag: &Tag| match tag {
        Tag::List(explosions) => Tag::List(explosions.iter().map(explosion).collect()),
        _ => tag.clone(),
    };
    let fields: [(&str, fn(&Tag) -> Tag, Tag); 2] = [
        ("flight_duration", flight, Tag::Int(0)),
        ("explosions", explosions, Tag::List(Vec::new())),
    ];
    filled(tag, fields)
}

/// A saved `ItemStackTemplate`: an id alone, or a record whose defaults are a count of 1 and
/// an empty patch.
fn template(tag: &Tag) -> Tag {
    if let Tag::String(_) = tag {
        return Tag::compound([("id", named(tag))]);
    }
    let mut tag = with(tag, &[("id", named), ("components", patch)]);
    if let Tag::Compound(fields) = &mut tag {
        if fields.get(&"count".into()).and_then(int_of) == Some(1) {
            fields.remove(&"count".into());
        }
        if matches!(fields.get(&"components".into()), Some(Tag::Compound(patch)) if patch.is_empty())
        {
            fields.remove(&"components".into());
        }
    }
    tag
}

/// A saved `DataComponentPatch` with its ids named.
fn patch(tag: &Tag) -> Tag {
    let Tag::Compound(entries) = tag else {
        return tag.clone();
    };
    let entry = |(id, value): (&horizon_core::nbt::JavaString, &Tag)| {
        let id = id.to_string_lossy();
        let id = match id.strip_prefix('!') {
            Some(id) => format!("!{}", canonical_id(id)),
            None => canonical_id(&id),
        };
        (id.as_str().into(), value.clone())
    };
    Tag::Compound(entries.iter().map(entry).collect())
}

/// The optional fields of a component's codec, and what each one is when it isn't there.
/// A field without such a value isn't here, nor are the fields inside an inline registry entry.
fn defaults(id: &str) -> Vec<(&'static str, Tag)> {
    let flag = |on: bool| Tag::Byte(i8::from(on));
    let float = |value: f32| Tag::Float(value.to_bits());
    let text = |value: &str| Tag::String(value.into());
    let none = || Tag::List(Vec::new());
    let reduction = || {
        Tag::compound([
            ("base", float(0.0)),
            ("factor", float(1.0)),
            ("horizontal_blocking_angle", float(90.0)),
        ])
    };
    let item_damage = || {
        Tag::compound([
            ("threshold", float(1.0)),
            ("base", float(0.0)),
            ("factor", float(1.0)),
        ])
    };
    match id {
        "minecraft:attack_animation" | "minecraft:interact_animation" => {
            vec![("type", text("whack")), ("duration", Tag::Int(6))]
        }
        "minecraft:attack_range" => vec![
            ("min_reach", float(0.0)),
            ("max_reach", float(3.0)),
            ("min_creative_reach", float(0.0)),
            ("max_creative_reach", float(5.0)),
            ("hitbox_margin", float(0.3)),
            ("mob_factor", float(1.0)),
        ],
        "minecraft:blocks_attacks" => vec![
            ("block_delay_seconds", float(0.0)),
            ("disable_cooldown_scale", float(1.0)),
            ("damage_reductions", Tag::List(vec![reduction()])),
            ("item_damage", item_damage()),
        ],
        "minecraft:consumable" => vec![
            ("consume_seconds", float(1.6)),
            ("animation", text("eat")),
            ("has_consume_particles", flag(true)),
            ("on_consume_effects", none()),
        ],
        "minecraft:container_loot" => vec![("seed", Tag::Long(0))],
        "minecraft:custom_model_data" => vec![
            ("floats", none()),
            ("flags", none()),
            ("strings", none()),
            ("colors", none()),
        ],
        "minecraft:death_protection" => vec![("death_effects", none())],
        "minecraft:equippable" => vec![
            ("dispensable", flag(true)),
            ("swappable", flag(true)),
            ("damage_on_hurt", flag(true)),
            ("equip_on_interact", flag(false)),
            ("can_be_sheared", flag(false)),
        ],
        "minecraft:food" => vec![("can_always_eat", flag(false))],
        "minecraft:instrument" => vec![("durability_damage", Tag::Int(0))],
        "minecraft:kinetic_weapon" => vec![
            ("contact_cooldown_ticks", Tag::Int(10)),
            ("delay_ticks", Tag::Int(0)),
            ("forward_movement", float(0.0)),
            ("damage_multiplier", float(1.0)),
        ],
        "minecraft:lodestone_tracker" => vec![("tracked", flag(true))],
        "minecraft:piercing_weapon" => {
            vec![("deals_knockback", flag(true)), ("dismounts", flag(false))]
        }
        "minecraft:potion_contents" => vec![("custom_effects", none())],
        "minecraft:profile" => vec![("properties", none())],
        "minecraft:sign_text_front" | "minecraft:sign_text_back" => {
            vec![("color", text("black")), ("has_glowing_text", flag(false))]
        }
        "minecraft:tool" => vec![
            ("default_mining_speed", float(1.0)),
            ("damage_per_block", Tag::Int(1)),
            ("can_destroy_blocks_in_creative", flag(true)),
        ],
        "minecraft:tooltip_display" => vec![
            ("split_lines", flag(true)),
            ("hide_tooltip", flag(false)),
            ("hidden_components", none()),
        ],
        "minecraft:use_effects" => vec![
            ("can_sprint", flag(false)),
            ("interact_vibrations", flag(true)),
            ("speed_multiplier", float(0.2)),
        ],
        "minecraft:weapon" => vec![
            ("item_damage_per_attack", Tag::Int(1)),
            ("disable_blocking_for_seconds", float(0.0)),
        ],
        "minecraft:writable_book_content" => vec![("pages", none())],
        "minecraft:written_book_content" => vec![
            ("generation", Tag::Int(0)),
            ("pages", none()),
            ("resolved", flag(false)),
        ],
        _ => Vec::new(),
    }
}

/// Components whose decimals `Codec.FLOAT` reads: two numbers with the same `f32` are one.
/// `attribute_modifiers` and the place in `map_decorations` are doubles, and raw NBT keeps
/// its types.
const FLOATS: [&str; 20] = [
    "minecraft:attack_range",
    "minecraft:blocks_attacks",
    "minecraft:break_sound",
    "minecraft:brewing_fuel",
    "minecraft:consumable",
    "minecraft:cooking_fuel",
    "minecraft:custom_model_data",
    "minecraft:death_protection",
    "minecraft:equippable",
    "minecraft:food",
    "minecraft:instrument",
    "minecraft:kinetic_weapon",
    "minecraft:minimum_attack_charge",
    "minecraft:mob_visibility",
    "minecraft:piercing_weapon",
    "minecraft:potion_duration_scale",
    "minecraft:tool",
    "minecraft:use_cooldown",
    "minecraft:use_effects",
    "minecraft:weapon",
];

/// The whole numbers inside [`FLOATS`]: `Codec.INT` cuts a decimal off, it doesn't round.
const WHOLE: [&str; 11] = [
    "amplifier",
    "burn_time",
    "contact_cooldown_ticks",
    "damage_per_block",
    "delay_ticks",
    "durability_damage",
    "duration",
    "item_damage_per_attack",
    "max_duration_ticks",
    "nutrition",
    "uses",
];

/// Every double in a saved value as the float `Codec.FLOAT` reads, but [`WHOLE`] as integers.
fn floats(tag: &Tag) -> Tag {
    match tag {
        Tag::Double(bits) => Tag::Float((f64::from_bits(*bits) as f32).to_bits()),
        Tag::List(values) => Tag::List(values.iter().map(floats).collect()),
        Tag::Compound(fields) => {
            let field = |(key, value): (&horizon_core::nbt::JavaString, &Tag)| {
                let whole = WHOLE.contains(&&*key.to_string_lossy());
                let whole = whole.then(|| int_of(value)).flatten();
                let value = whole.map_or_else(|| floats(value), |value| Tag::Int(value as i32));
                (key.clone(), value)
            };
            Tag::Compound(fields.iter().map(field).collect())
        }
        _ => tag.clone(),
    }
}

/// A saved number as `Codec.FLOAT` reads it: a big whole one is rounded too.
fn float(tag: &Tag) -> Tag {
    match double_of(tag) {
        Some(value) => Tag::Float((value as f32).to_bits()),
        None => tag.clone(),
    }
}

/// Each entry of a saved list decoded.
fn each(tag: &Tag, decode: fn(&Tag) -> Tag) -> Tag {
    match tag {
        Tag::List(values) => Tag::List(values.iter().map(decode).collect()),
        _ => tag.clone(),
    }
}

/// A saved `MobEffectInstance`: the icon shows with the particles unless it says otherwise,
/// and `equals` leaves the hidden effect out.
fn mob_effect(tag: &Tag) -> Tag {
    let amplifier =
        |tag: &Tag| unsigned_byte_of(tag).map_or_else(|| tag.clone(), |v| Tag::Int(v.into()));
    let particles = tag.get("show_particles").cloned();
    let particles = particles.unwrap_or(Tag::Byte(1));
    let fields: [(&str, fn(&Tag) -> Tag, Tag); 5] = [
        ("amplifier", amplifier, Tag::Int(0)),
        ("duration", Tag::clone, Tag::Int(0)),
        ("ambient", Tag::clone, Tag::Byte(0)),
        ("show_icon", Tag::clone, particles.clone()),
        ("show_particles", Tag::clone, particles),
    ];
    let mut tag = filled(&with(tag, &[("id", named)]), fields);
    if let Tag::Compound(fields) = &mut tag {
        fields.remove(&"hidden_effect".into());
    }
    tag
}

/// A color `RGB_COLOR_CODEC` reads: a number, or its three channels.
fn color(tag: &Tag) -> Tag {
    horizon_core::color::rgb_color_from_tag(tag).map_or_else(|| tag.clone(), Tag::Int)
}

/// A saved `KineticWeapon.Condition`.
fn kinetic_condition(tag: &Tag) -> Tag {
    let zero = Tag::Float(0.0_f32.to_bits());
    let fields: [(&str, fn(&Tag) -> Tag, Tag); 2] = [
        ("min_speed", Tag::clone, zero.clone()),
        ("min_relative_speed", Tag::clone, zero),
    ];
    filled(tag, fields)
}

/// A saved `ItemAttributeModifiers.Entry`.
fn attribute(tag: &Tag) -> Tag {
    let display = Tag::compound([("type", Tag::String("default".into()))]);
    let fields: [(&str, fn(&Tag) -> Tag, Tag); 2] = [
        ("slot", Tag::clone, Tag::String("any".into())),
        ("display", Tag::clone, display),
    ];
    filled(&with(tag, &[("type", named), ("id", named)]), fields)
}

/// A saved `ConsumeEffect`.
fn consume_effect(tag: &Tag) -> Tag {
    let kind = tag.get("type").map(named).as_ref().and_then(tag_str);
    match kind.as_deref() {
        Some("minecraft:apply_effects") => filled(
            &with(tag, &[("effects", |effects| each(effects, mob_effect))]),
            [("probability", Tag::clone, Tag::Float(1.0_f32.to_bits()))],
        ),
        Some("minecraft:teleport_randomly") => filled(
            tag,
            [
                ("diameter", Tag::clone, Tag::Float(16.0_f32.to_bits())),
                ("directional_particles", Tag::clone, Tag::Byte(1)),
            ],
        ),
        _ => tag.clone(),
    }
}

/// A saved value as its codec reads it, with the fields the codec fills in.
fn decoded(id: &str, tag: &Tag) -> Tag {
    let mut tag = decoded_fields(id, tag);
    if FLOATS.contains(&id) {
        tag = floats(&tag);
    }
    if let Tag::Compound(fields) = &mut tag {
        for (key, default) in defaults(id) {
            fields.entry(key.into()).or_insert(default);
        }
    }
    tag
}

fn decoded_fields(id: &str, tag: &Tag) -> Tag {
    match (id, tag) {
        (ENCHANTMENTS | STORED_ENCHANTMENTS, _) => levels_tag(&levels(tag)),
        ("minecraft:potion_contents", Tag::String(_)) => Tag::compound([("potion", named(tag))]),
        ("minecraft:potion_contents", _) => {
            let effects = |tag: &Tag| each(tag, mob_effect);
            with(tag, &[("potion", named), ("custom_effects", effects)])
        }
        ("minecraft:consumable", _) => {
            let effects = |tag: &Tag| each(tag, consume_effect);
            with(tag, &[("on_consume_effects", effects)])
        }
        ("minecraft:death_protection", _) => {
            let effects = |tag: &Tag| each(tag, consume_effect);
            with(tag, &[("death_effects", effects)])
        }
        ("minecraft:blocks_attacks", _) => {
            let reductions = |tag: &Tag| {
                each(tag, |tag| {
                    let angle = Tag::Float(90.0_f32.to_bits());
                    filled(tag, [("horizontal_blocking_angle", Tag::clone, angle)])
                })
            };
            with(tag, &[("damage_reductions", reductions)])
        }
        ("minecraft:kinetic_weapon", _) => with(
            tag,
            &[
                ("dismount_conditions", kinetic_condition),
                ("knockback_conditions", kinetic_condition),
                ("damage_conditions", kinetic_condition),
            ],
        ),
        ("minecraft:custom_model_data", _) => {
            let numbers = |tag: &Tag| each(tag, float);
            let colors = |tag: &Tag| each(tag, color);
            with(tag, &[("floats", numbers), ("colors", colors)])
        }
        ("minecraft:dyed_color", _) => color(tag),
        ("minecraft:map_decorations", Tag::Compound(entries)) => {
            let rotated = |tag: &Tag| with(tag, &[("rotation", floats)]);
            let entry =
                |(key, tag): (&horizon_core::nbt::JavaString, &Tag)| (key.clone(), rotated(tag));
            Tag::Compound(entries.iter().map(entry).collect())
        }
        ("minecraft:attribute_modifiers", _) => each(tag, attribute),
        ("minecraft:entity_data" | "minecraft:block_entity_data", _) => with_ids(tag),
        ("minecraft:bees", Tag::List(bees)) => {
            let bee = |bee: &Tag| with(bee, &[("entity_data", with_ids)]);
            Tag::List(bees.iter().map(bee).collect())
        }
        ("minecraft:profile", Tag::String(_)) => Tag::compound([("name", tag.clone())]),
        ("minecraft:sign_text_front" | "minecraft:sign_text_back", Tag::Compound(side)) => {
            let mut side = side.clone();
            if let Some(messages) = side.get(&"messages".into()).cloned() {
                side.entry("filtered_messages".into()).or_insert(messages);
            }
            Tag::Compound(side)
        }
        ("minecraft:profile", _) => with(
            tag,
            &[("texture", named), ("cape", named), ("elytra", named)],
        ),
        ("minecraft:use_remainder" | "minecraft:sulfur_cube_content", _) => template(tag),
        ("minecraft:pot_decorations", _) => with(
            tag,
            &[
                ("back", template),
                ("left", template),
                ("right", template),
                ("front", template),
            ],
        ),
        ("minecraft:firework_explosion", _) => explosion(tag),
        ("minecraft:fireworks", _) => fireworks(tag),
        ("minecraft:tooltip_display", _) => with(tag, &[("hidden_components", set)]),
        ("minecraft:bundle_contents" | "minecraft:charged_projectiles", Tag::List(items)) => {
            Tag::List(items.iter().map(template).collect())
        }
        ("minecraft:container", Tag::List(slots)) => {
            let slot = |slot: &Tag| with(slot, &[("item", template)]);
            Tag::List(slots.iter().map(slot).collect())
        }
        ("minecraft:suspicious_stew_effects", Tag::List(effects)) => {
            let effect = |effect: &Tag| {
                Tag::compound([
                    ("id", effect.get("id").map_or(Tag::End, named)),
                    (
                        "duration",
                        effect.get("duration").cloned().unwrap_or(Tag::Int(160)),
                    ),
                ])
            };
            Tag::List(effects.iter().map(effect).collect())
        }
        _ => tag.clone(),
    }
}

/// `MutableComponent.equals` on two saved text components.
pub fn same_text(a: &Tag, b: &Tag) -> bool {
    same_value(a, b, false)
}

/// Two saved values that decode alike: numbers by value whatever their width, a text
/// component with only a `text` as its plain string, and with `ids` a string without a
/// namespace as the `minecraft` id.
fn same_value(a: &Tag, b: &Tag, ids: bool) -> bool {
    let plain = |tag: &Tag| match tag {
        Tag::Compound(map) if map.len() == 1 + usize::from(tag.get("type").is_some()) => {
            tag.get("text").cloned()
        }
        _ => None,
    };
    match (a, b) {
        (Tag::List(a), Tag::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b, ids))
        }
        (Tag::Compound(x), Tag::Compound(y)) => {
            x.len() == y.len()
                && x.iter().all(|(key, a)| {
                    // An inline instrument, trim or song has a text beside its ids.
                    let ids = ids && &*key.to_string_lossy() != "description";
                    y.get(key).is_some_and(|b| same_value(a, b, ids))
                })
        }
        (Tag::Compound(_), Tag::String(_)) => plain(a).as_ref() == Some(b),
        (Tag::String(_), Tag::Compound(_)) => plain(b).as_ref() == Some(a),
        (Tag::String(_), Tag::String(_)) if ids => named(a) == named(b),
        (Tag::Long(a), Tag::Long(b)) => a == b,
        _ => match (double_of(a), double_of(b)) {
            (Some(a), Some(b)) => a == b,
            _ => a == b,
        },
    }
}

#[cfg(test)]
#[path = "function_tests.rs"]
mod function_tests;
