//! What a dying mob leaves behind: `LivingEntity.die`'s drop step. The
//! killer's `killedEntity` hook (a charged creeper's head drop), then
//! `dropAllDeathLoot`: the entity loot table (drawn from the world's random
//! sequence), `Mob.dropCustomDeathLoot` (equipment by drop chance, with the
//! entity random), the species' extra drops (an enderman's carried block) and
//! the experience orbs.
use super::{Mob, Species, equine, gear, raider, render::DYE_NAMES};
use crate::random_sequences::RandomSequences;
use horizon_core::random::{LegacyRandom, LevelRandom, RandomSource};
use horizon_world::{
    loot::{
        EnchantedLevel, EntityLootParams, LootDamage, LootData, LootEffect, LootEntity, LootStack,
    },
    registry::BlockStateId,
};

/// `DropChances.DEFAULT_EQUIPMENT_DROP_CHANCE`.
pub const DEFAULT_DROP_CHANCE: f32 = 0.085;
/// `EquipmentSlot.VALUES`.
pub use horizon_world::loot::EQUIPMENT_SLOTS as SLOTS;

/// One thing a death leaves in the world, in spawn order.
#[derive(Clone, Debug, PartialEq)]
pub enum Drop {
    Item(LootStack),
    /// A whole stack a mob kept (in an equipment slot, its inventory or a
    /// horse's chest), with its damage, name and components, dropped as it is.
    Stack(crate::items::ItemStack),
    /// `Enderman.dropCustomDeathLoot`: the carried block's own drops, rolled
    /// with `enderman::carried_block_tool` (`enderman::carried_block_roll`).
    CarriedBlock(BlockStateId),
    /// The experience the mob is worth (`getExperienceReward`), before
    /// `ExperienceOrb.award` splits it into orbs.
    Experience(i32),
    /// A custom death drop with an explicit initial item-entity age.
    /// Bypasses stack-only table modifiers; joins the captured living drops.
    Aged(LootStack, i32),
}

/// How the mob died.
pub struct Death<'a> {
    pub loot: &'a LootData,
    /// The killing `DamageSource`.
    pub damage: Option<LootDamage>,
    /// `LAST_DAMAGE_PLAYER`: the player who last hurt the mob, when they are
    /// still in the world. Gone after they leave, even while the memory lasts.
    pub player: Option<LootEntity>,
    /// `LivingEntity.lastHurtByPlayerMemoryTime > 0` (`playerKilled`):
    /// experience and equipment follow this, not whether `player` is present.
    pub player_killed: bool,
    /// That player's luck.
    pub luck: f32,
    /// The entity the mob rides.
    pub vehicle: Option<LootEntity>,
    /// The `doMobLoot` game rule.
    pub mob_drops: bool,
    pub world_seed: i64,
    /// `ServerLevel.getRaidAt(blockPosition())` found an active raid: all a
    /// dying raider's `hasRaid` reads at the roll, since `Raider.die` takes
    /// it out of its own raid before `super.die` drops the loot.
    pub raid_at: bool,
    /// `Entity.get(CUSTOM_DATA)` of the dying mob: its saved `data`
    /// compound (empty when it has none). `None` is an unprojected capture
    /// (a `custom_data` predicate fails closed there).
    pub custom_data: Option<horizon_core::nbt::Tag>,
    /// The dying mob's score in each objective that has one.
    pub scores: std::collections::BTreeMap<String, i32>,
    /// The dying mob's [`LootEntity::nbt`].
    pub nbt: Option<horizon_core::nbt::Tag>,
}

/// What a death's loot rolls with: the world's random sequences, the level's
/// random and, when a mod listens, the game's answer to
/// `enchanted_entity_loot`, asked in the middle of a roll.
pub trait DeathRolls {
    fn sequences(&mut self) -> &mut RandomSequences;
    fn level_random(&mut self) -> &mut LegacyRandom;
    /// Whether [`Self::enchanted_level`] is to be asked at all.
    fn asks_enchanted_level(&self) -> bool {
        false
    }
    /// The level a loot table uses of `enchantment`, given the attacker's.
    fn enchanted_level(&mut self, _enchantment: &str, level: i32) -> i32 {
        level
    }
    /// The live target of `/loot ... kill` when a copy reads its saved data.
    fn target_nbt(&mut self) -> Option<horizon_core::nbt::Tag> {
        None
    }
}
/// A death's randoms and nothing else: no mod is asked.
pub struct PlainRolls<'a> {
    pub sequences: &'a mut RandomSequences,
    pub level_random: &'a mut LegacyRandom,
}
impl DeathRolls for PlainRolls<'_> {
    fn sequences(&mut self) -> &mut RandomSequences {
        self.sequences
    }
    fn level_random(&mut self) -> &mut LegacyRandom {
        self.level_random
    }
}

/// `instanceof Monster` (Monster.shouldDropLoot/shouldDropExperience).
pub fn is_monster(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Blaze
            | S::Bogged
            | S::Breeze
            | S::CaveSpider
            | S::Creaking
            | S::Creeper
            | S::Drowned
            | S::ElderGuardian
            | S::Enderman
            | S::Endermite
            | S::Evoker
            | S::Frostbite
            | S::Giant
            | S::Guardian
            | S::Husk
            | S::Illusioner
            | S::Parched
            | S::Piglin
            | S::PiglinBrute
            | S::Pillager
            | S::Ravager
            | S::Silverfish
            | S::Skeleton
            | S::Spider
            | S::Stray
            | S::Vex
            | S::Vindicator
            | S::Warden
            | S::Witch
            | S::Wither
            | S::WitherSkeleton
            | S::Zoglin
            | S::Zombie
            | S::ZombieVillager
            | S::ZombifiedPiglin
    )
}
/// `Mob.xpReward` as the constructors set it.
fn xp_reward(m: &Mob) -> i32 {
    use Species as S;
    match m.species() {
        S::Blaze | S::Breeze | S::Guardian | S::ElderGuardian | S::Evoker => 10,
        S::Vex | S::Endermite => 3,
        S::PiglinBrute | S::Ravager => 20,
        S::Wither => 50,
        S::Creaking => 0,
        // Hoglin.setBaby.
        S::Hoglin if m.is_baby() => 3,
        S::Ghast | S::Hoglin | S::Phantom | S::Shulker => 5,
        // Slime.setSize / MagmaCube.setSize (unsized cubes keep 0).
        S::Slime | S::MagmaCube => m.extra.size.max(0),
        s if is_monster(s) => 5,
        _ => 0,
    }
}
/// The mobs that extend `Animal`.
pub fn is_animal(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Armadillo
            | S::Axolotl
            | S::Bee
            | S::Camel
            | S::CamelHusk
            | S::Cat
            | S::Chicken
            | S::Cow
            | S::Donkey
            | S::Fox
            | S::Frog
            | S::HappyGhast
            | S::Goat
            | S::Hoglin
            | S::Horse
            | S::Llama
            | S::Mooshroom
            | S::Mule
            | S::Nautilus
            | S::Ocelot
            | S::Panda
            | S::Parrot
            | S::Pig
            | S::PolarBear
            | S::Rabbit
            | S::Sheep
            | S::SkeletonHorse
            | S::Sniffer
            | S::Strider
            | S::TraderLlama
            | S::Turtle
            | S::Wolf
            | S::ZombieHorse
            | S::ZombieNautilus
    )
}
/// AgeableWaterCreature and WaterAnimal.
fn is_water_creature(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Dolphin
            | S::GlowSquid
            | S::Squid
            | S::Cod
            | S::Salmon
            | S::Pufferfish
            | S::TropicalFish
            | S::Tadpole
    )
}
fn zombie_family(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Zombie | S::Husk | S::Drowned | S::Frostbite | S::ZombieVillager | S::ZombifiedPiglin
    )
}
fn is_raider(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Pillager | S::Vindicator | S::Evoker | S::Illusioner | S::Witch | S::Ravager
    )
}
/// The species whose body item Horizon draws and handles as armour (and whose
/// sun-protection slot is the body): the equines (a horse's armour, a llama's
/// carpet, a camel's harness) and the wolf, happy ghast, nautilus and sulfur cube.
pub fn body_slot_species(s: Species) -> bool {
    super::species::body_slot(s) || equine::is_equine(s)
}

/// The item a mob has in an `EquipmentSlot` (by name), with its enchantments.
pub fn slot_item(m: &Mob, slot: &str) -> Option<LootStack> {
    let (item, index) = match slot {
        "mainhand" => (m.extra.main_hand_id(), Some(gear::MAIN)),
        "offhand" => (m.extra.off_hand_id(), Some(gear::OFF)),
        "head" => (m.extra.head_id(), Some(gear::HEAD)),
        "chest" => (
            m.extra.slot_id(horizon_items::equipment::CHEST),
            Some(gear::CHEST),
        ),
        "legs" => (
            m.extra.slot_id(horizon_items::equipment::LEGS),
            Some(gear::LEGS),
        ),
        "feet" => (
            m.extra.slot_id(horizon_items::equipment::FEET),
            Some(gear::FEET),
        ),
        "body" => (m.extra.body_id(), None),
        "saddle" => {
            let saddle = m.saddle_item()?;
            let mut stack = loot_stack(&saddle.item, 1);
            stack.damage = saddle.damage as i32;
            for (e, l) in saddle.enchantments() {
                stack.enchantments.push((e.to_string(), *l as i32));
            }
            return Some(stack);
        }
        _ => (None, None),
    };
    // A panda keeps the whole stack it picked up in its mouth.
    let count = if slot == "mainhand" && m.species() == Species::Panda {
        super::panda::held_count(m)
    } else {
        1
    };
    let mut stack = loot_stack(item?, count as i32);
    if slot == "body" && m.species() == Species::Wolf {
        stack.damage = m.extra.body_damage();
    }
    if let Some(full) = stored_slot_stack(m, slot) {
        stack.damage = full.damage as i32;
        if m.species() != Species::Panda {
            stack.count = full.count as i32;
        }
    }
    if let (Some(index), Some(g)) = (index, gear::gear(m)) {
        for (e, l) in &g.slots[index] {
            stack.enchantments.push((e.to_string(), *l as i32));
        }
        if let Some(trim) = &g.trims[index] {
            let trim = Some(crate::item_data::trim::to_nbt(trim));
            stack.components.push(("minecraft:trim".to_owned(), trim));
        }
    }
    Some(stack)
}
/// The `finalize` slot of a drop slot's name, for the slots a stack is kept in.
fn slot_index(slot: &str) -> Option<usize> {
    use super::finalize as f;
    Some(match slot {
        "mainhand" => f::MAINHAND,
        "offhand" => f::OFFHAND,
        "head" => f::HEAD,
        "chest" => f::CHEST,
        "legs" => f::LEGS,
        "feet" => f::FEET,
        _ => return None,
    })
}
/// The whole stack the mob kept in `slot` (by name), when it kept one.
fn stored_slot_stack(m: &Mob, slot: &str) -> Option<crate::items::ItemStack> {
    match slot {
        "body" => m.equipment_stacks()[6].clone(),
        "saddle" => m.saddle_item(),
        _ => super::finalize::stored_stack(m, slot_index(slot)?),
    }
}
/// `EnchantmentHelper.has(stack, EnchantmentEffectComponents.PREVENT_EQUIPMENT_DROP)`
/// on a whole stack: whether its enchantments keep it from dropping.
fn stack_prevents_drop(loot: &LootData, stack: &crate::items::ItemStack) -> bool {
    let mut probe = loot_stack(&stack.item, stack.count as i32);
    probe.enchantments = stack
        .enchantments()
        .iter()
        .map(|(e, l)| (e.to_string(), *l as i32))
        .collect();
    loot.prevents_equipment_drop(&probe)
}
/// The drop of what the mob has in `slot`, given its `stack` after the drop
/// rolls: the whole stack the mob kept (with the rolled damage), else the loot stack.
fn slot_drop(m: &Mob, slot: &str, stack: LootStack) -> Drop {
    match stored_slot_stack(m, slot).filter(|_| m.species() != Species::Panda) {
        Some(mut full) => {
            full.damage = stack.damage.max(0) as u32;
            Drop::Stack(full)
        }
        None => Drop::Item(stack),
    }
}
/// `ItemStack.isBroken` as `Entity.spawnAtLocation` checks it since 26.4: a
/// damageable stack whose damage reached its max spawns nothing (the slot is
/// still cleared, as vanilla clears it after the null return).
fn stack_is_broken(
    loot: &LootData,
    stack: &LootStack,
    full: Option<&crate::items::ItemStack>,
) -> bool {
    damageable_max(loot, stack, full).is_some_and(|max| max > 0 && stack.damage >= max)
}
/// `setItemSlot(slot, EMPTY)`.
pub fn clear_slot(m: &mut Mob, slot: &str) {
    let index = match slot {
        "mainhand" => {
            m.extra.set_main_hand(None);
            gear::MAIN
        }
        "offhand" => {
            m.extra
                .set_slot_stack(horizon_items::equipment::OFFHAND, None);
            gear::OFF
        }
        "head" => {
            m.extra.set_slot_stack(horizon_items::equipment::HEAD, None);
            gear::HEAD
        }
        "chest" => {
            m.extra
                .set_slot_stack(horizon_items::equipment::CHEST, None);
            gear::CHEST
        }
        "legs" => {
            m.extra.set_slot_stack(horizon_items::equipment::LEGS, None);
            gear::LEGS
        }
        "feet" => {
            m.extra.set_slot_stack(horizon_items::equipment::FEET, None);
            gear::FEET
        }
        "body" => {
            m.extra.set_body_stack(None);
            return;
        }
        "saddle" => {
            m.set_saddle(None);
            return;
        }
        _ => return,
    };
    if m.extra.gear.is_some() {
        gear::set(m, index, Vec::new());
    }
}
fn loot_stack(item: &str, count: i32) -> LootStack {
    LootStack {
        item: item.to_owned(),
        count,
        damage: 0,
        enchantments: Vec::new(),
        potion: None,
        map: false,
        exploration: None,
        ominous_amplifier: None,
        stew_effects: Vec::new(),
        names: Vec::new(),
        components: Vec::new(),
    }
}
/// `Mob.dropChances.byEquipment(slot)`: the recorded chance, or the one the
/// game's spawn and equip paths give (saddles and body armour are put on by
/// `Equippable` and always drop; a captain's banner always drops; a vex
/// never drops its sword).
pub fn drop_chance(m: &Mob, slot: &str) -> f32 {
    let index = SLOTS.iter().position(|s| *s == slot).unwrap_or(0);
    if let Some(chances) = &m.extra.drop_chances {
        return chances[index];
    }
    match slot {
        // A saddle or a body-slot species' worn armour (put on by `Equippable`)
        // always drops; a body item elsewhere came from a command or a save.
        "saddle" => 2.0,
        "body" if body_slot_species(m.species()) => 2.0,
        "head" if is_raider(m.species()) && m.extra.head_id() == Some(raider::BANNER) => 2.0,
        "mainhand" if m.species() == Species::Vex => 0.0,
        _ => DEFAULT_DROP_CHANCE,
    }
}
/// `DropChances.isPreserved`: whether the slot's drop chance is > 1.0.
pub fn is_preserved(m: &Mob, slot: &str) -> bool {
    drop_chance(m, slot) > 1.0
}
/// `Mob.dropPreservedEquipment`: drops any equipped items whose drop chance is > 1.0.
pub fn drop_preserved_equipment(m: &mut Mob) -> Vec<crate::items::ItemStack> {
    use horizon_core::equipment_slot::EquipmentSlot;
    let mut dropped = Vec::new();
    for &slot in &SLOTS {
        if is_preserved(m, slot) {
            let eq_slot = match slot {
                "mainhand" => Some(EquipmentSlot::MainHand),
                "offhand" => Some(EquipmentSlot::OffHand),
                "feet" => Some(EquipmentSlot::Feet),
                "legs" => Some(EquipmentSlot::Legs),
                "chest" => Some(EquipmentSlot::Chest),
                "head" => Some(EquipmentSlot::Head),
                "body" => Some(EquipmentSlot::Body),
                "saddle" => Some(EquipmentSlot::Saddle),
                _ => None,
            };
            if let Some(eq) = eq_slot
                && let Some(stack) = super::finalize::equipment_stack(m, eq)
                && stack.count > 0
                && &*stack.item != "minecraft:air"
            {
                clear_slot(m, slot);
                dropped.push(stack);
            }
        }
    }
    dropped
}
/// The active effects a loot predicate reads of a mob or an armor stand.
pub fn loot_effects(
    effects: &[super::StoredEffect],
    ambient: &[&'static str],
    hidden: &[&'static str],
) -> Vec<LootEffect> {
    effects
        .iter()
        .map(|effect| LootEffect {
            id: crate::brewing::namespaced(effect.id).to_owned(),
            amplifier: effect.amplifier,
            duration: effect.duration,
            ambient: ambient.contains(&effect.id),
            visible: !hidden.contains(&effect.id),
        })
        .collect()
}
/// The facts loot predicates read about a mob.
pub fn loot_entity(m: &Mob, vehicle: Option<LootEntity>) -> LootEntity {
    use Species as S;
    let s = m.species();
    let mut e = LootEntity::new(&m.kind.id);
    e.position = Some([m.position.x, m.position.y, m.position.z]);
    e.on_fire = m.is_on_fire_by_type();
    e.baby = m.is_baby();
    e.vehicle = vehicle.map(Box::new);
    if matches!(s, S::Slime | S::MagmaCube | S::SulfurCube) {
        // An unsized cube has the synced default size 1.
        e.cube_size = Some(m.extra.size.max(1));
    }
    if s == S::Sheep {
        e.sheep = Some((
            DYE_NAMES[m.extra.color as usize & 15].to_owned(),
            m.extra.sheared,
        ));
    }
    if is_raider(s) {
        e.captain = Some(raider::is_captain(m));
        // Raider.hasRaid's `getCurrentRaid() != null`; the game adds the
        // other half, an active raid at its block (`ServerLevel.getRaidAt`).
        e.has_raid = raider::state(m).is_some_and(|s| s.raid_id.is_some());
    }
    if s == S::Frog {
        // The registry entry the mob carries, a pack's included, as the
        // chicken below reports it.
        e.frog_variant = super::finalize::variant_component(m).map(|(_, id)| id);
    }
    if s == S::Chicken {
        e.chicken_variant = super::finalize::variant_component(m).map(|(_, id)| id);
    }
    // `Villager.getVillagerData().type()` (also ZombieVillager's), the
    // `minecraft:villager/variant` a predicate reads.
    if matches!(s, S::Villager | S::ZombieVillager) {
        let table = super::render::VILLAGER_TYPES;
        e.villager_variant = Some(format!(
            "minecraft:{}",
            table[m.extra.variant as usize % table.len()]
        ));
    }
    e.powered = s == S::Creeper && m.extra.charged;
    // `Entity.get(CUSTOM_NAME)` and `CopyNameFunction`'s entity source: the
    // mob's custom name as its saved component tag.
    e.custom_name = m.custom_name_tag();
    e.effects = loot_effects(
        &m.extra.effects,
        &m.extra.ambient_effects,
        &m.extra.hidden_effects,
    );
    e.equipment = SLOTS
        .iter()
        .filter_map(|slot| {
            let mut stack = slot_item(m, slot)?;
            // Item predicates read the whole stack the mob keeps.
            if let Some(full) = stored_slot_stack(m, slot) {
                stack.components = full.loot_components();
            }
            Some((slot.to_string(), stack))
        })
        .collect();
    e
}
/// What a mob clears on itself in `LivingEntity.die`, before any loot is
/// rolled: `Wolf.die` drops the wet flag and the shake animation, so a wolf
/// killed mid-shake does not shake on the ground.
pub fn death_state(m: &mut Mob) {
    if m.species() == Species::Wolf {
        super::tame::die(m);
    }
}
/// What `roll_death` collected, for `finish_death`.
pub struct Rolled {
    out: Vec<Drop>,
    skulls: bool,
    allay_load: Option<(std::sync::Arc<str>, i32)>,
    table_rolled: bool,
}
/// What a mod may change about the chance of one equipment slot
/// (`GetEquipmentDropChanceEvent`), asked before its roll.
pub struct EquipmentChoice<'a> {
    pub slot: usize,
    /// The stack that would drop (the mob's whole stack, damage as it is).
    pub stack: &'a Drop,
    /// `DropChances.byEquipment`, before the enchantments.
    pub original: f32,
    /// Whether the slot is preserved: it drops without a player kill.
    pub preserved: bool,
    /// The chance after the enchantments of the killer and the victim.
    pub chance: f32,
}
/// `LivingEntity.die`'s drops for `m` (equipment it loses is removed from
/// it). Returns the drops in spawn order and whether a charged creeper
/// killer dropped a head (`Creeper.droppedSkulls`).
/// `level_random` is the level's random: what a table rolls with when it has
/// neither a seed nor a random sequence (`LootContext.Builder.create`).
pub fn die(
    m: &mut Mob,
    d: &Death,
    sequences: &mut RandomSequences,
    level_random: &mut LevelRandom,
) -> (Vec<Drop>, bool) {
    let rolled = roll_death(
        m,
        d,
        &mut PlainRolls {
            sequences,
            level_random,
        },
    );
    finish_death(m, d, rolled, None)
}
/// The first half of `die`: `dropFromLootTable`, which uses the world's
/// random sequences, and what comes before it.
pub fn roll_death(m: &mut Mob, d: &Death, rolls: &mut dyn DeathRolls) -> Rolled {
    let mut out = Vec::new();
    let mut table_rolled = false;
    death_state(m);
    let mut this = loot_entity(m, d.vehicle.clone());
    if this.captain.is_some() {
        this.has_raid = d.raid_at;
    }
    this.custom_data = d.custom_data.clone();
    this.scores = d.scores.clone();
    this.nbt = d.nbt.clone();
    let mut skulls = false;
    // Creeper.killedEntity: a charged creeper's victim drops its head.
    if let Some(source) = d.damage.as_ref().and_then(|x| x.source.as_ref())
        && source.kind == "minecraft:creeper"
        && source.powered
        && d.mob_drops
    {
        let params = EntityLootParams {
            this: this.clone(),
            damage: d.damage.clone(),
            player: None,
            luck: 0.0,
            origin: this.position,
        };
        let items = roll(d, "minecraft:charged_creeper/root", &params, rolls, 0);
        skulls = items.iter().any(|i| !i.is_empty());
        out.extend(items.into_iter().filter(|i| !i.is_empty()).map(Drop::Item));
    }
    let killed_by_player = d.player_killed;
    let s = m.species();
    // Fox.dropAllDeathLoot: whatever it holds in its mouth comes out first.
    if s == Species::Fox
        && let Some(stack) = slot_item(m, "mainhand")
    {
        out.push(slot_drop(m, "mainhand", stack));
        clear_slot(m, "mainhand");
    }
    // `LivingEntity.dropAllDeathLoot`'s `shouldDropLoot`: the loot table and
    // `dropCustomDeathLoot` only; `dropEquipment` below always runs.
    // Allay: what it carries (`ints[1]` of the held item) is its inventory.
    let allay_load = (s == Species::Allay)
        .then(|| {
            super::finalize::item(m, super::finalize::MAINHAND).map(|item| (item, m.extra.ints[1]))
        })
        .flatten();
    if let Some(table) = death_loot_table(m, d.mob_drops) {
        let origin = this.position;
        let params = EntityLootParams {
            this,
            damage: d.damage.clone(),
            player: d.player.clone().filter(|_| killed_by_player),
            luck: if killed_by_player { d.luck } else { 0.0 },
            origin,
        };
        let items = roll(d, &table, &params, rolls, m.extra.death_table_seed);
        out.extend(items.into_iter().filter(|i| !i.is_empty()).map(Drop::Item));
        table_rolled = true;
    }
    Rolled {
        out,
        skulls,
        allay_load,
        table_rolled,
    }
}
/// The second half of `die`: `Mob.dropCustomDeathLoot` (each slot's chance,
/// roll and clear, in order, with `choose` asked for a slot just before its
/// roll), the species' extras and the experience. Vanilla reads the chances' enchantments
/// at the attacker, so the loot place around this call is the attacker's.
pub fn finish_death(
    m: &mut Mob,
    d: &Death,
    rolled: Rolled,
    mut choose: Option<&mut dyn FnMut(EquipmentChoice<'_>) -> f32>,
) -> (Vec<Drop>, bool) {
    let Rolled {
        mut out,
        skulls,
        allay_load,
        table_rolled,
    } = rolled;
    let killed_by_player = d.player_killed;
    let s = m.species();
    if table_rolled {
        // Mob.dropCustomDeathLoot.
        let params = damage_context(d);
        for (index, slot) in SLOTS.iter().enumerate() {
            let stack = slot_item(m, slot);
            let Some((mut chance, preserve)) = slot_chance(m, d, params.as_ref(), slot) else {
                continue;
            };
            let Some(mut stack) = stack else { continue };
            if let Some(choose) = choose.as_mut() {
                let considered = slot_drop(m, slot, stack.clone());
                chance = choose(EquipmentChoice {
                    slot: index,
                    stack: &considered,
                    original: drop_chance(m, slot),
                    preserved: preserve,
                    chance,
                });
            }
            if d.loot.prevents_equipment_drop(&stack) || !(killed_by_player || preserve) {
                continue;
            }
            if m.random.next_float() >= chance {
                continue;
            }
            let full = stored_slot_stack(m, slot);
            if !preserve && let Some(max) = damageable_max(d.loot, &stack, full.as_ref()) {
                let inner = m.random.next_int_bound((max - 3).max(1)).unwrap_or(0);
                stack.damage = max - m.random.next_int_bound(1 + inner).unwrap_or(0);
            }
            if !stack_is_broken(d.loot, &stack, full.as_ref()) {
                out.push(slot_drop(m, slot, stack));
            }
            clear_slot(m, slot);
        }
        // Enderman.dropCustomDeathLoot: after Monster's, the carried block.
        if s == Species::Enderman
            && let Some(state) = m.extra.carried
        {
            out.push(Drop::CarriedBlock(state));
        }
        // WitherBoss.dropCustomDeathLoot: the star is spawned, then
        // `setExtendedLifetime` gives it `age = -6000`, so it outlives the
        // 6000-tick age discard by another 6000 ticks.
        if s == Species::Wither {
            out.push(Drop::Aged(loot_stack("minecraft:nether_star", 1), -6000));
        }
    }
    // Allay.dropEquipment: its inventory, then the main-hand item unless it
    // prevents equipment drops.
    if s == Species::Allay {
        if let Some(stack) = m.extra.allay.as_mut().and_then(|st| st.inventory.take()) {
            out.push(Drop::Stack(stack));
        }
        if let Some(stack) = slot_item(m, "mainhand")
            && !d.loot.prevents_equipment_drop(&stack)
            && !stack_is_broken(d.loot, &stack, stored_slot_stack(m, "mainhand").as_ref())
        {
            out.push(slot_drop(m, "mainhand", stack));
            clear_slot(m, "mainhand");
        }
    }
    // Allay.dropEquipment: its inventory, then the main-hand item unless it
    // prevents equipment drops.
    if let Some((item, carried)) = allay_load {
        if carried > 0 {
            out.push(Drop::Item(loot_stack(&item, carried)));
        }
        if let Some(stack) = slot_item(m, "mainhand")
            && !d.loot.prevents_equipment_drop(&stack)
            && !stack_is_broken(d.loot, &stack, stored_slot_stack(m, "mainhand").as_ref())
        {
            out.push(slot_drop(m, "mainhand", stack));
            clear_slot(m, "mainhand");
        }
    }
    // Piglin.dropCustomDeathLoot, inside `shouldDropLoot` (`table_rolled`):
    // everything in its inventory, as the whole stacks it kept
    // (`removeAllItems`, with no vanishing curse check).
    if s == Species::Piglin && table_rolled {
        for stack in m.extra.inventory.drain(..) {
            if stack.count > 0 {
                out.push(Drop::Stack(stack));
            }
        }
    }
    // dropEquipment: AbstractHorse's inventory, then a chested horse's chest.
    if equine::is_equine(s) {
        for stack in m.extra.items.iter().flatten() {
            if stack.count > 0 && !stack_prevents_drop(d.loot, stack) {
                out.push(Drop::Stack(stack.clone()));
            }
        }
        if m.extra.chested {
            out.push(Drop::Item(loot_stack("minecraft:chest", 1)));
            m.extra.chested = false;
        }
    }
    // dropExperience.
    if killed_by_player && drops_experience(m) && d.mob_drops {
        out.push(Drop::Experience(base_experience(m)));
    }
    (out, skulls)
}
/// The loot parameters the equipment drop chance enchantments read (no luck, no
/// killing player); none without a living attacker, where vanilla does not ask them.
/// `Mob.dropCustomDeathLoot` hands `processEquipmentDropChance` the attacker as its
/// entity, so `this` and ORIGIN are the attacker's, not the dying mob's.
fn damage_context(d: &Death) -> Option<EntityLootParams> {
    let damage = d.damage.clone()?;
    let attacker = damage.source.clone().filter(|a| a.living)?;
    Some(EntityLootParams {
        origin: attacker.position,
        this: attacker,
        damage: Some(damage),
        player: None,
        luck: 0.0,
    })
}
/// `Mob.dropCustomDeathLoot`'s chance for `slot` before the roll, and whether
/// the slot is preserved: none when `dropChances` is 0 (the slot is skipped),
/// else the chance after `EnchantmentHelper.processEquipmentDropChance`.
fn slot_chance(
    m: &mut Mob,
    d: &Death,
    params: Option<&EntityLootParams>,
    slot: &str,
) -> Option<(f32, bool)> {
    let chance = drop_chance(m, slot);
    if chance == 0.0 {
        return None;
    }
    let after = match params {
        Some(params) => d.loot.equipment_drop_chance(params, chance, &mut m.random),
        None => chance,
    };
    Some((after, chance > 1.0))
}
/// `ItemStack.isDamageableItem` (`has(MAX_DAMAGE) && has(DAMAGE) &&
/// !has(UNBREAKABLE)`) on what a mob wore in a slot, and the `getMaxDamage`
/// the death roll reads: the item's defaults as the whole stack the mob kept
/// (`full`) leaves them with its patch, so an unbreakable stack, one whose
/// patch removes `minecraft:damage` or `minecraft:max_damage`, or one whose
/// item never carried `minecraft:damage` is not rolled, and a patched
/// `minecraft:max_damage` bounds the roll. `stack` is the loot stack
/// `slot_item` read (its damage too is a set `minecraft:damage`).
fn damageable_max(
    loot: &LootData,
    stack: &LootStack,
    full: Option<&crate::items::ItemStack>,
) -> Option<i32> {
    let data = full.and_then(|s| s.data());
    let patched = |id: &str| data.and_then(|d| d.other(id));
    let has_max =
        patched("minecraft:max_damage").is_some() || loot.has_max_damage_component(&stack.item);
    let has_damage = stack.damage > 0
        || data.is_some_and(|d| {
            d.sets_component("minecraft:damage")
                || d.explicit_zero_damage
                || d.other("minecraft:damage").is_some()
        })
        || loot.has_damage_component(&stack.item);
    let unbreakable = if patched("!minecraft:unbreakable").is_some() {
        false
    } else {
        patched("minecraft:unbreakable").is_some() || loot.has_unbreakable_component(&stack.item)
    };
    if patched("!minecraft:max_damage").is_some()
        || patched("!minecraft:damage").is_some()
        || !has_max
        || !has_damage
        || unbreakable
    {
        return None;
    }
    Some(
        patched("minecraft:max_damage")
            .map(|v| horizon_world::datafix::dynamic::as_int(Some(v), 0).max(0))
            .unwrap_or_else(|| loot.max_damage(&stack.item)),
    )
}

/// The loot table `die` rolls for `m` (`LivingEntity.getLootTable`), when it
/// rolls one: none with `doMobLoot` off, nor for a baby that isn't a monster.
pub fn death_loot_table(m: &Mob, mob_drops: bool) -> Option<String> {
    // Mob.getLootTable: the mob's own `DeathLootTable`, else its type's
    // (`EntityType.getDefaultLootTable`: `entities/` before the type's path,
    // in its namespace, so a content mod's type rolls its own table).
    (mob_drops && (is_monster(m.species()) || !m.is_baby())).then(|| {
        m.extra.death_loot_table.clone().unwrap_or_else(|| {
            let id = m.kind.id.as_str();
            let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
            format!("{namespace}:entities/{path}")
        })
    })
}
/// `LootTable.getRandomItems(params, seed, ...)`: a nonzero seed's own random,
/// else the table's random sequence, else the level's random.
pub fn roll_entity_table(
    loot: &LootData,
    world_seed: i64,
    table: &str,
    params: &EntityLootParams,
    rolls: &mut dyn DeathRolls,
    seed: i64,
) -> Vec<LootStack> {
    if seed != 0 {
        let random = &mut LegacyRandom::new(seed);
        return if rolls.asks_enchanted_level() {
            let ask = &mut |_: &mut LegacyRandom, id: &str, level| rolls.enchanted_level(id, level);
            loot.roll_death_entity(table, random, params, ask)
        } else {
            loot.roll_entity(table, random, params)
        };
    }
    match loot.random_sequence(table) {
        Some(id) => roll_live_table(loot, table, params, rolls, |r| {
            r.sequences().get(id, world_seed)
        }),
        None => roll_live_table(loot, table, params, rolls, |r| r.level_random()),
    }
}
/// `LootTable.getRandomItems(params, seed, ...)` for a [`Death`] roll.
fn roll(
    d: &Death,
    table: &str,
    params: &EntityLootParams,
    rolls: &mut dyn DeathRolls,
    seed: i64,
) -> Vec<LootStack> {
    roll_entity_table(d.loot, d.world_seed, table, params, rolls, seed)
}
/// A roll on a random the game keeps (`home` finds it), with `roll` given the
/// question to ask at each level it reads. A listener asked in the middle of
/// the roll can reach that random, so it is back home while the listener runs,
/// and the roll carries on from wherever the listener left it. The two
/// callbacks take turns borrowing the game, so a copy sees the listener's edits.
pub fn roll_asked<R: Clone, T>(
    rolls: &mut dyn DeathRolls,
    home: impl for<'r> Fn(&'r mut dyn DeathRolls) -> &'r mut R,
    roll: impl FnOnce(
        &mut R,
        &mut EnchantedLevel<'_, R>,
        &dyn Fn() -> Option<horizon_core::nbt::Tag>,
    ) -> T,
) -> T {
    let mut random = home(rolls).clone();
    let rolls = std::cell::RefCell::new(rolls);
    let rolled = roll(
        &mut random,
        &mut |random: &mut R, enchantment: &str, level| {
            let mut rolls = rolls.borrow_mut();
            *home(*rolls) = random.clone();
            let level = rolls.enchanted_level(enchantment, level);
            *random = home(*rolls).clone();
            level
        },
        &|| rolls.borrow_mut().target_nbt(),
    );
    *home(rolls.into_inner()) = random;
    rolled
}
/// A death's roll on a random the game keeps: asked when a mod listens.
fn roll_live_table<R: RandomSource + Clone>(
    loot: &LootData,
    table: &str,
    params: &EntityLootParams,
    rolls: &mut dyn DeathRolls,
    home: impl for<'r> Fn(&'r mut dyn DeathRolls) -> &'r mut R,
) -> Vec<LootStack> {
    if !rolls.asks_enchanted_level() {
        return loot.roll_entity(table, home(rolls), params);
    }
    roll_asked(rolls, home, |random, ask, _| {
        loot.roll_death_entity(table, random, params, ask)
    })
}
/// `LivingEntity.shouldDropExperience`: babies drop none, except monsters and
/// hoglins; tadpoles never do.
pub fn drops_experience(m: &Mob) -> bool {
    match m.species() {
        Species::Tadpole => false,
        Species::Hoglin => true,
        s if is_monster(s) => true,
        _ => !m.is_baby(),
    }
}
/// The largest experience reward a content type's multiplier can produce.
/// Matches the direct-award API's limit so a death and a sculk catalyst do a
/// bounded amount of work.
pub const MAX_EXPERIENCE_REWARD: i32 = 1_000_000;
/// `getBaseExperienceReward` (no vanilla enchantment changes mob experience),
/// times a content type's `experience_multiplier`, truncated as Java's cast
/// to `int` does and capped at [`MAX_EXPERIENCE_REWARD`].
pub fn base_experience(m: &mut Mob) -> i32 {
    use Species as S;
    let s = m.species();
    let reward = match s {
        // Chicken.getBaseExperienceReward.
        S::Chicken if m.extra.jockey => 10,
        S::SulfurCube if m.is_baby() => 0,
        S::SulfurCube => 1 + m.random.next_int_bound(2).unwrap_or(0),
        // Hoglin / Piglin: the reward without the equipment bonus.
        S::Hoglin | S::Piglin => xp_reward(m),
        s if is_animal(s) || is_water_creature(s) => 1 + m.random.next_int_bound(3).unwrap_or(0),
        _ => {
            let mut reward = xp_reward(m);
            // Zombie.getBaseExperienceReward: babies are worth 2.5 times as much.
            if zombie_family(s) && m.is_baby() {
                reward = (reward as f32 * 2.5) as i32;
            }
            if reward > 0 {
                let mut result = reward;
                for slot in SLOTS {
                    // EquipmentSlot.canIncreaseExperience: all but the saddle.
                    if slot != "saddle"
                        && slot_item(m, slot).is_some()
                        && drop_chance(m, slot) <= 1.0
                    {
                        result += 1 + m.random.next_int_bound(3).unwrap_or(0);
                    }
                }
                result
            } else {
                reward
            }
        }
    };
    let multiplier = m.kind.experience_multiplier;
    let multiplied = if multiplier == 1.0 {
        f64::from(reward)
    } else {
        f64::from(reward) * multiplier
    };
    multiplied.min(f64::from(MAX_EXPERIENCE_REWARD)) as i32
}

#[cfg(test)]
mod death_loot_table_tests;
#[cfg(test)]
mod slot_tests;

#[cfg(test)]
#[path = "drops_tests.rs"]
mod drops_tests;
