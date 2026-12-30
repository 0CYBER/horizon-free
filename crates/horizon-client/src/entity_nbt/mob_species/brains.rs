use super::*;

pub(super) fn write_inventory(m: &Mob, map: &mut Compound) {
    put_map(
        map,
        "Inventory",
        crate::mobs::villager::carried_nbt(&m.extra.inventory),
    );
}

pub(super) fn read_inventory(m: &mut Mob, tag: &Tag) {
    // InventoryCarrier.readInventoryFromTag, using the existing occupied-stack model.
    let carrier_slots = match m.species() {
        S::Pillager => 5,
        S::WanderingTrader => 8,
        _ => 0,
    };
    if carrier_slots != 0
        && let Some(Tag::List(items)) = tag.get("Inventory")
    {
        m.extra.inventory = items
            .iter()
            .filter_map(crate::save::item_from_nbt)
            .take(carrier_slots)
            .collect();
    }
}

pub(super) fn write_piglin(m: &Mob, map: &mut Compound, id: &str) {
    if id == "minecraft:piglin_brute" {
        map.remove(&"CannotHunt".into());
    } else if id == "minecraft:piglin" {
        let hunt = m.extra.piglin.cannot_hunt as i8;
        map.insert("CannotHunt".into(), Tag::Byte(hunt));
    }
    map.insert(
        "IsImmuneToZombification".into(),
        Tag::Byte(i8::from(m.extra.flag2)),
    );
    map.insert("TimeInOverworld".into(), Tag::Int(m.extra.counter2));
    if id == "minecraft:hoglin" {
        map.insert(
            "CannotBeHunted".into(),
            Tag::Byte(m.extra.cannot_be_hunted as i8),
        );
    }
    if id == "minecraft:piglin" {
        crate::mobs::piglin::write_brain(m, map);
        write_inventory(m, map);
    }
}

pub(super) fn read_piglin(m: &mut Mob, tag: &Tag) {
    if matches!(m.species(), S::Piglin | S::PiglinBrute | S::Hoglin) {
        if tag.get("Brain").is_some() {
            crate::mobs::piglin::delay_sensors(m);
        }
        m.extra.flag2 = flag(tag, "IsImmuneToZombification");
        m.extra.counter2 = number(tag.get("TimeInOverworld")).unwrap_or(0) as i32;
        if m.species() == S::Piglin {
            crate::mobs::piglin::read_brain(m, tag);
        }
        if m.species() == S::Hoglin {
            m.extra.cannot_be_hunted = flag(tag, "CannotBeHunted");
        }
        if m.species() == S::Piglin
            && let Some(Tag::List(items)) = tag.get("Inventory")
        {
            // InventoryCarrier.readInventoryFromTag -> SimpleContainer
            // .fromItemList (eight slots), without the world's prototypes here;
            // `Mob::clean_saved_stacks` reads it again.
            m.extra.inventory =
                crate::mobs::villager::load_container(m, items, 8, &Default::default());
        }
    }
}

pub(super) fn write_zombie_villager(m: &Mob, map: &mut Compound) {
    map.insert("VillagerData".into(), villager_data(m));
    let xp = m.extra.trade.as_deref().map_or(0, |t| t.xp);
    map.insert("Xp".into(), Tag::Int(xp));
    put_offers(map, m);
    crate::mobs::zombie_villager::write_nbt(m, map);
    // Converts neither in water nor when freezing: neither tracker is saved.
    remove_zombie_tracker_tags(map);
}

pub(super) fn write_villager(m: &Mob, map: &mut Compound) {
    map.insert("VillagerData".into(), villager_data(m));
    let finalized = crate::mobs::villager::ext(m).is_some_and(|e| e.data_finalized);
    map.insert(
        "VillagerDataFinalized".into(),
        Tag::Byte(i8::from(finalized)),
    );
    let default_trade;
    let t = if let Some(trade) = m.extra.trade.as_deref() {
        trade
    } else {
        default_trade = Default::default();
        &default_trade
    };
    map.insert("Xp".into(), Tag::Int(t.xp));
    map.insert("LastRestock".into(), Tag::Long(t.last_restock));
    map.insert("RestocksToday".into(), Tag::Int(t.restocks_today));
    put_offers(map, m);
    put_memories(map, m);
    crate::mobs::villager::write_nbt(m, map);
}

pub(super) fn write_trader(m: &Mob, map: &mut Compound) {
    put_offers(map, m);
    // WanderingTrader.addAdditionalSaveData: the visit's countdown and
    // the place it is walking to, a BlockPos codec (an int array).
    map.insert("DespawnDelay".into(), Tag::Int(m.extra.ints[5]));
    if let Some(p) = m.extra.point {
        // The trader keeps its target as a position; the tag is a
        // BlockPos, so only the block it is in is saved.
        map.insert(
            "wander_target".into(),
            Tag::IntArray(vec![
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            ]),
        );
    } else {
        // `storeNullable`: no target, no key.
        map.remove(&"wander_target".into());
    }
}

pub(super) fn read_trader(m: &mut Mob, tag: &Tag) {
    if matches!(m.species(), S::Villager | S::WanderingTrader) {
        read_villager(m, tag);
    }
    if m.species() == S::ZombieVillager {
        read_villager(m, tag);
        let xp = number(tag.get("Xp")).unwrap_or(0) as i32;
        if xp != 0 {
            m.extra.trade.get_or_insert_default().xp = xp;
        }
        crate::mobs::zombie_villager::read_nbt(m, tag);
    }
}

pub(super) fn write_allay(m: &Mob, map: &mut Compound) {
    // InventoryCarrier: the fetched stack; the liked player memory.
    let inv = crate::mobs::allay::inventory(m)
        .map(item_to_nbt)
        .into_iter()
        .collect();
    map.insert("Inventory".into(), Tag::List(inv));
    if let Some(st) = &m.extra.allay {
        map.insert("listener".into(), st.vibration.to_nbt());
    }
    map.insert(
        "DuplicationCooldown".into(),
        Tag::Long(i64::from(m.extra.egg_time)),
    );
    write_allay_memories(m, map);
}

fn write_allay_memories(m: &Mob, map: &mut Compound) {
    let mut memories: Vec<(&str, Tag)> = Vec::new();
    if m.extra.tame {
        // `MemorySlot.visit`: the time to live only when it can expire.
        let mut liked = vec![(
            "value",
            Tag::IntArray(m.extra.owner.unwrap_or([0, 0, 0, 1]).to_vec()),
        )];
        if let Some(ttl) = m.extra.allay.as_ref().and_then(|st| st.liked_player_ttl) {
            liked.push(("ttl", Tag::Long(ttl)));
        }
        memories.push(("minecraft:liked_player", Tag::compound(liked)));
    }
    // GlobalPos.CODEC, and the cooldown while it runs.
    if let Some(liked) = m.extra.allay.as_ref().and_then(|st| st.noteblock) {
        memories.push((
            "minecraft:liked_noteblock",
            Tag::compound([(
                "value",
                Tag::compound([
                    ("dimension", string(liked.dimension)),
                    ("pos", Tag::IntArray(liked.pos.to_vec())),
                ]),
            )]),
        ));
    }
    if m.extra.ints[2] > 0 {
        memories.push((
            "minecraft:liked_noteblock_cooldown_ticks",
            Tag::compound([("value", Tag::Int(m.extra.ints[2]))]),
        ));
    }
    // ITEM_PICKUP_COOLDOWN_TICKS (`Codec.INT`), which a throw sets to 60,
    // while the memory is there (its value 0 included).
    if let Some(ticks) = crate::mobs::allay::pickup_cooldown(m) {
        memories.push((
            "minecraft:item_pickup_cooldown_ticks",
            Tag::compound([("value", Tag::Int(ticks))]),
        ));
    }
    // Always written, so a forgotten note block does not come back
    // from the compound the allay was loaded with.
    map.insert(
        "Brain".into(),
        Tag::compound([("memories", Tag::compound(memories))]),
    );
}

pub(super) fn read_allay(m: &mut Mob, tag: &Tag) {
    if let Some(Tag::List(inv)) = tag.get("Inventory") {
        for stack in inv.iter().filter_map(item_from_nbt) {
            let max = m.kind.inventory_stack_limit(&stack);
            if let Some(st) = m.extra.allay.as_mut() {
                st.add(stack, max);
            }
        }
    }
    m.extra.egg_time = number(tag.get("DuplicationCooldown")).unwrap_or(0) as i32;
    if let (Some(st), Some(listener)) = (m.extra.allay.as_mut(), tag.get("listener")) {
        st.vibration = crate::sculk::Data::from_nbt(listener);
    }
    read_allay_memories(m, tag);
}

fn read_allay_memories(m: &mut Mob, tag: &Tag) {
    let memories = tag.get("Brain").and_then(|b| b.get("memories"));
    let liked = memories.and_then(|b| b.get("minecraft:liked_player"));
    m.extra.tame = liked.is_some();
    m.extra.owner = liked
        .and_then(|l| l.get("value"))
        .and_then(|v| crate::save::uuid_from_tag(Some(v)));
    // `Brain.readAdditionalSaveData`: a memory saved with a time to live
    // (`Codec.LONG`, read from any integer tag). `Long.MAX_VALUE` is
    // `MemorySlot.NEVER_EXPIRE`: that memory never expires.
    if let Some(st) = m.extra.allay.as_mut() {
        st.liked_player_ttl = liked
            .and_then(|l| match l.get("ttl")? {
                Tag::Byte(v) => Some(i64::from(*v)),
                Tag::Short(v) => Some(i64::from(*v)),
                Tag::Int(v) => Some(i64::from(*v)),
                Tag::Long(v) => Some(*v),
                _ => None,
            })
            .filter(|&ttl| ttl != i64::MAX);
    }
    let memory = |key: &str| {
        memories
            .and_then(|b| b.get(key))
            .and_then(|l| l.get("value"))
    };
    m.extra.ints[2] =
        number(memory("minecraft:liked_noteblock_cooldown_ticks")).unwrap_or(0) as i32;
    let pickup = number(memory("minecraft:item_pickup_cooldown_ticks")).map(|t| t as i32);
    crate::mobs::allay::set_pickup_cooldown(m, pickup);
    if let Some(st) = m.extra.allay.as_mut()
        && let Some(noteblock) = memory("minecraft:liked_noteblock")
        && let Some(Tag::IntArray(p)) = noteblock.get("pos")
        && p.len() == 3
    {
        st.noteblock = Some(crate::mobs::allay::GlobalPos {
            dimension: crate::mobs::allay::dimension_id(
                &text(noteblock.get("dimension")).unwrap_or_default(),
            ),
            pos: [p[0], p[1], p[2]],
        });
    }
}

pub(super) fn write_warden(
    m: &Mob,
    map: &mut Compound,
    uuid_of: &mut impl FnMut(u32) -> Option<[i32; 4]>,
) {
    // `Warden.addAdditionalSaveData`: the anger - one `{uuid, anger}` pair
    // per suspect - and the vibration listener, and nothing else. A warden
    // is no `NeutralMob`, so there is no `angry_at` or `anger_end_time`: the
    // entity a suspect is is named by its UUID, not by a live id.
    if let Some(st) = &m.extra.warden {
        map.insert("listener".into(), st.vibration.to_nbt());
        map.insert("anger".into(), warden_anger_to_nbt(&st.anger, uuid_of));
    }
    write_warden_owned_memories(m, map);
}

pub(super) fn read_warden(m: &mut Mob, tag: &Tag) {
    // The brain starts afresh: a minute before it digs back down.
    crate::mobs::warden::finalize(m, false, &mut Vec::new());
    if let Some(st) = m.extra.warden.as_mut() {
        if let Some(listener) = tag.get("listener") {
            st.vibration = crate::sculk::Data::from_nbt(listener);
        }
        // `Warden.readAdditionalSaveData`: the anger comes back as the list
        // of UUIDs it was saved as. Every suspect starts in the UUID map and
        // the anger ticks move the loaded ones into the live one, since a
        // suspect may be loaded long after the warden.
        if let Some(anger) = tag.get("anger") {
            st.anger =
                crate::mobs::warden::AngerManagement::from_saved(warden_anger_from_nbt(anger));
        }
    }
    restore_warden_owned_memories(m, tag);
}
