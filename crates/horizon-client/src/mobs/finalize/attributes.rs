//! Mob attribute evaluation, modifiers, effect modifiers, and health/absorption updates.
use super::*;

/// The attribute `/attribute` names (`follow_range`, not
/// `minecraft:follow_range`) when gameplay reads it from this store. Armor
/// has its own map (`armor_attributes`).
pub fn command_attr(short: &str) -> Option<Attr> {
    Attr::ALL
        .into_iter()
        .find(|a| *a != Attr::Armor && a.name() == short)
}
/// The type's default value of an attribute, if the mob has it.
pub fn default_value(m: &Mob, a: Attr) -> Option<f64> {
    m.kind.attributes.get(a.id()).copied()
}
pub fn base_value(m: &Mob, a: Attr) -> f64 {
    base_value_with(m, a, || default_value(m, a))
}
/// [`base_value`] with the type's default given (`default_value`), for a
/// caller that already looked it up for the mob's type.
pub fn base_value_with(m: &Mob, a: Attr, default: impl FnOnce() -> Option<f64>) -> f64 {
    m.extra
        .attributes
        .as_ref()
        .and_then(|s| s.bases.iter().find(|(x, _)| *x == a).map(|(_, v)| *v))
        .or_else(default)
        .unwrap_or(match a {
            Attr::BurningTime => 1.0,
            // The registry's default, as the type's `flying_speed` falls back to.
            Attr::FlyingSpeed => 0.4,
            _ => 0.0,
        })
}
/// The attribute instances the mob's own construction and load leave in its
/// `AttributeMap`, which `AttributeMap.pack` saves although the loaded tag held
/// none: `AttributeMap.getInstance` makes one for any `getAttribute`, a read or
/// a `setBaseValue`. What `set_base` recorded (finalizeSpawn, a size, a baby
/// growing up) is saved apart; these are the rest:
/// - `movement_speed`: Zombie and Piglin.setBaby (the load calls it even for an
///   adult), `Enderman.setTarget` (the load ends in `readPersistentAngerSaveData`,
///   which calls it), and the first tick of any mob (`LivingEntity.removeFrost`).
/// - `attack_damage`: `Rabbit.setVariant`, and a baby Goat or Hoglin, whose load's
///   `setAge` crosses the baby boundary (`ageBoundaryReached`).
pub fn made_at_load(m: &Mob) -> Vec<Attr> {
    let s = m.species();
    let mut made = Vec::new();
    if super::super::doors::is_zombie(s)
        || matches!(s, Species::Piglin | Species::Enderman)
        || m.age > 0
    {
        made.push(Attr::MovementSpeed);
    }
    if s == Species::Rabbit || (matches!(s, Species::Goat | Species::Hoglin) && m.is_baby()) {
        made.push(Attr::AttackDamage);
    }
    made
}
/// The base of an instance `made_at_load` lists, as `AttributeMap.pack` writes it.
pub fn made_base(m: &Mob, a: Attr) -> f64 {
    match (m.species(), a) {
        (s @ (Species::Goat | Species::Hoglin), Attr::AttackDamage) => {
            base_value_with(m, a, || age_attack_damage(s, m.is_baby()))
        }
        _ => base_value(m, a),
    }
}
/// `Goat` and `Hoglin.ageBoundaryReached`: the attack damage of a baby or an adult.
pub(super) fn age_attack_damage(s: Species, baby: bool) -> Option<f64> {
    match s {
        Species::Goat => Some(if baby { 1.0 } else { 2.0 }),
        Species::Hoglin => Some(if baby { 0.5 } else { 6.0 }),
        _ => None,
    }
}
/// The transient modifiers of the mob's state (`SPEED_MODIFIER_BABY`).
pub fn transient(m: &Mob, a: Attr) -> Option<(f64, Op)> {
    if a != Attr::MovementSpeed
        || !m.is_baby()
        || m.extra
            .attributes
            .as_ref()
            .is_some_and(|s| s.baby_speed_removed)
    {
        return None;
    }
    match m.species() {
        Species::Zombie
        | Species::Husk
        | Species::Drowned
        | Species::Frostbite
        | Species::ZombieVillager
        | Species::ZombifiedPiglin => Some((0.5, Op::AddMultipliedBase)),
        Species::Piglin => Some((f64::from(0.2f32), Op::AddMultipliedBase)),
        _ => None,
    }
}
fn op_from_name(op: &str) -> Option<Op> {
    match op {
        "add_value" => Some(Op::AddValue),
        "add_multiplied_base" => Some(Op::AddMultipliedBase),
        "add_multiplied_total" => Some(Op::AddMultipliedTotal),
        _ => None,
    }
}
/// The modifiers one status effect puts on the attributes this store models
/// (`MobEffect.AttributeTemplate.create`): its amount times the amplifier plus one.
pub(super) fn effect_modifiers(
    effect: &str,
    amplifier: i32,
) -> impl Iterator<Item = (Attr, &'static str, f64, Op)> {
    let level = f64::from(amplifier + 1);
    crate::effects::effect_modifiers(effect).filter_map(move |(attribute, id, amount, op)| {
        let attr = Attr::ALL.into_iter().find(|a| a.id() == attribute)?;
        Some((attr, id, amount * level, op_from_name(op)?))
    })
}
/// `AttributeMap.getInstance` is not null: the type's supplier has the attribute.
/// `LivingEntity.createLivingAttributes` and `Mob.createMobAttributes` give every mob
/// the others. A sulfur cube's armor is in its own map, not in this store.
pub fn takes_effect_modifier(m: &Mob, a: Attr) -> bool {
    match a {
        Attr::AttackDamage | Attr::FlyingSpeed | Attr::SpawnReinforcements => {
            default_value(m, a).is_some()
        }
        Attr::Armor => m.species() != Species::SulfurCube,
        _ => true,
    }
}
/// `MobEffect.addAttributeModifiers`, for `LivingEntity.onEffectAdded` and
/// `onEffectUpdated`: the effect's modifiers become permanent ones of the mob, which
/// `/attribute` finds and a save keeps. An effect loaded from `active_effects` does not
/// come here: its modifiers are in the saved `attributes`, or nowhere.
pub fn add_effect_modifiers(m: &mut Mob, effect: &str, amplifier: i32) {
    if effect == "minecraft:absorption" {
        super::super::armor::absorption::set_modifier(m, Some(amplifier));
    }
    for (a, id, amount, op) in effect_modifiers(effect, amplifier) {
        if !takes_effect_modifier(m, a) {
            continue;
        }
        let s = m.extra.attributes.get_or_insert_default();
        s.modifiers.retain(|x| x.attr != a || x.id != id);
        s.transient.retain(|x| x.attr != a || x.id != id);
        s.replace_operation(a, id, op);
        s.modifiers.push(Modifier {
            attr: a,
            id: id.into(),
            amount,
            op,
        });
        effect_modifier_written(m, a, id, Some((amount, op)));
    }
}
/// Whether the mob stores a modifier of `effect`.
pub fn has_effect_modifier(m: &Mob, effect: &str) -> bool {
    if effect == "minecraft:absorption" {
        return super::super::armor::absorption::has_modifier(m);
    }
    effect_modifiers(effect, 0).any(|(a, id, _, _)| has_modifier(m, a, id))
}
/// `MobEffect.removeAttributeModifiers`, for `LivingEntity.onEffectsRemoved`. The
/// attribute's instance stays, as `AttributeMap.getInstance` made it.
pub fn remove_effect_modifiers(m: &mut Mob, effect: &str) {
    if effect == "minecraft:absorption" {
        super::super::armor::absorption::set_modifier(m, None);
    }
    for (a, id, _, _) in effect_modifiers(effect, 0) {
        if !takes_effect_modifier(m, a) {
            continue;
        }
        if let Some(s) = m.extra.attributes.as_mut() {
            s.modifiers.retain(|x| x.attr != a || x.id != id);
            s.transient.retain(|x| x.attr != a || x.id != id);
        }
        effect_modifier_written(m, a, id, None);
    }
}
/// Records the instance an effect made and takes the write to the live map in place:
/// `invalidate` would drop the gear's modifiers until the next equipment pass.
fn effect_modifier_written(m: &mut Mob, a: Attr, id: &str, modifier: Option<(f64, Op)>) {
    let s = m.extra.attributes.get_or_insert_default();
    if !s.made.contains(&a) {
        s.made.push(a);
    }
    m.extra.live.keep_transient(a.id(), id, None);
    let modifier = modifier.and_then(|(amount, op)| {
        horizon_world::attributes::Modifier::new(id, amount, operation(op)).ok()
    });
    m.extra.live.set_permanent(a.id(), id, modifier);
    refresh(m, a);
}
pub(super) fn operation(op: Op) -> horizon_world::attributes::Operation {
    use horizon_world::attributes::Operation;
    match op {
        Op::AddValue => Operation::AddValue,
        Op::AddMultipliedBase => Operation::AddMultipliedBase,
        Op::AddMultipliedTotal => Operation::AddMultipliedTotal,
    }
}
/// Speed's and Slowness's `add_multiplied_total` modifiers, stored under their own ids.
fn is_effect_speed(x: &Modifier) -> bool {
    x.attr == Attr::MovementSpeed
        && x.op == Op::AddMultipliedTotal
        && matches!(
            &*x.id,
            "minecraft:effect.speed" | "minecraft:effect.slowness"
        )
}
/// The factor of the stored Speed and Slowness modifiers, which `attrs.speed` leaves out:
/// [`Mob::movement_speed`] applies it after the amounts it adds to the base (Soul Speed, a
/// drinking witch), in `AttributeInstance.calculateValue`'s order.
pub fn effect_speed_factor(m: &Mob) -> f64 {
    m.extra.attributes.as_deref().map_or(1.0, |s| {
        s.modifiers
            .iter()
            .chain(&s.transient)
            .chain(s.previous_operations.as_deref().unwrap_or_default())
            .filter(|x| is_effect_speed(x))
            .fold(1.0, |v, x| v * (1.0 + x.amount))
            .max(0.0)
    })
}
/// `AttributeInstance.getValue`: the base, then the modifiers by operation.
pub fn value(m: &Mob, a: Attr) -> f64 {
    compute(m, a, true, &[])
}
/// `value` with more modifiers, such as the ones worn equipment grants.
pub fn value_with(m: &Mob, a: Attr, extra: &[(f64, Op)]) -> f64 {
    compute(m, a, true, extra)
}
/// The modifiers the mob's equipment puts in its attribute map for
/// `attribute` (`LivingEntity.collectEquipmentChanges`): for every
/// `EquipmentSlot` with an unbroken stack, `ItemStack.forEachModifier` (the
/// stack's `attribute_modifiers`, then its enchantments' `attributes` effects),
/// each by `removeModifier(id)` then `addTransientModifier`, so a later one
/// with the same id replaces the earlier.
pub fn equipment_modifiers(
    m: &Mob,
    attribute: &str,
    items: &Items,
    enchantments: &Enchantments,
) -> Vec<(String, f64, Op)> {
    let mut out: Vec<(String, f64, Op)> = Vec::new();
    for slot in EquipmentSlot::ALL {
        let Some(stack) =
            equipment_stack(m, slot).filter(|s| s.count > 0 && &*s.item != "minecraft:air")
        else {
            continue;
        };
        // `ItemStack.isBroken`: damageable and its damage at the maximum.
        let max_damage = items.stack_max_damage(&stack);
        if max_damage > 0 && stack.damage >= max_damage {
            continue;
        }
        let own = crate::item_attributes::attribute_modifiers(&stack, items)
            .iter()
            .filter(|row| {
                let named = NamedSlotGroup::new(row.slot.clone(), row.coverage.clone()).ok();
                equip::group_matches(&row.slot, slot, named.as_ref())
            })
            .map(|row| {
                (
                    row.attribute.clone(),
                    row.id.clone(),
                    row.amount,
                    row.operation.clone(),
                )
            })
            .collect::<Vec<_>>();
        // `EnchantmentHelper.forEachModifier`: `matchingSlot`, one modifier
        // per slot, its id suffixed with the slot (`idForSlot`).
        let enchanted = enchantments
            .modifier_rows(&stack)
            .into_iter()
            .filter(|row| {
                let named = NamedSlotGroup::new(row.slot.clone(), row.coverage.clone()).ok();
                equip::group_matches(&row.slot, slot, named.as_ref())
            })
            .map(|row| {
                (
                    row.attribute,
                    format!("{}/{}", row.id, slot_name(slot)),
                    row.amount,
                    row.operation,
                )
            });
        for (kind, id, amount, operation) in own.into_iter().chain(enchanted) {
            if kind != attribute {
                continue;
            }
            let op = match operation.as_str() {
                "add_multiplied_base" => Op::AddMultipliedBase,
                "add_multiplied_total" => Op::AddMultipliedTotal,
                _ => Op::AddValue,
            };
            out.retain(|(held, _, _)| *held != id);
            out.push((id, amount, op));
        }
    }
    out
}
/// `EquipmentSlot.getSerializedName`.
fn slot_name(slot: EquipmentSlot) -> &'static str {
    match slot {
        EquipmentSlot::MainHand => "mainhand",
        EquipmentSlot::OffHand => "offhand",
        EquipmentSlot::Feet => "feet",
        EquipmentSlot::Legs => "legs",
        EquipmentSlot::Chest => "chest",
        EquipmentSlot::Head => "head",
        EquipmentSlot::Body => "body",
        EquipmentSlot::Saddle => "saddle",
    }
}
/// [`value`] of the map with the gear's modifiers in it
/// (`equipment_modifiers`): one with the id of a stored modifier replaces it.
pub fn value_with_gear(m: &Mob, a: Attr, gear: &[(String, f64, Op)]) -> f64 {
    let extra: Vec<(f64, Op)> = gear.iter().map(|(_, amount, op)| (*amount, *op)).collect();
    compute_replacing(m, a, true, &extra, gear)
}
fn compute(m: &Mob, a: Attr, with_transient: bool, extra: &[(f64, Op)]) -> f64 {
    compute_replacing(m, a, with_transient, extra, &[])
}
/// [`compute`] without the stored modifiers whose id one in `replaced` has.
fn compute_replacing(
    m: &Mob,
    a: Attr,
    with_transient: bool,
    extra: &[(f64, Op)],
    replaced: &[(String, f64, Op)],
) -> f64 {
    let result = compute_unbounded(m, a, with_transient, extra, replaced);
    m.kind.attribute_bounds.sanitize(a, result)
}
/// `AttributeInstance.calculateValue` before `Attribute.sanitizeValue`.
fn compute_unbounded(
    m: &Mob,
    a: Attr,
    with_transient: bool,
    extra: &[(f64, Op)],
    replaced: &[(String, f64, Op)],
) -> f64 {
    let mut base = base_value(m, a);
    let empty = Vec::new();
    let mods = m.extra.attributes.as_ref().map_or(&empty, |s| &s.modifiers);
    let mut ops: Vec<(f64, Op)> = mods
        .iter()
        .filter(|x| x.attr == a && !replaced.iter().any(|(id, _, _)| *id == x.id))
        .filter(|x| with_transient || !is_effect_speed(x))
        .map(|x| (x.amount, x.op))
        .collect();
    if let Some(s) = m.extra.attributes.as_deref() {
        if let Some(old) = &s.previous_operations {
            ops.extend(
                old.iter()
                    .filter(|x| x.attr == a && (with_transient || !is_effect_speed(x)))
                    .filter(|x| {
                        !replaced
                            .iter()
                            .any(|(id, _, op)| *id == x.id && *op == x.op)
                    })
                    .map(|x| (x.amount, x.op)),
            );
        }
        ops.extend(
            s.transient
                .iter()
                .filter(|x| x.attr == a)
                .filter(|x| with_transient || !is_effect_speed(x))
                .map(|x| (x.amount, x.op)),
        );
    }
    if with_transient {
        ops.extend(transient(m, a));
    }
    ops.extend(extra.iter().copied());
    for (amount, op) in &ops {
        if *op == Op::AddValue {
            base += amount;
        }
    }
    let mut result = base;
    for (amount, op) in &ops {
        if *op == Op::AddMultipliedBase {
            result += base * amount;
        }
    }
    for (amount, op) in &ops {
        if *op == Op::AddMultipliedTotal {
            result *= 1.0 + amount;
        }
    }
    result
}
/// Copies the attribute values into the fields the game reads.
pub(super) fn refresh(m: &mut Mob, a: Attr) {
    match a {
        Attr::MaxHealth => {
            m.attrs.max_health = value(m, a) as f32;
            // `AttributeInstance.setDirty`: the tick's `refreshDirtyAttributes`
            // checks Health against the new maximum.
            if let Some(s) = m.extra.attributes.as_mut() {
                s.max_health_dirty = true;
            }
        }
        // Without the baby modifier (`speed_bonus`) and Speed and Slowness
        // ([`effect_speed_factor`]): the speed getter of `Mob` applies them, then the bounds.
        Attr::MovementSpeed => m.attrs.speed = compute_unbounded(m, a, false, &[], &[]),
        Attr::FollowRange => {
            m.attrs.follow_range = value(m, a);
            m.update_max_visited_nodes();
        }
        Attr::AttackDamage => m.attrs.attack_damage = value(m, a) as f32,
        Attr::KnockbackResistance => m.attrs.knockback_resistance = value(m, a),
        Attr::SpawnReinforcements => m.attrs.spawn_reinforcements = value(m, a),
        Attr::JumpStrength => m.attrs.jump_strength = value(m, a),
        Attr::Armor | Attr::BurningTime | Attr::FlyingSpeed => {}
    }
}
/// `AttributeInstance.setBaseValue`.
pub fn set_base(m: &mut Mob, a: Attr, v: f64) {
    let s = m.extra.attributes.get_or_insert_default();
    match s.bases.iter_mut().find(|(x, _)| *x == a) {
        Some(b) => b.1 = v,
        None => s.bases.push((a, v)),
    }
    m.extra.live.invalidate();
    refresh(m, a);
}
/// Drops a stored base, so the type's default answers again and no base is
/// saved: what a load's last entry for the attribute is the default.
pub fn clear_base(m: &mut Mob, a: Attr) {
    if let Some(s) = m.extra.attributes.as_mut() {
        s.bases.retain(|(x, _)| *x != a);
    }
    m.extra.live.invalidate();
    refresh(m, a);
}
pub fn has_modifier(m: &Mob, a: Attr, id: &str) -> bool {
    m.extra
        .attributes
        .as_ref()
        .is_some_and(|s| s.modifiers.iter().any(|x| x.attr == a && x.id == id))
}
/// The amount of a permanent modifier, if the mob has it.
pub fn modifier_amount(m: &Mob, a: Attr, id: &str) -> Option<f64> {
    m.extra
        .attributes
        .as_ref()
        .and_then(|s| s.modifiers.iter().find(|x| x.attr == a && x.id == id))
        .map(|x| x.amount)
}
/// `addOrReplacePermanentModifier`.
pub fn add_modifier(
    m: &mut Mob,
    a: Attr,
    id: impl Into<std::borrow::Cow<'static, str>>,
    amount: f64,
    op: Op,
) {
    let id = id.into();
    let s = m.extra.attributes.get_or_insert_default();
    s.replace_operation(a, &id, op);
    let new = Modifier {
        attr: a,
        id: id.clone(),
        amount,
        op,
    };
    match s.modifiers.iter_mut().find(|x| x.attr == a && x.id == id) {
        Some(x) => *x = new,
        None => s.modifiers.push(new),
    }
    m.extra.live.invalidate();
    refresh(m, a);
}
/// Whether a mod's transient modifier with id `id` is on `a`.
pub fn has_transient_modifier(m: &Mob, a: Attr, id: &str) -> bool {
    m.extra
        .attributes
        .as_ref()
        .is_some_and(|s| s.transient.iter().any(|x| x.attr == a && x.id == id))
}
/// `addOrUpdateTransientModifier` for a mod: the modifier counts in the value
/// and is synced, but is not saved.
pub fn add_transient_modifier(m: &mut Mob, a: Attr, id: &str, amount: f64, op: Op) {
    let s = m.extra.attributes.get_or_insert_default();
    s.replace_operation(a, id, op);
    s.transient.retain(|x| x.attr != a || x.id != id);
    s.transient.push(Modifier {
        attr: a,
        id: id.to_owned().into(),
        amount,
        op,
    });
    // The live map is built from the saved record, so it keeps the modifier
    // itself for the next build.
    let modifier = horizon_world::attributes::Modifier::new(id, amount, operation(op)).ok();
    m.extra.live.keep_transient(a.id(), id, modifier);
    m.extra.live.invalidate();
    refresh(m, a);
}
/// `AttributeInstance.removeModifier`: the permanent modifier or a mod's
/// transient one with that id.
pub fn remove_modifier(m: &mut Mob, a: Attr, id: &str) {
    if let Some(s) = m.extra.attributes.as_mut() {
        s.modifiers.retain(|x| x.attr != a || x.id != id);
        s.transient.retain(|x| x.attr != a || x.id != id);
    }
    m.extra.live.keep_transient(a.id(), id, None);
    m.extra.live.invalidate();
    refresh(m, a);
}
/// `Mob.finalizeSpawn`, which every mob's own `finalizeSpawn` reaches
/// through `super`: the `random_spawn_bonus` follow range modifier (once)
/// and `setLeftHanded(nextFloat() < 0.05F)`.
pub fn mob_spawn(m: &mut Mob, random: &mut impl RandomSource) {
    if !has_modifier(m, Attr::FollowRange, "minecraft:random_spawn_bonus") {
        let bonus = random.triangle(0.0, 0.114_850_000_000_000_01);
        add_modifier(
            m,
            Attr::FollowRange,
            "minecraft:random_spawn_bonus",
            bonus,
            Op::AddMultipliedBase,
        );
    }
    m.extra.left_handed = random.next_float() < 0.05;
}
/// `Zombie.handleAttributes`, from the zombie's own random.
pub fn zombie_attributes(m: &mut Mob, special: f32, reason: Reason) {
    let r = &mut m.random;
    let reinforcements = if m.kind.species == Species::ZombifiedPiglin {
        0.0
    } else {
        r.next_double() * f64::from(0.1f32)
    };
    let knockback = r.next_double() * f64::from(0.05f32);
    let follow = r.next_double() * 1.5 * f64::from(special);
    let leader = r.next_float() < special * 0.05;
    let leader_rolls = leader.then(|| (r.next_double() * 0.25 + 0.5, r.next_double() * 3.0 + 1.0));
    set_base(m, Attr::SpawnReinforcements, reinforcements);
    add_modifier(
        m,
        Attr::KnockbackResistance,
        "minecraft:random_spawn_bonus",
        knockback,
        Op::AddValue,
    );
    if follow > 1.0 {
        add_modifier(
            m,
            Attr::FollowRange,
            "minecraft:zombie_random_spawn_bonus",
            follow,
            Op::AddMultipliedTotal,
        );
    }
    if let Some((reinforce, health)) = leader_rolls {
        add_modifier(
            m,
            Attr::SpawnReinforcements,
            "minecraft:leader_zombie_bonus",
            reinforce,
            Op::AddValue,
        );
        add_modifier(
            m,
            Attr::MaxHealth,
            "minecraft:leader_zombie_bonus",
            health,
            Op::AddMultipliedTotal,
        );
        if !matches!(
            reason,
            Reason::Conversion | Reason::Load | Reason::DimensionTravel
        ) {
            m.health = max_health(m);
        }
        super::super::doors::set_can_break_doors(m, true);
    }
}
pub fn max_health(m: &Mob) -> f32 {
    value(m, Attr::MaxHealth) as f32
}
/// The max health `LivingEntity.readAdditionalSaveData` clamps the saved
/// Health to: the attribute as the save left it, a Health Boost's stored
/// modifier included. The cached maximum counts too, for the mobs that write
/// theirs outside the attribute model.
pub fn loaded_max_health(m: &Mob) -> f32 {
    (compute(m, Attr::MaxHealth, false, &[]) as f32).max(m.attrs.max_health)
}
/// `LivingEntity.onAttributeUpdated(MAX_HEALTH)` after a Health Boost
/// change: the cached maximum follows the attribute model again, and Health
/// above it is lowered (nothing is healed). Wolves use the type's default
/// unless a saved base or `tame::set_tame` stored one; neither refreshing an
/// effect nor the tame flag may replace that base (#16719).
pub fn health_boost_changed(m: &mut Mob) {
    refresh(m, Attr::MaxHealth);
    clamp_health(m);
}
/// `LivingEntity.onAttributeUpdated(MAX_HEALTH)`: a lowered maximum lowers
/// Health (nothing is healed).
fn clamp_health(m: &mut Mob) {
    if m.health > m.attrs.max_health {
        m.health = m.attrs.max_health;
    }
}
/// `AttributeInstance.setDirty` of `MAX_ABSORPTION`: the tick's
/// `refreshDirtyAttributes` writes the clamped absorption amount.
pub fn mark_max_absorption_dirty(m: &mut Mob) {
    m.extra
        .attributes
        .get_or_insert_default()
        .max_absorption_dirty = true;
}
/// `LivingEntity.refreshDirtyAttributes`, near the end of `LivingEntity.tick`:
/// a maximum health changed since the last tick (`/attribute`, a modifier)
/// lowers Health to it, and a maximum absorption changed since the last
/// tick lowers the absorption amount to it
/// (`LivingEntity.onAttributeUpdated` for both).
pub fn refresh_dirty_attributes(m: &mut Mob) {
    if let Some(s) = m.extra.attributes.as_mut()
        && std::mem::take(&mut s.max_health_dirty)
    {
        clamp_health(m);
    }
    // LivingEntity collects worn modifiers before clamping absorption.
    // Mobs with gear finish the clamp in the server equipment pass.
    if m.extra.equipment.is_empty() && !m.extra.live.has_worn() {
        refresh_dirty_absorption(m);
    }
}

pub fn refresh_dirty_absorption(m: &mut Mob) {
    if let Some(s) = m.extra.attributes.as_mut()
        && std::mem::take(&mut s.max_absorption_dirty)
    {
        let maximum = super::super::armor::max_absorption(m);
        if m.absorption > maximum {
            m.absorption = maximum;
        }
    }
}
