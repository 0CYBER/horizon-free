//! The horse inventory (`HorseInventoryMenu`, `HorseInventoryScreen`): the
//! saddle and body armour slots (a llama's carpet, a nautilus's armour), the
//! chest of donkeys, mules and llamas and the mount drawn following the
//! cursor. A nautilus has the same two slots and no chest
//! (`NautilusInventoryMenu`). It opens with E while riding a tamed mount or
//! with shift + use on a tamed one. On a
//! server the screen shows the server's menu (`ClientboundMountScreenOpenPacket`)
//! and its clicks go out as container clicks; a server's players get theirs
//! from game/network/lan_mount_menu.rs.
use super::{Game, ReplacedScreen, Screen};
use horizon_client::{
    hud::{HudBatch, rgba},
    items::ItemStack,
    mobs::{Mob, Species, equine, llama, nautilus},
};
use horizon_core::random::RandomSource;

/// Menu slot ids: the saddle, the body armour and the chest from 710.
pub(super) const SADDLE: usize = 700;
pub(super) const ARMOR: usize = 701;
pub(super) const CHEST: usize = 710;
/// `AbstractChestedHorse.INV_CHEST_COUNT` and `getInventoryColumns`.
const CHEST_SIZE: usize = 15;
const COLUMNS: usize = 5;
/// The most chest columns a remote mount packet may open (`columns * 3`
/// chest slots): 85 columns are 255 slots, past every vanilla count (0, or a
/// llama's strength, or 5 for a chested donkey or mule) and any modded count
/// in practice, and the bound keeps a hostile packet from allocating an
/// unbounded menu. Vanilla itself bounds the count only by the packet's
/// varint (`AbstractMountInventoryMenu.getInventorySize` is `columns * 3`).
pub(super) const MAX_MOUNT_COLUMNS: usize = 85;

/// The chest column count a remote mount packet opens with: every supplied
/// count, with a non-positive count read as none (vanilla's menu adds chest
/// slots only `if (inventoryColumns > 0)`) and an absurd count held to
/// [`MAX_MOUNT_COLUMNS`].
pub(super) fn remote_mount_columns(columns: i32) -> usize {
    usize::try_from(columns).unwrap_or(0).min(MAX_MOUNT_COLUMNS)
}

/// `AbstractHorse.getInventoryColumns`: five for a donkey's or mule's chest,
/// a llama's strength for its chest, else none.
pub(super) fn mount_columns(m: &Mob) -> usize {
    let species = m.species();
    if llama::is_llama(species) {
        llama::inventory_columns(m).clamp(0, 5) as usize
    } else if m.extra.chested && matches!(species, Species::Donkey | Species::Mule) {
        COLUMNS
    } else {
        0
    }
}

/// A llama's menu can cover fewer slots than its saved chest.
fn store_cargo(saved: &mut Vec<Option<ItemStack>>, items: Vec<Option<ItemStack>>) {
    if saved.len() < CHEST_SIZE {
        saved.resize(CHEST_SIZE, None);
    }
    for (slot, item) in saved.iter_mut().zip(items) {
        *slot = item;
    }
}

/// Whether the mount has a horse inventory (`AbstractHorse`, `AbstractNautilus`).
pub(super) fn has_mount_menu(species: Species) -> bool {
    equine::is_equine(species) || llama::is_llama(species) || nautilus::is_nautilus(species)
}
/// The saddle slot is active (`canUseSlot(SADDLE)` and `CAN_EQUIP_SADDLE`):
/// not on llamas.
fn shows_saddle(species: Species) -> bool {
    !llama::is_llama(species)
}
/// The body slot is active: horse armour, a llama's carpet, or nautilus armour.
fn shows_body(species: Species) -> bool {
    can_wear_horse_armor(species) || llama::is_llama(species) || nautilus::is_nautilus(species)
}

/// The open mount menu: copies of the mount's slots, written back on every change.
#[derive(Default)]
pub(super) struct MountMenu {
    open: Option<Open>,
    /// The mounts a guest's turn wrote by command (and whether their inventory
    /// was replaced): the menu put aside for the turn hears of them after it.
    written: Vec<(u32, bool)>,
}
impl MountMenu {
    /// The mount whose menu is open.
    pub(super) fn opened_mob(&self) -> Option<u32> {
        self.open.as_ref().map(|o| o.mob)
    }
    /// What the turn that held this menu wrote ([`Game::mount_menu_written`]).
    pub(super) fn take_written(&mut self) -> Vec<(u32, bool)> {
        std::mem::take(&mut self.written)
    }
}
struct Open {
    mob: u32,
    species: Species,
    kind: String,
    columns: usize,
    saddle: Option<ItemStack>,
    armor: Option<ItemStack>,
    items: Vec<Option<ItemStack>>,
    /// `shouldRenderSaddleSlot` / `shouldRenderArmorSlot`.
    show_saddle: bool,
    show_armor: bool,
    /// The mount's inventory was replaced under the menu
    /// (`AbstractHorse.hasInventoryChanged`): the next tick closes it.
    replaced: bool,
}

/// `EntityTypeTags.CAN_WEAR_HORSE_ARMOR`.
pub(super) fn can_wear_horse_armor(species: Species) -> bool {
    matches!(species, Species::Horse | Species::ZombieHorse)
}
/// Whether `stack` fits the body slot of a mount of `species` and entity type `kind`
/// (`LivingEntity.canUseSlot(BODY)` and `LivingEntity.isEquippableInSlot(stack, BODY)`).
pub(super) fn body_armor_fits_with(
    species: Species,
    kind: &str,
    stack: &ItemStack,
    items: &horizon_client::items::Items,
    tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    builtin: Option<&horizon_protocol::registry::Builtin>,
) -> bool {
    if !shows_body(species) {
        return false;
    }
    let Some(eq) = horizon_client::item_sync::equippable(stack, items) else {
        return false;
    };
    eq.slot == "body"
        && horizon_client::item_sync::equippable_allows(stack, items, kind, tags, builtin)
}

impl Game<'_> {
    /// Whether the mount menu is the open screen.
    pub(super) fn mount_active(&self) -> bool {
        self.screen == Screen::Inventory && self.mount_menu.open.is_some()
    }
    /// Whether the open mount menu's body slot is a llama's, for its carpet.
    pub(super) fn mount_wears_carpet(&self) -> bool {
        let open = self.mount_menu.open.as_ref();
        open.is_some_and(|open| llama::is_llama(open.species))
    }
    /// Whether mob `id` is a mount with a horse inventory (`HasCustomInventoryScreen`).
    pub(in crate::game) fn mob_has_mount_menu(&self, id: u32) -> bool {
        self.mount_mob_index(id)
            .is_some_and(|i| has_mount_menu(self.mobs[i].species()))
    }
    fn mount_mob_index(&self, id: u32) -> Option<usize> {
        self.mobs.iter().position(|m| m.id == id)
    }
    /// `AbstractHorse.openCustomInventoryScreen` for a tamed adult mount.
    pub(super) fn open_mount_menu(&mut self, index: usize) {
        let m = &self.mobs[index];
        let species = m.species();
        if !has_mount_menu(species) {
            return;
        }
        let mut items = m.extra.items.clone();
        items.resize(CHEST_SIZE, None);
        let show_armor = shows_body(species);
        self.mount_menu.open = Some(Open {
            mob: m.id,
            species,
            kind: m.kind.id.to_string(),
            columns: mount_columns(m),
            saddle: m.saddle_item(),
            armor: show_armor
                .then(|| m.equipment_stacks()[6].clone())
                .flatten(),
            items,
            show_saddle: shows_saddle(species),
            show_armor,
            replaced: false,
        });
        self.show_mount_menu();
    }
    /// `ClientPacketListener.handleMountScreenOpen`: a server's horse
    /// inventory over mount `entity`, its slots to come in the menu's content.
    pub(super) fn open_remote_mount_menu(&mut self, entity: u32, columns: usize) -> bool {
        let Some((species, kind)) = self
            .mobs
            .iter()
            .find(|m| m.id == entity)
            .map(|m| (m.species(), m.kind.id.to_string()))
            .filter(|(s, _)| has_mount_menu(*s))
        else {
            return false;
        };
        // `handleMountScreenOpen` sizes the mount container from the
        // packet's columns (`getInventorySize(columns) == columns * 3`); the
        // caller has already held a non-positive or absurd count in bounds.
        // A stale stock-inventory replacement identity must not carry into
        // the mount menu; `show_mount_menu` records a fresh one if the mount
        // screen itself is replaced.
        if self.native_replaced_screen == Some(ReplacedScreen::Stock(Screen::Inventory)) {
            self.native_replaced_screen = None;
        }
        let columns = columns.min(MAX_MOUNT_COLUMNS);
        self.mount_menu.open = Some(Open {
            mob: entity,
            species,
            kind,
            columns,
            saddle: None,
            armor: None,
            items: vec![None; columns * 3],
            show_saddle: shows_saddle(species),
            show_armor: shows_body(species),
            replaced: false,
        });
        self.show_mount_menu();
        true
    }
    fn show_mount_menu(&mut self) {
        // `ServerPlayer.openHorseInventory` closes the open menu first: a crafting table gives its
        // stacks back. Without one, a stack a command put on the cursor stays there.
        if self.craft_size == 3 && self.remote.is_none() && self.lan_acting.is_none() {
            self.leave_grid();
        }
        self.station = None;
        self.container = None;
        self.craft_size = 2;
        self.set_screen(Screen::Inventory);
        self.capture(false);
    }
    /// E while riding a tamed mount opens its inventory instead of the player's.
    pub(super) fn open_ridden_mount_menu(&mut self) -> bool {
        let Some(id) = self.riding else {
            return false;
        };
        let Some(index) = self.mount_mob_index(id) else {
            return false;
        };
        let m = &self.mobs[index];
        if !has_mount_menu(m.species()) || !m.extra.tame || !m.alive() {
            return false;
        }
        self.open_mount_menu(index);
        true
    }
    /// Riding a mount that has a horse inventory (`HasCustomInventoryScreen`).
    pub(super) fn riding_mount_with_menu(&self) -> bool {
        self.riding
            .and_then(|id| self.mount_mob_index(id))
            .is_some_and(|i| has_mount_menu(self.mobs[i].species()))
    }
    /// A server closed its window: the screen's copy goes.
    pub(super) fn mount_menu_reset(&mut self) {
        self.mount_menu.open = None;
    }
    /// The entity type of the open mount menu's mount (`minecraft:horse`).
    pub(super) fn mount_menu_entity(&self) -> Option<String> {
        let open = self.mount_menu.open.as_ref()?;
        let m = self.mobs.iter().find(|m| m.id == open.mob)?;
        Some(m.kind.id.to_string())
    }
    /// The chest columns of the open mount menu (the server's window's).
    pub(super) fn mount_menu_columns(&self) -> Option<usize> {
        self.mount_menu.open.as_ref().map(|o| o.columns)
    }
    /// The menu ends when the mount dies or its box leaves the entity
    /// interaction range plus 4 of the player's eyes
    /// (`AbstractMountInventoryMenu.stillValid` with
    /// `Player.isWithinEntityInteractionRange(mount, 4.0)`: 7 blocks away, 9
    /// in creative).
    pub(super) fn tick_mount_menu(&mut self) {
        // A server's menu ends when the server closes it.
        if self.remote.is_some() {
            return;
        }
        let Some(open) = self.mount_menu.open.as_ref() else {
            return;
        };
        let (mob, replaced) = (open.mob, open.replaced);
        let mount = self
            .mount_mob_index(mob)
            .map(|i| (self.mobs[i].alive(), self.mobs[i].bounds()));
        let valid = match mount {
            Some((true, bounds)) if !replaced => self.within_entity_interaction_range(&bounds, 4.0),
            _ => false,
        };
        if !valid {
            self.close_container();
            self.set_screen(Screen::Playing);
            self.capture(true);
        }
    }
    /// A command wrote mount `id`'s chest: an open menu's copy takes the new
    /// contents, so closing it doesn't put the old ones back.
    pub(super) fn mount_menu_written(&mut self, id: u32, replaced: bool) {
        if self.lan_acting.is_some() {
            self.mount_menu.written.push((id, replaced));
        }
        if self.remote.is_some() || self.mount_menu.opened_mob() != Some(id) {
            return;
        }
        let Some(index) = self.mount_mob_index(id) else {
            return;
        };
        let mut items = self.mobs[index].extra.items.clone();
        items.resize(CHEST_SIZE, None);
        if let Some(open) = self.mount_menu.open.as_mut() {
            open.items = items;
            open.replaced |= replaced;
        }
    }
    /// Closing the screen keeps what is in the slots on the mount.
    pub(super) fn mount_closed(&mut self) {
        self.mount_sync();
        self.mount_menu.open = None;
    }
    /// Writes the menu slots to the mount, with the equip sounds. A
    /// server's menu is the server's to write.
    fn mount_sync(&mut self) {
        if self.remote.is_some() {
            return;
        }
        let Some(open) = self.mount_menu.open.as_ref() else {
            return;
        };
        let Some(index) = self.mount_mob_index(open.mob) else {
            return;
        };
        let (saddle, armor) = (open.saddle.clone(), open.armor.clone());
        let body = open.show_armor.then_some(armor);
        let items = open.items[..open.columns * 3].to_vec();
        self.mount_store(index, saddle, body, items);
    }
    /// The slots of mount `index` as its menu shows them: the saddle, the
    /// body item (None when the slot isn't active), the chest.
    pub(super) fn mount_contents(
        &self,
        index: usize,
    ) -> (
        Option<ItemStack>,
        Option<Option<ItemStack>>,
        Vec<Option<ItemStack>>,
    ) {
        let m = &self.mobs[index];
        let species = m.species();
        let body = shows_body(species).then(|| m.equipment_stacks()[6].clone());
        let mut items = m.extra.items.clone();
        items.resize(mount_columns(m) * 3, None);
        (m.saddle_item(), body, items)
    }
    /// The menu's slots back on mount `index` (`body` None: not its slot),
    /// with the equip sound of what was put on (`Equippable.equipSound`).
    pub(super) fn mount_store(
        &mut self,
        index: usize,
        saddle: Option<ItemStack>,
        body: Option<Option<ItemStack>>,
        items: Vec<Option<ItemStack>>,
    ) {
        let m = &self.mobs[index];
        let at = m.center();
        let saddle_put_on = saddle.is_some() && !m.extra.saddled();
        let put_on = if saddle_put_on {
            saddle.as_ref()
        } else {
            body.as_ref()
                .and_then(Option::as_ref)
                .filter(|_| m.extra.body_id().is_none())
        };
        let sound = if saddle_put_on && nautilus::is_nautilus(m.species()) {
            // AbstractNautilus.getEquipSound: its own saddle sounds.
            Some(format!("minecraft:{}", nautilus::saddle_sound(m)))
        } else {
            put_on.map(|s| {
                horizon_client::item_sync::equip_sound(s, self.res.items())
                    .unwrap_or_else(|| "minecraft:item.armor.equip_generic".into())
            })
        };
        let slot = if saddle_put_on { "saddle" } else { "body" };
        let sound = match (sound, put_on) {
            (Some(sound), Some(stack)) => self.mod_equip_sound(stack, slot, Some(sound)),
            (sound, _) => sound,
        };
        let m = &mut self.mobs[index];
        let id = m.id;
        let pos = m.position;
        let (silent, source) = (m.silent, m.sound_source());
        let saddle_off = m.extra.saddled() && saddle.is_none();
        let body_off = body
            .as_ref()
            .is_some_and(|b| b.is_none() && m.extra.body_id().is_some());
        let body_on = body
            .as_ref()
            .is_some_and(|b| b.is_some() && m.extra.body_id().is_none());
        // `Mob.createEquipmentSlotContainer`'s `setTheItem`: a stack put in the
        // slot is a guaranteed drop.
        let set = |m: &mut horizon_client::mobs::Mob, slot: usize, stack: Option<ItemStack>| {
            let put_on = stack.is_some() && m.extra.slot_stack(slot) != stack.as_ref();
            m.extra.set_slot_stack(slot, stack);
            if put_on {
                horizon_client::mobs::finalize::guarantee_equipped_drop(m, slot);
            }
        };
        set(m, horizon_items::equipment::SADDLE, saddle);
        if let Some(body) = body {
            set(m, horizon_items::equipment::BODY, body);
        }
        store_cargo(&mut m.extra.items, items);
        let (x, z) = (at[0].floor() as i32 >> 4, at[2].floor() as i32 >> 4);
        self.world.mark_dirty((x, z));
        // `LivingEntity.onEquipItem`: `playSeededSound` at the mount's feet on
        // its own `getSoundSource()`, unless it is silent.
        if let Some(sound) = sound
            && !silent
        {
            self.audio.play_on(
                source.index(),
                &sound,
                Some([pos.x, pos.y, pos.z]),
                1.0,
                1.0,
            );
        }
        if saddle_put_on || body_on {
            self.mob_equip_event(id, [pos.x, pos.y, pos.z], true);
        } else if saddle_off || body_off {
            self.mob_equip_event(id, [pos.x, pos.y, pos.z], false);
        }
    }
    pub(super) fn mount_slots(&self) -> Option<Vec<usize>> {
        let open = self
            .mount_menu
            .open
            .as_ref()
            .filter(|_| self.mount_active())?;
        let mut v: Vec<usize> = (0..36).collect();
        if open.show_saddle {
            v.push(SADDLE);
        }
        if open.show_armor {
            v.push(ARMOR);
        }
        v.extend((0..open.columns * 3).map(|i| CHEST + i));
        Some(v)
    }
    /// How many slots `mount_slots` lists, counted without building it
    /// (`Game::slot_count` asks every frame).
    pub(super) fn mount_slot_count(&self) -> Option<usize> {
        let open = self
            .mount_menu
            .open
            .as_ref()
            .filter(|_| self.mount_active())?;
        Some(36 + usize::from(open.show_saddle) + usize::from(open.show_armor) + open.columns * 3)
    }
    pub(super) fn mount_layout_inputs(&self) -> Option<(usize, bool, bool)> {
        self.mount_menu
            .open
            .as_ref()
            .filter(|_| self.mount_active())
            .map(|s| (s.columns, s.show_saddle, s.show_armor))
    }
    pub(super) fn mount_slot_position(&self, i: usize) -> Option<(f32, f32)> {
        let open = self
            .mount_menu
            .open
            .as_ref()
            .filter(|_| self.mount_active())?;
        match i {
            SADDLE => Some((8.0, 18.0)),
            ARMOR => Some((8.0, 36.0)),
            _ if i >= CHEST => {
                let n = i - CHEST;
                (open.columns > 0 && n < open.columns * 3).then(|| {
                    (
                        80.0 + (n % open.columns) as f32 * 18.0,
                        18.0 + (n / open.columns) as f32 * 18.0,
                    )
                })
            }
            _ => None,
        }
    }
    pub(super) fn mount_slot(&self, i: usize) -> &Option<ItemStack> {
        match self.mount_menu.open.as_ref() {
            Some(open) if i == SADDLE => &open.saddle,
            Some(open) if i == ARMOR => &open.armor,
            // The chest storage is sized to the open menu (a remote menu's
            // supplied columns times three, a local one's `CHEST_SIZE`).
            Some(open) if i >= CHEST && i - CHEST < open.items.len() => &open.items[i - CHEST],
            _ => &self.scratch_slot,
        }
    }
    pub(super) fn mount_slot_mut(&mut self, i: usize) -> &mut Option<ItemStack> {
        match self.mount_menu.open.as_mut() {
            Some(open) if i == SADDLE => &mut open.saddle,
            Some(open) if i == ARMOR => &mut open.armor,
            Some(open) if i >= CHEST && i - CHEST < open.items.len() => &mut open.items[i - CHEST],
            _ => &mut self.scratch_slot,
        }
    }
    /// Whether `stack` fits the body slot of mount `species`/`kind`, reading
    /// the stack's effective `minecraft:equippable` component.
    pub(in crate::game) fn body_armor_fits(
        &self,
        species: Species,
        kind: &str,
        stack: &ItemStack,
    ) -> bool {
        let builtin = self
            .remote
            .as_ref()
            .map(|r| &*r.builtin)
            .or_else(|| self.lan.as_ref().map(|lan| &lan.hub.sync_data().builtin));
        let tags = &world_stations!(self).enchantments.entity_tags;
        body_armor_fits_with(species, kind, stack, self.res.items(), tags, builtin)
    }
    /// `LivingEntity.onEquipItem` for body equipment put on by hand.
    pub(in crate::game) fn equip_mount_body(&mut self, index: usize, mut stack: ItemStack) {
        stack.count = 1;
        let sound = horizon_client::item_sync::equip_sound(&stack, self.res.items())
            .unwrap_or_else(|| "minecraft:item.armor.equip_generic".into());
        let sound = self.mod_equip_sound(&stack, "body", Some(sound));
        let m = &mut self.mobs[index];
        m.extra.set_body_stack(Some(stack));
        horizon_client::mobs::finalize::guarantee_equipped_drop(m, horizon_items::equipment::BODY);
        let id = m.id;
        let feet = [m.position.x, m.position.y, m.position.z];
        if !m.silent
            && let Some(sound) = sound
        {
            let (seed, source) = (m.random.next_long(), m.sound_source().index());
            self.audio
                .play_seeded(&sound, Some(feet), 1.0, 1.0, seed, Some(source));
        }
        self.consume_held_for_transfer();
        self.mob_equip_event(id, feet, true);
        self.world
            .modified
            .insert((feet[0].floor() as i32 >> 4, feet[2].floor() as i32 >> 4));
    }
    /// `ArmorSlot.mayPlace` and the stack limits of the mount's slots.
    pub(super) fn mount_slot_rules(&self, slot: usize, stack: &ItemStack) -> (bool, u32) {
        let Some(open) = self.mount_menu.open.as_ref() else {
            return (false, 64);
        };
        match slot {
            SADDLE => (&*stack.item == "minecraft:saddle", 1),
            ARMOR => (self.body_armor_fits(open.species, &open.kind, stack), 1),
            _ => (true, 64),
        }
    }
    /// A click in the mount menu before the generic handling.
    pub(super) fn mount_click(&mut self, right: bool) -> bool {
        // A server's menu: the click goes out like any container click.
        if !self.mount_active() || self.remote.is_some() {
            return false;
        }
        let batch = HudBatch::new(self.slot_viewport(), self.settings.gui_scale_inputs());
        let Some(slot) = self.slot_at(&batch, self.cursor.input().0, self.cursor.input().1) else {
            return true;
        };
        let shift = self.has_shift_down();
        self.mount_click_slot(slot, right, shift)
    }
    /// The click on `slot`; false leaves it to the inventory's own handling.
    fn mount_click_slot(&mut self, slot: usize, right: bool, shift: bool) -> bool {
        // The next tick closes a replaced menu: a stack put in its slots now
        // would go to a chest the mount no longer has.
        if self.mount_menu.open.as_ref().is_some_and(|o| o.replaced) {
            return true;
        }
        if shift {
            self.mount_quick_move(slot);
        } else if slot >= SADDLE {
            self.click_filtered(slot, right);
        } else {
            return false;
        }
        self.mount_sync();
        true
    }
    /// The inventory slot ids in menu order.
    fn mount_player_slots() -> Vec<usize> {
        (9..36).chain(0..9).collect()
    }
    /// `AbstractMountInventoryMenu.quickMoveStack`.
    fn mount_quick_move(&mut self, slot: usize) {
        let Some(open) = self.mount_menu.open.as_ref() else {
            return;
        };
        let (columns, show_saddle, show_armor) = (open.columns, open.show_saddle, open.show_armor);
        let Some(mut stack) = self.slot_mut(slot).take() else {
            return;
        };
        if slot >= SADDLE {
            let player = Self::mount_player_slots();
            self.move_to(&mut stack, &player, true);
        } else {
            let armor_free = self.mount_slot_mut(ARMOR).is_none();
            let saddle_free = self.mount_slot_mut(SADDLE).is_none();
            let armor_ok = show_armor && self.mount_slot_rules(ARMOR, &stack).0 && armor_free;
            let saddle_ok = show_saddle && self.mount_slot_rules(SADDLE, &stack).0 && saddle_free;
            if armor_ok {
                self.move_to(&mut stack, &[ARMOR], false);
            } else if saddle_ok {
                self.move_to(&mut stack, &[SADDLE], false);
            } else {
                let chest: Vec<usize> = (0..columns * 3).map(|i| CHEST + i).collect();
                let moved = columns > 0 && self.move_to(&mut stack, &chest, false);
                if !moved {
                    // Between the hotbar and the main inventory.
                    let other: Vec<usize> = if slot < 9 {
                        (9..36).collect()
                    } else {
                        (0..9).collect()
                    };
                    self.move_to(&mut stack, &other, false);
                }
            }
        }
        if stack.count > 0 {
            *self.slot_mut(slot) = Some(stack);
        }
    }
    /// `AbstractMountInventoryScreen.extractBackground`: original texture, then GUI atlas slots.
    pub(super) fn draw_mount_background(&self, batch: &mut HudBatch, ox: f32, oy: f32) {
        let Some(open) = self.mount_menu.open.as_ref() else {
            return;
        };
        let atlas = &self.gui.atlas;
        // NautilusInventoryScreen draws its own background.
        let background = if nautilus::is_nautilus(open.species) {
            "gui/container/nautilus"
        } else {
            "gui/container/horse"
        };
        batch.texture_blit(
            atlas,
            background,
            [ox, oy, 176.0, 166.0],
            [0.0; 2],
            [256.0; 2],
        );
        if open.columns > 0 {
            batch.sprite_region(
                atlas,
                "gui/sprites/container/horse/chest_slots",
                [ox + 79.0, oy + 17.0, open.columns as f32 * 18.0, 54.0],
                90.0,
                54.0,
            );
        }
        if open.show_saddle {
            batch.sprite(atlas, "gui/sprites/container/slot", ox + 7.0, oy + 17.0);
        }
        if open.show_armor {
            batch.sprite(atlas, "gui/sprites/container/slot", ox + 7.0, oy + 35.0);
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        // A slot's empty icon (`Slot.getNoItemIcon`) goes where its slot is.
        let shown =
            |slot: usize| (!self.screen_slot_hidden(slot)).then(|| self.slot_position(slot));
        if open.show_saddle
            && open.saddle.is_none()
            && let Some((sx, sy)) = shown(SADDLE)
        {
            batch.sprite(atlas, "gui/sprites/container/slot/saddle", ox + sx, oy + sy);
        }
        if open.show_armor
            && open.armor.is_none()
            && let Some((sx, sy)) = shown(ARMOR)
        {
            let sprite = if llama::is_llama(open.species) {
                "gui/sprites/container/slot/llama_armor"
            } else if nautilus::is_nautilus(open.species) {
                "gui/sprites/container/slot/nautilus_armor_inventory"
            } else {
                "gui/sprites/container/slot/horse_armor"
            };
            batch.sprite(atlas, sprite, ox + sx, oy + sy);
        }
        let grey = rgba(64, 64, 64, 255);
        let title = match self.mobs.iter().find(|m| m.id == open.mob) {
            Some(m) => m.custom_name.clone().unwrap_or_else(|| {
                let key = format!(
                    "entity.minecraft.{}",
                    m.kind.id.trim_start_matches("minecraft:")
                );
                self.translate_with_fallback(&key, &key)
            }),
            None => String::new(),
        };
        super::screen_info::name_container(|| title.clone());
        batch.text(atlas, &title, ox + 8.0, oy + 6.0, grey, false);
        let inventory = self.translate_with_fallback("container.inventory", "Inventory");
        batch.text(atlas, &inventory, ox + 8.0, oy + 72.0, grey, false);
        if let Some(m) = self.mobs.iter().find(|m| m.id == open.mob) {
            self.draw_mob_preview(
                batch,
                m,
                ox + 26.0,
                oy + 18.0,
                ox + 78.0,
                oy + 70.0,
                17.0,
                0.25,
            );
        }
    }
    /// `extractEntityInInventoryFollowsMouse` for a mob: depth-sorted,
    /// back-face-culled quads turned toward the cursor.
    fn draw_mob_preview(
        &self,
        batch: &mut HudBatch,
        mob: &Mob,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        size: f32,
        offset_y: f32,
    ) {
        let cursor = self.cursor.pixel();
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let x_angle = ((cx - cursor.0) / 40.0).atan();
        let y_angle = ((cy - cursor.1) / 40.0).atan();
        let mut m = mob.clone();
        m.previous = m.position;
        m.body_yaw = 180.0 + x_angle * 20.0;
        m.previous_body_yaw = m.body_yaw;
        m.head_yaw = m.body_yaw + x_angle * 20.0;
        m.previous_head_yaw = m.head_yaw;
        m.head_pitch = -y_angle * 20.0;
        m.previous_head_pitch = m.head_pitch;
        m.hurt_time = 0;
        m.death_time = 0;
        let camera = glam::DVec3::new(m.position.x, m.position.y, m.position.z);
        let atlas = &self.gui.atlas;
        let lookup = |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        let mut verts = Vec::new();
        let worn = self.mob_armor_layers(&m);
        let _model_posed = self.mod_model_posed_scope(false);
        let layer_plan = self.entity_layer_plan(&m);
        let _stock_layers = (!layer_plan.hidden.is_empty()).then(|| {
            horizon_client::mobs::stock_layer_mask::StockLayerScope::enter(layer_plan.hidden)
        });
        // A screen preview: custom entity model animations see is_in_gui = 1.
        horizon_client::mobs::cem_anim::in_gui(|| {
            horizon_client::mobs::render::render_with(
                &m,
                1.0,
                camera,
                &lookup,
                240 | 240 << 8,
                self.res.mob_data(),
                &worn,
                &[],
                &mut verts,
            );
        });
        let height = m.kind.height as f32;
        let gui = glam::Mat4::from_translation(glam::Vec3::new(cx, cy, 0.0))
            * glam::Mat4::from_scale(glam::Vec3::new(size, size, -size))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, height / 2.0 + offset_y, 0.0))
            * glam::Mat4::from_rotation_z(std::f32::consts::PI)
            * glam::Mat4::from_rotation_x((y_angle * 20.0).to_radians());
        let mut quads: Vec<(f32, [[f32; 2]; 4], [[f32; 2]; 4], u32)> = Vec::new();
        for q in verts.as_chunks::<4>().0 {
            let p: [glam::Vec3; 4] =
                std::array::from_fn(|i| gui.transform_point3(glam::Vec3::from_array(q[i].pos)));
            let n = (p[1] - p[0]).cross(p[2] - p[0]);
            if n.z >= 0.0 {
                continue;
            }
            let n = n.normalize_or_zero();
            let shade = (0.55 + 0.45 * -n.z - 0.15 * n.y).clamp(0.4, 1.0);
            let c = q[0].color;
            let ch = |s: u32| ((((c >> s) & 255) as f32 * shade) as u32) << s;
            let color = (c & 0xFF00_0000) | ch(0) | ch(8) | ch(16);
            let depth = p.iter().map(|v| v.z).sum::<f32>() / 4.0;
            quads.push((
                depth,
                p.map(|v| [v.x, v.y]),
                std::array::from_fn(|i| q[i].uv),
                color,
            ));
        }
        quads.sort_by(|a, b| a.0.total_cmp(&b.0));
        let start = batch.vertices.len();
        for (_, p, uv, color) in quads {
            batch.quad(p, uv, color);
        }
        batch.clip_since(start, x0, y0, x1, y1);
    }
}

#[cfg(test)]
#[path = "tests/mount_menu_reach_tests.rs"]
mod reach_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::items::{ItemInfo, Items};
    use horizon_core::nbt::Tag;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn hidden_cargo_survives_writes_to_a_smaller_llama_menu() {
        let mut saved = vec![None; CHEST_SIZE];
        saved[0] = Some(ItemStack::new("minecraft:stone", 1));
        saved[3] = Some(ItemStack::new("minecraft:diamond", 7));
        let apples = ItemStack::new("minecraft:apple", 2);
        store_cargo(&mut saved, vec![None, Some(apples.clone()), None]);
        assert_eq!(
            &saved[..4],
            &[
                None,
                Some(apples),
                None,
                Some(ItemStack::new("minecraft:diamond", 7))
            ]
        );
    }

    fn test_items() -> Items {
        let mut items = Items::for_tests(Default::default());
        let map = std::sync::Arc::make_mut(&mut items.items);
        let mut add = |id: &str, slot: &str, allowed: &[&str]| {
            map.insert(
                id.into(),
                ItemInfo {
                    equip_slot: Some(slot.into()),
                    equip_allowed: Some(allowed.iter().map(|s| (*s).into()).collect()),
                    ..ItemInfo::default()
                },
            );
        };
        add(
            "minecraft:iron_horse_armor",
            "body",
            &["minecraft:horse", "minecraft:zombie_horse"],
        );
        add(
            "minecraft:diamond_horse_armor",
            "body",
            &["minecraft:horse", "minecraft:zombie_horse"],
        );
        add(
            "minecraft:red_carpet",
            "body",
            &["minecraft:llama", "minecraft:trader_llama"],
        );
        add(
            "minecraft:copper_nautilus_armor",
            "body",
            &["minecraft:nautilus", "minecraft:zombie_nautilus"],
        );
        map.insert(
            "minecraft:iron_chestplate".into(),
            ItemInfo {
                equip_slot: Some("chest".into()),
                ..ItemInfo::default()
            },
        );
        items
    }

    fn test_tags() -> HashMap<String, HashSet<String>> {
        HashMap::from([
            (
                "minecraft:can_wear_horse_armor".into(),
                HashSet::from(["minecraft:horse".into(), "minecraft:zombie_horse".into()]),
            ),
            (
                "minecraft:can_wear_nautilus_armor".into(),
                HashSet::from([
                    "minecraft:nautilus".into(),
                    "minecraft:zombie_nautilus".into(),
                ]),
            ),
        ])
    }

    fn with_equippable(item: &str, fields: Vec<(&str, Tag)>) -> ItemStack {
        let mut stack = ItemStack::new(item, 1);
        stack
            .data_mut()
            .set_other("minecraft:equippable", Some(Tag::compound(fields)));
        stack
    }

    fn without_equippable(item: &str) -> ItemStack {
        let mut stack = ItemStack::new(item, 1);
        stack.data_mut().set_other(
            "!minecraft:equippable",
            Some(Tag::Compound(Default::default())),
        );
        stack
    }

    #[test]
    fn a_remote_mount_packet_keeps_its_supplied_columns() {
        // Vanilla opens the chest the packet named, past the five a vanilla
        // donkey, mule or llama carries; none and negative counts open none.
        assert_eq!(remote_mount_columns(0), 0);
        assert_eq!(remote_mount_columns(-3), 0);
        assert_eq!(remote_mount_columns(i32::MIN), 0);
        assert_eq!(remote_mount_columns(5), 5);
        assert_eq!(remote_mount_columns(6), 6);
        assert_eq!(remote_mount_columns(9), 9);
        assert_eq!(remote_mount_columns(15), 15);
        // An absurd count is held in bounds instead of allocating a menu
        // of billions of slots.
        assert_eq!(remote_mount_columns(i32::MAX), MAX_MOUNT_COLUMNS);
    }

    /// `VanillaCommandExecOracle.writeMountControlReference`: the same three
    /// stacks as a guest's delimited patches, in horse, llama, nautilus order.
    #[test]
    fn mount_body_wire_restrictions_and_removal() {
        use horizon_protocol::item::{Stack, WirePatch, component::EQUIPPABLE};
        use horizon_protocol::registry::{Builtin, Dynamic, Ids};

        let mut builtin = Builtin::default();
        let mut components = vec![String::new(); EQUIPPABLE as usize + 1];
        components[EQUIPPABLE as usize] = "minecraft:equippable".into();
        builtin.registries.insert(
            "minecraft:data_component_type".into(),
            Ids::from_names(components),
        );
        builtin.registries.insert(
            "minecraft:item".into(),
            Ids::from_names(vec![
                "minecraft:stick".into(),
                "minecraft:iron_horse_armor".into(),
            ]),
        );
        builtin.registries.insert(
            "minecraft:entity_type".into(),
            Ids::from_names(vec!["minecraft:horse".into()]),
        );
        builtin.registries.insert(
            "minecraft:sound_event".into(),
            Ids::from_names(vec!["custom:equip".into()]),
        );
        let decode = |item, patch: Vec<u8>| {
            let mut raw = Stack::new(item, 1);
            (raw.added, raw.removed) = WirePatch::decode(&patch).unwrap();
            raw.wire = WirePatch(Some(patch.into()));
            horizon_client::item_sync::from_network(&raw, &builtin, &Dynamic::default())
        };
        let stick = |holders: &[u8]| {
            // Body, optional equip sound (holder 0), no asset or overlay,
            // and a present allowed-entities set.
            let mut value = vec![6, 1, 1, 0, 0, 1];
            value.extend_from_slice(holders);
            // Flags, then an optional shearing sound (also holder 0).
            value.extend_from_slice(&[1, 1, 1, 1, 0, 1, 1]);
            let mut patch = vec![1, 0, EQUIPPABLE as u8, value.len() as u8];
            patch.extend(value);
            decode(0, patch)
        };
        let restricted = stick(&[2, 0]);
        let nobody = stick(&[1]);
        let stripped = decode(1, vec![0, 1, EQUIPPABLE as u8]);
        let items = test_items();
        let tags = test_tags();
        assert_eq!(
            horizon_client::item_sync::equip_sound(&restricted, &items).as_deref(),
            Some("custom:equip")
        );
        assert!(horizon_client::item_sync::equip_on_interact(
            &restricted,
            &items
        ));
        assert!(!horizon_client::item_sync::equip_on_interact(
            &stripped, &items
        ));
        let mut actual = Vec::new();
        for stack in [&restricted, &nobody, &stripped] {
            for (species, kind) in [
                (Species::Horse, "minecraft:horse"),
                (Species::Llama, "minecraft:llama"),
                (Species::Nautilus, "minecraft:nautilus"),
            ] {
                let fits =
                    body_armor_fits_with(species, kind, stack, &items, &tags, Some(&builtin));
                // The shared LAN menu reads the saved component rather than the wire.
                assert_eq!(
                    fits,
                    horizon_client::mobs::equip::equippable_in_slot(
                        &items, &tags, stack, "body", kind
                    )
                );
                actual.push(fits);
            }
        }
        assert_eq!(
            actual,
            [true, false, false, false, false, false, false, false, false]
        );
        if let Some(path) = std::env::var_os("HORIZON_MOUNT_BODY_REFERENCE") {
            let expected: Vec<bool> =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn only_horses_wear_horse_armour() {
        let items = test_items();
        let tags = test_tags();
        let iron = ItemStack::new("minecraft:iron_horse_armor", 1);
        let diamond = ItemStack::new("minecraft:diamond_horse_armor", 1);
        let chest = ItemStack::new("minecraft:iron_chestplate", 1);
        assert!(body_armor_fits_with(
            Species::Horse,
            "minecraft:horse",
            &iron,
            &items,
            &tags,
            None,
        ));
        assert!(body_armor_fits_with(
            Species::ZombieHorse,
            "minecraft:zombie_horse",
            &diamond,
            &items,
            &tags,
            None,
        ));
        assert!(!body_armor_fits_with(
            Species::Donkey,
            "minecraft:donkey",
            &iron,
            &items,
            &tags,
            None,
        ));
        assert!(!body_armor_fits_with(
            Species::Horse,
            "minecraft:horse",
            &chest,
            &items,
            &tags,
            None,
        ));
    }

    #[test]
    fn llamas_wear_carpets_and_no_saddle() {
        let items = test_items();
        let tags = test_tags();
        let carpet = ItemStack::new("minecraft:red_carpet", 1);
        let horse_armor = ItemStack::new("minecraft:iron_horse_armor", 1);
        assert!(body_armor_fits_with(
            Species::Llama,
            "minecraft:llama",
            &carpet,
            &items,
            &tags,
            None,
        ));
        assert!(!body_armor_fits_with(
            Species::Llama,
            "minecraft:llama",
            &horse_armor,
            &items,
            &tags,
            None,
        ));
        assert!(shows_body(Species::TraderLlama));
        assert!(!shows_saddle(Species::Llama));
        assert!(shows_saddle(Species::Donkey) && !shows_body(Species::Donkey));
    }

    #[test]
    fn custom_equippable_body_component_and_removal_decide_mount_body_armor() {
        let items = test_items();
        let tags = test_tags();

        // Custom-named stacks with a body equippable component fit their allowed mounts.
        let custom_horse = with_equippable(
            "mymod:custom_barding",
            vec![
                ("slot", Tag::String("body".into())),
                (
                    "allowed_entities",
                    Tag::String("#minecraft:can_wear_horse_armor".into()),
                ),
            ],
        );
        assert!(body_armor_fits_with(
            Species::Horse,
            "minecraft:horse",
            &custom_horse,
            &items,
            &tags,
            None,
        ));
        assert!(!body_armor_fits_with(
            Species::Llama,
            "minecraft:llama",
            &custom_horse,
            &items,
            &tags,
            None,
        ));

        let custom_llama = with_equippable(
            "mymod:fancy_blanket",
            vec![
                ("slot", Tag::String("body".into())),
                ("allowed_entities", Tag::String("minecraft:llama".into())),
            ],
        );
        assert!(body_armor_fits_with(
            Species::Llama,
            "minecraft:llama",
            &custom_llama,
            &items,
            &tags,
            None,
        ));
        assert!(!body_armor_fits_with(
            Species::Nautilus,
            "minecraft:nautilus",
            &custom_llama,
            &items,
            &tags,
            None,
        ));

        let custom_nautilus = with_equippable(
            "mymod:coral_shell",
            vec![
                ("slot", Tag::String("body".into())),
                (
                    "allowed_entities",
                    Tag::String("#minecraft:can_wear_nautilus_armor".into()),
                ),
            ],
        );
        assert!(body_armor_fits_with(
            Species::Nautilus,
            "minecraft:nautilus",
            &custom_nautilus,
            &items,
            &tags,
            None,
        ));
        assert!(body_armor_fits_with(
            Species::ZombieNautilus,
            "minecraft:zombie_nautilus",
            &custom_nautilus,
            &items,
            &tags,
            None,
        ));
        assert!(!body_armor_fits_with(
            Species::Horse,
            "minecraft:horse",
            &custom_nautilus,
            &items,
            &tags,
            None,
        ));

        // Omitted allowed_entities fits mounts that have a body slot, still not donkeys.
        let any_body = with_equippable(
            "minecraft:stick",
            vec![("slot", Tag::String("body".into()))],
        );
        assert!(body_armor_fits_with(
            Species::Horse,
            "minecraft:horse",
            &any_body,
            &items,
            &tags,
            None,
        ));
        assert!(body_armor_fits_with(
            Species::Llama,
            "minecraft:llama",
            &any_body,
            &items,
            &tags,
            None,
        ));
        assert!(body_armor_fits_with(
            Species::Nautilus,
            "minecraft:nautilus",
            &any_body,
            &items,
            &tags,
            None,
        ));
        assert!(!body_armor_fits_with(
            Species::Donkey,
            "minecraft:donkey",
            &any_body,
            &items,
            &tags,
            None,
        ));

        // Vanilla-named stacks with `!minecraft:equippable` removed are refused.
        assert!(!body_armor_fits_with(
            Species::Horse,
            "minecraft:horse",
            &without_equippable("minecraft:iron_horse_armor"),
            &items,
            &tags,
            None,
        ));
        assert!(!body_armor_fits_with(
            Species::Llama,
            "minecraft:llama",
            &without_equippable("minecraft:red_carpet"),
            &items,
            &tags,
            None,
        ));
        assert!(!body_armor_fits_with(
            Species::Nautilus,
            "minecraft:nautilus",
            &without_equippable("minecraft:copper_nautilus_armor"),
            &items,
            &tags,
            None,
        ));
    }
}
