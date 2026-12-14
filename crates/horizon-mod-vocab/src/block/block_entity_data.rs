//! Block entity data views, detached saved-data holders, and menu data errors.

use crate::{Compound, ItemStack, ModBlockEntity, ModBlockEntityView};

/// Why a mod block entity's menu data slots could not be sized.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BlockEntityDataError {
    /// The handle no longer identifies a loaded entity in the requested level.
    Stale,
    /// The entity is vanilla, not a configured mod holder, or not writable here.
    Unavailable,
    /// The requested vector exceeds the game's mod-menu data-slot limit.
    TooManySlots {
        /// Number of slots submitted, without clamping.
        count: u64,
        /// Maximum number of menu data slots accepted by this game.
        limit: u64,
    },
}

impl crate::NoBackend for BlockEntityDataError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

trait BlockEntityDataBacking {
    fn id(&self) -> &str;
    fn nbt(&self) -> &Compound;
    fn item_slots(&self) -> usize;
    fn item_slot(&self, slot: usize) -> Option<&ItemStack>;
    fn copy_item_slot(&self, slot: usize) -> Option<ItemStack>;
    fn data_slots(&self) -> &[i32];
}

// no wire: borrowed read-only data view; transport uses owned snapshots rather than serializing references.
/// A read-only view of a mod block entity's type identity and data: its saved
/// compound, declared item slots, and menu data slots.
///
/// Obtain one from a live entity ([`ModBlockEntity::data_view`],
/// [`ModBlockEntityView::data_view`]) or from detached saved data
/// ([`DetachedBlockEntityData::view`]) so render and helper code can read
/// both through one interface.
// exhaustive: its field is private, so mods construct it through a backing holder
#[derive(Clone, Copy)]
pub struct BlockEntityDataView<'a> {
    backing: &'a dyn BlockEntityDataBacking,
}

impl<'a> BlockEntityDataView<'a> {
    /// The block entity's type id (`mymod:machine`).
    pub fn id(&self) -> &'a str {
        self.backing.id()
    }

    /// The block entity's saved compound. For detached data this is the
    /// borrowed compound as passed, `Items` included.
    pub fn nbt(&self) -> &'a Compound {
        self.backing.nbt()
    }

    /// Number of declared item slots on the entity, or `0` for detached data.
    pub fn item_slots(&self) -> usize {
        self.backing.item_slots()
    }

    /// The item stack in `slot`, if present and within range; always `None` for detached data.
    pub fn item_slot(&self, slot: usize) -> Option<&'a ItemStack> {
        self.backing.item_slot(slot)
    }

    /// A cloned copy of the item stack in `slot`, if present and within range; always `None` for detached data.
    pub fn copy_item_slot(&self, slot: usize) -> Option<ItemStack> {
        self.backing.copy_item_slot(slot)
    }

    /// The menu data slots on the entity, or an empty slice for detached data.
    pub fn data_slots(&self) -> &'a [i32] {
        self.backing.data_slots()
    }
}

impl std::fmt::Debug for BlockEntityDataView<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockEntityDataView")
            .field("id", &self.id())
            .field("nbt", &self.nbt())
            .field("item_slots", &self.item_slots())
            .field("data_slots", &self.data_slots())
            .finish()
    }
}

// no wire: borrowed holder over a mod's own saved data; never crosses the wire boundary.
/// A borrowed holder that lends a mod's own saved block-entity data (for example,
/// from a structure template or moving contraption) as a [`BlockEntityDataView`].
///
/// The type id is passed alongside the compound because saved block-entity data
/// does not always carry an `id` tag. [`BlockEntityDataView::nbt`] returns the
/// borrowed compound as it is, `Items` included. Detached data has no container
/// declaration, so [`BlockEntityDataView::item_slots`] is `0`,
/// [`BlockEntityDataView::item_slot`] and [`BlockEntityDataView::copy_item_slot`]
/// return `None`, and [`BlockEntityDataView::data_slots`] is empty.
// exhaustive: its fields are private, so mods build it with `DetachedBlockEntityData::new`
#[derive(Clone, Copy, Debug)]
pub struct DetachedBlockEntityData<'a> {
    id: &'a str,
    nbt: &'a Compound,
}

impl<'a> DetachedBlockEntityData<'a> {
    /// Wrap a block-entity type id and its saved compound for read-only viewing.
    pub fn new(id: &'a str, nbt: &'a Compound) -> Self {
        Self { id, nbt }
    }

    /// The block entity's type id.
    pub fn id(&self) -> &'a str {
        self.id
    }

    /// The borrowed saved compound, unchanged.
    pub fn nbt(&self) -> &'a Compound {
        self.nbt
    }

    /// Borrow this detached data as a [`BlockEntityDataView`].
    pub fn view(&self) -> BlockEntityDataView<'_> {
        BlockEntityDataView { backing: self }
    }
}

impl BlockEntityDataBacking for DetachedBlockEntityData<'_> {
    fn id(&self) -> &str {
        self.id
    }

    fn nbt(&self) -> &Compound {
        self.nbt
    }

    fn item_slots(&self) -> usize {
        0
    }

    fn item_slot(&self, _slot: usize) -> Option<&ItemStack> {
        None
    }

    fn copy_item_slot(&self, _slot: usize) -> Option<ItemStack> {
        None
    }

    fn data_slots(&self) -> &[i32] {
        &[]
    }
}

impl BlockEntityDataBacking for ModBlockEntity {
    fn id(&self) -> &str {
        ModBlockEntity::id(self)
    }

    fn nbt(&self) -> &Compound {
        &self.fields.nbt
    }

    fn item_slots(&self) -> usize {
        self.fields.items.len()
    }

    fn item_slot(&self, slot: usize) -> Option<&ItemStack> {
        self.fields.items.get(slot).and_then(Option::as_ref)
    }

    fn copy_item_slot(&self, slot: usize) -> Option<ItemStack> {
        self.item_slot(slot).cloned()
    }

    fn data_slots(&self) -> &[i32] {
        &self.fields.data
    }
}

impl<'a> From<&'a ModBlockEntity> for BlockEntityDataView<'a> {
    fn from(entity: &'a ModBlockEntity) -> Self {
        Self { backing: entity }
    }
}

impl<'a> From<&'a ModBlockEntityView<'_>> for BlockEntityDataView<'a> {
    fn from(view: &'a ModBlockEntityView<'_>) -> Self {
        Self {
            backing: &*view.entity,
        }
    }
}

impl<'a> From<&'a DetachedBlockEntityData<'_>> for BlockEntityDataView<'a> {
    fn from(detached: &'a DetachedBlockEntityData<'_>) -> Self {
        Self { backing: detached }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ItemKey;
    use crate::item::containers::ModBlockEntityFields;
    use horizon_core::nbt::{JavaString, Tag};

    fn read_summary(view: BlockEntityDataView<'_>) -> (&str, Option<i32>, usize, usize) {
        let speed = match view.nbt().get(&JavaString::from("Speed")) {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        };
        (view.id(), speed, view.item_slots(), view.data_slots().len())
    }

    #[test]
    fn detached_compound_reads_as_block_entity_data_view() {
        let mut compound = Compound::new();
        compound.insert("Speed".into(), Tag::Int(64));
        compound.insert("Items".into(), Tag::List(vec![Tag::String("kept".into())]));

        let holder = DetachedBlockEntityData::new("mymod:windmill", &compound);
        assert_eq!(holder.id(), "mymod:windmill");
        assert_eq!(holder.nbt(), &compound);

        let view = holder.view();
        assert_eq!(view.id(), "mymod:windmill");
        assert_eq!(
            view.nbt().get(&JavaString::from("Speed")),
            Some(&Tag::Int(64))
        );
        assert_eq!(
            view.nbt().get(&JavaString::from("Items")),
            Some(&Tag::List(vec![Tag::String("kept".into())]))
        );
        assert_eq!(view.item_slots(), 0);
        assert_eq!(view.item_slot(0), None);
        assert_eq!(view.copy_item_slot(0), None);
        assert!(view.data_slots().is_empty());

        assert_eq!(read_summary(view), ("mymod:windmill", Some(64), 0, 0));
        assert_eq!(
            read_summary(BlockEntityDataView::from(&holder)),
            ("mymod:windmill", Some(64), 0, 0)
        );
    }

    #[test]
    fn live_mod_block_entity_and_view_share_data_view() {
        let mut nbt = Compound::new();
        nbt.insert("Speed".into(), Tag::Int(32));
        let stack = ItemStack::new(ItemKey(1), 4).unwrap();
        let mut entity = ModBlockEntity::new(
            "mymod:furnace".into(),
            ModBlockEntityFields {
                nbt,
                items: vec![Some(stack.clone()), None],
                data: vec![10, 200],
            },
        );

        let live_view = entity.data_view();
        assert_eq!(read_summary(live_view), ("mymod:furnace", Some(32), 2, 2));
        assert_eq!(live_view.item_slot(0), Some(&stack));
        assert_eq!(live_view.copy_item_slot(0), Some(stack.clone()));
        assert_eq!(live_view.item_slot(1), None);
        assert_eq!(live_view.item_slot(2), None);
        assert_eq!(live_view.data_slots(), &[10, 200]);

        let mut_view = ModBlockEntityView::new(&mut entity);
        let borrowed = mut_view.data_view();
        assert_eq!(read_summary(borrowed), ("mymod:furnace", Some(32), 2, 2));
        assert_eq!(borrowed.item_slot(0), Some(&stack));
        assert_eq!(borrowed.data_slots(), &[10, 200]);
    }
}
