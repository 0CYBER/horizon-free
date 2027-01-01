//! Item stack components beyond count and damage: enchantments, stored
//! (book) enchantments, `repair_cost`, `custom_name`, `potion_contents` and
//! `trim`, with their NBT form in vanilla's `components` compound.
#[path = "item_data/brewing_fuel.rs"]
pub mod brewing_fuel;
#[path = "item_data/component_values.rs"]
pub mod component_values;
#[path = "item_data/cooking_fuel.rs"]
pub mod cooking_fuel;
#[path = "item_data/custom_model_data.rs"]
pub mod custom_model_data;
#[path = "item_data/default_names.rs"]
pub mod default_names;
#[path = "item_data/ingredient_components.rs"]
pub mod ingredient_components;
use crate::items::{ItemInfo, ItemStack};
mod books_and_templates;
mod canonical;
mod decode;
mod encode;
mod prototypes;
mod stack;

pub(crate) use books_and_templates::saved_template;
#[cfg(test)]
use books_and_templates::{RAW_COMPONENTS, TEMPLATE_DECODES};
pub use books_and_templates::{
    TEMPLATE_COUNTS, all_bricks, canon_stack, canon_tag, component_json_to_tag, component_readings,
    components_json_to_tag, item_json_to_tag, parse_stack, parse_stack_in, stack_from_hover,
    template_from,
};
use books_and_templates::{
    collapsed_text, decode_template, explosion_from, explosion_tag, read_text, template_tag,
    writable_pages_from_tag, written_book_from_tag, written_book_tag,
};
pub use canonical::canonical_component_value;
use canonical::{
    canon_mob_effect, canonical_float_tag, canonical_nested_number_tags, canonical_other_component,
    canonical_saved_components, consume_effect_kind, with_full_ids,
};
pub(crate) use decode::decode_stack_components;
pub use decode::{decode_components, decode_components_for_item};
pub(crate) use encode::encode_saved_components;
pub use encode::{
    components_tag, encode_components, encode_components_with_items, encode_extra_components,
};
use encode::{
    components_tag_inner, elided_prototype_key, is_prototype_patch, normalize_saved_stack,
};
use prototypes::vanilla_potion_duration_scale;
pub use prototypes::{
    apply_components_and_validate, clean_stack, clean_stacks, command_components,
    drop_prototype_values, effective_components, prototype_patch, same_component_value,
    strict_contained_violation,
};
pub(crate) use prototypes::{elide_prototype_fireworks, prototype_patch_for_item};

/// The item prototypes of one game, by item id (`Items::component_defaults`).
pub type ItemPrototypes = std::collections::HashMap<String, horizon_core::nbt::Compound>;
use stack::{int, levels_tag, plain_component, read_levels, string};
pub use stack::{set_level, upgrade};

use horizon_core::equipment_slot::EquipmentSlot;
use horizon_core::nbt::{JavaString, Tag};
use horizon_world::item_predicate::unsigned_byte_of;
use std::collections::{BTreeMap, BTreeSet};

/// One item attribute modifier, as `ItemAttributeModifiers.Entry` holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct ModifierRow {
    /// The attribute's id (`type` in the component): `minecraft:armor`.
    pub attribute: String,
    /// The modifier's id.
    pub id: String,
    pub amount: f64,
    /// `add_value`, `add_multiplied_base` or `add_multiplied_total`.
    pub operation: String,
    /// The `EquipmentSlotGroup` it applies in: `mainhand`, `armor`, `any`...
    pub slot: String,
    /// Coverage of a mod's named slot group, carried in memory from the
    /// mod API so evaluators apply the modifier only in covered slots.
    /// `None` is unrestricted. Not part of the stored component: a row
    /// read back from a stack has `None`.
    pub coverage: Option<BTreeSet<EquipmentSlot>>,
}
impl ModifierRow {
    pub fn new(attribute: &str, id: &str, amount: f64, operation: &str, slot: &str) -> Self {
        Self {
            attribute: attribute.to_owned(),
            id: id.to_owned(),
            amount,
            operation: operation.to_owned(),
            slot: slot.to_owned(),
            coverage: None,
        }
    }
    /// This row with named-group `coverage`.
    pub fn with_coverage(mut self, coverage: Option<BTreeSet<EquipmentSlot>>) -> Self {
        self.coverage = coverage;
        self
    }
}

/// `ItemAttributeModifiers.CODEC`: the entries of an `attribute_modifiers`
/// list (`type`, `id`, `amount`, `operation`, `slot` defaulting to `any`).
/// An entry missing a field is skipped.
pub fn modifier_rows(tag: &Tag) -> Vec<ModifierRow> {
    use horizon_client_core::nbt_value::{float, text};
    let Tag::List(entries) = tag else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|e| {
            Some(ModifierRow {
                attribute: horizon_world::datafix::dynamic::namespaced(&text(e.get("type"))?),
                id: horizon_world::datafix::dynamic::namespaced(&text(e.get("id"))?),
                amount: float(e.get("amount"))?,
                operation: text(e.get("operation"))?,
                slot: text(e.get("slot")).unwrap_or_else(|| "any".to_owned()),
                coverage: None,
            })
        })
        .collect()
}
use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

/// Enchantment id and level, in insertion order (kept for saving and sending; stacks compare
/// them as a map, see [`same_levels`]).
pub type Levels = Vec<(Arc<str>, u32)>;

/// Whether `levels` names an id twice (say, saved as both `minecraft:sharpness` and
/// `sharpness`): the lookup reads the first entry, saving keeps the last.
fn repeats_an_id(levels: &Levels) -> bool {
    levels
        .iter()
        .enumerate()
        .any(|(i, (id, _))| levels[..i].iter().any(|(seen, _)| seen == id))
}

/// `ItemEnchantments.equals`: vanilla keeps the levels in a map, so two lists with the same
/// enchantments at the same levels are equal in any order. A list repeating an id has no single
/// map (the lookup and the saved form disagree), so it only equals the very same list.
fn same_levels(a: &Levels, b: &Levels) -> bool {
    if repeats_an_id(a) || repeats_an_id(b) {
        return a == b;
    }
    a.len() == b.len() && a.iter().all(|entry| b.contains(entry))
}

/// A writable page's filtered text in a filtered list: an empty or short
/// list (or a `None` entry) has none for that page.
fn writable_filtered_at(filtered: &[Option<String>], i: usize) -> Option<&str> {
    filtered.get(i).and_then(Option::as_deref)
}
/// `Filterable` equality for writable pages: the raw pages are compared by
/// the caller, and their filtered halves page by page, so two books whose
/// pages differ only in filtered text are not equal (vanilla's record
/// `Filterable` equality), while an empty filtered list equals an all-`None`
/// one of the same length.
fn same_writable_filtered(a: &[Option<String>], b: &[Option<String>], pages: usize) -> bool {
    (0..pages).all(|i| writable_filtered_at(a, i) == writable_filtered_at(b, i))
}
/// The stored form of a decoded filtered list: empty when no page has
/// filtered text, otherwise one entry per page.
fn normalized_writable_filtered(
    mut filtered: Vec<Option<String>>,
    pages: usize,
) -> Vec<Option<String>> {
    filtered.truncate(pages);
    if filtered.iter().all(Option::is_none) {
        return Vec::new();
    }
    filtered.resize_with(pages, || None);
    filtered
}
/// A hash agreeing with [`same_levels`]: in no particular order for a list of distinct ids,
/// as the list is for one repeating an id.
fn hash_levels<H: Hasher>(levels: &Levels, state: &mut H) {
    if repeats_an_id(levels) {
        levels.hash(state);
        return;
    }
    let mut sorted: Vec<_> = levels.iter().collect();
    sorted.sort_unstable();
    sorted.hash(state);
}
pub mod trim;
pub use trim::Trim;

/// A stack's modelled and preserved components. Start with `Default` (or
/// `ItemStack::data_mut`) and use the fields and setters; component storage may
/// gain private decoded data alongside its saved form.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct StackData {
    /// An explicit zero damage component overriding a damaged prototype.
    damage_set: bool,
    /// `minecraft:enchantments`.
    pub enchantments: Levels,
    /// `minecraft:stored_enchantments` (enchanted books).
    pub stored_enchantments: Levels,
    /// `minecraft:repair_cost` (anvil prior-work penalty).
    pub repair_cost: u32,
    /// An explicit `minecraft:damage` of zero. The damage is outside
    /// `StackData`, and a non-damageable item's prototype has no such
    /// component, so its presence is part of the stack's components.
    pub explicit_zero_damage: bool,
    /// The original `minecraft:custom_name` component; plain text is derived
    /// when gameplay needs it, so styled names have one source of truth.
    pub custom_name: Option<Tag>,
    /// Full kinetic component with its typed rendering timing, decoded together.
    kinetic_weapon: Option<crate::kinetic_weapon::KineticComponent>,
    /// Saved consumable and its typed runtime value, replaced together.
    consumable: Option<Arc<ConsumableComponent>>,
    death_protection: Option<Arc<Vec<crate::items::ConsumeEffect>>>,
    /// `minecraft:potion_contents.potion`.
    pub potion: Option<Arc<str>>,
    /// The rest of `minecraft:potion_contents` (`custom_color`, `custom_effects`,
    /// `custom_name`), kept as saved.
    pub potion_extra: Vec<(String, Tag)>,
    /// `minecraft:trim`: (material, pattern).
    pub trim: Option<Trim>,
    /// `minecraft:container` (shulker boxes): the non-empty slots.
    pub container: Vec<(u8, ItemStack)>,
    /// `minecraft:charged_projectiles` (a loaded crossbow).
    pub charged: Vec<ItemStack>,
    /// `minecraft:fireworks`: flight duration and explosions (None: the
    /// item's default).
    pub fireworks: Option<(u8, Vec<crate::firework::FireworkExplosion>)>,
    /// `minecraft:map_id` (filled maps).
    pub map_id: Option<i32>,
    /// `minecraft:writable_book_content` pages: each page's raw text (the
    /// `Filterable<String>` half a writable book shows when editing).
    pub writable_pages: Vec<String>,
    /// Each writable page's filtered text (`Filterable::filtered`), one per
    /// page, or empty when no page has one. Kept apart from the raw pages so
    /// a server's filtered wording survives a round trip, as in vanilla's
    /// `WritableBookContent(List<Filterable<String>>)`.
    writable_filtered: Vec<Option<String>>,
    /// `minecraft:written_book_content`.
    pub written: Option<WrittenBook>,
    /// `minecraft:banner_patterns` (banners and shields).
    pub banner_patterns: Vec<crate::banner_layer::BannerLayer>,
    /// `minecraft:base_color` (a shield's dye).
    pub base_color: Option<Arc<str>>,
    /// The raid captain's banner: `minecraft:banner_patterns` with the
    /// ominous layers, its item name, rarity and hidden tooltip.
    pub ominous_banner: bool,
    /// `minecraft:ominous_bottle_amplifier` (None: the item's default, 0).
    pub ominous_amplifier: Option<u8>,
    /// `minecraft:dyed_color` (leather armour, wolf armour, ... as RGB).
    pub dyed_color: Option<i32>,
    /// `minecraft:firework_explosion` (a firework star).
    pub firework_explosion: Option<crate::firework::FireworkExplosion>,
    /// `minecraft:pot_decorations`: back, left, right, front sherds.
    pub pot_decorations: Option<Box<[Option<ItemStack>; 4]>>,
    /// `minecraft:bundle_contents`.
    pub bundle_contents: Vec<ItemStack>,
    /// `BundleContents.selectedItem`: runtime only, never saved or sent.
    pub bundle_selected: BundleSelected,
    /// `minecraft:suspicious_stew_effects`: (effect id, duration).
    pub stew_effects: Vec<(Arc<str>, i32)>,
    /// `minecraft:map_post_processing`: 0 lock, 1 scale.
    pub map_post_processing: Option<u8>,
    /// Components Horizon does not model (lore, custom data, item name,
    /// max stack size...), kept as their saved values in key order.
    pub other: Vec<(String, Tag)>,
    /// What the server sent for this stack, for sending it back unchanged.
    pub wire: Wire,
}
/// Field by field, except that the enchantment lists compare as maps ([`same_levels`]).
impl PartialEq for StackData {
    fn eq(&self, rhs: &Self) -> bool {
        let Self {
            damage_set,
            enchantments,
            stored_enchantments,
            repair_cost,
            explicit_zero_damage,
            custom_name,
            kinetic_weapon,
            consumable,
            death_protection,
            potion,
            potion_extra,
            trim,
            container,
            charged,
            fireworks,
            map_id,
            writable_pages,
            writable_filtered,
            written,
            banner_patterns,
            base_color,
            ominous_banner,
            ominous_amplifier,
            dyed_color,
            firework_explosion,
            pot_decorations,
            bundle_contents,
            bundle_selected,
            stew_effects,
            map_post_processing,
            other,
            wire,
        } = self;
        same_levels(enchantments, &rhs.enchantments)
            && same_levels(stored_enchantments, &rhs.stored_enchantments)
            && *damage_set == rhs.damage_set
            && *repair_cost == rhs.repair_cost
            && *explicit_zero_damage == rhs.explicit_zero_damage
            && *custom_name == rhs.custom_name
            && *kinetic_weapon == rhs.kinetic_weapon
            && *consumable == rhs.consumable
            && *death_protection == rhs.death_protection
            && *potion == rhs.potion
            && *potion_extra == rhs.potion_extra
            && *trim == rhs.trim
            && *container == rhs.container
            && *charged == rhs.charged
            && *fireworks == rhs.fireworks
            && *map_id == rhs.map_id
            && *writable_pages == rhs.writable_pages
            && same_writable_filtered(
                writable_filtered,
                &rhs.writable_filtered,
                writable_pages.len(),
            )
            && *written == rhs.written
            && *banner_patterns == rhs.banner_patterns
            && *base_color == rhs.base_color
            && *ominous_banner == rhs.ominous_banner
            && *ominous_amplifier == rhs.ominous_amplifier
            && *dyed_color == rhs.dyed_color
            && *firework_explosion == rhs.firework_explosion
            && *pot_decorations == rhs.pot_decorations
            && *bundle_contents == rhs.bundle_contents
            && *bundle_selected == rhs.bundle_selected
            && *stew_effects == rhs.stew_effects
            && *map_post_processing == rhs.map_post_processing
            && *other == rhs.other
            && *wire == rhs.wire
    }
}
impl Hash for StackData {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Self {
            damage_set,
            enchantments,
            stored_enchantments,
            repair_cost,
            explicit_zero_damage,
            custom_name,
            kinetic_weapon,
            consumable,
            death_protection: _,
            potion,
            potion_extra,
            trim,
            container,
            charged,
            fireworks,
            map_id,
            writable_pages,
            writable_filtered,
            written,
            banner_patterns,
            base_color,
            ominous_banner,
            ominous_amplifier,
            dyed_color,
            firework_explosion,
            pot_decorations,
            bundle_contents,
            bundle_selected: _,
            stew_effects,
            map_post_processing,
            other,
            wire: _,
        } = self;
        damage_set.hash(state);
        hash_levels(enchantments, state);
        hash_levels(stored_enchantments, state);
        repair_cost.hash(state);
        explicit_zero_damage.hash(state);
        custom_name.hash(state);
        kinetic_weapon
            .as_ref()
            .map(|component| component.raw())
            .hash(state);
        consumable
            .as_ref()
            .map(|component| &component.raw)
            .hash(state);
        potion.hash(state);
        potion_extra.hash(state);
        trim.hash(state);
        container.hash(state);
        charged.hash(state);
        fireworks.hash(state);
        map_id.hash(state);
        writable_pages.hash(state);
        // The filtered half, per page, so the hash agrees with the equality
        // above whatever form (empty, short, padded) the list is in.
        for i in 0..writable_pages.len() {
            writable_filtered
                .get(i)
                .and_then(Option::as_deref)
                .hash(state);
        }
        written.hash(state);
        banner_patterns.hash(state);
        base_color.hash(state);
        ominous_banner.hash(state);
        ominous_amplifier.hash(state);
        dyed_color.hash(state);
        firework_explosion.hash(state);
        pot_decorations.hash(state);
        bundle_contents.hash(state);
        stew_effects.hash(state);
        map_post_processing.hash(state);
        // Includes the saved death_protection component. The decoded cache
        // may contain floats and is only used by exact equality.
        other.hash(state);
    }
}

/// A saved consumable decoded once for use animation, countdown and completion.
#[derive(Clone, Debug, PartialEq)]
struct ConsumableComponent {
    raw: Tag,
    value: crate::items::ItemConsumable,
}
/// A saved consumable or death-protection component as JSON for
/// `parse_consumable`/`parse_death_effects`. A saved mob-effect amplifier
/// is the codec's unsigned byte, which `tag_to_json` would turn into a
/// JSON boolean and lose its magnitude, so applied effects' amplifiers
/// are rewritten to ints first; numeric flags keep the boolean path.
fn consume_effects_json(raw: &Tag) -> serde_json::Value {
    fn amplifier_as_int(effect: &mut Tag) {
        let Tag::Compound(map) = effect else {
            return;
        };
        if let Some(Tag::Byte(amp)) = map.get(&JavaString::from("amplifier")).cloned() {
            map.insert(
                JavaString::from("amplifier"),
                Tag::Int(i32::from(amp as u8)),
            );
        }
        if let Some(hidden) = map.get_mut(&JavaString::from("hidden_effect")) {
            amplifier_as_int(hidden);
        }
    }
    let mut raw = raw.clone();
    if let Tag::Compound(map) = &mut raw {
        for field in ["on_consume_effects", "death_effects"] {
            if let Some(Tag::List(effects)) = map.get_mut(&JavaString::from(field)) {
                for effect in effects.iter_mut() {
                    let applied = matches!(effect, Tag::Compound(entries)
                        if consume_effect_kind(entries).as_deref() == Some("minecraft:apply_effects"));
                    if applied
                        && let Tag::Compound(entries) = effect
                        && let Some(Tag::List(instances)) =
                            entries.get_mut(&JavaString::from("effects"))
                    {
                        instances.iter_mut().for_each(amplifier_as_int);
                    }
                }
            }
        }
    }
    horizon_client_core::scoreboard::tag_to_json(&raw)
}
impl ConsumableComponent {
    fn new(raw: Tag) -> Option<Arc<Self>> {
        let mut value = crate::items::parse_consumable(&consume_effects_json(&raw)).ok()?;
        value.seconds = raw
            .get("consume_seconds")
            .and_then(crate::properties::component_float)
            .unwrap_or(1.6);
        value.particles = raw
            .get("has_consume_particles")
            .and_then(component_bool)
            .unwrap_or(true);
        Some(Arc::new(Self { raw, value }))
    }
}
/// The component patch a server sent for a stack, as the creative slot packet
/// writes it, and the stack Horizon decoded from it, to tell whether anything
/// changed since. Like vanilla's `BundleContents.selectedItem` it is left out
/// when stacks are compared.
#[derive(Clone, Debug, Default)]
pub struct Wire(Option<Arc<(ItemStack, Arc<[u8]>)>>);
impl Wire {
    pub fn new(decoded: ItemStack, patch: Arc<[u8]>) -> Self {
        Self(Some(Arc::new((decoded, patch))))
    }
    /// The server's patch, whether or not the stack changed since.
    pub fn patch(&self) -> Option<&[u8]> {
        self.0.as_deref().map(|(_, patch)| &**patch)
    }
}
impl PartialEq for Wire {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
/// A bundle's selected item index (-1: none). Like vanilla's
/// `BundleContents.equals` it is left out when stacks are compared.
#[derive(Clone, Copy, Debug)]
pub struct BundleSelected(pub i32);
impl Default for BundleSelected {
    fn default() -> Self {
        Self(-1)
    }
}
impl PartialEq for BundleSelected {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
/// The components `components_tag` writes from modelled fields.
const MODELLED: &[&str] = &[
    "minecraft:banner_patterns",
    "minecraft:base_color",
    "minecraft:bundle_contents",
    "minecraft:charged_projectiles",
    "minecraft:container",
    "minecraft:consumable",
    "minecraft:custom_name",
    "minecraft:damage",
    "minecraft:dyed_color",
    "minecraft:enchantments",
    "minecraft:firework_explosion",
    "minecraft:fireworks",
    "minecraft:kinetic_weapon",
    "minecraft:map_id",
    "minecraft:map_post_processing",
    "minecraft:ominous_bottle_amplifier",
    "minecraft:pot_decorations",
    "minecraft:potion_contents",
    "minecraft:repair_cost",
    "minecraft:stored_enchantments",
    "minecraft:suspicious_stew_effects",
    "minecraft:trim",
    "minecraft:writable_book_content",
    "minecraft:written_book_content",
];
impl StackData {
    pub fn custom_name_plain(&self) -> Option<String> {
        self.custom_name.as_ref().and_then(read_text)
    }

    /// The saved kinetic component and its decoded rendering timing.
    pub fn kinetic_weapon(&self) -> Option<&crate::kinetic_weapon::KineticComponent> {
        self.kinetic_weapon.as_ref()
    }
    /// Each writable page's filtered text, one per page of
    /// [`Self::writable_pages`], or empty when no page has one.
    pub fn writable_filtered(&self) -> &[Option<String>] {
        &self.writable_filtered
    }
    /// Replace the writable pages with fresh, unfiltered ones: editing a
    /// book (or signing it away) sets new pages, so no filtered wording from
    /// the pages they replace survives (`ServerGamePacketListenerImpl`'s
    /// `updateBookContents`/`signBook` build new `Filterable` values).
    pub fn set_writable_pages(&mut self, pages: Vec<String>) {
        self.writable_pages = pages;
        self.writable_filtered = Vec::new();
    }
    /// Whether two stacks' writable pages carry the same filtered text.
    pub(crate) fn writable_filtered_matches(&self, other: &Self) -> bool {
        same_writable_filtered(
            &self.writable_filtered,
            &other.writable_filtered,
            self.writable_pages.len(),
        )
    }
    /// A preserved component's saved value.
    pub fn other(&self, id: &str) -> Option<&Tag> {
        if id == "minecraft:custom_name" {
            return self.custom_name.as_ref();
        }
        if id == "minecraft:kinetic_weapon" {
            return self.kinetic_weapon.as_ref().map(|k| k.raw());
        }
        if id == "minecraft:consumable" {
            return self.consumable.as_ref().map(|c| &c.raw);
        }
        self.other.iter().find(|(k, _)| k == id).map(|(_, v)| v)
    }
    /// Whether the stack's own data sets component `id`, read from the live fields: the same
    /// components `components_tag` saves, plus the transient ones it leaves out
    /// (`map_post_processing`), without encoding anything.
    pub fn sets_component(&self, id: &str) -> bool {
        if self.other.iter().any(|(key, _)| key == id) {
            return true;
        }
        match id {
            "minecraft:damage" => self.damage_set,
            "minecraft:enchantments" => !self.enchantments.is_empty(),
            "minecraft:stored_enchantments" => !self.stored_enchantments.is_empty(),
            "minecraft:repair_cost" => self.repair_cost > 0,
            "minecraft:custom_name" => self.custom_name.is_some(),
            "minecraft:potion_contents" => self.potion.is_some() || !self.potion_extra.is_empty(),
            "minecraft:trim" => self.trim.is_some(),
            "minecraft:map_id" => self.map_id.is_some(),
            "minecraft:banner_patterns" => self.ominous_banner || !self.banner_patterns.is_empty(),
            "minecraft:base_color" => self.base_color.is_some(),
            "minecraft:writable_book_content" => !self.writable_pages.is_empty(),
            "minecraft:written_book_content" => self.written.is_some(),
            "minecraft:fireworks" => self.fireworks.is_some(),
            "minecraft:firework_explosion" => self.firework_explosion.is_some(),
            "minecraft:dyed_color" => self.dyed_color.is_some(),
            "minecraft:pot_decorations" => self.pot_decorations.is_some(),
            "minecraft:bundle_contents" => !self.bundle_contents.is_empty(),
            "minecraft:suspicious_stew_effects" => !self.stew_effects.is_empty(),
            "minecraft:charged_projectiles" => !self.charged.is_empty(),
            "minecraft:ominous_bottle_amplifier" => self.ominous_amplifier.is_some(),
            "minecraft:container" => !self.container.is_empty(),
            "minecraft:map_post_processing" => self.map_post_processing.is_some(),
            // An ominous banner's implied components (`components_tag`).
            "minecraft:item_name" | "minecraft:rarity" | "minecraft:tooltip_display"
                if self.ominous_banner =>
            {
                true
            }
            _ => self.other(id).is_some(),
        }
    }
    /// `SetNameFunction.run`: retain a loot name as its original component.
    pub fn set_loot_name(&mut self, id: &str, text: &serde_json::Value) {
        let tag = horizon_client_core::scoreboard::json_to_tag(text);
        self.set_other(id, Some(tag));
    }
    /// Apply an ordered loot component patch without changing its NBT type.
    /// None removes the component. Trim retains its modelled representation.
    pub fn set_loot_component(&mut self, id: &str, value: &Option<Tag>) {
        let tag = value.clone();
        match id {
            // `set_banner_pattern` (and `set_components`) write the layers a
            // banner or shield wears; the renderer and the tooltip read them
            // from `banner_patterns`, not from a tag in `other`.
            "minecraft:banner_patterns" => {
                self.banner_patterns = crate::banner_layer::layers_from_nbt(tag.as_ref());
            }
            // `set_book_cover` (and `set_components`) write the book's title,
            // author, generation and pages as one component: the fields the
            // tooltip and the reading screen use come back out of it.
            "minecraft:written_book_content" => {
                self.written = tag.as_ref().map(written_book_from_tag);
            }
            "minecraft:trim" => {
                self.trim = tag.as_ref().and_then(trim::from_nbt);
            }
            // The scalar lives on ItemStack; retain explicit zero presence here
            // so a non-durable prototype can carry its own durability.
            "minecraft:damage" => {
                self.explicit_zero_damage = tag.as_ref().is_some_and(|value| {
                    horizon_world::datafix::dynamic::as_int(Some(value), 0) == 0
                });
                self.set_other(id, tag);
            }
            "minecraft:custom_name" => self.set_other(id, tag),
            _ if MODELLED.contains(&id) => {
                let mut saved = match components_tag(0, Some(self)) {
                    Some(Tag::Compound(c)) => c,
                    _ => Default::default(),
                };
                saved.remove(&JavaString::from(id));
                if let Some(tag) = tag {
                    saved.insert(JavaString::from(id), tag);
                }
                // A damage set before stays where it was: reading would take it.
                let damage = self.other("minecraft:damage").cloned();
                let (_, read) = decode_components(Some(&Tag::Compound(saved)));
                *self = read.map_or_else(Default::default, Arc::unwrap_or_clone);
                self.set_other("minecraft:damage", damage);
            }
            _ => self.set_other(id, tag.map(|tag| canonical_other_component(id, &tag))),
        }
    }
    /// Set (or with None remove) a preserved component.
    /// This setter deliberately remains infallible. Invalid opaque effect payloads
    /// refuse replacement without changing either the previous raw value or cache.
    pub fn set_other(&mut self, id: &str, value: Option<Tag>) {
        if id == "minecraft:death_protection" {
            let replacement = match value.as_ref() {
                Some(raw) => match crate::items::parse_death_effects(&consume_effects_json(raw)) {
                    Ok(effects) => Some(Arc::new(effects)),
                    Err(_) => return,
                },
                None => None,
            };
            self.death_protection = replacement;
        }
        if id == "minecraft:consumable" {
            let replacement = match value {
                Some(raw) => match ConsumableComponent::new(raw) {
                    Some(component) => Some(component),
                    None => return,
                },
                None => None,
            };
            self.other.retain(|(k, _)| k != id);
            self.consumable = replacement;
            return;
        }
        self.other.retain(|(k, _)| k != id);
        if id == "minecraft:kinetic_weapon" {
            self.kinetic_weapon = value.map(crate::kinetic_weapon::KineticComponent::new);
            return;
        }
        if id == "minecraft:custom_name" {
            self.custom_name = value
                .filter(|tag| read_text(tag).is_some())
                .map(collapsed_text);
            return;
        }
        if let Some(v) = value {
            self.other.push((id.to_owned(), v));
            self.other.sort_by(|a, b| a.0.cmp(&b.0));
        }
    }
    /// `DebugStickState.properties().get(block)`: the property selected for
    /// `block` in `minecraft:debug_stick_state`.
    pub fn debug_stick_property(&self, block: &str) -> Option<String> {
        let Tag::Compound(map) = self.other("minecraft:debug_stick_state")? else {
            return None;
        };
        match map.get(&JavaString::from(block))? {
            Tag::String(property) => Some(property.to_string_lossy()),
            _ => None,
        }
    }
    /// `DebugStickState.withProperty(block, property)`.
    pub fn set_debug_stick_property(&mut self, block: &str, property: &str) {
        let mut map = match self.other("minecraft:debug_stick_state") {
            Some(Tag::Compound(map)) => map.clone(),
            _ => Default::default(),
        };
        map.insert(
            JavaString::from(block),
            Tag::String(JavaString::from(property)),
        );
        self.set_other("minecraft:debug_stick_state", Some(Tag::Compound(map)));
    }
}
/// `Raid.getBannerComponentPatch`: the ominous banner's pattern layers.
pub const OMINOUS_LAYERS: [(&str, &str); 8] = [
    ("rhombus", "cyan"),
    ("stripe_bottom", "light_gray"),
    ("stripe_center", "gray"),
    ("border", "light_gray"),
    ("stripe_middle", "black"),
    ("half_horizontal", "light_gray"),
    ("circle", "light_gray"),
    ("border", "black"),
];

/// The raid captain banner's default tooltip setting, stored by vanilla as a
/// component but represented by `StackData::ominous_banner` in Horizon.
fn ominous_tooltip_display() -> Tag {
    Tag::compound([(
        "hidden_components",
        Tag::List(vec![Tag::String("minecraft:banner_patterns".into())]),
    )])
}

/// `WrittenBookContent` with the pages as plain text.
#[derive(Clone, Debug, Default, PartialEq, Hash)]
pub struct WrittenBook {
    pub title: String,
    pub author: String,
    pub generation: u8,
    pub pages: Vec<String>,
    /// Each page's component when it is not a plain string, so that its
    /// click events survive; empty or one per page.
    pub page_tags: Vec<Tag>,
    /// The filtered half of the title, when it has one (`Filterable`).
    pub title_filtered: Option<String>,
    /// Each page's filtered half; empty (none has one) or one per page.
    pub pages_filtered: Vec<Option<Tag>>,
    /// `WrittenBookContent.resolved`: a book whose selectors and scores have
    /// been resolved is never resolved again.
    pub resolved: bool,
}
impl StackData {
    pub fn is_empty(&self) -> bool {
        self.wire.0.is_none() && *self == Self::default()
    }
}

/// `BlockItem.onDestroyed` (`ItemStack.onDestroyed` for a container item): the
/// stack's `container` is emptied and the stacks it held come back in slot
/// order — `ItemUtils.onContainerDestroyed` drops each where the entity lay.
pub fn destroyed_container(stack: &mut ItemStack) -> Vec<ItemStack> {
    // Read first: a write copies the components a clone still shares.
    if stack
        .extra
        .as_deref()
        .is_none_or(|data| data.container.is_empty())
    {
        return Vec::new();
    }
    let Some(data) = stack.extra.as_mut().map(Arc::make_mut) else {
        return Vec::new();
    };
    // `set(CONTAINER, ItemContainerContents.EMPTY)`: no slot left filled.
    let mut held = std::mem::take(&mut data.container);
    stack.tidy();
    // `nonEmptyItemCopyStream` walks the 256 slots in order.
    held.sort_by_key(|(slot, _)| *slot);
    held.into_iter().map(|(_, stack)| stack).collect()
}

/// `NbtOps.getBooleanValue`, used by boolean component codecs: every numeric tag
/// is true unless its double value is zero. In particular, fractions stay true.
pub fn component_bool(value: &Tag) -> Option<bool> {
    horizon_client_core::component_codec::nbt_bool(value)
}

/// `FoodProperties.DIRECT_CODEC`: required numeric nutrition/saturation and an
/// optional NbtOps boolean. Unknown fields are ignored; floats are unrestricted.
/// Reads borrowed NBT into the existing copyable value without allocating.
pub fn food_properties(
    value: &Tag,
) -> Result<horizon_world::food_properties::FoodProperties, &'static str> {
    if !matches!(value, Tag::Compound(_)) {
        return Err("food must be a map");
    }
    let nutrition = value
        .get("nutrition")
        .and_then(crate::properties::component_int)
        .ok_or("nutrition must be a number")?;
    if nutrition < 0 {
        return Err("nutrition must be non-negative");
    }
    let saturation = value
        .get("saturation")
        .and_then(crate::properties::component_float)
        .ok_or("saturation must be a number")?;
    let can_always_eat = value
        .get("can_always_eat")
        .map(component_bool)
        .unwrap_or(Some(false))
        .ok_or("can_always_eat must be a number")?;
    Ok(horizon_world::food_properties::FoodProperties {
        nutrition,
        saturation,
        can_always_eat,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::banner_layer::BannerLayer;
    use crate::items::Items;

    include!("item_data/tests/patch_validation_tests.rs");
    include!("item_data/tests/saved_codec_tests.rs");
    include!("item_data/tests/roundtrip_decode_tests.rs");

    /// `decode_components` against the per-ID lookups, over the cases above. 25
    /// measured rounds alternate order and report the median microseconds per
    /// call.
    #[test]
    #[ignore = "microbenchmark; run with --ignored --nocapture"]
    fn benchmark_decode_components() {
        use std::{hint::black_box, time::Instant};
        for (name, tag) in component_cases() {
            let reps = 10_000;
            let mut times = [Vec::new(), Vec::new()];
            for round in 0..25 {
                for optimized in [round % 2 == 0, round % 2 != 0] {
                    let started = Instant::now();
                    for _ in 0..reps {
                        if optimized {
                            black_box(decode_components(black_box(Some(&tag))));
                        } else {
                            black_box(baseline_decode_components(black_box(Some(&tag))));
                        }
                    }
                    if round > 0 {
                        times[usize::from(optimized)]
                            .push(started.elapsed().as_secs_f64() * 1e6 / f64::from(reps));
                    }
                }
            }
            for t in &mut times {
                t.sort_by(f64::total_cmp);
            }
            let (base, new) = (times[0][times[0].len() / 2], times[1][times[1].len() / 2]);
            println!(
                "decode {name}: baseline {base:.3} us, new {new:.3} us, {:.2}x",
                base / new
            );
        }
    }
}

#[cfg(test)]
#[path = "item_data/tests/carried_component_tests.rs"]
mod carried_component_tests;
#[cfg(test)]
#[path = "item_data/tests/charged_projectile_template_tests.rs"]
mod charged_projectile_template_tests;
#[cfg(test)]
#[path = "item_data/tests/writable_book_tests.rs"]
mod writable_book_tests;
#[cfg(test)]
#[path = "item_data/tests/written_book_tests.rs"]
mod written_book_tests;

#[cfg(test)]
#[path = "item_data/tooltip_style_tests.rs"]
mod tooltip_style_tests;
