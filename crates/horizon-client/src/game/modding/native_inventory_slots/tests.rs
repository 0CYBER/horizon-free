use super::super::native_entity_refs::tests::{with_client_game, with_game as with_base_game};
use super::super::native_item_places::tests::{guest, open_to_lan};
use super::*;
use horizon_client::containers::BlockEntity;
use horizon_client::{
    hud::{HudAtlas, HudBatch, Rect},
    items::ItemStack,
    lan::{Out, PlayerSender},
};
use horizon_core::nbt::Tag;
use horizon_protocol::{
    buf::Reader,
    connection::ConnReader,
    packets::{
        Empty,
        custom_payload::CustomPayload,
        play::{self, Clientbound as C, Serverbound as S},
    },
};
use mod_api::{
    Hooks, Host, InventorySlot, InventorySlotDefinition, ItemPlace, MenuSlotPlace, ModEntry,
    PlaceProvider, PlayerRef, Registrar, RegistrationContext, ServerHost, Transaction,
};
use std::{
    cell::Cell,
    sync::{Arc, mpsc},
};

mod safety;

#[test]
fn resolve_gui_sprite_handles_mod_and_vanilla_gui_paths() {
    let mut atlas = HudAtlas::boot();
    let rect = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w: 16,
        h: 16,
    };
    atlas
        .sprites
        .insert("packs:gui/sprites/slot/backpack".into(), rect);
    atlas
        .sprites
        .insert("gui/sprites/container/slot/shield".into(), rect);
    atlas.sprites.insert("packs:runtime_icon".into(), rect);

    assert_eq!(
        resolve_gui_sprite(&atlas, "packs:slot/backpack").as_deref(),
        Some("packs:gui/sprites/slot/backpack")
    );
    assert_eq!(
        resolve_gui_sprite(&atlas, "packs:gui/sprites/slot/backpack").as_deref(),
        Some("packs:gui/sprites/slot/backpack")
    );
    assert_eq!(
        resolve_gui_sprite(&atlas, "minecraft:container/slot/shield").as_deref(),
        Some("gui/sprites/container/slot/shield")
    );
    assert_eq!(
        resolve_gui_sprite(&atlas, "packs:runtime_icon").as_deref(),
        Some("packs:runtime_icon")
    );
    assert_eq!(resolve_gui_sprite(&atlas, "packs:missing"), None);
}

const BACK_PROVIDER: &str = "inv_slot_fixture:back";
const REDIRECT_PROVIDER: &str = "inv_slot_fixture:redirect";
const OWN_PROVIDER: &str = "inv_slot_fixture:own";
const LEAK_PROVIDER: &str = "inv_slot_fixture:leak";

thread_local! {
    static DYNAMIC_OPEN: Cell<bool> = const { Cell::new(false) };
    static DYNAMIC_KEY_OFFSET: Cell<u64> = const { Cell::new(0) };
    static OWN_OPEN: Cell<bool> = const { Cell::new(false) };
    static WRONG_BACKING: Cell<bool> = const { Cell::new(false) };
    static LEAK_OPEN: Cell<bool> = const { Cell::new(false) };
}

/// Per-player journaled back-slot storage in player slot 20 (distinct from redirect's slot 21)
/// clamped to 1 item per stack so transactions roll back cleanly without global fixture state.
struct BackProvider;
impl BackProvider {
    fn slot(key: u64) -> ItemPlace {
        ItemPlace::PlayerSlot {
            player: key as u128,
            slot: 20,
        }
    }
}
impl PlaceProvider for BackProvider {
    fn stack(&self, host: &mut dyn ServerHost, key: u64) -> Option<mod_api::ItemStack> {
        Self::slot(key).stack(host)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        key: u64,
        resource: &mod_api::ItemResource,
        amount: u32,
    ) -> u32 {
        let place = Self::slot(key);
        let have = place.amount(host);
        let room = 1u32.saturating_sub(have);
        let want = amount.min(room);
        if want == 0 {
            return 0;
        }
        place.insert(host, tx, resource, want)
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        key: u64,
        resource: &mod_api::ItemResource,
        amount: u32,
    ) -> u32 {
        Self::slot(key).extract(host, tx, resource, amount)
    }
}

/// World block-entity backing at `[0, 64, 0]` (outside `PlayerSlot`) so tests exercise direct
/// `ItemPlace::Mod` writes and transaction rollback without reaching the player-slot notice arm.
struct OwnBackProvider;
impl OwnBackProvider {
    fn place(host: &mut dyn ServerHost, key: u64) -> Option<ItemPlace> {
        let level = host.player(key as u128)?.level(host)?;
        Some(ItemPlace::BlockEntity {
            level,
            pos: [0, 64, 0],
            side: None,
            slot: 0,
        })
    }
}
impl PlaceProvider for OwnBackProvider {
    fn stack(&self, host: &mut dyn ServerHost, key: u64) -> Option<mod_api::ItemStack> {
        Self::place(host, key)?.stack(host)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        key: u64,
        resource: &mod_api::ItemResource,
        amount: u32,
    ) -> u32 {
        let Some(place) = Self::place(host, key) else {
            return 0;
        };
        let room = 1u32.saturating_sub(place.amount(host));
        let want = amount.min(room);
        if want == 0 {
            return 0;
        }
        place.insert(host, tx, resource, want)
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        key: u64,
        resource: &mod_api::ItemResource,
        amount: u32,
    ) -> u32 {
        Self::place(host, key).map_or(0, |place| place.extract(host, tx, resource, amount))
    }
}

/// Simulates neo-style `ItemAccess.insert` redirecting overflow into player slot 0,
/// backed by journaled player storage (slot 21) so transaction rollback restores both.
struct RedirectProvider;
impl RedirectProvider {
    fn slot(key: u64) -> ItemPlace {
        ItemPlace::PlayerSlot {
            player: key as u128,
            slot: 21,
        }
    }
}
impl PlaceProvider for RedirectProvider {
    fn stack(&self, host: &mut dyn ServerHost, key: u64) -> Option<mod_api::ItemStack> {
        Self::slot(key).stack(host)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        key: u64,
        resource: &mod_api::ItemResource,
        amount: u32,
    ) -> u32 {
        let place = Self::slot(key);
        let mut went = 0;
        if place.stack(host).is_none() && amount > 0 {
            went = place.insert(host, tx, resource, 1);
        }
        let overflow = amount - went;
        if overflow > 0 {
            let inv_slot = ItemPlace::PlayerSlot {
                player: key as u128,
                slot: 0,
            };
            went += inv_slot.insert(host, tx, resource, overflow);
        }
        went
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        key: u64,
        resource: &mod_api::ItemResource,
        amount: u32,
    ) -> u32 {
        Self::slot(key).extract(host, tx, resource, amount)
    }
}

/// Writes into player slot 22, outside its own view (slot 23), and reports nothing inserted.
struct LeakProvider;
impl LeakProvider {
    fn slot(key: u64, slot: i32) -> ItemPlace {
        ItemPlace::PlayerSlot {
            player: key as u128,
            slot,
        }
    }
}
impl PlaceProvider for LeakProvider {
    fn stack(&self, host: &mut dyn ServerHost, key: u64) -> Option<mod_api::ItemStack> {
        Self::slot(key, 23).stack(host)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        key: u64,
        resource: &mod_api::ItemResource,
        _: u32,
    ) -> u32 {
        Self::slot(key, 22).insert(host, tx, resource, 1);
        0
    }
    fn extract(
        &self,
        _: &mut dyn ServerHost,
        _: &Transaction,
        _: u64,
        _: &mod_api::ItemResource,
        _: u32,
    ) -> u32 {
        0
    }
}

struct LeakSlot;
impl InventorySlot for LeakSlot {
    fn place(&self, _: &mut dyn ServerHost, player: PlayerRef) -> Option<(&'static str, u64)> {
        LEAK_OPEN
            .get()
            .then_some((LEAK_PROVIDER, player.uuid() as u64))
    }
    fn may_place(&self, _: &dyn Host, _: PlayerRef, _: &mod_api::ItemStack) -> bool {
        true
    }
}

struct BackSlot;
impl InventorySlot for BackSlot {
    fn place(&self, _: &mut dyn ServerHost, player: PlayerRef) -> Option<(&'static str, u64)> {
        // Unavailable for player UUID 456; resolved per-player for others.
        (player.uuid() != 456).then_some((BACK_PROVIDER, player.uuid() as u64))
    }
    fn provenance_place(&self, _: &mut dyn ServerHost, player: PlayerRef) -> Option<ItemPlace> {
        if WRONG_BACKING.get() {
            Some(RedirectProvider::slot(player.uuid() as u64))
        } else {
            Some(BackProvider::slot(player.uuid() as u64))
        }
    }
    fn may_place(&self, host: &dyn Host, _: PlayerRef, stack: &mod_api::ItemStack) -> bool {
        stack.item().id(host) == "minecraft:shulker_box"
    }
}

struct RedirectSlot;
impl InventorySlot for RedirectSlot {
    fn place(&self, _: &mut dyn ServerHost, player: PlayerRef) -> Option<(&'static str, u64)> {
        Some((REDIRECT_PROVIDER, player.uuid() as u64))
    }
    fn provenance_place(&self, _: &mut dyn ServerHost, player: PlayerRef) -> Option<ItemPlace> {
        Some(RedirectProvider::slot(player.uuid() as u64))
    }
    fn may_place(&self, host: &dyn Host, _: PlayerRef, stack: &mod_api::ItemStack) -> bool {
        stack.item().id(host) == "minecraft:stone"
    }
}

struct DynamicSlot;
impl InventorySlot for DynamicSlot {
    fn place(&self, _: &mut dyn ServerHost, player: PlayerRef) -> Option<(&'static str, u64)> {
        DYNAMIC_OPEN.get().then_some((
            if DYNAMIC_KEY_OFFSET.get() == 0 {
                BACK_PROVIDER
            } else {
                REDIRECT_PROVIDER
            },
            player.uuid() as u64,
        ))
    }
    fn may_place(&self, _: &dyn Host, _: PlayerRef, _: &mod_api::ItemStack) -> bool {
        true
    }
}

struct OwnSlot;
impl InventorySlot for OwnSlot {
    fn provenance_place(&self, host: &mut dyn ServerHost, player: PlayerRef) -> Option<ItemPlace> {
        OwnBackProvider::place(host, player.uuid() as u64)
    }
    fn place(&self, _: &mut dyn ServerHost, player: PlayerRef) -> Option<(&'static str, u64)> {
        OWN_OPEN
            .get()
            .then_some((OWN_PROVIDER, player.uuid() as u64))
    }
    fn may_place(&self, host: &dyn Host, _: PlayerRef, stack: &mod_api::ItemStack) -> bool {
        stack.item().id(host) == "minecraft:shulker_box"
    }
}

struct InventoryMod;
#[mod_api::__subscriptions]
impl Hooks for InventoryMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let shulker = r.item_key("minecraft:shulker_box");
        r.item_container(&shulker, |_: &dyn Host| Some(27));
        r.place_provider(BACK_PROVIDER, Arc::new(BackProvider));
        r.place_provider(REDIRECT_PROVIDER, Arc::new(RedirectProvider));
        r.place_provider(OWN_PROVIDER, Arc::new(OwnBackProvider));
        r.place_provider(LEAK_PROVIDER, Arc::new(LeakProvider));
        r.inventory_slot(
            "inv_slot_fixture:leak",
            InventorySlotDefinition::new(Arc::new(LeakSlot)).with_position([77, 8]),
        )
        .unwrap();
        r.inventory_slot(
            "inv_slot_fixture:back",
            InventorySlotDefinition::new(Arc::new(BackSlot))
                .with_position([77, 44])
                .with_empty_sprite("inv_slot_fixture:slot/backpack"),
        )
        .unwrap();
        r.inventory_slot(
            "inv_slot_fixture:redirect",
            InventorySlotDefinition::new(Arc::new(RedirectSlot)).with_position([-20, 8]),
        )
        .unwrap();
        r.inventory_slot(
            "inv_slot_fixture:dynamic",
            InventorySlotDefinition::new(Arc::new(DynamicSlot)).with_position([-20, 26]),
        )
        .unwrap();
        r.inventory_slot(
            "inv_slot_fixture:own",
            InventorySlotDefinition::new(Arc::new(OwnSlot)).with_position([77, 26]),
        )
        .unwrap();
    }
}

fn with_inv_mod(test: impl FnOnce(&mut Game<'_>)) {
    DYNAMIC_OPEN.set(false);
    DYNAMIC_KEY_OFFSET.set(0);
    OWN_OPEN.set(false);
    WRONG_BACKING.set(false);
    LEAK_OPEN.set(false);
    let mods: mod_api::Mods =
        vec![ModEntry::new("inv_slot_fixture", Box::new(InventoryMod))].into();
    mod_platform::testing::with_mods(mods, || with_base_game(test));
}

fn sent_packets(rx: &mpsc::Receiver<Out>) -> Vec<C> {
    rx.try_iter()
        .flat_map(|out| match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            _ => Vec::new(),
        })
        .map(|body| {
            let mut reader = Reader::new(&body);
            let id = reader.varint().unwrap();
            C::decode(id, reader.rest()).unwrap()
        })
        .collect()
}

fn last_snapshot(packets: &[C]) -> Option<menu_extra_inventory::Snapshot> {
    packets.iter().rev().find_map(|p| match p {
        C::CustomPayload(cp)
            if cp.channel == menu_extra::CHANNEL && cp.data.first() == Some(&0) =>
        {
            Some(menu_extra_inventory::decode_snapshot(&cp.data).unwrap())
        }
        _ => None,
    })
}

#[test]
#[ignore = "daily"]
fn server_syncs_per_player_slots_enforces_accept_rule_and_blocks_provider_redirect() {
    with_inv_mod(|game| {
        open_to_lan(game);
        let (tx1, rx1) = mpsc::channel();
        let mut p1 = guest(1);
        p1.sender = PlayerSender::new(tx1, Arc::default());
        p1.sender.menu_extra_rev = 2;

        let (tx2, rx2) = mpsc::channel();
        let mut p2 = guest(2);
        p2.uuid = 456;
        p2.name = "Guest2".into();
        p2.sender = PlayerSender::new(tx2, Arc::default());
        p2.sender.menu_extra_rev = 2;

        let (tx_old, rx_old) = mpsc::channel();
        let mut p_old = guest(3);
        p_old.uuid = 789;
        p_old.name = "Old".into();
        p_old.sender = PlayerSender::new(tx_old, Arc::default());
        p_old.sender.menu_extra_rev = 1;

        {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.guests.push(p1);
            hub.guests.push(p2);
            hub.guests.push(p_old);
        }

        game.sync_guest_inventory_extra_slots(1, true);
        game.sync_guest_inventory_extra_slots(2, true);
        game.sync_guest_inventory_extra_slots(3, true);

        let snap1 = last_snapshot(&sent_packets(&rx1)).expect("rev 2 guest 1 gets snapshot");
        assert_eq!(snap1.slots.len(), 2);
        assert_eq!(snap1.slots[0].id, "inv_slot_fixture:back");
        assert_eq!((snap1.slots[0].x, snap1.slots[0].y), (77, 44));
        assert_eq!(snap1.slots[1].id, "inv_slot_fixture:redirect");

        // Player 2 (UUID 456) has back slot hidden because `place` returns None.
        let snap2 = last_snapshot(&sent_packets(&rx2)).expect("rev 2 guest 2 gets snapshot");
        assert_eq!(snap2.slots.len(), 1);
        assert_eq!(snap2.slots[0].id, "inv_slot_fixture:redirect");

        // Older client (rev 1) never gets inventory extension packets.
        assert!(last_snapshot(&sent_packets(&rx_old)).is_none());

        // 1. Accept rule refuses dirt in back slot.
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.carried = Some(ItemStack::new("minecraft:dirt", 1));
        });
        let pickup_back = menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
            generation: 0,
            id: "inv_slot_fixture:back".into(),
            right: false,
        })
        .unwrap();
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: pickup_back.clone(),
            }),
        );
        assert!(game.lan.as_ref().unwrap().hub.guest(1).unwrap().inventory[20].is_none());
        assert_eq!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(1)
                .unwrap()
                .carried
                .as_ref()
                .map(|s| &*s.item),
            Some("minecraft:dirt")
        );

        // 2. Custom-named shulker box is accepted, placed in back slot, cursor cleared,
        // inventory state reconciled via ContainerSetContent, and snapshot synced.
        let mut pack = ItemStack::new("minecraft:shulker_box", 1);
        pack.data_mut().custom_name = Some(Tag::String("Traveler Pack".into()));
        pack.tidy();
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.carried = Some(pack.clone());
        });
        let _ = sent_packets(&rx1);
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: pickup_back.clone(),
            }),
        );
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guest(1).unwrap().inventory[20]
                .as_ref()
                .map(|s| s.count),
            Some(1)
        );
        assert!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(1)
                .unwrap()
                .carried
                .is_none()
        );
        let pkts = sent_packets(&rx1);
        assert!(pkts.iter().any(
            |p| matches!(p, C::ContainerSetContent(c) if c.container == 0 && c.carried.is_none())
        ));
        let snap_after = last_snapshot(&pkts).expect("updated snapshot after place");
        assert!(snap_after.slots[0].stack.is_some());

        // 2b. Refused swap with a component-bearing stack keeps the named shulker box intact.
        let mut refused_dirt = ItemStack::new("minecraft:dirt", 1);
        refused_dirt.data_mut().custom_name = Some(Tag::String("Denied".into()));
        refused_dirt.tidy();
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.carried = Some(refused_dirt);
        });
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: pickup_back.clone(),
            }),
        );
        let g1 = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(g1.inventory[20].as_ref(), Some(&pack));
        assert_eq!(
            g1.carried.as_ref().map(|s| &*s.item),
            Some("minecraft:dirt")
        );

        // 3. Redirecting provider: left-clicking with 5 stone puts only 1 in slot,
        // leaves 4 on cursor, and redirects 0 into player inventory slot 0.
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.carried = Some(ItemStack::new("minecraft:stone", 5));
            g.inventory[0] = None;
        });
        let pickup_redir = menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
            generation: 0,
            id: "inv_slot_fixture:redirect".into(),
            right: false,
        })
        .unwrap();
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: pickup_redir.clone(),
            }),
        );
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guest(1).unwrap().inventory[21]
                .as_ref()
                .map(|s| s.count),
            Some(1)
        );
        let g1 = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(g1.carried.as_ref().map(|s| s.count), Some(4));
        assert!(
            g1.inventory[0].is_none(),
            "overflow must not leak to inventory"
        );

        // 4. Right-click with empty cursor picks up the named shulker box from back slot.
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.carried = None;
        });
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 0,
                    id: "inv_slot_fixture:back".into(),
                    right: true,
                })
                .unwrap(),
            }),
        );
        assert!(game.lan.as_ref().unwrap().hub.guest(1).unwrap().inventory[20].is_none());
        assert_eq!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(1)
                .unwrap()
                .carried
                .as_ref(),
            Some(&pack)
        );

        // 5. Slot becoming `place -> None` after being displayed hides cleanly on next sync.
        DYNAMIC_OPEN.set(true);
        game.flush_inventory_extra_slots();
        let snap_with_dyn = last_snapshot(&sent_packets(&rx1)).expect("dynamic slot shown");
        assert!(
            snap_with_dyn
                .slots
                .iter()
                .any(|s| s.id == "inv_slot_fixture:dynamic")
        );
        // Both old and new bindings are writable. A stale click must move neither stack.
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.inventory[20] = Some(ItemStack::new("minecraft:dirt", 1));
            g.inventory[21] = Some(ItemStack::new("minecraft:stone", 1));
            g.carried = None;
        });
        DYNAMIC_KEY_OFFSET.set(1);
        game.flush_inventory_extra_slots();
        let changed = last_snapshot(&sent_packets(&rx1)).expect("changed binding is advertised");
        assert_ne!(changed.generation, snap_with_dyn.generation);
        let stale = menu_extra_inventory::Pickup {
            generation: snap_with_dyn.generation,
            id: "inv_slot_fixture:dynamic".into(),
            right: false,
        };
        let carried_before = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(1)
            .unwrap()
            .carried
            .clone();
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&stale).unwrap(),
            }),
        );
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guest(1).unwrap().carried,
            carried_before
        );
        {
            let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            assert_eq!(
                guest.inventory[20].as_ref().map(|s| &*s.item),
                Some("minecraft:dirt")
            );
            assert_eq!(
                guest.inventory[21].as_ref().map(|s| &*s.item),
                Some("minecraft:stone")
            );
        }
        let current = menu_extra_inventory::Pickup {
            generation: changed.generation,
            ..stale
        };
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&current).unwrap(),
            }),
        );
        let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert!(guest.inventory[21].is_none());
        assert_eq!(
            guest.carried.as_ref().map(|s| &*s.item),
            Some("minecraft:stone")
        );
        DYNAMIC_OPEN.set(false);
        game.flush_inventory_extra_slots();
        let snap_without_dyn =
            last_snapshot(&sent_packets(&rx1)).expect("dynamic slot hidden once None");
        assert!(
            !snap_without_dyn
                .slots
                .iter()
                .any(|s| s.id == "inv_slot_fixture:dynamic")
        );
        assert!(last_snapshot(&sent_packets(&rx_old)).is_none());
    });
}

/// Everything the client sent so far, ended by an ordered marker so absence needs no timeout.
fn sent_to_server(game: &Game<'_>, reader: &mut ConnReader) -> Vec<S> {
    game.send(S::ClientTickEnd(Empty));
    let mut packets = Vec::new();
    loop {
        let (id, body) = reader.recv().unwrap();
        match S::decode(id, &body).unwrap() {
            S::ClientTickEnd(_) => return packets,
            packet => packets.push(packet),
        }
    }
}

#[test]
#[ignore = "daily"]
fn client_shows_slots_only_in_survival_inventory_and_sends_menu_extra_pickup() {
    with_client_game(|game| {
        let (mut reader, mut writer) = crate::game::remote::tests::connect_menu_test(game);
        crate::game::remote::tests::spawn_menu_test(game);
        game.screen = crate::game::Screen::Inventory;

        // Without rev 2 or snapshot, inventory screen is strictly vanilla (46 slots).
        assert!(!game.shows_inventory_extra_slots());
        assert_eq!(game.slot_count(), 46);
        assert!(!game.slots().into_iter().any(Game::is_inventory_extra_slot));

        let rect = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 16,
            h: 16,
        };
        game.gui
            .atlas
            .sprites
            .insert("gui/sprites/container/slot".into(), rect);
        game.gui.atlas.sprites.insert(
            "inv_slot_fixture:gui/sprites/slot/backpack".into(),
            Rect {
                u0: 0.25,
                v0: 0.5,
                ..rect
            },
        );

        let mut vanilla_batch = HudBatch::scratch([854, 480]);
        game.draw_inventory(&mut vanilla_batch);
        let vanilla_verts = vanilla_batch.vertices.len();

        // Negotiate rev 2 and receive a snapshot with two slots (one inside, one outside).
        Arc::make_mut(&mut game.remote.as_mut().unwrap().registries).menu_extra_revision = 2;
        let stone = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:item")
            .unwrap()
            .id("minecraft:stone")
            .unwrap();
        let snapshot = menu_extra_inventory::Snapshot {
            generation: 0,
            slots: vec![
                menu_extra_inventory::Slot {
                    id: "inv_slot_fixture:back".into(),
                    x: 77,
                    y: 44,
                    empty_sprite: Some("inv_slot_fixture:slot/backpack".into()),
                    stack: None,
                },
                menu_extra_inventory::Slot {
                    id: "inv_slot_fixture:sidebar".into(),
                    x: -20,
                    y: 8,
                    empty_sprite: None,
                    stack: Some(horizon_protocol::item::Stack::new(stone, 1)),
                },
            ],
        };
        let bytes = menu_extra_inventory::encode_snapshot(&snapshot).unwrap();
        game.handle_packet(C::CustomPayload(CustomPayload {
            channel: menu_extra::CHANNEL.into(),
            data: bytes,
        }))
        .unwrap();

        assert!(game.shows_inventory_extra_slots());
        assert_eq!(game.slot_count(), 48);
        assert_eq!(game.slot_position(INVENTORY_EXTRA_SLOT_BASE), (77.0, 44.0));
        assert_eq!(
            game.slot_position(INVENTORY_EXTRA_SLOT_BASE + 1),
            (-20.0, 8.0)
        );
        assert_eq!(
            game.slot_view(INVENTORY_EXTRA_SLOT_BASE + 1)
                .as_ref()
                .map(|s| &*s.item),
            Some("minecraft:stone")
        );

        // Hit-testing & `clicked_outside` work even when a slot sits outside [0..176, 0..166].
        let mut extra_batch = HudBatch::scratch([854, 480]);
        let (ox, oy) = game.inventory_origin_unbuilt(&extra_batch);
        assert_eq!(
            game.slot_at(&extra_batch, ox - 20.0 + 8.0, oy + 8.0 + 8.0),
            Some(INVENTORY_EXTRA_SLOT_BASE + 1)
        );
        game.cursor = (ox - 20.0 + 8.0, oy + 8.0 + 8.0).into();
        assert!(!game.clicked_outside(&extra_batch));
        let hovered = game
            .slot_at(&extra_batch, game.cursor.input().0, game.cursor.input().1)
            .and_then(|slot| game.slot_view(slot));
        assert_eq!(hovered.as_ref().map(|s| &*s.item), Some("minecraft:stone"));

        // A visible extra slot overlapping a vanilla slot must receive the click.
        game.remote.as_mut().unwrap().inventory_extra_slots[0].x = 8;
        game.remote.as_mut().unwrap().inventory_extra_slots[0].y = 84;
        assert_eq!(
            game.slot_at(&extra_batch, ox + 16.0, oy + 92.0),
            Some(INVENTORY_EXTRA_SLOT_BASE)
        );

        // Drawing emits the extra slot frames & empty-slot sprite.
        game.draw_inventory(&mut extra_batch);
        assert!(extra_batch.vertices.len() > vanilla_verts);
        assert!(
            extra_batch
                .vertices
                .iter()
                .any(|v| v.uv == [0.25, 0.5] && v.pos == [ox + 8.0, oy + 84.0]),
            "the empty slot draws its configured sprite where the slot is"
        );

        // A right press during a left drag must not become what the left release matches.
        use horizon_client::container_screen::{Button, Target};
        let (back, sidebar) = (
            Some(INVENTORY_EXTRA_SLOT_BASE),
            Some(INVENTORY_EXTRA_SLOT_BASE + 1),
        );
        game.note_extra_press(back);
        game.inv_clicks
            .press(&Target::of(back, false), Button::Left, false, false, false);
        game.note_extra_press(sidebar);
        assert!(game.extra_release_refused(sidebar, false));
        game.inv_clicks.cancel_drag();
        // A vanilla drag still commits when the pointer ends over a mod slot.
        game.note_extra_press(Some(10));
        assert!(!game.extra_release_refused(back, true));
        game.note_extra_press(Some(10));
        assert!(game.extra_release_refused(back, false));

        // Clicking the mod slot sends `horizon:menu_extra` pickup, never a window-0 ContainerClick.
        reader
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        sent_to_server(game, &mut reader);
        assert!(game.remote_menu_ops(&[(
            Some(INVENTORY_EXTRA_SLOT_BASE),
            1,
            horizon_client::menu::Input::Pickup
        )]));
        let mut saw_pickup = None;
        let mut saw_container_click = false;
        for packet in sent_to_server(game, &mut reader) {
            match packet {
                S::CustomPayload(cp) if cp.channel == menu_extra::CHANNEL => {
                    saw_pickup = Some(menu_extra_inventory::decode_pickup(&cp.data).unwrap());
                }
                S::ContainerClick(_) => saw_container_click = true,
                _ => {}
            }
        }
        assert!(!saw_container_click);
        assert_eq!(
            saw_pickup,
            Some(menu_extra_inventory::Pickup {
                generation: 0,
                id: "inv_slot_fixture:back".into(),
                right: true,
            })
        );

        // Crafting table, open container, Creative screen, or mount screen hides the survival inventory slots.
        game.craft_size = 3;
        assert!(!game.shows_inventory_extra_slots());
        assert!(!game.slots().into_iter().any(Game::is_inventory_extra_slot));
        game.craft_size = 2;
        game.screen = crate::game::Screen::Creative;
        assert!(!game.shows_inventory_extra_slots());

        // A 31-column mount menu covers internal ID `800` (chest slot 90); clicks there
        // must go through vanilla `ContainerClick`, even while extra slots are populated.
        let donkey = game
            .res
            .mob_types()
            .get("minecraft:donkey")
            .unwrap()
            .clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            40,
            donkey,
            horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
            0.0,
        ));
        game.handle_packet(C::MountScreenOpen(play::MountScreenOpen {
            container: 9,
            columns: 31,
            entity: 40,
        }))
        .unwrap();
        assert!(!game.shows_inventory_extra_slots());
        sent_to_server(game, &mut reader);
        assert!(game.remote_menu_ops(&[(Some(800), 0, horizon_client::menu::Input::Pickup)]));
        let mut saw_mount_click = false;
        for packet in sent_to_server(game, &mut reader) {
            if let S::ContainerClick(c) = packet
                && c.container == 9
                && c.slot == 92
            {
                saw_mount_click = true;
            }
        }
        assert!(
            saw_mount_click,
            "mount slot 800 must still send ContainerClick"
        );

        // Reconfiguring drops the old server's inventory extra slots cleanly.
        writer.send(&C::StartConfiguration(Empty).encode()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            game.poll_remote().unwrap();
            if game
                .remote
                .as_ref()
                .unwrap()
                .inventory_extra_slots
                .is_empty()
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "reconfiguration was not received"
            );
            std::thread::yield_now();
        }
    });
}

#[test]
#[ignore = "daily"]
fn inventory_mod_slot_backpack_backs_mod_menu_via_mod_item() {
    with_inv_mod(|game| {
        OWN_OPEN.set(true);
        open_to_lan(game);
        game.world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Chest(vec![None; 27]));
        let (tx, _rx) = mpsc::channel();
        let mut p = guest(1);
        p.sender = PlayerSender::new(tx, Arc::default());
        p.sender.menu_extra_rev = 2;
        p.carried = Some(ItemStack::new("minecraft:shulker_box", 1));
        p.inventory[9] = Some(ItemStack::new("minecraft:stone", 12));
        game.lan.as_mut().unwrap().hub.guests.push(p);
        game.sync_guest_inventory_extra_slots(1, true);

        // Put backpack into inventory mod slot backed by a BlockEntity via horizon:menu_extra pickup.
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 0,
                    id: "inv_slot_fixture:own".into(),
                    right: false,
                })
                .unwrap(),
            }),
        );
        assert!(matches!(
            game.world.block_entities.get(&(0, 64, 0)),
            Some(BlockEntity::Chest(slots)) if slots[0].as_ref().is_some_and(|s| s.item.as_ref() == "minecraft:shulker_box")
        ));

        // Open a mod chest menu and back slot 0 with `MenuSlotPlace::ModItem` pointing at `OWN_PROVIDER`.
        let host: &mut dyn ServerHost = game;
        let player = host.player(123).unwrap();
        let window = host
            .open_menu(
                123,
                3,
                mod_api::Text::literal("Pack"),
                Vec::new(),
                mod_api::MenuReplace::CloseFirst,
            )
            .unwrap()
            .unwrap();
        let places: Vec<_> = (0..27)
            .map(|slot| MenuSlotPlace::ModItem {
                provider: OWN_PROVIDER,
                key: 123,
                slot,
            })
            .collect();
        game.player_back_mod_menu_slots(player, window, places)
            .unwrap();

        // Shift-clicking inventory slot 9 (menu slot 27) moves stone into the backpack stored in `OWN_PROVIDER`.
        assert!(game.place_menu_click(123, window, 27, 0, 1));
        let mod_place = ItemPlace::Mod {
            provider: OWN_PROVIDER,
            key: 123,
        };
        let in_pack = ItemPlace::Nested {
            parent: Box::new(mod_place.clone()),
            slot: 0,
        };
        assert_eq!(in_pack.amount(game), 12);
        let shulker = mod_place.resource(game).unwrap();

        // A rolled-back direct extract from `ItemPlace::Mod` leaves the backed menu untouched.
        let _: Result<(), ()> = (game as &mut dyn ServerHost).transaction(|host, tx| {
            assert_eq!(mod_place.extract(host, tx, &shulker, 1), 1);
            Err(())
        });
        game.run_native_menu_events();
        assert_eq!(in_pack.amount(game), 12);
        assert_eq!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(1)
                .unwrap()
                .menu
                .as_ref()
                .map(|m| m.window),
            Some(window)
        );

        // A committed direct extract removing the backpack notifies the bound menu via `PlacesChanged`.
        let _: Result<(), ()> = (game as &mut dyn ServerHost).transaction(|host, tx| {
            assert_eq!(mod_place.extract(host, tx, &shulker, 1), 1);
            Ok(())
        });
        game.run_native_menu_events();
        assert!(mod_place.stack(game).is_none());
        assert!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(1)
                .unwrap()
                .menu
                .is_none()
        );
        assert!(game.menu(123, window).is_none());
        assert!(
            game.lan
                .as_ref()
                .unwrap()
                .menus
                .get(&1)
                .is_none_or(|m| m.slot_places.is_none())
        );
    });
}

#[test]
#[ignore = "daily"]
fn quarantine_blocks_held_cursor_or_slot_stack_and_resyncs_mod_slot_pickup() {
    use horizon_core::provenance::{Actor, Loaded, Location, MintSource, Minted, Query, StackId};

    with_inv_mod(|game| {
        open_to_lan(game);
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected quarantine ledger");
        };
        let mut held = ItemStack::new("minecraft:shulker_box", 1);
        held.stack_id = StackId::from_raw(sink.reserve(1).start);
        sink.minted(&Minted {
            tick: 0,
            id: held.stack_id,
            item: held.item.clone(),
            count: held.count,
            actor: Actor::Server,
            source: MintSource::Command,
            at: Location::PlayerSlot {
                player: 123,
                slot: 0,
            },
        });
        assert!(
            sink.query_as(0, &Query::Quarantine(held.stack_id), 1, Actor::Server)
                .lines[0]
                .ends_with("held.")
        );

        let (tx, rx) = mpsc::channel();
        let mut p = guest(1);
        p.sender = PlayerSender::new(tx, Arc::default());
        p.sender.menu_extra_rev = 2;
        p.carried = Some(held.clone());
        {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.set_provenance(Some(sink));
            hub.guests.push(p);
        }
        game.sync_guest_inventory_extra_slots(1, true);

        let pickup_back = menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
            generation: 0,
            id: "inv_slot_fixture:back".into(),
            right: false,
        })
        .unwrap();

        // 1. Held stack on cursor cannot enter the mod slot.
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: pickup_back.clone(),
            }),
        );
        let g1 = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert!(g1.inventory[20].is_none());
        assert_eq!(g1.carried.as_ref(), Some(&held));
        let pkts = sent_packets(&rx);
        assert!(
            pkts.iter()
                .any(|p| matches!(p, C::ContainerSetContent(c) if c.container == 0))
        );

        // 2. Held stack in backing slot cannot be pulled to cursor.
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.carried = None;
            g.inventory[20] = Some(held.clone());
        });
        let _ = sent_packets(&rx);
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: pickup_back,
            }),
        );
        let g1 = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(g1.inventory[20].as_ref(), Some(&held));
        assert!(g1.carried.is_none());
        assert!(
            sent_packets(&rx)
                .iter()
                .any(|p| matches!(p, C::ContainerSetContent(c) if c.container == 0))
        );

        // An overstack that cannot be converted at the boundary must never bypass quarantine.
        let mut overstack = held.clone();
        overstack.count = 65;
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.carried = None;
            g.inventory[20] = Some(overstack.clone());
        });
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 0,
                    id: "inv_slot_fixture:back".into(),
                    right: true,
                })
                .unwrap(),
            }),
        );
        let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(g.inventory[20].as_ref(), Some(&overstack));
        assert!(g.carried.is_none());

        // A provider without a traceable backing place cannot move items while tracking is on.
        DYNAMIC_OPEN.set(true);
        game.sync_guest_inventory_extra_slots(1, true);
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.inventory[20] = Some(ItemStack::new("minecraft:stone", 2));
            g.carried = None;
        });
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 1,
                    id: "inv_slot_fixture:dynamic".into(),
                    right: false,
                })
                .unwrap(),
            }),
        );
        let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(g.inventory[20].as_ref().map(|s| s.count), Some(2));
        assert!(g.carried.is_none());
        DYNAMIC_OPEN.set(false);
        game.sync_guest_inventory_extra_slots(1, true);

        // 3. Non-held stack moves cleanly with provenance enabled.
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.inventory[20] = None;
            g.carried = Some(ItemStack::new("minecraft:stone", 2));
        });
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 2,
                    id: "inv_slot_fixture:redirect".into(),
                    right: false,
                })
                .unwrap(),
            }),
        );
        let g1 = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(g1.inventory[21].as_ref().map(|s| s.count), Some(1));
        assert_eq!(g1.carried.as_ref().map(|s| s.count), Some(1));
    });
}

#[test]
#[ignore = "daily"]
fn mod_slot_pickup_reconciles_state_id_so_concurrent_outside_throw_keeps_no_phantom_cursor() {
    with_inv_mod(|game| {
        open_to_lan(game);
        let (tx, rx) = mpsc::channel();
        let mut p = guest(1);
        p.sender = PlayerSender::new(tx, Arc::default());
        p.sender.menu_extra_rev = 2;
        p.carried = Some(ItemStack::new("minecraft:stone", 5));
        game.lan.as_mut().unwrap().hub.guests.push(p);
        game.sync_guest_inventory_extra_slots(1, true);

        // Sync client/server state on window 0.
        game.lan.as_mut().unwrap().hub.send_inventory(0);
        let init_state = game.lan.as_ref().unwrap().hub.guest(1).unwrap().menu_state;
        let _ = sent_packets(&rx);

        // Client predicts nothing for the mod-slot click, then immediately clicks outside
        // (dropping all 5 locally and sending ContainerClick with the pre-click `state_id`).
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 0,
                    id: "inv_slot_fixture:redirect".into(),
                    right: false,
                })
                .unwrap(),
            }),
        );
        game.lan_guest_packet(
            1,
            S::ContainerClick(play::ContainerClick {
                container: 0,
                state: init_state,
                slot: -999,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            }),
        );

        // Server bumped `menu_state` via `ContainerSetContent` on the mod-slot click, so the
        // concurrent -999 throw (using `init_state`) is treated as stale (`answer_click` sends
        // a full `ContainerSetContent` clearing the cursor rather than leaving a phantom item).
        let g1 = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert!(g1.carried.is_none());
        assert_eq!(g1.inventory[21].as_ref().map(|s| s.count), Some(1));
        assert_eq!(game.dropped.iter().map(|d| d.stack.count).sum::<u32>(), 4);

        let contents: Vec<_> = sent_packets(&rx)
            .into_iter()
            .filter_map(|p| match p {
                C::ContainerSetContent(c) if c.container == 0 => Some(c),
                _ => None,
            })
            .collect();
        assert_eq!(contents.len(), 2);
        assert_eq!(contents[0].state, (init_state + 1) & 0x7FFF);
        assert_eq!(contents[0].carried.as_ref().map(|s| s.count), Some(4));
        assert_eq!(contents[1].state, (init_state + 2) & 0x7FFF);
        assert!(contents[1].carried.is_none());
    });
}

#[test]
#[ignore = "daily"]
fn block_backed_slot_pickup_records_the_real_ledger_move() {
    use horizon_core::provenance::{Census, Held, Loaded, Location, Origin, Pass, Place, StackId};
    with_inv_mod(|game| {
        OWN_OPEN.set(true);
        open_to_lan(game);
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected provenance ledger")
        };
        let mut stack = ItemStack::new("minecraft:shulker_box", 1);
        stack.stack_id = StackId::from_raw(sink.reserve(1).start);
        let dim = horizon_client::lan::provenance::dimension_id(game.dim.id());
        let source = Location::Block {
            dim,
            pos: [0, 64, 0],
            slot: 0,
        };
        let held = Held {
            at: source,
            id: stack.stack_id,
            item: stack.item.clone(),
            count: 1,
            max: 1,
            origin: Origin::Kept,
        };
        sink.census(&Census {
            tick: 1,
            pass: Pass::Load,
            place: Place::Chunk { dim, cx: 0, cz: 0 },
            held: std::slice::from_ref(&held),
        });
        assert!(sink.live_at(stack.stack_id, source));
        game.world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Chest(vec![Some(stack.clone())]));
        let (tx, _rx) = mpsc::channel();
        let mut p = guest(1);
        p.sender = PlayerSender::new(tx, Arc::default());
        p.sender.menu_extra_rev = 2;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        game.lan.as_mut().unwrap().hub.guests.push(p);
        game.sync_guest_inventory_extra_slots(1, true);
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 0,
                    id: "inv_slot_fixture:own".into(),
                    right: false,
                })
                .unwrap(),
            }),
        );
        let cursor = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(1)
            .unwrap()
            .carried
            .as_ref()
            .unwrap();
        assert!(cursor.stack_id.same_id(stack.stack_id));
        assert!(sink.live_at(
            stack.stack_id,
            Location::PlayerSlot {
                player: 123,
                slot: horizon_client::lan::provenance::CURSOR_SLOT
            }
        ));
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
    });
}

#[test]
#[ignore = "daily"]
fn provenance_rolls_back_when_provider_writes_a_different_empty_place() {
    use horizon_core::provenance::Loaded;
    with_inv_mod(|game| {
        WRONG_BACKING.set(true);
        open_to_lan(game);
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected provenance ledger")
        };
        let (tx, _rx) = mpsc::channel();
        let mut player = guest(1);
        player.sender = PlayerSender::new(tx, Arc::default());
        player.sender.menu_extra_rev = 2;
        player.carried = Some(ItemStack::new("minecraft:shulker_box", 1));
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.set_provenance(Some(sink));
        hub.guests.push(player);
        game.sync_guest_inventory_extra_slots(1, true);
        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 0,
                    id: "inv_slot_fixture:back".into(),
                    right: false,
                })
                .unwrap(),
            }),
        );
        let player = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert!(player.inventory[20].is_none());
        assert!(player.inventory[21].is_none());
        assert_eq!(
            player.carried.as_ref().map(|s| &*s.item),
            Some("minecraft:shulker_box")
        );
    });
}
