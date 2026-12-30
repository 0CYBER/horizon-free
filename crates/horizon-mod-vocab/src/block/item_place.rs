//! Items as holders (arismoko/horizon#41 §7): an item's own capability, such as
//! [`ITEM_ITEMS`] for a backpack's slots, reached where its stack lives. NeoForge 26.3 reaches
//! an item through an `ItemAccess`; here the place is an [`ItemPlace`], read and written as one
//! ([`ItemPlace::insert`], [`extract`](ItemPlace::extract) and
//! [`exchange`](ItemPlace::exchange)), so the inventory holding the stack is the one changed.
//! Handlers hold no borrow of the game, as block entity capabilities don't.
//!
//! A write runs in a transaction of its own, nested in the caller's, and changes the place where
//! it is, journaled: an abort puts it back, at every level of an item inside an item. A handler
//! answering more than it was asked is a mod bug, named once, and the write aborts.
use crate::HostTransaction;
use crate::{
    BundleItems, Capability, Direction, ENTITY_ITEMS, EquipmentSlot, Hand, ITEMS, ItemResource,
    ItemStack, LevelRef, MenuRef, MenuSlotBacking, ResourceHandler, ServerHost, Transaction,
    backend_mut_of, backend_of,
};
use std::{fmt::Debug, marker::PhantomData};

/// A stack's place in a mod's own storage: [`ItemPlace::Mod`]'s parts, where only such a place is
/// asked for (`InventorySlot::place`).
// no wire: only native inventory slots answer it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ModPlace {
    /// The place provider's registered name.
    pub provider: &'static str,
    /// The provider's own key for the place.
    pub key: u64,
}

impl ModPlace {
    /// The place `key` of the provider registered as `provider`.
    pub fn new(provider: &'static str, key: u64) -> Self {
        Self { provider, key }
    }
}

impl From<ModPlace> for ItemPlace {
    fn from(place: ModPlace) -> Self {
        Self::Mod {
            provider: place.provider,
            key: place.key,
        }
    }
}

/// Where a stack lives.
// no wire: preserves stable explicit variant tags (Equipment is 9) and interns Mod.provider into a bounded static string.
#[non_exhaustive]
#[derive(Debug, PartialEq, Eq)]
pub enum ItemPlace {
    /// Slot `slot` of a player's inventory, by `inventory_tick`'s numbers: 0..36 (0..9
    /// the hotbar), the armour 100..=103 (feet to head), the off hand -106
    /// (`ItemAccess.forPlayerSlot`).
    PlayerSlot {
        /// The player's UUID.
        player: u128,
        /// The slot number, as listed above.
        slot: i32,
    },
    /// What a player holds in `hand` (`forPlayerInteraction`).
    PlayerHand {
        /// The player's UUID.
        player: u128,
        /// Which hand.
        hand: Hand,
    },
    /// The stack on the cursor of a player's open menu, `menu` (`forPlayerCursor`): nothing
    /// once the menu is closed, replaced or its player gone.
    PlayerCursor {
        /// The player's open menu.
        menu: MenuRef,
    },
    /// Slot `slot` of the block entity at `pos` as `side` reaches it, through its [`ITEMS`]
    /// handler (`forHandlerIndex`).
    BlockEntity {
        /// The level the block entity is in.
        level: LevelRef,
        /// The block entity's position.
        pos: [i32; 3],
        /// The face the handler is reached from; `None` for no particular side.
        side: Option<Direction>,
        /// The slot's index in the handler.
        slot: usize,
    },
    /// The stack of item entity `id` in the level in place.
    ItemEntity {
        /// The item entity's network id.
        id: u32,
    },
    /// Slot `slot` of the inventory of entity `entity` in the level in place: a chest or hopper
    /// minecart's, a chest boat's, or a chested donkey's, mule's or llama's
    /// (`Capabilities.Item.ENTITY` through `forHandlerIndex`).
    EntitySlot {
        /// The entity's network id.
        entity: u32,
        /// The slot's index in the entity's inventory.
        slot: usize,
    },
    /// Slot `slot` of living entity `entity`'s equipment (NeoForge's
    /// `LivingEntityEquipmentWrapper` through `Capabilities.Item.ENTITY`), reached through
    /// [`ENTITY_ITEMS`](crate::ENTITY_ITEMS). Its write is the equipment write
    /// `LivingRef::set_equipment` makes, so the equip and unequip game event, sound and
    /// attribute updates are the same, and a transaction that aborts puts it back.
    Equipment {
        /// The entity's network id.
        entity: u32,
        /// The equipment slot.
        slot: EquipmentSlot,
    },
    /// Slot `slot` of the item at `parent`, through its [`ITEM_ITEMS`] handler: a backpack in a
    /// backpack.
    Nested {
        /// The place of the stack that holds the container.
        parent: Box<ItemPlace>,
        /// The slot's index inside that stack's container.
        slot: usize,
    },
    /// Slot `slot` of a player's open menu, `menu`, a fork addition (NeoForge 26.3 has no
    /// `ItemAccess` for a menu slot): the storage the slot shows ([`MenuRef::slot_backing`]),
    /// its own slot only, under the slot's own rules first ([`MenuRef::slot_holds`],
    /// [`MenuRef::slot_gives`]). Nothing where the menu is closed, replaced or its player gone;
    /// nothing goes into or out of the crafting result.
    MenuSlot {
        /// The open menu.
        menu: MenuRef,
        /// The slot's index in that menu.
        slot: usize,
    },
    /// A place a mod keeps, such as an accessory slot: read and written by the [`PlaceProvider`]
    /// it registered as `provider`, which alone knows what `key` means.
    Mod {
        /// The provider's registered name.
        provider: &'static str,
        /// The provider's own key for the place.
        key: u64,
    },
    /// A stack outside the world (`ItemAccess.forStack`): a crafting result, a preview, a stack
    /// about to be given. [`ItemsServerHost::scratch_stack`](crate::prelude::ItemsServerHost::scratch_stack)
    /// makes one in a transaction and
    /// [`scratch_take`](crate::prelude::ItemsServerHost::scratch_take) takes it back out. It
    /// lives until the outermost transaction closes; an abort puts it back as it was, or drops
    /// it if the aborted transaction made it. A write never changes its item, only its count and
    /// components, as `StackItemAccess`: what doesn't fit, or is another item, is refused.
    Scratch(u64),
    /// The place inside, where an insert goes into that slot only
    /// (`ItemAccess.forHandlerIndexStrict`): around a [`BlockEntity`](Self::BlockEntity),
    /// [`EntitySlot`](Self::EntitySlot) or [`Nested`](Self::Nested) slot, what doesn't fit is
    /// refused instead of spread to the other slots. Around any other place it is that place.
    Strict(Box<ItemPlace>),
    /// One item at a time of the place inside (`ItemAccess.oneByOne`): its count reads at most
    /// 1 and an extract takes at most 1, so a handler acting on the whole stack acts on one.
    /// Inserts go to the place inside as they would.
    OneByOne(Box<ItemPlace>),
    /// The place inside, as a player with infinite materials reaches it
    /// (`ItemAccess.forInfiniteMaterials`): while `player` has them (creative's `instabuild`),
    /// an extract gives without taking and an insert is taken whole, one of it going to the
    /// player only if they have none: into their inventory, or dropped at the root commit when
    /// it is full. Inserting nothing gives nothing. Otherwise it is the place inside.
    ///
    /// Wrappers may nest to any depth in a mod's own code: reading and writing undo them in a
    /// loop. One crossing the wasm boundary nests at most 15 wrappers deep (the wire's 32
    /// levels, two for each); a deeper one is refused there.
    InfiniteMaterials {
        /// The player's UUID.
        player: u128,
        /// The place the player reaches.
        inner: Box<ItemPlace>,
    },
    /// A stack outside the world whose item may change: a private two-slot copy, as
    /// `DispenseFluidContainer` runs a dispensed container, so an empty bucket can become a
    /// full one. [`ItemsServerHost::scratch_slots`](crate::prelude::ItemsServerHost::scratch_slots)
    /// makes one in a transaction with the stack in its first slot, and
    /// [`scratch_take_slots`](crate::prelude::ItemsServerHost::scratch_take_slots) takes both
    /// slots back out. Reads and extracts are the first slot's; an insert fills the first slot
    /// where it is empty or holds the same item and components, and what doesn't fit goes to
    /// the second (`forHandlerIndex`), as a changed item split off a stack does. It lives and
    /// aborts as a [`Scratch`](Self::Scratch) stack does.
    ScratchSlots(u64),
}

impl Clone for ItemPlace {
    fn clone(&self) -> Self {
        enum Link {
            Strict,
            One,
            Infinite(u128),
            Nested(usize),
        }
        let mut links = Vec::new();
        let mut current = self;
        let mut cloned = loop {
            match current {
                Self::Strict(inner) => {
                    links.push(Link::Strict);
                    current = inner;
                }
                Self::OneByOne(inner) => {
                    links.push(Link::One);
                    current = inner;
                }
                Self::InfiniteMaterials { player, inner } => {
                    links.push(Link::Infinite(*player));
                    current = inner;
                }
                Self::Nested { parent, slot } => {
                    links.push(Link::Nested(*slot));
                    current = parent;
                }
                Self::PlayerSlot { player, slot } => {
                    break Self::PlayerSlot {
                        player: *player,
                        slot: *slot,
                    };
                }
                Self::PlayerHand { player, hand } => {
                    break Self::PlayerHand {
                        player: *player,
                        hand: *hand,
                    };
                }
                Self::PlayerCursor { menu } => break Self::PlayerCursor { menu: *menu },
                Self::BlockEntity {
                    level,
                    pos,
                    side,
                    slot,
                } => {
                    break Self::BlockEntity {
                        level: *level,
                        pos: *pos,
                        side: *side,
                        slot: *slot,
                    };
                }
                Self::ItemEntity { id } => break Self::ItemEntity { id: *id },
                Self::EntitySlot { entity, slot } => {
                    break Self::EntitySlot {
                        entity: *entity,
                        slot: *slot,
                    };
                }
                Self::Equipment { entity, slot } => {
                    break Self::Equipment {
                        entity: *entity,
                        slot: *slot,
                    };
                }
                Self::MenuSlot { menu, slot } => {
                    break Self::MenuSlot {
                        menu: *menu,
                        slot: *slot,
                    };
                }
                Self::Mod { provider, key } => {
                    break Self::Mod {
                        provider,
                        key: *key,
                    };
                }
                Self::Scratch(id) => break Self::Scratch(*id),
                Self::ScratchSlots(id) => break Self::ScratchSlots(*id),
            }
        };
        for link in links.into_iter().rev() {
            cloned = match link {
                Link::Strict => Self::Strict(Box::new(cloned)),
                Link::One => Self::OneByOne(Box::new(cloned)),
                Link::Infinite(player) => Self::InfiniteMaterials {
                    player,
                    inner: Box::new(cloned),
                },
                Link::Nested(slot) => Self::Nested {
                    parent: Box::new(cloned),
                    slot,
                },
            };
        }
        cloned
    }
}

impl Drop for ItemPlace {
    fn drop(&mut self) {
        let mut current = match self {
            Self::Strict(inner)
            | Self::OneByOne(inner)
            | Self::InfiniteMaterials { inner, .. }
            | Self::Nested { parent: inner, .. } => {
                std::mem::replace(inner, Box::new(Self::Scratch(0)))
            }
            _ => return,
        };
        while let Self::Strict(inner)
        | Self::OneByOne(inner)
        | Self::InfiniteMaterials { inner, .. }
        | Self::Nested { parent: inner, .. } = &mut *current
        {
            let next = std::mem::replace(inner, Box::new(Self::Scratch(0)));
            current = next;
        }
    }
}

/// A mod's own places ([`ItemPlace::Mod`]), registered with
/// [`Registrar::place_provider`](crate::ItemsRegistrar::place_provider): NeoForge's own `ItemAccess`s.
/// Like a handler, it holds no borrow: its stacks live where the mod keeps them (a player's
/// attachments). While its mod is disabled, lookups refuse both reads and writes through its
/// places; re-enabling the mod makes the same registrations available again.
pub trait PlaceProvider: Send + Sync + 'static {
    /// The stack at `key`, if any.
    fn stack(&self, host: &mut dyn ServerHost, key: u64) -> Option<ItemStack>;
    /// Puts up to `amount` of `resource` at `key`, in transaction `tx`: how much went. What
    /// doesn't stack with what is there may go where the mod puts it, such as the player's
    /// inventory (`ItemAccess.insert`); none where `key` is no longer a place.
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        key: u64,
        resource: &ItemResource,
        amount: u32,
    ) -> u32;
    /// Takes up to `amount` of `resource` from `key`, in transaction `tx`: how much came.
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        key: u64,
        resource: &ItemResource,
        amount: u32,
    ) -> u32;
}

// no wire: process-local capability declaration carries a provider function pointer and type identity.
/// An item capability: its name, the handler trait `T` it answers with, and the game's own
/// provider, if the game has one.
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct ItemCapabilityKey<T: ?Sized + 'static> {
    /// The capability's name.
    pub name: &'static str,
    pub(crate) default: Option<fn(&mut dyn ServerHost, &ItemPlace, &ItemStack) -> Option<Box<T>>>,
    /// Asked only when neither a provider nor the game answered: another key's answer, adapted
    /// to this one (the 32-bit and 64-bit item energy keys' views of each other).
    pub(crate) fallback: Option<fn(&mut dyn ServerHost, &ItemPlace) -> Option<Capability<T>>>,
    /// For a key made with [`Self::extension`]: how its providers cross between native and wasm
    /// mods.
    pub(crate) crossing: Option<crate::parts::ItemCrossing<T>>,
    pub(crate) handler: PhantomData<fn() -> Box<T>>,
}

impl<T: ?Sized + crate::Extension> ItemCapabilityKey<T> {
    /// A mod's own item capability whose handler trait is marked `#[mod_api::extension]`,
    /// answered across native and wasm mods as
    /// [`CapabilityKey::extension`](crate::CapabilityKey::extension) is.
    pub const fn extension(name: &'static str) -> Self {
        Self {
            name,
            default: None,
            fallback: None,
            crossing: Some(crate::parts::ItemCrossing::item()),
            handler: PhantomData,
        }
    }
}

impl<T: ?Sized + 'static> ItemCapabilityKey<T> {
    /// A mod's own item capability, answered only by the parts registered for it, for mods of
    /// their own target and wasm group ([`Self::extension`] for one answered across them).
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            default: None,
            fallback: None,
            crossing: None,
            handler: PhantomData,
        }
    }

    /// Whether an enabled mod's part, or the game's own provider by item type, answers this
    /// capability for `item`: what a menu slot's rule asks (`menu_slot_rules`, on the server and
    /// on the client alike) when it needs no place, stack or transaction, as NeoForge's
    /// `ItemCapability` registration is by item. It answers for the type: a provider may still
    /// give nothing for one stack. A game default that reads the stack itself ([`ITEM_ITEMS`]'s
    /// bundle contents) is not counted. Vanilla shulker box items are counted by type, as
    /// buckets are for [`ITEM_FLUIDS`](crate::ITEM_FLUIDS), and a declared `item_container`
    /// by its registration, without evaluating its slot callback. [`ITEM_STORAGE`](crate::ITEM_STORAGE)
    /// counts [`ITEM_ITEMS`]' coverage too, as its default wraps those slots. An item energy key counts its 32-bit
    /// or 64-bit twin's coverage too, as its lookup falls back to the twin.
    pub fn covers(&self, host: &dyn crate::Host, item: crate::ItemKey) -> bool {
        item_capability_covers(host, self.name, item)
            || crate::item::long_energy_capability::energy_twin(self.name)
                .is_some_and(|twin| item_capability_covers(host, twin, item))
    }
}

/// [`ItemCapabilityKey::covers`] for the capability named `name`, without its twin.
fn item_capability_covers(host: &dyn crate::Host, name: &str, item: crate::ItemKey) -> bool {
    host.capability_providers()
        .item_provider(name, item, &mut 0)
        .is_some()
        || crate::content::registry_keys::item_id(item).is_some_and(|id| {
            crate::parts::installation::builtin_item_capability_registered(name, id)
                // A declared `item_container` answers ITEM_ITEMS by type, and so
                // ITEM_STORAGE through its default; its dynamic slot callback is
                // not evaluated to ask.
                || ((name == ITEM_ITEMS.name || name == crate::ITEM_STORAGE.name)
                    && crate::parts::DefaultCapabilitiesCapabilityProviders::item_container_provider(
                        host.capability_providers(),
                        id,
                        &mut 0,
                    )
                    .is_some())
        })
        // ITEM_STORAGE's default wraps ITEM_ITEMS, so a slot-only provider answers
        // by kind too.
        || crate::item::storage::item_default_source(name)
            .is_some_and(|source| item_capability_covers(host, source, item))
}

/// Items held by an item, as NeoForge 26.3's `Capabilities.Item.ITEM`: a handler for the item at
/// one place, whose changes rewrite the item there with an [`exchange`](ItemPlace::exchange) of
/// one, so from a stack of more than one the changed item splits off. The game answers it for an item with `item_container`
/// slots, kept in its `minecraft:container`, for a vanilla shulker box item (27 slots in that
/// same component), or `minecraft:bundle_contents`.
pub const ITEM_ITEMS: ItemCapabilityKey<dyn ResourceHandler<ItemResource>> = ItemCapabilityKey {
    name: "horizon:item_items",
    default: Some(|host, place, stack| {
        if backend_of(host)?.item_container_slots(stack).is_some() {
            Some(Box::new(GameItemItems(place.clone())))
        } else {
            backend_of(host)?.item_bundle_slots(stack)?;
            Some(Box::new(BundleItems::new(place.clone())))
        }
    }),
    fallback: None,
    crossing: None,
    handler: PhantomData,
};

/// Vanilla shulker box item ids: the uncoloured box and its sixteen colours.
const SHULKER_BOX_IDS: [&str; 17] = [
    "minecraft:shulker_box",
    "minecraft:white_shulker_box",
    "minecraft:orange_shulker_box",
    "minecraft:magenta_shulker_box",
    "minecraft:light_blue_shulker_box",
    "minecraft:yellow_shulker_box",
    "minecraft:lime_shulker_box",
    "minecraft:pink_shulker_box",
    "minecraft:gray_shulker_box",
    "minecraft:light_gray_shulker_box",
    "minecraft:cyan_shulker_box",
    "minecraft:purple_shulker_box",
    "minecraft:blue_shulker_box",
    "minecraft:brown_shulker_box",
    "minecraft:green_shulker_box",
    "minecraft:red_shulker_box",
    "minecraft:black_shulker_box",
];

/// Type-only coverage for the game's [`ITEM_ITEMS`] default on vanilla shulker box items.
/// A mod item whose id merely ends in `shulker_box` is not one of them.
pub(crate) fn builtin_item_items(item: &str) -> bool {
    SHULKER_BOX_IDS.contains(&item)
}

/// The game's own [`ITEM_ITEMS`] for the item at `.0`, over the `item_container` helpers.
struct GameItemItems(ItemPlace);
impl GameItemItems {
    fn slot(&self, host: &mut dyn ServerHost, index: usize) -> Option<ItemStack> {
        let held = self.0.stack(host)?;
        backend_of(&*host)?
            .item_container_slots(&held)?
            .get(index)?
            .clone()
    }
    /// Rewrites one item at `.0` as `changed`: `moved` when that goes through, else 0.
    fn rewrite(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        held: &ItemStack,
        changed: &ItemStack,
        moved: u32,
    ) -> u32 {
        match self
            .0
            .exchange_expected(host, tx, &ItemResource::of(changed), 1, Some(held))
        {
            1 => moved,
            _ => 0,
        }
    }
}
impl ResourceHandler<ItemResource> for GameItemItems {
    fn size(&self, host: &mut dyn ServerHost) -> usize {
        self.0
            .stack(host)
            .and_then(|held| {
                backend_of(&*host).and_then(|backend| backend.item_container_slots(&held))
            })
            .map_or(0, |slots| slots.len())
    }
    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<ItemResource> {
        Some(ItemResource::of(&self.slot(host, index)?))
    }
    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        self.slot(host, index).map_or(0, |stack| stack.count())
    }
    fn capacity(&self, host: &mut dyn ServerHost, index: usize, resource: &ItemResource) -> u32 {
        self.0.stack(host).map_or(0, |held| {
            backend_of(&*host).map_or(0, |backend| {
                backend.item_container_capacity(&held, index, resource.as_stack())
            })
        })
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        let Some(offer) = resource.to_stack(amount) else {
            return 0;
        };
        let Some(held) = self.0.stack(host) else {
            return 0;
        };
        let Some((went, changed)) = backend_of(&*host)
            .and_then(|backend| backend.item_container_insert_slot(&held, index, &offer))
        else {
            return 0;
        };
        match went {
            0 => 0,
            went => self.rewrite(host, tx, &held, &changed, went.min(amount)),
        }
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        let Some(held) = self.0.stack(host) else {
            return 0;
        };
        let Some((Some(out), changed)) = backend_of(&*host)
            .and_then(|backend| backend.item_container_extract(&held, index, amount))
        else {
            return 0;
        };
        if !resource.matches(&out) {
            return 0;
        }
        self.rewrite(host, tx, &held, &changed, out.count().min(amount))
    }
}

/// `owner`'s handler at `at` answered more than it was asked: a mod bug, warned once per mod.
pub(crate) fn warn_broken(owner: Option<&'static str>, at: &dyn Debug) {
    let owner = owner.unwrap_or("the game");
    if crate::dispatch_scope::backend()
        .is_none_or(|backend| (backend.diagnostics.first_broken_warning)(owner))
    {
        log::warn!(
            "Horizon: {owner}'s handler at {at:?} answered more than it was asked; the move it \
             was part of is undone. A handler moves at most what it is asked."
        );
    }
}

impl ItemPlace {
    /// The stack here, if any (`getResource` and `getAmount`).
    pub fn stack(&self, host: &mut dyn ServerHost) -> Option<ItemStack> {
        // The wrappers are undone in a loop, not by recursion: a mod may nest them as deep as
        // it likes without the stack growing.
        let mut place = self;
        let mut one = false;
        while let ItemPlace::Strict(inner)
        | ItemPlace::OneByOne(inner)
        | ItemPlace::InfiniteMaterials { inner, .. } = place
        {
            one |= matches!(place, ItemPlace::OneByOne(_));
            place = inner;
        }
        let mut stack = place.stack_at(host)?;
        if one {
            stack.set_count(1).ok()?;
        }
        Some(stack)
    }

    /// The stack at a place that wraps none.
    fn stack_at(&self, host: &mut dyn ServerHost) -> Option<ItemStack> {
        match self {
            ItemPlace::BlockEntity {
                level,
                pos,
                side,
                slot,
            } => {
                let handler = level.capability(host, &ITEMS, *pos, *side)?;
                let resource = handler.resource(host, *slot)?;
                resource.to_stack(handler.amount(host, *slot))
            }
            ItemPlace::Nested { parent, slot } => {
                let handler = parent.capability(host, &ITEM_ITEMS)?;
                let resource = handler.resource(host, *slot)?;
                resource.to_stack(handler.amount(host, *slot))
            }
            ItemPlace::Mod { provider, key } => {
                let (provider, _) = host.capability_providers().place_provider(provider)?;
                provider.stack(host, *key)
            }
            // A slot backed by a mod's storage reads it through its handler; every other slot
            // reads as before.
            ItemPlace::MenuSlot { menu, slot } => match menu.slot_backing(host, *slot) {
                Some(MenuSlotBacking::Place(place)) => {
                    let (handler, index) = place.handler(host, menu.player)?;
                    let resource = handler.resource(host, index)?;
                    resource.to_stack(handler.amount(host, index))
                }
                _ => menu.slot(host, *slot)?,
            },
            _ => backend_mut_of(host).and_then(|backend| backend.game_stack(self)),
        }
    }

    /// What is here, without its count (`ItemAccess.getResource`).
    pub fn resource(&self, host: &mut dyn ServerHost) -> Option<ItemResource> {
        self.stack(host).map(|stack| ItemResource::of(&stack))
    }

    /// How many are here (`ItemAccess.getAmount`).
    pub fn amount(&self, host: &mut dyn ServerHost) -> u32 {
        self.stack(host).map_or(0, |stack| stack.count())
    }

    /// Canonical backing-slot identity for this place when it names a block-entity container
    /// slot: [`Self::BlockEntity`] asks its [`ITEMS`] handler's
    /// [`ResourceHandler::backing`](crate::ResourceHandler::backing), [`Self::MenuSlot`] maps
    /// [`MenuSlotBacking::BlockEntity`], [`Self::Strict`] and [`Self::OneByOne`] unwrap, and
    /// every other place returns `None`.
    pub fn backing(&self, host: &mut dyn ServerHost) -> Option<crate::StorageSlot> {
        let mut place = self;
        while let ItemPlace::Strict(inner) | ItemPlace::OneByOne(inner) = place {
            place = inner;
        }
        match place {
            ItemPlace::BlockEntity {
                level,
                pos,
                side,
                slot,
            } => level
                .capability(host, &ITEMS, *pos, *side)?
                .backing(host, *slot),
            ItemPlace::MenuSlot { menu, slot } => match menu.slot_backing(host, *slot)? {
                MenuSlotBacking::BlockEntity { level, pos, slot } => {
                    Some(crate::StorageSlot::new(level, pos, slot))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Puts up to `amount` of `resource` here, in transaction `tx`: how much went
    /// (`ItemAccess.insert`). What doesn't stack with what is here, or doesn't fit, goes where
    /// vanilla puts an item split off it: a player's into their inventory, else dropped at the
    /// root commit (a creative player's hand takes anything, and gives them one if they have
    /// none, as `forInfiniteMaterials`); an item entity's dropped beside it at the root commit; a
    /// block entity's, an entity's or an item's slot's into that container's other slots
    /// (`forHandlerIndex`, refused instead around [`Strict`](Self::Strict)); a mod's place's
    /// where its [`PlaceProvider`] puts it; a [`Scratch`](Self::Scratch) stack's nowhere; a
    /// [`ScratchSlots`](Self::ScratchSlots) stack's into its second slot.
    ///
    /// Handing a filled map with `minecraft:map_post_processing` to a menu, cursor or player
    /// processes the accepted quantity as a crafted result. Its new map and crafted statistic
    /// commit with the write. On overflow `item_toss` sees the source stack before
    /// this call returns. Only items placed, dropped or refunded count as accepted.
    /// A zero return leaves the original resource available to retry.
    pub fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        self.moved(host, tx, resource, amount, true)
    }

    /// Takes up to `amount` of `resource` from here, in transaction `tx`: how much came
    /// (`ItemAccess.extract`). A creative player's hand gives without losing any.
    pub fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        self.moved(host, tx, resource, amount, false)
    }

    /// Takes `amount` of what is here and puts as many of `resource` in their place
    /// (`ItemAccess.exchange`): from a bigger stack, they go where [`insert`](Self::insert) puts
    /// what doesn't stack, as vanilla's `ItemUtils.createFilledResult` puts a filled bucket. In a
    /// transaction of its own, nested in `tx`: all of it, or nothing and 0. Inside an item that
    /// shares its place with others like it, it's done in one of them: that one splits off,
    /// changed, and the others stay as they were.
    pub fn exchange(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        self.exchange_expected(host, tx, resource, amount, None)
    }

    // A provider can change the place between computing a container edit and applying it.
    fn exchange_expected(
        &self,
        host: &mut dyn ServerHost,
        _tx: &Transaction,
        resource: &ItemResource,
        amount: u32,
        expected: Option<&ItemStack>,
    ) -> u32 {
        let swap = |host: &mut dyn ServerHost, tx: &Transaction| {
            let old = self.resource(host).ok_or(())?;
            if expected.is_some_and(|stack| !old.matches(stack)) {
                return Err(());
            }
            let out = self.extract(host, tx, &old, amount);
            match out == amount && self.insert(host, tx, resource, out) == out {
                true => Ok(out),
                false => Err(()),
            }
        };
        let done =
            host.transaction(|host, tx| alone(self, host, tx, &mut |host, tx| swap(host, tx)));
        done.unwrap_or(0)
    }

    /// Edit the whole stack here, keeping its item and count. Unlike exchanging one,
    /// this changes every item in the slot together, without splitting off a copy.
    /// For live worn or held stacks (`Equipment`, `PlayerHand`, `PlayerSlot`), updates only
    /// the changed components of the live stack in place without re-equipping it (no equip
    /// sound, game event or attribute re-application).
    /// A missing stack, changed item/count or refused write returns false without
    /// changing the place. Successful writes are journaled in `tx` like [`Self::exchange`].
    pub fn edit(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        edit: impl FnOnce(&mut ItemStack),
    ) -> bool {
        let Some(mut stack) = self.stack(host) else {
            return false;
        };
        let item = stack.item();
        let count = stack.count();
        edit(&mut stack);
        if stack.item() != item || stack.count() != count {
            return false;
        }
        let resource = ItemResource::of(&stack);
        if let Some(target) = self.in_place_edit_target() {
            let edited = host.transaction(|host, tx| {
                if backend_mut_of(host)
                    .and_then(|backend| backend.game_edit(target, &resource, tx).ok())
                    == Some(true)
                {
                    Ok(())
                } else {
                    Err(())
                }
            });
            return edited.is_ok();
        }
        self.exchange(host, tx, &resource, count) == count
    }

    /// Unwraps `Strict` wrappers to check if this place is a live worn/held slot that supports
    /// in-place component edits without re-equipping.
    fn in_place_edit_target(&self) -> Option<&ItemPlace> {
        let mut place = self;
        while let ItemPlace::Strict(inner) = place {
            place = inner;
        }
        matches!(
            place,
            ItemPlace::Equipment { .. }
                | ItemPlace::PlayerHand { .. }
                | ItemPlace::PlayerSlot { .. }
        )
        .then_some(place)
    }

    /// `insert` or `extract`: the wrappers undone, outermost first, in a loop rather than by
    /// recursion, so a mod may nest them as deep as it likes without the stack growing; then the
    /// place inside, as [`moved_at`](Self::moved_at) moves it. Moving nothing is nothing, in any
    /// place.
    fn moved(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u32,
        insert: bool,
    ) -> u32 {
        if amount == 0 {
            return 0;
        }
        let (mut place, mut amount, mut spills) = (self, amount, true);
        loop {
            place = match place {
                ItemPlace::Strict(inner) => {
                    spills = false;
                    inner
                }
                ItemPlace::OneByOne(inner) => {
                    if !insert {
                        amount = amount.min(1);
                    }
                    inner
                }
                ItemPlace::InfiniteMaterials { player, inner } => {
                    let infinite = host
                        .player(*player)
                        .and_then(|player| player.has_infinite_materials(host));
                    if infinite == Some(true) {
                        return infinite_moved(host, tx, *player, inner, resource, amount, insert);
                    }
                    inner
                }
                _ => break,
            };
        }
        place.moved_at(host, tx, resource, amount, insert, spills)
    }

    /// `insert` or `extract` at a place that wraps none, in a transaction of its own: a handler
    /// answering more than it was asked has it undone, and its mod named. An insert into a
    /// handler slot that `spills` sends what the slot doesn't take to the handler's other slots.
    fn moved_at(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u32,
        insert: bool,
        spills: bool,
    ) -> u32 {
        // Resolve a crafted map before testing the slot rules or dispatching to any of
        // the possible backing handlers. The game reinserts the finished resource (no
        // directive) through the ordinary path, keeping all placement and spill rules.
        let handout = insert
            && matches!(
                self,
                ItemPlace::MenuSlot { .. }
                    | ItemPlace::PlayerCursor { .. }
                    | ItemPlace::PlayerSlot { .. }
                    | ItemPlace::PlayerHand { .. }
            )
            && resource
                .as_stack()
                .components()
                .and_then(|patch| {
                    horizon_core::nbt::compound_field(
                        patch.as_nbt(),
                        "minecraft:map_post_processing",
                    )
                })
                .is_some()
            && host.item_key(&crate::Identifier::parse("minecraft:filled_map").unwrap())
                == Some(resource.item());
        if handout && host.transaction_depth(tx).is_none() {
            return 0;
        }
        if handout && matches!(self, ItemPlace::MenuSlot { .. }) {
            return host
                .transaction(|host, tx| {
                    let moved = backend_mut_of(host)
                        .ok_or(())?
                        .game_insert(self, resource, amount, tx)
                        .map_err(|_| ())?;
                    (moved != 0).then_some(moved).ok_or(())
                })
                .unwrap_or(0);
        }
        // A menu slot's own rules come before its storage's: `Slot.mayPlace` and
        // `getMaxStackSize` for what goes in, `Slot.mayPickup` for what comes out.
        let amount = match self {
            ItemPlace::MenuSlot { menu, slot } if insert => {
                let holds = menu.slot_holds(host, *slot, resource.as_stack());
                let room = holds.unwrap_or(0).saturating_sub(self.amount(host));
                amount.min(room)
            }
            ItemPlace::MenuSlot { menu, slot } if menu.slot_gives(host, *slot) != Some(true) => 0,
            _ => amount,
        };
        if amount == 0 {
            return 0;
        }
        // Through index `slot` of `handler`, then for an insert that `spills` the whole handler,
        // each in passes while one moves something (`Inventory.add`'s loop: a
        // handler may move less per call than it could): what `slot` doesn't take goes to the
        // other indices (`forHandlerIndex`).
        let through = |handler: Capability<dyn ResourceHandler<ItemResource>>,
                       host: &mut dyn ServerHost,
                       tx: &Transaction,
                       slot: usize,
                       spills: bool| {
            let mut left = amount;
            let passes: &[bool] = if insert && spills {
                &[false, true]
            } else {
                &[false]
            };
            for &anywhere in passes {
                while left > 0 {
                    let moved = match (insert, anywhere) {
                        (true, false) => handler.insert(host, tx, slot, resource, left),
                        (true, true) => handler.insert_any(host, tx, resource, left),
                        (false, _) => handler.extract(host, tx, slot, resource, left),
                    };
                    match handler.checked(moved, left, self).ok_or(())? {
                        0 => break,
                        moved => left -= moved,
                    }
                }
            }
            Ok(amount - left)
        };
        let moved = host.transaction(|host, tx| match self {
            ItemPlace::BlockEntity {
                level,
                pos,
                side,
                slot,
            } => {
                let handler = level.capability(host, &ITEMS, *pos, *side).ok_or(())?;
                through(handler, host, tx, *slot, spills)
            }
            ItemPlace::Nested { parent, slot } => {
                let handler = parent.capability(host, &ITEM_ITEMS).ok_or(())?;
                let moved = through(handler, host, tx, *slot, spills)?;
                if moved > 0
                    && let Some(backend) = backend_mut_of(host)
                {
                    backend.notice_place_write(self, tx);
                }
                Ok(moved)
            }
            // The game's own write spreads; a strict one goes through the entity's handler.
            ItemPlace::EntitySlot { entity, slot } if !spills => {
                let entity = host.entity(*entity).ok_or(())?;
                let handler = entity.capability(host, &ENTITY_ITEMS, ()).ok_or(())?;
                through(handler, host, tx, *slot, false)
            }
            ItemPlace::MenuSlot { menu, slot } => {
                let (handler, index) = match menu.slot_backing(host, *slot).ok_or(())? {
                    MenuSlotBacking::Player(index) => {
                        let player = menu.player.entity();
                        (player.capability(host, &ENTITY_ITEMS, ()), index)
                    }
                    MenuSlotBacking::BlockEntity { level, pos, slot } => {
                        let handler = level.capability(host, &ITEMS, pos, None).ok_or(())?;
                        let backing = crate::StorageSlot::new(level, pos, slot);
                        let index = backed_index(&handler, host, backing).ok_or(())?;
                        (Some(handler), index)
                    }
                    MenuSlotBacking::Entity { entity, slot } => {
                        (entity.capability(host, &ENTITY_ITEMS, ()), slot)
                    }
                    MenuSlotBacking::Place(place) => {
                        let (handler, index) = place.handler(host, menu.player).ok_or(())?;
                        (Some(handler), index)
                    }
                    MenuSlotBacking::CraftResult => return Ok(0),
                    _ => {
                        return Ok(match insert {
                            true => backend_mut_of(host).map_or(0, |backend| {
                                backend.game_insert(self, resource, amount, tx).unwrap_or(0)
                            }),
                            false => backend_mut_of(host).map_or(0, |backend| {
                                backend
                                    .game_extract(self, resource, amount, tx)
                                    .unwrap_or(0)
                            }),
                        });
                    }
                };
                through(handler.ok_or(())?, host, tx, index, false)
            }
            ItemPlace::Mod { provider, key } => {
                let (provider, owner) = host
                    .capability_providers()
                    .place_provider(provider)
                    .ok_or(())?;
                let moved = match insert {
                    true => provider.insert(host, tx, *key, resource, amount),
                    false => provider.extract(host, tx, *key, resource, amount),
                };
                if moved > amount {
                    warn_broken(Some(owner), self);
                    return Err(());
                }
                if moved > 0
                    && let Some(backend) = backend_mut_of(host)
                {
                    backend.notice_place_write(self, tx);
                }
                Ok(moved)
            }
            _ => Ok(match insert {
                true => backend_mut_of(host).map_or(0, |backend| {
                    backend.game_insert(self, resource, amount, tx).unwrap_or(0)
                }),
                false => backend_mut_of(host).map_or(0, |backend| {
                    backend
                        .game_extract(self, resource, amount, tx)
                        .unwrap_or(0)
                }),
            }),
        });
        moved.unwrap_or(0)
    }
}

/// The index of `handler` that writes `backing`: a double chest's handler covers both halves,
/// so there a slot of the second half sits past the first half's. When no index names it, the
/// slot itself is the index, as for a handler without [`ResourceHandler::backing`], unless the
/// handler names another slot there: then `None`, as writing it would change that slot.
fn backed_index(
    handler: &Capability<dyn ResourceHandler<ItemResource>>,
    host: &mut dyn ServerHost,
    backing: crate::StorageSlot,
) -> Option<usize> {
    let wanted = Some(backing);
    let numeric = handler.backing(host, backing.slot);
    if numeric == wanted {
        return Some(backing.slot);
    }
    (0..handler.size(host))
        .find(|&index| handler.backing(host, index) == wanted)
        .or_else(|| numeric.is_none().then_some(backing.slot))
}

/// `forInfiniteMaterials` while `player` has infinite materials, reaching `inner`: an extract
/// gives what `inner` holds without taking it; an insert is taken whole, and one of it goes to
/// the player only if their inventory has none (`ItemUtils.createFilledResult`). It goes in as
/// an insert at their slot 0 puts it, which `Inventory.add` places for an item they don't
/// have: the first empty slot, else dropped at the root commit.
fn infinite_moved(
    host: &mut dyn ServerHost,
    tx: &Transaction,
    player: u128,
    inner: &ItemPlace,
    resource: &ItemResource,
    amount: u32,
    insert: bool,
) -> u32 {
    if !insert {
        return inner
            .stack(host)
            .filter(|held| resource.matches(held))
            .map_or(0, |held| amount.min(held.count()));
    }
    let had = host
        .player(player)
        .and_then(|player| player.inventory(host))
        .is_some_and(|items| items.iter().any(|held| resource.matches(held)));
    if !had {
        ItemPlace::PlayerSlot { player, slot: 0 }.insert(host, tx, resource, 1);
    }
    amount
}

/// Runs `f` with each item `place` is inside alone in its place, the outermost first
/// ([`one_of`] at every level): the writes `f` makes through them, however many, all reach the
/// same one, which alone changes.
fn alone(
    place: &ItemPlace,
    host: &mut dyn ServerHost,
    tx: &Transaction,
    f: &mut dyn FnMut(&mut dyn ServerHost, &Transaction) -> Result<u32, ()>,
) -> Result<u32, ()> {
    match place {
        ItemPlace::Nested { parent, .. } => alone(parent, host, tx, &mut |host, tx| {
            one_of(parent, host, tx, &mut *f)
        }),
        _ => f(host, tx),
    }
}

/// Runs `f` on one item of the stack at `parent` (NeoForge's `oneByOne`): from a stack of more,
/// the others are taken out first and put back after, and if `f` changed the one, it goes where
/// an exchange puts it. All written in place in `tx`, so an abort puts every level back.
fn one_of(
    parent: &ItemPlace,
    host: &mut dyn ServerHost,
    tx: &Transaction,
    f: impl FnOnce(&mut dyn ServerHost, &Transaction) -> Result<u32, ()>,
) -> Result<u32, ()> {
    let held = parent.stack(host).ok_or(())?;
    let others = held.count() - 1;
    if others == 0 {
        return f(host, tx);
    }
    let resource = ItemResource::of(&held);
    let all = |moved: u32, asked: u32| (moved == asked).then_some(()).ok_or(());
    all(parent.extract(host, tx, &resource, others), others)?;
    let moved = f(host, tx)?;
    let changed = parent.resource(host).filter(|now| *now != resource);
    if let Some(changed) = &changed {
        all(parent.extract(host, tx, changed, 1), 1)?;
    }
    all(parent.insert(host, tx, &resource, others), others)?;
    if let Some(changed) = &changed {
        all(parent.insert(host, tx, changed, 1), 1)?;
    }
    Ok(moved)
}

impl ItemPlace {
    /// `key`'s handler for the item here (`ItemAccess.getCapability`): the first provider to
    /// answer, of those mods registered for its item `before_game`, the game's own, and the
    /// mods' others, each in registration order. Where none answers an energy key, its 32-bit
    /// or 64-bit twin's answer, adapted ([`ITEM_ENERGY_LONG`](crate::ITEM_ENERGY_LONG)). Disabled
    /// mods' providers are skipped until their mod is re-enabled.
    pub fn capability<T: ?Sized + 'static>(
        &self,
        host: &mut dyn ServerHost,
        key: &ItemCapabilityKey<T>,
    ) -> Option<Capability<T>> {
        let stack = self.stack(host)?;
        let mut game = None;
        let table = host.capability_providers();
        let provided = table.provided(crate::ProvidedBy::Item, key.name);
        crate::answered(
            crate::ask_providers(
                host,
                |index| {
                    provided
                        .then(|| table.item_provider(key.name, stack.item(), index))
                        .flatten()
                },
                |provider| provider.get::<T>(key.crossing.as_ref()),
                |provider, host| provider.provide(host, self),
                |host| {
                    game = key.default.and_then(|default| default(host, self, &stack));
                    game.is_some()
                },
            ),
            game,
        )
        .or_else(|| key.fallback.and_then(|fallback| fallback(host, self)))
    }
}

#[cfg(test)]
#[path = "item_place_wrapper_tests.rs"]
mod wrapper_tests;

#[cfg(all(test, feature = "testing"))]
mod edit_in_place_tests {
    use super::*;
    use crate::prelude::ItemsHost;
    use crate::testing::FakeHost;

    #[test]
    fn item_place_edit_updates_held_stack_in_place_and_rolls_back_on_abort() {
        let mut host = FakeHost::new();
        let sword_id = crate::Identifier::parse("minecraft:diamond_sword").unwrap();
        host.registries.resolve_items([sword_id.clone()]).unwrap();
        let sword = ItemStack::new(host.item_key(&sword_id).unwrap(), 1).unwrap();
        let player = host.join(42, 1);
        player.slots.insert(0, sword.clone());
        let hand = ItemPlace::PlayerHand {
            player: 42,
            hand: Hand::Main,
        };
        let mut damaged = sword.clone();
        damaged.set_damage(10);

        // Aborting the transaction rolls back the in-place edit.
        let aborted: Result<(), ()> = host.transaction(|host, tx| {
            assert!(hand.edit(host, tx, |stack| {
                stack.set_damage(10);
            }));
            assert_eq!(hand.stack(host), Some(damaged.clone()));
            Err(())
        });
        assert_eq!(aborted, Err(()));
        assert_eq!(hand.stack(&mut host), Some(sword.clone()));

        // Committing keeps the edited component in place.
        let committed: Result<(), ()> = host.transaction(|host, tx| {
            assert!(hand.edit(host, tx, |stack| {
                stack.set_damage(10);
            }));
            Ok(())
        });
        assert_eq!(committed, Ok(()));
        assert_eq!(hand.stack(&mut host), Some(damaged));
    }
}
