use super::*;

pub(super) fn write_class(m: &Mob, map: &mut Compound, id: &str) {
    match id {
        "minecraft:fox" => write_fox(m, map),
        "minecraft:mooshroom" => write_mooshroom(m, map),
        // Rabbit.addAdditionalSaveData (the legacy id; 99 is the killer bunny).
        "minecraft:rabbit" => {
            map.insert("RabbitType".into(), Tag::Int(i32::from(m.extra.variant)));
            map.insert(
                "MoreCarrotTicks".into(),
                Tag::Int(m.extra.more_carrot_ticks),
            );
        }
        "minecraft:goat" => crate::mobs::goat::write_nbt(m, map),
        // `Ocelot.addAdditionalSaveData`.
        "minecraft:ocelot" => {
            map.insert("Trusting".into(), Tag::Byte(i8::from(m.extra.trusting)));
        }
        "minecraft:cat" | "minecraft:wolf" => {
            write_tame(m, map);
            map.insert("CollarColor".into(), Tag::Byte(m.extra.color as i8));
        }
        "minecraft:pig" | "minecraft:strider" => write_steering(m, map),
        "minecraft:panda" => {
            use crate::mobs::panda::GENES;
            for (key, gene) in [
                ("MainGene", m.extra.variant),
                ("HiddenGene", m.extra.variant2),
            ] {
                map.insert(
                    key.into(),
                    string(GENES[usize::from(gene).min(GENES.len() - 1)]),
                );
            }
        }
        "minecraft:horse"
        | "minecraft:donkey"
        | "minecraft:mule"
        | "minecraft:skeleton_horse"
        | "minecraft:zombie_horse"
        | "minecraft:llama"
        | "minecraft:trader_llama" => write_equine(m, map, id),
        "minecraft:bat" => {
            // Bat.addAdditionalSaveData
            map.insert("BatFlags".into(), Tag::Byte(m.extra.bat_flags));
        }
        "minecraft:turtle" => {
            map.insert("has_egg".into(), Tag::Byte(i8::from(m.extra.flag)));
            if let Some(home) = m.extra.home {
                map.insert("home_pos".into(), Tag::IntArray(home.to_vec()));
            }
        }
        // Dolphin.addAdditionalSaveData: the fish it was fed, and how wet it is.
        "minecraft:dolphin" => {
            map.insert("GotFish".into(), Tag::Byte(i8::from(m.extra.flag)));
            map.insert("Moistness".into(), Tag::Int(m.extra.counter));
        }
        "minecraft:axolotl" => {
            write_axolotl_memories(m, map);
            map.insert(
                "Variant".into(),
                Tag::Int(i32::from(m.extra.variant.min(4))),
            );
        }
        "minecraft:parrot" => {
            map.insert(
                "Variant".into(),
                Tag::Int(i32::from(m.extra.variant.min(4))),
            );
            write_tame(m, map);
        }
        "minecraft:salmon" => {
            let size = SALMON_SIZES[usize::from(m.extra.variant).min(2)];
            map.insert("type".into(), string(size));
        }
        // Pufferfish.addAdditionalSaveData: the puff state (0 small, 1 mid,
        // 2 full).
        "minecraft:pufferfish" => {
            map.insert("PuffState".into(), Tag::Int(m.extra.size));
        }
        // TropicalFish.addAdditionalSaveData: the packed variant.
        "minecraft:tropical_fish" => {
            let pattern = m.extra.variant.min(11);
            let packed = i32::from(pattern >= 6)
                | i32::from(pattern % 6) << 8
                | i32::from(m.extra.variant2 & 15) << 16
                | i32::from(m.extra.variant3 & 15) << 24;
            map.insert("Variant".into(), Tag::Int(packed));
        }
        "minecraft:camel" | "minecraft:camel_husk" => write_camel(m, map),
        "minecraft:nautilus" | "minecraft:zombie_nautilus" => {
            crate::mobs::nautilus::to_nbt(m, map);
        }
        "minecraft:sniffer" => crate::mobs::sniffer::to_nbt(m, map),
        // Armadillo.addAdditionalSaveData: the time left to the next scute, and
        // the state it is in, which is always written (`idle` when it is not
        // rolled up).
        "minecraft:armadillo" => {
            map.insert("scute_time".into(), Tag::Int(m.extra.egg_time));
            map.insert(
                "state".into(),
                string(crate::mobs::armadillo::state_name(
                    crate::mobs::armadillo::state(m),
                )),
            );
        }
        // HappyGhast.addAdditionalSaveData: the still timeout (`serverStillTimeout`,
        // kept in `counter`), which vanilla writes even at 0.
        "minecraft:happy_ghast" => {
            map.insert("still_timeout".into(), Tag::Int(m.extra.counter));
        }
        // GlowSquid.addAdditionalSaveData.
        "minecraft:glow_squid" => {
            map.insert(
                "DarkTicksRemaining".into(),
                Tag::Int(crate::mobs::aquatic::dark_ticks(m)),
            );
        }
        // Sheep.addAdditionalSaveData: its wool as it is now.
        "minecraft:sheep" => {
            map.insert("Color".into(), Tag::Byte((m.extra.color & 15) as i8));
            map.insert("Sheared".into(), Tag::Byte(i8::from(m.extra.sheared)));
        }
        _ => {}
    }
}

pub(super) fn write_variants(m: &Mob, map: &mut Compound) {
    let species = m.species();
    // `VariantUtils.writeVariant`: only the species that store the name. A
    // mooshroom saves `Type` (below), a fox `Type`, a horse and a llama a
    // packed `Variant` int, so those report the component but save no name.
    if crate::mobs::finalize::saves_variant_name(species)
        && let Some((_, variant)) =
            crate::mobs::finalize::species_variant_component(species, m.extra.variant)
    {
        put_map(map, "variant", string(&variant));
    }
    if species == S::Chicken {
        put_map(map, "EggLayTime", Tag::Int(m.extra.egg_time));
    }
    if !crate::mobs::finalize::sound_variants(species).is_empty() {
        let sound = m
            .extra
            .sound_variant
            .and_then(|i| crate::mobs::finalize::sound_name(species, i));
        let sound = sound.unwrap_or("classic");
        put_map(
            map,
            "sound_variant",
            string(&crate::mobs::pack_variants::qualified(sound)),
        );
    }
}

pub(super) fn read_variants(m: &mut Mob, tag: &Tag) {
    // `VariantUtils.readVariant(...).ifPresent(setVariant)`: a name the world's
    // registry lacks leaves the variant as it was.
    if crate::mobs::finalize::saves_variant_name(m.species())
        && let Some(v) = text(tag.get("variant"))
        && let Some(i) = crate::mobs::finalize::world_variant_index(m.species(), &v)
    {
        m.extra.variant = i;
    }
    if m.species() == S::Chicken
        && let Some(t) = number(tag.get("EggLayTime"))
    {
        m.extra.egg_time = t as i32;
    }
    // As the variant above: a name the world's registry lacks leaves the
    // sound variant as it was, instead of clearing it.
    if let Some(v) = text(tag.get("sound_variant"))
        && let Some(i) = crate::mobs::finalize::world_sound_index(m.species(), &v)
    {
        m.extra.sound_variant = Some(i);
    }
    match m.species() {
        S::Fox => read_fox(m, tag),
        // MushroomCow.readAdditionalSaveData: a missing or unknown name is
        // Variant.DEFAULT, red; stew_effects decodes like the component's list.
        S::Mooshroom => {
            m.extra.variant = u8::from(text(tag.get("Type")).as_deref() == Some("brown"));
            if let Some(Tag::List(list)) = tag.get("stew_effects") {
                m.extra.stew_effects = list
                    .iter()
                    .map(|entry| {
                        Some((
                            Arc::from(text(entry.get("id"))?.as_str()),
                            number(entry.get("duration")).unwrap_or(160) as i32,
                        ))
                    })
                    .collect();
            }
        }
        S::Rabbit => {
            // Rabbit.Variant.byId: an unknown id is brown.
            let variant = match number(tag.get("RabbitType")).unwrap_or(0) {
                v @ (0..=5 | 99) => v as u8,
                _ => 0,
            };
            crate::mobs::rabbit::set_variant(m, variant);
            // `Rabbit.readAdditionalSaveData`.
            m.extra.more_carrot_ticks = number(tag.get("MoreCarrotTicks")).unwrap_or(0) as i32;
        }
        S::Goat => crate::mobs::goat::read_nbt(m, tag),
        // `Ocelot.readAdditionalSaveData`.
        S::Ocelot => {
            m.extra.trusting = flag(tag, "Trusting");
        }
        S::Panda => {
            let gene =
                |key| text(tag.get(key)).map_or(0, |n| crate::mobs::panda::gene_from_name(&n));
            m.extra.variant = gene("MainGene");
            m.extra.variant2 = gene("HiddenGene");
        }
        S::Cat | S::Wolf | S::Parrot => read_tame(m, tag),
        _ => {}
    }
}

const FOX_FLAGS: [(&str, i32); 3] = [
    ("Sleeping", crate::mobs::fox::SLEEPING),
    ("Sitting", crate::mobs::fox::SITTING),
    ("Crouching", crate::mobs::fox::CROUCHING),
];

fn write_fox(m: &Mob, map: &mut Compound) {
    let kind = if m.extra.variant == 1 { "snow" } else { "red" };
    map.insert("Type".into(), string(kind));
    // The trusted UUIDs (`Fox.TRUSTED_LIST_CODEC`: a list of int arrays).
    map.insert(
        "Trusted".into(),
        Tag::List(
            crate::mobs::fox::trusted_entities(m)
                .map(|uuid| Tag::IntArray(uuid.to_vec()))
                .collect(),
        ),
    );
    for (key, bit) in FOX_FLAGS {
        map.insert(
            key.into(),
            Tag::Byte(i8::from(crate::mobs::fox::flag(m, bit))),
        );
    }
}

fn read_fox(m: &mut Mob, tag: &Tag) {
    m.extra.variant = u8::from(text(tag.get("Type")).as_deref() == Some("snow"));
    // Fox.readAdditionalSaveData: clearTrusted, then addTrustedEntity for
    // each of "Trusted".
    crate::mobs::fox::clear_trusted(m);
    if let Some(Tag::List(trusted)) = tag.get("Trusted") {
        for uuid in trusted
            .iter()
            .filter_map(|t| crate::save::uuid_from_tag(Some(t)))
        {
            crate::mobs::fox::add_trusted_entity(m, uuid);
        }
    }
    // Fox.readAdditionalSaveData: the sleeping, sitting and crouching flags.
    for (key, bit) in FOX_FLAGS {
        if flag(tag, key) {
            m.extra.ints[0] |= bit;
        }
    }
}

fn write_mooshroom(m: &Mob, map: &mut Compound) {
    // MushroomCow.addAdditionalSaveData: the Variant codec's name and the
    // stew effects, written only while it holds any (storeNullable).
    let kind = if m.extra.variant == 1 { "brown" } else { "red" };
    map.insert("Type".into(), string(kind));
    match &m.extra.stew_effects {
        Some(effects) => {
            let list = effects.iter().map(|(id, duration)| {
                let mut entry = vec![("id", string(id))];
                // SuspiciousStewEffects.Entry leaves out the default.
                if *duration != 160 {
                    entry.push(("duration", Tag::Int(*duration)));
                }
                Tag::compound(entry)
            });
            map.insert("stew_effects".into(), Tag::List(list.collect()));
        }
        None => {
            map.remove(&horizon_core::nbt::JavaString::from("stew_effects"));
        }
    }
}

fn write_owner(m: &Mob, map: &mut Compound) {
    if let Some(owner) = m.extra.owner {
        map.insert("Owner".into(), Tag::IntArray(owner.to_vec()));
    } else {
        // `EntityReference.store` writes nothing for a null owner, so
        // a cleared owner must not resurrect from the loaded compound.
        map.remove(&"Owner".into());
    }
}

fn write_tame(m: &Mob, map: &mut Compound) {
    write_owner(m, map);
    map.insert("Sitting".into(), Tag::Byte(i8::from(m.extra.sitting)));
}

fn read_tame(m: &mut Mob, tag: &Tag) {
    m.extra.owner = crate::save::owner_uuid_from_tag(tag.get("Owner"));
    // TamableAnimal.readAdditionalSaveData: with an owner `setTame(true,
    // false)`, the flag alone, so the max health stays as saved; without
    // one `setTame(false, true)`, whose side effect sets its base to 8.
    if m.species() == S::Wolf && m.extra.owner.is_none() {
        crate::mobs::tame::set_tame(m, false);
    } else {
        m.extra.tame = m.extra.owner.is_some();
    }
    crate::mobs::tame::restore_sitting(m, flag(tag, "Sitting"));
    if m.species() != S::Parrot {
        let legacy = |c: i64| u8::try_from(c as i8).ok().filter(|c| *c < 16).unwrap_or(0);
        m.extra.color = number(tag.get("CollarColor")).map_or(crate::mobs::tame::RED, legacy);
    }
}

fn write_steering(m: &Mob, map: &mut Compound) {
    // `ItemBasedSteering.save` (26.4): the steerable's boost state, always
    // written. `boosting` is the field vanilla keeps beside the synced
    // total; Horizon's boost state is the pair (`counter`, `counter2`),
    // boosting exactly while the total is positive.
    map.insert(
        "item_based_steering".into(),
        Tag::compound([
            ("boosting", Tag::Byte(i8::from(m.extra.counter2 > 0))),
            ("boost_time", Tag::Int(m.extra.counter)),
            ("boost_time_total", Tag::Int(m.extra.counter2)),
        ]),
    );
}

pub(super) fn read_steering(m: &mut Mob, tag: &Tag) {
    if matches!(m.species(), S::Pig | S::Strider) {
        // The old `Saddle` flag, when `equipment` held none.
        if flag(tag, "Saddle") && m.saddle_item().is_none() {
            m.set_saddle(Some(crate::items::ItemStack::new("minecraft:saddle", 1)));
        }
        // `ItemBasedSteering.load` (26.4): the total only stands while
        // boosting, so a resting steerable's saved total reads back as none.
        if let Some(steering) = tag.get("item_based_steering") {
            m.extra.counter = number(steering.get("boost_time")).unwrap_or(0) as i32;
            m.extra.counter2 = if flag(steering, "boosting") {
                number(steering.get("boost_time_total")).unwrap_or(0) as i32
            } else {
                0
            };
        }
    }
}

fn write_horse_flags(m: &Mob, map: &mut Compound) {
    map.insert("Tame".into(), Tag::Byte(i8::from(m.extra.tame)));
    map.insert("Temper".into(), Tag::Int(m.extra.equine_temper));
    map.insert("Bred".into(), Tag::Byte(i8::from(m.extra.bred)));
    // AbstractHorse.addAdditionalSaveData: the live eating state.
    map.insert("EatingHaystack".into(), Tag::Byte(i8::from(m.extra.flag)));
}

fn write_equine(m: &Mob, map: &mut Compound, id: &str) {
    write_horse_flags(m, map);
    write_owner(m, map);
    if id == "minecraft:horse" {
        let loaded = map.get(&"Variant".into()).and_then(int_value);
        let look = (m.extra.variant, m.extra.variant2);
        let v = crate::mobs::equine::saved_variant(loaded, look.0, look.1);
        map.insert("Variant".into(), Tag::Int(v));
    }
    let llama = crate::mobs::llama::is_llama(m.species());
    if llama {
        crate::mobs::llama::to_nbt(m, map);
    }
    // Only llamas, donkeys and mules carry chests.
    if llama || matches!(id, "minecraft:donkey" | "minecraft:mule") {
        map.insert("ChestedHorse".into(), Tag::Byte(i8::from(m.extra.chested)));
    }
    if m.extra.chested && !m.extra.items.is_empty() {
        map.insert("Items".into(), crate::save::encode_items(&m.extra.items));
    } else {
        map.remove(&"Items".into());
    }
    write_equine_attributes(m, map);
}

fn write_equine_attributes(m: &Mob, map: &mut Compound) {
    // The `equipment` compound is written below, for every mob.
    // AttributeMap.pack writes the instances that exist: the ones the
    // entity was loaded with. When the tag had no attributes list,
    // instances are not synthesized (SummonCommand without finalizeSpawn
    // saves attributes: []).
    if let Some(Tag::List(list)) = map.get_mut(&"attributes".into()) {
        let modelled = [
            ("minecraft:max_health", f64::from(m.attrs.max_health)),
            ("minecraft:movement_speed", m.attrs.speed),
            ("minecraft:jump_strength", m.extra.vector[0]),
        ];
        for a in list {
            let id = text(a.get("id"));
            let value = modelled.iter().find(|(m, _)| Some(*m) == id.as_deref());
            if let (Tag::Compound(c), Some((_, v))) = (a, value) {
                c.insert("base".into(), Tag::Double(v.to_bits()));
            }
        }
    }
}

pub(super) fn read_equine(m: &mut Mob, tag: &Tag, load: &mob_load::Load<'_>) {
    if crate::mobs::equine::is_equine(m.species()) {
        m.extra.tame = flag(tag, "Tame");
        // AbstractHorse.readAdditionalSaveData: the saved Int as is, camels included.
        m.extra.equine_temper = tag.get("Temper").and_then(int_value).unwrap_or(0);
        m.extra.bred = flag(tag, "Bred");
        // `setEating(getBooleanOr("EatingHaystack", false))`, every equine.
        m.extra.flag = flag(tag, "EatingHaystack");
        m.extra.owner = crate::save::owner_uuid_from_tag(tag.get("Owner"));
        let v = number(tag.get("Variant")).unwrap_or(0) as i32;
        (m.extra.variant, m.extra.variant2) = crate::mobs::equine::horse_look(v);
        if crate::mobs::llama::is_llama(m.species()) {
            crate::mobs::llama::from_nbt(m, tag);
        }
        m.extra.chested = flag(tag, "ChestedHorse");
        if m.extra.chested {
            m.extra.items = crate::save::decode_items(tag.get("Items"), 15);
        }
        read_jump_strength(m, tag, load);
    }
}

fn read_jump_strength(m: &mut Mob, tag: &Tag, load: &mob_load::Load<'_>) {
    let mut loaded_jump_strength = false;
    if let Some(Tag::List(attrs)) = tag.get("attributes") {
        for a in attrs {
            let (Some(id), Some(v)) = (text(a.get("id")), float(a.get("base"))) else {
                continue;
            };
            if id == "minecraft:jump_strength" {
                let v = load.base(m, &id, v);
                crate::mobs::equine::set_jump_strength(m, v);
                loaded_jump_strength = true;
            }
        }
    }
    if !loaded_jump_strength && m.extra.vector[0] <= 0.0 {
        m.extra.vector[0] = if crate::mobs::equine::is_chested(m.species()) {
            0.5
        } else {
            0.7
        };
    }
}

fn write_camel(m: &Mob, map: &mut Compound) {
    // AbstractHorse.addAdditionalSaveData, including Camel.isTamed.
    write_horse_flags(m, map);
    // LastPoseTick: the pose change time, negative while sitting. The
    // game time is not known here; the world's save overwrites it
    // with the real one (`camel::synced_pose_tick`).
    map.insert(
        "LastPoseTick".into(),
        Tag::Long(crate::mobs::camel::synced_pose_tick(m, 0)),
    );
}

pub(super) fn read_camel(m: &mut Mob, tag: &Tag) {
    if crate::mobs::camel::is_camel(m.species()) {
        // The tick is a game time: `camel::finish_load` puts it on the mob's
        // clock once the world's time is known.
        let tick = match tag.get("LastPoseTick") {
            Some(Tag::Long(v)) => *v,
            _ => 0,
        };
        crate::mobs::camel::reset_pose_to_full_stand(m);
        m.extra.pose_change_tick = tick;
        m.extra.camel_sitting = tick < 0;
        // Camels are always tame (`Camel.register` in Horizon).
        m.extra.tame = true;
    }
}
