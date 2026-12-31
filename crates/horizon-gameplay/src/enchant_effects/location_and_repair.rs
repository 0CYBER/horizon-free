//! Mending, ammo use, Soul Speed, Frost Walker (`replace_disk`), armor stand
//! location effects, burn-from-stepping immunity, and equipment attribute
//! modifiers.

use super::{
    EnchantEffectsHost, PLAYER_SLOTS, PlayerSlot, equipment_modifier_applies,
    refuse_xp_repair_ratio,
};
use horizon_client::{
    enchant::{EffectContext, Enchantments, level_value},
    items::{ItemStack, Items},
    mobs::Who,
    random_source,
};
use horizon_core::{
    position::BlockPos,
    random::{LegacyRandom, RandomSource},
};
use horizon_world::{fluid::FluidKind, loot::LootPlace, registry::BlockStateId};
use serde_json::Value;

/// `ExperienceOrb.repairPlayerItems`: returns the experience left over.
pub fn mending<H: EnchantEffectsHost + ?Sized>(h: &mut H, amount: u32) -> u32 {
    let mut amount = amount;
    let player = h.mending_acting_player();
    loop {
        let slot = {
            let slots = PLAYER_SLOTS.map(|slot| (slot, h.player_slot(slot)));
            pick_mending_slot(
                slots,
                h.world_enchantments(),
                h.world_items(),
                &mut random_source::entity(),
            )
        };
        let Some(slot) = slot else {
            return amount;
        };
        let Some(mut stack) = h.player_slot(slot).clone() else {
            return amount;
        };
        let place = h.hit_place(None);
        let mut random = h.world_random_clone();
        let vanilla_repair = repair_from_xp(
            h.world_enchantments(),
            h.world_items(),
            &stack,
            amount,
            &place,
            &mut random,
        );
        h.set_world_random(random);
        let to_repair_xp = xp_repair(h, player, &stack, amount, vanilla_repair);
        if to_repair_xp == 0 {
            return if vanilla_repair == 0 { 0 } else { amount };
        }
        let (repaired, remaining) = repaired_and_left(amount, stack.damage, to_repair_xp);
        if repaired == 0 {
            return amount;
        }
        let spent = amount.saturating_sub(remaining);
        let item = stack.item.to_string();
        let mut repair = repaired;
        let mut experience = amount;
        if let Some(player) = player {
            h.native_player_item_mend(player, &item, &mut repair, &mut experience);
        }
        stack.damage = stack.damage.saturating_sub(repair);
        *h.player_slot_mut(slot) = Some(stack);
        let left = experience.saturating_sub(spent);
        if repair == 0 && left >= amount {
            return left;
        }
        if left == 0 {
            return 0;
        }
        amount = left;
    }
}

/// The repair Mending gives `stack` for `experience` points: `vanilla`
/// (its `minecraft:repair_with_xp` repair) as the item's parts scale it
/// (`IItemExtension.getXpRepairRatio`), `floor(experience × ratio)` within
/// `0..=i32::MAX`.
pub fn xp_repair<H: EnchantEffectsHost + ?Sized>(
    h: &H,
    player: Option<u128>,
    stack: &ItemStack,
    experience: u32,
    vanilla: u32,
) -> u32 {
    let Some(player) = player else {
        return vanilla;
    };
    if experience == 0
        || !mod_api::__private::item_listens(mod_api::HookId::XpRepairRatio, &stack.item)
    {
        return vanilla;
    }
    let arrived = vanilla as f32 / experience as f32;
    let mut ratio = arrived;
    h.native_xp_repair_ratio(player, stack, experience, &mut ratio);
    if ratio.to_bits() == arrived.to_bits() {
        return vanilla;
    }
    if !ratio.is_finite() {
        refuse_xp_repair_ratio(&stack.item, ratio);
        return vanilla;
    }
    (f64::from(experience) * f64::from(ratio))
        .floor()
        .min(f64::from(i32::MAX)) as u32
}

/// `EnchantmentHelper.processAmmoUse` for the held weapon firing `ammo`.
pub fn process_ammo_use<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    weapon: &ItemStack,
    ammo: &ItemStack,
) -> i32 {
    if !h
        .world_enchantments()
        .has_component(weapon, "minecraft:ammo_use")
    {
        return 1;
    }
    let place = h.hit_place(None);
    let mut random = h.world_random_clone();
    let count = h.world_enchantments().process_ammo_use_at(
        weapon,
        ammo,
        h.world_items(),
        &mut random,
        1,
        Some(&place),
    );
    h.set_world_random(random);
    count
}

/// Soul Speed (`data/minecraft/enchantment/soul_speed.json`), the parts of
/// `Enchantment.runLocationChangedEffects` and `tick` that file uses.
pub fn tick_soul_speed<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    force: bool,
) -> Option<([f64; 3], [f64; 3])> {
    const ID: &str = "minecraft:soul_speed";
    let level = h.armor()[3].as_ref().map_or(0, |s| s.enchantment_level(ID));
    let riding = h.is_riding();
    let creative = h.is_creative();
    let mut world_random = h.world_random_clone();
    let (position, moved, width, tick_effects, was_active, active, equipped, wear) = {
        let player = h.player_mut()?;
        if player.client_side {
            return None;
        }
        let position = player.position;
        let (on_ground, flying) = (player.ground.on_ground, player.flying);
        let moved = position.subtract(player.old_position);
        let (tick, width) = (player.health.tick_count, player.dimensions.width);
        let fx = &mut player.location_effects;
        let on_soul = fx.on_soul_speed_block;
        let block = BlockPos::containing(position);
        let changed_block = fx.block.replace(block) != Some(block);
        let landed = std::mem::take(&mut fx.landed);
        let equipped = std::mem::replace(&mut fx.boots_level, level) != level;
        let was_active = fx.applied_level;
        let mut active = was_active > 0 && !equipped;
        let mut wear = false;
        if level > 0 && (force || changed_block || landed || equipped) {
            let wanted = !riding && !flying && (on_soul || (active && !on_ground));
            active = wanted;
            let roll = world_random.next_float() < 0.04;
            wear = roll && on_ground && on_soul;
        }
        fx.applied_level = if active { level } else { 0 };
        let walking = moved.x * moved.x + moved.z * moved.z >= 1.0e-10;
        let tick_effects = level > 0 && !flying && on_ground && walking && on_soul && tick % 5 == 0;
        (
            position,
            moved,
            width,
            tick_effects,
            was_active,
            active,
            equipped,
            wear,
        )
    };
    h.set_world_random(world_random);
    if was_active > 0 && (!active || equipped) {
        let mods = soul_speed_modifiers(h.world_enchantments(), was_active);
        if let Some(player) = h.player_mut() {
            for (attribute, id, _, op) in mods {
                let _ = player.set_modifier(&attribute, &id, 0.0, &op, false);
            }
        }
    }
    if active && (was_active == 0 || equipped) {
        let mods = soul_speed_modifiers(h.world_enchantments(), level);
        if let Some(player) = h.player_mut() {
            for (attribute, id, amount, op) in mods {
                let _ = player.set_modifier(&attribute, &id, amount, &op, true);
            }
        }
    }
    if wear && !creative {
        wear_boots(h, 1);
    }
    if level == 0 {
        return None;
    }
    let (particle, pitch) = soul_speed_tick(
        [position.x, position.y, position.z],
        [moved.x, moved.y, moved.z],
        width,
        tick_effects,
        false,
        h.world_random_mut(),
        &mut random_source::entity(),
    );
    // Preserve the modifier, boot wear and random draws during vanish.
    if h.is_staff_vanished() {
        return None;
    }
    if let Some(pitch) = pitch {
        h.play_audio(
            "minecraft:particle.soul_escape",
            Some([position.x, position.y, position.z]),
            0.6,
            pitch,
        );
    }
    particle
}

/// `ItemStack.hurtAndBreak` on the worn boots (`change_item_damage`):
/// Unbreaking applies, and they break when worn out.
pub fn wear_boots<H: EnchantEffectsHost + ?Sized>(h: &mut H, amount: u32) {
    h.damage_player_equipment(
        mod_api::EquipmentSlot::Feet,
        amount.min(i32::MAX as u32) as i32,
    );
}

/// `EnchantmentHelper.runLocationChangedEffects` for the player's
/// equipment, run on the server once the player has moved.
pub fn location_changed_effects<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    from: [f64; 3],
    was_on_ground: bool,
    force: bool,
) {
    let Some((at, on_ground)) = h.player().map(|p| {
        (
            [p.position.x, p.position.y, p.position.z],
            p.ground.on_ground,
        )
    }) else {
        return;
    };
    let cell = |v: [f64; 3]| v.map(|c| c.floor() as i32);
    let changed = h.location_equipment_changes();
    let moved = force || cell(from) != cell(at) || (on_ground && !was_on_ground);
    if !moved && !changed.iter().any(|c| *c) {
        return;
    }
    let riding = h.is_riding();
    let disks = {
        let current: [Option<&ItemStack>; 8] = [
            h.player_slot(PlayerSlot::Main).as_ref(),
            h.player_slot(PlayerSlot::Off).as_ref(),
            h.player_slot(PlayerSlot::Armor(3)).as_ref(),
            h.player_slot(PlayerSlot::Armor(2)).as_ref(),
            h.player_slot(PlayerSlot::Armor(1)).as_ref(),
            h.player_slot(PlayerSlot::Armor(0)).as_ref(),
            h.player_body_equipment(),
            h.player_saddle_equipment(),
        ];
        let worn = current
            .iter()
            .zip(horizon_items::equipment::SLOT_NAMES)
            .enumerate()
            .filter(|(i, _)| moved || changed[*i])
            .filter(|(_, (stack, _))| moved || !stack.is_some_and(|stack| stack_broken(h, stack)))
            .map(|(_, (stack, slot))| (*stack, slot));
        location_disks(h.res_enchantments(), worn, on_ground, riding)
    };
    for (effect, level) in disks {
        replace_disk(h, &effect, level, at, Who::Player);
    }
}

/// `LivingEntity.onChangedBlock`, landing and `collectEquipmentChanges`
/// for an armor stand.
pub fn armor_stand_location_effects<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    index: usize,
    landed: bool,
) {
    {
        let stand = &h.armor_stands()[index];
        if !landed
            && stand.enchantment_block == Some(BlockPos::containing(stand.position))
            && (0..8).all(|i| stand.equipment[i] == stand.enchantment_equipment[i])
        {
            return;
        }
    }
    let (id, moved, changed, told) = {
        let Some(stand) = h.armor_stand_mut(index) else {
            return;
        };
        let block = BlockPos::containing(stand.position);
        let moved = !landed && stand.enchantment_block.replace(block) != Some(block);
        let changed: [bool; 8] =
            std::array::from_fn(|i| stand.equipment[i] != stand.enchantment_equipment[i]);
        if !moved && !landed && !changed.iter().any(|c| *c) {
            return;
        }
        let id = stand.id;
        let told: Vec<_> = (0..changed.len())
            .filter(|&i| changed[i])
            .map(|i| {
                let slot = horizon_items::equipment::SLOT_NAMES[i];
                (
                    slot,
                    stand.enchantment_equipment[i].clone(),
                    stand.equipment[i].clone(),
                )
            })
            .collect();
        stand.enchantment_equipment.clone_from(&stand.equipment);
        (id, moved, changed, told)
    };
    if !h.is_remote() && !h.is_client_execution_role() {
        for (slot, from, to) in told {
            h.native_living_equipment_change(
                id,
                "minecraft:armor_stand",
                slot,
                from.as_ref(),
                to.as_ref(),
            );
        }
    }
    let run: [bool; 8] = {
        let stand = &h.armor_stands()[index];
        std::array::from_fn(|i| {
            let broken = || (stand.equipment[i].as_ref()).is_some_and(|s| stack_broken(h, s));
            moved || landed || (changed[i] && !broken())
        })
    };
    h.stand_soul_speed(index, changed, run);
    let (at, who, disks) = {
        let stand = &h.armor_stands()[index];
        let at = [stand.position.x, stand.position.y, stand.position.z];
        let who = Who::Mob(stand.id);
        let equipment = stand
            .equipment
            .iter()
            .zip(horizon_client::entities::ArmorStand::SLOTS)
            .enumerate()
            .filter(|(i, _)| run[*i])
            .map(|(_, (stack, slot))| (stack.as_ref(), slot));
        let disks = location_disks(
            h.res_enchantments(),
            equipment,
            stand.on_ground,
            stand.vehicle.is_some(),
        );
        (at, who, disks)
    };
    for (effect, level) in disks {
        replace_disk(h, &effect, level, at, who);
    }
}

/// `ItemStack.isBroken`: damageable and worn to its last point, which
/// `collectEquipmentChanges` runs no location effects for.
pub fn stack_broken<H: EnchantEffectsHost + ?Sized>(h: &H, stack: &ItemStack) -> bool {
    stack_is_broken(
        stack,
        h.res_items().get(&stack.item).map_or(0, |i| i.max_damage),
    )
}

/// `ReplaceDisk.apply`: the blocks of the disk around `at` that pass the
/// predicate become the effect's state, and each placement is a game event.
pub fn replace_disk<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    effect: &Value,
    level: u32,
    at: [f64; 3],
    who: Who,
) {
    let new = {
        let registry = h.block_registry();
        let spec = &effect["block_state"];
        let Some(default) = spec["id"].as_str().and_then(|n| registry.default_state(n)) else {
            return;
        };
        let Some(mut state) = registry.state(default).cloned() else {
            return;
        };
        for (k, v) in spec["properties"].as_object().into_iter().flatten() {
            state
                .properties
                .insert(k.clone(), v.as_str().unwrap_or("").to_owned());
        }
        registry.resolve(&state).unwrap_or(default)
    };
    let radius = level_value(&effect["radius"], level) as i32;
    let height = level_value(&effect["height"], level) as i32;
    let offset = cell_offset(effect);
    let center = [0, 1, 2].map(|i| at[i].floor() as i32 + offset[i]);
    let event = effect["trigger_game_event"].as_str() == Some("minecraft:block_place");
    for dy in (height - 1).min(0)..=0 {
        for dz in -radius..=radius {
            for dx in -radius..=radius {
                let pos = [center[0] + dx, center[1] + dy, center[2] + dz];
                let (x, z) = (
                    f64::from(pos[0]) + 0.5 - at[0],
                    f64::from(pos[2]) + 0.5 - at[2],
                );
                if x * x + z * z >= f64::from(radius * radius)
                    || !disk_predicate(h, &effect["predicate"], pos, new)
                    || !h.level_set(pos, new)
                {
                    continue;
                }
                if event {
                    h.post_block_game_event("minecraft:block_place", pos, Some(who), Some(new));
                }
            }
        }
    }
}

/// The `BlockPredicate` subset the disk effect uses, tested at `pos`; no
/// predicate matches everything.
pub fn disk_predicate<H: EnchantEffectsHost + ?Sized>(
    h: &mut H,
    p: &Value,
    pos: [i32; 3],
    placed: BlockStateId,
) -> bool {
    if p.is_null() {
        return true;
    }
    let offset = cell_offset(p);
    let at = [0, 1, 2].map(|i| pos[i] + offset[i]);
    let names = |v: &Value| -> Vec<String> {
        match v {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => a
                .iter()
                .filter_map(|n| n.as_str().map(String::from))
                .collect(),
            _ => Vec::new(),
        }
    };
    match p["type"].as_str().unwrap_or("") {
        "minecraft:all_of" => p["predicates"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|q| disk_predicate(h, q, pos, placed)),
        "minecraft:matching_block_tag" => {
            let state = h.world_block(at[0], at[1], at[2]);
            let b = h.res_behaviours();
            b.tag(p["tag"].as_str().unwrap_or("").trim_start_matches('#'))
                .is_some_and(|t| t.contains(b.block(state)))
        }
        "minecraft:matching_blocks" => {
            let state = h.world_block(at[0], at[1], at[2]);
            let b = h.res_behaviours();
            names(&p["blocks"]).iter().any(|n| n == b.table.name(state))
        }
        "minecraft:matching_fluids" => {
            let state = h.world_block(at[0], at[1], at[2]);
            let b = h.res_behaviours();
            let fluid = b.fluid(state);
            names(&p["fluids"]).iter().any(|n| match n.as_str() {
                "minecraft:water" => fluid.kind() == FluidKind::Water && fluid.is_source(),
                "minecraft:flowing_water" => fluid.kind() == FluidKind::Water && !fluid.is_source(),
                _ => false,
            })
        }
        "minecraft:unobstructed" => {
            h.is_unobstructed(BlockPos::new(pos[0], pos[1], pos[2]), placed)
        }
        _ => false,
    }
}

/// Whether a worn enchantment gives immunity to `#burn_from_stepping`
/// damage (frost walker's `minecraft:damage_immunity`).
pub fn wears_burn_from_stepping_immunity<H: EnchantEffectsHost + ?Sized>(h: &H) -> bool {
    h.armor()
        .iter()
        .zip(["head", "chest", "legs", "feet"])
        .any(|(stack, slot)| {
            stack
                .iter()
                .flat_map(ItemStack::enchantments)
                .any(|(id, _)| {
                    h.res_enchantments().get(id).is_some_and(|def| {
                        def.effects.get("minecraft:damage_immunity").is_some()
                            && def
                                .slots
                                .iter()
                                .any(|s| s == slot || s == "armor" || s == "any")
                    })
                })
        })
}

/// Enchantment attribute modifiers of active equipment, including held Efficiency.
pub fn apply_enchantment_attributes<H: EnchantEffectsHost + ?Sized>(h: &mut H) {
    let mut wanted: Vec<(String, String, f64, String)> = Vec::new();
    for (stack, slot) in h
        .armor()
        .iter()
        .zip(["head", "chest", "legs", "feet"])
        .chain([
            (h.player_slot(PlayerSlot::Main), "mainhand"),
            (h.player_slot(PlayerSlot::Off), "offhand"),
        ])
    {
        let Some(stack) = stack else { continue };
        if stack_broken(h, stack) {
            continue;
        }
        for horizon_items::item_data::ModifierRow {
            attribute: attr,
            id,
            amount,
            operation: op,
            slot: group,
            ..
        } in h.res_enchantments().modifier_rows(stack)
        {
            if equipment_modifier_applies(&group, slot) {
                wanted.push((attr, format!("{id}/{slot}"), amount, op));
            }
        }
    }
    let old = h.take_enchant_modifiers();
    let Some(p) = h.player_mut() else {
        return;
    };
    for (attr, id, _, op) in old {
        let _ = p.set_modifier_unclamped(&attr, &id, 0.0, &op, false);
    }
    for (attr, id, amount, op) in &wanted {
        let _ = p.set_modifier_unclamped(attr, id, *amount, op, true);
    }
    let _ = p.clamp_health_to_max();
    h.set_enchant_modifiers(wanted);
}

/// `ItemStack.isBroken` against a caller-supplied item-default max damage.
pub fn stack_is_broken(stack: &ItemStack, item_max_damage: u32) -> bool {
    let data = stack.data();
    let component = |id| data.and_then(|data| data.other(id));
    let max_damage = match component("minecraft:max_damage") {
        Some(horizon_core::nbt::Tag::Int(value)) => *value as u32,
        _ => item_max_damage,
    };
    max_damage > 0
        && component("minecraft:unbreakable").is_none()
        && component("!minecraft:max_damage").is_none()
        && component("!minecraft:damage").is_none()
        && stack.damage >= max_damage
}

/// `EnchantmentHelper.runLocationChangedEffects`: the replace-disk effects of
/// active equipment slots, with the wearer's ground/passenger requirements.
pub fn location_disks<'a>(
    enchantments: &Enchantments,
    equipment: impl IntoIterator<Item = (Option<&'a ItemStack>, &'static str)>,
    on_ground: bool,
    riding: bool,
) -> Vec<(Value, u32)> {
    let mut disks = Vec::new();
    for (stack, slot) in equipment {
        let Some(stack) = stack else { continue };
        for (id, level) in stack.all_enchantments().iter() {
            let Some(def) = enchantments.get(id) else {
                continue;
            };
            let armor = matches!(slot, "head" | "chest" | "legs" | "feet" | "body");
            let hand = matches!(slot, "mainhand" | "offhand");
            if !def.slots.iter().any(|s| {
                s == slot || s == "any" || (s == "armor" && armor) || (s == "hand" && hand)
            }) {
                continue;
            }
            for effect in def.effects["minecraft:location_changed"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if effect["effect"]["type"] == "minecraft:replace_disk"
                    && location_requirements(&effect["requirements"], on_ground, riding)
                {
                    disks.push((effect["effect"].clone(), *level));
                }
            }
        }
    }
    disks
}

/// Soul Speed's `attribute` effects at `level` (attribute, id, amount, operation),
/// the id taking the boots slot like `EnchantmentAttributeEffect.idForSlot`.
pub fn soul_speed_modifiers(
    enchantments: &Enchantments,
    level: u32,
) -> Vec<(String, String, f64, String)> {
    let Some(e) = enchantments.get("minecraft:soul_speed") else {
        return Vec::new();
    };
    e.effects["minecraft:location_changed"][0]["effect"]["effects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["type"] == "minecraft:attribute")
        .map(|a| {
            (
                a["attribute"].as_str().unwrap_or("").to_owned(),
                format!("{}/feet", a["id"].as_str().unwrap_or("")),
                f64::from(level_value(&a["amount"], level)),
                a["operation"].as_str().unwrap_or("add_value").to_owned(),
            )
        })
        .collect()
}

/// An effect's or predicate's `offset` vector (zero when absent).
pub fn cell_offset(v: &Value) -> [i32; 3] {
    let at = |i: usize| {
        v["offset"]
            .get(i)
            .and_then(Value::as_i64)
            .map_or(0, |n| n as i32)
    };
    [at(0), at(1), at(2)]
}

/// The loot-condition subset a `location_changed` effect requires of the
/// wearer: standing on the ground and not riding (frost walker).
pub fn location_requirements(req: &Value, on_ground: bool, riding: bool) -> bool {
    match req["type"].as_str().unwrap_or("") {
        "" if req.is_null() => true,
        "minecraft:all_of" => req["terms"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|t| location_requirements(t, on_ground, riding)),
        "minecraft:inverted" => !location_requirements(&req["term"], on_ground, riding),
        "minecraft:entity_properties" => {
            let p = &req["predicate"];
            p["minecraft:flags"]["is_on_ground"]
                .as_bool()
                .is_none_or(|v| v == on_ground)
                && (p["minecraft:vehicle"].is_null() || riding)
        }
        _ => false,
    }
}

/// `LivingEntity.collectEquipmentChanges`: which slots differ from the
/// `snapshot` taken at the last look, which is then brought up to date.
pub fn equipment_changes(
    snapshot: &mut [Option<ItemStack>],
    current: &[Option<&ItemStack>],
) -> Vec<bool> {
    let changed: Vec<bool> = current
        .iter()
        .zip(snapshot.iter())
        .map(|(worn, kept)| *worn != kept.as_ref())
        .collect();
    for ((kept, worn), changed) in snapshot.iter_mut().zip(current).zip(&changed) {
        if *changed {
            *kept = worn.cloned();
        }
    }
    changed
}

pub fn mending_entries(
    items: &Items,
    stack: &ItemStack,
    slot: PlayerSlot,
    enchantments: &Enchantments,
) -> usize {
    if !horizon_client::stations::is_damaged(items, stack) {
        return 0;
    }
    stack
        .all_enchantments()
        .iter()
        .filter(|(id, _)| {
            enchantments.get(id).is_some_and(|def| {
                def.effects.get("minecraft:repair_with_xp").is_some()
                    && def
                        .slots
                        .iter()
                        .any(|group| equipment_modifier_applies(group, slot.name()))
            })
        })
        .count()
}

/// `EnchantmentHelper.modifyDurabilityToRepairFromXp`: the experience `amount`
/// repairs at the stack's `repair_with_xp` xp-per-point rate.
pub fn repair_from_xp(
    enchantments: &Enchantments,
    items: &Items,
    stack: &ItemStack,
    amount: u32,
    place: &LootPlace,
    random: &mut LegacyRandom,
) -> u32 {
    let ctx = EffectContext {
        place: Some(place),
        tool: Some(stack),
        items: Some(items),
        ..Default::default()
    };
    enchantments.modify_value(
        Some(stack),
        "minecraft:repair_with_xp",
        &ctx,
        random,
        amount as f32,
    ) as u32
}

/// `ExperienceOrb.repairPlayerItems`: the damage `to_repair` xp per point takes
/// off a stack with `damage`, and the experience left over after it.
pub fn repaired_and_left(amount: u32, damage: u32, to_repair: u32) -> (u32, u32) {
    let repaired = to_repair.min(damage);
    if repaired == 0 {
        return (0, amount);
    }
    let left = amount
        .saturating_sub((u64::from(repaired) * u64::from(amount) / u64::from(to_repair)) as u32);
    (repaired, left)
}

/// `EnchantmentHelper.getRandomItemWith(REPAIR_WITH_XP, player, ItemStack::isDamaged)`.
pub fn pick_mending_slot(
    slots: [(PlayerSlot, &Option<ItemStack>); 6],
    enchantments: &Enchantments,
    items: &Items,
    random: &mut impl RandomSource,
) -> Option<PlayerSlot> {
    let candidates: Vec<PlayerSlot> = slots
        .into_iter()
        .flat_map(|(slot, stack)| {
            std::iter::repeat_n(
                slot,
                stack
                    .as_ref()
                    .map_or(0, |stack| mending_entries(items, stack, slot, enchantments)),
            )
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let count = candidates.len() as i32;
    let index = random.next_int_bound(count).unwrap_or(0) as usize;
    Some(candidates[index])
}

/// `SpawnParticlesEffect.apply` and `PlaySoundEffect.apply` for Soul Speed's
/// `minecraft:tick` effects.
pub fn soul_speed_tick(
    position: [f64; 3],
    moved: [f64; 3],
    width: f32,
    tick_effects: bool,
    silent: bool,
    level_random: &mut impl RandomSource,
    wearer_random: &mut impl RandomSource,
) -> (Option<([f64; 3], [f64; 3])>, Option<f32>) {
    let particle = tick_effects.then(|| {
        let x = position[0] + (wearer_random.next_double() - 0.5) * f64::from(width);
        let z = position[2] + (wearer_random.next_double() - 0.5) * f64::from(width);
        (
            [x, position[1] + 0.1, z],
            [moved[0] * -0.2, 0.1, moved[2] * -0.2],
        )
    });
    let pitch = if level_random.next_float() < 0.35 && tick_effects && !silent {
        Some(wearer_random.next_float() * 0.4 + 0.6)
    } else {
        None
    };
    (particle, pitch)
}
