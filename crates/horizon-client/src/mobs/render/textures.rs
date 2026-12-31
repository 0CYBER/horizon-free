use super::*;

/// DyeColor.getTextureDiffuseColor (RGB).
pub const DYE: [u32; 16] = [
    0xF9FFFE, 0xF9801D, 0xC74EBD, 0x3AB3DA, 0xFED83D, 0x80C71F, 0xF38BAA, 0x474F52, 0x9D9D97,
    0x169C9C, 0x8932B8, 0x3C44AA, 0x835432, 0x5E7C16, 0xB02E26, 0x1D1D21,
];
pub const DYE_NAMES: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];
/// ABGR vertex colour from an RGB value.
pub fn abgr(rgb: u32) -> u32 {
    let (r, g, b) = ((rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255);
    0xFF00_0000 | b << 16 | g << 8 | r
}

/// `EquipmentLayerRenderer.getColorForLayer`: a dyeable layer takes the
/// stack's dye colour (`minecraft:dyed_color`), the colour it has when
/// undyed otherwise; a layer that is not dyeable is not tinted. `undyed` is
/// `None` for a layer that is not dyeable, else its `color_when_undyed`
/// (`ARGB.opaque`), 0 when the asset gives none. 0: the layer is not drawn
/// (`renderLayers` skips colour 0), as a dyeable layer with no colour when
/// undyed on an undyed stack (wolf armour's `armadillo_scute_overlay`).
pub fn armor_tint(undyed: Option<u32>, stack: Option<&crate::items::ItemStack>) -> u32 {
    let Some(undyed) = undyed else {
        return 0xFFFF_FFFF;
    };
    match stack
        .and_then(|s| s.extra.as_ref())
        .and_then(|e| e.dyed_color)
    {
        Some(dyed) => abgr(dyed as u32),
        None if undyed == 0 => 0,
        None => abgr(undyed),
    }
}
pub use crate::pack_palette::{diffuse as dye, sheep_wool as sheep_wool_rgb};
/// `ColorLerper.getLerpedColor(ColorLerper.Type.SHEEP, ageInTicks)`: the 16
/// wool colours in DyeColor order, one per 25 ticks, lerped in between. The
/// colour a `jeb_` sheep's wool takes.
pub fn jeb_wool_rgb(age: f32) -> u32 {
    // ageInTicks is the tick count plus the partial tick: never negative.
    let i = age.floor();
    let ticks = i as u64;
    let j = ticks / 25;
    let f = ((ticks % 25) as f32 + (age - i)) / 25.0;
    let lo = sheep_wool_rgb((j % 16) as u8);
    let hi = sheep_wool_rgb(((j + 1) % 16) as u8);
    let mix = |shift: u32| {
        let (lo, hi) = ((lo >> shift & 255) as f32, (hi >> shift & 255) as f32);
        ((lo + (hi - lo) * f) as u32) << shift
    };
    mix(16) | mix(8) | mix(0)
}
macro_rules! vanilla_villager_types {
    ($($name:literal),+ $(,)?) => {
        pub const VILLAGER_TYPES: [&str; 7] = [$($name),+];
        pub(in crate::mobs) const VILLAGER_TYPE_IDS: [&str; VILLAGER_TYPES.len()] =
            [$(concat!("minecraft:", $name)),+];
    };
}
vanilla_villager_types!(
    "plains", "desert", "jungle", "savanna", "snow", "swamp", "taiga"
);
pub(super) fn baby_or<'a>(
    m: &Mob,
    adult: impl Into<Cow<'a, str>>,
    baby: impl Into<Cow<'a, str>>,
) -> Cow<'a, str> {
    let baby = baby.into();
    if m.is_baby() && m.kind.layer(&baby).is_some() {
        baby
    } else {
        adult.into()
    }
}

/// `AvatarRenderer` entities: a mannequin draws exactly like a player —
/// the player model, its resolved skin and the same scale.
pub fn avatar(m: &Mob) -> bool {
    matches!(&*m.kind.id, "minecraft:player" | "minecraft:mannequin")
}
/// `AvatarRenderer.shouldRenderLayers`: a spectating player or mannequin
/// draws no layers at all (armour, held items, head item, cape, wings,
/// parrots, ears, stuck arrows), only its translucent head.
pub fn layers_shown(m: &Mob) -> bool {
    !(avatar(m) && m.extra.spectator)
}
/// The model layer key and texture for the mob's body.
pub fn body<'a>(m: &'a Mob) -> (Cow<'static, str>, Cow<'a, str>) {
    use Species as S;
    let baby = m.is_baby();
    let b = |s: &'static str| -> Cow<'static, str> {
        if baby {
            interned(format_args!("{s}_baby"))
        } else {
            Cow::Borrowed(s)
        }
    };
    let b_ref = |s: &'a str| -> Cow<'a, str> {
        if baby {
            interned(format_args!("{s}_baby"))
        } else {
            Cow::Borrowed(s)
        }
    };
    if avatar(m) {
        // AvatarRenderer: PlayerModel's slim layer for a slim skin.
        return (
            if m.slim { "player_slim#main" } else { "main" }.into(),
            m.skin.as_deref().unwrap_or(&m.kind.texture).into(),
        );
    }
    match m.species() {
        S::Llama => (
            baby_or(m, "llama#main", "llama_baby#main"),
            crate::mobs::llama::texture(m).into(),
        ),
        S::TraderLlama => (
            baby_or(m, "trader_llama#main", "trader_llama_baby#main"),
            crate::mobs::llama::texture(m).into(),
        ),
        s if crate::mobs::equine::is_equine(s) => {
            let (adult, child) = match s {
                S::Horse => ("horse#main", "horse_baby#main"),
                S::Donkey => ("donkey#main", "donkey_baby#main"),
                S::Mule => ("mule#main", "mule_baby#main"),
                S::SkeletonHorse => ("skeleton_horse#main", "skeleton_horse_baby#main"),
                S::Camel | S::CamelHusk => ("camel#main", "camel_baby#main"),
                _ => ("zombie_horse#main", "zombie_horse_baby#main"),
            };
            (
                baby_or(m, adult, child),
                crate::mobs::equine::texture(m).into(),
            )
        }
        S::Wolf => (
            baby_or(m, "wolf#main", "wolf_baby#main"),
            crate::mobs::tame::texture(m).into(),
        ),
        S::Panda => (
            baby_or(m, "panda#main", "panda_baby#main"),
            crate::mobs::panda::texture(m).into(),
        ),
        S::HappyGhast => (
            baby_or(m, "happy_ghast#main", "happy_ghast_baby#main"),
            if baby {
                "entity/ghast/happy_ghast_baby".into()
            } else {
                "entity/ghast/happy_ghast".into()
            },
        ),
        S::Nautilus | S::ZombieNautilus => (
            crate::mobs::nautilus::model(m).into(),
            crate::mobs::nautilus::texture(m).into(),
        ),
        S::SulfurCube => {
            let (model, texture) = crate::mobs::sulfur_cube::body(m);
            (model.into(), texture.into())
        }
        S::Sniffer => (
            baby_or(m, "sniffer#main", "sniffer_baby#main"),
            if baby {
                "entity/sniffer/snifflet".into()
            } else {
                "entity/sniffer/sniffer".into()
            },
        ),
        S::Shulker => (
            "shulker#main".into(),
            crate::mobs::shulker::texture(m).into(),
        ),
        S::Vex => ("vex#main".into(), crate::mobs::vex::texture(m).into()),
        S::Wither => ("wither#main".into(), crate::mobs::wither::texture(m).into()),
        S::Ghast => (
            "ghast#main".into(),
            if m.extra.flag {
                "entity/ghast/ghast_shooting".into()
            } else {
                "entity/ghast/ghast".into()
            },
        ),
        S::Cat => (
            baby_or(m, "cat#main", "cat_baby#main"),
            crate::mobs::tame::cat_texture(m).into(),
        ),
        // FrogRenderer.extractRenderState: the entry's `asset_id`.
        S::Frog => (
            "frog#main".into(),
            match (crate::mobs::finalize::variant_look(m), m.extra.variant) {
                (Some(look), _) => look.texture(false, 0),
                (None, 1) => "entity/frog/frog_warm",
                (None, 2) => "entity/frog/frog_cold",
                (None, _) => "entity/frog/frog_temperate",
            }
            .into(),
        ),
        // RabbitRenderer.getTextureLocation: the Toast name tag, else the
        // variant (the killer bunny's id is 99).
        S::Rabbit => {
            let tex = if m.custom_name.as_deref() == Some("Toast") {
                if baby {
                    "entity/rabbit/rabbit_toast_baby"
                } else {
                    "entity/rabbit/rabbit_toast"
                }
            } else {
                match (m.extra.variant, baby) {
                    (1, true) => "entity/rabbit/rabbit_white_baby",
                    (1, false) => "entity/rabbit/rabbit_white",
                    (2, true) => "entity/rabbit/rabbit_black_baby",
                    (2, false) => "entity/rabbit/rabbit_black",
                    (3, true) => "entity/rabbit/rabbit_white_splotched_baby",
                    (3, false) => "entity/rabbit/rabbit_white_splotched",
                    (4, true) => "entity/rabbit/rabbit_gold_baby",
                    (4, false) => "entity/rabbit/rabbit_gold",
                    (5, true) => "entity/rabbit/rabbit_salt_baby",
                    (5, false) => "entity/rabbit/rabbit_salt",
                    (99, true) => "entity/rabbit/rabbit_caerbannog_baby",
                    (99, false) => "entity/rabbit/rabbit_caerbannog",
                    (_, true) => "entity/rabbit/rabbit_brown_baby",
                    (_, false) => "entity/rabbit/rabbit_brown",
                }
            };
            (baby_or(m, "rabbit#main", "rabbit_baby#main"), tex.into())
        }
        // ParrotRenderer.getVariantTexture.
        S::Parrot => {
            const PARROTS: [&str; 5] = [
                "entity/parrot/parrot_red_blue",
                "entity/parrot/parrot_blue",
                "entity/parrot/parrot_green",
                "entity/parrot/parrot_yellow_blue",
                "entity/parrot/parrot_grey",
            ];
            (
                m.kind.model_name().into(),
                PARROTS[usize::from(m.extra.variant).min(4)].into(),
            )
        }
        // AxolotlRenderer.getTextureLocation.
        S::Axolotl => {
            const ADULT: [&str; 5] = [
                "entity/axolotl/axolotl_lucy",
                "entity/axolotl/axolotl_wild",
                "entity/axolotl/axolotl_gold",
                "entity/axolotl/axolotl_cyan",
                "entity/axolotl/axolotl_blue",
            ];
            const BABY: [&str; 5] = [
                "entity/axolotl/axolotl_lucy_baby",
                "entity/axolotl/axolotl_wild_baby",
                "entity/axolotl/axolotl_gold_baby",
                "entity/axolotl/axolotl_cyan_baby",
                "entity/axolotl/axolotl_blue_baby",
            ];
            let i = usize::from(m.extra.variant).min(4);
            (
                baby_or(m, "axolotl#main", "axolotl_baby#main"),
                if baby { BABY[i] } else { ADULT[i] }.into(),
            )
        }
        // SalmonRenderer.submit: the model of the salmon's size.
        S::Salmon => {
            let model = match m.extra.variant {
                0 => "salmon_small#main",
                2 => "salmon_large#main",
                _ => "salmon#main",
            };
            (model.into(), "entity/fish/salmon".into())
        }
        // The baby models and textures of AgeableMobRenderer's other
        // subclasses.
        S::Goat => (
            baby_or(m, "goat#main", "goat_baby#main"),
            b_ref(&m.kind.texture),
        ),
        S::PolarBear => (
            baby_or(m, "polar_bear#main", "polar_bear_baby#main"),
            b_ref(&m.kind.texture),
        ),
        S::Ocelot => (
            baby_or(m, "ocelot#main", "ocelot_baby#main"),
            b_ref(&m.kind.texture),
        ),
        S::Turtle => (
            baby_or(m, "turtle#main", "turtle_baby#main"),
            b_ref(&m.kind.texture),
        ),
        S::Armadillo => (
            baby_or(m, "armadillo#main", "armadillo_baby#main"),
            b_ref(&m.kind.texture),
        ),
        // FoxRenderer.getTextureLocation: snow variant, sleeping, baby.
        S::Fox => (
            baby_or(m, "fox#main", "fox_baby#main"),
            match (
                m.extra.variant != 0,
                crate::mobs::fox::flag(m, crate::mobs::fox::SLEEPING),
                baby,
            ) {
                (false, false, false) => "entity/fox/fox",
                (false, false, true) => "entity/fox/fox_baby",
                (false, true, false) => "entity/fox/fox_sleep",
                (false, true, true) => "entity/fox/fox_sleep_baby",
                (true, false, false) => "entity/fox/fox_snow",
                (true, false, true) => "entity/fox/fox_snow_baby",
                (true, true, false) => "entity/fox/fox_snow_sleep",
                (true, true, true) => "entity/fox/fox_snow_sleep_baby",
            }
            .into(),
        ),
        // PigRenderer.submit and getTextureLocation: the entry's model type
        // (the babies share one) and its `asset_id` or `baby_asset_id`.
        S::Pig => {
            let look = crate::mobs::finalize::variant_look(m);
            let cold = look.map_or(m.extra.variant == 2, |l| l.model == "cold");
            let model = if baby {
                "pig_baby#main".into()
            } else if cold {
                "cold_pig#main".into()
            } else {
                "pig#main".into()
            };
            if let Some(look) = look {
                return (model, look.texture(baby, 0).into());
            }
            let tex = match (m.extra.variant, baby) {
                (1, true) => "entity/pig/pig_warm_baby",
                (1, false) => "entity/pig/pig_warm",
                (2, true) => "entity/pig/pig_cold_baby",
                (2, false) => "entity/pig/pig_cold",
                (_, true) => "entity/pig/pig_temperate_baby",
                (_, false) => "entity/pig/pig_temperate",
            };
            (model, tex.into())
        }
        // CowRenderer: the model pair of the entry's model type, its textures.
        S::Cow => {
            let look = crate::mobs::finalize::variant_look(m);
            let climate = match look.map(|l| l.model) {
                Some("warm") => 1,
                Some("cold") => 2,
                Some(_) => 0,
                None => m.extra.variant,
            };
            let model = match (climate, baby) {
                (1, false) => "warm_cow#main",
                (1, true) => "warm_cow_baby#main",
                (2, false) => "cold_cow#main",
                (2, true) => "cold_cow_baby#main",
                (_, true) => "cow_baby#main",
                _ => "cow#main",
            };
            if let Some(look) = look {
                return (model.into(), look.texture(baby, 0).into());
            }
            let tex = match (m.extra.variant, baby) {
                (1, true) => "entity/cow/cow_warm_baby",
                (1, false) => "entity/cow/cow_warm",
                (2, true) => "entity/cow/cow_cold_baby",
                (2, false) => "entity/cow/cow_cold",
                (_, true) => "entity/cow/cow_temperate_baby",
                (_, false) => "entity/cow/cow_temperate",
            };
            (model.into(), tex.into())
        }
        S::Mooshroom => (
            baby_or(m, "mooshroom#main", "mooshroom_baby#main"),
            b(if m.extra.variant == 1 {
                "entity/cow/mooshroom_brown"
            } else {
                "entity/cow/mooshroom_red"
            }),
        ),
        // ChickenRenderer: as the pig's.
        S::Chicken => {
            let look = crate::mobs::finalize::variant_look(m);
            let cold = look.map_or(m.extra.variant == 2, |l| l.model == "cold");
            let model = if baby {
                "chicken_baby#main"
            } else if cold {
                "cold_chicken#main"
            } else {
                "chicken#main"
            };
            if let Some(look) = look {
                return (model.into(), look.texture(baby, 0).into());
            }
            let tex = match (m.extra.variant, baby) {
                (1, true) => "entity/chicken/chicken_warm_baby",
                (1, false) => "entity/chicken/chicken_warm",
                (2, true) => "entity/chicken/chicken_cold_baby",
                (2, false) => "entity/chicken/chicken_cold",
                (_, true) => "entity/chicken/chicken_temperate_baby",
                (_, false) => "entity/chicken/chicken_temperate",
            };
            (model.into(), tex.into())
        }
        S::Sheep => (
            baby_or(m, "sheep#main", "sheep_baby#main"),
            b("entity/sheep/sheep"),
        ),
        S::Zombie => (
            baby_or(m, "zombie#main", "zombie_baby#main"),
            b("entity/zombie/zombie"),
        ),
        S::Husk => (
            baby_or(m, "husk#main", "husk_baby#main"),
            b("entity/zombie/husk"),
        ),
        S::Drowned => (
            baby_or(m, "drowned#main", "drowned_baby#main"),
            b("entity/zombie/drowned"),
        ),
        S::Frostbite => (
            baby_or(m, "frostbite#main", "frostbite_baby#main"),
            b("entity/zombie/frostbite"),
        ),
        S::ZombieVillager => (
            baby_or(m, "zombie_villager#main", "zombie_villager_baby#main"),
            b("entity/zombie_villager/zombie_villager"),
        ),
        S::Villager => (
            baby_or(m, "villager#main", "villager_baby#main"),
            b("entity/villager/villager"),
        ),
        S::Piglin => (
            baby_or(m, "piglin#main", "piglin_baby#main"),
            b("entity/piglin/piglin"),
        ),
        S::ZombifiedPiglin => (
            baby_or(m, "zombified_piglin#main", "zombified_piglin_baby#main"),
            b("entity/piglin/zombified_piglin"),
        ),
        S::Hoglin => (
            baby_or(m, "hoglin#main", "hoglin_baby#main"),
            b("entity/hoglin/hoglin"),
        ),
        S::Zoglin => (
            baby_or(m, "zoglin#main", "zoglin_baby#main"),
            b("entity/hoglin/zoglin"),
        ),
        S::Strider => (
            baby_or(m, "strider#main", "strider_baby#main"),
            b(if m.extra.flag {
                "entity/strider/strider_cold"
            } else {
                "entity/strider/strider"
            }),
        ),
        // BeeRenderer.getTextureLocation: angry, carrying nectar, or both.
        S::Bee => {
            let angry = crate::mobs::bee::get(m).is_some_and(|b| b.anger_end > 0);
            let nectar = crate::mobs::bee::has_nectar(m);
            let texture = match (angry, nectar) {
                (true, true) => "entity/bee/bee_angry_nectar",
                (true, false) => "entity/bee/bee_angry",
                (false, true) => "entity/bee/bee_nectar",
                (false, false) => "entity/bee/bee",
            };
            let layer = baby_or(m, "bee#main", "bee_baby#main");
            let texture = if layer.starts_with("bee_baby") {
                b(texture)
            } else {
                texture.into()
            };
            (layer, texture)
        }
        S::Squid => (
            baby_or(m, "squid#main", "squid_baby#main"),
            b("entity/squid/squid"),
        ),
        S::GlowSquid => (
            baby_or(m, "glow_squid#main", "glow_squid_baby#main"),
            b("entity/squid/glow_squid"),
        ),
        S::Dolphin => (
            baby_or(m, "dolphin#main", "dolphin_baby#main"),
            b("entity/dolphin/dolphin"),
        ),
        S::Pufferfish => {
            let model = match m.extra.size {
                0 => "pufferfish_small#main",
                1 => "pufferfish_medium#main",
                _ => "pufferfish_big#main",
            };
            (model.into(), "entity/fish/pufferfish".into())
        }
        S::TropicalFish => {
            if m.extra.variant < 6 {
                (
                    "tropical_fish_small#main".into(),
                    "entity/fish/tropical_a".into(),
                )
            } else {
                (
                    "tropical_fish_large#main".into(),
                    "entity/fish/tropical_b".into(),
                )
            }
        }
        // CopperGolemOxidationLevels: the texture of the weathering.
        S::CopperGolem => (
            m.kind.model_name().into(),
            crate::mobs::copper_golem::texture(m).into(),
        ),
        _ => (m.kind.model_name().into(), m.kind.texture.as_str().into()),
    }
}
/// LivingEntityRenderer.getModelTint (tropical fish base colour), times the tint a mod gave the
/// model ([`ModelTintScope`]).
pub fn body_color(m: &Mob, alpha: f32) -> u32 {
    let color = vanilla_body_color(m, alpha);
    match MODEL_TINT.get() {
        u32::MAX => color,
        tint => multiply_color(color, tint),
    }
}

/// `forceTransparent`'s body colour: [`body_color`] at `baseColor` 654311423 (alpha 38), times the
/// tint a mod gave the model.
pub fn translucent_body_color(m: &Mob, alpha: f32) -> u32 {
    let color = (vanilla_body_color(m, alpha) & 0x00FF_FFFF) | 0x2600_0000;
    match MODEL_TINT.get() {
        u32::MAX => color,
        tint => multiply_color(color, tint),
    }
}

pub(super) fn vanilla_body_color(m: &Mob, alpha: f32) -> u32 {
    match m.species() {
        Species::Wolf => crate::mobs::tame::tint(m, alpha),
        Species::TropicalFish => abgr(dye(m.extra.variant2 as usize)),
        // LivingEntityRenderer.submit: a spectator is invisible
        // (Player.updateInvisibilityStatus) but not to another spectator or
        // itself, so its body is forced translucent (654311423, alpha 38).
        _ if avatar(m) && m.extra.spectator => 0x26FF_FFFF,
        _ => 0xFFFF_FFFF,
    }
}
