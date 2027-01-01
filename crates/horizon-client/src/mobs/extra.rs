//! Per-mob attributes (`Attrs`), extended species state (`Extra`), and bounding-box reach (`BoxReach`).
use super::{
    ElytraAnimation, MannequinDescription, Mob, StoredEffect, SwimAnimation, Who, allay,
    animal_brain, armadillo, axolotl, bee, finalize, frog, gear, goat, illusioner, leash,
    monster_brain, panda, piglin, raider, stuck, villager, warden,
};
use horizon_core::geometry::{Aabb, Vec3};
use std::sync::Arc;

/// Per-mob attribute base values (the type's defaults unless changed).
#[derive(Clone, Copy, Debug)]
pub struct Attrs {
    pub speed: f64,
    pub attack_damage: f32,
    /// `Attributes.ATTACK_KNOCKBACK`: what a melee hit adds to its push (half of it).
    pub attack_knockback: f64,
    pub max_health: f32,
    pub follow_range: f64,
    pub knockback_resistance: f64,
    pub spawn_reinforcements: f64,
    pub jump_strength: f64,
}
/// `minecraft:wolf_armor`'s maximum damage.
pub const WOLF_ARMOR_DURABILITY: i32 = 64;
/// Species-specific persistent state (variants, colours, taming, ageing...).
#[derive(Clone, Debug, Default)]
pub struct Extra {
    /// Overridden while predicting a locally controlled mount.
    pub movement_trig: horizon_world::view_direction::MovementTrig,
    pub client_side: bool, // `Level.isClientSide`: a client copy, which `Entity.hurt` leaves alone.
    /// Accepted player-controlled moves waiting for the server's block-effects pass.
    pub client_moves: Option<Box<horizon_world::entity_move::MovementHistory>>,
    /// The yaw and pitch from before the rider's client moves since the last ridden step.
    pub turned_from: Option<[f32; 2]>,
    /// Saved fish/axolotl bucket flag; tadpoles save a constant true value.
    pub from_bucket: bool,
    /// Tags a mod gave the mob before it joined a level (`finalize_spawn`'s
    /// `UnspawnedMobEdits`): the level keeps a joined entity's tags with its
    /// saved data, so they move there when the mob joins.
    pub spawn_tags: Vec<String>,
    /// Loaded and command-created attributes for damage, absorption and travel.
    pub armor_attributes: Option<Box<horizon_world::attributes::entity::EntityAttributes>>,
    /// `Mob.lootTable`: the table its death rolls instead of its type's
    /// (saved as `DeathLootTable`).
    pub death_loot_table: Option<String>,
    /// `Mob.lootTableSeed` (`DeathLootTableSeed`): 0 for none.
    pub death_table_seed: i64,
    /// `Rabbit.moreCarrotTicks`: how long it is full of carrots (saved as `MoreCarrotTicks`).
    pub more_carrot_ticks: i32,
    /// `Ocelot.DATA_TRUSTING`: it no longer runs from players.
    pub trusting: bool,
    /// `Mannequin.DATA_IMMOVABLE`: it neither moves nor falls (`isEffectiveAi` is false).
    pub immovable: bool,
    /// `Mannequin.DATA_DESCRIPTION`: the text under its name.
    pub description: MannequinDescription,
    /// Runtime-only: `(world.revision, [x.to_bits(), y.to_bits(), z.to_bits()])` at which an
    /// immovable, invulnerable mannequin was last verified stationary in an inert environment
    /// (dry, unlit, not in powder snow).
    pub static_env_stamp: Option<(u64, [u64; 3], [u32; 2])>,
    /// `LivingEntity`'s `minecraft:scale` (`getScale`), which scales its box
    /// (`getDimensions`), eye height and model (`LivingEntityRenderState.scale`):
    /// the local player's own, on a client every living entity's from the server's
    /// attribute updates, and on a server the mob's own attribute as of its last
    /// `refreshDimensions`; 0 is the default, 1 (`Mob::model_scale`).
    pub model_scale: f32,
    /// Players: crouching and riding (HumanoidModel's poses).
    pub crouching: bool,
    /// A player's or mannequin's synced pose (`Entity.DATA_POSE`), which
    /// sets its box (`Avatar.POSES`).
    pub avatar_pose: crate::pose::Pose,
    /// `Entity.isSprinting` (`Entity.DATA_SHARED_FLAGS_ID`'s flag 3): the dust a
    /// player raises; a cat or ocelot dashing (`Cat/Ocelot.customServerAiStep`),
    /// which `LivingEntity.setSprinting`'s speed modifier makes faster.
    pub sprinting: bool,
    pub passenger: bool,
    /// AgeableMob.age: negative while a baby (a tadpole counts up to 24000).
    pub age: i32,
    /// `AgeLocked` (tadpoles fed a slime ball... and ageable mobs).
    pub age_locked: bool,
    /// `AgeableMob.ageLockParticleTimer`: growth particles left, and the cooldown. Not saved.
    pub age_lock_particle_timer: i32,
    /// AgeableMob.forcedAge: the age fed food added, restored as the age
    /// when it reaches 0 (`ForcedAge`).
    pub forced_age: i32,
    /// AgeableMob.forcedAgeTimer: ticks of happy villager particles left.
    pub forced_age_timer: i32,
    pub in_love: i32,
    pub love_player: bool,
    /// Texture/model variant index (cat type, horse colour, rabbit type...).
    pub variant: u8,
    /// Canonical non-vanilla villager outfit; `variant` is the plains fallback when present.
    pub villager_type: Option<Arc<str>>,
    /// Secondary variant (horse markings, tropical fish pattern colours, panda hidden gene).
    pub variant2: u8,
    /// Villager or zombie-villager profession; no numeric mirror is stored.
    pub profession: villager::ProfessionState,
    pub variant3: u8,
    /// VillagerData.level for villagers and zombie villagers.
    pub villager_level: i32,
    /// `MushroomCow.stewEffects`: what a brown one took from a flower, given
    /// back in its next bowl of stew. `None` is vanilla's null.
    pub stew_effects: Option<Vec<(Arc<str>, i32)>>,
    /// Dye colour id (sheep wool, collars).
    pub color: u8,
    /// `Fox.DATA_TRUSTED_ID_0` and `_1`: the players a fox trusts, first free
    /// slot first, and a third replaces the second (`Fox.addTrustedEntity`).
    pub trusted: [Option<[i32; 4]>; 2],
    pub last_stare_sound: Option<u32>,
    /// `Animal.LoveCause`: the player who fed this animal into love, which a
    /// fox's breeding hands to its baby as trust (`Fox.FoxBreedGoal.breed`).
    pub love_cause: Option<[i32; 4]>,
    pub sheared: bool,
    /// `Mob.canPickUpLoot` (also lets dispensers equip it).
    pub pick_up_loot: bool,
    /// What the mob holds and wears, in each `EquipmentSlot` (`LivingEntity.equipment`):
    /// the hands, armour, body (horse and wolf armour, harnesses, carpets)
    /// and saddle, with their count, damage and components. The enchantments
    /// and trims of the hands and armour are overlaid from `gear`.
    pub equipment: horizon_items::equipment::Equipment,
    /// `Cat.RELAX_STATE_ONE`: watching a sleeping owner before lying down.
    pub relax_one: bool,
    /// `Cat.isLyingOnTopOfSleepingPlayer` (the client's own, from `Cat.handleLieDown`).
    pub on_sleeper: bool,
    pub chested: bool,
    /// The chest contents of a donkey or mule (15 slots).
    pub items: Vec<Option<crate::items::ItemStack>>,
    /// InventoryCarrier stacks by slot (`villager::put_container_slot`): Piglin/trader (8 slots),
    /// Pillager (5).
    pub inventory: Vec<crate::items::ItemStack>,
    /// `AbstractHorse.temper` of every equine (horses, llamas, camels).
    /// Loaded signed values are independent of the gameplay modification cap.
    pub equine_temper: i32,
    pub tame: bool,
    /// `TamableAnimal.isOrderedToSit` (the saved order), and in `sitting_pose`
    /// `isInSittingPose` (bit 1 of `DATA_FLAGS_ID`, which only a sit goal writes).
    pub sitting: bool,
    pub sitting_pose: bool,
    /// `Parrot.partyParrot` and `jukebox`: the playing jukebox it dances to.
    pub party_jukebox: Option<[i32; 3]>,
    /// The owner's UUID: a tamed animal's, or the reference a vex was loaded with.
    pub owner: Option<[i32; 4]>,
    /// `Vindicator.isJohnny`: a custom name that was ever `Johnny`, which
    /// `setCustomName` latches and nothing clears.
    pub johnny: bool,
    /// Slime/magma cube size (0 = not sized).
    pub size: i32,
    /// Sheep eat-grass / iron golem attack / ravager animation ticks.
    pub anim_ticks: i32,
    pub egg_time: i32,
    pub anger: i32,
    /// `NeutralMob.getPersistentAngerEndTime`: the absolute game time the
    /// anger ends at, -1 when the mob is calm. The save keeps it, so the
    /// anger goes on while the chunk is unloaded.
    pub anger_end: i64,
    /// A legacy `AngerTime` read from a save: ticks of anger left, not yet
    /// turned into the absolute `anger_end`
    /// (`NeutralMob.setTimeToRemainAngry` adds it to the level's game time).
    /// Loading has no clock, so `neutral_anger::finish_load_anger` (at admission
    /// and `/data` merge, else the first tick) settles it once known.
    pub anger_time: Option<i64>,
    /// Countdown and age when `anger_end` was last settled (`neutral_anger`).
    pub anger_stamp: Option<(i32, u32)>,
    /// `NeutralMob.getPersistentAngerTarget`: the entity the mob is angry
    /// at, which the save keeps with it.
    pub angry_at: Option<Who>,
    /// The `angry_at` UUID read from a save naming a mob the level has not
    /// resolved yet (`EntityReference`): `angry_at` is `Who::Mob(0)` while
    /// this is set, and the UUID is what a save writes back until the mob
    /// enters the level (`Game::resolve_angry_at_refs`).
    pub angry_at_ref: Option<[i32; 4]>,
    /// `IronGolem.isPlayerCreated` (`PlayerCreated`): built from blocks.
    pub player_created: bool,
    pub carried: Option<horizon_world::registry::BlockStateId>,
    pub charged: bool,
    /// `Creeper.explosionRadius` (`ExplosionRadius`, a byte): the blast's
    /// radius, 3 unless the save or a command says otherwise; a powered
    /// creeper blows with twice it (`explodeCreeper`).
    pub explosion_radius: i8,
    pub adopted_body: Option<Arc<str>>,
    pub using_item: i32,
    pub using_off_hand: bool,
    /// `LivingEntity.recentKineticEnemies`: when the entities this mob's
    /// spear stabbed in the current use were stabbed (game time). It exists
    /// only while a kinetic weapon is in use.
    pub stabbed: Option<Vec<(Who, i64)>>,
    /// `ItemStack.getUseAnimation` of the item in use (`None` when nothing is);
    /// a player model's arm pose and `isBlocking` follow it.
    pub use_animation: horizon_core::use_animation::UseAnimation,
    /// The `arm_pose` the items in the main and off hand declare, if any: the pose
    /// a humanoid model's arm takes holding it, in place of vanilla's.
    pub held_arm_pose: [Option<horizon_core::arm_pose::ArmPose>; 2],
    /// A client mod's head pitch for this window's own player model, this tick's then the last
    /// tick's, posed in place of [`Mob::head_pitch`]: that one is the player's look, which the
    /// first-person hands, commands and the server's rotation read, and stays as it is.
    pub shown_head_pitch: [Option<f32>; 2],
    /// `PiglinRenderer.extractRenderState`: the off hand holds a loved item.
    pub piglin_loved_offhand: bool,
    pub fall_flying: bool,
    pub fall_fly_ticks: i32,
    /// `Entity.deltaMovementOnPreviousTick`: the velocity before this tick's
    /// move, which the elytra lean interpolates from (`getDeltaMovementLerped`).
    pub previous_velocity: Vec3,
    /// `Entity.DATA_POSE` of another player, as the server sent it.
    pub synced_pose: u8,
    /// `LivingEntity.isAutoSpinAttack` (Riptide).
    pub auto_spin_attack: bool,
    /// `LivingEntity.DATA_ARROW_COUNT_ID` and `DATA_STINGER_COUNT_ID`: the
    /// arrows and bee stingers stuck in the body (`ArrowLayer`,
    /// `BeeStingerLayer`), with the timers that pull them out.
    pub stuck: stuck::Stuck,
    /// `Player.DATA_SHOULDER_PARROT_LEFT` and `_RIGHT`: the variant of the
    /// parrot on each shoulder (`ParrotOnShoulderLayer`).
    pub shoulder_parrots: [Option<i32>; 2],
    pub main_hand_left: bool,
    /// The skin layers a player hides (`PlayerModelPart` bits, set to
    /// `Avatar.DATA_PLAYER_MODE_CUSTOMISATION` inverted); 0 shows all.
    pub hidden_model_parts: u8,
    /// `AvatarRenderState.isSpectator`: a player in spectator mode shows only its head.
    pub spectator: bool,
    pub elytra: ElytraAnimation,
    pub swim: SwimAnimation,
    /// `ClientAvatarState` of a player: the cloak, bob and walked distance its cape swings with.
    pub avatar: crate::camera::AvatarBob,
    /// The arm the current swing moves (`currentSwing.hand().asArm`): `Some(true)`
    /// for the right arm.
    pub swing_right_arm: Option<bool>,
    /// The current swing is a STAB (`SwingAnimationType` 2): a spear's jab.
    pub swing_stab: bool,
    pub flag: bool,
    pub flag2: bool,
    /// `Guardian.clientSideTouchedGround`: set out of water while falling
    /// onto ground that can be stood on; the next tick moving up flopped.
    pub guardian_touched_ground: bool,
    /// `Bat.DATA_ID_FLAGS`: only bit zero is resting; save and sync the entire byte.
    pub bat_flags: i8,
    /// `AbstractHorse`'s `Bred` save flag: nothing sets it at runtime (no
    /// vanilla code calls `setBred` outside `readAdditionalSaveData`), so only
    /// a save or `/summon` gives it, and `followMommy` reads it.
    pub bred: bool,
    /// `Hoglin`'s `CannotBeHunted` save flag: a bastion's own hoglins have it,
    /// so its piglins leave them alone (`Hoglin.canBeHunted`).
    pub cannot_be_hunted: bool,
    /// `AbstractHorse.allowStandSliding`: the rider's jump sets it, and a
    /// horse still rearing then goes on with the rider's keys until the rear
    /// ends (`tick` clears it).
    pub stand_sliding: bool,
    /// Species scratch values (the wither's head targets and clocks, a ghast's power).
    pub ints: [i32; 6],
    pub counter: i32,
    /// Nautilus ATTACK_TARGET_COOLDOWN saved slot: None is absent,
    /// Some(MAX) is permanent, otherwise the remaining lifetime. The value is `counter`.
    pub nautilus_attack_cooldown_ttl: Option<i64>,
    pub counter2: i32,
    /// `Zombie.freezingTracker`'s affliction time (`FreezingTime`, -1 outside
    /// powder snow) and conversion time plus one (`FrostbiteConversionTime`).
    pub frostbite_time: i32,
    pub frostbite_conversion: i32,
    pub home: Option<[i32; 3]>,
    /// A copper golem's `openedChestPos`.
    pub opened_chest: Option<[i32; 3]>,
    pub point: Option<[f64; 3]>,
    /// `NEAREST_REPELLENT`: the nearest repelling block a hoglin or piglin
    /// sensed, looked up every 20 ticks.
    pub repellent: Option<[i32; 3]>,
    /// `SulfurCube.tickFuse` reached fuse 0 this tick: the cube was
    /// discarded (`discard()`), not killed, so no loot or death corpse
    /// follows, but its on-death mob effects and dropped lead still run
    /// through the corpses pass (`triggerOnDeathMobEffects(KILLED)` and
    /// `dropLeash()` before the discard).
    pub fuse_discarded: bool,
    pub vector: [f64; 3],
    /// Active status effects: (effect id, ticks left, amplifier).
    pub effects: Vec<StoredEffect>,
    /// Hidden effect instances behind an active effect, keyed by effect id.
    pub effect_chains: Vec<crate::effects::EffectInstance>,
    /// The effects above given with `hideParticles`: no swirls for them.
    pub hidden_effects: Vec<&'static str>,
    /// The effects above that are ambient (`MobEffectInstance.isAmbient`: a beacon's), whose swirls
    /// are faint.
    pub ambient_effects: Vec<&'static str>,
    /// `LivingEntity.DATA_EFFECT_PARTICLES` and `DATA_EFFECT_AMBIENCE_ID` as a
    /// server gave them: the swirls around it, and whether they are all faint.
    pub effect_particles: Vec<crate::particles::ParticleOptions>,
    pub effect_ambient: bool,
    /// The swirls of `effects` as the native mods left them
    /// (`effect_particle_modification`), sent while one listens.
    pub modified_effect_particles: Option<crate::effects::ModifiedEffectParticles>,
    /// An invisible illusioner's mirror images.
    pub illusions: Option<illusioner::Illusions>,
    /// A villager's claimed bed head and meeting bell.
    pub bed: Option<[i32; 3]>,
    pub meeting: Option<[i32; 3]>,
    /// Villager and wandering trader offers and experience.
    pub trade: Option<Box<crate::merchant::Trader>>,
    /// Who holds this mob's lead, a holder not yet found after loading, and
    /// the spin the rope's torque gives it.
    pub leash: Option<leash::Holder>,
    pub leash_pending: Option<leash::Pending>,
    /// The UUID of the player behind `Holder::Player` (host or guest).
    pub leash_player: Option<[i32; 4]>,
    pub leash_spin: f64,
    /// Server mod override for this mob, independent of the current holder. Never saved.
    pub leash_distances: Option<Arc<leash::Distances>>,
    /// More species scratch values.
    pub scratch: [i32; 4],
    /// Block positions a species remembers (a bat's `targetPosition`).
    pub positions: Vec<[i32; 3]>,
    /// A sniffer's explored ground (`SNIFFER_EXPLORED_POSITIONS`, newest
    /// first): a `GlobalPos`, because vanilla only refuses to dig a position
    /// it explored in the same dimension it is digging in.
    pub explored_positions: Vec<allay::GlobalPos>,
    /// A warden's brain, anger and vibrations.
    pub warden: Option<Box<warden::Warden>>,
    /// An allay's vibration listener and liked note block.
    pub allay: Option<Box<allay::State>>,
    /// A raider's patrol and raid state.
    pub raider: Option<Box<raider::State>>,
    /// A villager's raid activity and gossip.
    pub villager: Option<Box<villager::Ext>>,
    /// The sniffer's and the ghastling's brain.
    pub animal_brain: Option<Box<animal_brain::Brain>>,
    pub axolotl: axolotl::Animation,
    /// The mob or boat this one rides, and the mob riding it (`getVehicle`,
    /// `getFirstPassenger`).
    pub mount: Option<u32>,
    pub rider: Option<u32>,
    /// This rider's place in its vehicle's `getPassengers`, beside `Guest.vehicle_order`: the
    /// lowest goes first. Passengers that load together keep 0 and their list order.
    pub vehicle_order: i64,
    /// Where `positionRider` last seated this rider: its own vehicle
    /// attachment (`getPassengerRidingPosition(this).y` is its feet plus this)
    /// and the vehicle's box (`Mob.getAttackBoundingBox`, `getHitbox`).
    pub seat: Option<(u32, f64, Aabb)>,
    /// The living vehicle `positionRider` last seated this rider on, with
    /// its `yBodyRotO` and `yBodyRot`: a rider of a living vehicle is drawn
    /// from that body (`LivingEntityRenderer.solveBodyRot`), not its own.
    pub vehicle_body: Option<(u32, f32, f32)>,
    /// `Entity.boardingCooldown`: ticks after leaving a boat before a boat
    /// can pick this mob up again.
    pub boarding_cooldown: i32,
    /// A chicken carrying a zombie (`IsChickenJockey`).
    pub jockey: bool,
    /// A skeleton horse waiting to spring its trap, and how long it has waited.
    pub trap: bool,
    pub trap_time: i32,
    /// Enchantments on the equipment.
    pub gear: Option<Box<gear::Gear>>,
    /// The location-based enchantment effects of what it wears (Frost Walker,
    /// Soul Speed), kept only while it wears one.
    pub location_effects: Option<Box<gear::LocationEffects>>,
    /// `Mob.dropChances` by `EquipmentSlot` (`drops::SLOTS` order) when set
    /// explicitly; None uses the defaults of `drops::drop_chance`.
    pub drop_chances: Option<Box<[f32; 8]>>,
    /// `Mob.leftHanded`.
    pub left_handed: bool,
    /// The sound variant: index in the species' `*_sound_variant` registry
    /// (`finalize::sound_variants`); None is the default, `classic`.
    pub sound_variant: Option<u8>,
    /// `Zombie.canBreakDoors`.
    pub can_break_doors: bool,
    /// A goat's `IsScreamingGoat` and the horns it lost (left, right).
    pub screaming: bool,
    pub lost_horns: [bool; 2],
    /// A goat's lowered head and ram behaviours.
    pub goat: goat::State,
    /// Attribute bases and permanent modifiers set by `finalizeSpawn`.
    pub attributes: Option<Box<finalize::Attributes>>,
    /// Brain memories `finalizeSpawn` sets: (memory, value, ticks to expiry).
    pub memories: Vec<(&'static str, i64, i64)>,
    /// A camel's `LAST_POSE_CHANGE_TICK`, and its game time minus age at the last tick.
    pub pose_change_tick: i64,
    pub pose_epoch: Option<i64>,
    /// Whether a camel sits (`egg_time` is then the age it sat down at).
    pub camel_sitting: bool,
    /// `Entity.DATA_POSE` as a mob of a server has it (`sync::pose_id`).
    pub pose: u8,
    /// The school leader a fish follows, and a tropical fish that swims alone.
    pub leader: Option<u32>,
    pub lone: bool,
    /// The fish that follow this one (`AbstractSchoolingFish.schoolSize` - 1).
    pub followers: i32,
    /// The entity section it is in and when it entered it (a global sequence):
    /// vanilla's entity queries list the entities of a section in the order they
    /// entered it, the sections by x, z, y.
    pub section: [i32; 3],
    pub section_seq: u64,
    /// A breeze's or creaking's brain (`monster_brain`).
    pub brain: Option<Box<monster_brain::Brain>>,
    /// A bee's nectar, anger, flower and hive state.
    pub bee: Option<Box<bee::Bee>>,
    /// An armadillo's state and scare brain.
    pub armadillo: armadillo::State,
    /// A frog's brain memories and tongue target.
    pub frog: frog::State,
    /// A panda's flags, counters and amounts.
    pub panda: Option<Box<panda::State>>,
    /// What a piglin's or hoglin's brain remembers: its avoid target, the
    /// adults its sensor sees and the activity it is in.
    pub piglin: piglin::Memories,
    /// What the native mods last heard it hold and wear
    /// (`LivingEntity.lastEquipmentItems`, empty at first), by
    /// `EquipmentSlot` ordinal: see `Mob::equipment_stacks`.
    pub equipment_heard: Option<Box<horizon_items::equipment::Equipment>>,
    /// The live attribute map (`AttributeMap`), built when an item with
    /// attribute modifiers is worn or it is read. Mob logic still reads
    /// `MobType::attributes` and `attributes` above.
    pub live: crate::living_attributes::LivingAttributes,
    /// The knockback resistance modifiers of the items it wears or holds.
    pub gear_knockback: Option<Box<GearKnockback>>,
    /// What the game last read from the hands' `minecraft:death_protection`
    /// components (`game/totem.rs`); `None` until it has, when the totem's id
    /// stands in for the component.
    pub hand_protection: Option<HandProtection>,
}
/// The knockback resistance modifiers of the items a mob wears or holds, with
/// the stacks they were read from: the game reads them again only when one
/// of those stacks changes (`ItemStack.matches`).
#[derive(Clone, Debug, Default)]
pub struct GearKnockback {
    /// The hand and armor stacks, mainhand to head.
    pub worn: [Option<crate::items::ItemStack>; 6],
    pub modifiers: Vec<(f64, finalize::Op)>,
}
/// The `death_effects` of the `death_protection` component each hand's stack
/// carries; `None` for a hand without the component.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HandProtection {
    pub main: Option<Vec<crate::items::ConsumeEffect>>,
    pub off: Option<Vec<crate::items::ConsumeEffect>>,
}
impl Extra {
    /// The body item id (`getItemBySlot(BODY)`).
    pub fn body_id(&self) -> Option<&str> {
        self.body_stack().map(|s| &*s.item)
    }
    /// The body stack, with its count, damage and components.
    pub fn body_stack(&self) -> Option<&crate::items::ItemStack> {
        self.equipment.get(horizon_items::equipment::BODY)
    }
    pub fn set_body_stack(&mut self, stack: Option<crate::items::ItemStack>) {
        self.equipment.set(horizon_items::equipment::BODY, stack);
    }
    /// Wears a plain body item of this id.
    pub fn set_body(&mut self, item: Option<Arc<str>>) {
        self.set_body_stack(item.map(|id| crate::items::ItemStack::new_arc(id, 1)));
    }
    /// The durability the body armour has lost.
    pub fn body_damage(&self) -> i32 {
        self.body_stack().map_or(0, |s| s.damage as i32)
    }
    pub fn set_body_damage(&mut self, damage: i32) {
        if let Some(stack) = &mut self.equipment[horizon_items::equipment::BODY] {
            stack.damage = damage.max(0) as u32;
        }
    }
    /// `Mob.isSaddled`.
    pub fn saddled(&self) -> bool {
        self.equipment
            .get(horizon_items::equipment::SADDLE)
            .is_some()
    }
    /// Wears or takes off a plain saddle.
    pub fn set_saddled(&mut self, saddled: bool) {
        let saddle = saddled.then(|| crate::items::ItemStack::new("minecraft:saddle", 1));
        self.equipment.set(horizon_items::equipment::SADDLE, saddle);
    }

    /// The id of the item in `slot` (`EquipmentSlot` ordinal).
    pub fn slot_id(&self, slot: usize) -> Option<&str> {
        self.equipment.get(slot).map(|s| &*s.item)
    }
    /// The stack in `slot`, as it was kept (the `gear` enchantments and trim
    /// are not on it: `finalize::item_stack` overlays them).
    pub fn slot_stack(&self, slot: usize) -> Option<&crate::items::ItemStack> {
        self.equipment.get(slot)
    }
    pub fn set_slot_stack(&mut self, slot: usize, stack: Option<crate::items::ItemStack>) {
        self.equipment.set(slot, stack);
    }
    /// Puts one plain item of this id in `slot`.
    pub fn set_slot_id(&mut self, slot: usize, item: Option<Arc<str>>) {
        self.set_slot_stack(slot, item.map(|id| crate::items::ItemStack::new_arc(id, 1)));
    }
    pub fn main_hand_id(&self) -> Option<&str> {
        self.slot_id(horizon_items::equipment::MAINHAND)
    }
    pub fn off_hand_id(&self) -> Option<&str> {
        self.slot_id(horizon_items::equipment::OFFHAND)
    }
    pub fn head_id(&self) -> Option<&str> {
        self.slot_id(horizon_items::equipment::HEAD)
    }
    pub fn set_main_hand(&mut self, item: Option<Arc<str>>) {
        self.set_slot_id(horizon_items::equipment::MAINHAND, item);
    }
    pub fn set_main_hand_stack(&mut self, stack: Option<crate::items::ItemStack>) {
        self.set_slot_stack(horizon_items::equipment::MAINHAND, stack);
    }
    pub fn main_hand_stack(&self) -> Option<&crate::items::ItemStack> {
        self.slot_stack(horizon_items::equipment::MAINHAND)
    }
    /// `LivingEntity.swapHandItems`: the two hands trade their whole stacks,
    /// with the enchantments and trims `gear` keeps for them.
    pub fn swap_hands(&mut self) {
        use horizon_items::equipment::{MAINHAND, OFFHAND};
        let (main, off) = (
            self.equipment[MAINHAND].take(),
            self.equipment[OFFHAND].take(),
        );
        self.equipment[MAINHAND] = off;
        self.equipment[OFFHAND] = main;
        if let Some(g) = self.gear.as_deref_mut() {
            g.slots.swap(gear::MAIN, gear::OFF);
            g.trims.swap(gear::MAIN, gear::OFF);
        }
    }
    /// Empties `slot` and returns the id of what it held.
    pub fn take_slot_id(&mut self, slot: usize) -> Option<Arc<str>> {
        self.equipment[slot].take().map(|s| s.item)
    }
}
/// How far the boxes of a set of mobs reach from their positions: the widest reach sideways, below
/// and above among them, worked out from each mob's real box ([`Mob::bounds`]: a shulker's grows
/// toward its open lid, sideways or below its position). A box query over many mobs (a vehicle's,
/// against every mob of the level) tests each mob's position against this first, and works out the
/// box only for the mobs whose position comes close.
#[derive(Clone, Copy, Debug, Default)]
pub struct BoxReach {
    pub(super) half_width: f64,
    pub(super) below: f64,
    pub(super) height: f64,
}
impl BoxReach {
    pub fn of(mobs: &[Mob]) -> Self {
        mobs.iter().fold(Self::default(), |r, m| {
            let (b, p) = (m.bounds(), m.position);
            let (lo, hi) = (b.min_position(), b.max_position());
            Self {
                half_width: r
                    .half_width
                    .max(p.x - lo.x)
                    .max(hi.x - p.x)
                    .max(p.z - lo.z)
                    .max(hi.z - p.z),
                below: r.below.max(p.y - lo.y),
                height: r.height.max(hi.y - p.y),
            }
        })
    }
    /// Whether the box of `m`, one of the mobs this was worked out for, can meet `area`: a
    /// superset, the caller still tests the box.
    #[inline]
    pub fn may_meet(self, m: &Mob, area: Aabb) -> bool {
        let (lo, hi, p) = (area.min_position(), area.max_position(), m.position);
        p.x - self.half_width <= hi.x
            && p.x + self.half_width >= lo.x
            && p.z - self.half_width <= hi.z
            && p.z + self.half_width >= lo.z
            && p.y - self.below <= hi.y
            && p.y + self.height >= lo.y
    }
}
