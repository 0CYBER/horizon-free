//! Another player's inventories for server mods:
//! what an operator's `/invsee` or `/endersee` needs. A player online is read
//! and changed live; a player who isn't on the server is read from, and
//! written to, their file (`players/data/<uuid>.dat`, as the server saves
//! it), never while they are logging in or out, dead or swapped in. One stack moves
//! at a time, checked against what the mod last showed, so a menu built on
//! these never copies or loses an item. Server menus are in `native_menus.rs`;
//! maps a mod draws in `player_send_map` below.
use super::{Game, api_values::TryIntoApi, commands::Target};
use horizon_client::{
    items::ItemStack,
    lan::{guest::Guest, playerdata},
    save::{
        BODY_SLOT, Level, SADDLE_SLOT, encode_dat_checked, read_player_dat, write_dat_bytes_fenced,
    },
};
use horizon_core::{
    nbt::{JavaString, Tag},
    provenance::{Actor, Cause, Location, StackId, Transaction, with_disk_codec},
};
use horizon_protocol::packets::{
    Empty,
    play::{self, Clientbound as C, DialogHolder},
};
use mod_api::{
    __private::game::Fields, PlayerInventoryError as Error, PlayerInventoryKind,
    PlayerInventoryMove, PlayerInventorySnapshot, PlayerRef, TransactionLifecycle,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};

/// Per-(world, UUID) locks serializing offline playerdata read-modify-write mutations across
/// concurrent regions so two regions cannot both read the same `.dat` stack, pass the expected
/// check, and duplicate items into live recipients.
static OFFLINE_INVENTORY_LOCKS: LazyLock<Mutex<HashMap<(PathBuf, u128), Weak<Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn offline_inventory_lock(world_root: &Path, uuid: u128) -> Arc<Mutex<()>> {
    let mut map = OFFLINE_INVENTORY_LOCKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = (world_root.to_path_buf(), uuid);
    if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    if map.len() > 256 {
        map.retain(|_, v| v.strong_count() > 0);
    }
    let lock = Arc::new(Mutex::new(()));
    map.insert(key, Arc::downgrade(&lock));
    lock
}

pub(in crate::game) fn with_offline_inventory_locks<R>(
    world_root: &Path,
    uuids: &[u128],
    f: impl FnOnce() -> R,
) -> R {
    let mut sorted = uuids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let locks: Vec<Arc<Mutex<()>>> = sorted
        .into_iter()
        .map(|uuid| offline_inventory_lock(world_root, uuid))
        .collect();
    let _guards: Vec<_> = locks
        .iter()
        .map(|l| l.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
        .collect();
    f()
}

/// Which of the two inventories to inspect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeInventoryKind {
    /// The player's main inventory, armour and offhand.
    Player,
    /// The player's ender chest.
    Ender,
}

impl NativeInventoryKind {
    pub(crate) fn size(self) -> usize {
        match self {
            Self::Player => 41,
            Self::Ender => 27,
        }
    }
}

impl From<PlayerInventoryKind> for NativeInventoryKind {
    fn from(kind: PlayerInventoryKind) -> Self {
        match kind {
            PlayerInventoryKind::Player => Self::Player,
            PlayerInventoryKind::Ender => Self::Ender,
            _ => unreachable!("unsupported player inventory"),
        }
    }
}

/// The legacy inventory record kept available to declared internals users.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeInventory {
    pub slots: Vec<Option<ItemStack>>,
    pub online: bool,
}

/// `Level.inventory`'s slot numbers, including the two extra equipment slots kept in the file.
fn file_slot(i: usize) -> Option<u8> {
    match i {
        0..36 => Some(i as u8),
        36..40 => Some(100 + (i - 36) as u8),
        40 => Some(150),
        41 => Some(BODY_SLOT),
        42 => Some(SADDLE_SLOT),
        _ => None,
    }
}

/// Where the ledger finds slot `i` of player `uuid`'s inventory of `kind`: a file's slot numbers
/// are the ones a player's census uses.
fn slot_location(uuid: u128, kind: NativeInventoryKind, i: usize) -> Option<Location> {
    match kind {
        NativeInventoryKind::Player => file_slot(i).map(|slot| Location::PlayerSlot {
            player: uuid,
            slot: u16::from(slot),
        }),
        NativeInventoryKind::Ender => Some(Location::EnderChest {
            player: uuid,
            slot: i as u16,
        }),
    }
}

fn guest_slots(g: &Guest, kind: NativeInventoryKind) -> Vec<Option<ItemStack>> {
    match kind {
        NativeInventoryKind::Player => {
            let mut s = g.inventory.clone();
            s.resize(36, None);
            // `armor` is head first.
            s.extend([3, 2, 1, 0].map(|i| g.armor[i].clone()));
            s.push(g.offhand.clone());
            s
        }
        NativeInventoryKind::Ender => {
            let mut s = g.ender_items.clone();
            s.resize(kind.size(), None);
            s
        }
    }
}

fn set_guest_slots(g: &mut Guest, kind: NativeInventoryKind, mut s: Vec<Option<ItemStack>>) {
    match kind {
        NativeInventoryKind::Player => {
            g.offhand = s.pop().flatten();
            for (k, i) in [3, 2, 1, 0].into_iter().enumerate() {
                g.armor[i] = s[36 + k].take();
            }
            s.truncate(36);
            g.inventory = s;
        }
        NativeInventoryKind::Ender => g.ender_items = s,
    }
}

fn level_inventory(level: &Level, size: usize) -> Vec<Option<ItemStack>> {
    let mut slots = vec![None; size];
    for (slot, item, count, damage) in &level.inventory {
        if let Some(i) = (0..size).find(|&i| file_slot(i) == Some(*slot)) {
            slots[i] = Some(ItemStack {
                stack_id: level
                    .inventory_provenance
                    .as_ref()
                    .and_then(|ids| ids.get(slot))
                    .copied()
                    .unwrap_or(StackId::NONE),
                item: item.as_str().into(),
                count: *count,
                damage: *damage,
                extra: level.inventory_components.get(slot).cloned(),
            });
        }
    }
    slots
}

fn level_slots(level: &Level, kind: NativeInventoryKind) -> Vec<Option<ItemStack>> {
    match kind {
        NativeInventoryKind::Player => level_inventory(level, kind.size()),
        NativeInventoryKind::Ender => {
            let mut s = level.ender_items.clone();
            s.resize(kind.size(), None);
            s
        }
    }
}

fn set_level_slots(level: &mut Level, kind: NativeInventoryKind, s: Vec<Option<ItemStack>>) {
    match kind {
        NativeInventoryKind::Player => {
            let edited = |slot| (0..41).any(|i| file_slot(i) == Some(slot));
            level.inventory.retain(|(slot, ..)| !edited(*slot));
            level.inventory_components.retain(|slot, _| !edited(*slot));
            if let Some(ids) = &mut level.inventory_provenance {
                ids.retain(|slot, _| !edited(*slot));
            }
            for (i, stack) in s.into_iter().enumerate() {
                if let (Some(slot), Some(st)) = (file_slot(i), stack) {
                    level
                        .inventory
                        .push((slot, st.item.to_string(), st.count, st.damage));
                    if st.stack_id.is_tracked() {
                        level
                            .inventory_provenance
                            .get_or_insert_with(Default::default)
                            .insert(slot, st.stack_id);
                    }
                    if let Some(extra) = st.extra {
                        level.inventory_components.insert(slot, extra);
                    }
                }
            }
        }
        NativeInventoryKind::Ender => level.ender_items = s,
    }
}

struct SavedPlayer {
    level: Box<Level>,
    backup_only: bool,
}

/// Keep the whole player compound and remember which file supplied it.
fn read_level(world: &Path, uuid: u128) -> Option<SavedPlayer> {
    let file = playerdata::path(world, uuid);
    let read = |path: &Path| read_player_dat(path).filter(|tag| matches!(tag, Tag::Compound(_)));
    let (tag, backup_only) = match read(&file) {
        Some(tag) => (tag, false),
        None => (read(&file.with_extension("dat_old"))?, true),
    };
    let mut level = Box::new(Level::default());
    with_disk_codec(|| level.read_player(&tag));
    level.player_extra = Some(tag);
    Some(SavedPlayer { level, backup_only })
}

/// Overlay only the edited inventories onto the loaded player file.
fn saved_inventory_tag(level: &Level, edit_player: bool, edit_ender: bool) -> Tag {
    let written = level.player_tag();
    let Some(Tag::Compound(mut original)) = level.player_extra.clone() else {
        return written;
    };
    let keys = [
        ("Inventory", edit_player),
        ("equipment", edit_player),
        ("EnderItems", edit_ender),
    ];
    for (key, edited) in keys {
        if edited {
            let name = JavaString::from(key);
            if let Some(tag) = written.get(key) {
                original.insert(name, tag.clone());
            } else {
                original.remove(&name);
            }
        }
    }
    Tag::Compound(original)
}

/// `may_write`: whether the file may still be changed ([`Game::may_change_file`]). Once it may not, nothing is written
/// (`LoggingIn`).
fn write_inventories(
    file: &Path,
    level: &Level,
    edit_player: bool,
    edit_ender: bool,
    may_write: impl Fn() -> bool,
) -> Result<(), Error> {
    with_disk_codec(|| {
        let tag = saved_inventory_tag(level, edit_player, edit_ender);
        let bytes = encode_dat_checked(tag, |planned, saved| {
            // The disk codec can change nested data without failing. Check the
            // serialized inventories, including whichever inventory we left alone.
            if ["Inventory", "equipment", "EnderItems"]
                .into_iter()
                .any(|key| planned.get(key) != saved.get(key))
            {
                return false;
            }
            let mut kept = Level::default();
            kept.read_player(saved);
            (!edit_player || slots_saved(level_inventory(level, 43), level_inventory(&kept, 43)))
                && (!edit_ender
                    || slots_saved(
                        level_slots(level, NativeInventoryKind::Ender),
                        level_slots(&kept, NativeInventoryKind::Ender),
                    ))
        })
        .ok_or(Error::Unsaveable)?;
        match write_dat_bytes_fenced(file, &bytes, false, may_write) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::LoggingIn),
            Err(e) => Err(Error::File(e.to_string())),
        }
    })
}

fn slots_saved(planned: Vec<Option<ItemStack>>, kept: Vec<Option<ItemStack>>) -> bool {
    planned.len() == kept.len()
        && planned
            .iter()
            .zip(&kept)
            .all(|(planned, kept)| match (planned, kept) {
                (Some(planned), Some(kept)) => {
                    if !planned.matches_saved(kept) {
                        return false;
                    }
                    let mut planned_ids = Vec::new();
                    let mut kept_ids = Vec::new();
                    planned.visit_provenance(&mut |id| planned_ids.push(id.raw()));
                    kept.visit_provenance(&mut |id| kept_ids.push(id.raw()));
                    planned_ids == kept_ids
                }
                (None, None) => true,
                _ => false,
            })
}

/// Where one side of a move lives while it is made.
enum Side {
    /// A guest's index in the hub.
    Live(usize),
    /// A player's file, read.
    File(SavedPlayer),
}

/// Another player's inventories, for server mods.
impl Game<'_> {
    /// A player's live or saved inventory for native internals callers.
    #[allow(dead_code, reason = "published native internal")]
    pub(super) fn native_inventory(
        &self,
        uuid: u128,
        kind: NativeInventoryKind,
    ) -> Result<NativeInventory, String> {
        let side = self.native_inventory_side(uuid)?;
        Ok(self.inventory_snapshot(side, kind))
    }

    #[allow(dead_code, reason = "published native internal")]
    fn native_inventory_side(&self, uuid: u128) -> Result<Side, String> {
        self.inventory_side(uuid).map_err(|error| error.to_string())
    }

    fn inventory_snapshot(&self, side: Side, kind: NativeInventoryKind) -> NativeInventory {
        let (slots, online) = match side {
            Side::Live(i) => {
                let host = self.lan.as_ref().expect("live");
                (guest_slots(&host.hub.guests[i], kind), true)
            }
            Side::File(saved) => (level_slots(&saved.level, kind), false),
        };
        NativeInventory { slots, online }
    }

    pub(super) fn server_player_inventory(
        &mut self,
        uuid: u128,
        kind: PlayerInventoryKind,
    ) -> Result<PlayerInventorySnapshot, Error> {
        self.finish_inventory_autosaves(&[uuid])?;
        let side = self.inventory_side(uuid)?;
        let NativeInventory { slots, online } = self.inventory_snapshot(side, kind.into());
        let held = self.native_provenance_held();
        let slots = super::api_values::with_mod_held(held, || slots.try_into_api())
            .map_err(|_| Error::InvalidStack)?;
        Ok(PlayerInventorySnapshot::new(slots, online))
    }

    fn finish_inventory_autosaves(&mut self, players: &[u128]) -> Result<(), Error> {
        let host = self.lan.as_ref().ok_or(Error::NoServer)?;
        // A player another region holds is live there: neither their file nor this game's guests are theirs.
        // Local guests take precedence so a stale remote `seen.players` report right after a handoff
        // cannot reject a player who is already held locally.
        if players.iter().any(|&uuid| {
            !host.hub.guests.iter().any(|g| g.uuid == uuid)
                && (host.hub.far_player(uuid).is_some()
                    || self.away_server_players().any(|p| p.uuid == uuid))
        }) {
            return Err(Error::Elsewhere);
        }
        if players
            .iter()
            .any(|&uuid| host.hub.player_logout_pending(uuid))
        {
            return Err(Error::LoggingIn);
        }
        if players
            .iter()
            .any(|&uuid| !host.hub.guests.iter().any(|g| g.uuid == uuid))
        {
            self.drain_player_writes(true)
                .map_err(|e| Error::File(e.to_string()))?;
        }
        Ok(())
    }

    /// Whether the file of `uuid` may be changed: they are away, and the watchdog has not let this region go, whose
    /// players then lose the other half of the change.
    fn may_change_file(&self, uuid: u128) -> bool {
        !self.region_abandoned()
            && (self.lan.as_ref()).is_some_and(|host| !host.hub.lan.shared.has_player(uuid))
    }

    fn inventory_side(&self, uuid: u128) -> Result<Side, Error> {
        let Some(host) = self.lan.as_ref() else {
            return Err(Error::NoServer);
        };
        if host.hub.player_logout_pending(uuid) {
            return Err(Error::LoggingIn);
        }
        if let Some(i) = host.hub.guests.iter().position(|g| g.uuid == uuid) {
            let g = &host.hub.guests[i];
            return if !g.placed {
                Err(Error::LoggingIn)
            } else if g.dead {
                Err(Error::Dead)
            } else if !matches!(
                self.player(uuid)
                    .and_then(|player| self.native_entity_target(player.entity())),
                Some(Target::Guest(_))
            ) {
                Err(Error::SwappedOut)
            } else {
                Ok(Side::Live(i))
            };
        }
        if host.hub.far_player(uuid).is_some() || self.away_server_players().any(|p| p.uuid == uuid)
        {
            return Err(Error::Elsewhere);
        }
        // A login in another region that is not in the world yet: no list of players has them, but that region has
        // read their file, or is about to.
        if host.hub.lan.shared.has_player(uuid) {
            return Err(Error::LoggingIn);
        }
        if host.hub.player_logout_save_failed(uuid) {
            return Err(Error::File("the player's last logout save failed".into()));
        }
        if self.world_root.as_os_str().is_empty() {
            return Err(Error::NoWorld);
        }
        read_level(&self.world_root, uuid)
            .map(Side::File)
            .ok_or(Error::NoSavedPlayer)
    }

    /// Moves the stack in slot `from_slot` of `from`'s inventory `from_kind`,
    /// which must still be exactly `expected`, into `to`'s inventory
    /// `to_kind` where it fits whole (onto equal stacks first, then empty
    /// slots; for `Player`, the 36 main slots, never armour or off hand), or
    /// nothing moves and the Err says why. Each side is live or its file
    /// (`server_player_inventory`); at most one may be a file, which is written
    /// before the live side changes. Their screens follow with the tick's
    /// sync.
    #[allow(dead_code, reason = "published native internal")]
    pub(super) fn native_move_stack(
        &mut self,
        from: (u128, NativeInventoryKind, usize),
        expected: &ItemStack,
        to: (u128, NativeInventoryKind),
    ) -> Result<(), String> {
        self.move_inventory_stack(from, to, |stack| Ok(stack == expected))
            .map_err(|error| error.to_string())
    }

    pub(super) fn server_move_inventory_stack(
        &mut self,
        request: &PlayerInventoryMove,
    ) -> Result<(), Error> {
        if self.transaction_lifecycle() != TransactionLifecycle::None {
            return Err(Error::Transaction);
        }
        let (from_uuid, from_kind, from_slot) = request.from;
        let (to_uuid, to_kind) = request.to;
        self.move_inventory_stack(
            (from_uuid, from_kind.into(), from_slot as usize),
            (to_uuid, to_kind.into()),
            |stack| {
                let stack = stack
                    .clone()
                    .try_into_api()
                    .map_err(|_| Error::InvalidStack)?;
                Ok(stack == request.expected)
            },
        )
    }

    /// The side of one player for a single-inventory change: live here, or their file, never one another
    /// region holds and never a backup that a write would replace.
    fn single_side(&self, uuid: u128) -> Result<Side, Error> {
        if self.transaction_lifecycle() != TransactionLifecycle::None {
            return Err(Error::Transaction);
        }
        let side = self.inventory_side(uuid)?;
        if matches!(&side, Side::File(saved) if saved.backup_only) {
            return Err(Error::BackupOnly);
        }
        Ok(side)
    }

    /// Writes `slots` as `uuid`'s inventory `kind` on `side`: the file first, or the live guest.
    fn store_single_side(
        &mut self,
        side: Side,
        kind: NativeInventoryKind,
        uuid: u128,
        slots: Vec<Option<ItemStack>>,
    ) -> Result<(), Error> {
        match side {
            Side::Live(i) => {
                let host = self.lan.as_mut().expect("live");
                host.hub
                    .guests
                    .update(i, |g| set_guest_slots(g, kind, slots));
                Ok(())
            }
            Side::File(mut saved) => {
                set_level_slots(&mut saved.level, kind, slots);
                write_inventories(
                    &playerdata::path(&self.world_root, uuid),
                    &saved.level,
                    kind == NativeInventoryKind::Player,
                    kind == NativeInventoryKind::Ender,
                    || self.may_change_file(uuid),
                )
            }
        }
    }

    /// Takes the stack in slot `slot` of `uuid`'s inventory `kind` out of it when it is exactly `expected`,
    /// and puts it nowhere: the half of a move whose other half is in another region (`Elsewhere` for a
    /// player another region holds).
    pub(super) fn server_take_inventory_stack(
        &mut self,
        uuid: u128,
        kind: PlayerInventoryKind,
        slot: u32,
        expected: &ItemStack,
    ) -> Result<(), Error> {
        if self.transaction_lifecycle() != TransactionLifecycle::None {
            return Err(Error::Transaction);
        }
        // Drain autosave completions and their synchronous mod listeners before taking the
        // per-UUID offline inventory mutex so a listener reentering the inventory API cannot
        // deadlock on the same mutex.
        self.finish_inventory_autosaves(&[uuid])?;
        let world_root = self.world_root.clone();
        with_offline_inventory_locks(&world_root, &[uuid], || {
            let kind = kind.into();
            let side = self.single_side(uuid)?;
            let mut slots = match &side {
                Side::Live(i) => {
                    guest_slots(&self.lan.as_ref().expect("live").hub.guests[*i], kind)
                }
                Side::File(saved) => level_slots(&saved.level, kind),
            };
            let cell = slots.get_mut(slot as usize).ok_or(Error::StackChanged)?;
            let stack = cell.take().ok_or(Error::StackChanged)?;
            if stack != *expected {
                return Err(Error::StackChanged);
            }
            self.store_single_side(side, kind, uuid, slots)
        })
    }

    /// Puts `stack` into `uuid`'s inventory `kind` where it fits whole, onto equal stacks first and then empty
    /// slots (the 36 main slots, or the ender chest's 27): the other half of `server_take_inventory_stack`.
    pub(super) fn server_give_inventory_stack(
        &mut self,
        uuid: u128,
        kind: PlayerInventoryKind,
        stack: &ItemStack,
    ) -> Result<(), Error> {
        if self.transaction_lifecycle() != TransactionLifecycle::None {
            return Err(Error::Transaction);
        }
        self.finish_inventory_autosaves(&[uuid])?;
        let world_root = self.world_root.clone();
        with_offline_inventory_locks(&world_root, &[uuid], || {
            let kind = kind.into();
            let side = self.single_side(uuid)?;
            let mut slots = match &side {
                Side::Live(i) => {
                    guest_slots(&self.lan.as_ref().expect("live").hub.guests[*i], kind)
                }
                Side::File(saved) => level_slots(&saved.level, kind),
            };
            let room = match kind {
                NativeInventoryKind::Player => 36,
                NativeInventoryKind::Ender => 27,
            };
            let max = |s: &ItemStack| s.max_stack_size(self.items());
            if !super::native_menus::fit(&mut slots[..room], std::slice::from_ref(stack), &max) {
                return Err(Error::NoRoom);
            }
            self.store_single_side(side, kind, uuid, slots)
        })
    }

    fn move_inventory_stack(
        &mut self,
        from: (u128, NativeInventoryKind, usize),
        to: (u128, NativeInventoryKind),
        matches: impl FnOnce(&ItemStack) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        let (from_uuid, from_kind, _) = from;
        let (to_uuid, to_kind) = to;
        if from_uuid == to_uuid && from_kind == to_kind {
            return Err(Error::SameInventory);
        }
        self.finish_inventory_autosaves(&[from_uuid, to_uuid])?;
        let world_root = self.world_root.clone();
        with_offline_inventory_locks(&world_root, &[from_uuid, to_uuid], || {
            self.move_inventory_stack_locked(from, to, matches)
        })
    }

    fn move_inventory_stack_locked(
        &mut self,
        from: (u128, NativeInventoryKind, usize),
        to: (u128, NativeInventoryKind),
        matches: impl FnOnce(&ItemStack) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        let (from_uuid, from_kind, from_slot) = from;
        let (to_uuid, to_kind) = to;
        let a = self.inventory_side(from_uuid)?;
        let b = if from_uuid == to_uuid {
            None
        } else {
            Some(self.inventory_side(to_uuid)?)
        };
        if matches!(a, Side::File(_)) && matches!(b, Some(Side::File(_))) {
            return Err(Error::BothAway);
        }
        if [&a]
            .into_iter()
            .chain(b.as_ref())
            .any(|side| matches!(side, Side::File(saved) if saved.backup_only))
        {
            return Err(Error::BackupOnly);
        }
        let max = |s: &ItemStack| s.max_stack_size(self.items());
        let read = |side: &Side, kind| match side {
            Side::Live(i) => guest_slots(&self.lan.as_ref().expect("live").hub.guests[*i], kind),
            Side::File(saved) => level_slots(&saved.level, kind),
        };
        let mut src = read(&a, from_kind);
        let mut dst = read(b.as_ref().unwrap_or(&a), to_kind);
        let before = [src.clone(), dst.clone()];
        let source = src.get_mut(from_slot).ok_or(Error::StackChanged)?;
        let stack = source.take().ok_or(Error::StackChanged)?;
        if !matches(&stack)? {
            return Err(Error::StackChanged);
        }
        let room = match to_kind {
            NativeInventoryKind::Player => 36,
            NativeInventoryKind::Ender => 27,
        };
        if !super::native_menus::fit(&mut dst[..room], std::slice::from_ref(&stack), &max) {
            return Err(Error::NoRoom);
        }
        // The file first: when it can't be written, nothing has moved.
        let world = self.world_root.clone();
        let write =
            |side: Side, kind, slots: Vec<Option<ItemStack>>, uuid, other| -> Result<Side, Error> {
                if let Side::File(mut saved) = side {
                    set_level_slots(&mut saved.level, kind, slots);
                    write_inventories(
                        &playerdata::path(&world, uuid),
                        &saved.level,
                        kind == NativeInventoryKind::Player
                            || other == Some(NativeInventoryKind::Player),
                        kind == NativeInventoryKind::Ender
                            || other == Some(NativeInventoryKind::Ender),
                        || self.may_change_file(uuid),
                    )?;
                    return Ok(Side::File(saved));
                }
                Ok(side)
            };
        let (a, b) = match b {
            None => {
                // Two inventories of one player: their file or live.
                let mut both = a;
                if let Side::File(saved) = &mut both {
                    set_level_slots(&mut saved.level, from_kind, src.clone());
                }
                let both = write(both, to_kind, dst.clone(), from_uuid, Some(from_kind))?;
                (both, None)
            }
            Some(b) if matches!(b, Side::File(_)) => {
                let b = write(b, to_kind, dst.clone(), to_uuid, None)?;
                (a, Some(b))
            }
            Some(b) => {
                let a = write(a, from_kind, src.clone(), from_uuid, None)?;
                (a, Some(b))
            }
        };
        // A live inventory reports its change at the end of the turn, a file never: the ledger
        // is told of the move itself, or a stack leaving a file it sealed collides with it.
        if matches!(a, Side::File(_)) || matches!(b, Some(Side::File(_))) {
            let sides = [(from_uuid, from_kind), (to_uuid, to_kind)];
            self.report_inventory_move(sides, &before, [&src, &dst]);
        }
        let host = self.lan.as_mut().expect("checked");
        if let Side::Live(i) = a {
            host.hub
                .guests
                .update(i, |g| set_guest_slots(g, from_kind, src));
            if b.is_none() {
                host.hub
                    .guests
                    .update(i, |g| set_guest_slots(g, to_kind, dst));
                return Ok(());
            }
        }
        if let Some(Side::Live(i)) = b {
            host.hub
                .guests
                .update(i, |g| set_guest_slots(g, to_kind, dst));
        }
        Ok(())
    }

    /// The ledger's record of a move between two inventories, `sides`, as their slots were and are.
    fn report_inventory_move(
        &self,
        sides: [(u128, NativeInventoryKind); 2],
        before: &[Vec<Option<ItemStack>>; 2],
        after: [&[Option<ItemStack>]; 2],
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(provenance) = host.hub.provenance_host() else {
            return;
        };
        let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let held = |slots: [&[Option<ItemStack>]; 2]| {
            let mut view = provenance.snapshot(&max_stack);
            for ((uuid, kind), slots) in sides.into_iter().zip(slots) {
                for (i, stack) in slots.iter().enumerate() {
                    if let (Some(at), Some(stack)) = (slot_location(uuid, kind, i), stack) {
                        view.stack(at, &mut stack.clone());
                    }
                }
            }
            view.finish()
        };
        let before = held([&before[0], &before[1]]);
        let after = held(after);
        provenance.transaction(
            &Transaction::new(host.hub.ticks, Actor::Mod, Cause::ModWrite)
                .before(&before)
                .after(&after),
        );
    }

    /// Sends the player `uuid` the whole picture of map `map_id`: 128 x 128
    /// colours (`MapColor` ids times 4 plus the shade, row by row), scale 0,
    /// locked, no decorations, as `ClientboundMapItemDataPacket`. A filled
    /// map the mod gives with that `minecraft:map_id` then shows it in hand
    /// and in item frames; the server keeps nothing (a map id with no saved
    /// map is never sent again by the game), so send it again after the
    /// player joins. Use ids far from the world's own (they count up from 0).
    /// False for a player not here, or `colors` not 16384 long.
    pub(super) fn player_send_map(
        &mut self,
        player: PlayerRef,
        map_id: i32,
        colors: &[u8],
    ) -> bool {
        use horizon_protocol::packets::play::{Clientbound, MapItemData, MapPatch};
        if self.player_is_fake(player) != Some(false) || colors.len() != 128 * 128 {
            return false;
        }
        self.native_send(
            player.fields().uuid,
            Clientbound::MapItemData(MapItemData {
                map_id,
                scale: 0,
                locked: true,
                decorations: None,
                patch: Some(MapPatch {
                    width: 128,
                    height: 128,
                    start_x: 0,
                    start_y: 0,
                    colors: colors.to_vec(),
                }),
            }),
        )
    }
    /// Opens `dialog` on the player's screen, sent inline as `/dialog show`
    /// does for a dialog written out. False for a player not here, a fake
    /// player and on a client, and for a dialog the client could not read (a
    /// type or field `Dialog.DIRECT_CODEC` fails on, or one that does not
    /// survive being written to the wire): vanilla's client leaves the game on
    /// such a packet, so nothing is sent.
    pub(super) fn player_show_dialog(
        &mut self,
        player: PlayerRef,
        dialog: &horizon_core::nbt::Compound,
    ) -> bool {
        let tag = Tag::Compound(dialog.clone());
        if horizon_client::dialog::Dialog::parse(&tag).is_none() {
            return false;
        }
        let packet = C::ShowDialog(play::ShowDialog {
            dialog: DialogHolder::Direct(tag),
        });
        if !survives_the_wire(&packet) {
            return false;
        }
        self.send_dialog_packet(player, packet)
    }
    /// Opens the dialog `id` of the `minecraft:dialog` registry on the
    /// player's screen. False for an id the registry doesn't have, and as
    /// `player_show_dialog`.
    pub(super) fn player_show_dialog_id(&mut self, player: PlayerRef, id: &str) -> bool {
        let Some(dialog) = self.registry_dialog(id) else {
            return false;
        };
        self.send_dialog_packet(player, C::ShowDialog(play::ShowDialog { dialog }))
    }
    /// Closes the dialog the player's client shows (`ServerPlayer.closeDialog`).
    pub(super) fn player_clear_dialog(&mut self, player: PlayerRef) -> bool {
        self.send_dialog_packet(player, C::ClearDialog(Empty))
    }
    /// Sends to a real connected player, found by the hub's record so that a player
    /// whose body a nested player turn has displaced still gets it.
    fn send_dialog_packet(&mut self, player: PlayerRef, packet: C) -> bool {
        let real = if self.native_acting_player() == Some(player) {
            !self.lan_acting_fake
        } else {
            self.online_player_record(player)
                .is_some_and(|guest| !guest.is_fake())
        };
        real && self.native_send(player.uuid(), packet)
    }
}

/// Whether `packet` reads back as itself from the bytes it is written to: a tag too
/// deep or too large for the wire is written as no tag, which a client cannot read.
fn survives_the_wire(packet: &C) -> bool {
    let body = packet.encode();
    let mut reader = horizon_protocol::buf::Reader::new(&body);
    let Ok(id) = reader.varint() else {
        return false;
    };
    C::decode(id, reader.rest()).is_ok_and(|read| &read == packet)
}

#[cfg(test)]
mod tests {
    use super::{super::native_guest_turn_tests::with_guests, *};
    use horizon_client::save::{read_dat, write_dat};
    use std::{fs, sync::Arc};

    fn stack(item: &str, count: u32) -> ItemStack {
        ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.into(),
            count,
            damage: 0,
            extra: None,
        }
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_native_transfers_cannot_merge_a_held_stack() {
        use horizon_core::provenance::{Actor, Loaded, Location, MintSource, Minted, Query};

        with_guests(|game| {
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            let mut held = stack("minecraft:diamond", 4);
            held.stack_id = StackId::from_raw(sink.reserve(1).start);
            sink.minted(&Minted {
                tick: 0,
                id: held.stack_id,
                item: held.item.clone(),
                count: held.count,
                actor: Actor::Server,
                source: MintSource::Command,
                at: Location::PlayerSlot {
                    player: 12,
                    slot: 0,
                },
            });
            assert!(
                sink.query_as(0, &Query::Quarantine(held.stack_id), 1, Actor::Server)
                    .lines[0]
                    .ends_with("held.")
            );
            let host = &mut game.lan.as_mut().unwrap().hub;
            host.set_provenance(Some(sink));
            host.update_guest(12, |guest| guest.inventory[0] = Some(held.clone()));
            host.update_guest(13, |guest| {
                guest.inventory.fill(Some(stack("minecraft:stone", 64)));
                guest.inventory[0] = Some(stack("minecraft:diamond", 60));
            });
            let player = game.player(13).unwrap();
            assert!(game.player_give_stack(player, held.clone()).is_err());
            let from = (12, NativeInventoryKind::Player, 0);
            let to = (13, NativeInventoryKind::Player);
            assert_eq!(
                game.move_inventory_stack(from, to, |stack| Ok(stack == &held)),
                Err(Error::NoRoom),
            );
            let host = &mut game.lan.as_mut().unwrap().hub;
            assert_eq!(
                host.guest(13).unwrap().inventory[0].as_ref().unwrap().count,
                60
            );
            assert_eq!(
                host.guest(12).unwrap().inventory[0]
                    .as_ref()
                    .unwrap()
                    .stack_id
                    .raw(),
                held.stack_id.raw()
            );
            assert!(game.dropped.is_empty());
            host.update_guest(13, |guest| guest.inventory[1] = None);
            game.move_inventory_stack(from, to, |stack| Ok(stack == &held))
                .unwrap();
            let host = &game.lan.as_ref().unwrap().hub;
            let received = host.guest(13).unwrap().inventory[1].as_ref().unwrap();
            assert_eq!(received.stack_id.raw(), held.stack_id.raw());
            assert!(host.provenance_host().unwrap().holds(received));
        });
    }

    #[test]
    fn provenance_offline_slot_edit_keeps_unrelated_nested_ids() {
        let dir = tempfile::tempdir().unwrap();
        let uuid = 9001;
        let file = playerdata::path(dir.path(), uuid);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut level = Level::default();
        let mut container = ItemStack::new("minecraft:shulker_box", 1);
        container.stack_id = StackId::from_raw(55);
        let mut nested = ItemStack::new("minecraft:diamond_sword", 1);
        nested.stack_id = StackId::from_raw(56);
        container.data_mut().container.push((3, nested));
        let mut slots = vec![None; 41];
        slots[1] = Some(container.clone());
        slots[2] = Some(ItemStack::new("minecraft:stone", 5));
        set_level_slots(&mut level, NativeInventoryKind::Player, slots);
        with_disk_codec(|| horizon_client::save::write_dat(&file, level.player_tag())).unwrap();

        let mut saved = read_level(dir.path(), uuid).unwrap().level;
        let before = saved
            .player_extra
            .as_ref()
            .unwrap()
            .get("Inventory")
            .unwrap()
            .clone();
        let mut slots = level_slots(&saved, NativeInventoryKind::Player);
        slots[2] = Some(ItemStack::new("minecraft:dirt", 2));
        set_level_slots(&mut saved, NativeInventoryKind::Player, slots);
        write_inventories(&file, &saved, true, false, || true).unwrap();

        let reread = read_level(dir.path(), uuid).unwrap().level;
        let slots = level_slots(&reread, NativeInventoryKind::Player);
        assert!(slots_saved(vec![Some(container)], vec![slots[1].clone()]));
        assert_eq!(slots[2].as_ref().unwrap().item.as_ref(), "minecraft:dirt");
        let slot_one = |list: &Tag| {
            let Tag::List(items) = list else {
                panic!("expected inventory list")
            };
            items
                .iter()
                .find(|tag| tag.get("Slot") == Some(&Tag::Byte(1)))
                .cloned()
                .unwrap()
        };
        assert_eq!(
            slot_one(&before),
            slot_one(
                reread
                    .player_extra
                    .as_ref()
                    .unwrap()
                    .get("Inventory")
                    .unwrap()
            ),
        );
    }

    #[test]
    fn a_files_slots_map_to_the_41_and_back() {
        let mut level = Level::default();
        let mut s = vec![None; 41];
        s[0] = Some(stack("minecraft:stone", 5));
        s[35] = Some(stack("minecraft:dirt", 1));
        s[36] = Some(stack("minecraft:iron_boots", 1));
        s[39] = Some(stack("minecraft:iron_helmet", 1));
        s[40] = Some(stack("minecraft:shield", 1));
        set_level_slots(&mut level, NativeInventoryKind::Player, s.clone());
        let slots: Vec<u8> = level.inventory.iter().map(|e| e.0).collect();
        assert_eq!(slots, [0, 35, 100, 103, 150]);
        assert_eq!(level_slots(&level, NativeInventoryKind::Player), s);
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_a_stack_moved_out_of_a_sealed_file_is_a_move() {
        use horizon_core::provenance::{Census, Held, Loaded, Location, Origin, Pass, Place};

        with_guests(|game| {
            let dir = tempfile::tempdir().unwrap();
            game.world_root = dir.path().to_owned();
            let ledger = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
                ledger.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            let mut totem = stack("minecraft:totem_of_undying", 1);
            totem.stack_id = StackId::from_raw(sink.reserve(1).start);
            let mut level = Level::default();
            let mut ender = vec![None; 27];
            ender[0] = Some(totem.clone());
            set_level_slots(&mut level, NativeInventoryKind::Ender, ender);
            let file = playerdata::path(dir.path(), 42);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            with_disk_codec(|| write_dat(&file, level.player_tag())).unwrap();
            // Player 42 was on the server once: the ledger sealed their file with the totem.
            let held = [Held {
                at: Location::EnderChest {
                    player: 42,
                    slot: 0,
                },
                id: totem.stack_id,
                item: totem.item.clone(),
                count: 1,
                max: 1,
                origin: Origin::Kept,
            }];
            for pass in [Pass::Load, Pass::Save, Pass::Unload] {
                sink.census(&Census {
                    tick: 1,
                    pass,
                    place: Place::Player(42),
                    held: &held,
                });
            }
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));

            let from = (42, NativeInventoryKind::Ender, 0);
            let to = (12, NativeInventoryKind::Ender);
            game.move_inventory_stack(from, to, |stack| Ok(stack.stack_id == totem.stack_id))
                .unwrap();
            // Guest 12's turn ends: the ledger sees the totem in their ender chest.
            let index = game.guest_index(12).unwrap();
            let max = |stack: &ItemStack| stack.max_stack_size(world_items!(game));
            game.lan.as_mut().unwrap().hub.provenance_turn(index, &max);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:#?}");
            let received = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .ender_items[0]
                .clone();
            assert_eq!(received.unwrap().stack_id, totem.stack_id);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_offline_inventory_move_is_visible_on_login() {
        use mod_api::prelude::PlayersServerHost;

        with_guests(|game| {
            let dir = tempfile::tempdir().unwrap();
            game.world_root = dir.path().to_owned();
            let file = playerdata::path(dir.path(), 42);
            let mut level = Level {
                xp_level: 7,
                ..Level::default()
            };
            let apple = stack("minecraft:apple", 3);
            let mut ender = vec![None; 27];
            ender[5] = Some(apple.clone());
            set_level_slots(&mut level, NativeInventoryKind::Ender, ender);
            let Tag::Compound(mut original) = level.player_tag() else {
                unreachable!()
            };
            original.insert("untouched".into(), Tag::Long(123));
            write_dat(&file, Tag::Compound(original)).unwrap();

            let away =
                PlayersServerHost::server_player_inventory(game, 42, PlayerInventoryKind::Ender)
                    .unwrap();
            assert!(!away.online);
            assert_eq!(away.slots[5], Some(apple.try_into_api().unwrap()));
            let request = PlayerInventoryMove::new(
                (42, PlayerInventoryKind::Ender, 5),
                away.slots[5].clone().unwrap(),
                (12, PlayerInventoryKind::Player),
            );
            PlayersServerHost::server_move_inventory_stack(game, &request).unwrap();
            assert_eq!(
                PlayersServerHost::server_move_inventory_stack(game, &request),
                Err(Error::StackChanged)
            );
            let online =
                PlayersServerHost::server_player_inventory(game, 12, PlayerInventoryKind::Player)
                    .unwrap();
            assert!(online.online);
            assert_eq!(
                online
                    .slots
                    .iter()
                    .flatten()
                    .filter(|s| **s == request.expected)
                    .count(),
                1
            );
            let saved = read_dat(&file).unwrap();
            assert_eq!(saved.get("untouched"), Some(&Tag::Long(123)));
            assert_eq!(saved.get("XpLevel"), Some(&Tag::Int(7)));
            assert!(
                level_slots(
                    &read_level(dir.path(), 42).unwrap().level,
                    NativeInventoryKind::Ender
                )[5]
                .is_none()
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_inventory_move_preserves_the_only_readable_backup() {
        with_guests(|game| {
            let dir = tempfile::tempdir().unwrap();
            game.world_root = dir.path().to_owned();
            let file = playerdata::path(dir.path(), 42);
            let backup = file.with_extension("dat_old");
            let apple = stack("minecraft:apple", 3);
            let saved = Level {
                ender_items: vec![Some(apple.clone())],
                ..Level::default()
            };
            write_dat(&backup, saved.player_tag()).unwrap();
            let backup_before = fs::read(&backup).unwrap();
            game.lan.as_mut().unwrap().hub.update_guest(12, |g| {
                g.inventory[0] = Some(apple.clone());
            });
            for corrupt_primary in [false, true] {
                if corrupt_primary {
                    write_dat(&file, Tag::Int(5)).unwrap();
                }
                let primary_before = fs::read(&file).ok();
                let snapshot = game
                    .server_player_inventory(42, PlayerInventoryKind::Ender)
                    .unwrap();
                assert!(!snapshot.online);
                assert_eq!(
                    snapshot.slots[0],
                    Some(apple.clone().try_into_api().unwrap())
                );
                assert_eq!(
                    game.move_inventory_stack(
                        (12, NativeInventoryKind::Player, 0),
                        (42, NativeInventoryKind::Ender),
                        |stack| Ok(stack == &apple),
                    ),
                    Err(Error::BackupOnly)
                );
                assert_eq!(fs::read(&backup).unwrap(), backup_before);
                assert_eq!(fs::read(&file).ok(), primary_before);
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guests[0].inventory[0],
                    Some(apple.clone())
                );
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_live_stack_moves_to_offline_storage_with_canonical_components() {
        with_guests(|game| {
            let dir = tempfile::tempdir().unwrap();
            game.world_root = dir.path().to_owned();
            let file = playerdata::path(dir.path(), 42);
            write_dat(&file, Level::default().player_tag()).unwrap();

            let mut pick = stack("minecraft:iron_pickaxe", 1);
            let mut expected = pick.clone();
            for (key, live, saved) in [
                (
                    "minecraft:attribute_modifiers",
                    r#"[{type:"attack_damage",id:"base_attack_damage",amount:20.0d,operation:"add_value",slot:"mainhand"}]"#,
                    r#"[{type:"minecraft:attack_damage",id:"minecraft:base_attack_damage",amount:20.0d,operation:"add_value",slot:"mainhand"}]"#,
                ),
                (
                    "minecraft:can_break",
                    r#"{blocks:["minecraft:stone"]}"#,
                    r#"{blocks:"minecraft:stone"}"#,
                ),
                (
                    "minecraft:can_place_on",
                    r#"{predicates:{"minecraft:custom_data":{mark:7}}}"#,
                    r#"{predicates:{"minecraft:custom_data":"{mark:7}"}}"#,
                ),
            ] {
                let parse = |s| Some(horizon_core::nbt::parse_snbt(s).unwrap().0);
                pick.data_mut().set_other(key, parse(live));
                expected.data_mut().set_other(key, parse(saved));
            }
            game.lan.as_mut().unwrap().hub.update_guest(12, |g| {
                g.inventory[0] = Some(pick.clone());
            });
            let source = game
                .server_player_inventory(12, PlayerInventoryKind::Player)
                .unwrap();
            let request = PlayerInventoryMove::new(
                (12, PlayerInventoryKind::Player, 0),
                source.slots[0].clone().unwrap(),
                (42, PlayerInventoryKind::Ender),
            );
            game.server_move_inventory_stack(&request).unwrap();
            assert!(game.lan.as_ref().unwrap().hub.guests[0].inventory[0].is_none());
            let saved = read_level(dir.path(), 42).unwrap().level;
            assert_eq!(saved.ender_items[0], Some(expected));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn lossy_live_to_offline_moves_leave_the_inventory_and_both_files_intact() {
        with_guests(|game| {
            let dir = tempfile::tempdir().unwrap();
            game.world_root = dir.path().to_owned();
            let file = playerdata::path(dir.path(), 42);
            let backup = file.with_extension("dat_old");
            write_dat(&file, Tag::compound([("XpLevel", Tag::Int(6))])).unwrap();
            write_dat(&file, Tag::compound([("XpLevel", Tag::Int(7))])).unwrap();
            let primary_before = fs::read(&file).unwrap();
            let backup_before = fs::read(&backup).unwrap();

            let mut large_string = stack("minecraft:stone", 1);
            large_string.data_mut().other.push((
                "minecraft:custom_data".into(),
                Tag::compound([(
                    "nested",
                    Tag::compound([("text", Tag::String("a".repeat(65_536).as_str().into()))]),
                )]),
            ));
            // The active item's limit allows a count the saved-item codec cannot read.
            let mut items = game.items().clone();
            Arc::make_mut(&mut items.items)
                .get_mut("minecraft:stone")
                .unwrap()
                .max_stack = 128;
            game.server_items = Some(Arc::new(items));
            let mut predicate = stack("minecraft:stone", 1);
            predicate.data_mut().set_other(
                "minecraft:can_break",
                Some(Tag::compound([(
                    "predicates",
                    Tag::compound([(
                        "minecraft:custom_data",
                        Tag::compound([("mark", Tag::String(JavaString(vec![0xd800])))]),
                    )]),
                )])),
            );
            for item in [large_string, stack("minecraft:stone", 100)] {
                let expected_live = {
                    let hub = &mut game.lan.as_mut().unwrap().hub;
                    hub.update_guest(12, |g| g.inventory[0] = Some(item.clone()));
                    hub.guests[0].inventory.clone()
                };
                assert_eq!(
                    game.move_inventory_stack(
                        (12, NativeInventoryKind::Player, 0),
                        (42, NativeInventoryKind::Ender),
                        |stack| Ok(stack == &item),
                    ),
                    Err(Error::Unsaveable)
                );
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guests[0].inventory,
                    expected_live
                );
                assert_eq!(fs::read(&file).unwrap(), primary_before);
                assert_eq!(fs::read(&backup).unwrap(), backup_before);
            }
            // A lone surrogate is kept by the file, so that stack moves whole.
            game.lan.as_mut().unwrap().hub.update_guest(12, |g| {
                g.inventory[0] = Some(predicate.clone());
            });
            game.move_inventory_stack(
                (12, NativeInventoryKind::Player, 0),
                (42, NativeInventoryKind::Ender),
                |stack| Ok(stack == &predicate),
            )
            .unwrap();
            assert!(game.lan.as_ref().unwrap().hub.guests[0].inventory[0].is_none());
            let saved = read_level(dir.path(), 42).unwrap().level;
            // `NbtPredicate.CODEC` (`TagParser.LENIENT_CODEC`) writes its compound as a string.
            predicate.data_mut().set_other(
                "minecraft:can_break",
                Some(Tag::compound([(
                    "predicates",
                    Tag::compound([(
                        "minecraft:custom_data",
                        Tag::String("{mark:\"\\uD800\"}".into()),
                    )]),
                )])),
            );
            assert_eq!(saved.ender_items[0], Some(predicate));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_move_respects_the_stacks_own_limit() {
        with_guests(|game| {
            let mut item = stack("minecraft:stone", 1);
            item.data_mut()
                .other
                .push(("minecraft:max_stack_size".into(), Tag::Int(1)));
            let hub = &mut game.lan.as_mut().unwrap().hub;
            for conn in [12, 13] {
                hub.update_guest(conn, |g| g.inventory[0] = Some(item.clone()));
            }
            game.move_inventory_stack(
                (12, NativeInventoryKind::Player, 0),
                (13, NativeInventoryKind::Player),
                |stack| Ok(stack == &item),
            )
            .unwrap();
            let guests = &game.lan.as_ref().unwrap().hub.guests;
            assert!(guests[0].inventory[0].is_none());
            assert_eq!(guests[1].inventory[..2], [Some(item.clone()), Some(item)]);
        });
    }

    /// A stack nested past the save depth fits the planned slots but not the
    /// file: the edit is refused before anything is written or cleared.
    #[test]
    fn a_stack_the_player_file_would_drop_refuses_the_edit() {
        let mut deep = Tag::compound([("bottom", Tag::Int(1))]);
        for _ in 0..horizon_core::nbt::Limits::saved().max_depth {
            deep = Tag::compound([("nested", deep)]);
        }
        let mut lost = ItemStack::new("minecraft:stone", 1);
        lost.data_mut()
            .other
            .push(("minecraft:custom_data".into(), deep));
        let mut level = Level::default();
        let mut ender = vec![None; 27];
        ender[0] = Some(stack("minecraft:diamond", 2));
        set_level_slots(&mut level, NativeInventoryKind::Ender, ender.clone());
        let dir = tempfile::tempdir().unwrap();
        let file = playerdata::path(dir.path(), 42);
        write_inventories(&file, &level, false, true, || true).unwrap();
        ender[3] = Some(lost);
        set_level_slots(&mut level, NativeInventoryKind::Ender, ender);
        assert_eq!(
            write_inventories(&file, &level, false, true, || true),
            Err(Error::Unsaveable)
        );
    }

    /// Asked once more just before the changed file takes the old one's place: a login that came meanwhile keeps the
    /// file it reads.
    #[test]
    fn a_login_while_the_changed_inventory_is_written_keeps_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = playerdata::path(dir.path(), 42);
        let mut level = Level::default();
        write_inventories(&file, &level, true, false, || true).unwrap();
        let old = std::fs::read(&file).unwrap();

        let mut slots = vec![None; 41];
        slots[0] = Some(stack("minecraft:stone", 5));
        set_level_slots(&mut level, NativeInventoryKind::Player, slots);
        let asked = std::cell::Cell::new(0);
        let away = || asked.replace(asked.get() + 1) == 0;
        assert_eq!(
            write_inventories(&file, &level, true, false, away),
            Err(Error::LoggingIn)
        );
        assert!(std::fs::read(&file).unwrap() == old);
    }

    #[test]
    fn a_saved_player_file_round_trips_its_inventory_and_keeps_the_rest() {
        let dir = std::env::temp_dir().join(format!("native-inv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let uuid = 0x1234_u128;
        let file = playerdata::path(&dir, uuid);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut level = Level {
            health: 13.0,
            xp_level: 7,
            ..Level::default()
        };
        level.ender_items = vec![None; 27];
        level.ender_items[2] = Some(stack("minecraft:diamond", 3));
        let mut s = vec![None; 41];
        s[4] = Some(stack("minecraft:bread", 12));
        set_level_slots(&mut level, NativeInventoryKind::Player, s);
        write_dat(&file, level.player_tag()).unwrap();
        let mut back = read_level(&dir, uuid).unwrap().level;
        assert_eq!(back.health, 13.0);
        assert_eq!(back.xp_level, 7);
        assert_eq!(
            level_slots(&back, NativeInventoryKind::Ender)[2],
            Some(stack("minecraft:diamond", 3))
        );
        let mut inv = level_slots(&back, NativeInventoryKind::Player);
        assert_eq!(inv[4], Some(stack("minecraft:bread", 12)));
        inv[4] = None;
        let mut named = stack("minecraft:stone", 2);
        named.data_mut().custom_name = Some(Tag::compound([("text", Tag::String("kept".into()))]));
        inv[5] = Some(named);
        set_level_slots(&mut back, NativeInventoryKind::Player, inv);
        write_inventories(&file, &back, true, false, || true).unwrap();
        let again = read_level(&dir, uuid).unwrap().level;
        let mut slots = level_slots(&again, NativeInventoryKind::Player);
        let named = slots[5].take().unwrap();
        assert_eq!(named.count, 2);
        assert_eq!(
            named.data().unwrap().custom_name,
            Some(Tag::String("kept".into()))
        );
        assert!(slots.iter().all(Option::is_none));
        assert_eq!(again.xp_level, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Concurrent offline inventory moves against the same target UUID serialize per-(world, UUID)
    /// so only one region succeeds and the second observes the emptied slot (no item duplication).
    #[test]
    fn concurrent_offline_inventory_moves_serialize_per_uuid_without_duplication() {
        use std::sync::Barrier;

        let dir = tempfile::tempdir().unwrap();
        let offline_uuid = 0xCAFE_u128;
        let file = playerdata::path(dir.path(), offline_uuid);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();

        let expected = stack("minecraft:diamond", 64);
        let mut level = Level::default();
        let mut slots = vec![None; 41];
        slots[0] = Some(expected.clone());
        set_level_slots(&mut level, NativeInventoryKind::Player, slots);
        write_dat(&file, level.player_tag()).unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let world_root = dir.path().to_path_buf();
        let handles: Vec<_> = [101_u128, 202_u128]
            .into_iter()
            .map(|recipient_uuid| {
                let barrier = Arc::clone(&barrier);
                let world_root = world_root.clone();
                let expected = expected.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    with_offline_inventory_locks(
                        &world_root,
                        &[offline_uuid, recipient_uuid],
                        || {
                            let mut saved = read_level(&world_root, offline_uuid)
                                .expect("offline playerdata exists");
                            let mut inv = level_slots(&saved.level, NativeInventoryKind::Player);
                            let Some(found) = inv[0].take() else {
                                return Err(Error::StackChanged);
                            };
                            if found != expected {
                                return Err(Error::StackChanged);
                            }
                            // Yield briefly inside the critical section to widen any race window.
                            std::thread::sleep(std::time::Duration::from_millis(15));
                            set_level_slots(&mut saved.level, NativeInventoryKind::Player, inv);
                            write_inventories(
                                &playerdata::path(&world_root, offline_uuid),
                                &saved.level,
                                true,
                                false,
                                || true,
                            )?;
                            Ok(found)
                        },
                    )
                })
            })
            .collect();

        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let successes = results.iter().filter(|r| r.is_ok()).count();
        let changed = results
            .iter()
            .filter(|r| matches!(r, Err(Error::StackChanged)))
            .count();
        assert_eq!(successes, 1, "exactly one concurrent move may succeed");
        assert_eq!(
            changed, 1,
            "the second concurrent move must see StackChanged"
        );
        let after = read_level(dir.path(), offline_uuid).unwrap().level;
        assert!(
            level_slots(&after, NativeInventoryKind::Player)[0].is_none(),
            "slot 0 must be empty on disk after the winning move"
        );
    }
}
