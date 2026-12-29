//! Resolved tag names and the read-only merged-tag service.
use crate::{BlockKey, FluidKey, Identifier, ItemKey};

/// A process-lifetime tag name resolved once through [`Tags::key`].
/// Membership belongs to the current authoritative data reload, not to the key.
// no wire: decoding validates the u32 slot with TagKey::from_slot on the host; wasm carries the host-issued opaque token without consulting guest tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: the runtime alone creates name slots
pub struct TagKey(pub(crate) u32);

impl TagKey {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        horizon_mod_runtime::registry_keys::with_tag_name(slot, |id| {
            id.map(|_| Self(slot)).ok_or("unknown TagKey slot")
        })
    }
}

/// Result of [`Tags::lookup_items`] in one authoritative snapshot.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum ItemTagLookup {
    /// No authoritative snapshot or a member could not be mapped to an item key.
    Unavailable,
    /// No item tag bound under this name.
    Missing,
    /// Bound members in vanilla order. The list can be empty.
    Members(Vec<ItemKey>),
}

/// Result of [`Tags::lookup_blocks`] in one authoritative snapshot.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum BlockTagLookup {
    /// No authoritative snapshot or a member could not be mapped to a block key.
    Unavailable,
    /// No block tag bound under this name.
    Missing,
    /// Bound members in vanilla order. The list can be empty.
    Members(Vec<BlockKey>),
}

/// Result of [`Tags::lookup_fluids`] in one authoritative snapshot.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum FluidTagLookup {
    /// No authoritative snapshot or a member could not be mapped to a fluid key.
    Unavailable,
    /// No fluid tag bound under this name.
    Missing,
    /// Bound members in vanilla order. The list can be empty.
    Members(Vec<FluidKey>),
}

/// Read merged block, item, fluid, entity type, block entity type and damage type tags without
/// borrowing the game's registry structs. Clients read data pack tags from the server.
/// Typed lookups for those tags answer `Unavailable` until the server supplies the
/// requested registry. Clients also generate `horizon:class/*` block tags from block
/// definitions when they apply their first tag update, even if it omits block tags.
/// The list reads treat missing tags as empty. The `lookup_*` methods distinguish them.
pub trait Tags {
    /// Resolve a validated name once. The name need not currently have members;
    /// retain its key across reloads. None if the runtime cannot allocate a name slot.
    fn key(&self, _id: &Identifier) -> Option<TagKey> {
        crate::world::phase::unprovided(
            "Tags::key",
            "tags_key",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// The name `tag` was resolved from (`TagKey.location()`), as `key` normalised it
    /// (`c:ingots/iron`, `minecraft:logs`). None for a key no name gave. Names outlive
    /// reloads, so this never depends on loaded tags.
    fn name(&self, _tag: TagKey) -> Option<Identifier> {
        crate::world::phase::unprovided(
            "Tags::name",
            "tags_name",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// Whether `item` is in the current item tag. An unknown tag is false;
    /// unavailable authoritative tags or item mappings answer None.
    fn is_in_tag(&self, _item: ItemKey, _tag: TagKey) -> Option<bool> {
        crate::world::phase::unprovided(
            "Tags::is_in_tag",
            "tags_is_in_tag",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// Whether `damage_type` is in the current damage type tag (`DamageSource.is(TagKey)`),
    /// as bound at the last data reload. `Some(true)` or `Some(false)` for a known damage type
    /// (`Some(false)` for a tag no data defines); `None` for an unknown damage type or when no
    /// damage type registry is bound.
    fn damage_type_in_tag(&self, _damage_type: &str, _tag: TagKey) -> Option<bool> {
        None
    }
    /// Read the bound item tag in vanilla order, including unrequested items. A missing
    /// required entry prevents binding (`Missing`). Missing optional entries are skipped
    /// and can leave `Members(vec![])`. Never returns a partial list.
    fn lookup_items(&self, _tag: TagKey) -> ItemTagLookup {
        ItemTagLookup::Unavailable
    }
    /// Read the bound block tag, including unrequested blocks, as [`Tags::lookup_items`].
    fn lookup_blocks(&self, _tag: TagKey) -> BlockTagLookup {
        BlockTagLookup::Unavailable
    }
    /// Read the bound fluid tag as [`Tags::lookup_items`].
    fn lookup_fluids(&self, _tag: TagKey) -> FluidTagLookup {
        FluidTagLookup::Unavailable
    }
    /// Item members in vanilla's order, including unrequested vanilla items.
    /// Unknown tags are empty; unavailable authoritative tags or item mappings answer None.
    fn items(&self, _tag: TagKey) -> Option<Vec<ItemKey>> {
        crate::world::phase::unprovided(
            "Tags::items",
            "tags_items",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// Fluid members in vanilla's order. Unknown tags are empty;
    /// unavailable authoritative tags or fluid mappings answer None.
    fn fluids(&self, _tag: TagKey) -> Option<Vec<FluidKey>> {
        crate::world::phase::unprovided(
            "Tags::fluids",
            "tags_fluids",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// Block members in vanilla's order, including unrequested vanilla blocks.
    /// Unknown tags are empty; unavailable authoritative tags or block mappings answer None.
    fn blocks(&self, _tag: TagKey) -> Option<Vec<BlockKey>> {
        crate::world::phase::unprovided(
            "Tags::blocks",
            "tags_blocks",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// The item tags `item` is in (vanilla's `Holder.tags()`, `ItemStack.getTags()`), by tag
    /// name, over the same merged tags `is_in_tag` reads: `is_in_tag(item, tag)` is true for
    /// exactly the tags listed. Empty for an item in no tag. None as for the member reads, and
    /// never a partial list. Each call walks every item tag, so a mod that asks often (a filter
    /// matching `c:ingots/*`) caches the answer until the next `tags_updated`.
    fn item_tags(&self, _item: ItemKey) -> Option<Vec<TagKey>> {
        crate::world::phase::unprovided(
            "Tags::item_tags",
            "tags_item_tags",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// The block tags `block` is in (`BlockState.getTags()`), by tag name, as `item_tags`.
    fn block_tags(&self, _block: BlockKey) -> Option<Vec<TagKey>> {
        crate::world::phase::unprovided(
            "Tags::block_tags",
            "tags_block_tags",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// The fluid tags `fluid` is in (`FluidState.getTags()`), by tag name, as `item_tags`.
    fn fluid_tags(&self, _fluid: FluidKey) -> Option<Vec<TagKey>> {
        crate::world::phase::unprovided(
            "Tags::fluid_tags",
            "tags_fluid_tags",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// The entity type tags `entity_type` (`minecraft:zombie`) is in
    /// (`EntityType.getTags()`), sorted by tag name, over the merged entity type tags. Empty for
    /// an entity type in no tag (or one no registry defines); `None` when authoritative tags are
    /// unavailable and never a partial list.
    fn entity_type_tags(&self, _entity_type: &str) -> Option<Vec<TagKey>> {
        None
    }
    /// The block entity type tags `block_entity_type` (`minecraft:furnace`) is in
    /// (`BuiltInRegistries.BLOCK_ENTITY_TYPE.wrapAsHolder(type).tags()`), sorted by tag name, as
    /// `entity_type_tags`.
    fn block_entity_type_tags(&self, _block_entity_type: &str) -> Option<Vec<TagKey>> {
        None
    }
    /// Every bound item tag name in the current authoritative snapshot (`HolderLookup.listTagIds`,
    /// `BuiltInRegistries.ITEM.getTags()`), including empty bound tags, sorted and without
    /// duplicates. Does not intern new [`TagKey`] slots; call [`Tags::key`] only for tags whose
    /// membership you want to query. Empty when no item tags are bound; `None` when authoritative
    /// tags are unavailable.
    fn item_tag_names(&self) -> Option<Vec<Identifier>> {
        crate::world::phase::unprovided(
            "Tags::item_tag_names",
            "tags_item_tag_names",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// Every bound block tag name in the current authoritative snapshot, including empty bound
    /// tags, without interning [`TagKey`] slots, as [`Tags::item_tag_names`].
    fn block_tag_names(&self) -> Option<Vec<Identifier>> {
        crate::world::phase::unprovided(
            "Tags::block_tag_names",
            "tags_block_tag_names",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
    /// Every bound fluid tag name in the current authoritative snapshot, including empty bound
    /// tags, without interning [`TagKey`] slots, as [`Tags::item_tag_names`].
    fn fluid_tag_names(&self) -> Option<Vec<Identifier>> {
        crate::world::phase::unprovided(
            "Tags::fluid_tag_names",
            "tags_fluid_tag_names",
            crate::world::phase::LoadAccess::Metadata,
        )
    }
}

/// Unavailable tag service used by default on level views without tag tables:
/// reads answer `None` or `Unavailable` without panicking.
pub(crate) struct NoTags;

impl Tags for NoTags {
    fn key(&self, _id: &Identifier) -> Option<TagKey> {
        None
    }
    fn name(&self, _tag: TagKey) -> Option<Identifier> {
        None
    }
    fn is_in_tag(&self, _item: ItemKey, _tag: TagKey) -> Option<bool> {
        None
    }
    fn items(&self, _tag: TagKey) -> Option<Vec<ItemKey>> {
        None
    }
    fn fluids(&self, _tag: TagKey) -> Option<Vec<FluidKey>> {
        None
    }
    fn blocks(&self, _tag: TagKey) -> Option<Vec<BlockKey>> {
        None
    }
    fn item_tags(&self, _item: ItemKey) -> Option<Vec<TagKey>> {
        None
    }
    fn block_tags(&self, _block: BlockKey) -> Option<Vec<TagKey>> {
        None
    }
    fn fluid_tags(&self, _fluid: FluidKey) -> Option<Vec<TagKey>> {
        None
    }
    fn entity_type_tags(&self, _entity_type: &str) -> Option<Vec<TagKey>> {
        None
    }
    fn block_entity_type_tags(&self, _block_entity_type: &str) -> Option<Vec<TagKey>> {
        None
    }
    fn item_tag_names(&self) -> Option<Vec<Identifier>> {
        None
    }
    fn block_tag_names(&self) -> Option<Vec<Identifier>> {
        None
    }
    fn fluid_tag_names(&self) -> Option<Vec<Identifier>> {
        None
    }
}

/// Resolve a tag name at the game boundary.
pub fn tag_key(id: &Identifier) -> Option<TagKey> {
    horizon_mod_runtime::registry_keys::tag_slot(id).map(TagKey)
}

/// Borrow a tag's canonical name within the runtime's read lock, without formatting or cloning.
pub fn with_tag_name<R>(key: TagKey, read: impl FnOnce(Option<&str>) -> R) -> R {
    horizon_mod_runtime::registry_keys::with_tag_name(key.0, read)
}
