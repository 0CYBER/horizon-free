//! What mob code calls on `ServerLevel` and `Level`: the level's data as one
//! borrow ([`MobParts`]) and its services, which the game implements once.
use crate::item_areas::ItemAreas;
use horizon_client::{
    blocks::BlockFacts,
    entities::ItemEntity,
    fast_hash::FxHashSet,
    items::{ItemStack, Items},
    join_seq::JoinList,
    mobs::{
        Mob, MobWorld,
        equip::{Facts, Slot},
    },
    stations::StationData,
    world::World,
};
use horizon_core::geometry::Vec3;

/// The level's data as mob code reads it: borrows only, nothing computed.
pub struct MobParts<'a> {
    pub mobs: &'a mut JoinList<Mob>,
    pub dropped: &'a mut JoinList<ItemEntity>,
    /// The last entity id handed out; the next entity takes this plus one (`ItemAreas` keys its cache on it).
    pub next_entity: u32,
    /// The mobs that ticked this tick.
    pub ticked: &'a FxHashSet<u32>,
    pub items: &'a Items,
    pub stations: &'a StationData,
    pub facts: &'a BlockFacts,
    pub world: &'a mut World,
    /// The level's retained dropped-item cells, between ticks: the item
    /// passes ([`crate::mob_looting`], [`crate::villagers`], [`crate::foxes`])
    /// rebuild them (after [`ItemAreas::invalidate`]) instead of allocating a
    /// fresh grid per pass.
    pub item_areas: &'a mut ItemAreas,
}

/// The services `Mob` code calls on its level beyond its data.
pub trait MobLevel {
    /// A stack prepared for the parts of its item's `can_equip`, kept from the
    /// first question to the last check before the equip.
    type Equip;
    fn parts(&mut self) -> MobParts<'_>;
    /// The mobs, shared: for reads beside [`MobLevel::mob_world`].
    fn mobs(&self) -> &[Mob];
    /// The item entities, shared: for reads beside [`MobLevel::mob_world`].
    fn dropped(&self) -> &[ItemEntity];
    /// The level as mob rules read it (collisions, line of sight).
    fn mob_world(&self) -> MobWorld<'_>;
    /// `Level.dimension()`.
    fn dimension(&self) -> &'static str;
    /// The UUID of the level's own player, when it has one (a window's world).
    fn host_uuid(&self) -> Option<[i32; 4]>;
    /// `AllayAi.getLikedPlayer`'s player by UUID (survival or creative only):
    /// the player's feet and eyes.
    fn player_by_uuid(&self, uuid: [i32; 4]) -> Option<(Vec3, [f64; 3])>;
    /// `ServerLevel.getGameRules().get(rule)` for a boolean rule.
    fn rule(&self, name: &str) -> bool;
    /// The `mob_griefing` rule, read without a name lookup.
    fn mob_griefing(&self) -> bool;
    /// Whether a mod lets `entity` grief where `rule` says so
    /// (`entity_mob_griefing`, NeoForge's `canEntityGrief`).
    fn entity_grief(&self, entity: u32, rule: bool) -> bool;
    /// Whether a mod may answer `entity_mob_griefing` differently from the rule: the
    /// sites that skip their whole work while griefing is off skip it only when no mod
    /// listens.
    fn grief_hooked(&self) -> bool;
    /// `new ItemEntity(level, x, y, z, stack)` and `addFreshEntity`: the item's
    /// own random draws its motion, returning its entity id when spawned.
    fn spawn_item_own(&mut self, stack: ItemStack, at: [f64; 3], pickup_delay: u32) -> Option<u32>;
    /// `new ItemEntity(level, x, y, z, stack, dx, dy, dz)` and `addFreshEntity`;
    /// `thrower` is `ItemEntity.setThrower`'s UUID (`BehaviorUtils.throwItem`),
    /// which saves as the item's `Thrower` NBT.
    fn spawn_item(
        &mut self,
        stack: ItemStack,
        at: [f64; 3],
        velocity: [f64; 3],
        pickup_delay: u32,
        thrower: Option<[i32; 4]>,
    ) -> Option<u32>;
    /// A stack split off an existing stack: give the copy its own provenance
    /// identity when this level tracks one (a no-op without a provenance host).
    fn rekey_copied_stack(&mut self, _stack: &mut ItemStack) {}
    /// The dropped item entity `id`, if it is still in the level.
    fn item_entity_mut(&mut self, id: u32) -> Option<&mut ItemEntity>;
    /// `Entity.getUUID` of a mob, made up for a new one.
    fn mob_uuid(&mut self, id: u32) -> [i32; 4];
    /// `Level.playSound` at a position, no player excluded.
    fn play_sound(&mut self, event: &str, at: [f64; 3], volume: f32, pitch: f32);
    /// `Level.playSound(except, mob, ...)` for mob `index`, from `source`; `except_actor`
    /// leaves out the acting player.
    fn play_mob_sound(
        &mut self,
        index: usize,
        event: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        except_actor: bool,
    );
    /// A block criterion trigger for the player `uuid`, unless a spectator.
    fn trigger_block_for(&mut self, uuid: [i32; 4], name: &str, pos: [i32; 3], stack: &ItemStack);
    /// `LivingEntity.onItemPickup`: the thrower's advancement trigger.
    fn on_item_pickup(&mut self, mob: usize, item: &ItemEntity);
    /// `LivingEntity.take`: the pickup animation toward the mob `collector`.
    fn take(&mut self, collector: u32, amount: u32, item: ItemEntity);
    /// `Entity.discard` of item entity `index`: it leaves the level.
    fn discard_item(&mut self, index: usize) -> ItemEntity;
    /// `LivingEntity.onEquipItem`'s game event for the mob `id`: EQUIP, or UNEQUIP.
    fn on_equip_item(&mut self, id: u32, at: [f64; 3], equip: bool);
    /// The input of `IItemExtension.canEquip` for `stack` and the mob `index`, prepared once.
    fn equip_prepare(&self, index: usize, stack: &ItemStack) -> Self::Equip;
    /// `LivingEntity.isEquippableInSlot` with `IItemExtension.canEquip` for the mob `index`:
    /// `data` is the stack's own `equippable` answer, which the parts of its item may change.
    fn equip_allows(&self, prepared: &Self::Equip, index: usize, slot: &str, data: bool) -> bool;
    /// Whether the preparation still holds for the mob `id` (nothing it read changed).
    fn equip_can_apply(&self, prepared: &Self::Equip, id: u32) -> bool;
    /// `Mob.equipItemIfPossible`: equips `stack` in the slot it takes and returns how many items
    /// that equip took. `Some(taken)` reports a completed equip, with `taken` at most the stack's
    /// count; `None` means nothing was equipped.
    fn equip_item_if_possible(&mut self, index: usize, stack: &ItemStack) -> Option<u32>;
    /// The numbers `Mob.compareArmor` and `compareWeapons` read off `stack` in `slot` for
    /// the mob `m`.
    fn stack_facts(&self, m: &Mob, stack: &ItemStack, slot: Slot) -> Facts;
}
