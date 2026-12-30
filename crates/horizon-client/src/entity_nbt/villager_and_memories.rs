use super::*;
/// `AbstractVillager` "Offers" (`MerchantOffers.CODEC`): written only when
/// the offers are made (not null); a null offers leaves no key, so the
/// offers a loaded villager carried are not resurrected after its
/// profession changed them away (`Villager.setVillagerData`).
pub(super) fn put_offers(map: &mut Compound, m: &Mob) {
    match m.extra.trade.as_ref().filter(|t| !t.unset) {
        Some(t) => {
            map.insert("Offers".into(), offers_to_nbt(&t.offers));
        }
        None => {
            map.remove(&"Offers".into());
        }
    }
}
/// `ItemCost.CODEC`: id, count (always written) and the exact components.
pub(super) fn item_cost_to_nbt(stack: &crate::items::ItemStack) -> Tag {
    let mut tag = item_to_nbt(stack);
    if let Tag::Compound(c) = &mut tag
        && !c.contains_key(&"count".into())
    {
        c.insert("count".into(), Tag::Int(stack.count as i32));
    }
    tag
}
/// `MerchantOffers.CODEC`: `{Recipes: [...]}`, each offer without the
/// fields at their defaults.
pub fn offers_to_nbt(offers: &[crate::merchant::MerchantOffer]) -> Tag {
    let recipes = offers
        .iter()
        .map(|o| {
            let mut entries = vec![
                ("buy", item_cost_to_nbt(&o.base_cost_a.stack)),
                ("sell", item_to_nbt(&o.result)),
            ];
            // `MerchantOffer.CODEC` omits fields at their defaults.
            if o.uses != 0 {
                entries.push(("uses", Tag::Int(o.uses)));
            }
            if o.max_uses != 4 {
                entries.push(("maxUses", Tag::Int(o.max_uses)));
            }
            if o.price_multiplier != 0.0 {
                entries.push(("priceMultiplier", Tag::Float(o.price_multiplier.to_bits())));
            }
            if o.xp != 1 {
                entries.push(("xp", Tag::Int(o.xp)));
            }
            if !o.reward_exp {
                entries.push(("rewardExp", Tag::Byte(0)));
            }
            if o.special_price_diff != 0 {
                entries.push(("specialPrice", Tag::Int(o.special_price_diff)));
            }
            if o.demand != 0 {
                entries.push(("demand", Tag::Int(o.demand)));
            }
            if let Some(b) = &o.cost_b {
                entries.push(("buyB", item_cost_to_nbt(&b.stack)));
            }
            Tag::compound(entries)
        })
        .collect::<Vec<_>>();
    // An empty list is the field's default: left out.
    if recipes.is_empty() {
        return Tag::Compound(Compound::new());
    }
    Tag::compound([("Recipes", Tag::List(recipes))])
}
/// The offers of a `MerchantOffers.CODEC` tag, or `None` for null offers.
/// `MerchantOffers.CODEC` is a list codec of record codecs inside an
/// `optionalFieldOf("Recipes", [])`: DFU's list decoder always partials the
/// recipes that decoded, so one recipe without its required `buy`/`sell`
/// is dropped and the surviving recipes (possibly none) are the offers —
/// a present list never reads as null. An absent or non-list `Recipes` is
/// the field's default empty list (the lenient optional replaces the
/// decode error); only a non-compound offers tag reads as absent (null
/// offers). The other fields are lenient
/// optionals in vanilla and keep their defaults when unreadable or absent,
/// `buyB` included.
pub fn offers_from_nbt(tag: &Tag) -> Option<Vec<crate::merchant::MerchantOffer>> {
    use crate::merchant::{ItemCost, MerchantOffer};
    if !matches!(tag, Tag::Compound(_)) {
        return None;
    }
    let Some(recipes) = tag.get("Recipes") else {
        return Some(Vec::new());
    };
    let Tag::List(recipes) = recipes else {
        return Some(Vec::new());
    };
    Some(
        recipes
            .iter()
            .filter_map(|r| {
                let cost = |key| {
                    r.get(key)
                        .and_then(item_from_nbt)
                        .map(|stack| ItemCost { stack })
                };
                Some(MerchantOffer {
                    base_cost_a: cost("buy")?,
                    cost_b: cost("buyB"),
                    result: r.get("sell").and_then(item_from_nbt)?,
                    uses: number(r.get("uses")).unwrap_or(0) as i32,
                    max_uses: number(r.get("maxUses")).unwrap_or(4) as i32,
                    reward_exp: number(r.get("rewardExp")).unwrap_or(1) != 0,
                    special_price_diff: number(r.get("specialPrice")).unwrap_or(0) as i32,
                    demand: number(r.get("demand")).unwrap_or(0) as i32,
                    price_multiplier: float(r.get("priceMultiplier")).unwrap_or(0.0) as f32,
                    xp: number(r.get("xp")).unwrap_or(1) as i32,
                })
            })
            .collect(),
    )
}
/// The villager brain's `job_site`, `home` and `meeting_point` memories.
pub(super) fn put_memories(map: &mut Compound, m: &Mob) {
    let mut memories: Vec<(&str, Tag)> = [
        ("minecraft:job_site", m.extra.home),
        ("minecraft:home", m.extra.bed),
        ("minecraft:meeting_point", m.extra.meeting),
    ]
    .into_iter()
    .filter_map(|(key, p)| {
        // `GlobalPos.CODEC`: the dimension the memory was loaded with.
        let pos = Tag::compound([
            (
                "dimension",
                string(crate::mobs::villager::memory_dimension(m, key)),
            ),
            ("pos", Tag::IntArray(p?.to_vec())),
        ]);
        Some((key, Tag::compound([("value", pos)])))
    })
    .collect();
    crate::mobs::villager::write_memories(m, &mut memories);
    map.insert(
        "Brain".into(),
        Tag::compound([("memories", Tag::compound(memories))]),
    );
}
pub(super) fn read_villager(m: &mut Mob, tag: &Tag) {
    use crate::merchant::Trader;
    // `VillagerData.CODEC` is a record codec: a tag that does not decode is
    // reported and read as absent, leaving the constructor's data (and, for
    // a zombie villager, its drawn profession) in place.
    if let Some(data) = tag.get("VillagerData")
        && let Some(decoded) = crate::mobs::villager::professions::save::decode_villager_data(data)
    {
        crate::mobs::villager::professions::save::apply_villager_data(m, &decoded);
    }
    // `GlobalPos.CODEC` memories: the dimension rides with the position.
    let memory_keys = [
        "minecraft:job_site",
        "minecraft:home",
        "minecraft:meeting_point",
    ];
    let mut positions: [Option<[i32; 3]>; 3] = [None; 3];
    let mut dimensions: [Option<&'static str>; 3] = [None; 3];
    for (i, key) in memory_keys.iter().enumerate() {
        let value = tag
            .get("Brain")
            .and_then(|b| b.get("memories"))
            .and_then(|b| b.get(key))
            .and_then(|j| j.get("value"));
        positions[i] = value.and_then(|v| match v.get("pos") {
            Some(Tag::IntArray(a)) if a.len() == 3 => Some([a[0], a[1], a[2]]),
            _ => None,
        });
        if let Some(Tag::String(dimension)) = value.and_then(|v| v.get("dimension")) {
            dimensions[i] = Some(crate::mobs::allay::dimension_id(
                &dimension.to_string_lossy(),
            ));
        }
    }
    [m.extra.home, m.extra.bed, m.extra.meeting] = positions;
    for (i, key) in memory_keys.iter().enumerate() {
        if let Some(dimension) = dimensions[i] {
            crate::mobs::villager::set_memory_dimension(m, key, dimension);
        }
    }
    if m.species() == crate::mobs::Species::Villager {
        crate::mobs::villager::read_nbt(m, tag);
    }
    if m.species() == crate::mobs::Species::WanderingTrader {
        // WanderingTrader.readAdditionalSaveData: both default to idle,
        // and a trader's age is clamped to an adult on load.
        m.extra.age = m.extra.age.max(0);
        m.extra.ints[5] = number(tag.get("DespawnDelay")).unwrap_or(0) as i32;
        m.extra.point = match tag.get("wander_target") {
            Some(Tag::IntArray(a)) if a.len() == 3 => {
                Some([f64::from(a[0]), f64::from(a[1]), f64::from(a[2])])
            }
            _ => None,
        };
    }
    // `AbstractVillager.readAdditionalSaveData` reads the offers (null when
    // the field is absent or does not decode), and `Villager` reads `Xp`,
    // `LastRestock` and `RestocksToday` unconditionally: a save carrying
    // only `RestocksToday` still counts its restocks for the day.
    let offers = tag.get("Offers").and_then(offers_from_nbt);
    let xp = number(tag.get("Xp")).unwrap_or(0) as i32;
    if offers.is_none()
        && tag.get("Offers").is_none()
        && xp == 0
        && tag.get("LastRestock").is_none()
        && tag.get("RestocksToday").is_none()
    {
        return;
    }
    m.extra.trade = Some(Box::new(Trader {
        unset: offers.is_none(),
        xp,
        offers: offers.unwrap_or_default(),
        last_restock: number(tag.get("LastRestock")).unwrap_or(0),
        restocks_today: number(tag.get("RestocksToday")).unwrap_or(0) as i32,
        check_day: 0,
    }));
}

/// `Brain`'s measured Warden Unit memories, using actual existing slots.
pub(super) fn write_warden_owned_memories(m: &Mob, map: &mut Compound) {
    let brain = map
        .entry("Brain".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    let Tag::Compound(brain) = brain else { return };
    let memories = brain
        .entry("memories".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    let Tag::Compound(memories) = memories else {
        return;
    };
    let mem = m.extra.warden.as_ref().map(|st| &st.brain.mem);
    for (key, slot) in [
        ("minecraft:is_emerging", mem.map(|mem| &mem.is_emerging)),
        ("minecraft:dig_cooldown", mem.map(|mem| &mem.dig_cooldown)),
        (
            "minecraft:sonic_boom_cooldown",
            mem.map(|mem| &mem.sonic_boom_cooldown),
        ),
    ] {
        if let Some(slot) = slot.filter(|slot| slot.present()) {
            let mut entry = Tag::compound([("value", Tag::Compound(Compound::new()))]);
            if slot.ttl() != i64::MAX {
                put(&mut entry, "ttl", Tag::Long(slot.ttl()));
            }
            memories.insert(key.into(), entry);
        } else {
            memories.remove(&key.into());
        }
    }
}
/// `Brain` / `ExpirableValue`: admitted Unit values with absent or Long TTL.
pub(super) fn restore_warden_owned_memories(m: &mut Mob, tag: &Tag) {
    let memories = tag.get("Brain").and_then(|brain| brain.get("memories"));
    let Some(st) = m.extra.warden.as_mut() else {
        return;
    };
    for (key, slot) in [
        ("minecraft:is_emerging", &mut st.brain.mem.is_emerging),
        ("minecraft:dig_cooldown", &mut st.brain.mem.dig_cooldown),
        (
            "minecraft:sonic_boom_cooldown",
            &mut st.brain.mem.sonic_boom_cooldown,
        ),
    ] {
        let Some(entry) = memories.and_then(|memories| memories.get(key)) else {
            // Fresh Java read/load: absent entries do not retain finalize's slot.
            slot.clear();
            continue;
        };
        if !matches!(entry.get("value"), Some(Tag::Compound(value)) if value.is_empty()) {
            continue; // Unmeasured malformed shapes retain existing initialization.
        }
        match entry.get("ttl") {
            None => slot.set(()),
            Some(Tag::Long(ttl)) => slot.set_ttl((), *ttl),
            _ => {} // No new numeric/malformed TTL policy.
        }
    }
}

pub(super) fn write_axolotl_memories(m: &Mob, map: &mut Compound) {
    let brain = map
        .entry("Brain".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(brain, Tag::Compound(_)) {
        *brain = Tag::Compound(Compound::new());
    }
    let Tag::Compound(brain) = brain else { return };
    let memories = brain
        .entry("memories".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(memories, Tag::Compound(_)) {
        *memories = Tag::Compound(Compound::new());
    }
    let Tag::Compound(memories) = memories else {
        return;
    };
    let mm = m.extra.animal_brain.as_deref().map(|b| &b.mem);
    let hunting = mm.and_then(|mem| {
        let slot = &mem.hunting_cooldown;
        slot.value().map(|value| {
            let mut entry = Tag::compound([("value", Tag::Byte(i8::from(value)))]);
            if slot.ttl() != i64::MAX {
                put(&mut entry, "ttl", Tag::Long(slot.ttl()));
            }
            entry
        })
    });
    // ExpirableValue.codec: integer value and optional finite long TTL.
    let integer_memory = |slot: &crate::mobs::animal_brain::Slot<i32>| {
        slot.value().map(|v| {
            let mut entry = Tag::compound([("value", Tag::Int(v))]);
            if slot.ttl() != i64::MAX {
                put(&mut entry, "ttl", Tag::Long(slot.ttl()));
            }
            entry
        })
    };
    let play_dead = mm.and_then(|m| integer_memory(&m.play_dead_ticks));
    let temptation = mm.and_then(|m| integer_memory(&m.temptation_cooldown_ticks));
    for (key, value) in [
        ("minecraft:has_hunting_cooldown", hunting),
        ("minecraft:play_dead_ticks", play_dead),
        ("minecraft:temptation_cooldown_ticks", temptation),
    ] {
        if let Some(value) = value {
            memories.insert(key.into(), value);
        } else {
            memories.remove(&key.into());
        }
    }
}
/// Saved variants and fish/axolotl bucket flags. Missing variants use a
/// medium salmon or index 0; a missing bucket flag is false.
pub(super) fn read_variant(m: &mut Mob, tag: &Tag) {
    use crate::mobs::Species as S;
    // AbstractFish/Axolotl: false when absent. Tadpole.setFromBucket ignores the input.
    if matches!(
        m.species(),
        S::Cod | S::Salmon | S::Pufferfish | S::TropicalFish | S::Axolotl
    ) {
        m.extra.from_bucket = flag(tag, "FromBucket");
    }
    let int = |key| number(tag.get(key)).unwrap_or(0) as i32;
    match m.species() {
        S::Parrot => m.extra.variant = int("Variant").clamp(0, 4) as u8, // CLAMP
        S::Axolotl => m.extra.variant = ((int("Variant") as u32).min(5) % 5) as u8, // ZERO: lucy
        // Rabbit.Variant.LEGACY_CODEC: an unknown id is brown.
        S::Rabbit => {
            let variant = match int("RabbitType") {
                v @ (0..=5 | 99) => v as u8,
                _ => 0,
            };
            crate::mobs::rabbit::set_variant(m, variant);
        }
        S::Salmon => {
            m.extra.variant = text(tag.get("type"))
                .and_then(|t| SALMON_SIZES.iter().position(|v| *v == t))
                .unwrap_or(1) as u8;
        }
        S::TropicalFish => {
            let packed = int("Variant");
            let (size, index) = (packed & 0xFF, (packed >> 8) & 0xFF);
            // TropicalFish.Pattern.byId: an unknown id is a kob.
            m.extra.variant = if size <= 1 && index < 6 {
                (size * 6 + index) as u8
            } else {
                0
            };
            // TropicalFish.getBaseColor/getPatternColor use DyeColor.byId:
            // read the full byte, then default invalid color ids to white.
            let color = |shift| match (packed >> shift) & 0xFF {
                value @ 0..=15 => value as u8,
                _ => 0,
            };
            m.extra.variant2 = color(16);
            m.extra.variant3 = color(24);
        }
        _ => {}
    }
}
pub(super) fn restore_axolotl_memories(m: &mut Mob, tag: &Tag) {
    let memories = tag.get("Brain").and_then(|b| b.get("memories"));
    // Initialize/clear the slot without applying the runtime setter's positive-TTL rule to saved data.
    crate::mobs::animal_brain::set_hunting_cooldown(m, 0);
    if let Some(b) = m.extra.animal_brain.as_mut() {
        if let Some(entry) = memories.and_then(|v| v.get("minecraft:has_hunting_cooldown"))
            && let Some(value) = float(entry.get("value"))
        {
            // NbtOps boolean numbers use doubleValue()!=0; ExpirableValue's optional TTL is lenient.
            let ttl = number(entry.get("ttl")).unwrap_or(i64::MAX);
            b.mem.hunting_cooldown.set_ttl(value != 0.0, ttl);
        }
        for (key, slot) in [
            ("minecraft:play_dead_ticks", &mut b.mem.play_dead_ticks),
            (
                "minecraft:temptation_cooldown_ticks",
                &mut b.mem.temptation_cooldown_ticks,
            ),
        ] {
            if let Some(entry) = memories.and_then(|b| b.get(key))
                && let Some(value) = number(entry.get("value"))
            {
                // ExpirableValue.codec's lenient optional TTL defaults to permanent.
                slot.set_ttl(value as i32, number(entry.get("ttl")).unwrap_or(i64::MAX));
            }
        }
    }
}
