use super::*;

///
/// `LivingEntityRenderer.submit` runs every layer on an invisible body too; only the layers that
/// check `state.isInvisible` leave it out (`shown` below): `RenderLayer.coloredCutoutModelCopyLayerRender`'s
/// (drowned and stray outer layers, bogged overlay, tropical fish pattern, cat collar),
/// `WolfCollarLayer`, `HorseMarkingLayer`, `IronGolemCrackinessLayer`, `SlimeOuterLayer`, the sheep's
/// wool layers, `VillagerProfessionLayer`, `SulfurCubeInnerLayer` and a `LivingEntityEmissiveLayer`
/// that isn't `alwaysVisible` (the copper golem's eyes). Eyes, saddles, harnesses, armour, the
/// breeze's wind and the llama's carpet keep drawing.
pub fn layers(m: &Mob, age: f32, worn: &WornArmor) -> Vec<Layer> {
    let mut v = Vec::new();
    layers_into(m, age, worn, &mut v);
    v
}

pub(super) fn layers_into(m: &Mob, age: f32, worn: &WornArmor, v: &mut Vec<Layer>) {
    use Species as S;
    v.clear();
    if avatar(m) {
        return;
    }
    let shown = !m.is_invisible();
    let white = 0xFFFF_FFFF;
    fn push(
        v: &mut Vec<Layer>,
        model: impl Into<Cow<'static, str>>,
        texture: impl Into<Cow<'static, str>>,
        color: u32,
        full_bright: bool,
    ) {
        v.push(Layer {
            model: model.into(),
            texture: texture.into(),
            color,
            full_bright,
            scroll: 0.0,
            worn: None,
        })
    }
    /// `push` for a layer of what the mob wears in its body slot.
    fn push_body(
        v: &mut Vec<Layer>,
        model: impl Into<Cow<'static, str>>,
        texture: impl Into<Cow<'static, str>>,
        color: u32,
    ) {
        push(v, model, texture, color, false);
        if let Some(layer) = v.last_mut() {
            layer.worn = Some(mod_api::EquipmentRenderSlot::Body);
        }
    }
    match m.species() {
        // WolfArmorLayer, then WolfCollarLayer.
        S::Wolf if m.extra.tame => {
            let (model, texture) = if m.is_baby() {
                ("wolf_baby#main", "entity/wolf/wolf_collar_baby")
            } else {
                ("wolf#main", "entity/wolf/wolf_collar")
            };
            // The armor's `wolf_body` layers (the dyed scute overlay too),
            // then the cracks of its damage (`Crackiness.WOLF_ARMOR`).
            if !m.is_baby() {
                body_equipment(m, worn, "wolf_armor#main", v);
            }
            if !m.is_baby() && m.extra.body_id() == Some("minecraft:wolf_armor") {
                let left = (crate::mobs::WOLF_ARMOR_DURABILITY - m.extra.body_damage()) as f32
                    / crate::mobs::WOLF_ARMOR_DURABILITY as f32;
                let crack = [(0.32, "high"), (0.69, "medium"), (0.95, "low")]
                    .iter()
                    .find(|(t, _)| left < *t);
                if let Some((_, level)) = crack {
                    push_body(
                        v,
                        "wolf_armor#main",
                        interned(format_args!("entity/wolf/wolf_armor_crackiness_{level}")),
                        white,
                    );
                }
            }
            // `WolfCollarLayer`: `!state.isInvisible`; `WolfArmorLayer` has no such check.
            if shown {
                push(v, model, texture, abgr(dye(m.extra.color as usize)), false);
            }
        }
        // SimpleEquipmentLayer: the harness over the body.
        S::HappyGhast => {
            let harness = m
                .extra
                .body_id()
                .and_then(crate::mobs::happy_ghast::harness_texture);
            if !m.is_baby()
                && let Some(texture) = &harness
            {
                push_body(v, "happy_ghast_harness#main", texture.clone(), white);
            }
            // RopesLayer: the ropes over a harnessed body while the ghast
            // holds a quad lead (`isLeashHolder`), the baby's model for a baby.
            if harness.is_some() && crate::mobs::happy_ghast::is_leash_holder(m) {
                let model = if m.is_baby() {
                    "happy_ghast_baby_ropes#main"
                } else {
                    "happy_ghast_ropes#main"
                };
                push(v, model, "entity/ghast/happy_ghast_ropes", white, false);
            }
        }
        // BreezeWindLayer and BreezeEyesLayer. The wind layer's texture
        // scrolls (`RenderTypes.breezeWind`): the offset is taken inside the
        // sprite, so the atlas does not have to wrap.
        S::Breeze => {
            v.push(Layer {
                model: "breeze#wind".into(),
                texture: "entity/breeze/breeze_wind".into(),
                color: white,
                full_bright: false,
                scroll: scroll_offset(age, BREEZE_WIND_SCROLL),
                worn: None,
            });
            push(v, "breeze#eyes", "entity/breeze/breeze_eyes", white, true);
        }
        // LlamaDecorLayer: the body stack's `llama_body` layers on an adult,
        // else the trader's blanket.
        S::Llama | S::TraderLlama => {
            if !m.is_baby() && worn.body.is_some() {
                body_equipment(m, worn, "llama#decor", v);
            } else if let Some((model, texture)) = crate::mobs::llama::trader_decor(m) {
                push(v, model, texture, white, false);
            }
        }
        // HorseMarkingLayer, the saddle and the horse armour.
        s if crate::mobs::equine::is_equine(s) => {
            let name = crate::mobs::equine::model_name(s);
            if shown && let Some(tex) = crate::mobs::equine::markings(m) {
                let body = if m.is_baby() {
                    interned(format_args!("{name}_baby#main"))
                } else {
                    interned(format_args!("{name}#main"))
                };
                push(v, body, tex, white, false);
            }
            if m.extra.saddled() && !m.is_baby() {
                push(
                    v,
                    interned(format_args!("{name}#saddle")),
                    crate::mobs::equine::saddle_texture(s),
                    white,
                    false,
                );
            }
            // SimpleEquipmentLayer(HORSE_BODY), with no baby model: the
            // armour's `horse_body` layers (leather's dyed base, then its
            // overlay). UndeadHorseRenderer bakes its own armour layer.
            let layer = match s {
                S::Horse => Some("horse_armor#main"),
                S::ZombieHorse | S::SkeletonHorse => Some("undead_horse_armor#main"),
                _ => None,
            };
            if let Some(layer) = layer
                && !m.is_baby()
            {
                body_equipment(m, worn, layer, v);
            }
        }
        // SimpleEquipmentLayer: pig and strider saddles.
        S::Pig if m.extra.saddled() && !m.is_baby() => push(
            v,
            "pig#saddle",
            "entity/equipment/pig_saddle/saddle",
            white,
            false,
        ),
        S::Strider if m.extra.saddled() && !m.is_baby() => push(
            v,
            "strider#saddle",
            "entity/equipment/strider_saddle/saddle",
            white,
            false,
        ),
        // CatCollarLayer (`coloredCutoutModelCopyLayerRender`).
        S::Cat if m.extra.tame && shown => {
            let (model, texture) = if m.is_baby() {
                ("cat_baby#collar", "entity/cat/cat_collar_baby")
            } else {
                ("cat#collar", "entity/cat/cat_collar")
            };
            push(v, model, texture, abgr(dye(m.extra.color as usize)), false);
        }
        // IronGolemCrackinessLayer.
        S::IronGolem if shown => {
            if let Some(texture) = crate::mobs::golem::crackiness(m) {
                push(v, "iron_golem#main", texture, white, false);
            }
        }
        // NautilusRenderer: the armour and saddle SimpleEquipmentLayers.
        S::Nautilus | S::ZombieNautilus if !m.is_baby() => {
            body_equipment(m, worn, "nautilus_armor#main", v);
            if m.extra.saddled() {
                push(
                    v,
                    "nautilus#saddle",
                    "entity/equipment/nautilus_saddle/saddle",
                    white,
                    false,
                );
            }
        }
        // SulfurCubeInnerLayer.
        S::SulfurCube => {
            if let Some((model, texture)) = crate::mobs::sulfur_cube::inner(m) {
                push(v, model, texture, white, false);
            }
        }
        // SlimeOuterLayer: the translucent outer cube.
        S::Slime if shown => push(v, "slime#outer", "entity/slime/slime", white, false),
        // SheepWoolUndercoatLayer has no isSheared guard: a sheared dyed sheep
        // keeps it, while only SheepWoolLayer stops.
        S::Sheep if shown => {
            // MobRenderer.checkMagicName(entity, "jeb_"): an exact custom name.
            let jeb = m.custom_name.as_deref() == Some("jeb_");
            let color = abgr(if jeb {
                jeb_wool_rgb(age)
            } else {
                sheep_wool_rgb(m.extra.color)
            });
            if !m.is_baby() && (jeb || m.extra.color != 0) {
                push(
                    v,
                    "sheep#wool_undercoat",
                    "entity/sheep/sheep_wool_undercoat",
                    color,
                    false,
                );
            }
            // SheepWoolLayer: none once sheared.
            if !m.extra.sheared {
                let (model, texture) = if m.is_baby() {
                    ("sheep_baby#wool", "entity/sheep/sheep_wool_baby")
                } else {
                    ("sheep#wool", "entity/sheep/sheep_wool")
                };
                push(v, model, texture, color, false);
            }
        }
        // CreakingRenderer's emissive eyes layer is `alwaysVisible`.
        S::Creaking if crate::mobs::creaking::eyes_glowing(m) => push(
            v,
            "creaking#eyes",
            "entity/creaking/creaking_eyes",
            white,
            true,
        ),
        // The copper golem's eyes glow: CopperGolemRenderer's
        // LivingEntityEmissiveLayer (eyes render type) draws on a model baked
        // from ModelLayers.COPPER_GOLEM, the body's, not COPPER_GOLEM_EYES.
        S::CopperGolem if shown => {
            let eyes = crate::mobs::copper_golem::eye_texture(m);
            push(v, m.kind.model_name(), eyes, white, true);
        }
        S::Spider | S::CaveSpider => push(
            v,
            m.kind.model_name(),
            "entity/spider/spider_eyes",
            white,
            true,
        ),
        S::Enderman => push(
            v,
            "enderman#main",
            "entity/enderman/enderman_eyes",
            white,
            true,
        ),
        S::Phantom => push(
            v,
            "phantom#main",
            "entity/phantom/phantom_eyes",
            white,
            true,
        ),
        S::Drowned if shown => {
            if m.is_baby() {
                push(
                    v,
                    "drowned_baby#outer",
                    "entity/zombie/drowned_outer_layer_baby",
                    white,
                    false,
                );
            } else {
                push(
                    v,
                    "drowned#outer",
                    "entity/zombie/drowned_outer_layer",
                    white,
                    false,
                );
            }
        }
        // `FrostbiteOuterLayer.submit`: the frost shell of an adult, the
        // body's boxes a quarter pixel larger (`ModelLayers.FROSTBITE_OUTER_LAYER`);
        // vanilla registers none for a baby.
        S::Frostbite if shown && !m.is_baby() => push(
            v,
            "frostbite#outer",
            "entity/zombie/frostbite_outer_layer",
            white,
            false,
        ),
        S::Stray if shown => push(
            v,
            "stray#outer",
            "entity/skeleton/stray_overlay",
            white,
            false,
        ),
        S::Bogged if !m.extra.sheared && shown => push(
            v,
            "bogged#outer",
            "entity/skeleton/bogged_overlay",
            white,
            false,
        ),
        S::TropicalFish if shown => {
            // TropicalFishPatternLayer: the pattern tinted with the pattern colour.
            let (model, letter, n) = if m.extra.variant < 6 {
                ("tropical_fish_small#pattern", "a", m.extra.variant + 1)
            } else {
                ("tropical_fish_large#pattern", "b", m.extra.variant - 5)
            };
            push(
                v,
                model,
                interned(format_args!("entity/fish/tropical_{letter}_pattern_{n}")),
                abgr(dye(m.extra.variant3 as usize)),
                false,
            );
        }
        S::Villager | S::ZombieVillager if shown => {
            const VILLAGER_TYPE_ADULT: [&str; 7] = [
                "entity/villager/type/plains",
                "entity/villager/type/desert",
                "entity/villager/type/jungle",
                "entity/villager/type/savanna",
                "entity/villager/type/snow",
                "entity/villager/type/swamp",
                "entity/villager/type/taiga",
            ];
            const VILLAGER_TYPE_BABY: [&str; 7] = [
                "entity/villager/baby/plains",
                "entity/villager/baby/desert",
                "entity/villager/baby/jungle",
                "entity/villager/baby/savanna",
                "entity/villager/baby/snow",
                "entity/villager/baby/swamp",
                "entity/villager/baby/taiga",
            ];
            const ZOMBIE_TYPE_ADULT: [&str; 7] = [
                "entity/zombie_villager/type/plains",
                "entity/zombie_villager/type/desert",
                "entity/zombie_villager/type/jungle",
                "entity/zombie_villager/type/savanna",
                "entity/zombie_villager/type/snow",
                "entity/zombie_villager/type/swamp",
                "entity/zombie_villager/type/taiga",
            ];
            const ZOMBIE_TYPE_BABY: [&str; 7] = [
                "entity/zombie_villager/baby/plains",
                "entity/zombie_villager/baby/desert",
                "entity/zombie_villager/baby/jungle",
                "entity/zombie_villager/baby/savanna",
                "entity/zombie_villager/baby/snow",
                "entity/zombie_villager/baby/swamp",
                "entity/zombie_villager/baby/taiga",
            ];
            const VILLAGER_LEVELS: [&str; 5] = [
                "entity/villager/profession_level/stone",
                "entity/villager/profession_level/iron",
                "entity/villager/profession_level/gold",
                "entity/villager/profession_level/emerald",
                "entity/villager/profession_level/diamond",
            ];
            const ZOMBIE_LEVELS: [&str; 5] = [
                "entity/zombie_villager/profession_level/stone",
                "entity/zombie_villager/profession_level/iron",
                "entity/zombie_villager/profession_level/gold",
                "entity/zombie_villager/profession_level/emerald",
                "entity/zombie_villager/profession_level/diamond",
            ];
            let zombie = m.species() == S::ZombieVillager;
            let baby = m.is_baby();
            let model = match (zombie, baby) {
                (false, false) => "villager#main",
                (false, true) => "villager_baby#main",
                (true, false) => "zombie_villager#main",
                (true, true) => "zombie_villager_baby#main",
            };
            let ti = m.extra.variant as usize % VILLAGER_TYPE_ADULT.len();
            // VillagerProfessionLayer: a baby's type texture is in `baby/`.
            let type_tex = match (zombie, baby) {
                (false, false) => VILLAGER_TYPE_ADULT[ti],
                (false, true) => VILLAGER_TYPE_BABY[ti],
                (true, false) => ZOMBIE_TYPE_ADULT[ti],
                (true, true) => ZOMBIE_TYPE_BABY[ti],
            };
            let texture = m
                .extra
                .villager_type
                .as_deref()
                .and_then(|id| villager_client::type_texture(id, zombie))
                .unwrap_or(Cow::Borrowed(type_tex));
            push(v, model, texture, white, false);
            let nitwit = m.extra.profession.index() == Some(11);
            if !baby && let Some(texture) = villager_client::texture(&m.extra.profession, zombie) {
                push(v, model, texture, white, false);
                if !nitwit {
                    // `LEVEL_LOCATIONS` clamps the level to 1..=5.
                    let li = (m.extra.villager_level.max(1) as usize - 1).min(4);
                    let level_tex = if zombie {
                        ZOMBIE_LEVELS[li]
                    } else {
                        VILLAGER_LEVELS[li]
                    };
                    push(v, model, level_tex, white, false);
                }
            }
        }
        _ => {}
    }
    humanoid_armor(m, worn, v);
}
/// `EquipmentLayerRenderer.renderLayers` for the body slot: each layer of the
/// body stack's asset on `model`, coloured by [`armor_tint`]; a layer whose
/// colour is 0 is skipped.
pub(super) fn body_equipment(m: &Mob, worn: &WornArmor, model: &'static str, v: &mut Vec<Layer>) {
    let Some(layers) = worn.body else {
        return;
    };
    let stack = m.extra.body_stack();
    for (texture, undyed) in layers {
        let color = armor_tint(*undyed, stack);
        if color == 0 {
            continue;
        }
        v.push(Layer {
            model: model.into(),
            texture: interned(format_args!("{texture}")),
            color,
            full_bright: false,
            scroll: 0.0,
            worn: Some(mod_api::EquipmentRenderSlot::Body),
        });
    }
}
/// `HumanoidArmorLayer`: the armour models of the mob's main model with the
/// equipment layers `worn` resolved (`EquipmentLayerRenderer.renderLayers`):
/// a dyeable layer takes the stack's dye colour, the colour it has when undyed
/// otherwise, and a layer keeps its place in the asset's own order (leather's
/// overlay is its second layer). The trim layer comes after them, untinted.
pub(super) fn humanoid_armor(m: &Mob, worn: &WornArmor, v: &mut Vec<Layer>) {
    // A player's or mannequin's armour is drawn by the game's armour layers.
    if crate::mobs::equine::is_equine(m.species()) || avatar(m) {
        return;
    }
    if worn.armor.iter().all(Option::is_none) {
        return;
    }
    let (model, _) = body(m);
    let Some(base) = model.strip_suffix("#main") else {
        return;
    };
    use mod_api::{ArmorLayerSlot, EquipmentRenderSlot as Worn};
    let hidden_stock = crate::mobs::stock_layer_mask::hidden_stock_layers();
    let slots = [
        ("helmet", Worn::Head, ArmorLayerSlot::Head),
        ("chestplate", Worn::Chest, ArmorLayerSlot::Chest),
        ("leggings", Worn::Legs, ArmorLayerSlot::Legs),
        ("boots", Worn::Feet, ArmorLayerSlot::Feet),
    ];
    for (i, (slot, (layer, part, armor_slot))) in horizon_items::equipment::ARMOR
        .into_iter()
        .zip(slots)
        .enumerate()
    {
        let Some(piece) = &worn.armor[i] else {
            continue;
        };
        let (show_base, show_trim, show_glint) = hidden_stock.armor_visibility(armor_slot);
        if !show_base && !show_trim && !show_glint {
            continue;
        }
        let stack = m.extra.slot_stack(slot).map(|s| drawn_armor(i, s));
        let stack = stack.as_deref();
        let model = interned(format_args!("{base}#{layer}"));
        if show_base {
            for (texture, undyed) in piece.layers {
                let color = armor_tint(*undyed, stack);
                if color == 0 {
                    continue;
                }
                v.push(Layer {
                    model: model.clone(),
                    texture: interned(format_args!("{texture}")),
                    color,
                    full_bright: false,
                    scroll: 0.0,
                    worn: Some(part),
                });
            }
        }
        // `EquipmentLayerRenderer.renderLayers`: the trim over the armour layers,
        // drawn white (`RenderTypes.armorTrim`), with the armour's glint.
        if show_trim && let Some(trim) = &piece.trim {
            v.push(Layer {
                model: model.clone(),
                texture: interned(format_args!("{trim}")),
                color: 0xFFFF_FFFF,
                full_bright: false,
                scroll: 0.0,
                worn: Some(part),
            });
        }
        // A visible, resolved trim can carry the foil. Queue candidate masks after it so
        // the draw loop can fall back if equipment visibility or sprite lookup rejects it.
        if !show_base && show_glint && crate::mobs::gear::enchanted(m, crate::mobs::gear::ARMOR[i])
        {
            for (texture, undyed) in piece.layers {
                let color = armor_tint(*undyed, stack);
                if color != 0 {
                    v.push(Layer {
                        model: model.clone(),
                        texture: interned(format_args!("{texture}")),
                        color,
                        full_bright: false,
                        scroll: 0.0,
                        worn: Some(part),
                    });
                }
            }
        }
    }
}
