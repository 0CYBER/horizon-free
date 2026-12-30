use super::*;
use crate::prelude::ItemsHost;
use crate::testing::FakeHost;
use crate::{HostTransaction, Identifier, Tag};

const STEVE: u128 = 7;

/// A host with Steve online and `ids` registered, each stacking to its count, and their
/// resources.
fn host_with(items: &[(&str, i32)]) -> (FakeHost, Vec<ItemResource>) {
    let mut host = FakeHost::new();
    host.join(STEVE, 1);
    let ids: Vec<_> = items
        .iter()
        .map(|(id, _)| Identifier::parse(id).unwrap())
        .collect();
    host.registries.resolve_items(ids.clone()).unwrap();
    for (id, stack) in items {
        host.registries
            .item_component(id, "minecraft:max_stack_size", Tag::Int(*stack));
    }
    let resources = ids
        .iter()
        .map(|id| ItemResource::of(&ItemStack::new(host.item_key(id).unwrap(), 1).unwrap()))
        .collect();
    (host, resources)
}

fn infinite_hand() -> ItemPlace {
    ItemPlace::InfiniteMaterials {
        player: STEVE,
        inner: Box::new(ItemPlace::PlayerHand {
            player: STEVE,
            hand: Hand::Main,
        }),
    }
}

/// `place.insert` of `amount` in a transaction that commits.
fn insert(host: &mut FakeHost, place: &ItemPlace, resource: &ItemResource, amount: u32) -> u32 {
    let host: &mut dyn ServerHost = host;
    host.transaction(|host, tx| Ok::<_, ()>(place.insert(host, tx, resource, amount)))
        .unwrap()
}

fn extract(host: &mut FakeHost, place: &ItemPlace, resource: &ItemResource, amount: u32) -> u32 {
    let host: &mut dyn ServerHost = host;
    host.transaction(|host, tx| Ok::<_, ()>(place.extract(host, tx, resource, amount)))
        .unwrap()
}

/// What Steve holds, by slot and count.
fn slots(host: &FakeHost) -> Vec<(i32, u32)> {
    let steve = host.players.get(STEVE).unwrap();
    steve
        .slots
        .iter()
        .map(|(&slot, s)| (slot, s.count()))
        .collect()
}

/// What the game gave Steve beyond his slots, as `Player.drop` would when the inventory is full.
fn given(host: &FakeHost) -> Vec<u32> {
    let steve = host.players.get(STEVE).unwrap();
    steve.given.iter().map(ItemStack::count).collect()
}

#[test]
fn infinite_materials_drops_the_one_when_the_inventory_is_full() {
    let (mut host, r) = host_with(&[("minecraft:water_bucket", 1), ("minecraft:dirt", 64)]);
    let (bucket, dirt) = (&r[0], &r[1]);
    let steve = host.players.get_mut(STEVE).unwrap();
    steve.infinite_materials = true;
    for slot in 0..36 {
        steve.slots.insert(slot, dirt.to_stack(64).unwrap());
    }
    // Taken whole; the one he has none of goes to the game's give-or-drop, not lost.
    assert_eq!(insert(&mut host, &infinite_hand(), bucket, 3), 3);
    assert_eq!(given(&host), [1]);
    assert_eq!(slots(&host).len(), 36);
    // Now he has one: nothing more is given.
    host.players
        .get_mut(STEVE)
        .unwrap()
        .slots
        .insert(5, bucket.to_stack(1).unwrap());
    assert_eq!(insert(&mut host, &infinite_hand(), bucket, 1), 1);
    assert_eq!(given(&host), [1]);
}

#[test]
fn infinite_materials_puts_the_one_in_an_empty_slot_and_gives_without_taking() {
    let (mut host, r) = host_with(&[("minecraft:water_bucket", 1), ("minecraft:dirt", 64)]);
    let (bucket, dirt) = (&r[0], &r[1]);
    let steve = host.players.get_mut(STEVE).unwrap();
    steve.infinite_materials = true;
    steve.slots.insert(0, dirt.to_stack(10).unwrap());
    assert_eq!(insert(&mut host, &infinite_hand(), bucket, 1), 1);
    // Slot 0 holds dirt, so the bucket goes where the inventory has room; the fake records it
    // as given, as `Inventory.add` places it.
    assert_eq!(given(&host), [1]);
    // An extract gives what the hand holds without taking it.
    assert_eq!(extract(&mut host, &infinite_hand(), dirt, 64), 10);
    assert_eq!(slots(&host), [(0, 10)]);
}

#[test]
fn inserting_nothing_into_infinite_materials_mints_nothing() {
    let (mut host, r) = host_with(&[("minecraft:water_bucket", 1)]);
    let bucket = &r[0];
    host.players.get_mut(STEVE).unwrap().infinite_materials = true;
    assert_eq!(insert(&mut host, &infinite_hand(), bucket, 0), 0);
    assert!(slots(&host).is_empty());
    assert!(given(&host).is_empty());
}

#[test]
fn without_infinite_materials_it_is_the_place_inside() {
    let (mut host, r) = host_with(&[("minecraft:dirt", 64)]);
    let dirt = &r[0];
    host.players
        .get_mut(STEVE)
        .unwrap()
        .slots
        .insert(0, dirt.to_stack(10).unwrap());
    assert_eq!(extract(&mut host, &infinite_hand(), dirt, 4), 4);
    assert_eq!(slots(&host), [(0, 6)]);
}

#[test]
fn bound_armour_follows_creative_while_infinite_materials_follows_ability() {
    use crate::PREVENT_ARMOR_CHANGE;

    let setup = |creative: bool, infinite_materials: bool| {
        let (mut host, r) = host_with(&[("minecraft:iron_helmet", 1), ("minecraft:dirt", 64)]);
        host.resolve_entity_types().unwrap();
        host.registries
            .item_enchantment_effect("minecraft:iron_helmet", PREVENT_ARMOR_CHANGE.as_str());
        let (helmet, dirt) = (r[0].clone(), r[1].clone());
        let steve = host.players.get_mut(STEVE).unwrap();
        steve.creative = creative;
        steve.infinite_materials = infinite_materials;
        steve.slots.insert(103, helmet.to_stack(1).unwrap());
        steve.slots.insert(0, dirt.to_stack(10).unwrap());
        (host, helmet, dirt)
    };

    let extract_bound_helmet = |host: &mut FakeHost, helmet: &ItemResource| {
        let server: &mut dyn ServerHost = host;
        let items = server
            .player(STEVE)
            .unwrap()
            .entity()
            .capability(server, &ENTITY_ITEMS, ())
            .unwrap();
        server
            .transaction(|host, tx| Ok::<_, ()>(items.extract(host, tx, 39, helmet, 1)))
            .unwrap()
    };

    // Creative without infinite materials: bound armour comes off, hand still consumes.
    let (mut host, helmet, dirt) = setup(true, false);
    assert_eq!(extract_bound_helmet(&mut host, &helmet), 1);
    assert_eq!(extract(&mut host, &infinite_hand(), &dirt, 4), 4);
    assert_eq!(slots(&host), [(0, 6)]);

    // Non-creative with infinite materials: bound armour stays on, hand does not consume.
    let (mut host, helmet, dirt) = setup(false, true);
    assert_eq!(extract_bound_helmet(&mut host, &helmet), 0);
    assert_eq!(extract(&mut host, &infinite_hand(), &dirt, 4), 4);
    assert_eq!(slots(&host), [(0, 10), (103, 1)]);
}

#[test]
fn wrappers_nest_far_deeper_than_any_stack_would_recurse() {
    let (mut host, r) = host_with(&[("minecraft:dirt", 64)]);
    let dirt = &r[0];
    host.players
        .get_mut(STEVE)
        .unwrap()
        .slots
        .insert(3, dirt.to_stack(5).unwrap());
    let mut deep = ItemPlace::PlayerSlot {
        player: STEVE,
        slot: 3,
    };
    for depth in 0..100_000 {
        deep = match depth % 3 {
            0 => ItemPlace::Strict(Box::new(deep)),
            1 => ItemPlace::OneByOne(Box::new(deep)),
            _ => ItemPlace::InfiniteMaterials {
                player: STEVE,
                inner: Box::new(deep),
            },
        };
    }
    let server: &mut dyn ServerHost = &mut host;
    assert_eq!(deep.amount(server), 1);
    assert_eq!(extract(&mut host, &deep, dirt, 5), 1);
    assert_eq!(slots(&host), [(3, 4)]);
    let cloned = deep.clone();
    assert_eq!(cloned.amount(&mut host), 1);
    drop(cloned);
    drop(deep);
}

#[test]
fn the_wasm_boundary_refuses_wrappers_nested_past_its_depth() {
    // `Strict` `wrappers` deep around a player slot, as the wire writes it.
    let wrapped = |wrappers: usize| {
        let mut bytes = Vec::new();
        for _ in 0..wrappers {
            bytes.extend(11u32.to_le_bytes());
        }
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(STEVE.to_le_bytes());
        bytes.extend(3i32.to_le_bytes());
        crate::wire::Reader::decode::<ItemPlace>(&bytes)
    };
    // Each wrapper takes two of the wire's 32 levels, its box and the place inside.
    assert!(wrapped(15).is_ok());
    assert_eq!(wrapped(16), Err(crate::wire::WireError::Depth));
    assert_eq!(wrapped(100_000), Err(crate::wire::WireError::Depth));
}

#[test]
fn storage_slot_backing_resolves_custom_handlers_and_item_places() {
    use crate::prelude::StorageSlot;
    use crate::{
        Backend, BackendMut, BackendMutRef, BackendRef, BlockCapabilityProvider, BlockKey,
        BlockProviderOf, BlockSide, CapabilityProviders, Direction, Host, MenuRef, MenuSlotBacking,
        PlayerRef, ServerHost, WorldEpoch,
    };
    use std::sync::Arc;

    const MULTIBLOCK_ANCHOR: [i32; 3] = [10, 64, 10];
    const MULTIBLOCK_WING: [i32; 3] = [11, 64, 10];
    const DEFAULT_HANDLER_POS: [i32; 3] = [20, 64, 10];
    const HALF_FIRST: [i32; 3] = [30, 64, 10];
    const HALF_SECOND: [i32; 3] = [31, 64, 10];
    // The indices written in the two halves' handler, by insert or extract.
    static HALF_WRITES: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

    /// Both halves of a double chest in one handler: 27 slots of each.
    struct HalvesItems {
        level: LevelRef,
    }
    impl ResourceHandler<ItemResource> for HalvesItems {
        fn backing(&self, _host: &mut dyn ServerHost, index: usize) -> Option<StorageSlot> {
            let pos = [HALF_FIRST, HALF_SECOND][index / 27];
            Some(StorageSlot::new(self.level, pos, index % 27))
        }
        fn size(&self, _: &mut dyn ServerHost) -> usize {
            54
        }
        fn resource(&self, _: &mut dyn ServerHost, _: usize) -> Option<ItemResource> {
            None
        }
        fn amount(&self, _: &mut dyn ServerHost, _: usize) -> u32 {
            0
        }
        fn capacity(&self, _: &mut dyn ServerHost, _: usize, _: &ItemResource) -> u32 {
            64
        }
        fn insert(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            index: usize,
            _: &ItemResource,
            amount: u32,
        ) -> u32 {
            HALF_WRITES.lock().unwrap().push(index);
            amount
        }
        fn extract(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            index: usize,
            _: &ItemResource,
            amount: u32,
        ) -> u32 {
            HALF_WRITES.lock().unwrap().push(index);
            amount
        }
    }

    struct MultiblockItems {
        level: LevelRef,
        anchor: [i32; 3],
    }
    impl ResourceHandler<ItemResource> for MultiblockItems {
        fn backing(&self, _host: &mut dyn ServerHost, index: usize) -> Option<StorageSlot> {
            (index < 4).then_some(StorageSlot {
                level: self.level,
                pos: self.anchor,
                slot: index,
            })
        }
        fn size(&self, _: &mut dyn ServerHost) -> usize {
            4
        }
        fn resource(&self, _: &mut dyn ServerHost, _: usize) -> Option<ItemResource> {
            None
        }
        fn amount(&self, _: &mut dyn ServerHost, _: usize) -> u32 {
            0
        }
        fn capacity(&self, _: &mut dyn ServerHost, _: usize, _: &ItemResource) -> u32 {
            64
        }
        fn insert(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            _: usize,
            _: &ItemResource,
            _: u32,
        ) -> u32 {
            0
        }
        fn extract(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            _: usize,
            _: &ItemResource,
            _: u32,
        ) -> u32 {
            0
        }
    }

    struct PlainHandler;
    impl ResourceHandler<ItemResource> for PlainHandler {
        fn size(&self, _: &mut dyn ServerHost) -> usize {
            2
        }
        fn resource(&self, _: &mut dyn ServerHost, _: usize) -> Option<ItemResource> {
            None
        }
        fn amount(&self, _: &mut dyn ServerHost, _: usize) -> u32 {
            0
        }
        fn capacity(&self, _: &mut dyn ServerHost, _: usize, _: &ItemResource) -> u32 {
            64
        }
        fn insert(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            _: usize,
            _: &ItemResource,
            _: u32,
        ) -> u32 {
            0
        }
        fn extract(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            _: usize,
            _: &ItemResource,
            _: u32,
        ) -> u32 {
            0
        }
    }

    struct MultiProvider;
    impl BlockCapabilityProvider<dyn ResourceHandler<ItemResource>> for MultiProvider {
        fn provide(
            &self,
            _host: &mut dyn ServerHost,
            at: BlockSide,
        ) -> Option<Box<dyn ResourceHandler<ItemResource>>> {
            if at.pos == MULTIBLOCK_ANCHOR || at.pos == MULTIBLOCK_WING {
                Some(Box::new(MultiblockItems {
                    level: at.level,
                    anchor: MULTIBLOCK_ANCHOR,
                }))
            } else {
                None
            }
        }
    }

    struct PlainProvider;
    impl BlockCapabilityProvider<dyn ResourceHandler<ItemResource>> for PlainProvider {
        fn provide(
            &self,
            _host: &mut dyn ServerHost,
            at: BlockSide,
        ) -> Option<Box<dyn ResourceHandler<ItemResource>>> {
            (at.pos == DEFAULT_HANDLER_POS).then(|| Box::new(PlainHandler) as _)
        }
    }

    const MULTI_BLOCK: BlockKey = BlockKey(1);
    const PLAIN_BLOCK: BlockKey = BlockKey(2);
    const HALF_BLOCK: BlockKey = BlockKey(3);

    /// Exposes only the second half's first slot, from either half.
    struct HalfProvider;
    impl BlockCapabilityProvider<dyn ResourceHandler<ItemResource>> for HalfProvider {
        fn provide(
            &self,
            _host: &mut dyn ServerHost,
            at: BlockSide,
        ) -> Option<Box<dyn ResourceHandler<ItemResource>>> {
            let halves = HalvesItems { level: at.level };
            Some(Box::new(crate::SingleIndex::new(halves, 27)))
        }
    }

    struct TestProviders;

    impl crate::parts::CapabilitiesCapabilityProviders for TestProviders {
        fn provided(&self, by: crate::ProvidedBy, name: &str) -> bool {
            matches!(by, crate::ProvidedBy::Block) && name == ITEMS.name
        }
        fn block_capability_names(&self) -> Vec<String> {
            vec![ITEMS.name.to_owned()]
        }
        fn block_capability_proxyable(&self, _: &str) -> bool {
            false
        }
        fn block_capability_proxyable_names(&self) -> Vec<String> {
            Vec::new()
        }
        fn mods_switched(&self) -> u64 {
            0
        }
    }

    impl crate::parts::BlocksCapabilityProviders for TestProviders {
        fn block_provider(
            &self,
            name: &str,
            _: Option<crate::BlockEntityTypeKey>,
            block: Option<BlockKey>,
            index: &mut u32,
        ) -> Option<(BlockProviderOf, &'static str, bool)> {
            if name != ITEMS.name || *index > 0 {
                return None;
            }
            *index += 1;
            if block == Some(MULTI_BLOCK) {
                Some((
                    BlockProviderOf::ResourceHandlerItemResource(Arc::new(MultiProvider)),
                    "testmod",
                    false,
                ))
            } else if block == Some(PLAIN_BLOCK) {
                Some((
                    BlockProviderOf::ResourceHandlerItemResource(Arc::new(PlainProvider)),
                    "testmod",
                    false,
                ))
            } else if block == Some(HALF_BLOCK) {
                Some((
                    BlockProviderOf::ResourceHandlerItemResource(Arc::new(HalfProvider)),
                    "testmod",
                    false,
                ))
            } else {
                None
            }
        }
    }

    impl crate::parts::ItemsCapabilityProviders for TestProviders {
        fn item_provider(
            &self,
            _: &str,
            _: crate::ItemKey,
            _: &mut u32,
        ) -> Option<(crate::ItemProviderOf, &'static str, bool)> {
            None
        }
        fn place_provider(&self, _: &str) -> Option<(Arc<dyn PlaceProvider>, &'static str)> {
            None
        }
    }

    impl crate::parts::EntitiesCapabilityProviders for TestProviders {
        fn entity_provider(
            &self,
            _: &str,
            _: &str,
            _: &mut u32,
        ) -> Option<(crate::EntityProviderOf, &'static str, bool)> {
            None
        }
    }

    impl crate::parts::DefaultCapabilitiesCapabilityProviders for TestProviders {
        fn block_container(&self, _: &str) -> Option<crate::ModContainer> {
            None
        }
        fn block_fluids(&self, _: &str) -> Option<crate::ModFluidTanks> {
            None
        }
        fn block_energy(&self, _: &str) -> Option<crate::ModEnergyBuffer> {
            None
        }
        fn block_container_keeps_contents(&self, _: &str) -> bool {
            false
        }
        fn block_container_facing(&self, _: &str) -> Option<String> {
            None
        }
        fn block_energy_facing(&self, _: &str) -> Option<String> {
            None
        }
        fn item_container_provider(
            &self,
            _: &str,
            _: &mut u32,
        ) -> Option<Arc<dyn crate::ItemContainerProvider>> {
            None
        }
    }

    impl CapabilityProviders for TestProviders {}

    struct BackingHost {
        level: LevelRef,
        menu: MenuRef,
        // Only its transactions are used.
        transactions: FakeHost,
    }

    impl crate::prelude::LevelsBackend for BackingHost {
        fn level_in_place(&self, level: LevelRef) -> bool {
            level == self.level
        }
        fn level_block(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockKey> {
            if level != self.level {
                return None;
            }
            if pos == MULTIBLOCK_ANCHOR || pos == MULTIBLOCK_WING {
                Some(MULTI_BLOCK)
            } else if pos == DEFAULT_HANDLER_POS {
                Some(PLAIN_BLOCK)
            } else if pos == HALF_FIRST || pos == HALF_SECOND {
                Some(HALF_BLOCK)
            } else {
                None
            }
        }
    }

    impl crate::prelude::MenusBackend for BackingHost {
        fn menu_slot_backing(&self, menu: MenuRef, slot: usize) -> Option<MenuSlotBacking> {
            if menu != self.menu {
                return None;
            }
            match slot {
                0 => Some(MenuSlotBacking::BlockEntity {
                    level: self.level,
                    pos: MULTIBLOCK_ANCHOR,
                    slot: 2,
                }),
                1 => Some(MenuSlotBacking::Player(0)),
                2 | 3 => Some(MenuSlotBacking::BlockEntity {
                    level: self.level,
                    pos: [HALF_FIRST, HALF_SECOND][slot - 2],
                    slot: 0,
                }),
                _ => None,
            }
        }
        fn menu_slot(&self, _: MenuRef, _: usize) -> Option<Option<ItemStack>> {
            Some(None)
        }
        fn menu_slot_holds(&self, _: MenuRef, _: usize, _: &ItemStack) -> Option<u32> {
            Some(64)
        }
        fn menu_slot_gives(&self, _: MenuRef, _: usize) -> Option<bool> {
            Some(true)
        }
    }

    impl crate::prelude::ItemsBackend for BackingHost {
        fn container_size(&self, _: BlockSide) -> Option<usize> {
            None
        }
    }

    impl crate::prelude::LevelsClientBackend for BackingHost {}
    impl crate::prelude::MenusClientBackend for BackingHost {}
    impl Backend for BackingHost {}
    impl BackendMut for BackingHost {}
    crate::impl_host_areas!(BackingHost);
    crate::impl_server_host_areas!(BackingHost, except(mod_state));
    impl crate::prelude::ModStateServerHost for BackingHost {
        fn transaction_open(&mut self) -> crate::TransactionSeal {
            self.transactions.transaction_open()
        }
        fn transaction_close(&mut self, seal: &crate::TransactionSeal, commit: bool) {
            self.transactions.transaction_close(seal, commit);
        }
    }
    crate::impl_backend_areas!(BackingHost, except(items, levels, menus));
    crate::impl_backend_mut_areas!(BackingHost);

    static PROVIDERS: TestProviders = TestProviders;

    impl Host for BackingHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            Some(BackendRef::of(self))
        }
        fn capability_providers(&self) -> &'static dyn CapabilityProviders {
            &PROVIDERS
        }
    }
    impl ServerHost for BackingHost {
        fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
            Some(BackendMutRef::of(self))
        }
    }

    let level = LevelRef::new(WorldEpoch::new(1), crate::DimensionKey::OVERWORLD);
    let menu = MenuRef {
        player: PlayerRef {
            entity: crate::EntityRef::new(WorldEpoch::new(1), 1),
            uuid: STEVE,
        },
        window: 1,
        generation: 1,
    };
    let mut host = BackingHost {
        level,
        menu,
        transactions: FakeHost::new(),
    };

    // Two blocks of a multiblock report identical backing slots.
    let anchor_cap = level
        .capability(&mut host, &ITEMS, MULTIBLOCK_ANCHOR, Some(Direction::North))
        .unwrap();
    let wing_cap = level
        .capability(&mut host, &ITEMS, MULTIBLOCK_WING, Some(Direction::South))
        .unwrap();
    let expected = StorageSlot {
        level,
        pos: MULTIBLOCK_ANCHOR,
        slot: 2,
    };
    assert_eq!(anchor_cap.backing(&mut host, 2), Some(expected));
    assert_eq!(wing_cap.backing(&mut host, 2), Some(expected));
    assert_ne!(
        anchor_cap.backing(&mut host, 1),
        anchor_cap.backing(&mut host, 2)
    );
    assert_eq!(anchor_cap.backing(&mut host, 9), None);

    // A handler that does not override `backing` reports `None`.
    let plain_cap = level
        .capability(&mut host, &ITEMS, DEFAULT_HANDLER_POS, None)
        .unwrap();
    assert_eq!(plain_cap.backing(&mut host, 0), None);

    // `ItemPlace::backing` for BlockEntity, Strict, OneByOne, MenuSlot, and non-block places.
    let anchor_place = ItemPlace::BlockEntity {
        level,
        pos: MULTIBLOCK_ANCHOR,
        side: Some(Direction::Up),
        slot: 2,
    };
    let wing_place = ItemPlace::BlockEntity {
        level,
        pos: MULTIBLOCK_WING,
        side: Some(Direction::Down),
        slot: 2,
    };
    assert_eq!(anchor_place.backing(&mut host), Some(expected));
    assert_eq!(wing_place.backing(&mut host), Some(expected));
    assert_eq!(
        ItemPlace::Strict(Box::new(wing_place.clone())).backing(&mut host),
        Some(expected)
    );
    assert_eq!(
        ItemPlace::OneByOne(Box::new(wing_place.clone())).backing(&mut host),
        Some(expected)
    );
    assert_eq!(
        ItemPlace::Strict(Box::new(ItemPlace::OneByOne(Box::new(wing_place.clone()))))
            .backing(&mut host),
        Some(expected)
    );
    assert_eq!(
        ItemPlace::MenuSlot { menu, slot: 0 }.backing(&mut host),
        Some(expected)
    );
    assert_eq!(
        ItemPlace::MenuSlot { menu, slot: 1 }.backing(&mut host),
        None
    );
    assert_eq!(
        ItemPlace::MenuSlot { menu, slot: 9 }.backing(&mut host),
        None
    );
    assert_eq!(
        ItemPlace::InfiniteMaterials {
            player: STEVE,
            inner: Box::new(anchor_place),
        }
        .backing(&mut host),
        None
    );
    assert_eq!(
        ItemPlace::PlayerSlot {
            player: STEVE,
            slot: 0,
        }
        .backing(&mut host),
        None
    );
    assert_eq!(
        ItemPlace::PlayerHand {
            player: STEVE,
            hand: Hand::Main,
        }
        .backing(&mut host),
        None
    );
    assert_eq!(ItemPlace::Scratch(1).backing(&mut host), None);

    // Only the second half's first slot is exposed: the first half's slot 0 has the same
    // number there, and writing it would change the second half's.
    let (_, resources) = host_with(&[("minecraft:dirt", 64)]);
    let moved = |host: &mut BackingHost, slot, insert| {
        let place = ItemPlace::MenuSlot { menu, slot };
        let host: &mut dyn ServerHost = host;
        host.transaction(|host, tx| {
            Ok::<_, ()>(match insert {
                true => place.insert(host, tx, &resources[0], 4),
                false => place.extract(host, tx, &resources[0], 4),
            })
        })
        .unwrap()
    };
    for insert in [true, false] {
        assert_eq!(moved(&mut host, 2, insert), 0);
    }
    assert_eq!(*HALF_WRITES.lock().unwrap(), [] as [usize; 0]);
    for insert in [true, false] {
        assert_eq!(moved(&mut host, 3, insert), 4);
    }
    assert_eq!(*HALF_WRITES.lock().unwrap(), [27, 27]);
}
