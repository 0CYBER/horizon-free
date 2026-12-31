/// `NeutralMob.isValidPlayerTarget`: a player in survival or adventure, off
/// peaceful.
fn valid_player_target(w: &MobWorld) -> bool {
    w.selected_player()
        .is_some_and(|p| !p.creative && !p.spectator && !p.hidden)
        && w.difficulty.id != 0
}
/// `NeutralMob.stopBeingAngry`.
fn stop_being_angry(m: &mut Mob) {
    stop_being_angry_with_world(m, None);
}

fn stop_being_angry_with_world(m: &mut Mob, world: Option<&MobWorld>) {
    // setLastHurtByMob(null) also stamps the time.
    m.ai.last_hurt_by = None;
    m.ai.last_hurt_by_ref = None;
    m.ai.last_hurt_by_time = m.age as i32;
    if let Some(world) = world {
        m.set_ai_target(world, None);
    } else {
        m.ai.target = None;
    }
    m.extra.angry_at = None;
    super::neutral_anger::stop(m);
}
/// `NeutralMob.playerDied`: the anger at the player who died ends.
pub fn forgive_dead_player(m: &mut Mob) {
    if m.extra.angry_at == Some(Who::Player) {
        stop_being_angry(m);
    }
}
/// `NeutralMob.updatePersistentAnger(level, true)` from `Wolf.aiStep` and
/// `IronGolem.aiStep`: any target (the attacker, a pack-mate's attacker the
/// `HurtByTargetGoal` alert gave it, prey, the owner's enemy, a golem's
/// monster) is the anger's target, and the 20 to 39 seconds of
/// `PERSISTENT_ANGER_TIME` (the same for both) start over every tick it is held.
/// Without a target the anger runs out (`extra.anger` counts down to the end
/// time), and anger at a mob ends when that mob dies.
pub(super) fn update_persistent_anger(m: &mut Mob, w: &MobWorld) {
    let angry_at = m.extra.angry_at;
    if let Some(target @ Who::Mob(id)) = m.ai.target
        && w.seen(id).is_none_or(|s| !s.alive)
        && angry_at == Some(target)
    {
        stop_being_angry_with_world(m, Some(w));
        return;
    }
    // Mob.getTarget: a player in creative or spectator mode is no target.
    let target = m.ai.target.filter(|t| {
        *t != Who::Player
            || w.selected_player()
                .is_some_and(|p| !p.creative && !p.spectator && !p.hidden)
    });
    if let Some(target) = target {
        m.extra.angry_at = Some(target);
        m.extra.angry_at_ref = None;
        // Wolf.startPersistentAngerTimer: TimeUtil.rangeOfSeconds(20, 39).
        m.extra.anger = 400 + m.random.next_int_bound(381).unwrap_or(0);
    } else if m.extra.anger > 0 {
        m.extra.anger -= 1;
    }
    if angry_at.is_some()
        && m.extra.anger == 0
        && !(target == Some(Who::Player) && valid_player_target(w))
    {
        stop_being_angry_with_world(m, Some(w));
    }
    // The anger's target as it was when the tick began, once it is found: a
    // player who is not here yet (a reloaded wolf ticks before the player
    // joins) keeps the anger.
    if angry_at == Some(Who::Player)
        && w.selected_player()
            .is_some_and(|p| p.creative || p.spectator || p.hidden || w.difficulty.id == 0)
    {
        stop_being_angry_with_world(m, Some(w));
    }
}
/// The part of `Wolf.tick` both sides run: `interestedAngle` eases toward 1
/// while the wolf begs (`isInterested`, `DATA_INTERESTED_ID`), toward 0
/// otherwise, for `getHeadRollAngle`.
pub fn interest_tick(m: &mut Mob) {
    let goal = if m.extra.flag { 1.0 } else { 0.0 };
    m.anim.vo[INTEREST] = m.anim.v[INTEREST];
    m.anim.v[INTEREST] += (goal - m.anim.v[INTEREST]) * 0.4;
}
/// `Wolf.tick` / `aiStep`: anger, begging tilt and shaking off water.
pub fn ai_step(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    update_persistent_anger(m, w);
    if !m.alive() {
        return;
    }
    interest_tick(m);
    // isWet (extra.flag2), isShaking (counter2 > 0).
    let wet = m.fluids.in_water || super::ai::in_rain(m, w);
    server_shake(m, wet, events);
}
/// A server's wolf: `Wolf.aiStep` starts shaking a wet wolf that stands on
/// the ground and is not pathing, and tells the clients (entity event 8),
/// then `Wolf.tick` runs the shake (`shake_tick`). `wet` is
/// `isInWaterOrRain`.
pub fn server_shake(m: &mut Mob, wet: bool, events: &mut Vec<MobEvent>) {
    if m.extra.flag2 && m.extra.counter2 == 0 && m.ai.nav.is_done() && m.on_ground {
        start_shaking(m);
        broadcast(m, events, 8);
    }
    shake_tick(m, wet, true, events);
}
/// `Wolf.tick` for a wolf of a server (`rain` is `isInRain` at the wolf):
/// a client knows it is wet on its own, starts and cancels the shake from
/// the server's entity events (`entity_event`) and draws the splashes.
pub fn client_tick(m: &mut Mob, rain: bool, events: &mut Vec<MobEvent>) {
    if m.alive() {
        shake_tick(m, m.fluids.in_water || rain, false, events);
    }
}
/// `Entity.isInRain`, for a client's wolves.
pub fn in_rain(m: &Mob, w: &MobWorld) -> bool {
    super::ai::in_rain(m, w)
}
/// `Wolf.handleEntityEvent`: 8 starts the shake, 56 cancels it.
pub fn entity_event(m: &mut Mob, event: u8) {
    match event {
        8 => start_shaking(m),
        56 => cancel_shake(m),
        _ => {}
    }
}
/// `isShaking = true`, `shakeAnim` and `shakeAnimO` from 0.
fn start_shaking(m: &mut Mob) {
    m.extra.counter2 = 1;
    m.anim.v[SHAKE] = 0.0;
    m.anim.vo[SHAKE] = 0.0;
}
/// `Wolf.die`: the wet and shake state is cleared before the rest of the
/// death, so a wolf killed mid-shake does not shake on the ground.
pub fn die(m: &mut Mob) {
    m.extra.flag2 = false;
    cancel_shake(m);
}
/// `Wolf.cancelShake`: it stays wet.
fn cancel_shake(m: &mut Mob) {
    m.extra.counter2 = 0;
    m.anim.v[SHAKE] = 0.0;
    m.anim.vo[SHAKE] = 0.0;
}
fn broadcast(m: &Mob, events: &mut Vec<MobEvent>, event: i8) {
    events.push(MobEvent::EntityEvent {
        mob: m.id,
        event,
        at: [m.position.x, m.position.y, m.position.z],
    });
}
/// The wet and shaking part of `Wolf.tick`. In water or rain the wolf is
/// wet, and a server cancels its shake (entity event 56). Out of it a
/// shaking wolf shakes for 2 (`shakeAnim` by 0.05 a tick), dry at the end,
/// with splashes past 0.4 (drawn by a client). The sound is the server's:
/// `Entity.playSound` plays nothing on a client (`ClientLevel.playSound`
/// with no player).
fn shake_tick(m: &mut Mob, wet: bool, server: bool, events: &mut Vec<MobEvent>) {
    let shaking = m.extra.counter2 > 0;
    if wet {
        m.extra.flag2 = true;
        if shaking && server {
            broadcast(m, events, 56);
            cancel_shake(m);
        }
    } else if shaking {
        if m.anim.v[SHAKE] == 0.0 {
            let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
            if server {
                events.extend(m.play_sound("entity.wolf.shake", 0.4, pitch));
                // Wolf.tick: `gameEvent(GameEvent.ENTITY_ACTION)` with the sound (a client's
                // level hears no game events).
                events.push(MobEvent::GameEvent {
                    event: "minecraft:entity_action",
                    at: [m.position.x, m.position.y, m.position.z],
                    source: m.id,
                    state: horizon_world::registry::BlockStateId(0),
                });
            }
        }
        m.anim.vo[SHAKE] = m.anim.v[SHAKE];
        m.anim.v[SHAKE] += 0.05;
        if m.anim.vo[SHAKE] >= 2.0 {
            m.extra.flag2 = false;
            cancel_shake(m);
        }
        if m.anim.v[SHAKE] > 0.4 {
            // The server draws the offsets too (its addParticle draws nothing).
            let y = m.position.y as f32 + 0.8;
            let count = (((m.anim.v[SHAKE] - 0.4) * PI).msin() * 7.0) as i32;
            let half = m.width() * 0.5;
            let v = m.velocity;
            for _ in 0..count {
                let dx = (m.random.next_float() * 2.0 - 1.0) * half;
                let dz = (m.random.next_float() * 2.0 - 1.0) * half;
                events.push(MobEvent::ParticleAt {
                    kind: "splash",
                    at: [
                        m.position.x + f64::from(dx),
                        f64::from(y),
                        m.position.z + f64::from(dz),
                    ],
                    velocity: [v.x, v.y, v.z],
                });
            }
        }
    }
}
/// `Wolf.hurtServer`, `Parrot.hurtServer`: `setOrderedToSit(false)`. A
/// wolf's anger comes with the target (`HurtByTargetGoal`, then
/// `updatePersistentAnger`).
pub fn stand_when_hurt(m: &mut Mob) {
    m.extra.sitting = false;
}
/// `Wolf.getTailAngle`.
fn tail_angle(m: &Mob) -> f32 {
    if angry(m) {
        1.539_380_4
    } else if m.extra.tame {
        let max = m.attrs.max_health;
        let ratio = (max - m.health) / max;
        (0.55 - ratio * 0.4) * PI
    } else {
        PI / 5.0
    }
}
/// `WolfRenderState.getBodyRollAngle`.
fn body_roll(shake: f32, offset: f32) -> f32 {
    let p = ((shake + offset) / 1.8).clamp(0.0, 1.0);
    (p * PI).msin() * (p * PI * 11.0).msin() * 0.15 * PI
}
/// `WolfModel.setupAnim` with the adult and baby overrides.
pub fn anim(m: &Mob, s: &State, p: &mut Poses) {
    let (pos, speed) = (s.pos, s.speed);
    let baby = m.is_baby();
    if angry(m) {
        p.yrot("tail", 0.0);
    } else {
        p.yrot("tail", (pos * 0.6662).mcos() * 1.4 * speed);
    }
    if m.extra.sitting_pose {
        let age = if baby { 0.5 } else { 1.0 };
        let add = |p: &mut Poses, part: &str, x: f32, y: f32, z: f32| {
            let v = p.get(part);
            v[0] += x;
            v[1] += y;
            v[2] += z;
        };
        add(p, "body", 0.0, 4.0 * age, -2.0 * age);
        p.xrot("body", PI / 4.0);
        add(p, "tail", 0.0, 9.0 * age, -2.0 * age);
        add(p, "right_hind_leg", 0.0, 6.7 * age, -5.0 * age);
        p.xrot("right_hind_leg", PI * 3.0 / 2.0);
        add(p, "left_hind_leg", 0.0, 6.7 * age, -5.0 * age);
        p.xrot("left_hind_leg", PI * 3.0 / 2.0);
        p.xrot("right_front_leg", 5.811_947);
        add(p, "right_front_leg", 0.01 * age, 1.0 * age, 0.0);
        p.xrot("left_front_leg", 5.811_947);
        add(p, "left_front_leg", -0.01 * age, 1.0 * age, 0.0);
        if baby {
            let x = p.get("body")[3] - PI / 2.0;
            p.xrot("body", x);
        } else if p.has("upper_body") {
            p.get("upper_body")[1] += 2.0;
            p.xrot("upper_body", PI * 2.0 / 5.0);
            p.yrot("upper_body", 0.0);
        }
    } else {
        p.xrot("right_hind_leg", (pos * 0.6662).mcos() * 1.4 * speed);
        p.xrot("left_hind_leg", (pos * 0.6662 + PI).mcos() * 1.4 * speed);
        p.xrot("right_front_leg", (pos * 0.6662 + PI).mcos() * 1.4 * speed);
        p.xrot("left_front_leg", (pos * 0.6662).mcos() * 1.4 * speed);
    }
    // shakeOffWater
    let shake = m.anim.lerp(SHAKE, s.partial);
    let roll = m.anim.lerp(INTEREST, s.partial) * 0.15 * PI;
    p.zrot("body", body_roll(shake, -0.16));
    if baby {
        p.zrot("head", roll + body_roll(shake, 0.0));
        p.zrot("tail", body_roll(shake, -0.2));
    } else {
        if p.has("real_head") {
            p.zrot("real_head", roll + body_roll(shake, 0.0));
        }
        if p.has("upper_body") {
            p.zrot("upper_body", body_roll(shake, -0.08));
        }
        if p.has("real_tail") {
            p.zrot("real_tail", body_roll(shake, -0.2));
        }
    }
    p.xrot("head", s.x_rot.to_radians());
    p.yrot("head", s.y_rot.to_radians());
    p.xrot("tail", tail_angle(m));
}
/// `Wolf.getWetShade` as a vertex colour.
pub fn tint(m: &Mob, partial: f32) -> u32 {
    if !m.extra.flag2 {
        return 0xFFFF_FFFF;
    }
    let shade = (0.75 + m.anim.lerp(SHAKE, partial) / 2.0 * 0.25).min(1.0);
    let c = (shade * 255.0) as u32;
    0xFF00_0000 | c << 16 | c << 8 | c
}
/// `Wolf.getTexture`: the variant's baby or adult assets, tame, angry or wild.
pub fn texture(m: &Mob) -> &'static str {
    const WILD: [&str; 9] = [
        "entity/wolf/wolf",
        "entity/wolf/wolf_spotted",
        "entity/wolf/wolf_snowy",
        "entity/wolf/wolf_black",
        "entity/wolf/wolf_ashen",
        "entity/wolf/wolf_rusty",
        "entity/wolf/wolf_woods",
        "entity/wolf/wolf_chestnut",
        "entity/wolf/wolf_striped",
    ];
    const TAME: [&str; 9] = [
        "entity/wolf/wolf_tame",
        "entity/wolf/wolf_spotted_tame",
        "entity/wolf/wolf_snowy_tame",
        "entity/wolf/wolf_black_tame",
        "entity/wolf/wolf_ashen_tame",
        "entity/wolf/wolf_rusty_tame",
        "entity/wolf/wolf_woods_tame",
        "entity/wolf/wolf_chestnut_tame",
        "entity/wolf/wolf_striped_tame",
    ];
    const ANGRY: [&str; 9] = [
        "entity/wolf/wolf_angry",
        "entity/wolf/wolf_spotted_angry",
        "entity/wolf/wolf_snowy_angry",
        "entity/wolf/wolf_black_angry",
        "entity/wolf/wolf_ashen_angry",
        "entity/wolf/wolf_rusty_angry",
        "entity/wolf/wolf_woods_angry",
        "entity/wolf/wolf_chestnut_angry",
        "entity/wolf/wolf_striped_angry",
    ];
    const WILD_BABY: [&str; 9] = [
        "entity/wolf/wolf_baby",
        "entity/wolf/wolf_spotted_baby",
        "entity/wolf/wolf_snowy_baby",
        "entity/wolf/wolf_black_baby",
        "entity/wolf/wolf_ashen_baby",
        "entity/wolf/wolf_rusty_baby",
        "entity/wolf/wolf_woods_baby",
        "entity/wolf/wolf_chestnut_baby",
        "entity/wolf/wolf_striped_baby",
    ];
    const TAME_BABY: [&str; 9] = [
        "entity/wolf/wolf_tame_baby",
        "entity/wolf/wolf_spotted_tame_baby",
        "entity/wolf/wolf_snowy_tame_baby",
        "entity/wolf/wolf_black_tame_baby",
        "entity/wolf/wolf_ashen_tame_baby",
        "entity/wolf/wolf_rusty_tame_baby",
        "entity/wolf/wolf_woods_tame_baby",
        "entity/wolf/wolf_chestnut_tame_baby",
        "entity/wolf/wolf_striped_tame_baby",
    ];
    const ANGRY_BABY: [&str; 9] = [
        "entity/wolf/wolf_angry_baby",
        "entity/wolf/wolf_spotted_angry_baby",
        "entity/wolf/wolf_snowy_angry_baby",
        "entity/wolf/wolf_black_angry_baby",
        "entity/wolf/wolf_ashen_angry_baby",
        "entity/wolf/wolf_rusty_angry_baby",
        "entity/wolf/wolf_woods_angry_baby",
        "entity/wolf/wolf_chestnut_angry_baby",
        "entity/wolf/wolf_striped_angry_baby",
    ];
    // The server's entry: a pack's wolf draws its own textures.
    if let Some(look) = super::finalize::variant_look(m) {
        use super::pack_variants::VariantLook;
        let kind = if m.extra.tame {
            VariantLook::TAME
        } else if angry(m) {
            VariantLook::ANGRY
        } else {
            VariantLook::WILD
        };
        return look.texture(m.is_baby(), kind);
    }
    let i = (m.extra.variant as usize).min(8);
    match (m.extra.tame, angry(m), m.is_baby()) {
        (true, _, true) => TAME_BABY[i],
        (true, _, false) => TAME[i],
        (false, true, true) => ANGRY_BABY[i],
        (false, true, false) => ANGRY[i],
        (false, false, true) => WILD_BABY[i],
        (false, false, false) => WILD[i],
    }
}
