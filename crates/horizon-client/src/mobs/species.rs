//! Supported vanilla mob types: model layers, default textures, animation
//! family, sounds, baby dimensions and the per-class constants
//! (`getMaxHeadXRot`, `getAmbientSoundInterval`, `getWaterSlowDown`...).
use super::{Brain, Flags, anim::Anim};

impl super::MobType {
    /// The vanilla entity type whose class this type's mobs are: the type
    /// itself, or the template a content mod's living type copies. What a
    /// class saves and syncs of its own (`Zombie.addAdditionalSaveData`, its
    /// entity data) follows it; the saved and sent id stays [`Self::id`].
    pub fn class_id(&self) -> &str {
        if self.id.starts_with("minecraft:") {
            &self.id
        } else {
            vanilla_id(self.species)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Species {
    Tadpole,
    ZombieHorse,
    SkeletonHorse,
    Giant,
    Pig,
    Cow,
    Mooshroom,
    Sheep,
    Chicken,
    Rabbit,
    Horse,
    Donkey,
    Mule,
    Llama,
    TraderLlama,
    Goat,
    Panda,
    PolarBear,
    Fox,
    Wolf,
    Cat,
    Ocelot,
    Parrot,
    Bee,
    Turtle,
    Armadillo,
    Frog,
    Axolotl,
    Squid,
    GlowSquid,
    Cod,
    Salmon,
    TropicalFish,
    Pufferfish,
    Dolphin,
    Bat,
    Villager,
    WanderingTrader,
    IronGolem,
    SnowGolem,
    CopperGolem,
    Zombie,
    Husk,
    Drowned,
    Frostbite,
    ZombieVillager,
    Skeleton,
    Stray,
    Bogged,
    Parched,
    WitherSkeleton,
    Creeper,
    Spider,
    CaveSpider,
    Enderman,
    Endermite,
    Silverfish,
    Slime,
    MagmaCube,
    Witch,
    Phantom,
    Pillager,
    Vindicator,
    Piglin,
    PiglinBrute,
    ZombifiedPiglin,
    Hoglin,
    Zoglin,
    Ghast,
    Blaze,
    Strider,
    Guardian,
    ElderGuardian,
    Shulker,
    Evoker,
    Illusioner,
    Vex,
    Ravager,
    Wither,
    Camel,
    Allay,
    Breeze,
    Sniffer,
    HappyGhast,
    Warden,
    Creaking,
    CamelHusk,
    Nautilus,
    ZombieNautilus,
    SulfurCube,
    Mannequin,
}
/// Baby bounding boxes (each class's BABY_DIMENSIONS).
#[derive(Clone, Copy, Debug)]
pub enum Baby {
    /// Not an ageable mob.
    None,
    /// EntityDimensions.scalable(w, h).withEyeHeight(e)
    Abs(f64, f64, f64),
    /// The adult dimensions scaled, with an optional explicit eye height.
    Scale(f64, Option<f64>),
}
pub struct Def {
    pub species: Species,
    pub name: &'static str,
    pub model: &'static str,
    pub texture: &'static str,
    pub anim: Anim,
    pub sounds: [&'static str; 3],
    pub step_sound: Option<&'static str>,
    pub baby: Baby,
}
macro_rules! sounds {
    ($voice:literal) => {
        [
            concat!("entity.", $voice, ".ambient"),
            concat!("entity.", $voice, ".hurt"),
            concat!("entity.", $voice, ".death"),
        ]
    };
}

macro_rules! def {
    ($s:ident, $name:literal, $tex:literal, $anim:expr, $sounds:expr, $step:expr, $baby:expr) => {
        def!(
            $s,
            $name,
            concat!($name, "#main"),
            $tex,
            $anim,
            $sounds,
            $step,
            $baby
        )
    };
    ($s:ident, $name:literal, $model:expr, $tex:literal, $anim:expr, $sounds:expr, $step:expr, $baby:expr) => {
        Def {
            species: Species::$s,
            name: $name,
            model: $model,
            texture: $tex,
            anim: $anim,
            sounds: $sounds,
            step_sound: $step,
            baby: $baby,
        }
    };
}
use Anim as A;
pub const ALL: &[Def] = &[
    def!(
        Pig,
        "pig",
        "entity/pig/pig_temperate",
        A::Quadruped,
        sounds!("pig"),
        Some("entity.pig.step"),
        Baby::Abs(0.45, 0.45, 0.40625)
    ),
    def!(
        Cow,
        "cow",
        "entity/cow/cow_temperate",
        A::Quadruped,
        sounds!("cow"),
        Some("entity.cow.step"),
        Baby::Abs(0.45, 0.7, 0.69)
    ),
    def!(
        Mooshroom,
        "mooshroom",
        "entity/cow/mooshroom_red",
        A::Quadruped,
        sounds!("cow"),
        Some("entity.cow.step"),
        Baby::Abs(0.45, 0.7, 0.69)
    ),
    def!(
        Sheep,
        "sheep",
        "entity/sheep/sheep",
        A::Sheep,
        sounds!("sheep"),
        Some("entity.sheep.step"),
        Baby::Abs(0.45, 0.65, 0.65625)
    ),
    def!(
        Chicken,
        "chicken",
        "entity/chicken/chicken_temperate",
        A::Chicken,
        sounds!("chicken"),
        Some("entity.chicken.step"),
        Baby::Abs(0.3, 0.4, 0.28125)
    ),
    def!(
        Rabbit,
        "rabbit",
        "entity/rabbit/rabbit_brown",
        A::Rabbit,
        sounds!("rabbit"),
        None,
        Baby::Abs(0.24, 0.4, 0.39)
    ),
    def!(
        ZombieHorse,
        "zombie_horse",
        "entity/horse/horse_zombie",
        A::Horse,
        sounds!("zombie_horse"),
        Some("entity.horse.step"),
        Baby::Scale(0.7, None)
    ),
    def!(
        SkeletonHorse,
        "skeleton_horse",
        "entity/horse/horse_skeleton",
        A::Horse,
        sounds!("skeleton_horse"),
        Some("entity.horse.step"),
        Baby::Scale(0.7, None)
    ),
    def!(
        Giant,
        "giant",
        "entity/zombie/zombie",
        A::Humanoid { zombie_arms: true },
        ["", "entity.generic.hurt", "entity.generic.death"],
        None,
        Baby::None
    ),
    def!(
        Horse,
        "horse",
        "entity/horse/horse_brown",
        A::Horse,
        sounds!("horse"),
        Some("entity.horse.step"),
        Baby::Scale(0.7, None)
    ),
    def!(
        Donkey,
        "donkey",
        "entity/horse/donkey",
        A::Horse,
        sounds!("donkey"),
        Some("entity.horse.step"),
        Baby::Scale(0.5, None)
    ),
    def!(
        Mule,
        "mule",
        "entity/horse/mule",
        A::Horse,
        sounds!("mule"),
        Some("entity.horse.step"),
        Baby::Scale(0.5, None)
    ),
    def!(
        Llama,
        "llama",
        "entity/llama/llama_creamy",
        A::Llama,
        sounds!("llama"),
        Some("entity.llama.step"),
        Baby::Scale(0.5, None)
    ),
    def!(
        TraderLlama,
        "trader_llama",
        "entity/llama/llama_creamy",
        A::Llama,
        sounds!("llama"),
        Some("entity.llama.step"),
        Baby::Scale(0.5, None)
    ),
    def!(
        Goat,
        "goat",
        "entity/goat/goat",
        A::Goat,
        sounds!("goat"),
        Some("entity.goat.step"),
        Baby::Abs(0.45, 0.65, 0.59375)
    ),
    def!(
        Panda,
        "panda",
        "entity/panda/panda",
        A::Panda,
        sounds!("panda"),
        Some("entity.panda.step"),
        Baby::Scale(0.5, Some(0.28125))
    ),
    def!(
        PolarBear,
        "polar_bear",
        "entity/bear/polarbear",
        A::PolarBear,
        sounds!("polar_bear"),
        Some("entity.polar_bear.step"),
        Baby::Abs(0.7, 0.7, 0.34375)
    ),
    def!(
        Fox,
        "fox",
        "entity/fox/fox",
        A::Fox,
        sounds!("fox"),
        None,
        Baby::Scale(0.6, Some(0.34375))
    ),
    def!(
        Wolf,
        "wolf",
        "entity/wolf/wolf",
        A::Wolf,
        sounds!("wolf"),
        Some("entity.wolf.step"),
        Baby::Abs(0.3, 0.425, 0.34375)
    ),
    def!(
        Cat,
        "cat",
        "entity/cat/cat_tabby",
        A::Feline,
        sounds!("cat"),
        None,
        Baby::Abs(0.3, 0.35, 0.34375)
    ),
    def!(
        Ocelot,
        "ocelot",
        "entity/cat/ocelot",
        A::Feline,
        sounds!("ocelot"),
        None,
        Baby::Abs(0.3, 0.35, 0.34375)
    ),
    def!(
        Parrot,
        "parrot",
        "entity/parrot/parrot_red_blue",
        A::Parrot,
        sounds!("parrot"),
        Some("entity.parrot.step"),
        Baby::None
    ),
    def!(
        Bee,
        "bee",
        "entity/bee/bee",
        A::Bee,
        ["", "entity.bee.hurt", "entity.bee.death"],
        None,
        Baby::Scale(0.5, None)
    ),
    def!(
        Turtle,
        "turtle",
        "entity/turtle/turtle",
        A::Turtle,
        [
            "entity.turtle.ambient_land",
            "entity.turtle.hurt",
            "entity.turtle.death"
        ],
        Some("entity.turtle.shamble"),
        Baby::Scale(0.3, None)
    ),
    def!(
        Armadillo,
        "armadillo",
        "entity/armadillo/armadillo",
        A::Armadillo,
        sounds!("armadillo"),
        Some("entity.armadillo.step"),
        Baby::Scale(0.6, Some(0.21875))
    ),
    def!(
        Frog,
        "frog",
        "entity/frog/frog_temperate",
        A::Frog,
        sounds!("frog"),
        Some("entity.frog.step"),
        Baby::None
    ),
    def!(
        Axolotl,
        "axolotl",
        "entity/axolotl/axolotl_lucy",
        A::Axolotl,
        [
            "entity.axolotl.idle_water",
            "entity.axolotl.hurt",
            "entity.axolotl.death"
        ],
        None,
        Baby::Abs(0.375, 0.21, 0.09375)
    ),
    def!(
        Squid,
        "squid",
        "entity/squid/squid",
        A::Squid,
        sounds!("squid"),
        None,
        Baby::Abs(0.5, 0.5, 0.37)
    ),
    def!(
        GlowSquid,
        "glow_squid",
        "entity/squid/glow_squid",
        A::Squid,
        sounds!("glow_squid"),
        None,
        Baby::Abs(0.5, 0.5, 0.37)
    ),
    def!(
        Tadpole,
        "tadpole",
        "entity/tadpole/tadpole",
        A::Fish,
        ["", "entity.tadpole.hurt", "entity.tadpole.death"],
        None,
        Baby::None
    ),
    def!(
        Cod,
        "cod",
        "entity/fish/cod",
        A::Fish,
        sounds!("cod"),
        None,
        Baby::None
    ),
    def!(
        Salmon,
        "salmon",
        "entity/fish/salmon",
        A::Fish,
        sounds!("salmon"),
        None,
        Baby::None
    ),
    def!(
        TropicalFish,
        "tropical_fish",
        "tropical_fish_small#main",
        "entity/fish/tropical_a",
        A::Fish,
        sounds!("tropical_fish"),
        None,
        Baby::None
    ),
    def!(
        Pufferfish,
        "pufferfish",
        "pufferfish_big#main",
        "entity/fish/pufferfish",
        A::Pufferfish,
        ["", "entity.puffer_fish.hurt", "entity.puffer_fish.death"],
        None,
        Baby::None
    ),
    def!(
        Dolphin,
        "dolphin",
        "entity/dolphin/dolphin",
        A::Dolphin,
        [
            "entity.dolphin.ambient_water",
            "entity.dolphin.hurt",
            "entity.dolphin.death"
        ],
        None,
        Baby::Scale(0.65, Some(0.093_75))
    ),
    def!(
        Bat,
        "bat",
        "entity/bat/bat",
        A::Bat,
        sounds!("bat"),
        None,
        Baby::None
    ),
    def!(
        Villager,
        "villager",
        "entity/villager/villager",
        A::Villager,
        sounds!("villager"),
        None,
        Baby::Abs(0.49, 0.98, 0.63)
    ),
    def!(
        WanderingTrader,
        "wandering_trader",
        "entity/wandering_trader/wandering_trader",
        A::Villager,
        sounds!("wandering_trader"),
        None,
        Baby::None
    ),
    def!(
        IronGolem,
        "iron_golem",
        "entity/iron_golem/iron_golem",
        A::IronGolem,
        ["", "entity.iron_golem.hurt", "entity.iron_golem.death"],
        Some("entity.iron_golem.step"),
        Baby::None
    ),
    def!(
        SnowGolem,
        "snow_golem",
        "entity/snow_golem/snow_golem",
        A::SnowGolem,
        sounds!("snow_golem"),
        None,
        Baby::None
    ),
    def!(
        CopperGolem,
        "copper_golem",
        "entity/copper_golem/copper_golem",
        A::CopperGolem,
        ["", "entity.copper_golem.hurt", "entity.copper_golem.death"],
        Some("entity.copper_golem.step"),
        Baby::None
    ),
    def!(
        Zombie,
        "zombie",
        "entity/zombie/zombie",
        A::Zombie,
        sounds!("zombie"),
        Some("entity.zombie.step"),
        Baby::Abs(0.49, 0.98, 0.775)
    ),
    def!(
        Husk,
        "husk",
        "entity/zombie/husk",
        A::Zombie,
        sounds!("husk"),
        Some("entity.husk.step"),
        Baby::Abs(0.49, 0.98, 0.825)
    ),
    def!(
        Drowned,
        "drowned",
        "entity/zombie/drowned",
        A::Drowned,
        sounds!("drowned"),
        Some("entity.drowned.step"),
        Baby::Abs(0.49, 0.98, 0.775)
    ),
    def!(
        Frostbite,
        "frostbite",
        "entity/zombie/frostbite",
        A::Zombie,
        sounds!("frostbite"),
        Some("entity.frostbite.step"),
        Baby::Abs(0.49, 0.98, 0.775)
    ),
    def!(
        ZombieVillager,
        "zombie_villager",
        "entity/zombie_villager/zombie_villager",
        A::ZombieVillager,
        sounds!("zombie_villager"),
        Some("entity.zombie_villager.step"),
        Baby::Abs(0.49, 0.98, 0.67)
    ),
    def!(
        Skeleton,
        "skeleton",
        "entity/skeleton/skeleton",
        A::Skeleton,
        sounds!("skeleton"),
        Some("entity.skeleton.step"),
        Baby::None
    ),
    def!(
        Stray,
        "stray",
        "entity/skeleton/stray",
        A::Skeleton,
        sounds!("stray"),
        Some("entity.stray.step"),
        Baby::None
    ),
    def!(
        Parched,
        "parched",
        "entity/skeleton/parched",
        A::Skeleton,
        sounds!("parched"),
        Some("entity.parched.step"),
        Baby::None
    ),
    def!(
        Bogged,
        "bogged",
        "entity/skeleton/bogged",
        A::Skeleton,
        sounds!("bogged"),
        Some("entity.bogged.step"),
        Baby::None
    ),
    def!(
        WitherSkeleton,
        "wither_skeleton",
        "entity/skeleton/wither_skeleton",
        A::Skeleton,
        sounds!("wither_skeleton"),
        Some("entity.wither_skeleton.step"),
        Baby::None
    ),
    def!(
        Creeper,
        "creeper",
        "entity/creeper/creeper",
        A::Creeper,
        ["", "entity.creeper.hurt", "entity.creeper.death"],
        None,
        Baby::None
    ),
    def!(
        Spider,
        "spider",
        "entity/spider/spider",
        A::Spider,
        sounds!("spider"),
        Some("entity.spider.step"),
        Baby::None
    ),
    def!(
        CaveSpider,
        "cave_spider",
        "entity/spider/cave_spider",
        A::Spider,
        sounds!("spider"),
        Some("entity.spider.step"),
        Baby::None
    ),
    def!(
        Enderman,
        "enderman",
        "entity/enderman/enderman",
        A::Enderman,
        sounds!("enderman"),
        None,
        Baby::None
    ),
    def!(
        Endermite,
        "endermite",
        "entity/endermite/endermite",
        A::Silverfish,
        sounds!("endermite"),
        Some("entity.endermite.step"),
        Baby::None
    ),
    def!(
        Silverfish,
        "silverfish",
        "entity/silverfish/silverfish",
        A::Silverfish,
        sounds!("silverfish"),
        Some("entity.silverfish.step"),
        Baby::None
    ),
    def!(
        Slime,
        "slime",
        "entity/slime/slime",
        A::Slime,
        ["", "entity.slime.hurt", "entity.slime.death"],
        None,
        Baby::None
    ),
    def!(
        MagmaCube,
        "magma_cube",
        "entity/slime/magmacube",
        A::MagmaCube,
        ["", "entity.magma_cube.hurt", "entity.magma_cube.death"],
        None,
        Baby::None
    ),
    def!(
        Witch,
        "witch",
        "entity/witch/witch",
        A::Witch,
        sounds!("witch"),
        None,
        Baby::None
    ),
    def!(
        Phantom,
        "phantom",
        "entity/phantom/phantom",
        A::Phantom,
        sounds!("phantom"),
        None,
        Baby::None
    ),
    def!(
        Evoker,
        "evoker",
        "entity/illager/evoker",
        A::Illager,
        sounds!("evoker"),
        None,
        Baby::None
    ),
    def!(
        Illusioner,
        "illusioner",
        "entity/illager/illusioner",
        A::Illager,
        sounds!("illusioner"),
        None,
        Baby::None
    ),
    def!(
        Allay,
        "allay",
        "entity/allay/allay",
        A::Allay,
        [
            "entity.allay.ambient_without_item",
            "entity.allay.hurt",
            "entity.allay.death"
        ],
        None,
        Baby::None
    ),
    def!(
        Creaking,
        "creaking",
        "entity/creaking/creaking",
        A::Creaking,
        [
            "entity.creaking.ambient",
            "entity.generic.hurt",
            "entity.creaking.death"
        ],
        Some("entity.creaking.step"),
        Baby::None
    ),
    def!(
        Camel,
        "camel",
        "entity/camel/camel",
        A::Camel,
        sounds!("camel"),
        Some("entity.camel.step"),
        Baby::Abs(0.95, 1.4, 1.38)
    ),
    def!(
        HappyGhast,
        "happy_ghast",
        "entity/ghast/happy_ghast",
        A::HappyGhast,
        sounds!("happy_ghast"),
        None,
        Baby::Scale(0.2375, Some(0.46875))
    ),
    def!(
        Sniffer,
        "sniffer",
        "entity/sniffer/sniffer",
        A::Sniffer,
        [
            "entity.sniffer.idle",
            "entity.sniffer.hurt",
            "entity.sniffer.death"
        ],
        Some("entity.sniffer.step"),
        Baby::Scale(0.5, None)
    ),
    def!(
        Breeze,
        "breeze",
        "entity/breeze/breeze",
        A::Breeze,
        [
            "entity.breeze.idle_ground",
            "entity.breeze.hurt",
            "entity.breeze.death"
        ],
        None,
        Baby::None
    ),
    def!(
        Wither,
        "wither",
        "entity/wither/wither",
        A::Wither,
        sounds!("wither"),
        None,
        Baby::None
    ),
    def!(
        Ravager,
        "ravager",
        "entity/illager/ravager",
        A::Ravager,
        sounds!("ravager"),
        Some("entity.ravager.step"),
        Baby::None
    ),
    def!(
        Vex,
        "vex",
        "entity/illager/vex",
        A::Vex,
        sounds!("vex"),
        None,
        Baby::None
    ),
    def!(
        Shulker,
        "shulker",
        "entity/shulker/shulker",
        A::Shulker,
        sounds!("shulker"),
        None,
        Baby::None
    ),
    def!(
        Guardian,
        "guardian",
        "entity/guardian/guardian",
        A::Guardian,
        sounds!("guardian"),
        None,
        Baby::None
    ),
    def!(
        ElderGuardian,
        "elder_guardian",
        "entity/guardian/guardian_elder",
        A::Guardian,
        sounds!("elder_guardian"),
        None,
        Baby::None
    ),
    def!(
        Pillager,
        "pillager",
        "entity/illager/pillager",
        A::Illager,
        sounds!("pillager"),
        None,
        Baby::None
    ),
    def!(
        Vindicator,
        "vindicator",
        "entity/illager/vindicator",
        A::Illager,
        sounds!("vindicator"),
        None,
        Baby::None
    ),
    def!(
        Piglin,
        "piglin",
        "entity/piglin/piglin",
        A::Piglin,
        sounds!("piglin"),
        Some("entity.piglin.step"),
        Baby::Abs(0.49, 0.98, 0.78)
    ),
    def!(
        PiglinBrute,
        "piglin_brute",
        "entity/piglin/piglin_brute",
        A::Piglin,
        sounds!("piglin_brute"),
        Some("entity.piglin_brute.step"),
        Baby::None
    ),
    def!(
        ZombifiedPiglin,
        "zombified_piglin",
        "entity/piglin/zombified_piglin",
        A::ZombifiedPiglin,
        sounds!("zombified_piglin"),
        None,
        Baby::Abs(0.49, 0.98, 0.78)
    ),
    def!(
        Hoglin,
        "hoglin",
        "entity/hoglin/hoglin",
        A::Hoglin,
        sounds!("hoglin"),
        Some("entity.hoglin.step"),
        Baby::Abs(0.75, 0.85, 0.625)
    ),
    def!(
        Zoglin,
        "zoglin",
        "entity/hoglin/zoglin",
        A::Hoglin,
        sounds!("zoglin"),
        Some("entity.zoglin.step"),
        Baby::Abs(0.75, 0.85, 0.625)
    ),
    def!(
        Ghast,
        "ghast",
        "entity/ghast/ghast",
        A::Ghast,
        sounds!("ghast"),
        None,
        Baby::None
    ),
    def!(
        Blaze,
        "blaze",
        "entity/blaze/blaze",
        A::Blaze,
        sounds!("blaze"),
        None,
        Baby::None
    ),
    def!(
        Strider,
        "strider",
        "entity/strider/strider",
        A::Strider,
        sounds!("strider"),
        Some("entity.strider.step"),
        Baby::Abs(0.45, 0.85, 0.4375)
    ),
    def!(
        Warden,
        "warden",
        "entity/warden/warden",
        A::Warden,
        sounds!("warden"),
        None,
        Baby::None
    ),
    // After the camel: the camel husk reuses `camel#main`.
    def!(
        CamelHusk,
        "camel_husk",
        "camel#main",
        "entity/camel/camel_husk",
        A::Camel,
        sounds!("camel_husk"),
        Some("entity.camel_husk.step"),
        Baby::None
    ),
    def!(
        Nautilus,
        "nautilus",
        "entity/nautilus/nautilus",
        A::Nautilus,
        sounds!("nautilus"),
        None,
        Baby::Scale(0.5, None)
    ),
    def!(
        ZombieNautilus,
        "zombie_nautilus",
        "entity/nautilus/zombie_nautilus",
        A::Nautilus,
        sounds!("zombie_nautilus"),
        None,
        Baby::None
    ),
    // Babies are size 1 and adults size 2: the size scales the dimensions.
    def!(
        SulfurCube,
        "sulfur_cube",
        "entity/sulfur_cube/sulfur_cube_outer",
        A::Slime,
        ["", "entity.sulfur_cube.hurt", "entity.sulfur_cube.death"],
        None,
        Baby::None
    ),
    // Mannequin: the player model; the DATA_PROFILE ResolvableProfile picks
    // its skin, this texture only while that has none.
    def!(
        Mannequin,
        "mannequin",
        "player#main",
        "entity/player/wide/steve",
        A::Humanoid { zombie_arms: false },
        ["", "entity.generic.hurt", "entity.generic.death"],
        None,
        Baby::None
    ),
];
pub fn def(s: Species) -> &'static Def {
    ALL.iter().find(|d| d.species == s).unwrap_or(&ALL[0])
}
/// `AgeableMob.canBeABaby`: the species `Mob::is_baby` can ever answer `true`
/// for, which is what lets `getAge() < 0` mean "a baby" rather than "an age".
///
/// `canBeABaby` is `true` across the ageable tree but for the six classes
/// that override it to `false` — `Frog`, `Parrot`, `ZombieNautilus`,
/// `CamelHusk`, `Slime` and `MagmaCube`, the last two being `AbstractCubeMob`s
/// and so `AgeableMob`s themselves — and the zombies, the piglins and the
/// zoglin answer a synced `DATA_BABY_ID` rather than an age. Everything else
/// inherits `LivingEntity.isBaby`, which is `false`: a `Giant`, a `Creeper`,
/// a `PiglinBrute` or a `Tadpole` stays an adult however negative its `Age`.
pub fn can_be_a_baby(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Armadillo
            | S::Axolotl
            | S::Bee
            | S::Camel
            | S::Cat
            | S::Chicken
            | S::Cow
            | S::Dolphin
            | S::Donkey
            | S::Drowned
            | S::Fox
            | S::Frostbite
            | S::GlowSquid
            | S::Goat
            | S::HappyGhast
            | S::Hoglin
            | S::Horse
            | S::Husk
            | S::Llama
            | S::Mooshroom
            | S::Mule
            | S::Nautilus
            | S::Ocelot
            | S::Panda
            | S::Pig
            | S::Piglin
            | S::PolarBear
            | S::Rabbit
            | S::Sheep
            | S::SkeletonHorse
            | S::Sniffer
            | S::Squid
            | S::Strider
            | S::SulfurCube
            | S::TraderLlama
            | S::Turtle
            | S::Villager
            | S::WanderingTrader
            | S::Wolf
            | S::Zoglin
            | S::Zombie
            | S::ZombieHorse
            | S::ZombieVillager
            | S::ZombifiedPiglin
    )
}
/// The vanilla entity type of a species, `minecraft:` and its [`Def::name`].
pub fn vanilla_id(s: Species) -> &'static str {
    static IDS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        ALL.iter()
            .map(|d| format!("minecraft:{}", d.name))
            .collect()
    });
    let index = ALL.iter().position(|d| d.species == s).unwrap_or(0);
    &IDS[index]
}
impl Def {
    /// Model layer families to load for this entity (adult, baby, variants).
    pub fn layer_prefixes(&self) -> Vec<&'static str> {
        let base = self.model.split('#').next().unwrap_or(self.name);
        let mut v = vec![base];
        let extra: &[&str] = match self.species {
            Species::Pig => &["pig_baby", "cold_pig"],
            // The player's other models live on the mannequin's player type so CEM can reshape
            // them: the cape and the two elytra layers.
            Species::Mannequin => &["player_slim", "elytra", "elytra_baby"],
            Species::Cow => &[
                "cow_baby",
                "cold_cow",
                "cold_cow_baby",
                "warm_cow",
                "warm_cow_baby",
            ],
            Species::Mooshroom => &["mooshroom_baby"],
            Species::Sheep => &["sheep_baby"],
            Species::Chicken => &["chicken_baby", "cold_chicken"],
            Species::Rabbit => &["rabbit_baby"],
            Species::Horse => &["horse_baby", "horse_armor"],
            Species::Donkey => &["donkey_baby"],
            Species::Mule => &["mule_baby"],
            Species::Llama => &["llama_baby"],
            Species::TraderLlama => &["trader_llama_baby", "llama", "llama_baby"],
            Species::Goat => &["goat_baby"],
            Species::Panda => &["panda_baby"],
            Species::PolarBear => &["polar_bear_baby"],
            Species::Fox => &["fox_baby"],
            Species::Wolf => &["wolf_baby", "wolf_armor"],
            Species::Sniffer => &["sniffer_baby"],
            Species::HappyGhast => &[
                "happy_ghast_baby",
                "happy_ghast_harness",
                "happy_ghast_ropes",
                "happy_ghast_baby_harness",
                "happy_ghast_baby_ropes",
            ],
            Species::Cat => &["cat_baby"],
            Species::Ocelot => &["ocelot_baby"],
            Species::Bee => &["bee_baby"],
            Species::Turtle => &["turtle_baby"],
            Species::Armadillo => &["armadillo_baby"],
            Species::Axolotl => &["axolotl_baby"],
            Species::Squid => &["squid_baby"],
            Species::GlowSquid => &["glow_squid_baby"],
            Species::Salmon => &["salmon_small", "salmon_large"],
            Species::TropicalFish => &["tropical_fish_large"],
            Species::Pufferfish => &["pufferfish_small", "pufferfish_medium"],
            Species::Dolphin => &["dolphin_baby"],
            Species::Villager => &["villager_baby", "villager_no_hat", "villager_baby_no_hat"],
            Species::Zombie => &["zombie_baby"],
            Species::Husk => &["husk_baby"],
            Species::Drowned => &["drowned_baby"],
            Species::Frostbite => &["frostbite_baby"],
            Species::ZombieVillager => &[
                "zombie_villager_baby",
                "zombie_villager_no_hat",
                "zombie_villager_baby_no_hat",
            ],
            Species::Piglin => &["piglin_baby"],
            Species::ZombifiedPiglin => &["zombified_piglin_baby"],
            Species::Hoglin => &["hoglin_baby"],
            Species::Zoglin => &["zoglin_baby"],
            Species::Strider => &["strider_baby"],
            Species::Camel => &["camel_baby"],
            Species::CamelHusk => &["camel_husk"],
            Species::Nautilus => &["nautilus_baby", "nautilus_armor"],
            Species::ZombieNautilus => &["zombie_nautilus_coral", "nautilus_armor", "nautilus"],
            Species::SulfurCube => &["sulfur_cube_small"],
            Species::ZombieHorse => &["zombie_horse_baby", "undead_horse_armor"],
            Species::SkeletonHorse => &["skeleton_horse_baby", "undead_horse_armor"],
            _ => &[],
        };
        v.extend_from_slice(extra);
        v
    }
    pub fn flags(&self, fire_immune: bool) -> Flags {
        use Species as S;
        let s = self.species;
        let undead = matches!(
            s,
            S::Zombie
                | S::Husk
                | S::Drowned
                | S::Frostbite
                | S::ZombieVillager
                | S::Skeleton
                | S::Stray
                | S::Bogged
                | S::Parched
                | S::WitherSkeleton
                | S::ZombieHorse
                | S::SkeletonHorse
                | S::Phantom
                | S::ZombifiedPiglin
                | S::Zoglin
                | S::Wither
                | S::CamelHusk
                | S::ZombieNautilus
        );
        let aquatic = matches!(
            s,
            S::Squid
                | S::GlowSquid
                | S::Cod
                | S::Tadpole
                | S::Salmon
                | S::TropicalFish
                | S::Pufferfish
                | S::Dolphin
        );
        Flags {
            aquatic_swimmer: aquatic,
            // `#fall_damage_immune` as the game ships it, for resources without the tag file: the loaded
            // tag decides.
            fall_immune: matches!(
                s,
                S::Chicken
                    | S::Bat
                    | S::Parrot
                    | S::Bee
                    | S::Ghast
                    | S::HappyGhast
                    | S::Blaze
                    | S::Phantom
                    | S::IronGolem
                    | S::SnowGolem
                    | S::CopperGolem
                    | S::Shulker
                    | S::Cat
                    | S::Ocelot
                    | S::MagmaCube
                    | S::Wither
                    | S::Allay
                    | S::Breeze
            ),
            flying: matches!(s, S::Ghast | S::Phantom | S::HappyGhast),
            climber: matches!(s, S::Spider | S::CaveSpider),
            lava_walker: s == S::Strider,
            powder_snow_walkable: false,
            no_anger_from_wind_charge: false,
            cannot_be_dismounted_by_item_usage: false,
            omnidirectional: matches!(s, S::Bee | S::Parrot),
            fire_immune: fire_immune
                || matches!(
                    s,
                    S::Ghast
                        | S::Blaze
                        | S::MagmaCube
                        | S::Strider
                        | S::WitherSkeleton
                        | S::ZombifiedPiglin
                        | S::Zoglin
                        | S::Wither
                ),
            undead,
            // `#can_breathe_under_water` as the game ships it, for resources
            // without the tag file: the loaded tag decides
            // (`ai::type_breathes_under_water`). Not the dolphin: it holds its breath
            // (4800 ticks) and surfaces for air; nor the iron golem, which keeps
            // its air through its own `decreaseAirSupply` (`ai.rs`).
            breathes_water: (aquatic && s != S::Dolphin)
                || undead
                || matches!(
                    s,
                    S::Axolotl
                        | S::Frog
                        | S::Turtle
                        | S::Guardian
                        | S::ElderGuardian
                        | S::CopperGolem
                        | S::Nautilus
                ),
            // WaterAnimal.handleAirSupply; Dolphin.handleAirSupply is empty.
            needs_water: (aquatic && s != S::Dolphin) || s == S::Nautilus,
            water_sensitive: matches!(s, S::Enderman | S::Blaze | S::SnowGolem | S::Strider),
            // `Hoglin extends Animal`, though it is an `Enemy` too.
            animal: !matches!(s, S::Bat | S::SulfurCube | S::Mannequin)
                && (s == S::Hoglin || !self.hostile_class())
                && !aquatic
                && !matches!(
                    s,
                    S::Villager | S::WanderingTrader | S::IronGolem | S::SnowGolem | S::CopperGolem
                ),
            not_allowed_in_peaceful: !super::spawn_rules::allowed_in_peaceful(s),
            is_pushable: None,
            skip_do_push: false,
        }
    }
    fn hostile_class(&self) -> bool {
        use Species as S;
        matches!(
            self.species,
            S::Zombie
                | S::Husk
                | S::Drowned
                | S::Frostbite
                | S::ZombieVillager
                | S::Skeleton
                | S::Stray
                | S::Bogged
                | S::Parched
                | S::WitherSkeleton
                | S::Creeper
                | S::Spider
                | S::CaveSpider
                | S::Enderman
                | S::Endermite
                | S::Silverfish
                | S::Slime
                | S::MagmaCube
                | S::Witch
                | S::Phantom
                | S::Pillager
                | S::Vindicator
                | S::Piglin
                | S::PiglinBrute
                | S::ZombifiedPiglin
                | S::Hoglin
                | S::Zoglin
                | S::Ghast
                | S::Blaze
                | S::Guardian
                | S::ElderGuardian
                | S::Shulker
                | S::Evoker
                | S::Illusioner
                | S::Vex
                | S::Ravager
                | S::Wither
                | S::Warden
                | S::Breeze
                | S::Creaking
        )
    }
    /// The item tag Animal.isFood tests.
    pub fn food_tag(&self) -> Option<&'static str> {
        use Species as S;
        Some(match self.species {
            S::Pig => "pig_food",
            S::Cow | S::Mooshroom => "cow_food",
            S::Sheep => "sheep_food",
            S::Chicken => "chicken_food",
            S::Rabbit => "rabbit_food",
            S::Horse | S::Donkey | S::Mule => "horse_food",
            // ZombieHorse.isFood: the red mushroom alone, which is also what
            // tempts it (`ZombieHorse.addBehaviourGoals`).
            S::ZombieHorse => "zombie_horse_food",
            S::Llama | S::TraderLlama => "llama_food",
            S::Goat => "goat_food",
            S::Sniffer => "sniffer_food",
            S::HappyGhast => "happy_ghast_food",
            S::Camel => "camel_food",
            S::CamelHusk => "camel_husk_food",
            S::Nautilus | S::ZombieNautilus => "nautilus_food",
            S::SulfurCube => "sulfur_cube_food",
            S::Panda => "panda_food",
            S::Fox => "fox_food",
            S::Wolf => "wolf_food",
            S::Cat => "cat_food",
            S::Ocelot => "ocelot_food",
            S::Parrot => "parrot_food",
            S::Bee => "bee_food",
            S::Turtle => "turtle_food",
            S::Armadillo => "armadillo_food",
            S::Frog | S::Tadpole => "frog_food",
            S::Axolotl => "axolotl_food",
            S::Hoglin => "hoglin_food",
            S::Strider => "strider_food",
            S::Piglin => "piglin_food",
            _ => return None,
        })
    }
    pub fn tempt_tag(&self) -> Option<&'static str> {
        Some(match self.species {
            Species::Horse | Species::Donkey | Species::Mule => "horse_tempt_items",
            Species::Llama | Species::TraderLlama => "llama_tempt_items",
            Species::Strider => "strider_tempt_items",
            // An adult sulfur cube follows what it can swallow.
            Species::SulfurCube => "sulfur_cube_swallowable",
            _ => return None,
        })
    }
    pub fn water_slowdown(&self) -> f32 {
        match self.species {
            Species::PolarBear => 0.98,
            // SkeletonHorse.getWaterSlowDown.
            Species::SkeletonHorse => 0.96,
            _ => 0.8,
        }
    }
    pub fn air_speed(&self) -> f32 {
        match self.species {
            Species::Phantom => 0.2,
            Species::HappyGhast => super::happy_ghast::AIR_SPEED,
            _ => 0.02,
        }
    }
    pub fn baby_scale(&self) -> f64 {
        match self.baby {
            Baby::Scale(s, _) => s,
            _ => 0.5,
        }
    }
    pub fn head_rot_speed(&self) -> f32 {
        match self.species {
            Species::Frog => 35.0,
            Species::Breeze => 25.0,
            _ => 10.0,
        }
    }
    pub fn max_head_x_rot(&self) -> f32 {
        match self.species {
            Species::Dolphin | Species::Axolotl => 1.0,
            Species::Slime | Species::MagmaCube | Species::SulfurCube => 0.0,
            Species::Guardian | Species::ElderGuardian | Species::Shulker => 180.0,
            _ => 40.0,
        }
    }
    pub fn max_head_y_rot(&self) -> f32 {
        match self.species {
            Species::Dolphin | Species::Axolotl => 1.0,
            Species::Frog => 5.0,
            Species::Breeze => 30.0,
            Species::Sniffer => 50.0,
            Species::Goat => 15.0,
            Species::Armadillo => 32.0,
            Species::Ravager => 45.0,
            Species::Camel | Species::CamelHusk => 30.0,
            Species::Shulker => 180.0,
            _ => 75.0,
        }
    }
    pub fn ambient_interval(&self) -> i32 {
        use Species as S;
        match self.species {
            S::Turtle => 200,
            // AbstractHorse.getAmbientSoundInterval, for every subclass.
            S::Horse
            | S::Donkey
            | S::Mule
            | S::ZombieHorse
            | S::SkeletonHorse
            | S::Llama
            | S::TraderLlama
            | S::Camel
            | S::CamelHusk => 400,
            S::Ocelot => 900,
            // Guardian.getAmbientSoundInterval (the elder too).
            S::Guardian | S::ElderGuardian => 160,
            // Hoglin extends Animal; Shulker extends AbstractGolem.
            S::Hoglin | S::Shulker => 120,
            // Allay is a PathfinderMob: the Mob default.
            S::Allay => 80,
            S::Squid
            | S::GlowSquid
            | S::Cod
            | S::Tadpole
            | S::Salmon
            | S::TropicalFish
            | S::Pufferfish
            | S::Dolphin
            | S::Axolotl
            | S::IronGolem
            | S::SnowGolem
            | S::CopperGolem => 120,
            _ if self.flags(false).animal => 120,
            _ => 80,
        }
    }
    pub fn brain(&self) -> Brain {
        match self.species {
            Species::Chicken => Brain::Chicken,
            Species::Zombie | Species::Husk | Species::Drowned | Species::ZombieVillager => {
                Brain::Zombie
            }
            Species::Skeleton | Species::Stray | Species::Bogged | Species::Parched => {
                Brain::Skeleton
            }
            Species::Spider | Species::CaveSpider => Brain::Spider,
            Species::Creeper => Brain::Creeper,
            _ => Brain::Passive,
        }
    }
}
/// Mobs whose `body` equipment slot Horizon keeps in `Extra::head` (a
/// happy ghast's harness, nautilus armour, a sulfur cube's swallowed block,
/// a wolf's armor).
pub fn body_slot(s: Species) -> bool {
    matches!(
        s,
        Species::HappyGhast
            | Species::Nautilus
            | Species::ZombieNautilus
            | Species::SulfurCube
            | Species::Wolf
    )
}
