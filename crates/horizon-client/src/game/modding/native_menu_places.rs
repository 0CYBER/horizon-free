//! Mod menu slots backed by storage that is not a block entity (arismoko/horizon#3385):
//! NeoForge 26.3's `StackCopySlot` and `ResourceHandlerSlot`. A mod opens its menu with
//! `player_open_mod_menu` (arismoko/horizon#3384) and backs its container slots with
//! `player_back_mod_menu_slots`. The guest's `native_menu` then mirrors those places, so the
//! client sees ordinary synced slots, and a pickup or shift-click on the menu goes through the
//! places' own handlers in one transaction. Nothing runs per tick: the mirror is refreshed after
//! each click on the menu and at each change notice (an `ItemPlace` write to the backing
//! player's places, or for `EntityItems` places any committed transaction, queued as
//! `NativeMenuEvent::PlacesChanged` and taken after the write), and only slots whose stack
//! changed are written. A menu no mod backed never reaches this module's
//! work: `GuestMenus::slot_places` stays `None` and every path below returns first.
use super::Game;
use super::api_values::TryIntoEngine;
use super::native_menus::native_menu_inventory_slot;
use horizon_client::items::ItemStack;
use horizon_client::lan::{
    guest::Guest,
    menu::{NativeMenuEvent, Slots},
};
use mod_api::__private::game::*;
use mod_api::{
    EntityRef, EntityResidency, Hand, HookId, HostTransaction, ItemPlace, MenuRef,
    MenuSlotBackRefusal, MenuSlotChange, MenuSlotContext, MenuSlotPlace, MenuSlotStorage,
    MenuSlotWrite, ServerHost, Transaction,
};

/// The places backing one guest's open mod menu.
pub(in crate::game) struct MenuSlotPlaces {
    /// The menu's window id: the places end with that window.
    window: i32,
    /// What container slot `n` shows; slots past these stay the mods' own.
    places: Vec<MenuSlotPlace>,
    /// Whether container slot `n` is take-only (`MenuSlotPlace::Result` or `ModMenuType::results`).
    take_only: Vec<bool>,
    /// Last observed stacks for backed slots, used to diff non-result input changes for
    /// `menu_slot_changed`.
    last_stacks: Vec<Option<mod_api::ItemStack>>,
    /// Whether `last_stacks` has been initialized from the backing storage.
    initialized: bool,
    /// The hotbar slot holding a main-hand `HeldItem` place's stack, which takes no click.
    locked: Option<usize>,
    /// The stacks the `HeldItem` places were bound to when the slots were backed, by hand (main,
    /// off): the inventory slot holding it and the stack without its contents
    /// ([`held_identity`]). Another stack there, or another hotbar slot selected, closes the menu.
    held: [Option<(usize, ItemStack)>; 2],
    /// The stacks the `ModItem` places were bound to when the slots were backed, by place:
    /// their provider, key and the stack without its contents ([`place_identity`]). Another
    /// stack there closes the menu, and a click that changes it is undone.
    mod_bound: Vec<(&'static str, u64, mod_api::ItemStack)>,
    /// A change notice is queued; further writes queue none until it is taken.
    noticed: bool,
    /// Only commits made while a menu was read asked for the queued look
    /// ([`Game::notice_entity_menu_commit`]).
    echo: bool,
    /// Its places are being read ([`Game::refresh_menu_places`]).
    refreshing: bool,
    /// A root transaction committed while they were.
    stirred: bool,
}

impl MenuSlotPlaces {
    /// The entities whose items the slots show, each run of slots over one named once.
    fn entities(&self) -> Vec<EntityRef> {
        let mut entities: Vec<_> = self
            .places
            .iter()
            .filter_map(|place| match place.storage() {
                MenuSlotStorage::EntityItems { entity, .. } => Some(entity),
                _ => None,
            })
            .collect();
        entities.dedup();
        entities
    }
}

#[cfg(test)]
impl MenuSlotPlaces {
    /// A backing with no held or mod bindings, for snapshot tests.
    pub(super) fn for_test(window: i32, places: Vec<MenuSlotPlace>) -> Self {
        let take_only = places.iter().map(|p| p.is_result()).collect();
        let last_stacks = vec![None; places.len()];
        Self {
            window,
            places,
            take_only,
            last_stacks,
            initialized: false,
            locked: None,
            held: [None, None],
            mod_bound: Vec::new(),
            noticed: false,
            echo: false,
            refreshing: false,
            stirred: false,
        }
    }
}

/// A held container's identity: the stack without the contents its `ITEM_ITEMS` handler
/// writes (`minecraft:container`, `minecraft:bundle_contents`), so writes through the menu
/// keep it and another stack put in its place does not.
fn held_identity(stack: &ItemStack) -> ItemStack {
    let mut stack = stack.clone();
    if let Some(data) = stack.extra.as_mut().map(std::sync::Arc::make_mut) {
        data.container.clear();
        data.bundle_contents.clear();
    }
    stack.tidy();
    stack
}

/// [`held_identity`] for a stack at a mod place, as the mod API reads it.
fn place_identity(stack: &mod_api::ItemStack) -> mod_api::ItemStack {
    let mut identity = stack.clone();
    let bare = mod_api::ItemStack::of(stack.item());
    for id in ["minecraft:container", "minecraft:bundle_contents"] {
        identity.copy_component_from(&bare, id);
    }
    identity
}

/// Whether each mod place in `bound` still holds the stack it was bound to, its contents aside.
fn mod_places_bound(
    host: &mut dyn ServerHost,
    bound: &[(&'static str, u64, mod_api::ItemStack)],
) -> bool {
    bound.iter().all(|&(provider, key, ref identity)| {
        let place = ItemPlace::Mod { provider, key };
        place
            .stack(host)
            .is_some_and(|stack| place_identity(&stack) == *identity)
    })
}

/// The inventory slot holding `hand`'s stack (the selected hotbar slot, or the offhand's 40) and
/// that stack, of the hands `inventory`, `offhand` and `selected`: a guest's record, or the
/// level's during that player's turn.
fn held_in<'a>(
    inventory: &'a [Option<ItemStack>],
    offhand: Option<&'a ItemStack>,
    selected: usize,
    hand: Hand,
) -> (usize, Option<&'a ItemStack>) {
    match hand {
        Hand::Off => (40, offhand),
        _ => (selected, inventory.get(selected).and_then(Option::as_ref)),
    }
}

/// [`held_in`] of `guest`'s record.
fn held_by(guest: &Guest, hand: Hand) -> (usize, Option<&ItemStack>) {
    held_in(
        &guest.inventory,
        guest.offhand.as_ref(),
        guest.selected,
        hand,
    )
}

/// Puts `new` in `entry`, a connection's backing, and says whether to queue a change notice for
/// it: when it waits for one (`noticed`) and `entry` was not already waiting for one on that
/// window, which looks at the new backing too.
fn replace_backing(entry: &mut Option<MenuSlotPlaces>, new: Option<MenuSlotPlaces>) -> bool {
    let notice = new.as_ref().is_some_and(|new| {
        new.noticed
            && !entry
                .as_ref()
                .is_some_and(|old| old.window == new.window && old.noticed)
    });
    *entry = new;
    notice
}

impl Game<'_> {
    /// `player_back_mod_menu_slots`: backs `window`'s first container slots with `places`. An
    /// empty list takes the backing away; a slot no longer backed is emptied, so the copy it
    /// showed never becomes the menu's own storage. The player may be the one whose turn it is
    /// (a mod backs its menu where it opens it: `use_item`, `native_menu_clicked`, the player's
    /// tick): their hands are then the level's, their open menu stays in their record, and the
    /// mirror's first fill waits for a change notice, taken after the turn.
    pub(super) fn player_back_mod_menu_slots(
        &mut self,
        player: mod_api::PlayerRef,
        window: i32,
        places: Vec<MenuSlotPlace>,
    ) -> Result<(), MenuSlotBackRefusal> {
        let uuid = player.uuid();
        let guest = self
            .online_player_record(player)
            .ok_or(MenuSlotBackRefusal::NoPlayerOrWindow)?;
        // During the player's own turn their hands are swapped into the level in place, and
        // their record holds what the turn swapped out.
        let acting = self.lan_acting_uuid == Some(uuid) && !self.lan_acting_fake;
        // The stacks the held places are bound to, as they are now.
        let mut held = [None, None];
        for place in &places {
            if let MenuSlotStorage::HeldItem { hand, .. } = place.storage() {
                let (index, stack) = if acting {
                    held_in(&self.inventory, self.offhand.as_ref(), self.selected, hand)
                } else {
                    held_by(guest, hand)
                };
                held[usize::from(hand == Hand::Off)] = stack.map(|s| (index, held_identity(s)));
            }
        }
        let selected = if acting {
            self.selected
        } else {
            guest.selected
        };
        let conn = self
            .native_conn(uuid)
            .ok_or(MenuSlotBackRefusal::NoPlayerOrWindow)?;
        let (size, slots, mod_type) = self
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.guest(conn)?.menu.as_ref())
            .filter(|open| open.window == window)
            .map(|open| (open.size, open.slots, open.mod_type))
            .ok_or(MenuSlotBackRefusal::NoPlayerOrWindow)?;
        // Only a blockless mod menu's slots are the game's to show (`Slots::Native`); a block's
        // or an entity's menu reads its own storage, which a backing would not replace.
        if slots != Slots::Native {
            return Err(MenuSlotBackRefusal::UnsupportedMenu);
        }
        // The menu as mods read it. During the player's turn `menu` refuses them (their state
        // is swapped out), so the record's open menu above stands for it.
        let menu = if acting {
            None
        } else {
            Some(
                self.menu(uuid, window)
                    .ok_or(MenuSlotBackRefusal::NoPlayerOrWindow)?,
            )
        };
        if places.len() > size {
            return Err(MenuSlotBackRefusal::TooManyPlaces);
        }
        let host: &mut dyn ServerHost = self;
        if let Some(index) = places
            .iter()
            .position(|place| !place.resolves(host, player))
        {
            return Err(MenuSlotBackRefusal::PlaceUnresolved { index });
        }
        // The stacks the mod places are bound to, as they are now.
        let mut mod_bound = Vec::new();
        for place in &places {
            if let MenuSlotStorage::ModItem { provider, key, .. } = place.storage()
                && !mod_bound
                    .iter()
                    .any(|(p, k, _)| (*p, *k) == (provider, key))
                && let Some(stack) = (ItemPlace::Mod { provider, key }).stack(host)
            {
                mod_bound.push((provider, key, place_identity(&stack)));
            }
        }
        let locked = places
            .iter()
            .any(|place| {
                matches!(
                    place.storage(),
                    MenuSlotStorage::HeldItem {
                        hand: Hand::Main,
                        ..
                    }
                )
            })
            .then_some(selected);
        let take_only: Vec<bool> = places
            .iter()
            .enumerate()
            .map(|(n, place)| place.is_result() || mod_type.is_some_and(|m| m.results.contains(&n)))
            .collect();
        let Some(lan) = self.lan.as_mut() else {
            return Err(MenuSlotBackRefusal::NoPlayerOrWindow);
        };
        let count = places.len();
        let entry = &mut lan.menus.entry(conn).or_default().slot_places;
        // The slots this window's old backing mirrored that the new one does not show.
        let before = entry
            .as_ref()
            .filter(|old| old.window == window)
            .map_or(0, |old| old.places.len());
        // During the turn the mirror can't be read, so its first fill is a change notice, taken
        // after the turn (`run_native_menu_events`) with nobody swapped in.
        let defer = count > 0 && menu.is_none();
        let new = (count > 0).then_some(MenuSlotPlaces {
            window,
            places,
            take_only,
            last_stacks: vec![None; count],
            initialized: false,
            locked,
            held,
            mod_bound,
            noticed: defer,
            echo: false,
            refreshing: false,
            stirred: false,
        });
        if replace_backing(entry, new) {
            lan.hub
                .native_menu_events
                .push(NativeMenuEvent::PlacesChanged { uuid, window });
        }
        if let Some(index) = lan.hub.guests.connection_index(conn)
            && let Some(shown) = lan.hub.guests.native_menu_mut(index)
        {
            for slot in shown.iter_mut().take(before).skip(count) {
                *slot = None;
            }
        }
        if count > 0
            && let Some(menu) = menu
        {
            self.refresh_menu_places(conn, uuid, menu);
        }
        if before > count
            && let Some(lan) = self.lan.as_mut()
        {
            lan.hub.resend_menu(conn, window, &self.world);
        }
        Ok(())
    }

    /// What container slot `n` of `conn`'s menu `window` shows, when a mod backed it.
    pub(super) fn native_menu_place(
        &self,
        conn: u32,
        window: i32,
        n: usize,
    ) -> Option<MenuSlotPlace> {
        let backed = self.lan.as_ref()?.menus.get(&conn)?.slot_places.as_ref()?;
        (backed.window == window).then_some(())?;
        backed.places.get(n).copied()
    }

    /// Whether `menu`'s slot `slot` is take-only in its backing: a `MenuSlotPlace::Result`
    /// or a slot `ModMenuType::results` declares, as clicks and the slot-change diff treat
    /// it. False when no mod backed the menu.
    pub(super) fn menu_slot_take_only(&self, menu: MenuRef, slot: usize) -> bool {
        let Some(conn) = self.native_conn(menu.fields().player.uuid()) else {
            return false;
        };
        let Some(backed) = self
            .lan
            .as_ref()
            .and_then(|lan| lan.menus.get(&conn))
            .and_then(|m| m.slot_places.as_ref())
        else {
            return false;
        };
        backed.window == menu.fields().window
            && backed.take_only.get(slot).copied().unwrap_or(false)
    }

    /// Snapshot of `conn`'s backed places and locked hotbar slot for `window`.
    pub(super) fn menu_places_snapshot(
        &self,
        conn: u32,
        window: i32,
    ) -> (Vec<MenuSlotPlace>, Option<usize>) {
        self.lan
            .as_ref()
            .and_then(|lan| lan.menus.get(&conn)?.slot_places.as_ref())
            .filter(|backed| backed.window == window)
            .map_or_else(
                || (Vec::new(), None),
                |backed| (backed.places.clone(), backed.locked),
            )
    }

    /// Whether the held items bound to `conn`'s backed menu places are still in place.
    pub(super) fn menu_places_held_bound(&self, conn: u32, uuid: u128) -> bool {
        let Some(player) = self.player(uuid) else {
            return false;
        };
        self.held_places_bound(conn, player)
    }

    /// Recheck and refresh any backed places on `window` before reading or placing.
    /// Returns false if a backed place stopped resolving or unbound (and closes the menu).
    pub(super) fn recheck_and_refresh_menu_places(
        &mut self,
        conn: u32,
        uuid: u128,
        window: i32,
    ) -> bool {
        if self.menu_places_of(conn).is_none_or(|(w, ..)| w != window) {
            return true;
        }
        let Some(menu) = self.menu(uuid, window) else {
            return false;
        };
        self.refresh_menu_places(conn, uuid, menu)
    }

    /// Re-read physical storage after callbacks; the guest mirror can lag a change notice.
    pub(super) fn menu_places_still_valid(
        &mut self,
        before: &super::native_book_scope::MenuSnapshot,
    ) -> bool {
        use super::api_values::TryIntoApi;
        let Some((window, count, _)) = self.menu_places_of(before.conn) else {
            return true;
        };
        if window != before.window {
            return true;
        }
        let Some(menu) = self.menu(before.uuid, window) else {
            return false;
        };
        let player = menu.fields().player;
        self.places_bound(before.conn, player)
            && (0..count).all(|slot| {
                let Some(place) = self.native_menu_place(before.conn, window, slot) else {
                    return false;
                };
                if !place.resolves(self, player) {
                    return false;
                }
                if before.hidden.contains(&slot) {
                    return true;
                }
                let Some(shown) = self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(before.conn)?.native_menu.get(slot))
                else {
                    return false;
                };
                let Ok(expected) = shown.try_into_api() else {
                    return false;
                };
                ItemPlace::MenuSlot { menu, slot }.stack(self) == expected
            })
    }

    /// Write `target` through the backed `MenuSlotPlace` for `slot` of `window`, inside
    /// a nested transaction. Returns false if the slot's backing refuses the write.
    pub(super) fn write_menu_place_slot(
        &mut self,
        uuid: u128,
        window: i32,
        slot: usize,
        target: Option<&ItemStack>,
    ) -> bool {
        use super::api_values::TryIntoApi;
        let Some(menu) = self.menu(uuid, window) else {
            return false;
        };
        let target_api = match target {
            Some(stack) => match stack.try_into_api() {
                Ok(api) => Some(api),
                Err(_) => return false,
            },
            None => None,
        };
        let place = ItemPlace::MenuSlot { menu, slot };
        let host: &mut dyn ServerHost = self;
        host.transaction(|host, tx| {
            if let Some(here) = place.resource(host) {
                let have = place.amount(host);
                if have > 0 && place.extract(host, tx, &here, have) != have {
                    return Err(());
                }
            }
            if let Some(ref api) = target_api {
                let want = api.count();
                let resource = mod_api::ItemResource::of(api);
                if want > 0 && place.insert(host, tx, &resource, want) != want {
                    return Err(());
                }
            }
            Ok(())
        })
        .is_ok()
    }

    /// The backing of `conn`'s menu: its window, how many slots and the locked hotbar slot.
    fn menu_places_of(&self, conn: u32) -> Option<(i32, usize, Option<usize>)> {
        let backed = self.lan.as_ref()?.menus.get(&conn)?.slot_places.as_ref()?;
        Some((backed.window, backed.places.len(), backed.locked))
    }

    fn forget_menu_places(&mut self, conn: u32) {
        if let Some(menus) = self.lan.as_mut().and_then(|lan| lan.menus.get_mut(&conn)) {
            menus.slot_places = None;
        }
    }

    /// The stack in the mod place `(provider, key)` left it. A look-alike put there later has
    /// the same identity (contents aside), so menus bound to the old stack close now.
    pub(super) fn close_menus_bound_to_mod_place(&mut self, provider: &'static str, key: u64) {
        let Some(lan) = self.lan.as_ref() else {
            return;
        };
        let stale: Vec<(u32, u128)> = lan
            .menus
            .iter()
            .filter(|(_, menus)| {
                menus.slot_places.as_ref().is_some_and(|backed| {
                    backed
                        .mod_bound
                        .iter()
                        .any(|(p, k, _)| (*p, *k) == (provider, key))
                })
            })
            .filter_map(|(&conn, _)| Some((conn, lan.hub.guest(conn)?.uuid)))
            .collect();
        for (conn, uuid) in stale {
            self.forget_menu_places(conn);
            self.close_menu(uuid);
        }
    }

    /// Whether the stacks `conn`'s held places were bound to are still where they were: the same
    /// inventory slot (the same hotbar slot selected) holding the same stack, its contents aside.
    fn held_places_bound(&self, conn: u32, player: mod_api::PlayerRef) -> bool {
        let Some(backed) = self
            .lan
            .as_ref()
            .and_then(|lan| lan.menus.get(&conn)?.slot_places.as_ref())
        else {
            return true;
        };
        if backed.held.iter().all(Option::is_none) {
            return true;
        }
        let Some(guest) = self.online_player_record(player) else {
            return false;
        };
        [Hand::Main, Hand::Off]
            .into_iter()
            .zip(&backed.held)
            .all(|(hand, bound)| {
                let Some((index, identity)) = bound else {
                    return true;
                };
                let (now, stack) = held_by(guest, hand);
                now == *index && stack.is_some_and(|stack| held_identity(stack) == *identity)
            })
    }

    /// The stacks `conn`'s mod places were bound to.
    fn mod_bound_of(&self, conn: u32) -> Vec<(&'static str, u64, mod_api::ItemStack)> {
        self.lan
            .as_ref()
            .and_then(|lan| lan.menus.get(&conn)?.slot_places.as_ref())
            .map_or_else(Vec::new, |backed| backed.mod_bound.clone())
    }

    /// Whether the stacks `conn`'s held and mod places were bound to are still where they were.
    fn places_bound(&mut self, conn: u32, player: mod_api::PlayerRef) -> bool {
        let bound = self.mod_bound_of(conn);
        self.held_places_bound(conn, player) && mod_places_bound(self, &bound)
    }

    fn refresh_menu_places(&mut self, conn: u32, uuid: u128, menu: MenuRef) -> bool {
        self.look_at_menu_places(conn, uuid, menu, false)
    }

    /// [`Self::copy_menu_places`]. A handler may commit while it is only read, and may have
    /// moved something: the other menus are then to be looked at too, and this one again if the
    /// look changed it. Those looks are echoes, and an `echo` that changes nothing asks for no
    /// more, or handlers that always commit would keep each other's menus busy for ever.
    fn look_at_menu_places(&mut self, conn: u32, uuid: u128, menu: MenuRef, echo: bool) -> bool {
        let Some(backed) = self.menu_backing_mut(conn) else {
            return false;
        };
        let nested = std::mem::replace(&mut backed.refreshing, true);
        let mut changed = false;
        let open = self.copy_menu_places(conn, uuid, menu, &mut changed);
        if nested {
            return open;
        }
        // Closed or backed anew by the look, it can't say whether there was a commit.
        let stirred = self.menu_backing_mut(conn).is_none_or(|backed| {
            let read = std::mem::take(&mut backed.refreshing);
            std::mem::take(&mut backed.stirred) || !read
        });
        if stirred && (changed || !echo) {
            self.queue_entity_menu_looks((!changed).then_some(conn), true);
        }
        open
    }

    fn menu_backing_mut(&mut self, conn: u32) -> Option<&mut MenuSlotPlaces> {
        self.lan
            .as_mut()?
            .menus
            .get_mut(&conn)?
            .slot_places
            .as_mut()
    }

    /// Copies each place's stack into the guest's `native_menu` where it changed, which the next
    /// container sync sends, and initializes the notification baseline on first fill;
    /// closes the menu, as a gone block entity's, once a place stops resolving or a held place's
    /// stack is no longer the bound one. False when it closed or was not open; `changed` when a
    /// slot was.
    fn copy_menu_places(
        &mut self,
        conn: u32,
        uuid: u128,
        menu: MenuRef,
        changed: &mut bool,
    ) -> bool {
        let Some((window, count, _)) = self.menu_places_of(conn) else {
            return false;
        };
        let player = menu.fields().player;
        let mut open = self.places_bound(conn, player);
        let initialize = self
            .lan
            .as_ref()
            .and_then(|lan| lan.menus.get(&conn)?.slot_places.as_ref())
            .is_some_and(|backed| !backed.initialized);
        let mut observed = initialize.then(|| Vec::with_capacity(count));
        let hidden = self
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.guest(conn)?.menu.as_ref())
            .filter(|open| open.window == window)
            .map(|open| open.hidden.clone())
            .unwrap_or_default();
        for n in 0..count {
            let Some(place) = self.native_menu_place(conn, window, n) else {
                break;
            };
            let host: &mut dyn ServerHost = self;
            if !open || !place.resolves(host, player) {
                open = false;
                break;
            }
            let api_stack = ItemPlace::MenuSlot { menu, slot: n }.stack(host);
            if hidden.contains(&n) {
                if let Some(stacks) = &mut observed {
                    stacks.push(api_stack);
                }
                if let Some(lan) = self.lan.as_mut()
                    && let Some(index) = lan.hub.guests.connection_index(conn)
                    && let Some(shown) = lan
                        .hub
                        .guests
                        .native_menu_mut(index)
                        .and_then(|m| m.get_mut(n))
                {
                    *shown = None;
                }
                continue;
            }
            let stack = api_stack
                .as_ref()
                .and_then(|stack| stack.try_into_engine(self.items()).ok());
            if let Some(stacks) = &mut observed {
                stacks.push(api_stack);
            }
            let Some(lan) = self.lan.as_mut() else {
                return false;
            };
            let guests = &mut lan.hub.guests;
            let Some(index) = guests.connection_index(conn) else {
                return false;
            };
            if let Some(shown) = guests.native_menu_mut(index).and_then(|m| m.get_mut(n))
                && *shown != stack
            {
                *shown = stack;
                *changed = true;
            }
        }
        if !open {
            self.forget_menu_places(conn);
            self.close_menu(uuid);
            return false;
        }
        if let Some(backed) = self
            .lan
            .as_mut()
            .and_then(|lan| lan.menus.get_mut(&conn)?.slot_places.as_mut())
            .filter(|backed| backed.window == window)
        {
            if let Some(stacks) = observed {
                backed.last_stacks = stacks;
            }
            backed.initialized = true;
        }
        true
    }

    /// Reads the current mod-API stacks for backed slots `0..count` of `menu`.
    fn read_backed_stacks(
        &mut self,
        menu: MenuRef,
        count: usize,
    ) -> Vec<Option<mod_api::ItemStack>> {
        let host: &mut dyn ServerHost = self;
        (0..count)
            .map(|slot| ItemPlace::MenuSlot { menu, slot }.stack(host))
            .collect()
    }

    /// One batch per root commit, before any storage becomes final. A queued mirror
    /// update may cover several commits, so it cannot serve as the notification boundary.
    pub(in crate::game) fn validate_menu_changes(&mut self, tx: &Transaction) -> bool {
        self.validate_menu_changes_then(tx, |_| true)
    }

    /// `accept` finishes any checks that must see listener writes before the menus acknowledge
    /// the new contents. No handler runs between its success and closing the root transaction.
    pub(in crate::game) fn validate_menu_changes_then(
        &mut self,
        tx: &Transaction,
        accept: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        if !mod_api::__private::has_part_hook(HookId::MenuSlotChanged) {
            return accept(self);
        }
        let Some(lan) = &self.lan else {
            return accept(self);
        };
        let mut menus: Vec<_> = lan
            .menus
            .iter()
            .filter_map(|(&conn, state)| {
                let backed = state.slot_places.as_ref()?;
                let guest = lan.hub.guest(conn)?;
                let open = guest.menu.as_ref()?;
                (backed.initialized
                    && backed.window == open.window
                    && mod_api::__private::menu_listens(HookId::MenuSlotChanged, &open.registry_id))
                .then_some((
                    conn,
                    guest.uuid,
                    open.window,
                    open.size,
                    backed.places.len(),
                ))
            })
            .collect();
        menus.sort_unstable_by_key(|&(conn, ..)| conn);
        let mut accepted = Vec::new();
        for (conn, uuid, window, size, count) in menus {
            let Some(menu) = self.menu(uuid, window) else {
                continue;
            };
            if !self.places_bound(conn, menu.fields().player) {
                continue;
            }
            let mut main = self.read_backed_stacks(menu, count);
            let Some(lan) = &self.lan else {
                return false;
            };
            let Some(backed) = lan.menus.get(&conn).and_then(|m| m.slot_places.as_ref()) else {
                return false;
            };
            let changes = diff_input_changes(&backed.last_stacks, &main, &backed.take_only);
            if changes.is_empty() {
                continue;
            }
            main.extend((count..size).map(|slot| ItemPlace::MenuSlot { menu, slot }.stack(self)));
            let Some(open) = self
                .lan
                .as_ref()
                .and_then(|lan| lan.hub.guest(conn)?.menu.as_ref())
            else {
                return false;
            };
            let pos = open.pos.map(|(x, y, z)| [x, y, z]);
            let context = MenuSlotContext::new(Some(uuid), pos, vec![main]);
            let mut writes = Vec::new();
            self.native_menu_slot_changed(mod_api::__private::MenuSlotChangedCall {
                menu: &open.registry_id,
                changes: &changes,
                context: &context,
                writes: &mut writes,
            });
            if !self.apply_menu_slot_writes(menu, count, tx, &writes) {
                return false;
            }
            accepted.push((conn, menu, count));
        }
        // A later rejection rolls back earlier menus too. Acknowledge only after all
        // listeners succeed, including any input replacements they requested.
        let snapshots: Vec<_> = accepted
            .into_iter()
            .map(|(conn, menu, count)| (conn, menu, self.read_backed_stacks(menu, count)))
            .collect();
        if !accept(self) {
            return false;
        }
        for (conn, menu, stacks) in snapshots {
            if let Some(backed) = self
                .lan
                .as_mut()
                .and_then(|lan| lan.menus.get_mut(&conn)?.slot_places.as_mut())
            {
                backed.last_stacks = stacks;
            }
            self.queue_menu_refresh(conn, menu.fields().player.uuid());
        }
        true
    }

    /// Validates and applies `writes` to backed slots `0..count` inside `tx`. Returns `false` if
    /// any write targets an out-of-range slot, carries a zero-count or unconvertible stack, or is
    /// refused/partially applied by the backing storage.
    fn apply_menu_slot_writes(
        &mut self,
        menu: MenuRef,
        count: usize,
        tx: &Transaction,
        writes: &[MenuSlotWrite],
    ) -> bool {
        for write in writes {
            if write.slot >= count {
                return false;
            }
            if let Some(ref stack) = write.stack
                && (stack.count() == 0 || stack.try_into_engine(self.items()).is_err())
            {
                return false;
            }
            let Some(mod_api::MenuSlotBacking::Place(place)) =
                self.menu_slot_backing(menu, write.slot)
            else {
                return false;
            };
            if !replace_menu_storage(self, tx, menu.fields().player, place, write.stack.as_ref()) {
                return false;
            }
        }
        true
    }

    /// Defers a `ModItem` place-change notice from a direct provider/nested write until the root
    /// transaction commits so rolled-back writes never notify open backed menus.
    pub(super) fn notice_place_write(&mut self, place: &ItemPlace, tx: &mod_api::Transaction) {
        if !self.transaction_holds(tx) || !self.is_logical_server() {
            return;
        }
        let mut root = place;
        while let ItemPlace::Nested { parent, .. } = root {
            root = &**parent;
        }
        if let ItemPlace::Mod { provider, key } = *root {
            self.after_commit(super::transactions::After::ModPlaceWrite { provider, key });
        }
    }

    /// The storage-change notice: an `ItemPlace` write to `place`, if it affects an open backed
    /// menu's storage (a player's hand, inventory, or menu slots, an entity's inventory or
    /// equipment backing an `EntityItems` slot, or a mod place backing a `ModItem` slot), queues
    /// one look at each affected menu's places for after the write
    /// (`NativeMenuEvent::PlacesChanged`). Any other write, and every write while no menu is
    /// backed, returns at the first checks.
    pub(super) fn notice_menu_place_write(&mut self, place: &ItemPlace) {
        if self
            .lan
            .as_ref()
            .is_none_or(|lan| lan.menus.values().all(|m| m.slot_places.is_none()))
        {
            return;
        }
        let root = unwrap_item_place_root(place);
        match root {
            ItemPlace::PlayerHand { player, .. } | ItemPlace::PlayerSlot { player, .. } => {
                if let Some(conn) = self.native_conn(*player) {
                    self.queue_menu_refresh(conn, *player);
                }
            }
            ItemPlace::MenuSlot { menu, .. } => {
                let uuid = menu.fields().player.uuid();
                if let Some(conn) = self.native_conn(uuid) {
                    self.queue_menu_refresh(conn, uuid);
                }
            }
            ItemPlace::EntitySlot { .. } | ItemPlace::Equipment { .. } | ItemPlace::Mod { .. } => {
                let Some(lan) = self.lan.as_ref() else {
                    return;
                };
                let mut affected: Vec<(u32, u128)> = lan
                    .menus
                    .iter()
                    .filter_map(|(&conn, state)| {
                        let backed = state.slot_places.as_ref()?;
                        if backed.noticed
                            || !(place_matches_backing(root, &backed.places)
                                || mod_bound_matches(root, backed))
                        {
                            return None;
                        }
                        let guest = lan.hub.guest(conn)?;
                        Some((conn, guest.uuid))
                    })
                    .collect();
                affected.sort_unstable_by_key(|&(conn, _)| conn);
                for (conn, uuid) in affected {
                    self.queue_menu_refresh(conn, uuid);
                }
            }
            _ => {}
        }
    }

    /// The change notice of a root commit, for menus backed by `EntityItems` places. A mod
    /// entity's own handler keeps its items where no [`ItemPlace`] names them, so
    /// [`Self::notice_menu_place_write`] never hears of a hopper or another player changing
    /// them; every such change is in a transaction, though. Each such menu's places get one look
    /// after the write, however many commits come before it. An entity answers only in its own
    /// level, so a commit in another one is none of its menus' business; and a commit made while
    /// a menu's places are read is that look's to answer for ([`Self::look_at_menu_places`]).
    pub(in crate::game) fn notice_entity_menu_commit(&mut self) {
        self.queue_entity_menu_looks(None, false);
    }

    /// Queues a look at each menu over entities of the level in place, but `except`'s. One with
    /// an entity in another level as well is left for its next click: a look would close it.
    fn queue_entity_menu_looks(&mut self, except: Option<u32>, echo: bool) {
        let Some(lan) = self.lan.as_mut() else {
            return;
        };
        let mut reading = false;
        let mut backed: Vec<(u32, Vec<EntityRef>)> = Vec::new();
        for (&conn, state) in lan.menus.iter_mut() {
            let Some(places) = state.slot_places.as_mut() else {
                continue;
            };
            if places.refreshing {
                places.stirred = true;
                reading = true;
            } else if except != Some(conn) && (!places.noticed || places.echo) {
                let entities = places.entities();
                if !entities.is_empty() {
                    backed.push((conn, entities));
                }
            }
        }
        if reading {
            return;
        }
        backed.sort_unstable_by_key(|&(conn, _)| conn);
        for (conn, entities) in backed {
            if self.entity_levels(&entities).1 {
                continue;
            }
            let guest = self.lan.as_ref().and_then(|lan| lan.hub.guest(conn));
            if let Some(uuid) = guest.map(|guest| guest.uuid) {
                self.queue_menu_look(conn, uuid, echo);
            }
        }
    }

    /// Whether any of `entities` is in the level in place, and whether any is in another.
    fn entity_levels(&self, entities: &[EntityRef]) -> (bool, bool) {
        let (mut here, mut elsewhere) = (false, false);
        for &entity in entities {
            match self.entity_residency(entity) {
                EntityResidency::InPlace => here = true,
                EntityResidency::OtherLevel => elsewhere = true,
                _ => {}
            }
        }
        (here, elsewhere)
    }

    fn queue_menu_refresh(&mut self, conn: u32, uuid: u128) {
        self.queue_menu_look(conn, uuid, false);
    }

    fn queue_menu_look(&mut self, conn: u32, uuid: u128, echo: bool) {
        let Some(lan) = self.lan.as_mut() else {
            return;
        };
        let Some(backed) = lan
            .menus
            .get_mut(&conn)
            .and_then(|m| m.slot_places.as_mut())
        else {
            return;
        };
        if backed.noticed {
            backed.echo &= echo;
            return;
        }
        backed.noticed = true;
        backed.echo = echo;
        let window = backed.window;
        lan.hub
            .native_menu_events
            .push(NativeMenuEvent::PlacesChanged { uuid, window });
    }

    /// A queued change refreshes only the client mirror, never the transaction baseline. While
    /// another level than its entity's is in place the look waits, queued again: here the entity
    /// can't be told from a gone one, which closes the menu.
    pub(super) fn menu_places_changed(&mut self, uuid: u128, window: i32) {
        let Some(conn) = self.native_conn(uuid) else {
            return;
        };
        let Some((backed_window, _, _)) = self.menu_places_of(conn) else {
            return;
        };
        let entities = self
            .menu_backing_mut(conn)
            .map_or_else(Vec::new, |backed| backed.entities());
        if backed_window == window
            && self.entity_levels(&entities) == (false, true)
            && let Some(lan) = self.lan.as_mut()
        {
            lan.hub
                .native_menu_events
                .push(NativeMenuEvent::PlacesChanged { uuid, window });
            return;
        }
        let echo = self.menu_backing_mut(conn).is_some_and(|backed| {
            backed.noticed = false;
            std::mem::take(&mut backed.echo)
        });
        if backed_window != window {
            return;
        }
        let Some(menu) = self.menu(uuid, window) else {
            self.forget_menu_places(conn);
            return;
        };
        self.look_at_menu_places(conn, uuid, menu, echo);
    }

    /// The menu `window` closed (`NativeMenuEvent::Closed`): its places end with it. Its
    /// mirrored slots went with the menu (`native_menu` is cleared on close).
    pub(super) fn menu_places_closed(&mut self, uuid: u128, window: i32) {
        if let Some(conn) = self.native_conn(uuid)
            && self.menu_places_of(conn).is_some_and(|(w, ..)| w == window)
        {
            self.forget_menu_places(conn);
        }
    }

    /// A click on a backed menu (`AbstractContainerMenu.clicked`'s `PICKUP` and `QUICK_MOVE`),
    /// done through the places' handlers in one transaction; true when it was answered here,
    /// false to leave it to the mods (`native_menu_clicked`): a click in a menu no mod backed,
    /// on a container slot past the places, outside the menu, or of another kind. Before any
    /// click on a backed menu every place must still resolve and a held or mod place's stack
    /// must still be the bound one; else the menu closes and the click does nothing.
    pub(super) fn place_menu_click(
        &mut self,
        uuid: u128,
        window: i32,
        slot: i32,
        button: i32,
        mode: i32,
    ) -> bool {
        let Some(conn) = self.native_conn(uuid) else {
            return false;
        };
        let Some(open) = self
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.guest(conn)?.menu.as_ref())
            .filter(|open| open.window == window)
        else {
            return false;
        };
        let size = open.size;
        let hidden = usize::try_from(slot).is_ok_and(|at| at < size && open.hidden.contains(&at));
        // A spectator moves no items: its click is only told to the mods (`native_menu_clicked`).
        if self
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.guest(conn))
            .is_some_and(|guest| guest.spectator())
        {
            return hidden;
        }
        let Some((backed_window, count, locked)) = self.menu_places_of(conn) else {
            return hidden;
        };
        if backed_window != window {
            return false;
        }
        let Some(menu) = self.menu(uuid, window) else {
            return false;
        };
        let player = menu.fields().player;
        let places: Vec<_> = (0..count)
            .filter_map(|n| self.native_menu_place(conn, window, n))
            .collect();
        let take_only = self
            .lan
            .as_ref()
            .and_then(|lan| lan.menus.get(&conn)?.slot_places.as_ref())
            .map_or_else(Vec::new, |backed| backed.take_only.clone());
        if !self.places_bound(conn, player)
            || !places.into_iter().all(|place| place.resolves(self, player))
        {
            self.forget_menu_places(conn);
            self.close_menu(uuid);
            return true;
        }
        let Ok(at) = usize::try_from(slot) else {
            return false;
        };
        if hidden {
            return true;
        }
        let pickup = mode == 0 && matches!(button, 0 | 1);
        if !(pickup || mode == 1) || (count..size).contains(&at) || at >= size + 36 {
            return false;
        }
        let inventory = native_menu_inventory_slot(size, slot);
        // The held backpack's own slot takes no click, so it can't go into itself; a click that
        // takes a mod place's backpack out of its place is undone, for the same reason.
        if inventory.is_none() || inventory != locked {
            let bound = self.mod_bound_of(conn);
            let seal = self.transaction_open();
            let host: &mut dyn ServerHost = self;
            if pickup {
                let is_result = at < count && take_only.get(at).copied().unwrap_or(false);
                click_pickup(host, menu, at, button == 1, is_result);
            } else {
                click_quick_move(host, menu, at, size, count, &take_only);
            }
            let commit = mod_places_bound(self, &bound);
            self.transaction_close(&seal, commit);
        }
        if self.refresh_menu_places(conn, uuid, menu)
            && let Some(lan) = self.lan.as_mut()
        {
            lan.hub.resend_menu(conn, window, &self.world);
        }
        true
    }
}

/// Unwraps container nesting and access-mode wrappers to the underlying storage root.
pub(super) fn unwrap_item_place_root(mut place: &ItemPlace) -> &ItemPlace {
    loop {
        match place {
            ItemPlace::Nested { parent, .. }
            | ItemPlace::Strict(parent)
            | ItemPlace::OneByOne(parent)
            | ItemPlace::InfiniteMaterials { inner: parent, .. } => place = &**parent,
            _ => return place,
        }
    }
}

/// Whether a root `ItemPlace` write affects any of `places` via shared entity or mod storage.
pub(super) fn place_matches_backing(root: &ItemPlace, places: &[MenuSlotPlace]) -> bool {
    match root {
        ItemPlace::EntitySlot { entity, .. } | ItemPlace::Equipment { entity, .. } => {
            places.iter().any(|place| {
                matches!(
                    place.storage(),
                    MenuSlotStorage::EntityItems { entity: e, .. } if e.id() == *entity
                )
            })
        }
        ItemPlace::Mod { provider, key } => places.iter().any(|place| {
            matches!(
                place.storage(),
                MenuSlotStorage::ModItem { provider: p, key: k, .. }
                    if p == *provider && k == *key
            )
        }),
        _ => false,
    }
}

/// Whether `root` is a mod place whose stack a backed menu's held container was bound to
/// (`mod_bound`): a write there may swap in a look-alike, so the menu must look again.
fn mod_bound_matches(root: &ItemPlace, backed: &MenuSlotPlaces) -> bool {
    matches!(
        root,
        ItemPlace::Mod { provider, key }
            if backed.mod_bound.iter().any(|(p, k, _)| (*p, *k) == (*provider, *key))
    )
}

/// Diffs `before` and `after` backed slots, skipping take-only result slots, in ascending slot
/// order.
pub(super) fn diff_input_changes(
    before: &[Option<mod_api::ItemStack>],
    after: &[Option<mod_api::ItemStack>],
    take_only: &[bool],
) -> Vec<MenuSlotChange> {
    let mut changes = Vec::new();
    for (slot, ((old, new), &is_result)) in before
        .iter()
        .zip(after.iter())
        .zip(take_only.iter())
        .enumerate()
    {
        if !is_result && old != new {
            changes.push(MenuSlotChange::new(slot, old.clone(), new.clone()));
        }
    }
    changes
}

/// `PICKUP` on menu slot `at`: an empty cursor takes all (or half, `right`) of the slot; a
/// full one puts all (or one) in, or swaps with a slot of another item. A `take_only` result slot
/// refuses placements and swaps, allowing only takes onto an empty or matching cursor. All or
/// nothing.
fn click_pickup(host: &mut dyn ServerHost, menu: MenuRef, at: usize, right: bool, take_only: bool) {
    let cursor = menu.cursor();
    let at = ItemPlace::MenuSlot { menu, slot: at };
    let _ = host.transaction(|host, tx| {
        let Some(held) = cursor.resource(host) else {
            let Some(here) = at.resource(host) else {
                return Ok(());
            };
            let have = at.amount(host);
            let want = if right { have.div_ceil(2) } else { have };
            let out = at.extract(host, tx, &here, want);
            return match cursor.insert(host, tx, &here, out) == out {
                true => Ok(()),
                false => Err(()),
            };
        };
        if take_only {
            // Take-only result slots refuse placement and swaps; taking onto a matching cursor
            // stack is allowed when it fits, matching vanilla `AbstractContainerMenu.doClick`.
            if at.resource(host).as_ref() == Some(&held) {
                let have = at.amount(host);
                let added = cursor.insert(host, tx, &held, have);
                if added > 0 && at.extract(host, tx, &held, added) != added {
                    return Err(());
                }
            }
            return Ok(());
        }
        let carried = cursor.amount(host);
        let put = at.insert(host, tx, &held, if right { 1 } else { carried });
        if put > 0 {
            return match cursor.extract(host, tx, &held, put) == put {
                true => Ok(()),
                false => Err(()),
            };
        }
        let Some(here) = at.resource(host).filter(|here| *here != held) else {
            return Ok(());
        };
        let have = at.amount(host);
        let swapped = at.extract(host, tx, &here, have) == have
            && cursor.extract(host, tx, &held, carried) == carried
            && at.insert(host, tx, &held, carried) == carried
            && cursor.insert(host, tx, &here, have) == have;
        match swapped {
            true => Ok(()),
            false => Err(()),
        }
    });
}

/// `QUICK_MOVE` on menu slot `at` of a menu of `size` container slots, `count` of them backed
/// (`ChestMenu.quickMoveStack`): a container slot's stack (including a take-only result slot) goes
/// to the inventory, hotbar end first; an inventory slot's into non-result backed slots in order.
/// Onto matching stacks first, then into empty slots (`moveItemStackTo`), all or nothing.
fn click_quick_move(
    host: &mut dyn ServerHost,
    menu: MenuRef,
    at: usize,
    size: usize,
    count: usize,
    take_only: &[bool],
) {
    let from = ItemPlace::MenuSlot { menu, slot: at };
    let Some(resource) = from.resource(host) else {
        return;
    };
    let (first, len, reverse) = match at < size {
        true => (size, 36, true),
        false => (0, count, false),
    };
    let _ = host.transaction(|host, tx| {
        let mut left = from.amount(host);
        for merge in [true, false] {
            for i in 0..len {
                if left == 0 {
                    return Ok(());
                }
                let slot = if reverse {
                    first + len - 1 - i
                } else {
                    first + i
                };
                if !reverse && take_only.get(slot).copied().unwrap_or(false) {
                    continue;
                }
                let to = ItemPlace::MenuSlot { menu, slot };
                match to.resource(host) {
                    Some(here) if merge && here == resource => {}
                    None if !merge => {}
                    _ => continue,
                }
                let moved = to.insert(host, tx, &resource, left);
                if moved > 0 {
                    if from.extract(host, tx, &resource, moved) != moved {
                        return Err(());
                    }
                    left -= moved;
                }
            }
        }
        Ok(())
    });
}

#[cfg(test)]
pub(super) mod tests {
    pub(in crate::game) use super::super::native_entity_refs::tests::with_game as with_base_game;
    use super::super::native_item_places::tests::{guest, open_to_lan};
    use super::*;
    use horizon_client::containers::ModMenuType;
    use mod_api::{MenuReplace, MenuSlotBacking};

    struct Backpack;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Backpack {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let item = r.item_key("minecraft:shulker_box");
            r.item_container(&item, |_: &dyn mod_api::Host| Some(BOX_SIZE.get()));
            r.place_provider(BACK, std::sync::Arc::new(BackSlot));
        }
    }

    std::thread_local! {
        /// The box's slots, which a test shrinks (a mod's container sized by its own state).
        pub(in crate::game) static BOX_SIZE: std::cell::Cell<u32> = const { std::cell::Cell::new(27) };
    }

    /// An accessory mod's back slots ([`ItemPlace::Mod`]): back slot `key` is kept in the
    /// player's inventory slot 20 + `key`, which the menu also shows.
    const BACK: &str = "backpack_fixture:back";
    fn back_slot(key: u64) -> ItemPlace {
        ItemPlace::PlayerSlot {
            player: 123,
            slot: 20 + key as i32,
        }
    }
    struct BackSlot;
    impl mod_api::PlaceProvider for BackSlot {
        fn stack(&self, host: &mut dyn ServerHost, key: u64) -> Option<mod_api::ItemStack> {
            back_slot(key).stack(host)
        }
        fn insert(
            &self,
            host: &mut dyn ServerHost,
            tx: &mod_api::Transaction,
            key: u64,
            resource: &mod_api::ItemResource,
            amount: u32,
        ) -> u32 {
            back_slot(key).insert(host, tx, resource, amount)
        }
        fn extract(
            &self,
            host: &mut dyn ServerHost,
            tx: &mod_api::Transaction,
            key: u64,
            resource: &mod_api::ItemResource,
            amount: u32,
        ) -> u32 {
            back_slot(key).extract(host, tx, resource, amount)
        }
    }

    fn with_game(test: impl FnOnce(&mut Game<'_>)) {
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "backpack_fixture",
            Box::new(Backpack),
        )]
        .into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || with_base_game(test));
    }

    /// Guest 1 (UUID 123) holding a shulker box in hotbar slot 0 with 64 stone in inventory
    /// slot 9, and a 27-slot mod chest menu open: its window.
    pub(in crate::game) fn backpack_menu(game: &mut Game<'_>) -> i32 {
        open_to_lan(game);
        let mut player = guest(1);
        player.selected = 0;
        player.inventory[0] = Some(ItemStack::new("minecraft:shulker_box", 1));
        player.inventory[9] = Some(ItemStack::new("minecraft:stone", 64));
        game.lan.as_mut().unwrap().hub.guests.push(player);
        let host: &mut dyn ServerHost = game;
        host.open_menu(
            123,
            3,
            mod_api::Text::literal("pack"),
            Vec::new(),
            MenuReplace::CloseFirst,
        )
        .unwrap()
        .unwrap()
    }

    pub(in crate::game) fn held_slot(n: usize) -> ItemPlace {
        ItemPlace::Nested {
            parent: Box::new(ItemPlace::PlayerHand {
                player: 123,
                hand: Hand::Main,
            }),
            slot: n,
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_spectators_shift_click_on_a_backed_menu_moves_nothing() {
        with_game(|game| {
            let window = backpack_menu(game);
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            let player = menu.fields().player;
            let places: Vec<_> = (0..27)
                .map(|slot| MenuSlotPlace::HeldItem {
                    hand: Hand::Main,
                    slot,
                })
                .collect();
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, places),
                Ok(())
            );
            let lan = game.lan.as_mut().unwrap();
            let at = lan.hub.guests.iter().position(|g| g.uuid == 123).unwrap();
            lan.hub.guests.update(at, |guest| {
                guest.game_mode = horizon_client::lan::guest::SPECTATOR;
            });
            // Inventory slot 9 is menu slot 27: told to the mods, not moved into the box.
            assert!(!game.place_menu_click(123, window, 27, 0, 1));
            let host: &mut dyn ServerHost = game;
            assert_eq!(held_slot(0).amount(host), 0);
            assert_eq!(ItemPlace::MenuSlot { menu, slot: 27 }.amount(host), 64);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_shift_click_into_a_held_backpack_writes_through_its_handler() {
        with_game(|game| {
            let window = backpack_menu(game);
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            // Unbacked, the menu is the mod's own, as before.
            assert_eq!(menu.slot_backing(host, 0), Some(MenuSlotBacking::Native(0)));
            assert!(!game.place_menu_click(123, window, 27, 0, 1));

            let player = menu.fields().player;
            let places: Vec<_> = (0..27)
                .map(|slot| MenuSlotPlace::HeldItem {
                    hand: Hand::Main,
                    slot,
                })
                .collect();
            assert_eq!(
                game.player_back_mod_menu_slots(player, window + 1, places.clone()),
                Err(MenuSlotBackRefusal::NoPlayerOrWindow)
            );
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, places),
                Ok(())
            );
            let host: &mut dyn ServerHost = game;
            assert_eq!(
                menu.slot_backing(host, 0),
                Some(MenuSlotBacking::Place(MenuSlotPlace::HeldItem {
                    hand: Hand::Main,
                    slot: 0
                }))
            );

            // Inventory slot 9 is menu slot 27: a shift-click moves the stone into the box.
            assert!(game.place_menu_click(123, window, 27, 0, 1));
            let host: &mut dyn ServerHost = game;
            assert_eq!(held_slot(0).amount(host), 64);
            assert_eq!(ItemPlace::MenuSlot { menu, slot: 27 }.stack(host), None);
            assert_eq!(ItemPlace::MenuSlot { menu, slot: 0 }.amount(host), 64);

            // The box's own hotbar slot (menu slot 54) takes no click.
            assert!(game.place_menu_click(123, window, 54, 0, 0));
            let host: &mut dyn ServerHost = game;
            assert_eq!(menu.cursor().stack(host), None);
            let held = ItemPlace::PlayerHand {
                player: 123,
                hand: Hand::Main,
            };
            assert_eq!(held.amount(host), 1, "the box stays in the hand");

            // The box gone from the hand, the write's notice closes the menu once taken.
            let resource = held.resource(host).unwrap();
            let taken =
                host.transaction(|host, tx| Ok::<_, ()>(held.extract(host, tx, &resource, 1)));
            assert_eq!(taken, Ok(1));
            game.run_native_menu_events();
            let host: &mut dyn ServerHost = game;
            assert_eq!(host.menu(123, window), None);
        });
    }

    /// The guest's record, to change their hands as a packet or a command would.
    fn edit_guest(game: &mut Game<'_>, edit: impl FnOnce(&mut horizon_client::lan::guest::Guest)) {
        let guests = &mut game.lan.as_mut().unwrap().hub.guests;
        let index = guests.connection_index(1).unwrap();
        guests.update(index, edit);
    }

    /// Gives guest 1's open menu the type of a mod's menu with `slots` slots.
    fn as_mod_menu(
        game: &mut Game<'_>,
        slots: usize,
        crafting: Option<horizon_client::containers::ModCrafting>,
    ) {
        let kind: &'static ModMenuType = Box::leak(Box::new(ModMenuType {
            id: "test:small",
            slots,
            data_slots: 0,
            results: vec![],
            inputs: vec![],
            crafting,
            links: None,
            player_equipment: false,
        }));
        edit_guest(game, |guest| {
            guest.native_menu = vec![None; slots];
            let open = guest.menu.as_mut().unwrap();
            (open.size, open.mod_type) = (slots, Some(kind));
        });
    }

    /// Refuses stone in the menu's own first slot, and has a crafting recipe kind of its own.
    struct Fussy;
    #[mod_api::horizon_part]
    impl mod_api::MenuPart for Fussy {
        fn menu_slot_rules(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MenuSlotRulesEvent<'_>,
        ) {
            if (event.container, event.slot) == (mod_api::MenuContainer::Main, 0) {
                event.may_place = false;
            }
        }
    }
    impl mod_api::CraftingRecipeKind for Fussy {
        type Value = ();
        fn codec(&self) -> Option<mod_api::CraftingRecipeCodec<()>> {
            Some(mod_api::CraftingRecipeCodec::wire())
        }
        fn decode(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn write(&self, _: &()) -> Result<String, String> {
            Ok("{}".into())
        }
        fn matches(&self, _: &(), _: mod_api::CraftingGrid) -> bool {
            false
        }
        fn assemble(&self, _: &(), _: mod_api::CraftingGrid) -> Option<mod_api::ItemStack> {
            None
        }
    }
    struct FussyMod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for FussyMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.menu_part("minecraft:generic_9x3", Fussy);
            r.register_crafting_recipe_serializer("fussy", Fussy);
        }
    }
    fn with_fussy(test: impl FnOnce(&mut Game<'_>)) {
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("fussy", Box::new(FussyMod))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || with_base_game(test));
    }

    /// `menu_slot_rules` is asked about the slot the click is on.
    #[test]
    #[ignore = "daily"]
    fn a_mod_menu_of_one_slot_asks_its_part_about_that_slot() {
        with_fussy(|game| {
            let window = backpack_menu(game);
            as_mod_menu(game, 1, None);
            let menu = game.menu(123, window).unwrap();
            let stone = ItemStack::new("minecraft:stone", 1);
            assert_eq!(game.menu_slot_holds(menu, 0, &stone), Some(0));
            assert_eq!(game.menu_slot_holds(menu, 1, &stone), Some(64));
        });
    }

    /// The game makes no craft in a menu without a block, so it has none to refuse the result by.
    #[test]
    #[ignore = "daily"]
    fn a_blockless_crafting_menu_gives_up_its_result() {
        with_fussy(|game| {
            let window = backpack_menu(game);
            assert!(world_recipes!(game).has_mod_crafting());
            let crafting = horizon_client::containers::ModCrafting {
                grid: 0,
                size: 1,
                result: 1,
            };
            as_mod_menu(game, 2, Some(crafting));
            edit_guest(game, |guest| {
                guest.native_menu[1] = Some(ItemStack::new("minecraft:stone", 1));
            });
            let menu = game.menu(123, window).unwrap();
            let stone = ItemStack::new("minecraft:stone", 1);
            assert_eq!(game.menu_slot_gives(menu, 1), Some(true));
            assert_eq!(game.menu_slot_holds(menu, 1, &stone), Some(0));
        });
    }

    /// The slots after a mod menu's own are the player's, whatever number it declares.
    #[test]
    #[ignore = "daily"]
    fn a_mod_menu_of_one_slot_ends_with_the_last_hotbar_slot() {
        with_game(|game| {
            let window = backpack_menu(game);
            as_mod_menu(game, 1, None);
            let menu = game.menu(123, window).unwrap();
            let stone = ItemStack::new("minecraft:stone", 1);
            assert_eq!(game.menu_slot_holds(menu, 0, &stone), Some(64));
            assert_eq!(game.menu_slot_holds(menu, 36, &stone), Some(64));
            assert_eq!(game.menu_slot_holds(menu, 37, &stone), None);
        });
    }

    fn held_places(hand: Hand, slots: std::ops::Range<usize>) -> Vec<MenuSlotPlace> {
        slots
            .map(|slot| MenuSlotPlace::HeldItem { hand, slot })
            .collect()
    }

    /// Stone in the box, inventory slot 9 and the menu's own slots: un-backing keeps it at 64.
    fn stone(game: &mut Game<'_>, menu: MenuRef) -> u32 {
        let host: &mut dyn ServerHost = game;
        let boxed: u32 = (0..27).map(|n| held_slot(n).amount(host)).sum();
        let own: u32 = (0..27)
            .map(|slot| match menu.slot_backing(host, slot) {
                // A backed slot is a view of the box, already counted above.
                Some(MenuSlotBacking::Native(_)) => ItemPlace::MenuSlot { menu, slot }.amount(host),
                _ => 0,
            })
            .sum();
        let carried = ItemPlace::PlayerSlot {
            player: 123,
            slot: 9,
        }
        .amount(host);
        boxed + own + carried
    }

    #[test]
    #[ignore = "daily"]
    fn un_backing_or_shortening_empties_the_mirrored_slots_and_keeps_the_items_once() {
        with_game(|game| {
            let window = backpack_menu(game);
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            let player = menu.fields().player;
            let places = held_places(Hand::Main, 0..27);
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, places),
                Ok(())
            );
            assert!(game.place_menu_click(123, window, 27, 0, 1));
            assert_eq!(stone(game, menu), 64);
            // Shortened to slot 1 of the box: menu slot 0 shows that empty slot, the rest nothing.
            let places = held_places(Hand::Main, 1..2);
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, places),
                Ok(())
            );
            let host: &mut dyn ServerHost = game;
            assert_eq!(ItemPlace::MenuSlot { menu, slot: 0 }.amount(host), 0);
            assert_eq!(held_slot(0).amount(host), 64);
            assert_eq!(stone(game, menu), 64);
            // Un-backed: the menu's own slots hold no copy to take out.
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, Vec::new()),
                Ok(())
            );
            let host: &mut dyn ServerHost = game;
            assert_eq!(menu.slot_backing(host, 0), Some(MenuSlotBacking::Native(0)));
            assert_eq!(ItemPlace::MenuSlot { menu, slot: 0 }.stack(host), None);
            assert_eq!(stone(game, menu), 64);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_backing_names_why_it_refuses() {
        with_game(|game| {
            let window = backpack_menu(game);
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            let player = menu.fields().player;
            let back = |game: &mut Game<'_>, places| {
                game.player_back_mod_menu_slots(player, window, places)
            };
            assert_eq!(
                back(game, held_places(Hand::Main, 0..28)),
                Err(MenuSlotBackRefusal::TooManyPlaces)
            );
            // Nothing in the offhand: the second place names no storage.
            let mut places = held_places(Hand::Main, 0..1);
            places.extend(held_places(Hand::Off, 0..1));
            assert_eq!(
                back(game, places),
                Err(MenuSlotBackRefusal::PlaceUnresolved { index: 1 })
            );
            // A block's menu shows its block's slots: no backing is stored for it.
            edit_guest(game, |g| {
                g.menu.as_mut().unwrap().slots = Slots::Block((0, 64, 0));
            });
            assert_eq!(
                back(game, held_places(Hand::Main, 0..1)),
                Err(MenuSlotBackRefusal::UnsupportedMenu)
            );
            assert_eq!(game.menu_places_of(1), None);
        });
    }

    #[track_caller]
    fn put_stone(host: &mut dyn ServerHost) {
        let stone = ItemPlace::PlayerSlot {
            player: 123,
            slot: 9,
        }
        .resource(host)
        .unwrap();
        let put =
            host.transaction(|host, tx| Ok::<_, ()>(held_slot(4).insert(host, tx, &stone, 5)));
        assert_eq!(put, Ok(5));
    }

    #[test]
    #[ignore = "daily"]
    fn the_player_backs_their_menu_from_their_own_turn() {
        with_game(|game| {
            let window = backpack_menu(game);
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            let player = menu.fields().player;
            put_stone(host);
            // As a mod's `use_item` backs it: with the player swapped in for their turn.
            let backed = game.as_guest(1, |game| {
                game.player_back_mod_menu_slots(player, window, held_places(Hand::Main, 0..27))
            });
            assert_eq!(backed, Some(Ok(())));
            // The mirror is filled after the turn, with the box's contents.
            game.run_native_menu_events();
            let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            assert_eq!(guest.native_menu[4].as_ref().map(|s| s.count), Some(5));
            // And the menu's clicks go through the box: the 64 stone fill slot 4 up, the rest slot 0.
            assert!(game.place_menu_click(123, window, 27, 0, 1));
            let host: &mut dyn ServerHost = game;
            assert_eq!(
                (held_slot(4).amount(host), held_slot(0).amount(host)),
                (64, 5)
            );
        });
    }

    #[test]
    fn the_held_hands_are_the_selected_slot_and_the_offhand_40() {
        let mut inventory = vec![None; 41];
        inventory[3] = Some(ItemStack::new("minecraft:shulker_box", 1));
        let offhand = ItemStack::new("minecraft:stone", 1);
        let item = |held: (usize, Option<&ItemStack>)| (held.0, held.1.map(|s| s.item.to_string()));
        let main = item(held_in(&inventory, Some(&offhand), 3, Hand::Main));
        assert_eq!(main, (3, Some("minecraft:shulker_box".to_string())));
        let off = item(held_in(&inventory, Some(&offhand), 3, Hand::Off));
        assert_eq!(off, (40, Some("minecraft:stone".to_string())));
        assert_eq!(item(held_in(&inventory, None, 5, Hand::Main)), (5, None));
    }

    #[test]
    fn a_waiting_backing_queues_a_notice_once_per_window() {
        let backing = |window, noticed| {
            Some(MenuSlotPlaces {
                window,
                places: held_places(Hand::Main, 0..27),
                take_only: vec![false; 27],
                last_stacks: vec![None; 27],
                initialized: false,
                locked: Some(0),
                held: [None, None],
                mod_bound: Vec::new(),
                noticed,
                echo: false,
                refreshing: false,
                stirred: false,
            })
        };
        let mut entry = None;
        // A turn's first backing waits for a notice: one is queued.
        assert!(replace_backing(&mut entry, backing(1, true)));
        // A second one in the same turn: the queued notice looks at it too.
        assert!(!replace_backing(&mut entry, backing(1, true)));
        // Another window waits for its own.
        assert!(replace_backing(&mut entry, backing(2, true)));
        // A backing outside the turn fills the mirror itself, and takes the backing away.
        assert!(!replace_backing(&mut entry, backing(2, false)));
        assert!(!replace_backing(&mut entry, None));
        assert!(entry.is_none());
        // Once the notice is taken (`noticed` cleared), the next turn's backing queues again.
        entry = backing(1, false);
        assert!(replace_backing(&mut entry, backing(1, true)));
    }

    #[test]
    #[ignore = "daily"]
    fn backing_twice_in_one_turn_queues_one_notice() {
        with_game(|game| {
            let window = backpack_menu(game);
            let host: &mut dyn ServerHost = game;
            let player = host.menu(123, window).unwrap().fields().player;
            let backed = game.as_guest(1, |game| {
                let first =
                    game.player_back_mod_menu_slots(player, window, held_places(Hand::Main, 0..27));
                let second =
                    game.player_back_mod_menu_slots(player, window, held_places(Hand::Main, 0..27));
                (first, second)
            });
            assert_eq!(backed, Some((Ok(()), Ok(()))));
            let notices = game.lan.as_ref().unwrap().hub.native_menu_events.iter();
            let changed = notices
                .filter(|event| matches!(event, NativeMenuEvent::PlacesChanged { .. }))
                .count();
            assert_eq!(changed, 1);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_creative_shift_click_fills_the_held_backpack_not_a_copy() {
        with_game(|game| {
            let window = backpack_menu(game);
            edit_guest(game, |g| g.game_mode = 1);
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            let player = menu.fields().player;
            let places = held_places(Hand::Main, 0..27);
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, places),
                Ok(())
            );
            assert!(game.place_menu_click(123, window, 27, 0, 1));
            let host: &mut dyn ServerHost = game;
            assert_eq!(
                held_slot(0).amount(host),
                64,
                "the box in the hand holds it"
            );
            let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            let boxes = guest
                .inventory
                .iter()
                .flatten()
                .filter(|s| &*s.item == "minecraft:shulker_box")
                .count();
            assert_eq!(boxes, 1, "no second box");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_write_into_the_box_is_mirrored_at_its_notice() {
        with_game(|game| {
            let window = backpack_menu(game);
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            let player = menu.fields().player;
            let places = held_places(Hand::Main, 0..27);
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, places),
                Ok(())
            );
            let host: &mut dyn ServerHost = game;
            put_stone(host);
            let shown = |game: &Game<'_>| {
                let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
                guest.native_menu[4].as_ref().map(|s| s.count)
            };
            assert_eq!(shown(game), None, "mirrored after the write, not inside it");
            game.run_native_menu_events();
            assert_eq!(shown(game), Some(5));
        });
    }

    /// The bound stack replaced by `replace`, then a shift-click: the menu closes and the click
    /// moves nothing.
    fn replaced_closes(hand: Hand, replace: impl FnOnce(&mut horizon_client::lan::guest::Guest)) {
        with_game(|game| {
            let window = backpack_menu(game);
            if hand == Hand::Off {
                edit_guest(game, |g| g.offhand = g.inventory[0].take());
            }
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            let player = menu.fields().player;
            let places = held_places(hand, 0..27);
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, places),
                Ok(())
            );
            edit_guest(game, replace);
            assert!(game.place_menu_click(123, window, 27, 0, 1));
            let host: &mut dyn ServerHost = game;
            assert_eq!(host.menu(123, window), None);
            let carried = ItemPlace::PlayerSlot {
                player: 123,
                slot: 9,
            };
            assert_eq!(carried.amount(host), 64);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn another_stack_in_the_hand_closes_the_menu() {
        replaced_closes(Hand::Main, |g| {
            g.inventory[0] = Some(ItemStack::new("minecraft:red_shulker_box", 1));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn another_stack_in_the_offhand_closes_the_menu() {
        replaced_closes(Hand::Off, |g| {
            g.offhand = Some(ItemStack::new("minecraft:red_shulker_box", 1));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn another_hotbar_slot_selected_closes_the_menu() {
        replaced_closes(Hand::Main, |g| {
            g.inventory[1] = Some(ItemStack::new("minecraft:shulker_box", 1));
            g.selected = 1;
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_backpack_in_a_mod_place_backs_the_menu_never_goes_into_itself_and_closes_once_gone() {
        with_game(|game| {
            let window = backpack_menu(game);
            // The box worn in back slot 0 (inventory slot 20, menu slot 38) instead of held.
            edit_guest(game, |g| g.inventory[20] = g.inventory[0].take());
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            let player = menu.fields().player;
            let places: Vec<_> = (0..27)
                .map(|slot| MenuSlotPlace::ModItem {
                    provider: BACK,
                    key: 0,
                    slot,
                })
                .collect();
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, places),
                Ok(())
            );

            // Inventory slot 9 is menu slot 27: a shift-click moves the stone into the box.
            assert!(game.place_menu_click(123, window, 27, 0, 1));
            let in_box = ItemPlace::Nested {
                parent: Box::new(back_slot(0)),
                slot: 0,
            };
            let host: &mut dyn ServerHost = game;
            assert_eq!(in_box.amount(host), 64);
            assert_eq!(ItemPlace::MenuSlot { menu, slot: 0 }.amount(host), 64);

            // Taking the box out of its place, onto the cursor or into itself, is undone.
            for mode in [0, 1] {
                assert!(game.place_menu_click(123, window, 38, 0, mode));
                let host: &mut dyn ServerHost = game;
                assert_eq!(back_slot(0).amount(host), 1, "the box stays in its place");
                assert_eq!(menu.cursor().stack(host), None);
                assert_eq!(in_box.amount(host), 64);
                assert!(host.menu(123, window).is_some());
            }

            // The box gone from its place, the write's notice closes the menu once taken.
            let host: &mut dyn ServerHost = game;
            let worn = ItemPlace::Mod {
                provider: BACK,
                key: 0,
            };
            let resource = worn.resource(host).unwrap();
            let taken =
                host.transaction(|host, tx| Ok::<_, ()>(worn.extract(host, tx, &resource, 1)));
            assert_eq!(taken, Ok(1));
            game.run_native_menu_events();
            let host: &mut dyn ServerHost = game;
            assert_eq!(host.menu(123, window), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_click_once_a_place_no_longer_resolves_closes_the_menu_and_moves_nothing() {
        with_game(|game| {
            let window = backpack_menu(game);
            edit_guest(game, |g| g.inventory[20] = g.inventory[0].take());
            let host: &mut dyn ServerHost = game;
            let menu = host.menu(123, window).unwrap();
            let player = menu.fields().player;
            // Menu slot 0 shows the box's slot 1, menu slot 1 its slot 0.
            let places = [1, 0]
                .map(|slot| MenuSlotPlace::ModItem {
                    provider: BACK,
                    key: 0,
                    slot,
                })
                .to_vec();
            assert_eq!(
                game.player_back_mod_menu_slots(player, window, places),
                Ok(())
            );
            // The box shrinks to one slot, the same stack in its place: menu slot 0 names none.
            BOX_SIZE.set(1);
            assert!(game.place_menu_click(123, window, 27, 0, 1));
            BOX_SIZE.set(27);
            let host: &mut dyn ServerHost = game;
            assert_eq!(host.menu(123, window), None, "the menu closed");
            let in_box = ItemPlace::Nested {
                parent: Box::new(back_slot(0)),
                slot: 0,
            };
            assert_eq!(in_box.amount(host), 0, "nothing went into the box");
            let carried = ItemPlace::PlayerSlot {
                player: 123,
                slot: 9,
            };
            assert_eq!(
                carried.amount(host),
                64,
                "the stone stayed in the inventory"
            );
        });
    }
}
