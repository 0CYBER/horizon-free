//! The registries fake: item reports, items with slots of their own, and the loaded mods.
use crate::{ItemStack, Tag};
use std::collections::{HashMap, HashSet};

// no wire: in-process testing harness state, not a mod boundary payload.
/// The registries a test reads: each item's default components (its item report), the items
/// that hold slots of their own, and the mods loaded beside the one under test.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct FakeRegistries {
    components: HashMap<(String, String), Tag>,
    containers: HashMap<String, usize>,
    enchantment_effects: HashSet<(String, String)>,
    loaded: HashSet<String>,
    fluid_sounds: HashMap<String, (&'static str, &'static str)>,
    fluid_buckets: HashMap<String, String>,
}

impl FakeRegistries {
    /// Complete the current load's item table before creating stacks. Call once after part
    /// registration, with every fake item id. Without registered parts, starts an empty load.
    pub fn resolve_items(
        &mut self,
        ids: impl IntoIterator<Item = crate::Identifier>,
    ) -> Result<(), Vec<super::ItemKeyError>> {
        if crate::parts::installed().is_none() {
            crate::parts::install_input(
                crate::__private::parts_installation::InstalledInput::default(),
            );
        }
        let ids: Vec<_> = ids.into_iter().map(|id| id.to_string()).collect();
        crate::content::registry_keys::resolve_items(ids.iter().map(String::as_str))
    }
    /// Complete the current load's fluid table with `ids`, as the game does once the fluid
    /// registry loads, so `host.fluid_key` and stacks of them work.
    pub fn resolve_fluids<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), Vec<crate::UnknownFluid>> {
        if crate::parts::installed().is_none() {
            crate::parts::install_input(
                crate::__private::parts_installation::InstalledInput::default(),
            );
        }
        let ids: Vec<_> = ids.into_iter().collect();
        crate::content::registry_keys::resolve_fluids(&ids, &[])
    }
    pub(super) fn resolved_item_id(key: crate::ItemKey) -> Option<&'static str> {
        crate::parts::installed()?
            .resolved_items
            .get()?
            .id(key.0)
            .map(crate::parts::static_name)
    }

    /// Gives item `item` the default `component` `value`, as its item report would.
    pub fn item_component(&mut self, item: &str, component: &str, value: Tag) -> &mut Self {
        self.components
            .insert((item.to_owned(), component.to_owned()), value);
        self
    }
    /// Marks item `item` as having enchantment effect `effect`, as
    /// `ItemResource::has_enchantment_effect` asks.
    pub fn item_enchantment_effect(&mut self, item: &str, effect: &str) -> &mut Self {
        self.enchantment_effects
            .insert((item.to_owned(), effect.to_owned()));
        self
    }
    /// Gives item `item` `slots` slots of the game's own, as `item_container` answers for a
    /// mod's backpack; they read empty.
    pub fn item_slots(&mut self, item: &str, slots: usize) -> &mut Self {
        self.containers.insert(item.to_owned(), slots);
        self
    }
    /// Gives fluid `fluid` the sounds a bucket plays as it fills with it (`pickup`) and empties
    /// it (`empty`), as `fluid_pickup_sound` and `fluid_empty_sound` answer; a fluid not given
    /// any has none, as a tank-only fluid has none in the game.
    pub fn fluid_sounds(
        &mut self,
        fluid: &str,
        pickup: &'static str,
        empty: &'static str,
    ) -> &mut Self {
        self.fluid_sounds.insert(fluid.to_owned(), (pickup, empty));
        self
    }
    /// Gives fluid `fluid` the bucket item `item`, so `fluid_bucket` and `bucket_fluid` answer
    /// as the game does for a registered fluid's bucket.
    pub fn fluid_bucket(&mut self, fluid: &str, item: &str) -> &mut Self {
        self.fluid_buckets.insert(fluid.to_owned(), item.to_owned());
        self
    }
    /// Marks mod `id` as loaded.
    pub fn loaded(&mut self, id: &str) -> &mut Self {
        self.loaded.insert(id.to_owned());
        self
    }

    /// Item `item`'s default `component`. Every item's report has `minecraft:max_stack_size`,
    /// 64 unless given.
    pub(super) fn default_component(&self, item: &str, component: &str) -> Option<Tag> {
        let given = self
            .components
            .get(&(item.to_owned(), component.to_owned()))
            .cloned();
        given.or_else(|| (component == "minecraft:max_stack_size").then_some(Tag::Int(64)))
    }
    /// How many of item `item` one stack holds.
    pub(super) fn max_stack_size(&self, item: &str) -> u32 {
        match self.default_component(item, "minecraft:max_stack_size") {
            Some(Tag::Int(size)) => u32::try_from(size).unwrap_or(0),
            _ => 64,
        }
    }
    pub(super) fn has_enchantment_effect(&self, stack: &ItemStack, effect: &str) -> bool {
        Self::resolved_item_id(stack.item()).is_some_and(|item| {
            self.enchantment_effects
                .contains(&(item.to_owned(), effect.to_owned()))
        })
    }
    /// The slots `stack` holds, when its item has any.
    pub(super) fn container_slots(&self, stack: &ItemStack) -> Option<Vec<Option<ItemStack>>> {
        self.containers
            .get(Self::resolved_item_id(stack.item())?)
            .map(|&slots| vec![None; slots])
    }
    /// The sound a bucket plays filling with `fluid` (`pickup`) or emptying it, if given.
    pub(super) fn fluid_sound(&self, fluid: &str, pickup: bool) -> Option<&'static str> {
        let (fill, empty) = self.fluid_sounds.get(fluid)?;
        Some(if pickup { fill } else { empty })
    }
    /// The bucket item registered for `fluid`, or vanilla's water/lava default.
    pub(super) fn fluid_bucket_item(&self, fluid: &str) -> Option<&str> {
        if let Some(item) = self.fluid_buckets.get(fluid) {
            crate::content::registry_keys::fluid_key(fluid)?;
            return Some(item.as_str());
        }
        match fluid {
            "minecraft:water" | "water" | "minecraft:flowing_water" | "flowing_water" => {
                Some("minecraft:water_bucket")
            }
            "minecraft:lava" | "lava" | "minecraft:flowing_lava" | "flowing_lava" => {
                Some("minecraft:lava_bucket")
            }
            _ => None,
        }
    }
    /// The fluid held by bucket `item`, or vanilla's water/lava default.
    /// Returns `None` when more than one fluid claims the same bucket item.
    pub(super) fn bucket_fluid_id(&self, item: &str) -> Option<&str> {
        let mut found = None;
        for (fluid, bucket) in &self.fluid_buckets {
            if bucket == item {
                if found.is_some() {
                    return None;
                }
                found = Some(fluid.as_str());
            }
        }
        if found.is_some() {
            return found;
        }
        match item {
            "minecraft:water_bucket" => Some("minecraft:water"),
            "minecraft:lava_bucket" => Some("minecraft:lava"),
            _ => None,
        }
    }
    pub(super) fn is_loaded(&self, id: &str) -> bool {
        self.loaded.contains(id)
    }
}

// A fake has an authoritative empty tag registry; it never invents members.
impl crate::Tags for FakeRegistries {
    fn key(&self, id: &crate::Identifier) -> Option<crate::TagKey> {
        crate::world::tags::tag_key(id)
    }
    fn name(&self, tag: crate::TagKey) -> Option<crate::Identifier> {
        crate::world::tags::with_tag_name(tag, |name| crate::Identifier::parse(name?).ok())
    }
    fn is_in_tag(&self, item: crate::ItemKey, _: crate::TagKey) -> Option<bool> {
        Self::resolved_item_id(item)?;
        Some(false)
    }
    fn lookup_items(&self, tag: crate::TagKey) -> crate::ItemTagLookup {
        match self.items(tag) {
            Some(_) => crate::ItemTagLookup::Missing,
            None => crate::ItemTagLookup::Unavailable,
        }
    }
    fn lookup_blocks(&self, tag: crate::TagKey) -> crate::BlockTagLookup {
        match self.blocks(tag) {
            Some(_) => crate::BlockTagLookup::Missing,
            None => crate::BlockTagLookup::Unavailable,
        }
    }
    fn lookup_fluids(&self, tag: crate::TagKey) -> crate::FluidTagLookup {
        match self.fluids(tag) {
            Some(_) => crate::FluidTagLookup::Missing,
            None => crate::FluidTagLookup::Unavailable,
        }
    }
    fn items(&self, _: crate::TagKey) -> Option<Vec<crate::ItemKey>> {
        crate::parts::installed()?.resolved_items.get()?;
        Some(Vec::new())
    }
    fn fluids(&self, _: crate::TagKey) -> Option<Vec<crate::FluidKey>> {
        crate::parts::resolved_fluids().get()?;
        Some(Vec::new())
    }
    fn blocks(&self, _: crate::TagKey) -> Option<Vec<crate::BlockKey>> {
        crate::parts::installed()?.resolved_blocks.get()?;
        Some(Vec::new())
    }
    fn item_tags(&self, item: crate::ItemKey) -> Option<Vec<crate::TagKey>> {
        Self::resolved_item_id(item)?;
        Some(Vec::new())
    }
    fn block_tags(&self, _: crate::BlockKey) -> Option<Vec<crate::TagKey>> {
        crate::parts::installed()?.resolved_blocks.get()?;
        Some(Vec::new())
    }
    fn fluid_tags(&self, _: crate::FluidKey) -> Option<Vec<crate::TagKey>> {
        crate::parts::resolved_fluids().get()?;
        Some(Vec::new())
    }
    fn entity_type_tags(&self, _: &str) -> Option<Vec<crate::TagKey>> {
        Some(Vec::new())
    }
    fn block_entity_type_tags(&self, _: &str) -> Option<Vec<crate::TagKey>> {
        Some(Vec::new())
    }
    fn item_tag_names(&self) -> Option<Vec<crate::Identifier>> {
        crate::parts::installed()?.resolved_items.get()?;
        Some(Vec::new())
    }
    fn block_tag_names(&self) -> Option<Vec<crate::Identifier>> {
        crate::parts::installed()?.resolved_blocks.get()?;
        Some(Vec::new())
    }
    fn fluid_tag_names(&self) -> Option<Vec<crate::Identifier>> {
        crate::parts::resolved_fluids().get()?;
        Some(Vec::new())
    }
}
