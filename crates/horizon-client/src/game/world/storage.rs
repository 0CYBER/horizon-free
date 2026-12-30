//! Shulker boxes (`ShulkerBoxBlockEntity`: 27 slots that refuse other boxes,
//! kept in the dropped item's `container` component) and ender chests (the
//! player's `PlayerEnderChestContainer`, saved as `EnderItems`).
use super::Game;
use horizon_client::{
    containers::{BlockEntity, ChestHalf, default_name_key, is_chest_block, is_shulker_block},
    items::ItemStack,
    text::Text,
};
use horizon_core::random::RandomSource;
use horizon_world::{level::Behaviours, registry::BlockStateId};

pub(super) fn is_shulker_box_name(name: &str) -> bool {
    is_shulker_block(name)
}

/// Java's `state.getBlock() instanceof ShulkerBoxBlock`: the block's class,
/// which a content block answers with its template's.
pub(super) fn is_shulker_box(behaviours: &Behaviours, state: BlockStateId) -> bool {
    behaviours.is_shulker_box(state)
}

fn shulker_sound(open: bool) -> &'static str {
    if open {
        "minecraft:block.shulker_box.open"
    } else {
        "minecraft:block.shulker_box.close"
    }
}

/// The custom statistic a container block's `useWithoutItem` awards when it
/// opens: `ChestBlock.getOpenChestStat` is `Stats.OPEN_CHEST` for every chest
/// block (`CopperChestBlock` extends `ChestBlock` and does not override it),
/// with `TrappedChestBlock`'s `TRIGGER_TRAPPED_CHEST` the only override;
/// `BarrelBlock` awards `OPEN_BARREL`, `ShulkerBoxBlock` `OPEN_SHULKER_BOX`,
/// and a hopper, dropper or dispenser `INSPECT_HOPPER`/`_DROPPER`/`_DISPENSER`.
/// The ender chest's `OPEN_ENDERCHEST` comes from its own path.
pub(super) fn open_stat(name: &str) -> Option<&'static str> {
    match name {
        "minecraft:trapped_chest" => Some("trigger_trapped_chest"),
        "minecraft:barrel" => Some("open_barrel"),
        "minecraft:hopper" => Some("inspect_hopper"),
        "minecraft:dropper" => Some("inspect_dropper"),
        "minecraft:dispenser" => Some("inspect_dispenser"),
        n if is_chest_block(n) => Some("open_chest"),
        n if is_shulker_box_name(n) => Some("open_shulker_box"),
        _ => None,
    }
}
/// Why a container's menu did not open.
pub(super) enum ContainerRefusal {
    /// A carrier transfer holds this cell: its block entity's container
    /// does not open while the operation runs. Horizon's own fence, so
    /// no vanilla `useWithoutItem` follows.
    CarrierFence,
    /// `BaseContainerBlockEntity.createMenu`: the opener cannot unlock
    /// the container, and `sendChestLockedNotifications` named it.
    Locked,
}
impl Game<'_> {
    /// `ServerPlayerGameMode.useItemOn` for a spectator: the block's menu
    /// (`BlockState.getMenuProvider`) opens, and nothing else happens. The
    /// lid, its sound and the `container_open` game event come from
    /// `ContainerOpenersCounter`, which spectators never join
    /// (`ChestBlockEntity.startOpen`); the stat, the piglins' anger and the
    /// shulker box's room check are `useWithoutItem`'s, which is not called.
    /// Every menu provider opens here: the block containers whose clicks the
    /// server takes back from a spectator (`handleContainerClick`) — storage,
    /// the furnaces, the brewing stand and the crafter — and the
    /// non-container menus (`block_opens_menu`'s set: the crafting table,
    /// the workstations and a lectern holding a book), each through the
    /// same opening a use takes, minus `useWithoutItem`'s side effects. A
    /// guest's turn hands what opened here to the guest's own menu at its
    /// end, container, crafting table, station and lectern alike.
    pub(super) fn spectator_open_menu(&mut self, pos: [i32; 3]) {
        if self.fake_blocks(mod_api::FakeEffect::Menu) {
            return;
        }
        let key = (pos[0], pos[1], pos[2]);
        let name = self
            .res
            .facts()
            .get(self.world.block(pos[0], pos[1], pos[2]))
            .name
            .clone();
        // The stock containers (storage, the furnaces, the brewing stand
        // and the crafter), by declared vanilla template where the block
        // has one.
        let container = default_name_key(&name).is_some();
        // ChestBlock.getMenuProvider: none while either half is blocked.
        if !container || self.chest_menu_blocked(key, &name) {
            if container {
                return;
            }
            // A menu provider that is no block entity: no menu for a block
            // with none (`BlockState.getMenuProvider` is null), an empty
            // lectern included.
            if !self.block_opens_menu_at(pos) {
                return;
            }
            if &*name == "minecraft:crafting_table" {
                self.use_table_grid(pos);
            } else if &*name == "minecraft:lectern" {
                // The book screen sets its own screen and capture.
                self.open_lectern(pos, false);
                return;
            } else if matches!(&*name, "minecraft:beacon" | "minecraft:enchanting_table") {
                // Station menus whose block has a block entity, not a
                // container, as `open_block_effect_menu` leaves them.
                if !self.open_station(pos, &name, false) {
                    return;
                }
                self.world.block_entities.get_or_insert_with(key, || {
                    BlockEntity::for_block(&name).unwrap_or(BlockEntity::Chest(Vec::new()))
                });
            } else if self.mod_menu_at(key).is_some() {
                // A content block's mod menu opens like the use's: the slots
                // grown to the menu's, no statistic. As the stock containers
                // below, a spectator opens none that still has a loot table
                // to unpack.
                let pending = self
                    .world
                    .chunks
                    .get(&(key.0 >> 4, key.2 >> 4))
                    .and_then(|c| c.saved.as_ref())
                    .is_some_and(|s| s.pending_loot.contains_key(&key));
                if pending {
                    self.send_overlay_message(
                        Text::translate("container.spectatorCantOpen", &[])
                            .with_color(horizon_client::text::RED),
                    );
                    return;
                }
                if !self.open_mod_menu(key) {
                    return;
                }
                self.container = Some(key);
            } else if !self.open_station(pos, &name, false) {
                return;
            }
            self.set_screen(super::Screen::Inventory);
            self.capture(false);
            self.right = false;
            return;
        }
        // BaseContainerBlockEntity.canOpen: a spectator opens no container that still
        // has a loot table to unpack (it clears while it rolls, on first open).
        // ServerPlayer.openMenu sends the refused spectator a red action bar.
        let has_pending_loot = |k: (i32, i32, i32)| {
            self.world
                .chunks
                .get(&(k.0 >> 4, k.2 >> 4))
                .and_then(|c| c.saved.as_ref())
                .is_some_and(|s| {
                    s.pending_loot
                        .contains_key(&self.world.block_entities.stored(k))
                })
        };
        let partner = self.chest_partner(key).map(|(other, _)| other);
        if has_pending_loot(key) || partner.is_some_and(has_pending_loot) {
            self.send_overlay_message(
                Text::translate("container.spectatorCantOpen", &[])
                    .with_color(horizon_client::text::RED),
            );
            return;
        }
        let Some(entity) = BlockEntity::for_block(&name) else {
            return;
        };
        self.world.block_entities.get_or_insert_with(key, || entity);
        self.container = Some(key);
        self.open_container_slots = Some((key, self.open_container_size()));
        self.set_screen(super::Screen::Inventory);
        self.capture(false);
        self.right = false;
    }
    /// The custom name of the open container, or its default title
    /// (a double chest is named by whichever half has a name).
    pub(super) fn container_title(&self, default: String) -> String {
        self.container_parts()
            .iter()
            .find_map(|(key, _)| self.block_name_plain(*key))
            .unwrap_or(default)
    }
    /// `BaseContainerBlockEntity.createMenu` (and `ChestBlock`'s provider for
    /// a double chest, which asks both halves' `canOpen`): a `lock` the opener
    /// cannot unlock refuses the menu with `sendChestLockedNotifications` -
    /// the action bar names the container and one chest-locked sound plays.
    /// `Some` when the open is refused.
    pub(super) fn refuse_locked_container(
        &mut self,
        key: (i32, i32, i32),
        name: &str,
    ) -> Option<ContainerRefusal> {
        // A carrier transfer fence holds this cell: its block entity's
        // container does not open while the operation runs.
        if self.world.carrier_fences.locks_cell(&[key.0, key.1, key.2]) {
            return Some(ContainerRefusal::CarrierFence);
        }
        let default_key = horizon_client::containers::default_name_key(name)?;
        // `LockCode.canUnlock` reads `Player.getMainHandItem`, whichever
        // hand the click came from.
        let hand = self.stack_in(self.selected).cloned();
        let spectator = self.spectator();
        // The halves in `DoubleBlockCombiner` order: the right half first.
        let halves = match self.chest_partner(key) {
            Some((other, true)) => [Some(key), Some(other)],
            Some((other, false)) => [Some(other), Some(key)],
            None => [Some(key), None],
        };
        if !halves
            .iter()
            .flatten()
            .any(|&half| self.container_locked_for(half, spectator, hand.as_ref()))
        {
            return None;
        }
        // The display name of the provider the player tried to open: a double
        // chest is named by its right half, else its left, else
        // `container.chestDouble`; any other container by its custom name or
        // its own default key.
        let title = match (halves[0], halves[1]) {
            (Some(first), Some(second)) => horizon_client::containers::double_chest_name(
                self.block_name_plain(first).as_deref(),
                self.block_name_plain(second).as_deref(),
            ),
            (Some(one), None) => horizon_client::containers::display_name(
                self.block_name_plain(one).as_deref(),
                default_key,
            ),
            _ => horizon_client::containers::display_name(None, default_key),
        };
        let title = horizon_client::component::name_text(&title);
        self.send_overlay_message(Text::translate("container.isLocked", &[title]));
        // `Level.playSound(null, pos, SoundEvents.CHEST_LOCKED, BLOCKS, 1, 1)`:
        // the block's centre, or between the halves of a double chest.
        let at = halves[0].map_or([0.0; 3], |first| {
            horizon_gameplay::storage::chest_center(first, halves[1])
        });
        self.audio
            .play("minecraft:block.chest.locked", Some(at), 1.0, 1.0);
        Some(ContainerRefusal::Locked)
    }
    /// ShulkerBoxSlot.mayPlace: no shulker box inside a shulker box
    /// (`ItemStack.canFitInsideContainerItems`, whose vanilla answer is
    /// `!(block instanceof ShulkerBoxBlock)`).
    pub(super) fn refuses(&self, slot: usize, stack: &ItemStack) -> bool {
        (300..400).contains(&slot)
            && !horizon_client::menu::fits_inside_container_items(
                &self.loop_context,
                self.res.items(),
                stack,
            )
            && self.container.is_some_and(|k| {
                let state = self.world.block(k.0, k.1, k.2);
                is_shulker_box(self.res.behaviours(), state)
            })
    }
    /// Opening an ender chest shows the player's ender inventory in its place.
    pub(super) fn open_ender_chest(&mut self, key: (i32, i32, i32)) {
        self.world
            .block_entities
            .insert(key, BlockEntity::Chest(self.ender_items.clone()));
        self.container = Some(key);
        self.ender_open = Some((key, self.world.block_entities.generation(&key)));
    }
    /// The block above `key` is a redstone conductor.
    fn conductor_above(&self, key: (i32, i32, i32)) -> bool {
        let above = self.world.block(key.0, key.1 + 1, key.2);
        self.res.behaviours().facts(above).flags
            & horizon_world::level::data::state_flags::CONDUCTOR
            != 0
    }
    /// `ChestBlock.isChestBlockedAt`: a redstone conductor above the chest or
    /// a cat sitting on it.
    fn chest_blocked_at(&self, key: (i32, i32, i32)) -> bool {
        self.conductor_above(key) || super::machines::cat_sitting_above(&self.mobs, key)
    }
    /// `ChestBlock.getMenuProvider` (`combine(.., false)`) and
    /// `EnderChestBlock.useWithoutItem`: a blocked chest, or a double chest
    /// with either half blocked, opens no menu.
    pub(super) fn chest_menu_blocked(&self, key: (i32, i32, i32), name: &str) -> bool {
        if self
            .res
            .behaviours()
            .is_chest_block(self.world.block(key.0, key.1, key.2))
        {
            return self.chest_blocked_at(key)
                || self
                    .chest_partner(key)
                    .is_some_and(|(other, _)| self.chest_blocked_at(other));
        }
        // The ender chest only looks at the block above (no cat check).
        if name == "minecraft:ender_chest" {
            return self.conductor_above(key);
        }
        false
    }
    /// Closing it copies the items back and keeps the block entity, as vanilla's
    /// `EnderChestBlockEntity` persists across open/close (`close_ender_chest`
    /// must not remove it, or `/data get block` loses it after a use).
    pub(super) fn close_ender_chest(&mut self) {
        let Some((key, expected)) = self.ender_open.take() else {
            return;
        };
        // The items go back to the player: an `EnderChestBlockEntity` holds none, so
        // nothing of theirs stays in the chunk or in `/data get block`. Only write
        // back when the same block entity is still there; if it was replaced, leave
        // the replacement untouched.
        if expected
            .is_none_or(|generation| self.world.block_entities.generation(&key) == Some(generation))
            && let Some(BlockEntity::Chest(items)) = self.world.block_entities.get_mut(&key)
        {
            self.ender_items = std::mem::replace(items, vec![None; 27]);
        }
    }
    /// Close the host's open container when its backing block entity is removed.
    pub(super) fn container_block_removed(&mut self, key: (i32, i32, i32), entity: BlockEntity) {
        // `stopOpen` ignores a removed block entity. Retire its counters and
        // lid animation state rather than sending a decrement to the block now
        // at this position.
        if matches!(entity, BlockEntity::Chest(_)) {
            let pos = [key.0, key.1, key.2];
            self.lid_openers.remove(&key);
            self.be_anims.chests.remove(&pos);
            self.be_anims.shulkers.remove(&pos);
            self.world.shulkers.remove(&pos);
        }
        if self.container != Some(key) {
            return;
        }
        if self.ender_open.is_some_and(|(k, _)| k == key) {
            self.ender_open = None;
            if let BlockEntity::Chest(items) = entity {
                self.ender_items = items;
            }
        }
        if self.lan_acting.is_none() && !self.spectator() {
            self.mod_container_opener_changed(key, false, None);
        }
        self.container = None;
        self.open_container_slots = None;
        self.set_screen(super::Screen::Playing);
    }
}

// ---- chest menus: double chests, titles and shift-click ----

/// A chest block state's half: its block, `type` and `facing`.
fn chest_half(state: &horizon_world::chunk::BlockState) -> Option<ChestHalf<'_>> {
    Some(ChestHalf {
        block: &state.name,
        kind: state.properties.get("type")?,
        facing: state.properties.get("facing")?,
    })
}
fn facing_step(facing: &str) -> (i32, i32) {
    match facing {
        "north" => (0, -1),
        "south" => (0, 1),
        "west" => (-1, 0),
        _ => (1, 0),
    }
}

/// `ChestBlock.getConnectedBlockPos` for a chest whose `type` is not single:
/// where its other half belongs, whatever stands there now. `state` is the
/// block there now and `id` its state, which `behaviours` answers for: vanilla
/// asks the block's class, never its name.
pub(super) fn chest_connected_pos(
    behaviours: &Behaviours,
    state: &horizon_world::chunk::BlockState,
    id: BlockStateId,
    pos: [i32; 3],
) -> Option<[i32; 3]> {
    if !behaviours.is_chest_block(id) {
        return None;
    }
    let (dx, dz) = chest_half(state)?.connected_step()?;
    Some([pos[0] + dx, pos[1], pos[2] + dz])
}

impl Game<'_> {
    /// The other half of the open double chest and whether the open one is
    /// the right half (`ChestBlock.getConnectedDirection`).
    pub(in crate::game) fn chest_partner(
        &self,
        key: (i32, i32, i32),
    ) -> Option<((i32, i32, i32), bool)> {
        let registry = &self.pack.assets.registry;
        let id = self.world.block(key.0, key.1, key.2);
        let state = registry.state(id)?;
        if !self.res.behaviours().is_chest_block(id) {
            return None;
        }
        let own = chest_half(state)?;
        let (dx, dz) = own.connected_step()?;
        let other = (key.0 + dx, key.1, key.2 + dz);
        let other_state = registry.state(self.world.block(other.0, other.1, other.2))?;
        let paired = own.pairs_with(&chest_half(other_state)?)
            && matches!(
                self.world.block_entities.get(&other),
                Some(BlockEntity::Chest(items)) if items.len() == 27
            );
        paired.then_some((other, own.kind == "right"))
    }
    /// `ChestBlockEntity.playSound` / `BarrelBlockEntity.playSound`: a double
    /// chest sounds from the middle of both halves, a barrel from its face.
    pub(super) fn container_sound(&mut self, sound: &str, key: (i32, i32, i32), name: &str) {
        let other = self.chest_partner(key).map(|(pos, _)| pos);
        let mut at = horizon_gameplay::storage::chest_center(key, other);
        if other.is_none()
            && name == "minecraft:barrel"
            && let Some(state) = self
                .pack
                .assets
                .registry
                .state(self.world.block(key.0, key.1, key.2))
            && let Some(facing) = state.properties.get("facing")
        {
            let (dx, dy, dz) = match facing.as_str() {
                "up" => (0.0, 0.5, 0.0),
                "down" => (0.0, -0.5, 0.0),
                f => {
                    let (x, z) = facing_step(f);
                    (f64::from(x) / 2.0, 0.0, f64::from(z) / 2.0)
                }
            };
            at = [at[0] + dx, at[1] + dy, at[2] + dz];
        }
        self.play_container_sound(sound, at);
    }

    fn play_container_sound(&mut self, sound: &str, at: [f64; 3]) {
        let pitch = self.world.random.next_float() * 0.1 + 0.9;
        // A server's `playSound(null, …)`: every player around, the opener too.
        // `Audio::play` captures the sound while the world is open to the
        // network and `lan_broadcast_effects` sends that tick to every guest,
        // so nothing is queued separately (a second queue played it twice).
        self.audio.play(sound, Some(at), 0.5, pitch);
    }
    /// `ContainerOpenersCounter.onOpen` / `onClose`: resolve the hinge
    /// from the current block while it is still the one that changed.
    pub(super) fn container_edge_sound(&mut self, key: (i32, i32, i32), open: bool) {
        use horizon_world::level::classes::Class;
        let id = self.world.block(key.0, key.1, key.2);
        let name = self.res.facts().get(id).name.clone();
        let data = self.res.behaviours().data(id);
        let is_ender_chest = data.is(Class::EnderChest);
        let is_chest = data.is(Class::Chest);
        if let Some(sound) =
            horizon_gameplay::storage::edge_sound(&name, is_ender_chest, is_chest, open)
        {
            self.container_sound(sound, key, &name);
        }
    }

    /// `ContainerOpenersCounter.incrementOpeners` / `decrementOpeners` sound
    /// before the game event. `ShulkerBoxBlockEntity.startOpen` / `stopOpen`
    /// sound afterwards, still at the original box even if a listener replaced it.
    pub(super) fn container_edge(&mut self, key: (i32, i32, i32), open: bool, guest: Option<u32>) {
        let state = self.world.block(key.0, key.1, key.2);
        let pending = if is_shulker_box(self.res.behaviours(), state) {
            let at = [key.0, key.1, key.2].map(|n| f64::from(n) + 0.5);
            Some((shulker_sound(open), at))
        } else {
            self.container_edge_sound(key, open);
            None
        };
        let post = |game: &mut Self| {
            game.post_block_game_event(
                if open {
                    "minecraft:container_open"
                } else {
                    "minecraft:container_close"
                },
                [key.0, key.1, key.2],
                Some(horizon_client::mobs::Who::Player),
                None,
            );
        };
        if let Some(conn) = guest {
            self.as_guest_here(conn, post);
        } else {
            post(self);
        }
        if let Some((sound, at)) = pending {
            self.play_container_sound(sound, at);
        }
    }
    /// The other half of a double chest at `key`, for neighbour updates.
    pub(super) fn chest_other_half(&self, key: (i32, i32, i32)) -> Option<(i32, i32, i32)> {
        self.chest_partner(key).map(|p| p.0)
    }
    /// The block entities of the open container in menu order, with their
    /// sizes: a double chest is its right half then its left half.
    pub(super) fn container_parts(&self) -> Vec<((i32, i32, i32), usize)> {
        let Some(key) = self.container else {
            return Vec::new();
        };
        let Some(entity) = self.world.block_entities.get(&key) else {
            return Vec::new();
        };
        let own = (key, entity.slots().len());
        match self.chest_partner(key) {
            Some((other, true)) => vec![own, (other, 27)],
            Some((other, false)) => vec![(other, 27), own],
            None => vec![own],
        }
    }
    /// `Container.stillValidBlockEntity`: the open block container closes once
    /// the player's eyes are out of reach of any of its blocks (a 4-block buffer).
    pub(super) fn tick_container_reach(&mut self) {
        // A server's menu ends when the server closes it.
        if self.remote.is_some() {
            return;
        }
        if self.eye_position().is_none() {
            return;
        }
        if self
            .container
            .is_none_or(|k| k.1 == super::minecarts::CART_KEY_Y)
        {
            return;
        }
        // `EnderChestBlockEntity.stillValid`: a physical ender chest menu
        // closes once its backing block entity is removed or replaced.
        if let Some((key, expected)) = self.ender_open
            && self.container == Some(key)
            && expected.is_some_and(|generation| {
                self.world.block_entities.generation(&key) != Some(generation)
            })
        {
            self.close_container();
            self.set_screen(super::Screen::Playing);
            self.capture(true);
            return;
        }
        // `Container.stillValidBlockEntity`: the menu holds a block entity per
        // part, and a part that went away (`getBlockEntity(pos) != this`) ends
        // it. A double chest whose other half broke would otherwise show a
        // shorter container.
        if self.open_container_slots.is_some_and(|(open, slots)| {
            self.container == Some(open) && self.open_container_size() < slots
        }) {
            self.close_container();
            self.set_screen(super::Screen::Playing);
            self.capture(true);
            return;
        }
        let near = self
            .container_parts()
            .iter()
            .all(|&((x, y, z), _)| self.within_block_interaction_range([x, y, z], 4.0));
        if !near {
            self.close_container();
            self.set_screen(super::Screen::Playing);
            self.capture(true);
        }
    }
    /// `Player.isWithinBlockInteractionRange(pos, buffer)` for the acting player
    /// (the guest during `as_guest`, or the world's own player), including any
    /// server mod listening to `block_interaction_range`.
    pub(in crate::game) fn within_block_interaction_range(
        &self,
        pos: [i32; 3],
        buffer: f64,
    ) -> bool {
        let Some(eye) = self.eye_position() else {
            return false;
        };
        let mut within =
            horizon_client::lan::guest::within_block_range(eye, self.reach() + buffer, pos);
        if self.remote.is_none()
            && let Some(player) = self.lan_acting_uuid.or_else(|| {
                self.level
                    .player_uuid
                    .map(horizon_client::lan::playerdata::ints_uuid)
            })
        {
            horizon_client::lan::guest::native_block_interaction_range(
                &self.loop_context,
                player,
                horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                buffer,
                &mut within,
            );
        }
        within
    }
    /// `CraftingMenu.stillValid`: the open crafting table closes once its
    /// block is no longer a crafting table or the player's eyes are out of
    /// reach (a 4-block buffer).
    pub(super) fn tick_craft_table(&mut self) {
        // A server's menu ends when the server closes it.
        if self.remote.is_some() || self.craft_size != 3 {
            return;
        }
        let Some(pos) = self.craft_table else {
            return;
        };
        if self.eye_position().is_none() {
            return;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let table = &*self.res.facts().get(state).name == "minecraft:crafting_table";
        if !(table && self.within_block_interaction_range(pos, 4.0)) {
            self.close_container();
            self.set_screen(super::Screen::Playing);
            self.capture(true);
        }
    }
    /// The number of slots of the open container.
    pub(super) fn open_container_size(&self) -> usize {
        self.container_parts().iter().map(|p| p.1).sum()
    }
    pub(super) fn container_slot(&self, mut n: usize) -> &Option<ItemStack> {
        for (pos, size) in self.container_parts() {
            if n < size {
                return self
                    .world
                    .block_entities
                    .get(&pos)
                    .and_then(|e| e.slots().get(n))
                    .unwrap_or(&self.scratch_slot);
            }
            n -= size;
        }
        &self.scratch_slot
    }
    /// Container slot `n` (menu slot `300 + n`).
    pub(super) fn container_slot_mut(&mut self, mut n: usize) -> &mut Option<ItemStack> {
        let mut target = None;
        for (pos, size) in self.container_parts() {
            if n < size {
                target = Some((pos, n));
                break;
            }
            n -= size;
        }
        match target.and_then(|(pos, i)| {
            self.world
                .block_entities
                .get_mut(&pos)
                .and_then(|e| e.slots_mut().get_mut(i))
        }) {
            Some(slot) => slot,
            None => &mut self.scratch_slot,
        }
    }
    pub(super) fn container_block_is_shulker(&self) -> bool {
        self.container_state()
            .is_some_and(|id| is_shulker_box(self.res.behaviours(), id))
    }
    /// The state of the open container's block.
    fn container_state(&self) -> Option<BlockStateId> {
        let k = self.container?;
        Some(self.world.block(k.0, k.1, k.2))
    }
    fn container_block(&self) -> Option<std::sync::Arc<str>> {
        let k = self.container?;
        Some(
            self.res
                .facts()
                .get(self.world.block(k.0, k.1, k.2))
                .name
                .clone(),
        )
    }
    /// Rows of the open generic 9-wide container (`ChestMenu`), or None for
    /// the other menus (hoppers, dispensers, shulker boxes, furnaces...).
    pub(super) fn chest_rows(&self) -> Option<usize> {
        if let Some((rows, _)) = self.remote_chest_menu() {
            return Some(rows);
        }
        if !matches!(self.container_kind()?, BlockEntity::Chest(_)) {
            return None;
        }
        let generic = match self.container_block().as_deref() {
            Some("minecraft:barrel" | "minecraft:ender_chest") => true,
            _ if self.container.is_some_and(|k| {
                self.res
                    .behaviours()
                    .is_chest_block(self.world.block(k.0, k.1, k.2))
            }) =>
            {
                true
            }
            _ => self.open_cart_kind() == Some(super::minecarts::CartKind::Chest),
        };
        generic.then(|| self.open_container_size() / 9)
    }
    /// The title of the open chest-like menu.
    fn chest_title(&self, rows: usize) -> Text {
        if let Some((_, title)) = self.remote_chest_menu() {
            return title;
        }
        let (key, fallback) = match self.container_block().as_deref() {
            Some("minecraft:barrel") => ("container.barrel", "Barrel"),
            Some("minecraft:ender_chest") => ("container.enderchest", "Ender Chest"),
            _ if self.open_cart_kind().is_some() => {
                ("entity.minecraft.chest_minecart", "Minecart with Chest")
            }
            _ if rows > 3 => ("container.chestDouble", "Large Chest"),
            _ => ("container.chest", "Chest"),
        };
        Text::literal(self.container_title(self.translate_with_fallback(key, fallback)))
            .resolve_legacy()
    }
    /// `ContainerScreen` / `ShulkerBoxScreen`: the background with its
    /// container rows, the title and the inventory label.
    pub(super) fn draw_chest_screen(
        &self,
        batch: &mut horizon_client::hud::HudBatch,
        ox: f32,
        oy: f32,
    ) {
        use horizon_client::hud::rgba;
        let atlas = &self.gui.atlas;
        let grey = rgba(64, 64, 64, 255);
        if self
            .container_state()
            .is_some_and(|id| is_shulker_box(self.res.behaviours(), id))
        {
            // `ShulkerBoxScreen.extractBackground`.
            batch.texture_blit(
                atlas,
                "gui/container/shulker_box",
                [ox, oy, 176.0, 167.0],
                [0.0; 2],
                [256.0; 2],
            );
            self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
            // ShulkerBoxScreen draws the menu's title: the box's custom name
            // (BaseContainerBlockEntity.getDisplayName) or its default name.
            let title = self.remote_menu_title().unwrap_or_else(|| {
                Text::literal(self.container_title(
                    self.translate_with_fallback("container.shulkerBox", "Shulker Box"),
                ))
                .resolve_legacy()
            });
            super::screen_info::name_container(|| title.plain());
            batch.text_styled(atlas, &title, ox + 8.0, oy + 6.0, grey, false);
            let inventory = self.translate_with_fallback("container.inventory", "Inventory");
            batch.text(atlas, &inventory, ox + 8.0, oy + 73.0, grey, false);
            return;
        }
        let rows = self.chest_rows().unwrap_or(3);
        let top = rows as f32 * 18.0 + 17.0;
        // `ContainerScreen.extractBackground`: two blits of the original texture;
        // the player inventory starts at v = 126 even for fewer container rows.
        let texture = "gui/container/generic_54";
        batch.texture_blit(atlas, texture, [ox, oy, 176.0, top], [0.0; 2], [256.0; 2]);
        batch.texture_blit_baked(
            atlas,
            texture,
            [ox, oy + top, 176.0, 96.0],
            [0.0, 126.0],
            [256.0; 2],
        );
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let title = self.chest_title(rows);
        super::screen_info::name_container(|| title.plain());
        batch.text_styled(atlas, &title, ox + 8.0, oy + 6.0, grey, false);
        let inventory = self.translate_with_fallback("container.inventory", "Inventory");
        batch.text(
            atlas,
            &inventory,
            ox + 8.0,
            oy + 114.0 + rows as f32 * 18.0 - 94.0,
            grey,
            false,
        );
    }
}

impl Game<'_> {
    /// `quickMoveStack` of the open chest-like, hopper, dispenser or furnace
    /// menu for a shift-click on `slot`, run by the verified menu engine
    /// (`horizon_client::menu`); false when the menu has none.
    pub(super) fn container_quick_move(&mut self, slot: usize) -> bool {
        self.click_open_inventory(Some(slot), 0, horizon_client::menu::Input::QuickMove)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ChestBlockEntity`'s opener counter plays the block's own hinge
    /// sound: a copper chest's, by weather state, not the wooden chest's.
    #[test]
    #[ignore = "daily"]
    fn a_player_opens_and_closes_a_chest_with_its_own_hinge_sound() {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        for (block, sound) in [
            ("minecraft:chest", "minecraft:block.chest"),
            (
                "minecraft:exposed_copper_chest",
                "minecraft:block.copper_chest",
            ),
            (
                "minecraft:waxed_oxidized_copper_chest",
                "minecraft:block.copper_chest_oxidized",
            ),
        ] {
            let state = game.pack.assets.registry.default_state(block).unwrap();
            game.world.set(8, 64, 8, state).unwrap();
            game.audio.heard.clear();
            game.container_edge_sound((8, 64, 8), true);
            game.container_edge_sound((8, 64, 8), false);
            let heard: Vec<_> = game.audio.heard.keys().cloned().collect();
            assert_eq!(
                heard,
                [format!("{sound}.close"), format!("{sound}.open")],
                "{block}"
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn spectator_opens_copper_chest_and_sees_contents() {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:copper_chest")
            .unwrap();
        let pos = (8, 64, 8);
        game.world.set(pos.0, pos.1, pos.2, state).unwrap();
        let mut slots = vec![None; 27];
        slots[0] = Some(ItemStack::new("minecraft:diamond", 3));
        game.world
            .block_entities
            .insert(pos, BlockEntity::Chest(slots));

        game.spectator_open_menu([pos.0, pos.1, pos.2]);

        assert_eq!(game.container, Some(pos));
        assert_eq!(
            game.container_slot(0).as_ref().map(|s| (&*s.item, s.count)),
            Some(("minecraft:diamond", 3))
        );
    }

    /// `ServerPlayerGameMode.useItemOn` for a spectator opens ANY menu
    /// provider (`BlockState.getMenuProvider`), not only block containers:
    /// the crafting table, the workstations and a lectern holding a book
    /// open, with none of `useWithoutItem`'s statistics.
    #[test]
    #[ignore = "daily"]
    fn spectator_opens_non_container_menu_blocks() {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        let place = |game: &mut Game<'_>, pos: (i32, i32, i32), block: &str| {
            let state = game
                .pack
                .assets
                .registry
                .default_state(block)
                .unwrap_or_else(|| panic!("{block} has no default state"));
            game.world.set(pos.0, pos.1, pos.2, state).unwrap();
        };
        let nothing_open = |game: &Game<'_>| {
            game.container.is_none()
                && game.station.is_none()
                && game.craft_table.is_none()
                && game.book.is_none()
        };

        // The crafting table: the 3x3 grid at its block, no statistic.
        place(&mut game, (1, 64, 1), "minecraft:crafting_table");
        game.spectator_open_menu([1, 64, 1]);
        assert_eq!(game.craft_size, 3);
        assert_eq!(game.craft_table, Some([1, 64, 1]));
        assert_eq!(
            game.stats
                .get("custom", "minecraft:interact_with_crafting_table"),
            0
        );
        game.craft_size = 2;
        game.craft_table = None;

        // Every workstation: its station at the block, no statistic.
        for (i, block) in [
            "minecraft:enchanting_table",
            "minecraft:anvil",
            "minecraft:grindstone",
            "minecraft:smithing_table",
            "minecraft:stonecutter",
            "minecraft:beacon",
            "minecraft:cartography_table",
            "minecraft:loom",
        ]
        .into_iter()
        .enumerate()
        {
            let pos = (1 + i as i32 * 2, 64, 4);
            place(&mut game, pos, block);
            game.spectator_open_menu([pos.0, pos.1, pos.2]);
            let station = game
                .station
                .as_ref()
                .unwrap_or_else(|| panic!("{block} opened no station"));
            assert_eq!(station.pos, [pos.0, pos.1, pos.2], "{block}");
            game.station = None;
        }
        assert_eq!(game.stats.get("custom", "minecraft:interact_with_anvil"), 0);
        assert_eq!(
            game.stats.get("custom", "minecraft:interact_with_beacon"),
            0
        );

        // A lectern holding a book: the reading screen, no statistic.
        let lectern_pos = (2, 64, 12);
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lectern")
            .unwrap();
        let mut lectern = game.pack.assets.registry.state(state).unwrap().clone();
        lectern.properties.insert("has_book".into(), "true".into());
        let state = game.pack.assets.registry.resolve(&lectern).unwrap();
        game.world
            .set(lectern_pos.0, lectern_pos.1, lectern_pos.2, state)
            .unwrap();
        game.world.block_entities.insert(
            lectern_pos,
            BlockEntity::Lectern(horizon_client::containers::Lectern {
                book: Some(ItemStack::new("minecraft:writable_book", 1)),
                page: 0,
            }),
        );
        game.spectator_open_menu([lectern_pos.0, lectern_pos.1, lectern_pos.2]);
        assert!(game.book.is_some(), "the lectern screen opened");
        assert_eq!(
            game.stats.get("custom", "minecraft:interact_with_lectern"),
            0
        );
        game.book = None;

        // An empty lectern and a plain block have no menu provider.
        place(&mut game, (6, 64, 12), "minecraft:lectern");
        game.spectator_open_menu([6, 64, 12]);
        assert!(nothing_open(&game), "an empty lectern opened");
        place(&mut game, (10, 64, 12), "minecraft:stone");
        game.spectator_open_menu([10, 64, 12]);
        assert!(nothing_open(&game), "stone opened");
    }

    /// #21584: a content block declaring a mod menu on a non-container
    /// template opens it on use, and the spectator's prompt agrees.
    #[test]
    #[ignore = "daily"]
    fn a_content_block_menu_opens_on_use_and_matches_the_spectator_prompt() {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let pos = (8, 64, 8);
        game.world.set(pos.0, pos.1, pos.2, state).unwrap();
        game.world.block_entities.set_mod_containers(
            [(
                state.0,
                std::sync::Arc::new(horizon_client::containers::ModContainer {
                    slots: 27,
                    menu: Some("minecraft:generic_9x3".to_owned()),
                    ..Default::default()
                }),
            )]
            .into_iter()
            .collect(),
        );
        assert_eq!(game.mod_menu_at(pos), Some("minecraft:generic_9x3"));

        // The ordinary right-click: the use path opens the menu, not a
        // direct open call.
        let hit = crate::game::Hit {
            pos: [pos.0, pos.1, pos.2],
            inside: false,
            face: [0, 1, 0],
            point: [
                f64::from(pos.0) + 0.5,
                f64::from(pos.1) + 1.0,
                f64::from(pos.2) + 0.5,
            ],
        };
        game.forced_hit = Some(hit);
        assert!(game.use_hand(Some(&hit)).unwrap(), "the click was used");
        game.forced_hit = None;
        assert_eq!(game.container, Some(pos), "the mod menu opened on use");

        // The spectator's prompt agrees: the same block opens for a spectator.
        game.container = None;
        game.spectator_open_menu([pos.0, pos.1, pos.2]);
        assert_eq!(game.container, Some(pos), "the spectator opened it too");
    }

    #[test]
    fn double_chest_halves_connect_around_the_facing() {
        let half = |kind, facing| ChestHalf {
            block: "minecraft:chest",
            kind,
            facing,
        };
        // A left half facing north connects east, a right half west.
        assert_eq!(half("left", "north").connected_step(), Some((1, 0)));
        assert_eq!(half("right", "north").connected_step(), Some((-1, 0)));
        assert_eq!(half("left", "south").connected_step(), Some((-1, 0)));
        assert_eq!(half("right", "east").connected_step(), Some((0, -1)));
        assert_eq!(half("single", "east").connected_step(), None);
    }
    /// `BlockState.getMenuProvider`: a copper chest (a `ChestBlock`) opens for a
    /// spectator, an ender chest's `EnderChestBlock` does not, and a block of
    /// another class whose id ends in `chest` does not either.
    #[test]
    #[ignore = "daily"]
    fn a_spectators_containers_are_named_by_their_vanilla_template() {
        for (block, opens) in [
            ("minecraft:chest", true),
            ("minecraft:trapped_chest", true),
            ("minecraft:copper_chest", true),
            ("minecraft:waxed_exposed_copper_chest", true),
            ("minecraft:barrel", true),
            ("minecraft:hopper", true),
            ("minecraft:furnace", true),
            ("minecraft:blast_furnace", true),
            ("minecraft:smoker", true),
            ("minecraft:dispenser", true),
            ("minecraft:dropper", true),
            ("minecraft:brewing_stand", true),
            ("minecraft:crafter", true),
            ("minecraft:shulker_box", true),
            ("minecraft:ender_chest", false),
            ("minecraft:crafting_table", false),
        ] {
            assert_eq!(default_name_key(block).is_some(), opens, "{block}");
        }
    }

    #[test]
    fn chest_halves_join_only_with_the_same_block() {
        let half = |block, kind| ChestHalf {
            block,
            kind,
            facing: "north",
        };
        for block in [
            "minecraft:chest",
            "minecraft:trapped_chest",
            "minecraft:copper_chest",
            "minecraft:waxed_weathered_copper_chest",
        ] {
            assert!(half(block, "left").pairs_with(&half(block, "right")));
        }
        // ChestBlock.combine needs the same block on both halves.
        let copper = half("minecraft:copper_chest", "left");
        assert!(!copper.pairs_with(&half("minecraft:exposed_copper_chest", "right")));
        // A single half never joins.
        let single = half("minecraft:chest", "single");
        assert!(!single.pairs_with(&half("minecraft:chest", "left")));
    }
    /// `ShulkerBoxBlock.canOpen`: a box whose lid has no room opens neither its
    /// menu nor anything else (`useWithoutItem` returns before the screen).
    #[test]
    #[ignore = "daily"]
    fn a_shulker_box_with_a_blocked_lid_opens_nothing() {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        let registry = &game.pack.assets.registry;
        let shulker = registry.default_state("minecraft:shulker_box").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let key = (8, 64, 8);
        game.world.set(key.0, key.1, key.2, shulker).unwrap();
        game.world.set(key.0, key.1 + 1, key.2, stone).unwrap();
        game.open_block_effect_menu([8, 64, 8]);
        assert_eq!(
            game.container, None,
            "a blocked shulker box opened its menu"
        );
        assert!(
            !matches!(game.screen, crate::game::Screen::Inventory),
            "a blocked shulker box opened a screen"
        );
    }

    #[test]
    fn shulker_boxes_are_recognised_by_name() {
        assert!(is_shulker_box_name("minecraft:red_shulker_box"));
        assert!(is_shulker_box_name("minecraft:shulker_box"));
        assert!(!is_shulker_box_name("minecraft:chest"));
    }
}

#[cfg(test)]
mod reach_tests {
    use super::super::game_tests::tests::server_game;
    use horizon_client::{containers::BlockEntity, motion::PlayerMotion};
    use horizon_core::geometry::Vec3;

    /// `Container.stillValidBlockEntity` for a double chest (`CompoundContainer`
    /// asks both halves): breaking the half the player did not click ends the
    /// six-row menu instead of leaving a three-row one.
    #[test]
    #[ignore = "daily"]
    fn breaking_the_other_half_closes_the_open_double_chest() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.player = Some(
            PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).expect("a player position"),
        );
        let registry = &game.pack.assets.registry;
        let half = |kind: &str| {
            let mut state = registry
                .state(registry.default_state("minecraft:chest").unwrap())
                .unwrap()
                .clone();
            state.properties.insert("type".into(), kind.into());
            state.properties.insert("facing".into(), "north".into());
            registry.id(&state).unwrap()
        };
        let left = (8, 64, 8);
        let right = (9, 64, 8);
        game.world
            .set(left.0, left.1, left.2, half("left"))
            .unwrap();
        game.world
            .set(right.0, right.1, right.2, half("right"))
            .unwrap();
        for key in [left, right] {
            game.world
                .block_entities
                .insert(key, BlockEntity::Chest(vec![None; 27]));
        }
        game.open_block_effect_menu([8, 64, 8]);
        assert_eq!(game.container, Some(left), "the double chest opened");

        game.destroy_block_dropping([9, 64, 8])
            .expect("the other half breaks");
        game.tick_container_reach();
        assert_eq!(
            game.container, None,
            "the open double chest kept a menu after its other half broke"
        );
    }
}

#[cfg(test)]
mod lock_tests {
    use super::super::game_tests::tests::server_game;
    use horizon_client::{containers::BlockEntity, items::ItemStack};
    use horizon_core::nbt::Tag;

    /// `BaseContainerBlockEntity.canOpen` (`LockCode`): a `lock` whose item
    /// predicate the opener's main hand does not match refuses the menu at
    /// `createMenu`, so the block is never set as the open container. A hand
    /// holding the lock's item opens it.
    #[test]
    #[ignore = "daily"]
    fn a_locked_container_refuses_the_local_players_open() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.options.dedicated = None;
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let key = (8, 64, 8);
        game.world.set(key.0, key.1, key.2, state).unwrap();
        game.world
            .block_entities
            .insert(key, BlockEntity::Chest(vec![None; 27]));
        let lock = Tag::compound([(
            "lock",
            Tag::compound([("items", Tag::String("minecraft:gold_ingot".into()))]),
        )]);
        game.world.set_block_lock(key, &lock);

        // An empty hand does not match `lock:{items:"minecraft:gold_ingot"}`.
        game.open_block_effect_menu([8, 64, 8]);
        assert_eq!(game.container, None, "a locked chest opened");
        assert!(
            game.titles.overlay.is_some(),
            "no `container.isLocked` action bar"
        );

        // `LockCode.canUnlock` reads the main hand: the key in the off hand
        // does not open it.
        game.inventory[0] = None;
        game.offhand = Some(ItemStack::new("minecraft:gold_ingot", 1));
        game.titles.overlay = None;
        game.open_block_effect_menu([8, 64, 8]);
        assert_eq!(
            game.container, None,
            "an off-hand key opened a locked chest"
        );

        // The lock's own item in the main hand opens it.
        game.inventory[0] = Some(ItemStack::new("minecraft:gold_ingot", 1));
        game.offhand = None;
        game.selected = 0;
        game.titles.overlay = None;
        game.open_block_effect_menu([8, 64, 8]);
        assert_eq!(game.container, Some(key), "the lock's item did not open it");
        assert!(game.titles.overlay.is_none());
    }

    /// `ChestBlock.MENU_PROVIDER_COMBINER.createMenu`: a double chest asks
    /// `canOpen` of both halves, so a lock on the half the player did not
    /// click still refuses the six-row menu.
    #[test]
    #[ignore = "daily"]
    fn a_lock_on_either_half_refuses_a_double_chest() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.options.dedicated = None;
        let registry = &game.pack.assets.registry;
        let half = |kind: &str| {
            let mut state = registry
                .state(registry.default_state("minecraft:chest").unwrap())
                .unwrap()
                .clone();
            state.properties.insert("type".into(), kind.into());
            state.properties.insert("facing".into(), "north".into());
            registry.id(&state).unwrap()
        };
        let left_key = (8, 64, 8);
        let right_key = (9, 64, 8);
        game.world
            .set(left_key.0, left_key.1, left_key.2, half("left"))
            .unwrap();
        game.world
            .set(right_key.0, right_key.1, right_key.2, half("right"))
            .unwrap();
        for key in [left_key, right_key] {
            game.world
                .block_entities
                .insert(key, BlockEntity::Chest(vec![None; 27]));
        }
        // The right half holds the lock; the player clicks the left one.
        let lock = Tag::compound([(
            "lock",
            Tag::compound([("items", Tag::String("minecraft:gold_ingot".into()))]),
        )]);
        game.world.set_block_lock(right_key, &lock);

        game.open_block_effect_menu([8, 64, 8]);
        assert_eq!(game.container, None, "a half-locked double chest opened");
        assert!(game.titles.overlay.is_some());
    }
}

#[cfg(test)]
#[path = "tests/container_open_stat_tests.rs"]
mod container_open_stat_tests;
