use super::*;

/// Whether a section [`MobWorld::nearest_block`] reads around `at` for a repellent lists a
/// block of `tag`: mostly none does, and the sections' lists are far shorter than their blocks.
pub(super) fn may_hold_repellent(
    w: &MobWorld,
    at: [i32; 3],
    tag: &std::collections::HashSet<String>,
) -> bool {
    let reach = [8, 4, 8];
    w.world.may_hold(
        std::array::from_fn(|k| at[k].saturating_sub(reach[k])),
        std::array::from_fn(|k| at[k].saturating_add(reach[k])),
        |state| tag.contains(&*w.facts.get(state).name),
    )
}
/// `HoglinSpecificSensor.findNearestRepellent`: the nearest `#hoglin_repellents`
/// block within 8 blocks sideways and 4 up or down.
pub(super) fn find_hoglin_repellent(m: &Mob, w: &MobWorld) -> Option<[i32; 3]> {
    let tag = w.block_tags.get("minecraft:hoglin_repellents")?;
    let at = [
        m.position.x.floor() as i32,
        m.position.y.floor() as i32,
        m.position.z.floor() as i32,
    ];
    if !may_hold_repellent(w, at, tag) {
        return None;
    }
    w.nearest_block(at, 8, 4, |_, name| tag.contains(name))
}
/// `HoglinAi.isPacified`: the `PACIFIED` memory (`ints[0]`) is present.
/// `BecomePassiveIfMemoryPresent` sets it for 200 ticks while a
/// `#hoglin_repellents` block is in `NEAREST_REPELLENT`.
pub fn is_pacified(m: &Mob) -> bool {
    m.extra.ints[0] > 0
}
/// `HoglinAi.findNearestValidAttackTarget`'s guard and its `StartAttacking`
/// placement: a hoglin of any age, not pacified and not breeding (`isBreeding`
/// is a present `BREED_TARGET`), outside the retreat activity, may take the
/// nearest visible attackable player. A hoglin walking to its partner
/// therefore does not acquire a nearby player.
pub(super) fn hoglin_seeks_player(m: &Mob) -> bool {
    !is_pacified(m)
        && m.extra.piglin.breed_target.is_none()
        && m.extra.piglin.activity != Activity::Avoid
}
/// `Hoglin.canFallInLove` is `!HoglinAi.isPacified(this) && super.canFallInLove()`:
/// a warped fungus nearby pacifies the adult, and it refuses the fungus in the
/// player's hand. `ai::takes_food`'s baby branch asks `canAgeUp`, not
/// `canFallInLove`, so a pacified baby still grows.
pub fn refuses_love(m: &Mob) -> bool {
    m.species() == Species::Hoglin && is_pacified(m)
}
/// `BecomePassiveIfMemoryPresent(NEAREST_REPELLENT, 200)`.
pub(super) fn hoglin_repellent(m: &mut Mob, w: &MobWorld) {
    // `BecomePassiveIfMemoryPresent` is in the idle and fight activities.
    if !is_pacified(m) && m.extra.repellent.is_some() && m.extra.piglin.activity != Activity::Avoid
    {
        m.extra.ints[0] = 200;
        if let crate::mobs::TargetChange::Set(target) = w.change_target(m, true, None) {
            m.ai.target = target;
        }
    }
}
/// `StartCelebratingIfTargetDead` for a piglin (`scratch[0]` dancing,
/// `scratch[1]` ticks of celebration left, `home` the `CELEBRATE_LOCATION`):
/// a killed target starts a celebration at its spot, and a hoglin's death
/// makes the piglin dance one time in ten. `piglin_hurt` ends both. Runs
/// before the target goals drop the dead target.
pub fn celebrate(m: &mut Mob, w: &MobWorld) {
    if m.extra.scratch[1] > 0 {
        m.extra.scratch[1] -= 1;
        if m.extra.scratch[1] == 0 {
            m.extra.scratch[0] = 0;
            m.extra.home = None;
        }
    }
    if m.extra.scratch[1] > 0 {
        return;
    }
    let Some(target) = m.ai.target else { return };
    let Some(t) = w.target_info(target).filter(|t| !t.alive) else {
        return;
    };
    let hoglin =
        matches!(target, Who::Mob(id) if w.seen(id).is_some_and(|s| s.species == Species::Hoglin));
    // PiglinAi.wantsToDance: a fresh random seeded with the game time, not
    // the piglin's own.
    if hoglin && LegacyRandom::new(w.game_time).next_float() < 0.1 {
        m.extra.scratch[0] = 1;
    }
    m.extra.scratch[1] = CELEBRATION;
    m.extra.home = Some([
        t.position.x.floor() as i32,
        t.position.y.floor() as i32,
        t.position.z.floor() as i32,
    ]);
}
/// `Hoglin.isConverting` and `AbstractPiglin.isConverting` on a client: in a
/// dimension that is not piglin safe (`nether` is false), a mob that is not
/// immune (`flag2`) and has AI shakes. `counter2 > 0` draws the shake, as it
/// does on the server while the zombification counts up.
pub fn client_converting(m: &mut Mob, nether: bool) {
    m.extra.counter2 = i32::from(!nether && !m.extra.flag2 && !m.no_ai);
}
/// `PiglinBrute.customServerAiStep`: the brute uses its own goal set, not
/// `brain_step`. Update its activity and roll its growl once, in that order.
pub(in crate::mobs) fn brute_step(
    m: &mut Mob,
    w: &MobWorld,
    level_random: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
) {
    let anger_ended = tick_anger(m);
    tick_sensors(m, w);
    check_target(m, w, anger_ended);
    update_activity(m, w, events);
    maybe_play_brute_sound(m, level_random, events);
    tick_conversion(m, w, events);
}

pub(super) fn check_target(m: &mut Mob, w: &MobWorld, anger_ended: bool) {
    // `StopAttackingIfTargetInvalid`: a hoglin handed over by a hunt
    // broadcast has no target goal of its own to drop it when it dies.
    if let Some(who @ Who::Mob(_)) = m.ai.target
        && w.target_info(who)
            .is_none_or(|t| !t.alive || !t.can_be_seen_as_enemy)
        && let crate::mobs::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
    if anger_ended
        && m.ai.target == Some(Who::Player)
        && !hostile_to_player(m, w)
        && let crate::mobs::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
    // `PiglinBruteAi.initFightActivity`: `StopAttackingIfTargetInvalid`
    // with `!isNearestValidAttackTarget`: a held target
    // `findNearestValidAttackTarget` no longer picks — a nearer nemesis, a
    // visible player over a nemesis, an `ANGRY_AT` mob over the player — is
    // given up for the target goals to re-pick in its order.
    if m.species() == Species::PiglinBrute
        && m.ai.target.is_some()
        && !brute_is_nearest_valid_attack_target(m, w)
        && let crate::mobs::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
    // `PiglinAi.initFightActivity`: `EraseMemoryIf(isNearZombified, ATTACK_TARGET)`.
    if m.species() == Species::Piglin
        && activity(m) == Activity::Fight
        && near_zombified(m, w).is_some()
        && m.ai.target.is_some()
        && let crate::mobs::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
    // `PiglinAi.initFightActivity`: `StopAttackingIfTargetInvalid` with
    // `!isNearestValidAttackTarget`: an adult piglin gives up a held target
    // `findNearestValidAttackTarget` no longer picks — a nemesis over the
    // gold-less player, a nearer nemesis, an `ANGRY_AT` mob or player over
    // both — for the target goals to re-pick in its order.
    if m.species() == Species::Piglin
        && !m.is_baby()
        && activity(m) == Activity::Fight
        && m.ai.target.is_some()
        && !piglin_is_nearest_valid_attack_target(m, w)
        && let crate::mobs::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
}

/// `AbstractPiglin.customServerAiStep` and `Hoglin.customServerAiStep`:
/// count time outside a piglin-safe dimension only after updating activity.
pub(super) fn tick_conversion(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if !converting(m, w) || !m.alive() {
        m.extra.counter2 = 0;
        return;
    }
    m.extra.counter2 = m.extra.counter2.wrapping_add(1);
    if m.extra.counter2 <= CONVERSION {
        return;
    }
    // `Hoglin.finishConversion` is `ConversionParams.single(this, true,
    // false)`, `AbstractPiglin.finishConversion` `(this, true, true)`.
    let (kind, sound, params) = match m.species() {
        Species::Hoglin => (
            "minecraft:zoglin",
            "entity.hoglin.converted_to_zombified",
            crate::mobs::conversion::Params {
                keep_equipment: true,
                preserve_can_pick_up_loot: false,
            },
        ),
        Species::PiglinBrute => (
            "minecraft:zombified_piglin",
            "entity.piglin_brute.converted_to_zombified",
            crate::mobs::conversion::Params::KEEP_ALL,
        ),
        _ => (
            "minecraft:zombified_piglin",
            "entity.piglin.converted_to_zombified",
            crate::mobs::conversion::Params::KEEP_ALL,
        ),
    };
    // Only AbstractPiglin checks LevelAccessor.getDifficulty before the sound.
    if m.species() == Species::Hoglin || w.difficulty.base != 0 {
        m.voice(sound, events);
    }
    finish_conversion_drops(m, events);
    events.push(MobEvent::Convert {
        from: Box::new(m.clone()),
        kind,
        params,
        after: crate::mobs::conversion::After::Nausea,
    });
    m.removed = true;
}
/// What `Piglin.finishConversion` does before converting: `PiglinAi.cancelAdmiring`
/// (the item being admired leaves the off hand and lands where the piglin stands)
/// and dropping every stack of its inventory, so the zombified piglin carries neither.
pub fn finish_conversion_drops(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if m.species() != Species::Piglin {
        return;
    }
    let at = [m.position.x, m.position.y, m.position.z];
    let admiring = (m.extra.off_hand_id().is_some() && m.extra.using_item > 0)
        || m.extra.piglin.seen_admire > 0;
    if admiring && let Some(item) = m.extra.take_slot_id(horizon_items::equipment::OFFHAND) {
        events.push(MobEvent::DropItem {
            mob: m.id,
            item,
            count: 1,
            at,
        });
        m.extra.using_item = 0;
    }
    for stack in m.extra.inventory.drain(..).filter(|stack| stack.count > 0) {
        events.push(MobEvent::DropStack {
            mob: m.id,
            stack,
            at,
        });
    }
}
/// `PiglinSpecificSensor.findNearestRepellent`: the nearest `#piglin_repellents`
/// block within 8 blocks sideways and 4 up or down; a soul campfire only
/// counts while lit.
pub(super) fn find_piglin_repellent(m: &Mob, w: &MobWorld) -> Option<[i32; 3]> {
    let tag = w.block_tags.get("minecraft:piglin_repellents")?;
    let at = [
        m.position.x.floor() as i32,
        m.position.y.floor() as i32,
        m.position.z.floor() as i32,
    ];
    if !may_hold_repellent(w, at, tag) {
        return None;
    }
    w.nearest_block(at, 8, 4, |p, name| {
        tag.contains(name)
            && (name != "minecraft:soul_campfire"
                || w.prop(p[0], p[1], p[2], "lit") == Some("true"))
    })
}
/// `HoglinBase.throwTarget`: a shove away and up of the attack knockback less
/// the target's knockback resistance (none at all when that is used up).
/// Both are attribute values (`getAttributeValue`), the attacker's own
/// included, not the type's bases.
pub(super) fn throw_target(m: &mut Mob, who: Who, cx: &mut Cx) {
    let resistance = match who {
        Who::Mob(id) => cx.w.seen(id).map_or(0.0, |s| s.knockback_resistance),
        Who::Player => {
            cx.w.selected_player()
                .map_or(0.0, |p| p.knockback_resistance)
        }
    };
    let power = m.attrs.attack_knockback - resistance;
    let Some(t) = cx.w.target_info(who) else {
        return;
    };
    if power <= 0.0 {
        return;
    }
    let away = Vec3::new(
        t.position.x - m.position.x,
        0.0,
        t.position.z - m.position.z,
    );
    // `yRot` takes the random whole number of degrees as radians, as vanilla does.
    let angle = (m.random.next_int_bound(21).unwrap_or(10) - 10) as f32;
    let scale = power * f64::from(m.random.next_float() * 0.5 + 0.2);
    let push = away.normalize().scale(scale).rotate_y(angle);
    let up = power * f64::from(m.random.next_float()) * 0.5;
    let event = MobEvent::Push {
        target: who,
        velocity: [push.x, up, push.z],
    };
    cx.events.push(if who == Who::Player {
        cx.w.route_player_event(event)
    } else {
        event
    });
}
/// `HoglinAi.onHitTarget`: an adult that hits a piglin while piglins
/// outnumber the hoglins around it retreats from that piglin and tells the
/// hoglins it sees to; otherwise it broadcasts the target to them
/// (`broadcastAttackTarget`, `NEAREST_VISIBLE_ADULT_HOGLINS`).
pub(super) fn on_hit_target(m: &mut Mob, who: Who, cx: &mut Cx) {
    if m.is_baby() {
        return;
    }
    let Some(at) = cx.w.target_info(who).map(|t| t.position) else {
        return;
    };
    if species_of(cx.w, who) == Some(Species::Piglin) && piglins_outnumber_hoglins(m) {
        set_avoid_target(m, cx.w, cx.level.random(), who, at);
        broadcast_retreat(m, cx.w, who, at, cx.events);
    } else {
        for &mob in &m.extra.piglin.adults {
            cx.events
                .push(cx.w.route_player_event(MobEvent::HoglinAttackTarget {
                    mob,
                    target: who,
                    player: None,
                }));
        }
    }
}
/// `HoglinBase.hurtAndThrowTarget`.
pub fn hoglin_hurt_target(m: &mut Mob, who: Who, cx: &mut Cx) {
    m.extra.anim_ticks = 10;
    // Entity event 4: clients start the headbutt.
    cx.events.push(MobEvent::EntityEvent {
        mob: m.id,
        event: 4,
        at: [m.position.x, m.position.y, m.position.z],
    });
    if m.species() == Species::Hoglin {
        on_hit_target(m, who, cx);
    }
    let attack = m.attrs.attack_damage;
    let amount = if !m.is_baby() && attack as i32 > 0 {
        attack / 2.0 + m.random.next_int_bound(attack as i32).unwrap_or(0) as f32
    } else {
        attack
    };
    let from = [m.position.x, m.position.y, m.position.z];
    match who {
        Who::Player => cx
            .events
            .push(cx.w.route_player_event(MobEvent::AttackPlayer(amount, from, m.id, None))),
        Who::Mob(id) => cx.events.push(MobEvent::AttackMob {
            target: id,
            amount,
            source: crate::mobs::Damage::mob(m.id, from),
            motion: None,
        }),
    }
    // `HoglinBase.hurtAndThrowTarget` runs the post-attack effects once the
    // hit lands, before the throw: the held weapon's Fire Aspect ignites a
    // player victim. A mob victim's ignite goes with its hit instead
    // (`mob_attacks_mob`'s post-attack), so it is not repeated here.
    if who == Who::Player
        && let burn = crate::mobs::gear::fire_aspect(m)
        && burn > 0
    {
        cx.events
            .push(cx.w.route_player_event(MobEvent::IgniteIfHit(who, burn)));
    }
    if !m.is_baby() {
        throw_target(m, who, cx);
    }
    let sound = if m.species() == Species::Zoglin {
        "entity.zoglin.attack"
    } else {
        "entity.hoglin.attack"
    };
    // `Hoglin.doHurtTarget`: `makeSound(HOGLIN_ATTACK)`, which a silent
    // hoglin (or zoglin) does not play.
    if !m.silent {
        cx.events.push(MobEvent::Sound(sound, m.center(), 1.0, 1.0));
    }
}
