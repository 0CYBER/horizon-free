use super::*;
use crate::mobs::Species as S;

mod animals;
mod brains;

pub(super) fn write(
    m: &Mob,
    map: &mut Compound,
    registry: Option<&BlockRegistry>,
    uuid_of: &mut impl FnMut(u32) -> Option<[i32; 4]>,
) {
    // What the mob's class saves: a content mod's living type saves as its
    // template does (the `id` written above stays its own).
    let id = m.kind.class_id();
    mob_fields::write_age_and_love(m, map, id);
    // InventoryCarrier.writeInventoryToTag: the occupied stacks, even when empty.
    if matches!(id, "minecraft:pillager" | "minecraft:wandering_trader") {
        brains::write_inventory(m, map);
    }
    animals::write_variants(m, map);
    write_class(m, map, id, registry, uuid_of);
    write_overrides(m, map, id);
}

fn write_class(
    m: &Mob,
    map: &mut Compound,
    id: &str,
    registry: Option<&BlockRegistry>,
    uuid_of: &mut impl FnMut(u32) -> Option<[i32; 4]>,
) {
    match id {
        "minecraft:creeper" => {
            map.insert("Fuse".into(), Tag::Short(m.max_swell as i16));
            map.insert(
                "ExplosionRadius".into(),
                Tag::Byte(m.extra.explosion_radius),
            );
            map.insert("powered".into(), Tag::Byte(i8::from(m.extra.charged)));
            map.insert("ignited".into(), Tag::Byte(i8::from(m.extra.flag)));
        }
        "minecraft:piglin" | "minecraft:piglin_brute" | "minecraft:hoglin" => {
            brains::write_piglin(m, map, id);
        }
        "minecraft:creaking" => {
            // home_pos: the heart it is bound to.
            if let Some(home) = m.extra.home {
                map.insert("home_pos".into(), Tag::IntArray(home.to_vec()));
            } else {
                map.remove(&"home_pos".into());
            }
        }
        "minecraft:zombie_villager" => brains::write_zombie_villager(m, map),
        "minecraft:villager" => brains::write_villager(m, map),
        "minecraft:wandering_trader" => brains::write_trader(m, map),
        "minecraft:allay" => brains::write_allay(m, map),
        "minecraft:sulfur_cube" => crate::mobs::sulfur_cube::to_nbt(m, map),
        "minecraft:bee" => crate::mobs::bee::to_nbt(m, map, uuid_of),
        "minecraft:wither" => {
            map.insert("Invul".into(), Tag::Int(m.extra.counter));
        }
        // IronGolem.addAdditionalSaveData.
        "minecraft:iron_golem" => {
            map.insert(
                "PlayerCreated".into(),
                Tag::Byte(i8::from(m.extra.player_created)),
            );
        }
        // SnowGolem.addAdditionalSaveData: whether it still wears its pumpkin.
        "minecraft:snow_golem" => {
            map.insert("Pumpkin".into(), Tag::Byte(i8::from(!m.extra.sheared)));
        }
        "minecraft:warden" => brains::write_warden(m, map, uuid_of),
        "minecraft:ravager" => {
            map.insert("AttackTick".into(), Tag::Int(m.extra.counter));
            map.insert("StunTick".into(), Tag::Int(m.extra.counter2));
            map.insert("RoarTick".into(), Tag::Int(m.extra.anim_ticks));
        }
        "minecraft:vex" => crate::mobs::vex::write_nbt(m, map, uuid_of),
        "minecraft:endermite" => {
            map.insert("Lifetime".into(), Tag::Int(m.extra.counter));
        }
        // Enderman.addAdditionalSaveData: the block it carries, saved only
        // while it carries one.
        "minecraft:enderman" => match (m.extra.carried, registry) {
            (Some(state), Some(registry)) => {
                map.insert("carriedBlockState".into(), state_to_nbt(registry, state));
            }
            // Nothing carries a block state out without the registry, and a
            // caller without one keeps what the loaded compound had, so the
            // key is only dropped when a registry could have written it.
            (Some(_), None) | (None, None) => {}
            (None, Some(_)) => {
                map.remove(&"carriedBlockState".into());
            }
        },
        "minecraft:shulker" => {
            map.insert("AttachFace".into(), Tag::Byte(m.extra.variant3 as i8));
            map.insert("Peek".into(), Tag::Byte(m.extra.counter as i8));
            map.insert("Color".into(), Tag::Byte(m.extra.color as i8));
        }
        // Phantom.addAdditionalSaveData: the size, and the circling anchor.
        // `storeNullable` writes nothing for a phantom that has none, so its
        // save carries no `anchor_pos` at all.
        "minecraft:phantom" => {
            map.insert("size".into(), Tag::Int(m.extra.size));
            match m.extra.home {
                Some(anchor) => {
                    map.insert("anchor_pos".into(), Tag::IntArray(anchor.to_vec()));
                }
                None => {
                    map.remove(&"anchor_pos".into());
                }
            }
        }
        "minecraft:slime" | "minecraft:magma_cube" => {
            map.insert("Size".into(), Tag::Int(m.extra.size.max(1) - 1));
            map.insert("wasOnGround".into(), Tag::Byte(i8::from(m.extra.flag2)));
        }
        // Zombie and Skeleton.addAdditionalSaveData (a husk keeps Zombie's):
        // `ConversionTracker`'s conversion and affliction times, -1 when it is
        // not converting or not afflicted.
        // The tracker ticks for these, so the live counters win over the loaded
        // values: one that left the water or the snow saves -1.
        "minecraft:zombie" | "minecraft:husk" => {
            write_drowning(m, map);
            write_freezing(m, map);
        }
        // Frostbite.convertsInWater is true (to a zombie), but it does not
        // convert when freezing, so only its water tracker is saved.
        "minecraft:frostbite" => {
            write_drowning(m, map);
            map.remove(&"FrostbiteConversionTime".into());
            map.remove(&"FreezingTime".into());
        }
        "minecraft:skeleton" => {
            for (key, value) in [
                ("StrayConversionTime", conversion_time(m)),
                ("FreezingTime", m.extra.counter),
            ] {
                map.insert(key.into(), Tag::Int(value));
            }
        }
        // Drowned.convertsInWater is false: 26.4's
        // Zombie.addAdditionalSaveData saves the drowning tracker only when
        // the species converts in water, so a drowned saves no water tags at
        // all (a loaded InWaterTime does not come back). Its freezing
        // tracker is saved.
        "minecraft:drowned" => {
            write_freezing(m, map);
            map.remove(&"DrownedConversionTime".into());
            map.remove(&"InWaterTime".into());
        }
        // ZombifiedPiglin converts neither in water nor when freezing, so
        // neither tracker is saved for it.
        "minecraft:zombified_piglin" => {
            remove_zombie_tracker_tags(map);
        }
        // CopperGolem.addAdditionalSaveData.
        "minecraft:copper_golem" => {
            map.insert(
                "next_weather_age".into(),
                Tag::Long(m.extra.vector[0] as i64),
            );
            map.insert(
                "weather_state".into(),
                string(crate::mobs::copper_golem::WEATHER[m.extra.variant.min(3) as usize]),
            );
        }
        "minecraft:ghast" => crate::mobs::nether::to_nbt(m, map),
        _ => animals::write_class(m, map, id),
    }
}

fn write_drowning(m: &Mob, map: &mut Compound) {
    for (key, value) in [
        ("DrownedConversionTime", conversion_time(m)),
        ("InWaterTime", m.extra.counter),
    ] {
        map.insert(key.into(), Tag::Int(value));
    }
}

fn write_freezing(m: &Mob, map: &mut Compound) {
    map.insert(
        "FrostbiteConversionTime".into(),
        Tag::Int(freezing_conversion_time(m)),
    );
    map.insert("FreezingTime".into(), Tag::Int(freezing_time(m)));
}

fn write_overrides(m: &Mob, map: &mut Compound, id: &str) {
    if m.species() == S::Frog {
        crate::mobs::brain::write_frog(m, map);
    }
    // Bogged.addAdditionalSaveData: whether its mushrooms were sheared.
    if m.species() == S::Bogged {
        map.insert("sheared".into(), Tag::Byte(i8::from(m.extra.sheared)));
    }
    // Zombie.addAdditionalSaveData: CanBreakDoors.
    if crate::mobs::doors::is_zombie(m.species()) {
        map.insert(
            "CanBreakDoors".into(),
            Tag::Byte(i8::from(m.extra.can_break_doors)),
        );
        // ConversionTracker.addAdditionalSaveData reads isAfflicted at save
        // time. Zombie supplies its cached isEyeInFluid(WATER), even with NoAI.
        // Only the species whose water tracker is saved (convertsInWater).
        if !m.fluids.eye_in_water && matches!(m.species(), S::Zombie | S::Husk | S::Frostbite) {
            map.insert("InWaterTime".into(), Tag::Int(-1));
        }
    }
    // Skeleton supplies its cached isInPowderSnow to the same isAfflicted check.
    if m.species() == S::Skeleton && !m.in_powder_snow {
        map.insert("FreezingTime".into(), Tag::Int(-1));
    }
    if matches!(
        id,
        "minecraft:zombie"
            | "minecraft:husk"
            | "minecraft:frostbite"
            | "minecraft:drowned"
            | "minecraft:zombie_villager"
            | "minecraft:zombified_piglin"
            | "minecraft:piglin"
            | "minecraft:zoglin"
    ) {
        map.insert("IsBaby".into(), Tag::Byte(i8::from(m.is_baby())));
    }
    // NeutralMob.addPersistentAngerSaveData; the bee saves its own.
    if matches!(
        id,
        "minecraft:iron_golem"
            | "minecraft:wolf"
            | "minecraft:polar_bear"
            | "minecraft:zombified_piglin"
            | "minecraft:enderman"
    ) {
        map.entry("anger_end_time".into()).or_insert(Tag::Long(-1));
    }
}

pub(super) fn read(
    m: &mut Mob,
    tag: &Tag,
    registry: Option<&BlockRegistry>,
    load: &mob_load::Load<'_>,
) {
    match m.species() {
        S::Bat => {
            // Bat.readAdditionalSaveData
            m.extra.bat_flags = tag.get("BatFlags").and_then(int_value).unwrap_or(0) as i8;
        }
        S::Creeper => {
            m.extra.charged = flag(tag, "powered");
            // Creeper.readAdditionalSaveData: `ignited` lights the fuse.
            m.extra.flag = flag(tag, "ignited");
            m.max_swell = number(tag.get("Fuse")).unwrap_or(30) as i16 as i32;
            // `getByteOr("ExplosionRadius", 3)`: any numeric tag, as a byte.
            m.extra.explosion_radius = number(tag.get("ExplosionRadius")).unwrap_or(3) as i8;
        }
        S::Ghast => crate::mobs::nether::from_nbt(m, tag),
        _ => {}
    }
    brains::read_inventory(m, tag);
    brains::read_piglin(m, tag);
    animals::read_steering(m, tag);
    animals::read_equine(m, tag, load);
    animals::read_variants(m, tag);
    brains::read_trader(m, tag);
    if m.species() == S::Dolphin {
        // Dolphin.readAdditionalSaveData: a save that names neither field is an
        // unfed dolphin at full moistness.
        m.extra.flag = flag(tag, "GotFish");
        m.extra.counter = number(tag.get("Moistness")).unwrap_or(2400) as i32;
    }
    if m.species() == S::Axolotl {
        restore_axolotl_memories(m, tag);
    }
    read_variant(m, tag);
    m.fire_ticks = i32::from(number(tag.get("Fire")).unwrap_or(0) as i16);
    // Entity.load: `input.getIntOr("Air", getMaxAirSupply())`, 4800 for a dolphin.
    m.air = number(tag.get("Air")).map_or(m.max_air_supply(), |air| air as i32);
    read_behavior(m, tag);
    m.extra.leash_pending =
        crate::mobs::leash::pending_from_nbt(tag.get(crate::mobs::leash::saved_key(m.species())));
    read_traits(m, tag, registry);
    read_age_and_conversion(m, tag);
}

fn read_behavior(m: &mut Mob, tag: &Tag) {
    if m.species() == S::Allay {
        brains::read_allay(m, tag);
    }
    if m.species() == S::Frog
        && tag
            .get("Brain")
            .and_then(|b| b.get("memories"))
            .and_then(|b| b.get("minecraft:is_pregnant"))
            .is_some()
    {
        crate::mobs::frog::set_pregnant(m, true);
    }
    animals::read_camel(m, tag);
    if crate::mobs::nautilus::is_nautilus(m.species()) {
        crate::mobs::nautilus::from_nbt(m, tag);
    }
    if m.species() == S::SulfurCube {
        crate::mobs::sulfur_cube::from_nbt(m, tag);
    }
    if m.species() == S::Bee {
        crate::mobs::bee::from_nbt(m, tag);
    }
    if m.species() == S::Creaking
        && let Some(Tag::IntArray(home)) = tag.get("home_pos")
        && home.len() == 3
    {
        crate::mobs::creaking::set_transient(m, [home[0], home[1], home[2]]);
    }
    if m.species() == S::Turtle {
        // Turtle.readAdditionalSaveData: `home_pos` (else where it stands) and `has_egg`.
        m.extra.flag = flag(tag, "has_egg");
        m.extra.home = Some(match tag.get("home_pos") {
            Some(Tag::IntArray(home)) if home.len() == 3 => [home[0], home[1], home[2]],
            _ => [
                m.position.x.floor() as i32,
                m.position.y.floor() as i32,
                m.position.z.floor() as i32,
            ],
        });
    }
    if m.species() == S::Wither {
        m.extra.counter = number(tag.get("Invul")).unwrap_or(0) as i32;
    }
    if m.species() == S::Sniffer {
        crate::mobs::sniffer::from_nbt(m, tag);
    }
    if m.species() == S::CopperGolem {
        // CopperGolem.readAdditionalSaveData: -1 (unset) when missing.
        m.extra.vector[0] = match tag.get("next_weather_age") {
            Some(Tag::Long(v)) => *v as f64,
            _ => -1.0,
        };
        let weather = match tag.get("weather_state") {
            Some(Tag::String(s)) => s.to_string_lossy(),
            _ => String::new(),
        };
        m.extra.variant = crate::mobs::copper_golem::WEATHER
            .iter()
            .position(|w| *w == weather)
            .unwrap_or(0) as u8;
    }
}

fn read_traits(m: &mut Mob, tag: &Tag, registry: Option<&BlockRegistry>) {
    match m.species() {
        S::Warden => brains::read_warden(m, tag),
        S::Armadillo => {
            let state = text(tag.get("state"));
            let scute_time = number(tag.get("scute_time")).map(|t| t as i32);
            crate::mobs::armadillo::load(
                m,
                tag.get("Brain").is_some(),
                state.as_deref(),
                scute_time,
            );
        }
        S::Ravager => {
            m.extra.counter = number(tag.get("AttackTick")).unwrap_or(0) as i32;
            m.extra.counter2 = number(tag.get("StunTick")).unwrap_or(0) as i32;
            m.extra.anim_ticks = number(tag.get("RoarTick")).unwrap_or(0) as i32;
        }
        S::Endermite => {
            m.extra.counter = number(tag.get("Lifetime")).unwrap_or(0) as i32;
        }
        S::Vex => crate::mobs::vex::read_nbt(m, tag),
        // Bogged.readAdditionalSaveData: unsheared when absent.
        S::Bogged => {
            m.extra.sheared = flag(tag, "sheared");
        }
        // Sheep.readAdditionalSaveData: white and unsheared when absent.
        S::Sheep => {
            m.extra.color = crate::mobs::farm::saved_color(tag.get("Color"));
            m.extra.sheared = flag(tag, "Sheared");
        }
        // GlowSquid.readAdditionalSaveData: not dimmed when absent.
        S::GlowSquid => {
            crate::mobs::aquatic::set_dark_ticks(
                m,
                number(tag.get("DarkTicksRemaining")).unwrap_or(0) as i32,
            );
        }
        // IronGolem.readAdditionalSaveData: not player created when absent.
        S::IronGolem => {
            m.extra.player_created = flag(tag, "PlayerCreated");
        }
        // SnowGolem.readAdditionalSaveData: getBooleanOr("Pumpkin", true).
        S::SnowGolem => {
            m.extra.sheared = !tag
                .get("Pumpkin")
                .and_then(byte_value)
                .is_none_or(|value| value != 0);
        }
        // Pufferfish.readAdditionalSaveData: `getIntOr("PuffState", 0)`, at most 2.
        S::Pufferfish => {
            m.extra.size = number(tag.get("PuffState")).unwrap_or(0).min(2) as i32;
        }
        // Enderman.readAdditionalSaveData: the block it carried; an air state
        // reads as no block at all.
        S::Enderman => {
            if let Some(registry) = registry {
                m.extra.carried = tag
                    .get("carriedBlockState")
                    .and_then(|t| state_from_nbt(registry, t))
                    .filter(|&state| !is_air(registry, state));
            }
        }
        // HappyGhast.readAdditionalSaveData: the still timeout, 0 when absent (a fresh
        // ghast, or one saved by a version that did not write it).
        S::HappyGhast => {
            m.extra.counter = number(tag.get("still_timeout")).unwrap_or(0) as i32;
        }
        S::Shulker => {
            m.extra.variant3 =
                (number(tag.get("AttachFace")).unwrap_or(0) as i8 % 6).unsigned_abs();
            m.extra.counter = number(tag.get("Peek")).map_or(0, |v| v as i8 as i32);
            m.extra.color = number(tag.get("Color")).map_or(16, |v| v as i8 as u8);
            m.anim.v[0] = m.extra.counter as f32 * 0.01;
            m.anim.vo[0] = m.anim.v[0];
            // Shulker.setPos: square on its block.
            m.position = horizon_core::geometry::Vec3::new(
                m.position.x.floor() + 0.5,
                (m.position.y + 0.5).floor(),
                m.position.z.floor() + 0.5,
            );
            m.previous = m.position;
        }
        S::Slime | S::MagmaCube => {
            m.extra.flag2 = flag(tag, "wasOnGround");
        }
        S::Phantom => {
            // Phantom.readAdditionalSaveData: setPhantomSize(size), and the circling
            // anchor, absent or unreadable when the save has no anchor at all
            // (`input.read("anchor_pos", BlockPos.CODEC).orElse(null)`).
            crate::mobs::phantom::set_size(m, number(tag.get("size")).unwrap_or(0) as i32);
            m.extra.home = home_block_pos(tag.get("anchor_pos"));
        }
        _ => {}
    }
}

fn read_age_and_conversion(m: &mut Mob, tag: &Tag) {
    // Zombie, Piglin and Zoglin.readAdditionalSaveData: IsBaby (the baby
    // zombies of trial spawners).
    if !crate::mobs::finalize::ageable(m.species()) {
        crate::mobs::finalize::set_baby(m, flag(tag, "IsBaby"));
    }
    // Zombie.readAdditionalSaveData: setCanBreakDoors.
    if crate::mobs::doors::is_zombie(m.species()) {
        crate::mobs::doors::set_can_break_doors(m, flag(tag, "CanBreakDoors"));
    }
    // Zombie and Skeleton.readAdditionalSaveData: `ConversionTracker` reads its
    // affliction time (0 when absent) and starts a conversion from a saved time
    // other than -1, -1 stopping one (`setConverting(false)`).
    let tracker = match m.species() {
        S::Zombie | S::Husk | S::Frostbite => Some(("InWaterTime", "DrownedConversionTime")),
        S::Skeleton => Some(("FreezingTime", "StrayConversionTime")),
        _ => None,
    };
    if let Some((affliction, conversion)) = tracker {
        m.extra.counter = number(tag.get(affliction)).unwrap_or(0) as i32;
        let time = number(tag.get(conversion)).unwrap_or(-1) as i32;
        // Any other time starts a conversion (`startConversion`), a negative
        // one spent on the next tick.
        m.extra.counter2 = if time == -1 { 0 } else { time.max(0) + 1 };
    }
    // The same tracker's freezing side for the zombies that convert in powder
    // snow (not the Frostbite, which has convertsWhenFreezing false).
    if matches!(m.species(), S::Zombie | S::Husk | S::Drowned) {
        m.extra.frostbite_time = number(tag.get("FreezingTime")).unwrap_or(0) as i32;
        let time = number(tag.get("FrostbiteConversionTime")).unwrap_or(-1) as i32;
        m.extra.frostbite_conversion = if time == -1 { 0 } else { time.max(0) + 1 };
    }
}

pub(super) fn write_raiders_and_riders(m: &Mob, map: &mut Compound) {
    // SpellcasterIllager.addAdditionalSaveData: save the live casting timer,
    // including zero and negative values, rather than stale loaded NBT.
    if matches!(m.species(), S::Evoker | S::Illusioner) {
        map.insert("SpellTicks".into(), Tag::Int(m.extra.counter));
    }
    // Vindicator.addAdditionalSaveData: `Johnny` only while the flag is set
    // (`if (this.isJohnny) output.putBoolean("Johnny", true)`).
    if m.species() == S::Vindicator {
        if m.extra.johnny {
            map.insert("Johnny".into(), Tag::Byte(1));
        } else {
            map.remove(&"Johnny".into());
        }
    }
    crate::mobs::raider::write_nbt(m, map);
    crate::mobs::riders::write_nbt(m, map);
}

pub(super) fn read_raiders_and_riders(m: &mut Mob, tag: &Tag) {
    // SpellcasterIllager.readAdditionalSaveData: this is the same timer used
    // by casting goals and the existing customServerAiStep countdown.
    if matches!(m.species(), S::Evoker | S::Illusioner) {
        m.extra.counter = number(tag.get("SpellTicks")).unwrap_or(0) as i32;
    }
    // Vindicator.readAdditionalSaveData: `Johnny`, false when absent. A name
    // that is Johnny latches the flag again on the next AI step.
    if m.species() == S::Vindicator {
        m.extra.johnny = flag(tag, "Johnny");
    }
    crate::mobs::raider::read_nbt(m, tag);
    crate::mobs::riders::read_nbt(m, tag);
}
