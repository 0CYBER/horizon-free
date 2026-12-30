use super::*;
use crate::mobs::Species as S;

pub(super) fn write_base(m: &Mob, tag: &mut Tag) {
    for (key, value) in [
        (
            "Fire",
            Tag::Short(m.fire_ticks.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16),
        ),
        ("Air", Tag::Short(m.air as i16)),
        ("AbsorptionAmount", Tag::Float(m.absorption.to_bits())),
        // Mob.addAdditionalSaveData writes the current virtual getter, not raw input.
        ("CanPickUpLoot", Tag::Byte(i8::from(m.can_pick_up_loot()))),
        ("PersistenceRequired", Tag::Byte(i8::from(m.persistent))),
    ] {
        put_tag(tag, key, value);
    }
    mob_death::write(m, tag);
    ai_pause::write_ai_paused(m.ai.ai_paused, tag);
    write_home(m, tag);
    // AbstractFish/Axolotl.addAdditionalSaveData always write the flag.
    // Tadpole.fromBucket is always true, and its setter ignores loaded input.
    let from_bucket = match m.species() {
        S::Tadpole => Some(true),
        S::Cod | S::Salmon | S::Pufferfish | S::TropicalFish | S::Axolotl => {
            Some(m.extra.from_bucket)
        }
        _ => None,
    };
    if let Some(value) = from_bucket {
        put_tag(tag, "FromBucket", Tag::Byte(i8::from(value)));
    }
    // Mob.addAdditionalSaveData: the death loot table, and its seed when set.
    if let Some(table) = &m.extra.death_loot_table {
        put_tag(tag, "DeathLootTable", string(table));
    }
    if m.extra.death_table_seed != 0 {
        put_tag(
            tag,
            "DeathLootTableSeed",
            Tag::Long(m.extra.death_table_seed),
        );
    }
}

fn write_home(m: &Mob, tag: &mut Tag) {
    // Mob.addAdditionalSaveData: hasHome means radius != -1, including -2.
    // Species writers below retain their own home_pos override.
    let Tag::Compound(map) = tag else {
        unreachable!()
    };
    if let Some((pos, radius)) = m.ai.home.filter(|(_, radius)| *radius != -1) {
        put_map(map, "home_radius", Tag::Int(radius));
        put_map(map, "home_pos", Tag::IntArray(pos.to_vec()));
    } else {
        remove_map(map, "home_radius");
        remove_map(map, "home_pos");
    }
}

pub(super) fn read_damage_and_loot(m: &mut Mob, tag: &Tag) {
    mob_death::read(m, tag);
    m.ai.ai_paused = ai_pause::read(tag);
    // `LivingEntity.readAdditionalSaveData`: the grace time
    // (`getIntOr(…, 0)`) and the impact point (`read(…).orElse(null)`), as
    // `save::saved_impulse` reads them for a player.
    let impulse = crate::save::saved_impulse(Some(tag));
    m.impulse_grace_time = impulse.reset_grace_time;
    m.impulse_impact_pos = impulse.impact_position;
    // Mob.readAdditionalSaveData overrides what the constructor set (copper
    // golems and elder guardians start persistent).
    m.persistent = flag(tag, "PersistenceRequired");
    m.extra.death_loot_table = text(tag.get("DeathLootTable"))
        .and_then(|t| horizon_client_core::identifier::normalize_id(&t));
    m.extra.death_table_seed = number(tag.get("DeathLootTableSeed")).unwrap_or(0);
    refs::read_last_hurt_by(m, tag);
}

pub(super) fn write_anger(
    m: &Mob,
    tag: &mut Tag,
    uuid_of: &mut impl FnMut(u32) -> Option<[i32; 4]>,
) {
    // `NeutralMob.addPersistentAngerSaveData`: the anger ends at an
    // absolute game time, and the target is the entity the mob is angry at.
    if persistent_anger(m.species()) {
        put_tag(
            tag,
            "anger_end_time",
            // The absolute value as it is, also zero or one already past.
            Tag::Long(m.extra.anger_end),
        );
        // `angry_at` only while there is an anger target: the UUID of the one
        // the level has (`uuid_of`). A mob target read from the save that is
        // not yet resolved in the world keeps the loaded UUID.
        match m.extra.angry_at_ref {
            Some(uuid) => put_tag(tag, "angry_at", Tag::IntArray(uuid.to_vec())),
            None => match m.extra.angry_at {
                Some(crate::mobs::Who::Mob(0)) => {}
                target => match target.and_then(|who| who_uuid(who, uuid_of)) {
                    Some(uuid) => put_tag(tag, "angry_at", Tag::IntArray(uuid.to_vec())),
                    None => {
                        if let Tag::Compound(map) = tag {
                            remove_map(map, "angry_at");
                        }
                    }
                },
            },
        }
    }
}

pub(super) fn read_anger(m: &mut Mob, tag: &Tag) {
    // `NeutralMob.readPersistentAngerSaveData`: the anger end time and the
    // target come back with the mob. `anger_end_time` by `getLong` wins;
    // absent, the legacy `AngerTime` by `getInt` is ticks remaining, turned
    // into an end time by `setTimeToRemainAngry` once a clock is known (see
    // `neutral_anger::finish_load_anger`); both absent, -1.
    if persistent_anger(m.species()) {
        match number(tag.get("anger_end_time")) {
            Some(end) => {
                m.extra.anger_end = end;
                m.extra.anger_time = None;
            }
            None => match tag.get("AngerTime").and_then(int_value) {
                Some(remaining) => {
                    m.extra.anger_end = -1;
                    m.extra.anger_time = Some(i64::from(remaining));
                }
                None => {
                    m.extra.anger_end = -1;
                    m.extra.anger_time = None;
                }
            },
        }
        // Anger at an entity other than the player is anger at a mob that may
        // not be resolved yet (`EntityReference`): kept as its UUID beside
        // the `Who::Mob(0)` sentinel, and still not `isAngryAtAllPlayers`.
        let angry_at_uuid = uuid_from_tag(tag.get("angry_at"));
        m.extra.angry_at_ref = match angry_at_uuid {
            Some(uuid) if uuid != player_uuid() => Some(uuid),
            _ => None,
        };
        m.extra.angry_at = match angry_at_uuid {
            Some(uuid) if uuid == player_uuid() => Some(crate::mobs::Who::Player),
            Some(_) => Some(crate::mobs::Who::Mob(0)),
            None => None,
        };
    }
}

pub(super) fn write_name(m: &Mob, tag: &mut Tag) {
    // `Entity.saveWithoutId` writes the flag only when set.
    if m.name_visible {
        put_tag(tag, "CustomNameVisible", Tag::Byte(1));
    } else if let Tag::Compound(map) = tag {
        remove_map(map, "CustomNameVisible");
    }
    // A styled name from the save stays unless the name changed.
    if m.custom_name_changed(tag.get("CustomName"))
        && let Some(name) = m.custom_name_tag()
    {
        put_tag(tag, "CustomName", name);
    }
}

pub(super) fn read_name_and_loot_flags(m: &mut Mob, tag: &Tag) {
    // AbstractPiglin.readAdditionalSaveData: getBooleanOr("CanPickUpLoot", true).
    let piglin = matches!(m.species(), S::Piglin | S::PiglinBrute);
    m.extra.pick_up_loot = tag
        .get("CanPickUpLoot")
        .and_then(byte_value)
        .map_or(piglin, |value| value != 0);
    m.custom_name = custom_name(tag);
    m.custom_name_text = tag.get("CustomName").map(name_text);
    m.extra.left_handed = flag(tag, "LeftHanded");
}

pub(super) fn write_living(m: &Mob, map: &mut Compound) {
    for (key, on) in [
        ("NoAI", m.no_ai),
        ("Silent", m.silent),
        ("NoGravity", m.no_gravity),
        ("Glowing", m.glowing),
    ] {
        if on {
            put_map(map, key, Tag::Byte(1));
        } else {
            remove_map(map, key);
        }
    }
    write_effects(m, map);
    put_map(
        map,
        "Invulnerable",
        Tag::Byte(i8::from(m.invulnerable_flag)),
    );
    // Entity.saveWithoutId: `invulnerable_time` — the entity-level window
    // (arismoko/horizon#916), not the hurt cooldown (LivingEntity saves none) — only while
    // it runs.
    if m.invulnerable_time > 0 {
        put_map(map, "invulnerable_time", Tag::Int(m.invulnerable_time));
    } else {
        remove_map(map, "invulnerable_time");
    }
    put_map(map, "LeftHanded", Tag::Byte(i8::from(m.extra.left_handed)));
    // Keys of older formats that structure templates still carry.
    for key in [
        "HandItems",
        "ArmorItems",
        "HandDropChances",
        "ArmorDropChances",
        "Dimension",
        "HurtByTimestamp",
        "Leashed",
    ] {
        remove_map(map, key);
    }
    if m.ticks_frozen > 0 {
        put_map(map, "TicksFrozen", Tag::Int(m.ticks_frozen));
    } else {
        remove_map(map, "TicksFrozen");
    }
    // LivingEntity.addAdditionalSaveData: `putBoolean(FallFlying, isFallFlying())`.
    put_map(map, "FallFlying", Tag::Byte(i8::from(m.extra.fall_flying)));
    for (key, value) in [
        ("AbsorptionAmount", Tag::Float(0)),
        (
            "Brain",
            Tag::compound([("memories", Tag::Compound(Compound::new()))]),
        ),
    ] {
        or_insert_map(map, key, value);
    }
    write_damage(m, map);
}

pub(super) fn read_living_flags(m: &mut Mob, tag: &Tag) {
    m.name_visible = flag(tag, "CustomNameVisible");
    m.no_ai = flag(tag, "NoAI");
    m.no_gravity = flag(tag, "NoGravity");
    m.glowing = flag(tag, "Glowing");
    m.ticks_frozen = number(tag.get("TicksFrozen")).unwrap_or(0) as i32;
    read_effects(m, tag);
    m.silent = flag(tag, "Silent");
    m.invulnerable_flag = flag(tag, "Invulnerable");
    // Entity.load: `getIntOr("invulnerable_time", 0)` — the entity-level
    // window (arismoko/horizon#916); the hurt cooldown never loads.
    m.invulnerable_time = match tag.get("invulnerable_time") {
        Some(Tag::Int(ticks)) => *ticks,
        _ => 0,
    };
}

fn write_effects(m: &Mob, map: &mut Compound) {
    // LivingEntity.addAdditionalSaveData: `active_effects` only when there are
    // any (MobEffectInstance.CODEC), including their modeled weaker instances.
    if m.extra.effects.is_empty() {
        remove_map(map, "active_effects");
    } else {
        put_map(
            map,
            "active_effects",
            Tag::List(effects_nbt(
                &m.extra.effects,
                &m.extra.effect_chains,
                &m.extra.hidden_effects,
                &m.extra.ambient_effects,
            )),
        );
    }
}

fn read_effects(m: &mut Mob, tag: &Tag) {
    // LivingEntity.readAdditionalSaveData: the saved `active_effects`, the last
    // entry of an effect winning.
    if let Some(Tag::List(effects)) = tag.get("active_effects") {
        for e in effects {
            if let Some(stored) = read_stored_effect(
                e,
                &mut m.extra.ambient_effects,
                &mut m.extra.hidden_effects,
                &mut m.extra.effect_chains,
            ) {
                m.load_effect(stored);
            }
        }
        if m.extra
            .effects
            .iter()
            .any(|e| e.id == "minecraft:health_boost")
        {
            crate::mobs::finalize::health_boost_changed(m);
        }
    }
}

fn write_damage(m: &Mob, map: &mut Compound) {
    put_map(
        map,
        "current_impulse_context_reset_grace_time",
        Tag::Int(m.impulse_grace_time),
    );
    // `LivingEntity.addAdditionalSaveData`:
    // `storeNullable(current_explosion_impact_pos, …)` writes no key for a
    // null impact point, so a stale loaded copy goes too.
    match m.impulse_impact_pos {
        Some(pos) => {
            map.insert(
                "current_explosion_impact_pos".into(),
                crate::save::doubles(&[pos.x, pos.y, pos.z]),
            );
        }
        None => {
            map.remove(&"current_explosion_impact_pos".into());
        }
    }
    // `LivingEntity.addAdditionalSaveData`: `lastHurtByPlayer` and its memory
    // time, only while the reference stands; otherwise neither key (a stale
    // loaded copy included). The mob reference beside it is the game layer's
    // save-time projection (`put_last_hurt_by_mob`).
    match m.ai.last_hurt_by_player_ref {
        Some(uuid) => {
            map.insert("last_hurt_by_player".into(), Tag::IntArray(uuid.to_vec()));
            map.insert(
                "last_hurt_by_player_memory_time".into(),
                Tag::Int(m.ai.last_hurt_by_player),
            );
        }
        None => {
            map.remove(&"last_hurt_by_player".into());
            map.remove(&"last_hurt_by_player_memory_time".into());
        }
    }
}

pub(super) fn write_age_and_love(m: &Mob, map: &mut Compound, id: &str) {
    // AgeableMob.addAdditionalSaveData, only if canBeABaby (not a frog or a
    // parrot); a tadpole saves its own age.
    let species = m.species();
    if saves_age(species) {
        put_map(map, "Age", Tag::Int(m.extra.age));
        put_map(map, "AgeLocked", Tag::Byte(i8::from(m.extra.age_locked)));
        if species != S::Tadpole {
            put_map(map, "ForcedAge", Tag::Int(m.extra.forced_age));
        }
    } else if crate::mobs::finalize::ageable(species) {
        // AgeableMob.addAdditionalSaveData writes nothing when canBeABaby is
        // false — the frog, the parrot, the zombie nautilus, the camel husk,
        // the slime and the magma cube: drop the ignored values a raw input
        // compound carried rather than writing them back out.
        for key in ["Age", "ForcedAge", "AgeLocked"] {
            remove_map(map, key);
        }
    }
    // Animal.addAdditionalSaveData: the love ticks left, whatever the save had.
    if is_animal(id) {
        put_map(map, "InLove", Tag::Int(m.extra.in_love));
        // Animal.addAdditionalSaveData: the player who fed it.
        if let Some(cause) = m.extra.love_cause {
            put_map(map, "LoveCause", Tag::IntArray(cause.to_vec()));
        } else {
            remove_map(map, "LoveCause");
        }
    }
}

pub(super) fn read_age_and_love(m: &mut Mob, tag: &Tag) {
    if saves_age(m.species()) {
        let age = tag.get("Age").and_then(int_value).unwrap_or(0);
        crate::mobs::finalize::set_age(m, age, None);
        m.extra.forced_age = tag.get("ForcedAge").and_then(int_value).unwrap_or(0);
        m.extra.age_locked = flag(tag, "AgeLocked");
    }
    // Animal.readAdditionalSaveData: a content mod's living type reads as its
    // template does, as `mob_to_nbt` writes it.
    if is_animal(m.kind.class_id()) {
        m.extra.in_love = tag.get("InLove").and_then(int_value).unwrap_or(0);
        // Animal.readAdditionalSaveData: the player who fed it into love.
        m.extra.love_cause = crate::save::uuid_from_tag(tag.get("LoveCause"));
    }
}

pub(super) fn write_drop_chances(m: &Mob, map: &mut Compound) {
    // Mob.addAdditionalSaveData: the chances that are not the default.
    if let Some(chances) = &m.extra.drop_chances {
        let set: Vec<(&str, Tag)> = crate::mobs::drops::SLOTS
            .iter()
            .zip(chances.iter())
            .filter(|(_, c)| **c != crate::mobs::drops::DEFAULT_DROP_CHANCE)
            .map(|(slot, c)| (*slot, Tag::Float(c.to_bits())))
            .collect();
        if set.is_empty() {
            map.remove(&"drop_chances".into());
        } else {
            map.insert("drop_chances".into(), Tag::compound(set));
        }
    }
}

pub(super) fn read_drop_chances(m: &mut Mob, tag: &Tag) {
    if let Some(Tag::Compound(c)) = tag.get("drop_chances") {
        let mut chances = [crate::mobs::drops::DEFAULT_DROP_CHANCE; 8];
        for (chance, slot) in chances.iter_mut().zip(crate::mobs::drops::SLOTS) {
            if let Some(Tag::Float(v)) = c.get(&slot.into()) {
                *chance = f32::from_bits(*v);
            }
        }
        m.extra.drop_chances = Some(Box::new(chances));
    }
}

pub(super) fn write_equipment(m: &Mob, map: &mut Compound) {
    // LivingEntity equipment: what the mob holds and wears now.
    let mut equipment = m.extra.equipment.clone();
    let head = horizon_items::equipment::HEAD;
    // Held and worn items are saved with their enchantments and trim.
    for slot in horizon_items::equipment::MAINHAND..=head {
        equipment[slot] = crate::mobs::finalize::item_stack(m, slot);
    }
    // The head stack is saved as worn: a plain white banner a raider
    // holds stays plain (a patrol leader wearing one is no captain, and
    // saving must not make it one on reload).
    equipment.store(map);
}

pub(super) fn read_equipment(m: &mut Mob, tag: &Tag) {
    // What it holds (equipment.mainhand / offhand), when saved.
    if let Some(eq) = tag.get("equipment") {
        // The hands, armour, body and saddle: the one `equipment` codec.
        m.extra.equipment = horizon_items::equipment::Equipment::read(eq);
        // Their enchantments and trims.
        // (`gear` slot order: hands, then head to feet.)
        use horizon_items::equipment::{CHEST, FEET, HEAD, LEGS, MAINHAND, OFFHAND};
        for (index, slot) in [MAINHAND, OFFHAND, HEAD, CHEST, LEGS, FEET]
            .into_iter()
            .enumerate()
        {
            if let Some(stack) = m.extra.slot_stack(slot) {
                let levels = stack.enchantments().to_vec();
                let trim = stack.data().and_then(|d| d.trim.clone());
                crate::mobs::gear::set(m, index, levels);
                crate::mobs::gear::set_trim(m, index, trim);
            }
        }
    } else {
        // Registration hands out default weapons (finalizeSpawn does in
        // vanilla); a loaded mob holds only what its file lists.
        m.extra.set_main_hand(None);
    }
}
