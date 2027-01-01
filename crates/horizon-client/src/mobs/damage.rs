//! Damage types, tags, targeting aim, and per-hit damage metadata (`Damage`, `DamageKind`, `NamedDamage`).
use super::{Species, Who};

/// A native damage type's registry name and the tags consumed by mob combat.
///
/// Native code supplies a static name and flags matching its data-pack damage
/// tags; `NamedDamage::registered` builds both from a damage registry entry,
/// interning its name. Register the same name/data for player damage, death
/// messages and loot predicates. Unset tags are false.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamedDamage {
    pub name: &'static str,
    pub tags: u32,
}
impl NamedDamage {
    pub const IS_FIRE: u32 = 1 << 0;
    pub const BYPASSES_ARMOR: u32 = 1 << 1;
    pub const NO_KNOCKBACK: u32 = 1 << 2;
    pub const BYPASSES_INVULNERABILITY: u32 = 1 << 3;
    pub const BYPASSES_EFFECTS: u32 = 1 << 4;
    pub const BYPASSES_RESISTANCE: u32 = 1 << 5;
    pub const PANIC_CAUSES: u32 = 1 << 6;
    pub const IS_PROJECTILE: u32 = 1 << 7;
    pub const IS_EXPLOSION: u32 = 1 << 8;
    pub const IS_FALL: u32 = 1 << 9;
    pub const BYPASSES_ENCHANTMENTS: u32 = 1 << 10;
    pub const SULFUR_CUBE_WITH_BLOCK_IMMUNE_TO: u32 = 1 << 11;
    pub const WITHER_IMMUNE_TO: u32 = 1 << 12;
    pub const BYPASSES_WOLF_ARMOR: u32 = 1 << 13;
    pub const DAMAGES_HELMET: u32 = 1 << 14;

    /// Each flag with the damage tag it stands for.
    const TAG_FLAGS: [(u32, &'static str); 15] = [
        (Self::IS_FIRE, "minecraft:is_fire"),
        (Self::BYPASSES_ARMOR, "minecraft:bypasses_armor"),
        (Self::NO_KNOCKBACK, "minecraft:no_knockback"),
        (
            Self::BYPASSES_INVULNERABILITY,
            "minecraft:bypasses_invulnerability",
        ),
        (Self::BYPASSES_EFFECTS, "minecraft:bypasses_effects"),
        (Self::BYPASSES_RESISTANCE, "minecraft:bypasses_resistance"),
        (Self::PANIC_CAUSES, "minecraft:panic_causes"),
        (Self::IS_PROJECTILE, "minecraft:is_projectile"),
        (Self::IS_EXPLOSION, "minecraft:is_explosion"),
        (Self::IS_FALL, "minecraft:is_fall"),
        (
            Self::BYPASSES_ENCHANTMENTS,
            "minecraft:bypasses_enchantments",
        ),
        (
            Self::SULFUR_CUBE_WITH_BLOCK_IMMUNE_TO,
            "minecraft:sulfur_cube_with_block_immune_to",
        ),
        (Self::WITHER_IMMUNE_TO, "minecraft:wither_immune_to"),
        (Self::BYPASSES_WOLF_ARMOR, "minecraft:bypasses_wolf_armor"),
        (Self::DAMAGES_HELMET, "minecraft:damages_helmet"),
    ];

    pub const fn new(name: &'static str, tags: u32) -> Self {
        Self { name, tags }
    }

    /// The registered damage type `name` with the tags `catalog` gives it,
    /// or None when the registry has no such type. The name is interned: the
    /// registries hold a handful of ids, so one copy of each is kept for the
    /// rest of the run.
    pub fn registered(catalog: &horizon_world::damage_source::Catalog, name: &str) -> Option<Self> {
        let id = catalog.id(name)?;
        let name = Self::intern(name);
        let tags = Self::TAG_FLAGS
            .iter()
            .filter(|(_, tag)| catalog.in_tag(id, tag))
            .fold(0, |tags, (flag, _)| tags | flag);
        Some(Self { name, tags })
    }
    /// The name interned for the run, as [`Self::registered`] keeps it.
    fn intern(name: &str) -> &'static str {
        use std::{collections::HashSet, sync::Mutex};
        static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
        let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        let names = names.get_or_insert_default();
        match names.get(name) {
            Some(&found) => found,
            None => {
                let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
                names.insert(leaked);
                leaked
            }
        }
    }
    /// The damage type `name` without its tags: where no catalog is at hand
    /// (a mob tick reading its weapon's `damage_type` component), the game
    /// re-resolves the tags from its catalog when the hit lands.
    pub fn bare(name: &str) -> Self {
        Self {
            name: Self::intern(name),
            tags: 0,
        }
    }
    /// The guest's synchronized holder and tag IDs belong to this connection,
    /// not to a server (possibly in the same process) or the prepared catalog.
    pub fn received(registries: &horizon_protocol::registry::Dynamic, name: &str) -> Option<Self> {
        const KEY: &str = "minecraft:damage_type";
        let id = registries.id(KEY, name)?;
        registries.data(KEY, id)?;
        let tags = Self::TAG_FLAGS
            .iter()
            .filter(|(_, tag)| {
                registries
                    .tag(KEY, tag)
                    .is_some_and(|ids| ids.contains(&id))
            })
            .fold(0, |tags, (flag, _)| tags | flag);
        Some(Self {
            name: mod_api::wire::intern(name).ok()?,
            tags,
        })
    }

    pub const fn has(self, tag: u32) -> bool {
        self.tags & tag != 0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageKind {
    /// A registered native damage type; vanilla kinds keep their existing tags.
    Named(NamedDamage),
    PlayerAttack,
    /// `mace_smash`: a mace hit after a fall (the player attack tags too).
    MaceSmash,
    /// `spear`: a stab of a spear (the player attack tags too).
    Spear,
    MobAttack,
    /// `mob_attack_no_aggro`: a goat's ram, the one type in `#no_anger`.
    MobAttackNoAggro,
    Arrow,
    /// `trident`: a thrown trident's hit (`DamageSources.trident`), which keeps
    /// its own `death.attack.trident` ("impaled by").
    Trident,
    Thrown,
    Fireball,
    Explosion,
    Fall,
    /// `fly_into_wall`: gliding into a horizontal collision.
    FlyIntoWall,
    FallingBlock,
    FallingStalactite,
    OnFire,
    InFire,
    /// `campfire`: standing in a lit campfire (`CampfireBlock.entityInside`).
    Campfire,
    Lava,
    Drown,
    /// `dry_out`: an axolotl out of water for too long.
    DryOut,
    Magic,
    /// `indirect_magic`: a thrown potion's hit (`DamageSources.indirectMagic`),
    /// which, unlike `magic`, knocks back.
    IndirectMagic,
    Sting,
    Cactus,
    /// `sweet_berry_bush`.
    SweetBerryBush,
    Generic,
    InWall,
    Thorns,
    SonicBoom,
    /// `freeze`: a fully frozen mob in powder snow.
    Freeze,
    /// `fell_out_of_world`: below the world's floor.
    OutOfWorld,
    /// `cramming`: crushed by the mobs around it.
    Cramming,
    /// `falling_anvil`: an anvil landing on it (it damages a helmet).
    FallingAnvil,
    /// `fireworks`: a firework rocket's burst (an explosion for Blast Protection).
    Fireworks,
    /// `generic_kill`: a kill that bypasses invulnerability.
    GenericKill,
    /// `lightning_bolt`.
    LightningBolt,
    /// `outside_border`: past the world border.
    OutsideBorder,
    /// `spit`: a llama's spit.
    Spit,
    /// `stalagmite`: a fall onto a stalagmite (a fall for Feather Falling).
    Stalagmite,
    /// `starve`: no food left.
    Starve,
    /// `hot_floor`: stepping on a magma block.
    HotFloor,
    /// `sulfur_cube_hot`: a sulfur cube's hot floor (a fire).
    SulfurCubeHot,
    /// `wind_charge`: a wind charge's burst (a projectile).
    WindCharge,
    /// `wither`: the wither effect.
    Wither,
    /// `wither_skull`: an owned wither skull's hit (`DamageSources.witherSkull`).
    WitherSkull,
}
impl DamageKind {
    /// DamageTypeTags.BYPASSES_INVULNERABILITY
    pub fn bypasses_invulnerability(self) -> bool {
        if let Self::Named(named) = self {
            return named.has(NamedDamage::BYPASSES_INVULNERABILITY);
        }
        matches!(self, DamageKind::OutOfWorld | DamageKind::GenericKill)
    }
    /// DamageTypeTags.BYPASSES_EFFECTS
    pub fn bypasses_effects(self) -> bool {
        if let Self::Named(named) = self {
            return named.has(NamedDamage::BYPASSES_EFFECTS);
        }
        matches!(self, DamageKind::Starve)
    }
    /// DamageTypeTags.BYPASSES_RESISTANCE
    pub fn bypasses_resistance(self) -> bool {
        if let Self::Named(named) = self {
            return named.has(NamedDamage::BYPASSES_RESISTANCE);
        }
        matches!(self, DamageKind::OutOfWorld | DamageKind::GenericKill)
    }
    /// DamageTypeTags.BYPASSES_WOLF_ARMOR: a wolf's armour does not take these
    /// hits (`Wolf.canArmorAbsorb`). The builtin kinds below are the tag's
    /// direct members; `out_of_world` and `generic_kill` belong to it only
    /// transitively through `#bypasses_invulnerability`, which the builtin
    /// kinds answer separately (their caller combines both checks), while a
    /// named type resolves the nested tag and so carries this flag already.
    pub fn bypasses_wolf_armor(self) -> bool {
        if let Self::Named(named) = self {
            return named.has(NamedDamage::BYPASSES_WOLF_ARMOR);
        }
        matches!(
            self,
            DamageKind::Cramming
                | DamageKind::Drown
                | DamageKind::DryOut
                | DamageKind::Freeze
                | DamageKind::InWall
                | DamageKind::IndirectMagic
                | DamageKind::Magic
                | DamageKind::OutsideBorder
                | DamageKind::Starve
                | DamageKind::Thorns
                | DamageKind::Wither
        )
    }
    /// DamageTypeTags.DAMAGES_HELMET: falling anvils, blocks and stalactites.
    pub fn damages_helmet(self) -> bool {
        if let Self::Named(named) = self {
            return named.has(NamedDamage::DAMAGES_HELMET);
        }
        matches!(
            self,
            DamageKind::FallingBlock | DamageKind::FallingAnvil | DamageKind::FallingStalactite
        )
    }
    /// DamageTypeTags.BYPASSES_ENCHANTMENTS: `sonic_boom` alone in vanilla.
    pub fn bypasses_enchantments(self) -> bool {
        if let Self::Named(named) = self {
            return named.has(NamedDamage::BYPASSES_ENCHANTMENTS);
        }
        matches!(self, DamageKind::SonicBoom)
    }
}
/// `source.getEntity()` of a blow, as `SulfurCube.knockback` reads it: `getEyePosition()`,
/// `getLookAngle()` and `position()`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    pub eye: [f64; 3],
    pub look: [f64; 3],
    pub feet: [f64; 3],
}
/// A damage source: its type, the attacking entity and where it came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Damage {
    pub kind: DamageKind,
    pub attacker: Option<Who>,
    pub from: Option<[f64; 3]>,
    pub attacker_species: Option<Species>,
    /// `DamageSource.getDirectEntity() != null` where the factory's direct
    /// entity is not already implied by `kind`/`attacker`: an explosion
    /// whose direct entity is the exploding entity itself (an ownerless
    /// primed TNT, cart or crystal), with no causing entity. See
    /// [`Damage::has_direct_entity`].
    pub direct: bool,
    /// The direct entity is a burning `AbstractArrow` (an arrow or a thrown
    /// trident on fire), as `SulfurCube.hurtServer` reads it from
    /// `source.getDirectEntity()`: its damage type is unchanged (never
    /// `is_fire` by this alone), but the flag lights an explosive cube's
    /// fuse inside the hurt, before its knockback.
    pub direct_on_fire: bool,
}
impl Damage {
    pub fn fall() -> Self {
        Self::of(DamageKind::Fall)
    }
    pub fn of(kind: DamageKind) -> Self {
        Self {
            kind,
            attacker: None,
            from: None,
            attacker_species: None,
            direct: false,
            direct_on_fire: false,
        }
    }
    pub fn player(from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::PlayerAttack,
            attacker: Some(Who::Player),
            from: Some(from),
            attacker_species: None,
            direct: true,
            direct_on_fire: false,
        }
    }
    /// `DamageSources.mace`: a player's smash attack.
    pub fn mace(from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::MaceSmash,
            attacker: Some(Who::Player),
            from: Some(from),
            attacker_species: None,
            direct: true,
            direct_on_fire: false,
        }
    }
    /// `DamageSources.spear`: a player's stab with a spear.
    pub fn spear(from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::Spear,
            attacker: Some(Who::Player),
            from: Some(from),
            attacker_species: None,
            direct: true,
            direct_on_fire: false,
        }
    }
    /// `DamageSources.indirectMagic(potion, owner)`: `attacker` is the owner
    /// (none for a dispenser's potion), `from` the potion's position, which
    /// the knockback pushes away from.
    pub fn indirect_magic(attacker: Option<Who>, from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::IndirectMagic,
            attacker,
            from: Some(from),
            attacker_species: None,
            direct: true,
            direct_on_fire: false,
        }
    }
    /// `DamageSources.fireworks(rocket, owner)`: `attacker` is the owner
    /// (none for a rocket nobody fired), `from` the rocket's position, which
    /// the knockback pushes away from (`calculateHorizontalHurtKnockbackDirection`).
    pub fn fireworks(attacker: Option<Who>, from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::Fireworks,
            attacker,
            from: Some(from),
            attacker_species: None,
            direct: true,
            direct_on_fire: false,
        }
    }
    pub fn mob(id: u32, from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::MobAttack,
            attacker: Some(Who::Mob(id)),
            from: Some(from),
            attacker_species: None,
            direct: true,
            direct_on_fire: false,
        }
    }
    pub fn with_species(mut self, species: Species) -> Self {
        self.attacker_species = Some(species);
        self
    }
    /// DamageTypeTags.PANIC_CAUSES
    pub fn causes_panic(&self) -> bool {
        if let DamageKind::Named(named) = self.kind {
            return named.has(NamedDamage::PANIC_CAUSES);
        }
        !matches!(
            self.kind,
            DamageKind::Fall
                | DamageKind::Drown
                | DamageKind::DryOut
                | DamageKind::Generic
                | DamageKind::InWall
                | DamageKind::SweetBerryBush
                | DamageKind::OutOfWorld
                | DamageKind::FallingBlock
                | DamageKind::FallingAnvil
                | DamageKind::Cramming
                | DamageKind::GenericKill
                | DamageKind::OutsideBorder
                | DamageKind::Spit
                | DamageKind::Stalagmite
                | DamageKind::Starve
                | DamageKind::Campfire
                // `mob_attack` panics; its no-aggro twin is not in the tag.
                | DamageKind::MobAttackNoAggro
        )
    }
    /// DamageTypeTags.BYPASSES_ARMOR
    pub fn bypasses_armor(&self) -> bool {
        if let DamageKind::Named(named) = self.kind {
            return named.has(NamedDamage::BYPASSES_ARMOR);
        }
        matches!(
            self.kind,
            DamageKind::Fall
                | DamageKind::FlyIntoWall
                | DamageKind::OnFire
                | DamageKind::Drown
                | DamageKind::Magic
                | DamageKind::IndirectMagic
                | DamageKind::InWall
                | DamageKind::Generic
                | DamageKind::SonicBoom
                | DamageKind::Freeze
                | DamageKind::OutOfWorld
                | DamageKind::Cramming
                | DamageKind::GenericKill
                | DamageKind::OutsideBorder
                | DamageKind::Stalagmite
                | DamageKind::Starve
                | DamageKind::Wither
        )
    }
    /// DamageTypeTags.IS_FALL
    pub fn is_fall(&self) -> bool {
        if let DamageKind::Named(named) = self.kind {
            return named.has(NamedDamage::IS_FALL);
        }
        // `ender_pearl` is `DamageKind::Fall` too.
        matches!(self.kind, DamageKind::Fall | DamageKind::Stalagmite)
    }
    pub fn is_fire(&self) -> bool {
        if let DamageKind::Named(named) = self.kind {
            return named.has(NamedDamage::IS_FIRE);
        }
        matches!(
            self.kind,
            DamageKind::OnFire
                | DamageKind::InFire
                | DamageKind::Campfire
                | DamageKind::HotFloor
                | DamageKind::Lava
                | DamageKind::Fireball
                | DamageKind::SulfurCubeHot
        )
    }
    /// DamageTypeTags.NO_KNOCKBACK
    pub fn no_knockback(&self) -> bool {
        if let DamageKind::Named(named) = self.kind {
            return named.has(NamedDamage::NO_KNOCKBACK);
        }
        matches!(
            self.kind,
            DamageKind::Explosion
                | DamageKind::Fall
                | DamageKind::FlyIntoWall
                | DamageKind::OnFire
                | DamageKind::InFire
                | DamageKind::Campfire
                | DamageKind::HotFloor
                | DamageKind::Lava
                | DamageKind::Drown
                | DamageKind::DryOut
                | DamageKind::Magic
                | DamageKind::Cactus
                | DamageKind::SweetBerryBush
                | DamageKind::Generic
                | DamageKind::InWall
                | DamageKind::Freeze
                | DamageKind::OutOfWorld
                | DamageKind::LightningBolt
                | DamageKind::Cramming
                | DamageKind::GenericKill
                | DamageKind::OutsideBorder
                | DamageKind::Stalagmite
                | DamageKind::Starve
                | DamageKind::SulfurCubeHot
                | DamageKind::Wither
                | DamageKind::Spear
        )
    }
    /// `DamageSource.getDirectEntity() != null`, as the vanilla factories
    /// leave it: a projectile, rocket, potion or spit is the direct entity
    /// even with no owner, and a melee factory passes its living attacker as
    /// both direct and causing entity. A falling block, anvil or stalactite
    /// is its own falling entity, and an explosion with no causing entity
    /// has the exploding entity itself as its direct entity; kind and
    /// `attacker` alone cannot tell either from the same kind with neither,
    /// so those read [`Damage::direct`] alone (set by the falling-block
    /// walk and the blast, and left false by `/damage` with no `by`/`cause`),
    /// as `indirect_magic` does (set by [`Damage::indirect_magic`] and the fangs).
    pub fn has_direct_entity(&self) -> bool {
        if self.direct || self.is_projectile() {
            return true;
        }
        match self.kind {
            DamageKind::Fireworks | DamageKind::Spit => true,
            DamageKind::PlayerAttack
            | DamageKind::MaceSmash
            | DamageKind::Spear
            | DamageKind::MobAttack
            | DamageKind::MobAttackNoAggro
            | DamageKind::Sting
            | DamageKind::Thorns
            | DamageKind::SonicBoom => self.attacker.is_some(),
            DamageKind::Named(named) => {
                self.attacker.is_some()
                    && matches!(
                        named.name,
                        "minecraft:player_attack"
                            | "minecraft:mob_attack"
                            | "minecraft:mob_attack_no_aggro"
                            | "minecraft:mace_smash"
                            | "minecraft:spear"
                            | "minecraft:sting"
                            | "minecraft:sonic_boom"
                            | "minecraft:thorns"
                    )
            }
            _ => false,
        }
    }
    pub fn is_projectile(&self) -> bool {
        if let DamageKind::Named(named) = self.kind {
            return named.has(NamedDamage::IS_PROJECTILE);
        }
        matches!(
            self.kind,
            DamageKind::Arrow
                | DamageKind::Trident
                | DamageKind::Thrown
                | DamageKind::Fireball
                | DamageKind::WindCharge
                | DamageKind::WitherSkull
        )
    }
    /// DamageTypeTags.WITHER_IMMUNE_TO: what a wither refuses outright.
    /// Vanilla's tag holds only `drown`.
    pub fn wither_immune_to(&self) -> bool {
        if let DamageKind::Named(named) = self.kind {
            return named.has(NamedDamage::WITHER_IMMUNE_TO);
        }
        matches!(self.kind, DamageKind::Drown)
    }
    /// `#sulfur_cube_with_block_immune_to`: the damage a cube with a block
    /// shrugs off and is only knocked about by.
    pub fn sulfur_cube_with_block_immune_to(&self) -> bool {
        if let DamageKind::Named(named) = self.kind {
            return named.has(NamedDamage::SULFUR_CUBE_WITH_BLOCK_IMMUNE_TO);
        }
        matches!(
            self.kind,
            DamageKind::PlayerAttack
                | DamageKind::MaceSmash
                | DamageKind::Spear
                | DamageKind::MobAttack
                | DamageKind::MobAttackNoAggro
                | DamageKind::Arrow
                | DamageKind::Trident
                | DamageKind::Thrown
                | DamageKind::Explosion
                | DamageKind::Fireworks
                | DamageKind::Fall
                | DamageKind::Sting
                | DamageKind::Cactus
                | DamageKind::Freeze
                | DamageKind::SweetBerryBush
                | DamageKind::HotFloor
                | DamageKind::FallingAnvil
                | DamageKind::FallingBlock
                | DamageKind::FallingStalactite
                | DamageKind::DryOut
                | DamageKind::Spit
                | DamageKind::Stalagmite
                | DamageKind::SulfurCubeHot
                | DamageKind::WindCharge
        )
    }
}
