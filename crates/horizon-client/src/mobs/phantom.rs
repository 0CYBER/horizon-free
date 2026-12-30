//! Phantoms: circling an anchor high above, swooping at the player every
//! eight to twelve seconds, scared off by cats (`Phantom`).
use super::{
    Mob, MobEvent, MobWorld, Species, Who,
    control::MoveKind,
    goals::{Cx, Goal, MOVE, TARGET, goal_clone, reduced},
};
use horizon_core::geometry::trig::Mth;
use horizon_core::{geometry::Vec3, random::RandomSource};

/// Phantom state in `Extra`: `flag` swooping, `home` the anchor,
/// `vector` the move target, `attrs.speed` the move control's speed.
pub fn register(m: &mut Mob) {
    m.ai.mov.kind = MoveKind::Custom;
    m.attrs.speed = 0.1;
    m.extra.home = Some([
        m.position.x.floor() as i32,
        m.position.y.floor() as i32 + 5,
        m.position.z.floor() as i32,
    ]);
    m.ai.goals.add(1, AttackStrategy { next_sweep: 0 });
    m.ai.goals.add(
        2,
        SweepAttack {
            scared: false,
            cat_search: 0,
        },
    );
    m.ai.goals.add(3, CircleAroundAnchor::default());
    m.ai.targets.add(
        1,
        AttackPlayerTarget {
            next_scan: reduced(20),
        },
    );
}
/// `Phantom.setPhantomSize` with `updatePhantomSizeInfo`: the size, clamped to
/// 0 to 64, and an attack damage base of 6 plus the size. The box and the
/// drawn model grow by `1 + 0.15 * size` (the mob's dimensions, `PhantomRenderer.scale`).
pub fn set_size(m: &mut Mob, size: i32) {
    use super::finalize::{Attr, set_base};
    let size = size.clamp(0, 64);
    if size != m.extra.size {
        m.extra.size = size;
        set_base(m, Attr::AttackDamage, f64::from(6 + size));
    }
}
/// `TargetingConditions.DEFAULT.test(level, phantom, player)` without the
/// line-of-sight test: combat targeting asks `Mob.canAttack` — Peaceful
/// refuses a player, and `Player.canBeSeenAsEnemy` is `!invulnerable &&
/// alive && !spectator` — and refuses an ally (`isAlliedTo`). There is no
/// creative-mode check: a creative player is refused only while its
/// invulnerable ability is on.
fn can_attack(m: &Mob, w: &MobWorld) -> bool {
    w.selected_player().is_some_and(|p| {
        p.alive
            && !p.spectator
            && !p.invulnerable
            && !p.hidden
            && w.difficulty.base != 0
            && !crate::scoreboard::teams_allied(w.teams.of(Who::Mob(m.id)), w.teams.of(Who::Player))
    })
}
/// `Phantom.canAttack(level, player, TargetingConditions.DEFAULT)`: as above,
/// and in sight (`Sensing.hasLineOfSight`), so a roof or a wall hides the player.
fn can_attack_seen(m: &mut Mob, w: &MobWorld) -> bool {
    can_attack(m, w) && m.sees(w, Who::Player)
}
/// `PhantomAttackPlayerTargetGoal`: every three seconds, the player
/// within 16 blocks across and 64 up or down.
#[derive(Clone, Debug)]
struct AttackPlayerTarget {
    next_scan: i32,
}
impl Goal for AttackPlayerTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if self.next_scan > 0 {
            self.next_scan -= 1;
            return false;
        }
        self.next_scan = reduced(60);
        // `getNearbyPlayers(attackTargeting, phantom, box.inflate(16, 64, 16))`:
        // every player of the level in the box, highest first
        // (`sort(comparing(getY).reversed())`, stable), and the first one it
        // `canAttack` is its target.
        let (at, reach) = (m.position, 16.0 + f64::from(m.width()));
        let near = |d: Vec3| {
            (d.x - at.x).abs() <= reach && (d.y - at.y).abs() <= 64.0 && (d.z - at.z).abs() <= reach
        };
        let free = cx.w.player_free(m);
        let mut list: Vec<(super::PlayerKey, f64)> =
            cx.w.level_players()
                .filter(|&(key, _)| free || cx.w.selected_key() == Some(key))
                .filter(|(_, p)| near(p.position))
                .map(|(key, p)| (key, p.position.y))
                .collect();
        list.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (key, _) in list {
            if cx.w.as_player(m, key, can_attack_seen) {
                cx.w.see_player(m, key, 0, cx.events);
                m.set_ai_target(cx.w, Some(Who::Player));
                return true;
            }
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.ai.target.is_some() && can_attack_seen(m, cx.w)
    }
}
/// `PhantomAttackStrategyGoal`: circle, then swoop.
#[derive(Clone, Debug)]
struct AttackStrategy {
    next_sweep: i32,
}
impl AttackStrategy {
    fn anchor_above_target(m: &mut Mob, cx: &Cx) {
        let Some(t) = m.ai.target.and_then(|t| cx.w.target_info(t)) else {
            return;
        };
        let y = (t.position.y.floor() as i32 + 20 + m.random.next_int_bound(20).unwrap_or(0))
            .max(cx.w.sea_level + 1);
        m.extra.home = Some([t.position.x.floor() as i32, y, t.position.z.floor() as i32]);
    }
}
impl Goal for AttackStrategy {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.ai.target.is_some() && can_attack_seen(m, cx.w)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.next_sweep = reduced(10);
        m.extra.flag = false;
        Self::anchor_above_target(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(a) = m.extra.home {
            let top = cx.w.motion_blocking_height(a[0], a[2]);
            m.extra.home = Some([
                a[0],
                top + 10 + m.random.next_int_bound(20).unwrap_or(0),
                a[2],
            ]);
        }
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if !m.extra.flag {
            self.next_sweep -= 1;
            if self.next_sweep <= 0 {
                m.extra.flag = true;
                Self::anchor_above_target(m, cx);
                self.next_sweep = reduced((8 + m.random.next_int_bound(4).unwrap_or(0)) * 20);
                let pitch = 0.95 + m.random.next_float() * 0.1;
                // `Phantom.this.playSound(PHANTOM_SWOOP, 10, pitch)`: the pitch
                // draw happens, then nothing from a silent phantom.
                if !m.silent {
                    cx.events.push(MobEvent::Sound(
                        "entity.phantom.swoop",
                        m.center(),
                        10.0,
                        pitch,
                    ));
                }
            }
        }
    }
}
/// `PhantomCircleAroundAnchorGoal`.
#[derive(Clone, Debug, Default)]
struct CircleAroundAnchor {
    angle: f32,
    distance: f32,
    height: f32,
    clockwise: f32,
}
impl CircleAroundAnchor {
    fn select_next(&mut self, m: &mut Mob) {
        let a = *m.extra.home.get_or_insert([
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        ]);
        self.angle += self.clockwise * 15.0f32.to_radians();
        m.extra.vector = [
            f64::from(a[0]) + f64::from(self.distance * self.angle.mcos()),
            f64::from(a[1]) + f64::from(-4.0 + self.height),
            f64::from(a[2]) + f64::from(self.distance * self.angle.msin()),
        ];
    }
}
fn empty(w: &MobWorld, x: i32, y: i32, z: i32) -> bool {
    w.facts.get(w.world.block(x, y, z)).name.as_ref() == "minecraft:air"
}
impl Goal for CircleAroundAnchor {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.ai.target.is_none() || !m.extra.flag
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        self.distance = 5.0 + m.random.next_float() * 10.0;
        self.height = -4.0 + m.random.next_float() * 9.0;
        self.clockwise = if m.random.next_int_bound(2).unwrap_or(0) == 0 {
            1.0
        } else {
            -1.0
        };
        self.select_next(m);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.random.next_int_bound(reduced(350)).unwrap_or(1) == 0 {
            self.height = -4.0 + m.random.next_float() * 9.0;
        }
        if m.random.next_int_bound(reduced(250)).unwrap_or(1) == 0 {
            self.distance += 1.0;
            if self.distance > 15.0 {
                self.distance = 5.0;
                self.clockwise = -self.clockwise;
            }
        }
        if m.random.next_int_bound(reduced(450)).unwrap_or(1) == 0 {
            self.angle = m.random.next_float() * 2.0 * std::f32::consts::PI;
            self.select_next(m);
        }
        let t = m.extra.vector;
        let d2 = (t[0] - m.position.x).powi(2)
            + (t[1] - m.position.y).powi(2)
            + (t[2] - m.position.z).powi(2);
        if d2 < 4.0 {
            self.select_next(m);
        }
        let (x, y, z) = (
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        );
        if m.extra.vector[1] < m.position.y && !empty(cx.w, x, y - 1, z) {
            self.height = self.height.max(1.0);
            self.select_next(m);
        }
        if m.extra.vector[1] > m.position.y && !empty(cx.w, x, y + 1, z) {
            self.height = self.height.min(-1.0);
            self.select_next(m);
        }
    }
}
/// `PhantomSweepAttackGoal`: dive at the target, bite on contact.
#[derive(Clone, Debug)]
struct SweepAttack {
    scared: bool,
    cat_search: u32,
}
impl Goal for SweepAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.ai.target.is_some() && m.extra.flag
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `PhantomSweepAttackGoal.canContinueToUse`: the target alive and,
        // for a player, neither spectator nor creative — the gamemode, not
        // the invulnerable ability the targeting test above asks.
        let player_ok =
            cx.w.selected_player()
                .is_some_and(|p| p.alive && !p.spectator && !p.creative && !p.hidden);
        if !player_ok || m.ai.target.is_none() || !m.extra.flag {
            return false;
        }
        if m.age > self.cat_search {
            self.cat_search = m.age + 20;
            let cats: Vec<u32> =
                cx.w.nearby(m.position, 16.0, |s| s.species == Species::Cat && s.alive)
                    .map(|s| s.id)
                    .collect();
            for cat in &cats {
                cx.events.push(MobEvent::Hiss { mob: *cat });
            }
            self.scared = !cats.is_empty();
        }
        !self.scared
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
        m.extra.flag = false;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else {
            return;
        };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        let mid = (t.bounds.min_position().y + t.bounds.max_position().y) * 0.5;
        m.extra.vector = [t.position.x, mid, t.position.z];
        let reach = m.bounds().inflate(Vec3::new(0.2, 0.2, 0.2));
        if reach.intersects(t.bounds) {
            // PhantomSweepAttackGoal.tick ends the swoop even if the target
            // took cover. Check sight at contact, outside the sensing cache.
            m.extra.flag = false;
            let eye = Vec3::new(m.position.x, m.eye_y(), m.position.z);
            let target_eye = Vec3::new(t.position.x, t.eye_y, t.position.z);
            if !cx.w.line_of_sight_for(Some(m.position.y), eye, target_eye) {
                return;
            }
            super::ai::do_hurt_target(m, who, cx);
            // LevelEvent 1039: the client plays the bite at 0.3 volume, a
            // 0.9-1.0 pitch, and a silent phantom never sends it.
            if !m.silent {
                cx.events.push(MobEvent::LevelEvent {
                    id: 1039,
                    pos: [
                        m.position.x.floor() as i32,
                        m.position.y.floor() as i32,
                        m.position.z.floor() as i32,
                    ],
                    data: 0,
                });
            }
        } else if m.horizontal_collision || m.hurt_time > 0 {
            m.extra.flag = false;
        }
    }
}
fn approach(from: f32, to: f32, step: f32) -> f32 {
    if from < to {
        (from + step).min(to)
    } else {
        (from - step).max(to)
    }
}
fn wrap(d: f32) -> f32 {
    let r = d.rem_euclid(360.0);
    if r >= 180.0 { r - 360.0 } else { r }
}
/// `PhantomMoveControl`: bank toward the move target, faster on a straight
/// line.
pub fn move_control(m: &mut Mob) {
    let mut speed = m.attrs.speed as f32;
    if m.horizontal_collision {
        m.yaw += 180.0;
        speed = 0.1;
    }
    let t = m.extra.vector;
    let (mut dx, dy, mut dz) = (
        t[0] - m.position.x,
        t[1] - m.position.y,
        t[2] - m.position.z,
    );
    let mut sd = (dx * dx + dz * dz).sqrt();
    if sd.abs() > 1.0e-5 {
        let scale = 1.0 - (dy * 0.7).abs() / sd;
        dx *= scale;
        dz *= scale;
        sd = (dx * dx + dz * dz).sqrt();
        let sd2 = (dx * dx + dz * dz + dy * dy).sqrt();
        let prev = m.yaw;
        let angle = dz.atan2(dx) as f32;
        let a = wrap(m.yaw + 90.0);
        let b = wrap(angle.to_degrees());
        // Mth.approachDegrees
        let diff = wrap(b - a);
        m.yaw = a + diff.clamp(-4.0, 4.0) - 90.0;
        m.body_yaw = m.yaw;
        if wrap(prev - m.yaw).abs() < 3.0 {
            speed = approach(speed, 1.8, 0.005 * (1.8 / speed));
        } else {
            speed = approach(speed, 0.2, 0.025);
        }
        let x_rot = -((-dy).atan2(sd) as f32).to_degrees();
        m.head_pitch = x_rot;
        let move_angle = (m.yaw + 90.0).to_radians();
        let tx = f64::from(speed * move_angle.mcos()) * (dx / sd2).abs();
        let tz = f64::from(speed * move_angle.msin()) * (dz / sd2).abs();
        let ty = f64::from(speed * x_rot.to_radians().msin()) * (dy / sd2).abs();
        let v = m.velocity;
        m.velocity = Vec3::new(
            v.x + (tx - v.x) * 0.2,
            v.y + (ty - v.y) * 0.2,
            v.z + (tz - v.z) * 0.2,
        );
    }
    m.attrs.speed = f64::from(speed);
    // PhantomBodyRotationControl: the head follows the body.
    m.head_yaw = m.body_yaw;
}
/// `PhantomModel.setupAnim` (flap time offset by the id).
pub fn anim(m: &Mob, s: &super::anim::State, p: &mut super::anim::Poses) {
    let flap = (m.id as f32 * 3.0 + s.age) * 7.448_451_f32.to_radians();
    let wing = flap.mcos() * 16.0f32.to_radians();
    p.zrot("left_wing_base", wing);
    p.zrot("left_wing_tip", wing);
    p.zrot("right_wing_base", -wing);
    p.zrot("right_wing_tip", -wing);
    let tail = -(5.0 + (flap * 2.0).mcos() * 5.0f32).to_radians();
    p.xrot("tail_base", tail);
    p.xrot("tail_tip", tail);
}
/// Whether a wingbeat begins this tick (`Phantom.tick`'s `anim > 0 &&
/// nextAnim <= 0` crossing, `getUniqueFlapTickOffset` included).
fn flap_crossing(m: &Mob) -> bool {
    let t = m.id as f32 * 3.0 + m.age as f32;
    let a = (t * 7.448_451_f32.to_radians() + std::f32::consts::PI).mcos();
    let b = ((t + 1.0) * 7.448_451_f32.to_radians() + std::f32::consts::PI).mcos();
    a > 0.0 && b <= 0.0
}
/// The flap sound when a wingbeat begins (`Phantom.tick`'s client branch:
/// `playLocalSound` of `PHANTOM_FLAP` at `0.95 + random * 0.05` for both
/// volume and pitch, with no silent gate at the call site). A server's
/// `playLocalSound` does nothing, so this is a `LocalSound` (the window's own
/// copy hears it, guests make their own in `sync::client_tick`).
pub fn flap_sound(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if flap_crossing(m) {
        let volume = 0.95 + m.random.next_float() * 0.05;
        let pitch = 0.95 + m.random.next_float() * 0.05;
        events.push(MobEvent::LocalSound(
            "entity.phantom.flap",
            m.center(),
            volume,
            pitch,
        ));
    }
}
/// The window's own copy of the flap, from the server's tick: vanilla's
/// server draws none of the client copy's random here, so this plays at the
/// range's midpoint and draws nothing either.
pub fn flap_sound_server(m: &Mob, events: &mut Vec<MobEvent>) {
    if flap_crossing(m) {
        events.push(MobEvent::LocalSound(
            "entity.phantom.flap",
            m.center(),
            0.975,
            0.975,
        ));
    }
}

#[cfg(test)]
#[path = "phantom_dive_tests.rs"]
mod dive_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::world::{test_player, with_built_test_world};

    /// `Phantom.tick`'s client branch: the flap crosses its wingbeat zero at
    /// `id * 3 + tickCount` 36 to 37 (cos of 268 to 276 degrees, shifted by
    /// pi), and only there plays the local flap at 0.95 to 1.0 volume and
    /// pitch. A server copy's own tick reaches the same event as a
    /// `LocalSound`, which guests never receive as a packet.
    #[test]
    fn a_wingbeat_crossing_plays_the_local_flap() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let phantom = std::sync::Arc::make_mut(&mut kind);
        phantom.id = "minecraft:phantom".into();
        phantom.species = Species::Phantom;
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.age = 33;
        let mut events = Vec::new();
        flap_sound(&mut m, &mut events);
        assert_eq!(events.len(), 1, "{events:?}");
        match &events[0] {
            MobEvent::LocalSound("entity.phantom.flap", _, volume, pitch) => {
                assert!((0.95..1.0).contains(volume), "{volume}");
                assert!((0.95..1.0).contains(pitch), "{pitch}");
            }
            other => panic!("expected the local flap, got {other:?}"),
        }
        // The tick before the crossing: no wingbeat begins.
        m.age = 10;
        events.clear();
        flap_sound(&mut m, &mut events);
        assert!(events.is_empty(), "{events:?}");
    }

    /// The press geometry shared by the pane tests (#4928): a pane wall at
    /// x=2 (its post spans x 2.4375..2.5625), the player pressed against its
    /// east face at (2.8625, 64, 2.5) and the phantom pressed against the
    /// west face at (1.9875, 64.2, 2.5), so the two boxes are 0.125 (the
    /// pane's thickness) apart and `inflate(0.2)` reaches through.
    fn press_setup(
        wall_top: i32,
    ) -> impl FnOnce(&mut crate::world::World, &horizon_world::registry::BlockRegistry) {
        move |world, registry| {
            for x in -1..=1 {
                for z in -1..=1 {
                    world.chunks.insert(
                        (x, z),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(x, z)),
                    );
                }
            }
            let pane = registry.default_state("minecraft:glass_pane").unwrap();
            for y in 64..wall_top {
                world.set(2, y, 2, pane).unwrap();
            }
        }
    }

    /// The boxes are in reach and the eye-ray clears a low pane.
    #[test]
    #[ignore = "daily"]
    fn a_phantom_bites_a_player_pressed_behind_a_foot_high_pane_wall() {
        assert!(
            with_built_test_world(&[], press_setup(65), |w, types| {
                let mut w = w.clone();
                w.player = Some(test_player(Vec3::new(2.8625, 64.0, 2.5)));
                let kind = std::sync::Arc::new(types.types["minecraft:phantom"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(1.9875, 64.2, 2.5), 0.0);
                register(&mut m);
                // The eye-ray clears the wall, so targeting holds (#4929's
                // rule is about roofs and full walls, not foot walls).
                let mut target = AttackPlayerTarget { next_scan: 0 };
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                let mut cx = Cx {
                    w: &w,
                    level,
                    events: &mut events,
                };
                m.ai.seen_cache.clear();
                assert!(target.can_use(&mut m, &mut cx));
                // Swooping (`PhantomAttackStrategyGoal` set the phase).
                m.ai.target = Some(Who::Player);
                m.extra.flag = true;
                let mut sweep = SweepAttack {
                    scared: false,
                    cat_search: 0,
                };
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &w,
                    level,
                    events: &mut events,
                };
                sweep.tick(&mut m, &mut cx);
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(e, MobEvent::AttackPlayer(..))),
                    "the swoop should bite through the pane: {events:?}"
                );
            }),
            "vanilla data is missing"
        );
    }

    /// A player already targeted can take cover during a swoop. Contact
    /// still ends the dive, but the window blocks both damage and sound.
    #[test]
    #[ignore = "daily"]
    fn a_window_stops_the_bite_of_an_already_swooping_phantom() {
        assert!(
            with_built_test_world(&[], press_setup(67), |w, types| {
                let mut w = w.clone();
                w.player = Some(test_player(Vec3::new(2.8625, 64.0, 2.5)));
                let kind = std::sync::Arc::new(types.types["minecraft:phantom"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(1.9875, 64.2, 2.5), 0.0);
                register(&mut m);
                m.ai.target = Some(Who::Player);
                m.extra.flag = true;
                let mut sweep = SweepAttack {
                    scared: false,
                    cat_search: 0,
                };
                let mut events = Vec::new();
                let mut level = crate::health::TestLevel::new(0);
                let mut cx = Cx {
                    w: &w,
                    level: &mut level.level(),
                    events: &mut events,
                };
                sweep.tick(&mut m, &mut cx);
                assert!(!m.extra.flag, "contact ends the swoop");
                assert!(
                    !events.iter().any(|e| matches!(
                        e,
                        MobEvent::AttackPlayer(..) | MobEvent::LevelEvent { id: 1039, .. }
                    )),
                    "{events:?}"
                );
            }),
            "vanilla data is missing"
        );
    }

    /// A window-height pane wall also blocks initial targeting.
    #[test]
    #[ignore = "daily"]
    fn a_phantom_cannot_target_a_player_behind_a_window_of_panes() {
        assert!(
            with_built_test_world(&[], press_setup(67), |w, types| {
                let mut w = w.clone();
                w.player = Some(test_player(Vec3::new(2.8625, 64.0, 2.5)));
                let kind = std::sync::Arc::new(types.types["minecraft:phantom"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(1.9875, 64.2, 2.5), 0.0);
                register(&mut m);
                let mut target = AttackPlayerTarget { next_scan: 0 };
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                let mut cx = Cx {
                    w: &w,
                    level,
                    events: &mut events,
                };
                m.ai.seen_cache.clear();
                assert!(!target.can_use(&mut m, &mut cx));
                m.ai.target = Some(Who::Player);
                m.ai.seen_cache.clear();
                assert!(!target.can_continue(&mut m, &mut cx));
            }),
            "vanilla data is missing"
        );
    }

    /// `TargetingConditions.DEFAULT` checks line of sight (#4929): a phantom
    /// above takes a player in the open, not one boxed in stone or glass.
    #[test]
    #[ignore = "daily"]
    fn a_phantom_cannot_target_a_player_it_cannot_see() {
        for roof in [None, Some("minecraft:stone"), Some("minecraft:glass")] {
            assert!(
                with_built_test_world(
                    &[],
                    |world, registry| {
                        for x in -1..=1 {
                            for z in -1..=1 {
                                world.chunks.insert(
                                    (x, z),
                                    std::sync::Arc::new(crate::chunk::Chunk::empty(x, z)),
                                );
                            }
                        }
                        let Some(block) = roof.and_then(|b| registry.default_state(b)) else {
                            return;
                        };
                        // A hollow 5x5x5 box around the player at (0.5, 64, 0.5).
                        for x in -2i32..=2 {
                            for y in 63..=67 {
                                for z in -2i32..=2 {
                                    let shell = x.abs() == 2 || z.abs() == 2 || y == 63 || y == 67;
                                    if shell {
                                        world.set(x, y, z, block).unwrap();
                                    }
                                }
                            }
                        }
                    },
                    |w, types| {
                        let mut w = w.clone();
                        w.player = Some(test_player(Vec3::new(0.5, 64.0, 0.5)));
                        let kind = std::sync::Arc::new(types.types["minecraft:phantom"].clone());
                        let mut m = Mob::new(1, kind, Vec3::new(0.5, 80.0, 0.5), 0.0);
                        let mut target = AttackPlayerTarget { next_scan: 0 };
                        let mut events = Vec::new();
                        let mut test_level = crate::health::TestLevel::new(0);
                        let level = &mut test_level.level();
                        let mut cx = Cx {
                            w: &w,
                            level,
                            events: &mut events,
                        };
                        assert_eq!(target.can_use(&mut m, &mut cx), roof.is_none(), "{roof:?}");
                        m.ai.target = Some(Who::Player);
                        m.ai.seen_cache.clear();
                        assert_eq!(
                            target.can_continue(&mut m, &mut cx),
                            roof.is_none(),
                            "{roof:?}"
                        );
                    },
                ),
                "vanilla data is missing"
            );
        }
    }

    /// `TargetingConditions.DEFAULT.test` for the player: combat targeting
    /// asks `Player.canBeSeenAsEnemy` (`!invulnerable`, alive, not a
    /// spectator) and refuses an ally — never the creative gamemode itself.
    /// A creative player whose invulnerable ability is off is attackable; an
    /// allied one never is. The sweep goal keeps its own gamemode check.
    #[test]
    #[ignore = "daily"]
    fn a_phantom_attacks_a_creative_player_only_while_not_invulnerable_or_allied() {
        use crate::mobs::{Teams, world::with_test_world};
        use crate::save::uuid_text;
        use crate::scoreboard::Scoreboard;
        use std::collections::HashMap;
        use std::sync::Arc;

        let mut board = Scoreboard::default();
        board.add_team("t");
        board.add_to_team("Steve", "t");
        board.add_to_team(&uuid_text([1, 2, 3, 4]), "t");
        let team = board.players_team("Steve").expect("on team t");

        // (creative, invulnerable, spectator, alive, allied, peaceful, attackable)
        let cases: [(bool, bool, bool, bool, bool, bool, bool); 9] = [
            (false, false, false, true, false, false, true),
            (false, false, false, true, true, false, false),
            (true, true, false, true, false, false, false),
            (true, false, false, true, false, false, true),
            (true, false, false, true, true, false, false),
            (false, true, false, true, false, false, false),
            (false, false, true, true, false, false, false),
            (false, false, false, false, false, false, false),
            (false, false, false, true, false, true, false),
        ];
        for (creative, invulnerable, spectator, alive, allied, peaceful, attackable) in cases {
            assert!(
                with_test_world(&[], |w, types| {
                    let kind = Arc::new(types.types["minecraft:phantom"].clone());
                    let m = Mob::new(1, kind, Vec3::new(0.5, 80.0, 0.5), 0.0);
                    let mut w = w.clone();
                    let mut p = test_player(Vec3::new(0.5, 64.0, 0.5));
                    p.creative = creative;
                    p.invulnerable = invulnerable;
                    p.spectator = spectator;
                    p.alive = alive;
                    w.player = Some(p);
                    if peaceful {
                        w.difficulty.base = 0;
                    }
                    if allied {
                        w.teams = Arc::new(Teams {
                            player: Some(team),
                            mobs: HashMap::from([(1, team)]),
                        });
                    }
                    assert_eq!(
                        can_attack(&m, &w),
                        attackable,
                        "creative={creative} invulnerable={invulnerable} \
                         spectator={spectator} alive={alive} allied={allied} \
                         peaceful={peaceful}"
                    );
                }),
                "vanilla data is missing"
            );
        }

        // The generic tick path (`asValidTarget`) must not undo the creative
        // acquisition on the next tick: a phantom keeps a creative,
        // non-invulnerable player as its target (but still drops a spectator),
        // while another mob still drops the creative player.
        for (species, creative, spectator, kept) in [
            ("minecraft:phantom", true, false, true),
            ("minecraft:phantom", true, true, false),
            ("minecraft:zombie", true, false, false),
        ] {
            assert!(
                with_test_world(&[], |w, types| {
                    let kind = Arc::new(types.types[species].clone());
                    let mut m = Mob::new(1, kind, Vec3::new(0.5, 80.0, 0.5), 0.0);
                    m.ai.target = Some(Who::Player);
                    let mut w = w.clone();
                    let mut p = test_player(Vec3::new(0.5, 64.0, 0.5));
                    p.creative = creative;
                    p.spectator = spectator;
                    w.player = Some(p);
                    crate::mobs::ai::drop_invalid_player_target(&mut m, &w);
                    assert_eq!(
                        m.ai.target,
                        kept.then_some(Who::Player),
                        "{species} creative={creative} spectator={spectator}"
                    );
                }),
                "vanilla data is missing"
            );
        }

        // `PhantomSweepAttackGoal.canContinueToUse` asks the gamemode, not
        // the ability: a creative player stops the sweep even with
        // invulnerable off, and an invulnerable survival player does not.
        for (creative, invulnerable, continues) in [(true, false, false), (false, true, true)] {
            assert!(
                with_test_world(&[], |w, types| {
                    let kind = Arc::new(types.types["minecraft:phantom"].clone());
                    let mut m = Mob::new(1, kind, Vec3::new(0.5, 80.0, 0.5), 0.0);
                    register(&mut m);
                    m.ai.target = Some(Who::Player);
                    m.extra.flag = true;
                    let mut w = w.clone();
                    let mut p = test_player(Vec3::new(0.5, 64.0, 0.5));
                    p.creative = creative;
                    p.invulnerable = invulnerable;
                    w.player = Some(p);
                    let mut sweep = SweepAttack {
                        scared: false,
                        cat_search: 0,
                    };
                    let mut events = Vec::new();
                    let mut test_level = crate::health::TestLevel::new(0);
                    let level = &mut test_level.level();
                    let mut cx = Cx {
                        w: &w,
                        level,
                        events: &mut events,
                    };
                    assert_eq!(
                        sweep.can_continue(&mut m, &mut cx),
                        continues,
                        "creative={creative} invulnerable={invulnerable}"
                    );
                }),
                "vanilla data is missing"
            );
        }
    }
}

#[cfg(test)]
mod anchor_save_tests {
    use super::*;
    use crate::entity_nbt::{mob_from_nbt, mob_to_nbt};
    use horizon_core::nbt::Tag;
    use std::collections::HashMap;
    use std::sync::Arc;

    /// A phantom at (0.5, 75, 0.5) with the vanilla size 2, and `anchor_pos`
    /// when it has one. `storeNullable` writes the key only for an anchor.
    fn saved_phantom(anchor: Option<[i32; 3]>) -> Tag {
        let mut fields = vec![
            ("id", Tag::String("minecraft:phantom".into())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.5_f64.to_bits()),
                    Tag::Double(75.0_f64.to_bits()),
                    Tag::Double(0.5_f64.to_bits()),
                ]),
            ),
            ("size", Tag::Int(2)),
        ];
        if let Some(anchor) = anchor {
            fields.push(("anchor_pos", Tag::IntArray(anchor.to_vec())));
        }
        Tag::compound(fields)
    }

    fn phantom_types() -> HashMap<String, Arc<crate::mobs::MobType>> {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = "minecraft:phantom".into();
        ty.species = Species::Phantom;
        [("minecraft:phantom".into(), kind)].into()
    }

    /// `Phantom.addAdditionalSaveData` writes `anchor_pos` with `storeNullable`
    /// and `readAdditionalSaveData` reads it back
    /// (`input.read("anchor_pos", BlockPos.CODEC).orElse(null)`). Horizon models
    /// the anchor in `extra.home` (vanilla's `anchorPoint`) and neither side
    /// carried it: a phantom saved and reloaded kept the anchor `register` gives
    /// every new phantom — its own position five blocks up — and circled there
    /// instead of around the anchor its save named, or around itself as vanilla
    /// does for a save with no anchor at all.
    #[test]
    fn a_phantoms_circling_anchor_survives_the_chunk_save() {
        let types = phantom_types();
        let mut m = mob_from_nbt(&saved_phantom(Some([100, 64, -40])), &types, 1, None).unwrap();
        assert_eq!(m.extra.home, Some([100, 64, -40]), "the loaded anchor");
        // `PhantomCircleAroundAnchorGoal.selectNext` flies around the anchor:
        // `anchor + (distance*cos(angle), -4 + height, distance*sin(angle))`.
        let mut circle = CircleAroundAnchor {
            distance: 10.0,
            height: 2.0,
            clockwise: 1.0,
            angle: 0.0,
        };
        circle.select_next(&mut m);
        let angle = 15.0f32.to_radians();
        let around = [
            100.0 + f64::from(10.0f32 * angle.mcos()),
            64.0 + f64::from(-4.0 + 2.0f32),
            -40.0 + f64::from(10.0f32 * angle.msin()),
        ];
        assert_eq!(
            m.extra.vector, around,
            "the circle point, 109.66 / 62 / -37.41 around the anchor"
        );
        // What the phantom circles now is what its chunk save keeps.
        m.extra.home = Some([9, 70, -3]);
        let source = saved_phantom(Some([100, 64, -40]));
        let saved = mob_to_nbt(&m, [0; 4], Some(&source), None, |_| None);
        assert_eq!(
            saved.get("anchor_pos"),
            Some(&Tag::IntArray(vec![9, 70, -3]))
        );
        // A phantom with no anchor: `orElse(null)` on the way in, and no
        // `anchor_pos` on the way out even when the loaded save had one.
        let mut loose = mob_from_nbt(&saved_phantom(None), &types, 2, None).unwrap();
        assert_eq!(loose.extra.home, None, "a save without anchor_pos");
        loose.extra.home = None;
        let stale = saved_phantom(Some([100, 64, -40]));
        let saved = mob_to_nbt(&loose, [0; 4], Some(&stale), None, |_| None);
        assert_eq!(saved.get("anchor_pos"), None, "no anchor, no key");
    }

    #[test]
    fn a_phantoms_look_control_keeps_the_flight_pitch() {
        let types = phantom_types();
        let mut m = mob_from_nbt(&saved_phantom(None), &types, 3, None).unwrap();
        // `PhantomLookControl.tick` is empty, unlike `LookControl.tick`.
        m.head_pitch = -22.0;
        m.look_control_tick();
        assert_eq!(m.head_pitch, -22.0);
    }
}
