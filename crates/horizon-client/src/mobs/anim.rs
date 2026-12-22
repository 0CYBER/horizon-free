//! Model animation: ports of each vanilla `EntityModel.setupAnim` family
//! (quadrupeds, humanoids, creepers, spiders, chickens...) applied to a map of
//! part poses before the model is drawn.
use super::{Mob, Part, keyframes::AnimationState, living::wrap};
use crate::first_person::SwingAnimation;
use horizon_core::geometry::trig::Mth;
use horizon_core::use_animation::UseAnimation;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_6, PI};

/// The setupAnim implementation a model uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anim {
    Nautilus,
    HappyGhast,
    Sniffer,
    Breeze,
    Warden,
    Allay,
    Creaking,
    Camel,
    Wither,
    Vex,
    Ravager,
    Guardian,
    Shulker,
    Quadruped,
    Sheep,
    Chicken,
    Zombie,
    Drowned,
    ZombieVillager,
    Skeleton,
    Creeper,
    Spider,
    Enderman,
    Silverfish,
    Slime,
    MagmaCube,
    Witch,
    Villager,
    IronGolem,
    SnowGolem,
    CopperGolem,
    Illager,
    Piglin,
    ZombifiedPiglin,
    Hoglin,
    Wolf,
    Feline,
    Fox,
    Rabbit,
    Horse,
    Llama,
    Goat,
    Panda,
    PolarBear,
    Parrot,
    Bee,
    Turtle,
    Armadillo,
    Frog,
    Axolotl,
    Squid,
    Fish,
    Pufferfish,
    Dolphin,
    Bat,
    Phantom,
    Ghast,
    Blaze,
    Strider,
    /// The humanoid model of the earlier simple renderer.
    Humanoid {
        zombie_arms: bool,
    },
}
/// Client-side animation clocks advanced each tick.
#[derive(Clone, Debug, Default)]
pub struct AnimState {
    pub attack_anim: f32,
    pub attack_anim_o: f32,
    pub flap: f32,
    pub flap_o: f32,
    pub flap_speed: f32,
    pub flap_speed_o: f32,
    pub flapping: f32,
    /// Generic per-species keyframe animation states.
    pub states: [AnimationState; 6],
    /// Per-species animation values (tail wag, squid tentacles, squish...)
    /// with their previous-tick copies for interpolation.
    pub v: [f32; 8],
    pub vo: [f32; 8],
    /// The running swing's own animation (`SwingState.currentSwing.animation()`):
    /// the base duration and type a `ClientboundSwingAnimationPacket` names.
    pub swing_animation: SwingAnimation,
}
impl AnimState {
    pub fn begin_tick(&mut self) {
        self.attack_anim_o = self.attack_anim;
        self.vo = self.v;
    }
    /// Interpolated value `i` at the render partial tick.
    pub fn lerp(&self, i: usize, partial: f32) -> f32 {
        self.vo[i] + (self.v[i] - self.vo[i]) * partial
    }
    pub fn end_tick(&mut self, _swinging: bool) {}
}
/// A part name as `Poses` keys it: its Fx hash, so filling a pose map allocates
/// nothing (a mob farm resets one per layer per mob each frame). Names are short
/// and few per model; `no_two_part_names_share_a_key` checks every vanilla model.
#[inline]
pub(crate) fn key(name: &str) -> u64 {
    use std::hash::Hasher;
    let mut h = crate::fast_hash::FxHasher::default();
    h.write(name.as_bytes());
    // The length too, so "a" and "a\0" differ (str's own Hash adds a terminator).
    h.write_usize(name.len());
    h.finish()
}
/// Part poses for one draw, keyed by part name.
///
/// Vanilla mob models have ~6–25 parts, so storing parallel dense vectors keeps
/// the entire key table in 1–2 cache lines and avoids hash-table probing and
/// clearing on every mob each frame.
#[derive(Default)]
pub struct Poses {
    keys: Vec<u64>,
    values: Vec<[f32; 9]>,
    /// Non-zero when `keys` matches a `skin::Stored` model's precomputed slot
    /// order, enabling O(1) indexed reads during GPU skinning walks.
    table_id: u64,
    dummy: [f32; 9],
    /// Parts with `skipDraw` set: their own cubes are not drawn, children are.
    /// Slots `< 64` live in `skipped_mask`; higher slots or keys absent from
    /// `keys` spill to `skipped_overflow`.
    skipped_mask: u64,
    skipped_overflow: Vec<u64>,
    /// Parts with `visible` cleared: neither they nor their children draw.
    /// Slots `< 64` live in `hidden_mask`; higher slots spill to `hidden_overflow`.
    hidden_mask: u64,
    hidden_overflow: Vec<u64>,
    /// Names this content: a fresh number at each change, kept by copies
    /// ([`Poses::version`]). Materialized lazily so per-bone setters avoid
    /// atomic increments.
    version: std::cell::Cell<u64>,
    dirty: std::cell::Cell<bool>,
}
impl Clone for Poses {
    fn clone(&self) -> Self {
        let version = self.version();
        Self {
            keys: self.keys.clone(),
            values: self.values.clone(),
            table_id: self.table_id,
            dummy: self.dummy,
            skipped_mask: self.skipped_mask,
            skipped_overflow: self.skipped_overflow.clone(),
            hidden_mask: self.hidden_mask,
            hidden_overflow: self.hidden_overflow.clone(),
            version: std::cell::Cell::new(version),
            dirty: std::cell::Cell::new(false),
        }
    }
}
/// Per-thread base for [`Poses::version`] so version bumps need no atomics.
static NEXT_THREAD_BASE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
thread_local! {
    /// Spare `Poses` for [`Poses::pooled`].
    static POOL: std::cell::RefCell<Vec<Poses>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Thread-local monotonic version counter seeded with a unique high prefix.
    static LOCAL_VERSION: std::cell::Cell<u64> = std::cell::Cell::new(
        NEXT_THREAD_BASE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) << 40
    );
}
#[inline]
fn next_version() -> u64 {
    LOCAL_VERSION.with(|cell| {
        let v = cell.get().wrapping_add(1);
        cell.set(v);
        v
    })
}
/// A [`Poses`] from this thread's pool, given back when dropped.
pub struct PooledPoses(Poses);
impl std::ops::Deref for PooledPoses {
    type Target = Poses;
    fn deref(&self) -> &Poses {
        &self.0
    }
}
impl std::ops::DerefMut for PooledPoses {
    fn deref_mut(&mut self) -> &mut Poses {
        &mut self.0
    }
}
impl Drop for PooledPoses {
    fn drop(&mut self) {
        let poses = std::mem::take(&mut self.0);
        // A few per thread: a mob's body and layers, a rider's.
        let _ = POOL.try_with(|pool| {
            let mut pool = pool.borrow_mut();
            if pool.len() < 8 {
                pool.push(poses);
            }
        });
    }
}
impl Poses {
    pub fn new(model: &Part) -> Self {
        let mut poses = Self::default();
        poses.reset(model);
        poses
    }
    #[cfg(test)]
    fn from_entries<'a>(entries: impl IntoIterator<Item = (&'a str, [f32; 9])>) -> Self {
        let mut poses = Self::default();
        for (name, pose) in entries {
            let k = key(name);
            if !poses.keys.contains(&k) {
                poses.keys.push(k);
                poses.values.push(pose);
            }
        }
        poses
    }
    /// Spare `Poses` of an earlier draw on this thread, to fill with `reset` or
    /// `copy_from` before use: a mob farm poses every mob each frame, and fresh
    /// buffers grow part by part.
    pub fn pooled() -> PooledPoses {
        PooledPoses(
            POOL.try_with(|pool| pool.borrow_mut().pop())
                .ok()
                .flatten()
                .unwrap_or_default(),
        )
    }
    /// Names the content: two `Poses` with the same version pose every part
    /// alike (one is a copy of the other, neither changed since). A draw of
    /// the same model under the same matrix with the same version can reuse
    /// the first's part matrices (`skin::Skin::draw`).
    #[inline]
    pub fn version(&self) -> u64 {
        if self.dirty.get() {
            self.version.set(next_version());
            self.dirty.set(false);
        }
        self.version.get()
    }
    #[inline]
    fn changed(&mut self) {
        self.dirty.set(true);
    }
    #[inline]
    fn find(&self, k: u64) -> Option<usize> {
        self.keys.iter().position(|&x| x == k)
    }
    /// Makes this a copy of `other`, keeping this one's capacity.
    pub fn copy_from(&mut self, other: &Poses) {
        let v = other.version();
        self.keys.clear();
        self.keys.extend_from_slice(&other.keys);
        self.values.clear();
        self.values.extend_from_slice(&other.values);
        self.table_id = other.table_id;
        self.dummy = other.dummy;
        self.skipped_mask = other.skipped_mask;
        self.skipped_overflow.clear();
        self.skipped_overflow
            .extend_from_slice(&other.skipped_overflow);
        self.hidden_mask = other.hidden_mask;
        self.hidden_overflow.clear();
        self.hidden_overflow
            .extend_from_slice(&other.hidden_overflow);
        self.version.set(v);
        self.dirty.set(false);
    }
    /// Refills this from a `skin::Stored` model's precomputed `putIfAbsent`
    /// table, avoiding tree traversal and part-name hashing.
    #[inline]
    pub(crate) fn reset_from_table(&mut self, table_id: u64, keys: &[u64], values: &[[f32; 9]]) {
        self.keys.clear();
        self.keys.extend_from_slice(keys);
        self.values.clear();
        self.values.extend_from_slice(values);
        self.table_id = table_id;
        self.dummy = [0.0; 9];
        self.skipped_mask = 0;
        self.skipped_overflow.clear();
        self.hidden_mask = 0;
        self.hidden_overflow.clear();
        self.changed();
    }
    #[inline]
    pub(crate) fn table_id(&self) -> u64 {
        self.table_id
    }
    #[inline]
    pub(crate) fn value_at(&self, slot: usize) -> [f32; 9] {
        self.values[slot]
    }
    #[inline]
    pub(crate) fn pose_by_key(&self, k: u64, default: [f32; 9]) -> [f32; 9] {
        match self.find(k) {
            Some(i) => self.values[i],
            None => default,
        }
    }
    #[inline]
    pub(crate) fn is_hidden_slot(&self, slot: usize, k: u64) -> bool {
        if self.hidden_mask == 0 && self.hidden_overflow.is_empty() {
            return false;
        }
        if slot < 64 {
            (self.hidden_mask & (1u64 << slot)) != 0
        } else {
            self.hidden_overflow.contains(&k)
        }
    }
    #[inline]
    pub(crate) fn is_hidden_key(&self, k: u64) -> bool {
        if self.hidden_mask == 0 && self.hidden_overflow.is_empty() {
            return false;
        }
        match self.find(k) {
            Some(slot) if slot < 64 => (self.hidden_mask & (1u64 << slot)) != 0,
            _ => self.hidden_overflow.contains(&k),
        }
    }
    #[inline]
    pub(crate) fn is_skipped_slot(&self, slot: usize, k: u64) -> bool {
        if self.skipped_mask == 0 && self.skipped_overflow.is_empty() {
            return false;
        }
        if slot < 64 {
            (self.skipped_mask & (1u64 << slot)) != 0
        } else {
            self.skipped_overflow.contains(&k)
        }
    }
    #[inline]
    pub(crate) fn is_skipped_key(&self, k: u64) -> bool {
        if self.skipped_mask == 0 && self.skipped_overflow.is_empty() {
            return false;
        }
        if let Some(slot) = self.find(k)
            && slot < 64
        {
            return (self.skipped_mask & (1u64 << slot)) != 0;
        }
        self.skipped_overflow.contains(&k)
    }
    /// Refills this for another model, keeping the buffers' capacity:
    /// a mob draws its body and every equipment layer each frame.
    pub fn reset(&mut self, model: &Part) {
        fn walk(p: &Part, keys: &mut Vec<u64>, values: &mut Vec<[f32; 9]>) {
            // ModelPart.createPartLookup fills its map with putIfAbsent: the first part keeps a name.
            let k = key(&p.name);
            if !keys.contains(&k) {
                keys.push(k);
                values.push(p.pose);
            }
            for c in &p.children {
                walk(c, keys, values);
            }
        }
        self.keys.clear();
        self.values.clear();
        self.table_id = 0;
        self.dummy = [0.0; 9];
        self.skipped_mask = 0;
        self.skipped_overflow.clear();
        self.hidden_mask = 0;
        self.hidden_overflow.clear();
        walk(model, &mut self.keys, &mut self.values);
        self.changed();
    }
    #[inline]
    pub fn get(&mut self, name: &str) -> &mut [f32; 9] {
        self.changed();
        match self.find(key(name)) {
            Some(i) => &mut self.values[i],
            None => &mut self.dummy,
        }
    }
    /// The pose of the part named `name`, when the model has one.
    #[inline]
    pub fn pose_of(&self, name: &str) -> Option<[f32; 9]> {
        self.find(key(name)).map(|i| self.values[i])
    }
    #[inline]
    pub fn pose(&self, part: &Part) -> [f32; 9] {
        self.pose_by_key(key(&part.name), part.pose)
    }
    pub fn skip_draw(&mut self, name: &str) {
        let k = key(name);
        let changed = match self.find(k) {
            Some(slot) if slot < 64 => {
                let bit = 1u64 << slot;
                let fresh = (self.skipped_mask & bit) == 0;
                self.skipped_mask |= bit;
                fresh
            }
            _ => {
                if self.skipped_overflow.contains(&k) {
                    false
                } else {
                    self.skipped_overflow.push(k);
                    true
                }
            }
        };
        if changed {
            self.changed();
        }
    }
    #[inline]
    pub fn skips(&self, part: &Part) -> bool {
        self.skips_named(&part.name)
    }
    /// `skips` by the part's name.
    #[inline]
    pub fn skips_named(&self, name: &str) -> bool {
        if self.skipped_mask == 0 && self.skipped_overflow.is_empty() {
            return false;
        }
        self.is_skipped_key(key(name))
    }
    #[inline]
    pub fn has(&self, name: &str) -> bool {
        self.find(key(name)).is_some()
    }
    #[inline]
    pub fn xrot(&mut self, n: &str, v: f32) {
        self.get(n)[3] = v;
    }
    #[inline]
    pub fn yrot(&mut self, n: &str, v: f32) {
        self.get(n)[4] = v;
    }
    #[inline]
    pub fn zrot(&mut self, n: &str, v: f32) {
        self.get(n)[5] = v;
    }
    /// `ModelPart.visible = v`; a hidden part and its children do not draw.
    pub fn visible(&mut self, n: &str, v: bool) {
        let k = key(n);
        let changed = if v {
            match self.find(k) {
                Some(slot) if slot < 64 => {
                    let bit = 1u64 << slot;
                    let was = (self.hidden_mask & bit) != 0;
                    self.hidden_mask &= !bit;
                    was
                }
                _ => {
                    if let Some(pos) = self.hidden_overflow.iter().position(|&x| x == k) {
                        self.hidden_overflow.swap_remove(pos);
                        true
                    } else {
                        false
                    }
                }
            }
        } else {
            match self.find(k) {
                Some(slot) if slot < 64 => {
                    let bit = 1u64 << slot;
                    let fresh = (self.hidden_mask & bit) == 0;
                    self.hidden_mask |= bit;
                    fresh
                }
                Some(_) => {
                    if self.hidden_overflow.contains(&k) {
                        false
                    } else {
                        self.hidden_overflow.push(k);
                        true
                    }
                }
                None => false,
            }
        };
        if changed {
            self.changed();
        }
    }
    #[inline]
    pub fn is_hidden(&self, part: &Part) -> bool {
        self.is_hidden_named(&part.name)
    }
    /// `is_hidden` by the part's name.
    #[inline]
    pub fn is_hidden_named(&self, name: &str) -> bool {
        if self.hidden_mask == 0 && self.hidden_overflow.is_empty() {
            return false;
        }
        self.is_hidden_key(key(name))
    }
}
/// The LivingEntityRenderState values setupAnim reads.
#[derive(Clone, Copy, Debug)]
pub struct State {
    pub pos: f32,
    pub speed: f32,
    pub age: f32,
    /// Head yaw relative to the body, degrees.
    pub y_rot: f32,
    /// Head pitch, degrees.
    pub x_rot: f32,
    pub swing: f32,
    pub baby: bool,
    pub partial: f32,
}
/// `LivingEntityRenderer.isEntityUpsideDown`: named Dinnerbone or Grumm.
pub fn upside_down(m: &Mob) -> bool {
    matches!(m.custom_name.as_deref(), Some("Dinnerbone" | "Grumm"))
}
/// `WalkAnimationState.position(partial)`: babies' legs move 3 times as far.
pub fn walk_position(m: &Mob, alpha: f32) -> f32 {
    (m.limb_position - m.limb_speed * (1.0 - alpha)) * if m.is_baby() { 3.0 } else { 1.0 }
}
/// `LivingEntityRenderer.extractRenderState`'s `bodyRot` (`solveBodyRot`):
/// the rider of a living vehicle is drawn from the vehicle's body and its own
/// head, any other mob from its own body.
pub fn body_rot(m: &Mob, alpha: f32) -> f32 {
    match m.extra.vehicle_body.filter(|v| m.extra.mount == Some(v.0)) {
        Some((_, before, now)) => {
            let head = m.previous_head_yaw + wrap(m.head_yaw - m.previous_head_yaw) * alpha;
            super::riders::solve_body_rot(head, before + wrap(now - before) * alpha)
        }
        None => m.previous_body_yaw + wrap(m.body_yaw - m.previous_body_yaw) * alpha,
    }
}
pub fn state(m: &Mob, alpha: f32) -> State {
    let body = body_rot(m, alpha);
    let head = m.previous_head_yaw + wrap(m.head_yaw - m.previous_head_yaw) * alpha;
    let mut swing = m.anim.attack_anim - m.anim.attack_anim_o;
    if swing < 0.0 {
        swing += 1.0;
    }
    let swing = m.anim.attack_anim_o + swing * alpha;
    // LivingEntityRenderer.extractRenderState: riding motion is not walking.
    let walking = m.alive() && !m.extra.passenger;
    State {
        pos: if walking {
            walk_position(m, alpha)
        } else {
            0.0
        },
        speed: if walking {
            (m.previous_limb_speed + (m.limb_speed - m.previous_limb_speed) * alpha).min(1.0)
        } else {
            0.0
        },
        age: m.age as f32 + alpha,
        y_rot: wrap(head - body),
        x_rot: m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha,
        swing,
        baby: m.is_baby(),
        partial: alpha,
    }
}
fn head(p: &mut Poses, s: &State) {
    p.xrot("head", s.x_rot.to_radians());
    p.yrot("head", s.y_rot.to_radians());
}
/// QuadrupedModel.setupAnim
pub(super) fn quadruped(p: &mut Poses, s: &State) {
    head(p, s);
    let (pos, sp) = (s.pos, s.speed);
    p.xrot("right_hind_leg", (pos * 0.6662).mcos() * 1.4 * sp);
    p.xrot("left_hind_leg", (pos * 0.6662 + PI).mcos() * 1.4 * sp);
    p.xrot("right_front_leg", (pos * 0.6662 + PI).mcos() * 1.4 * sp);
    p.xrot("left_front_leg", (pos * 0.6662).mcos() * 1.4 * sp);
}
/// AnimationUtils.bobModelPart
fn bob(p: &mut Poses, n: &str, age: f32, scale: f32) {
    let q = p.get(n);
    q[5] += scale * ((age * 0.09).mcos() * 0.05 + 0.05);
    q[3] += scale * ((age * 0.067).msin() * 0.05);
}
pub use horizon_core::arm_pose::ArmPose;
/// Whether this renderer extracts `HumanoidRenderState` arm poses.
pub fn extracts_humanoid(m: &Mob) -> bool {
    matches!(
        m.kind.anim,
        Anim::Zombie
            | Anim::Drowned
            | Anim::ZombieVillager
            | Anim::ZombifiedPiglin
            | Anim::Skeleton
            | Anim::Piglin
            | Anim::Humanoid { .. }
    )
}

/// Select the main/off-hand poses without dispatching hooks or allocating.
/// `declared` contains item declarations or the gameplay hook's replacements.
pub fn humanoid_arm_poses(m: &Mob, declared: [Option<ArmPose>; 2], swing: f32) -> [ArmPose; 2] {
    let player = matches!(m.kind.anim, Anim::Humanoid { zombie_arms: false });
    if !player {
        let default = if m.kind.anim == Anim::Skeleton
            && m.extra.main_hand_id() == Some("minecraft:bow")
            && m.ai.aggressive
        {
            ArmPose::Bow
        } else if m.kind.anim == Anim::Drowned
            && m.ai.aggressive
            && m.extra.main_hand_id() == Some("minecraft:trident")
        {
            ArmPose::ThrowTrident
        } else if m.kind.anim != Anim::Skeleton
            && m.extra
                .main_hand_id()
                .and_then(crate::spear::Kinetic::of)
                .is_some()
        {
            ArmPose::Spear
        } else {
            ArmPose::Empty
        };
        let main = m.extra.main_hand_id().and(declared[0]).unwrap_or(default);
        let off = if main.affects_offhand() {
            ArmPose::Empty
        } else {
            m.extra
                .off_hand_id()
                .and(declared[1])
                .unwrap_or(ArmPose::Empty)
        };
        return [main, off];
    }
    let using_main = m.extra.using_item > 0 && !m.extra.using_off_hand;
    let using_off = m.extra.using_item > 0 && m.extra.using_off_hand;
    // AvatarRenderer.getArmPose: an arm holding a spear (at rest too).
    let spear_in = |hand: Option<&str>| hand.and_then(crate::spear::Kinetic::of);
    let (main_spear, off_spear) = (
        spear_in(m.extra.main_hand_id()),
        spear_in(m.extra.off_hand_id()),
    );
    // AvatarRenderer.getArmPose: a loaded crossbow is held up, an item in
    // use poses its arm by its use animation, a spear is held out.
    let hand_pose = |held: Option<&str>, declared: Option<ArmPose>, using: bool, spear: bool| match (
        held, declared,
    ) {
        (None, _) => ArmPose::Empty,
        // A mod item's `arm_pose` replaces what the item would do.
        (Some(_), Some(declared)) => declared,
        (Some("minecraft:crossbow"), None) if m.extra.charged && swing == 0.0 => {
            ArmPose::CrossbowHold
        }
        (Some(_), None) => match using.then_some(m.extra.use_animation) {
            Some(UseAnimation::Block) => ArmPose::Block,
            Some(UseAnimation::Bow) => ArmPose::Bow,
            Some(UseAnimation::Trident) => ArmPose::ThrowTrident,
            Some(UseAnimation::Crossbow) => ArmPose::CrossbowCharge,
            Some(UseAnimation::Spyglass) => ArmPose::Spyglass,
            Some(UseAnimation::TootHorn) => ArmPose::TootHorn,
            Some(UseAnimation::Brush) => ArmPose::Brush,
            Some(UseAnimation::Spear) => ArmPose::Spear,
            _ if spear => ArmPose::Spear,
            _ => ArmPose::Item,
        },
    };
    let pose = hand_pose(
        m.extra.main_hand_id(),
        declared[0],
        using_main,
        main_spear.is_some(),
    );
    let off = if !pose.affects_offhand() {
        hand_pose(
            m.extra.off_hand_id(),
            declared[1],
            using_off,
            off_spear.is_some(),
        )
    } else {
        ArmPose::Empty
    };
    [pose, off]
}

/// HumanoidModel.setupAnim with empty hands (endermen).
/// Passes `isPassenger` so a seated enderman keeps the humanoid riding pose
/// (vanilla EndermanModel.setupAnim calls super first, then halves/clamps xRot).
pub fn humanoid_pub(p: &mut Poses, s: &State, m: &Mob) {
    let mut h = Hum::new(ArmPose::Empty, ArmPose::Empty);
    h.passenger = m.extra.passenger;
    humanoid(p, s, &h);
}
/// `AnimationUtils.swingWeaponDown`: the main arm swings down, the other
/// one hangs and bobs.
pub(super) fn swing_weapon_down(p: &mut Poses, swing: f32, age: f32, left_main: bool) {
    let attack2 = (swing * PI).msin();
    let attack = ((1.0 - (1.0 - swing) * (1.0 - swing)) * PI).msin();
    let (main, off) = if left_main {
        ("left_arm", "right_arm")
    } else {
        ("right_arm", "left_arm")
    };
    p.zrot("right_arm", 0.0);
    p.zrot("left_arm", 0.0);
    p.yrot("right_arm", PI / 20.0);
    p.yrot("left_arm", -PI / 20.0);
    p.xrot(main, -1.884_955_8 + (age * 0.09).mcos() * 0.15);
    p.xrot(off, -0.0 + (age * 0.19).mcos() * 0.5);
    p.get(main)[3] += attack2 * 2.2 - attack * 0.4;
    p.get(off)[3] += attack2 * 1.2 - attack * 0.4;
    bob(p, "right_arm", age, 1.0);
    bob(p, "left_arm", age, -1.0);
}
/// What `HumanoidModel.setupAnim` reads besides the walk and head inputs.
#[derive(Clone, Copy, Debug)]
pub struct Hum {
    pub right: ArmPose,
    pub left: ArmPose,
    pub crouching: bool,
    /// The 1.8.9 crouch pose instead of vanilla's (off unless the game
    /// set it from the PvP & HUD option; see [`set_legacy_crouch_pose`]).
    pub legacy_crouch: bool,
    pub passenger: bool,
    pub fall_flying: bool,
    pub fly_speed_scale: f32,
    /// `Some(aggressive)` for `ZombieModel`-style `animateZombieArms`.
    pub zombie: Option<bool>,
    /// The main hand holds something (`getMainHandItemStack() != EMPTY`).
    pub holding: bool,
    /// `maxCrossbowChargeDuration`, `ticksUsingItem`.
    pub charge: (f32, f32),
    /// `PiglinModel.setupAttackAnimation`: swing a held weapon down.
    pub weapon_swing: bool,
    /// `swimAmount` at this frame.
    pub swim: f32,
    /// `isUsingItem`: the swim stroke leaves the arms alone.
    pub using_item: bool,
    /// The arm the current swing moves (`Some(true)` for the right one).
    pub swing_right_arm: Option<bool>,
    /// The swing is a STAB (`SwingAnimationType` 2): a spear's jab.
    pub stab: bool,
    /// `mainArm` is the left one (`Mob.isLeftHanded`): a mob's swing uses it.
    pub left_main: bool,
    /// The spear each arm (right, left) holds, and how long that arm has
    /// been using it (`ticksUsingItem(arm)`, 0 when it is not).
    pub spear: [Option<crate::spear::Kinetic>; 2],
    pub spear_ticks: [f32; 2],
}
impl Hum {
    pub fn new(right: ArmPose, left: ArmPose) -> Self {
        Self {
            right,
            left,
            crouching: false,
            legacy_crouch: false,
            passenger: false,
            fall_flying: false,
            fly_speed_scale: 1.0,
            zombie: None,
            holding: false,
            charge: (0.0, 0.0),
            weapon_swing: false,
            swim: 0.0,
            using_item: false,
            swing_right_arm: None,
            stab: false,
            left_main: false,
            spear: [None; 2],
            spear_ticks: [0.0; 2],
        }
    }
}
/// Kinetic data belongs to the physical arm holding the item, including a mob's off hand.
pub(super) fn humanoid_spears(m: &Mob, h: &mut Hum, partial: f32) {
    let main_side = usize::from(m.main_arm_left());
    h.spear[main_side] = m.extra.main_hand_id().and_then(crate::spear::Kinetic::of);
    h.spear[1 - main_side] = m.extra.off_hand_id().and_then(crate::spear::Kinetic::of);
    if m.extra.using_item > 0 {
        let using_side = if m.extra.using_off_hand {
            1 - main_side
        } else {
            main_side
        };
        h.spear_ticks[using_side] = m.extra.using_item as f32 + partial;
    }
}

/// `AnimationUtils.animateCrossbowHold`.
pub(super) fn crossbow_hold(p: &mut Poses, hx: f32, hy: f32, in_right: bool) {
    let (hold, shoot) = if in_right {
        ("right_arm", "left_arm")
    } else {
        ("left_arm", "right_arm")
    };
    p.yrot(hold, if in_right { -0.3 } else { 0.3 } + hy);
    p.yrot(shoot, if in_right { 0.6 } else { -0.6 } + hy);
    p.xrot(hold, -PI / 2.0 + hx + 0.1);
    p.xrot(shoot, -1.5 + hx);
}
/// `AnimationUtils.animateCrossbowCharge`.
pub(super) fn crossbow_charge(p: &mut Poses, max: f32, ticks: f32, in_right: bool) {
    let (hold, pull) = if in_right {
        ("right_arm", "left_arm")
    } else {
        ("left_arm", "right_arm")
    };
    p.yrot(hold, if in_right { -0.8 } else { 0.8 });
    p.xrot(hold, -0.970_796_35);
    p.xrot(pull, -0.970_796_35);
    let use_ticks = ticks.clamp(0.0, max);
    let alpha = use_ticks / max;
    let lerp = |a: f32, p0: f32, p1: f32| p0 + a * (p1 - p0);
    p.yrot(
        pull,
        lerp(alpha, 0.4, 0.85) * if in_right { 1.0 } else { -1.0 },
    );
    let x = lerp(alpha, p.get(pull)[3], -PI / 2.0);
    p.xrot(pull, x);
}
/// `HumanoidModel.SPYGLASS_ARM_ROT_X`.
const SPYGLASS_ARM_ROT_X: f32 = 1.919_862_2;
/// `HumanoidModel.poseRightArm` / `poseLeftArm`.
#[path = "anim/custom_arm_pose.rs"]
mod custom_arm_pose;

fn pose_arm(p: &mut Poses, pose: ArmPose, right: bool, h: &Hum) {
    let arm = if right { "right_arm" } else { "left_arm" };
    let (hx, hy) = (p.get("head")[3], p.get("head")[4]);
    match pose {
        ArmPose::Custom { angles, .. } => custom_arm_pose::apply(p, angles),
        ArmPose::Empty => p.yrot(arm, 0.0),
        ArmPose::Item => {
            let x = p.get(arm)[3];
            p.xrot(arm, x * 0.5 - PI / 10.0);
            p.yrot(arm, 0.0);
        }
        // Vanilla's BRUSH case: the ITEM pose with twice the drop.
        ArmPose::Brush => {
            let x = p.get(arm)[3];
            p.xrot(arm, x * 0.5 - PI / 5.0);
            p.yrot(arm, 0.0);
        }
        ArmPose::Block => {
            let x = p.get(arm)[3] * 0.5 - 0.942_477_9 + hx.clamp(-1.396_263_4, 0.436_332_32);
            p.xrot(arm, x);
            p.yrot(
                arm,
                if right { -FRAC_PI_6 } else { FRAC_PI_6 } + hy.clamp(-FRAC_PI_6, FRAC_PI_6),
            );
        }
        ArmPose::Bow => {
            p.yrot("right_arm", -0.1 + hy - if right { 0.0 } else { 0.4 });
            p.yrot("left_arm", 0.1 + hy + if right { 0.4 } else { 0.0 });
            p.xrot("right_arm", -PI / 2.0 + hx);
            p.xrot("left_arm", -PI / 2.0 + hx);
        }
        ArmPose::ThrowTrident => {
            let x = p.get(arm)[3];
            p.xrot(arm, x * 0.5 - PI);
            p.yrot(arm, 0.0);
        }
        ArmPose::Spyglass => {
            let crouch = if h.crouching { 0.261_799_4 } else { 0.0 };
            p.xrot(arm, (hx - SPYGLASS_ARM_ROT_X - crouch).clamp(-2.4, 3.3));
            p.yrot(arm, hy + if right { -0.261_799_4 } else { 0.261_799_4 });
        }
        ArmPose::TootHorn => {
            p.xrot(arm, hx.clamp(-1.2, 1.2) - 1.483_529_8);
            p.yrot(arm, hy + if right { -FRAC_PI_6 } else { FRAC_PI_6 });
        }
        ArmPose::CrossbowHold => crossbow_hold(p, hx, hy, right),
        ArmPose::CrossbowCharge => crossbow_charge(p, h.charge.0, h.charge.1, right),
        // SpearAnimations.thirdPersonHandUse.
        ArmPose::Spear => {
            let side = usize::from(!right);
            let Some(kinetic) = h.spear[side] else {
                return;
            };
            let (x, y, z) = crate::spear::third_person_arm(
                &kinetic,
                h.spear_ticks[side],
                right,
                (hx, hy),
                h.fall_flying || h.swim > 0.0,
            );
            p.xrot(arm, x);
            p.yrot(arm, y);
            p.get(arm)[5] += z;
        }
    }
}
/// Whether crouching humanoids take the 1.8.9 pose instead of vanilla's:
/// the PvP & HUD option, set by the game each tick (Game::tick_fov), off
/// by default so a harness or a plain client poses exactly as vanilla.
/// The flag and the 1.8.9 offsets live in [`super::crouch_pose`]; the PvP
/// & HUD option only reaches it through `horizon-extras` (the game crate),
/// so a plain client or a harness never turns it on.
pub use crate::mobs::crouch_pose::{
    attachment_y as legacy_crouch_attachment_y, attachment_y_for as legacy_crouch_attachment_y_for,
    enabled as legacy_crouch_pose, set as set_legacy_crouch_pose,
};
/// The crouch branch's part offsets, in model units: the body pitch, the
/// arms' added pitch, and each part's added y and z. Vanilla 26.3's
/// HumanoidModel.setupAnim crouch branch, or 1.8.9's ModelBiped
/// (bipedBody.rotateAngleX = 0.5, arms += 0.4, legs at y 9 / z 4, head
/// at y 1, against bases y 12 / 0) when legacy holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CrouchOffsets {
    pub body_xrot: f32,
    pub arm_xrot: f32,
    pub leg_y: f32,
    pub leg_z: f32,
    pub head_y: f32,
    pub body_y: f32,
    pub arm_y: f32,
}
/// CrouchOffsets for the vanilla or the 1.8.9 crouch pose.
pub(super) fn crouch_offsets(legacy: bool) -> CrouchOffsets {
    if legacy {
        return crate::mobs::crouch_pose::offsets();
    }
    CrouchOffsets {
        body_xrot: 0.5,
        arm_xrot: 0.4,
        leg_y: 0.0,
        leg_z: 4.0,
        head_y: 4.2,
        body_y: 3.2,
        arm_y: 3.2,
    }
}
/// `HumanoidModel.setupAnim` (and `ZombieModel.setupAttackAnimation`).
pub(super) fn humanoid(p: &mut Poses, s: &State, h: &Hum) {
    head(p, s);
    if h.fall_flying {
        p.xrot("head", -std::f32::consts::FRAC_PI_4);
    }
    let (pos, sp) = (s.pos, s.speed / h.fly_speed_scale);
    p.xrot("right_arm", (pos * 0.6662 + PI).mcos() * 2.0 * sp * 0.5);
    p.xrot("left_arm", (pos * 0.6662).mcos() * 2.0 * sp * 0.5);
    p.xrot("right_leg", (pos * 0.6662).mcos() * 1.4 * sp);
    p.xrot("left_leg", (pos * 0.6662 + PI).mcos() * 1.4 * sp);
    p.yrot("right_leg", 0.005);
    p.yrot("left_leg", -0.005);
    p.zrot("right_leg", 0.005);
    p.zrot("left_leg", -0.005);
    if h.passenger {
        p.get("right_arm")[3] += -PI / 5.0;
        p.get("left_arm")[3] += -PI / 5.0;
        p.xrot("right_leg", -1.413_716_7);
        p.yrot("right_leg", PI / 10.0);
        p.zrot("right_leg", 0.078_539_82);
        p.xrot("left_leg", -1.413_716_7);
        p.yrot("left_leg", -PI / 10.0);
        p.zrot("left_leg", -0.078_539_82);
    }
    // The main arm is the right one: the off-hand pose goes first unless it
    // needs both hands.
    for right in horizon_core::arm_pose::application_order(h.right, h.left)
        .into_iter()
        .flatten()
    {
        pose_arm(p, if right { h.right } else { h.left }, right, h);
    }
    // setupAttackAnimation: a WHACK or STAB swing of the swinging hand's arm.
    let hx = p.get("head")[3];
    let swing = s.swing;
    let swing_left = h.swing_right_arm.map_or(h.left_main, |right| !right);
    if swing > 0.0 && h.weapon_swing {
        swing_weapon_down(p, swing, s.age, h.left_main);
    } else if swing > 0.0 {
        let mut body_y = (swing.sqrt() * PI * 2.0).msin() * 0.2;
        if swing_left {
            body_y = -body_y;
        }
        p.yrot("body", body_y);
        let age_scale = if s.baby { 0.5 } else { 1.0 };
        {
            let r = p.get("right_arm");
            r[2] = body_y.msin() * 5.0 * age_scale;
            r[0] = -body_y.mcos() * 5.0 * age_scale;
        }
        {
            let l = p.get("left_arm");
            l[2] = -body_y.msin() * 5.0 * age_scale;
            l[0] = body_y.mcos() * 5.0 * age_scale;
        }
        let arm = if swing_left { "left_arm" } else { "right_arm" };
        if h.stab {
            // SpearAnimations.thirdPersonAttackHand: the arms keep their turn.
            p.get(arm)[3] += crate::spear::third_person_attack_arm(swing);
        } else {
            p.get("right_arm")[4] += body_y;
            p.get("left_arm")[4] += body_y;
            p.get("left_arm")[3] += body_y;
            // Ease.outQuart
            let eased = 1.0 - (1.0 - swing).powi(4);
            let aa = (eased * PI).msin();
            let bb = (swing * PI).msin() * -(hx - 0.7) * 0.75;
            let r = p.get(arm);
            r[3] -= aa * 1.2 + bb;
            r[4] += body_y * 2.0;
            r[5] += (swing * PI).msin() * -0.4;
        }
    }
    // AnimationUtils.animateZombieArms leaves the arms of a spear alone.
    let using_spear = h.right == ArmPose::Spear || h.left == ArmPose::Spear;
    if let Some(aggressive) = h.zombie.filter(|_| !using_spear) {
        // AnimationUtils.animateZombieArms
        let raise = !s.baby || !h.holding;
        let drop = if raise {
            -PI / if aggressive { 1.5 } else { 2.25 }
        } else {
            0.0
        };
        let ym = if raise { 1.0 } else { -1.0 } * (swing * PI).msin();
        let xm = ((1.0 - (1.0 - swing) * (1.0 - swing)) * PI).msin();
        let x = drop + ym * 1.2 - xm * 0.4;
        let y = 0.1 - ym * 0.6;
        // An arm raising a trident keeps its pose.
        if h.right != ArmPose::ThrowTrident {
            p.xrot("right_arm", x);
            p.yrot("right_arm", if raise { -y } else { y });
            p.zrot("right_arm", 0.0);
        }
        if h.left != ArmPose::ThrowTrident {
            p.xrot("left_arm", x);
            p.yrot("left_arm", if raise { y } else { -y });
            p.zrot("left_arm", 0.0);
        }
    }
    if h.crouching {
        let o = crouch_offsets(h.legacy_crouch);
        p.xrot("body", o.body_xrot);
        p.get("right_arm")[3] += o.arm_xrot;
        p.get("left_arm")[3] += o.arm_xrot;
        p.get("right_leg")[1] += o.leg_y;
        p.get("left_leg")[1] += o.leg_y;
        p.get("right_leg")[2] += o.leg_z;
        p.get("left_leg")[2] += o.leg_z;
        p.get("head")[1] += o.head_y;
        p.get("body")[1] += o.body_y;
        p.get("left_arm")[1] += o.arm_y;
        p.get("right_arm")[1] += o.arm_y;
    }
    // AnimationUtils.bobModelPart leaves an arm holding a spyglass still.
    if h.right != ArmPose::Spyglass {
        bob(p, "right_arm", s.age, 1.0);
    }
    if h.left != ArmPose::Spyglass {
        bob(p, "left_arm", s.age, -1.0);
    }
    if h.swim > 0.0 {
        swim(p, s.pos, h);
    }
}
/// `Mth.rotLerpRad`.
fn rot_lerp_rad(a: f32, from: f32, to: f32) -> f32 {
    let mut diff = to - from;
    while diff < -PI {
        diff += PI * 2.0;
    }
    while diff >= PI {
        diff -= PI * 2.0;
    }
    from + a * diff
}
/// `DrownedModel.setupSwimAnimation`: the arms reach up and sway, the legs
/// kick and the head lies straight.
fn drowned_swim(p: &mut Poses, s: &State, amount: f32) {
    if amount <= 0.0 {
        return;
    }
    let sway = amount * 0.35 * (0.1 * s.age).msin();
    let kick = amount * 0.55 * (0.1 * s.age).msin();
    let reach = -PI * 4.0 / 5.0;
    let (right_x, left_x) = (p.get("right_arm")[3], p.get("left_arm")[3]);
    let (right_z, left_z) = (p.get("right_arm")[5], p.get("left_arm")[5]);
    p.xrot("right_arm", rot_lerp_rad(amount, right_x, reach) + sway);
    p.xrot("left_arm", rot_lerp_rad(amount, left_x, reach) - sway);
    p.zrot("right_arm", rot_lerp_rad(amount, right_z, -0.15));
    p.zrot("left_arm", rot_lerp_rad(amount, left_z, 0.15));
    let (left_leg, right_leg) = (p.get("left_leg")[3], p.get("right_leg")[3]);
    p.xrot("left_leg", left_leg - kick);
    p.xrot("right_leg", right_leg + kick);
    p.xrot("head", 0.0);
}
/// `HumanoidModel.setupSwimAnimation`: the stroke of both arms over 26
/// walk-animation units, the head down and a slow flutter kick. The left arm
/// eases the short way round, the right one linearly, as in vanilla.
fn swim(p: &mut Poses, pos: f32, h: &Hum) {
    let amount = h.swim;
    if !h.fall_flying {
        let x = p.get("head")[3];
        p.xrot(
            "head",
            rot_lerp_rad(amount, x, -std::f32::consts::FRAC_PI_4),
        );
    }
    let swim_pos = pos % 26.0;
    let right_amount = if h.swing_right_arm == Some(true) {
        0.0
    } else {
        amount
    };
    let left_amount = if h.swing_right_arm == Some(false) {
        0.0
    } else {
        amount
    };
    let lerp = |a: f32, from: f32, to: f32| from + a * (to - from);
    let quadratic = |x: f32| -65.0 * x + x * x;
    if !h.using_item {
        // Targets (x, y, z) for the left and right arm.
        let targets = if swim_pos < 14.0 {
            let stroke = 1.870_796_4 * quadratic(swim_pos) / quadratic(14.0);
            Some(([0.0, PI, PI + stroke], [0.0, PI, PI - stroke]))
        } else if swim_pos < 22.0 {
            let t = (swim_pos - 14.0) / 8.0;
            let x = PI / 2.0 * t;
            Some((
                [x, PI, 5.012_389 - 1.870_796_4 * t],
                [x, PI, 1.270_796_3 + 1.870_796_4 * t],
            ))
        } else if swim_pos < 26.0 {
            let t = (swim_pos - 22.0) / 4.0;
            let x = PI / 2.0 - PI / 2.0 * t;
            Some(([x, PI, PI], [x, PI, PI]))
        } else {
            None
        };
        if let Some((left, right)) = targets {
            for (i, target) in left.into_iter().enumerate() {
                let angle = &mut p.get("left_arm")[3 + i];
                *angle = rot_lerp_rad(left_amount, *angle, target);
            }
            for (i, target) in right.into_iter().enumerate() {
                let angle = &mut p.get("right_arm")[3 + i];
                *angle = lerp(right_amount, *angle, target);
            }
        }
    }
    let x = p.get("left_leg")[3];
    p.xrot(
        "left_leg",
        lerp(amount, x, 0.3 * (pos * 0.333_333_34 + PI).mcos()),
    );
    let x = p.get("right_leg")[3];
    p.xrot(
        "right_leg",
        lerp(amount, x, 0.3 * (pos * 0.333_333_34).mcos()),
    );
}
/// A pose laid over the player model's body after its vanilla animation, and the parts it poses:
/// the hook's own types (`horizon_hooks::players`), kept here under their old path.
pub use horizon_hooks::players::{BODY_PARTS, BodyPose};

/// What a mod posed on a player for a frame (`Mob::mod_pose`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ModPose {
    /// The parts of [`BODY_PARTS`], each as `ModelPart`'s nine numbers: None leaves the part as
    /// the animation and the emote left it.
    pub parts: [Option<[f32; 9]>; 6],
    /// The bends of the parts of [`super::LIMBS`] (right arm, left arm, right leg, left leg) at
    /// the elbow or knee and of the body at the waist, each `[axis, angle]` in radians: the
    /// limb's lower half (the body's upper half) turns by `angle` about the horizontal axis that
    /// is the model's x axis turned by `axis` about y (0 bends it forwards and backwards as
    /// `x_rot` turns the part: a negative angle swings a forearm forwards, a positive one bows the
    /// chest). None leaves the part straight.
    pub bends: [Option<[f32; 2]>; 5],
    /// The whole model's move, turn and scale, as `ModelPart`'s nine numbers (pixels, y down;
    /// radians, z then y then x; scales) about the middle of the body, 12 pixels above the feet:
    /// [`super::render::base_transform_at`] lays it under everything the model draws. None leaves
    /// the model where vanilla puts it.
    pub root: Option<[f32; 9]>,
}

/// The joint a part of [`super::LIMBS`] bends about, in its part's pixels: half way down the
/// limb or body, in the middle of its width (a slim arm is a pixel narrower, on the outer side).
pub fn joint(limb: usize, slim: bool) -> glam::Vec3 {
    let arm_x = if slim { 0.5 } else { 1.0 };
    match limb {
        0 => glam::Vec3::new(-arm_x, 4.0, 0.0),
        1 => glam::Vec3::new(arm_x, 4.0, 0.0),
        // The legs and the body (12 pixels long, centred on their pivot's x and z).
        _ => glam::Vec3::new(0.0, 6.0, 0.0),
    }
}

/// How much wider than deep a part of [`super::LIMBS`] is, or its outer layer (`overlay`), a
/// quarter pixel further out on every side: an arm or a leg is 4 pixels square, a slim arm 3
/// wide, the body 8 wide, all 4 deep. A bend across the width opens that much more of a gap
/// for the band to fill ([`bend_poses`]).
pub fn width_over_depth(limb: usize, slim: bool, overlay: bool) -> f32 {
    let width = match limb {
        0 | 1 if slim => 3.0,
        BODY_BEND => 8.0,
        _ => 4.0,
    };
    let out = if overlay { 0.5 } else { 0.0 };
    (width + out) / (4.0 + out)
}

/// The body's bend in `posed`, if a mod bent it: the matrix (in blocks, as [`super::render::posed`]
/// gives it) of its upper half in the body's space, which carries what hangs from the shoulders,
/// a cape or elytra. `None` when `model` (the body model being drawn) has no split upper half for
/// the bend to turn: a custom model `split_limbs` never touched keeps its chest straight, so what
/// hangs from it must not turn either.
pub fn upper_body(posed: Option<&ModPose>, model: &super::Part) -> Option<glam::Mat4> {
    let bend = posed?.bends[BODY_BEND]?;
    if !model.has_part(super::LIMBS[BODY_BEND].half) {
        return None;
    }
    let aspect = width_over_depth(BODY_BEND, false, false);
    let (upper, _) = bend_poses(joint(BODY_BEND, false), aspect, bend);
    Some(super::render::posed(glam::Mat4::IDENTITY, upper))
}

/// The body's index in [`ModPose::bends`] and [`super::LIMBS`].
pub const BODY_BEND: usize = 4;

/// `pose`, of a part whose parent is the body, carried by the body's upper half as `upper` (from
/// [`upper_body`]) turns it.
pub fn carried(upper: glam::Mat4, pose: [f32; 9]) -> [f32; 9] {
    let (scale, rotation, t) =
        (upper * super::render::posed(glam::Mat4::IDENTITY, pose)).to_scale_rotation_translation();
    let (z, y, x) = rotation.to_euler(glam::EulerRot::ZYX);
    let t = t * 16.0;
    [t.x, t.y, t.z, x, y, z, scale.x, scale.y, scale.z]
}

/// The poses of a bent limb's lower half (the body's upper half) and of the band that fills the bend: `bend` (`[axis,
/// angle]`, as [`ModPose::bends`]) about `joint`, of a box `aspect` times wider than deep
/// ([`width_over_depth`]).
pub fn bend_poses(joint: glam::Vec3, aspect: f32, bend: [f32; 2]) -> ([f32; 9], [f32; 9]) {
    let [axis, angle] = bend;
    // How far the far edge of the outer side lies from the axis, in half depths: one across the
    // depth (a bend about x), `aspect` across the width (about z), a corner's in between.
    let reach = axis.cos().abs() + aspect * axis.sin().abs();
    let axis = glam::Quat::from_rotation_y(axis) * glam::Vec3::X;
    let pose = |rotation: glam::Quat, scale: glam::Vec3| {
        // The part's matrix is T(t) * R * S: keep the joint where it was.
        let t = joint - rotation * (scale * joint);
        let (z, y, x) = rotation.to_euler(glam::EulerRot::ZYX);
        [t.x, t.y, t.z, x, y, z, scale.x, scale.y, scale.z]
    };
    let lower = pose(glam::Quat::from_axis_angle(axis, angle), glam::Vec3::ONE);
    // The band turns half way and stretches along the limb over the gap the outer side opens,
    // `2 * sin(angle / 2)` times the far edge's distance from the axis long. The band is a half
    // depth long (a quarter of the depth either side of the joint, `Part::split_limbs`), so that
    // is `2 * sin(angle / 2) * reach` times its own length. Its sides are pulled in a little so
    // they stay under the halves' own.
    let stretch = 2.0 * (angle * 0.5).sin().abs() * reach;
    let filler = if stretch == 0.0 {
        [0.0; 9]
    } else {
        pose(
            glam::Quat::from_axis_angle(axis, angle * 0.5),
            glam::Vec3::new(0.95, stretch, 0.95),
        )
    };
    (lower, filler)
}

/// Apply the mob's model animation to `p` (at rest), then the emote laid over it and the parts a
/// mod posed, if any.
pub fn setup(
    m: &Mob,
    s: &State,
    p: &mut Poses,
    w_anims: &HashMap<String, super::keyframes::Animation>,
) {
    setup_posed(m, s, p, w_anims, m.mod_pose.as_deref());
}

/// [`setup`] without the parts a mod posed: the body a mod's `set_player_pose` starts from.
pub fn setup_unposed(
    m: &Mob,
    s: &State,
    p: &mut Poses,
    w_anims: &HashMap<String, super::keyframes::Animation>,
) {
    setup_posed(m, s, p, w_anims, None);
}

fn setup_posed(
    m: &Mob,
    s: &State,
    p: &mut Poses,
    w_anims: &HashMap<String, super::keyframes::Animation>,
    posed: Option<&ModPose>,
) {
    if m.emote.is_none() && posed.is_none() {
        return vanilla_setup(m, s, p, w_anims);
    }
    let rest = BODY_PARTS.map(|b| p.has(b).then(|| *p.get(b)));
    vanilla_setup(m, s, p, w_anims);
    if let Some(over) = &m.emote {
        body_pose(&**over, s.age, rest, p);
    }
    if let Some(posed) = posed {
        mod_pose(posed, rest, m.slim, p);
    }
}

/// Lays the parts a mod posed over `p`, those of `rest`'s parts the model has, and bends the
/// limbs and body it bent that the model split at the joint (`Part::split_limbs`).
fn mod_pose(posed: &ModPose, rest: [Option<[f32; 9]>; 6], slim: bool, p: &mut Poses) {
    for (i, pose) in posed.parts.iter().enumerate() {
        if let Some(pose) = pose
            && rest[i].is_some()
        {
            *p.get(BODY_PARTS[i]) = *pose;
        }
    }
    for (i, (bend, limb)) in posed.bends.iter().zip(&super::LIMBS).enumerate() {
        let Some(bend) = *bend else {
            continue;
        };
        if !p.has(limb.half) {
            continue;
        }
        let joint = joint(i, slim);
        let (half, filler) = bend_poses(joint, width_over_depth(i, slim, false), bend);
        // The outer layer's band, a little less wide for its depth, stretches a little less.
        let (_, filler_overlay) = bend_poses(joint, width_over_depth(i, slim, true), bend);
        for name in [limb.half, limb.half_overlay] {
            if p.has(name) {
                *p.get(name) = half;
            }
        }
        for (name, filler) in [(limb.filler, filler), (limb.filler_overlay, filler_overlay)] {
            if p.has(name) {
                *p.get(name) = filler;
            }
        }
    }
}

/// Poses the parts `rest` names (those the model has; at rest) as `over` has them at `age`.
fn body_pose(over: &dyn BodyPose, age: f32, rest: [Option<[f32; 9]>; 6], p: &mut Poses) {
    const IDENTITY: [f32; 9] = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let at_rest = rest.map(|r| r.unwrap_or(IDENTITY));
    // Read without `get`, which marks the poses changed: `over` may pose nothing.
    let mut poses: [[f32; 9]; 6] = std::array::from_fn(|i| {
        rest[i]
            .and_then(|_| p.pose_of(BODY_PARTS[i]))
            .unwrap_or(IDENTITY)
    });
    if !over.pose(age, &at_rest, &mut poses) {
        return;
    }
    for (i, pose) in poses.into_iter().enumerate() {
        if rest[i].is_some() {
            *p.get(BODY_PARTS[i]) = pose;
        }
    }
}

fn vanilla_setup(
    m: &Mob,
    s: &State,
    p: &mut Poses,
    w_anims: &HashMap<String, super::keyframes::Animation>,
) {
    if super::body_anim::anim(m, s, p, w_anims) {
        return;
    }
    match m.kind.anim {
        Anim::Camel => super::camel::anim(m, s, p, w_anims),
        Anim::Breeze => super::breeze::anim(m, s, p, w_anims),
        Anim::Sniffer => super::sniffer::anim(m, s, p, w_anims),
        Anim::CopperGolem => super::copper_golem::anim(m, s, p, w_anims),
        Anim::HappyGhast => super::happy_ghast::anim(m, s, p),
        Anim::Nautilus => super::nautilus::anim(m, s, p, w_anims),
        // body_anim::llama runs first.
        Anim::Llama => quadruped(p, s),
        Anim::Warden => super::warden::anim(m, s, p, w_anims),
        Anim::Allay => super::allay::anim(m, s, p),
        Anim::Creaking => super::creaking::anim(m, s, p, w_anims),
        Anim::Squid | Anim::Fish | Anim::Pufferfish | Anim::Dolphin => {
            super::aquatic::anim(m, s, p)
        }
        Anim::Quadruped | Anim::PolarBear | Anim::Panda | Anim::Goat => quadruped(p, s),
        Anim::Sheep => {
            quadruped(p, s);
            // SheepModel: lower the head while eating grass.
            let t = m.extra.anim_ticks;
            let partial = s.partial;
            let pos_scale = if t <= 0 {
                0.0
            } else if (4..=36).contains(&t) {
                1.0
            } else if t < 4 {
                (t as f32 - partial) / 4.0
            } else {
                -((t - 40) as f32 - partial) / 4.0
            };
            let angle = if t > 4 && t <= 36 {
                let f = ((t - 4) as f32 - partial) / 32.0;
                PI / 5.0 + 0.219_911_49 * (f * 28.7).msin()
            } else if t > 0 {
                PI / 5.0
            } else {
                s.x_rot.to_radians()
            };
            let age_scale = if s.baby { 0.5 } else { 1.0 };
            p.get("head")[1] += pos_scale * 9.0 * age_scale;
            p.xrot("head", angle);
        }
        Anim::Chicken => {
            let flap = m.anim.flap_o + (m.anim.flap - m.anim.flap_o) * s.partial;
            let flap_speed =
                m.anim.flap_speed_o + (m.anim.flap_speed - m.anim.flap_speed_o) * s.partial;
            let angle = (flap.msin() + 1.0) * flap_speed;
            p.xrot("right_leg", (s.pos * 0.6662).mcos() * 1.4 * s.speed);
            p.xrot("left_leg", (s.pos * 0.6662 + PI).mcos() * 1.4 * s.speed);
            p.zrot("right_wing", angle);
            p.zrot("left_wing", -angle);
            if !s.baby {
                head(p, s);
            }
        }
        Anim::Zombie
        | Anim::Drowned
        | Anim::ZombieVillager
        | Anim::ZombifiedPiglin
        | Anim::Humanoid { zombie_arms: true } => {
            let [main, off] = humanoid_arm_poses(m, m.extra.held_arm_pose, s.swing);
            let mut h = if m.main_arm_left() {
                Hum::new(off, main)
            } else {
                Hum::new(main, off)
            };
            h.left_main = m.main_arm_left();
            humanoid_spears(m, &mut h, s.partial);
            h.charge = (m.extra.ints[5].max(1) as f32, m.extra.using_item as f32);
            h.zombie = Some(m.ai.aggressive);
            h.holding = m.extra.main_hand_id().is_some();
            h.crouching = m.extra.crouching;
            h.legacy_crouch = legacy_crouch_pose();
            h.passenger = m.extra.passenger;
            humanoid(p, s, &h);
            if m.kind.anim == Anim::Drowned {
                drowned_swim(p, s, m.extra.swim.amount(s.partial));
            }
            if m.kind.anim == Anim::ZombifiedPiglin {
                super::piglin::ears(p, s);
            }
        }
        Anim::Skeleton | Anim::Humanoid { zombie_arms: false } => {
            let bow = m.extra.main_hand_id() == Some("minecraft:bow");
            let player = matches!(m.kind.anim, Anim::Humanoid { .. });
            let [pose, off] = humanoid_arm_poses(m, m.extra.held_arm_pose, s.swing);
            let mut h = if m.main_arm_left() {
                Hum::new(off, pose)
            } else {
                Hum::new(pose, off)
            };
            h.charge = (m.extra.ints[5] as f32, m.extra.using_item as f32);
            h.fall_flying = m.extra.fall_flying;
            if h.fall_flying {
                let v = m.velocity;
                h.fly_speed_scale =
                    (((v.x * v.x + v.y * v.y + v.z * v.z) as f32 / 0.2).powi(3)).max(1.0);
            }
            h.crouching = m.extra.crouching;
            h.legacy_crouch = legacy_crouch_pose();
            h.passenger = m.extra.passenger;
            h.swim = m.extra.swim.amount(s.partial);
            h.using_item = m.extra.using_item > 0;
            h.swing_right_arm = m.extra.swing_right_arm;
            h.stab = m.extra.swing_stab;
            h.left_main = m.main_arm_left();
            humanoid_spears(m, &mut h, s.partial);
            humanoid(p, s, &h);
            if player {
                player_model_visibility(p, m.extra.hidden_model_parts, m.extra.spectator);
            }
            if m.ai.aggressive && !bow {
                // SkeletonModel melee pose.
                let sw = s.swing;
                let s2 = (sw * PI).msin();
                let s1 = ((1.0 - (1.0 - sw) * (1.0 - sw)) * PI).msin();
                p.zrot("right_arm", 0.0);
                p.zrot("left_arm", 0.0);
                p.yrot("right_arm", -(0.1 - s2 * 0.6));
                p.yrot("left_arm", 0.1 - s2 * 0.6);
                p.xrot("right_arm", -PI / 2.0 - (s2 * 1.2 - s1 * 0.4));
                p.xrot("left_arm", -PI / 2.0 - (s2 * 1.2 - s1 * 0.4));
                bob(p, "right_arm", s.age, 1.0);
                bob(p, "left_arm", s.age, -1.0);
            }
            // BoggedModel.setupAnim: the mushrooms on the head come off once sheared.
            if m.species() == super::Species::Bogged {
                p.visible("mushrooms", !m.extra.sheared);
            }
        }
        Anim::Witch => super::witch::anim(m, s, p),
        Anim::Villager => super::villager::anim(m, s, p),
        Anim::Wolf => super::tame::anim(m, s, p),
        Anim::IronGolem => super::golem::iron_anim(m, s, p),
        Anim::Illager => super::illager::anim(m, s, p),
        Anim::Piglin => super::piglin::piglin_anim(m, s, p),
        Anim::Phantom => super::phantom::anim(m, s, p),
        Anim::Guardian => super::guardian::anim(m, s, p),
        Anim::Vex => super::vex::anim(m, s, p),
        Anim::Wither => super::wither::anim(m, s, p),
        Anim::Ravager => super::ravager::anim(m, s, p),
        Anim::Shulker => super::shulker::anim(m, s, p),
        Anim::Horse => {
            super::equine::anim(m, s, p);
            // DonkeyModel: the chests show once fitted.
            if !m.extra.chested {
                for part in ["left_chest", "right_chest"] {
                    p.visible(part, false);
                }
            }
            // EquineSaddleModel.setupAnim: the reins show only while ridden
            // (`isRidden` is `Entity.isVehicle`: a player or a mob rides it).
            for part in ["left_saddle_line", "right_saddle_line"] {
                p.visible(part, m.rider.is_some() || m.extra.rider.is_some());
            }
        }
        Anim::Hoglin => super::piglin::hoglin_anim(m, s, p),
        Anim::Blaze => super::nether::blaze_anim(s, p),
        Anim::Ghast => super::nether::ghast_anim(s, p),
        Anim::Feline => super::tame::cat_anim(m, s, p),
        Anim::Enderman => super::enderman::anim(m, s, p),
        Anim::Slime | Anim::MagmaCube => super::cube::anim(m, s, p),
        Anim::Creeper => {
            head(p, s);
            // CreeperModel binds its fields to the opposite-side parts, so the
            // left formulas drive the right parts and the reverse.
            p.xrot("left_hind_leg", (s.pos * 0.6662).mcos() * 1.4 * s.speed);
            p.xrot(
                "right_hind_leg",
                (s.pos * 0.6662 + PI).mcos() * 1.4 * s.speed,
            );
            p.xrot(
                "left_front_leg",
                (s.pos * 0.6662 + PI).mcos() * 1.4 * s.speed,
            );
            p.xrot("right_front_leg", (s.pos * 0.6662).mcos() * 1.4 * s.speed);
        }
        Anim::Spider => {
            head(p, s);
            let pos = s.pos * 0.6662;
            let sp = s.speed;
            let swing = |o: f32| -((pos * 2.0 + o).mcos() * 0.4) * sp;
            let step = |o: f32| ((pos + o).msin() * 0.4).abs() * sp;
            let legs = [
                ("right_hind_leg", "left_hind_leg", 0.0f32, 0.0f32),
                ("right_middle_hind_leg", "left_middle_hind_leg", PI, PI),
                (
                    "right_middle_front_leg",
                    "left_middle_front_leg",
                    PI / 2.0,
                    PI / 2.0,
                ),
                (
                    "right_front_leg",
                    "left_front_leg",
                    PI * 3.0 / 2.0,
                    PI * 3.0 / 2.0,
                ),
            ];
            for (right, left, so, to) in legs {
                let (sw, st) = (swing(so), step(to));
                p.get(right)[4] += sw;
                p.get(left)[4] -= sw;
                p.get(right)[5] += st;
                p.get(left)[5] -= st;
            }
        }
        _ => {
            if p.has("head") {
                head(p, s);
            }
            if p.has("right_hind_leg") {
                quadruped(p, s);
            }
        }
    }
}

/// `PlayerModel.setupAnim`'s visibility: a spectator shows only its head (`showBody`), and the
/// skin layers the player hid (`PlayerModelPart`, bit set = hidden) are off.
fn player_model_visibility(p: &mut Poses, hidden: u8, spectator: bool) {
    for part in ["body", "right_arm", "left_arm", "right_leg", "left_leg"] {
        p.visible(part, !spectator);
    }
    for (bit, part) in [
        (1, "jacket"),
        (2, "left_sleeve"),
        (3, "right_sleeve"),
        (4, "left_pants"),
        (5, "right_pants"),
        (6, "hat"),
    ] {
        p.visible(part, hidden & (1 << bit) == 0);
    }
}
#[cfg(test)]
mod body_pose_tests {
    use super::*;

    /// Lifts the right arm to a fixed angle, the left leg too, and keeps what it was given.
    #[derive(Debug, Default)]
    struct Raise(std::sync::Mutex<Option<([[f32; 9]; 6], [[f32; 9]; 6])>>);
    impl BodyPose for Raise {
        fn pose(&self, age: f32, at_rest: &[[f32; 9]; 6], poses: &mut [[f32; 9]; 6]) -> bool {
            *self.0.lock().unwrap() = Some((*at_rest, *poses));
            if age > 20.0 {
                return false;
            }
            poses[2][5] = 1.5;
            poses[5][5] = 1.5;
            true
        }
    }

    #[test]
    fn a_body_pose_sees_the_rest_and_the_animation_and_writes_only_the_parts_the_model_has() {
        let rest = |x: f32, y: f32| [x, y, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let mut p = Poses::from_entries([("head", rest(0.0, 0.0)), ("right_arm", rest(-5.0, 2.0))]);
        let at_rest = BODY_PARTS.map(|b| p.has(b).then(|| *p.get(b)));
        // What the walk animation did: the head looks aside, the arm swings.
        p.get("head")[4] = 0.4;
        p.get("right_arm")[3] = 0.7;
        let raise = Raise::default();
        body_pose(&raise, 10.0, at_rest, &mut p);
        let identity = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let (seen_rest, seen) = raise.0.lock().unwrap().unwrap();
        assert_eq!(seen_rest[0], rest(0.0, 0.0));
        assert_eq!(seen_rest[2], rest(-5.0, 2.0));
        assert_eq!(seen_rest[5], identity);
        assert_eq!(seen[0][4], 0.4);
        assert_eq!(seen[2][3], 0.7);
        assert_eq!(seen[5], identity);
        let arm = *p.get("right_arm");
        assert_eq!((arm[3], arm[5]), (0.7, 1.5));
        assert_eq!(p.get("head")[4], 0.4);
        // Nothing was added for the parts the model lacks.
        assert_eq!(p.keys.len(), 2);
        // Posing nothing leaves the poses, their version too.
        let version = p.version();
        body_pose(&raise, 30.0, at_rest, &mut p);
        assert_eq!(p.version(), version);
        assert_eq!(p.get("right_arm")[5], 1.5);
    }

    #[test]
    fn a_mod_pose_is_laid_over_the_emote_on_the_parts_it_set() {
        let rest = |x: f32| [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let mut p = Poses::from_entries([("head", rest(0.0)), ("right_arm", rest(-5.0))]);
        let at_rest = BODY_PARTS.map(|b| p.has(b).then(|| *p.get(b)));
        body_pose(&Raise::default(), 10.0, at_rest, &mut p);
        let mut posed = ModPose::default();
        // The mod raises the right arm and poses the left leg, which the model lacks, and bends
        // the right elbow, which the model has no forearm for.
        posed.parts[2] = Some([-5.0, 1.0, 0.0, -3.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        posed.parts[5] = Some(rest(9.0));
        posed.bends[0] = Some([0.0, -1.0]);
        mod_pose(&posed, at_rest, false, &mut p);
        assert_eq!(*p.get("right_arm"), posed.parts[2].unwrap());
        assert_eq!(*p.get("head"), rest(0.0));
        assert_eq!(p.keys.len(), 2);
    }

    #[test]
    fn a_bend_turns_the_lower_half_about_the_joint() {
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
        let at = |pose: [f32; 9], v: glam::Vec3| {
            super::super::render::posed(glam::Mat4::IDENTITY, pose).transform_point3(v / 16.0)
                * 16.0
        };
        let joint = joint(0, false);
        assert_eq!(joint, glam::Vec3::new(-1.0, 4.0, 0.0));
        // A quarter turn forwards: the hand, 6 pixels below the joint, comes up in front of it.
        let (lower, filler) = bend_poses(joint, 1.0, [0.0, -FRAC_PI_2]);
        assert!(at(lower, joint).distance(joint) < 1e-5);
        let hand = at(lower, joint + glam::Vec3::new(0.0, 6.0, 0.0));
        assert!(
            hand.distance(joint + glam::Vec3::new(0.0, 0.0, -6.0)) < 1e-4,
            "{hand}"
        );
        // Turned by `axis` a quarter about y, it bends sideways instead.
        let (side, _) = bend_poses(joint, 1.0, [FRAC_PI_2, -FRAC_PI_2]);
        let hand = at(side, joint + glam::Vec3::new(0.0, 6.0, 0.0));
        assert!(
            (hand.y - joint.y).abs() < 1e-4 && (hand.x - joint.x).abs() > 5.9,
            "{hand}"
        );
        // The band turns half way and stretches over the gap; straight, it is not drawn.
        assert!((filler[3] + FRAC_PI_4).abs() < 1e-6);
        assert!((filler[7] - 2.0 * FRAC_PI_4.sin()).abs() < 1e-6);
        assert!(at(filler, joint).distance(joint) < 1e-5);
        assert_eq!(bend_poses(joint, 1.0, [0.3, 0.0]).1, [0.0; 9]);
    }

    #[test]
    fn a_bent_body_bows_its_chest_and_carries_the_cape() {
        use std::f32::consts::FRAC_PI_2;
        let at = |pose: [f32; 9], v: glam::Vec3| {
            super::super::render::posed(glam::Mat4::IDENTITY, pose).transform_point3(v / 16.0)
                * 16.0
        };
        let waist = joint(BODY_BEND, true);
        assert_eq!(waist, glam::Vec3::new(0.0, 6.0, 0.0));
        // A body model split at the waist (a `chest` part) and one that was not.
        let part = |name: &str, children: Vec<super::super::Part>| super::super::Part {
            name: name.into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children,
        };
        let split = part("root", vec![part("body", vec![part("chest", Vec::new())])]);
        let whole = part("root", vec![part("body", Vec::new())]);
        let mut posed = ModPose::default();
        assert!(
            upper_body(Some(&posed), &split).is_none()
                && upper_body(None, &split).is_none()
                && upper_body(Some(&posed), &whole).is_none()
        );
        // A quarter turn the positive way: the neck, 6 pixels above the waist, comes forwards
        // (towards -z, where the face looks).
        posed.bends[BODY_BEND] = Some([0.0, FRAC_PI_2]);
        // No split chest, no bend: the cape must not be carried off a straight chest.
        assert!(upper_body(Some(&posed), &whole).is_none());
        let (chest, _) = bend_poses(waist, 2.0, [0.0, FRAC_PI_2]);
        let neck = at(chest, glam::Vec3::ZERO);
        assert!(
            neck.distance(glam::Vec3::new(0.0, 6.0, -6.0)) < 1e-4,
            "{neck}"
        );
        // The cape, hung from the shoulders at the back, goes with the chest.
        let upper = upper_body(Some(&posed), &split).unwrap();
        let cape = [0.0, 0.0, 2.0, 0.1, 0.0, 0.0, 1.0, 1.0, 1.0];
        let carried = carried(upper, cape);
        let hem = glam::Vec3::new(0.0, 16.0, 1.0);
        let want = upper.transform_point3(
            super::super::render::posed(glam::Mat4::IDENTITY, cape).transform_point3(hem / 16.0),
        ) * 16.0;
        assert!(at(carried, hem).distance(want) < 1e-3);
    }
}

#[cfg(test)]
mod flight_pose_tests {
    use super::*;
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    #[test]
    fn spectators_show_only_the_head_and_its_hat() {
        let mut p = Poses::from_entries(
            [
                "head",
                "hat",
                "body",
                "jacket",
                "right_arm",
                "left_arm",
                "right_leg",
                "left_leg",
            ]
            .into_iter()
            .map(|n| (n, [0.0; 9])),
        );
        player_model_visibility(&mut p, 0, true);
        for part in ["body", "right_arm", "left_arm", "right_leg", "left_leg"] {
            assert!(p.is_hidden_named(part), "{part}");
        }
        assert!(!p.is_hidden_named("head") && !p.is_hidden_named("hat"));
        // Back in another mode they all show, but for the layers the player hid.
        player_model_visibility(&mut p, 1 << 6, false);
        assert!(!p.is_hidden_named("body") && !p.is_hidden_named("left_leg"));
        assert!(p.is_hidden_named("hat"));
    }
    #[test]
    fn blocking_arm_follows_the_head_with_limits_in_both_hands() {
        for right in [false, true] {
            for (pitch, yaw, expected_pitch, expected_yaw) in [
                (0.0, 0.0, -0.742_477_9, 0.0),
                (2.0, 2.0, -0.306_145_58, FRAC_PI_6),
                (-2.0, -2.0, -2.138_741_3, -FRAC_PI_6),
            ] {
                let mut p = Poses::from_entries(
                    ["head", "right_arm", "left_arm"]
                        .into_iter()
                        .map(|n| (n, [0.0; 9])),
                );
                let arm = if right { "right_arm" } else { "left_arm" };
                p.xrot("head", pitch);
                p.yrot("head", yaw);
                p.xrot(arm, 0.4);
                pose_arm(
                    &mut p,
                    ArmPose::Block,
                    right,
                    &Hum::new(ArmPose::Empty, ArmPose::Empty),
                );
                let pose = *p.get(arm);
                assert!((pose[3] - expected_pitch).abs() < 1e-6);
                let side = if right { -FRAC_PI_6 } else { FRAC_PI_6 };
                assert!((pose[4] - (side + expected_yaw)).abs() < 1e-6);
                assert_eq!(p.get(if right { "left_arm" } else { "right_arm" })[3], 0.0);
            }
        }
    }
    /// HumanoidModel.poseRightArm / poseLeftArm's SPYGLASS case: pitch, yaw,
    /// crouching, and the arm's pitch.
    #[test]
    fn a_spyglass_raises_the_arm_with_the_head_in_both_hands() {
        for right in [false, true] {
            for (pitch, yaw, crouching, expected_pitch) in [
                (0.0, 0.0, false, -1.919_862_2),
                (0.5, 0.3, false, -1.419_862_2),
                (0.0, 0.0, true, -2.181_661_6),
                // Looking up: limited to -2.4.
                (-1.5, 0.0, false, -2.4),
            ] {
                let mut p = Poses::from_entries(
                    ["head", "right_arm", "left_arm"]
                        .into_iter()
                        .map(|n| (n, [0.0; 9])),
                );
                let arm = if right { "right_arm" } else { "left_arm" };
                p.xrot("head", pitch);
                p.yrot("head", yaw);
                let mut h = Hum::new(ArmPose::Empty, ArmPose::Empty);
                h.crouching = crouching;
                pose_arm(&mut p, ArmPose::Spyglass, right, &h);
                let pose = *p.get(arm);
                assert!((pose[3] - expected_pitch).abs() < 1e-6, "{pose:?}");
                let side = if right { -0.261_799_4 } else { 0.261_799_4 };
                assert!((pose[4] - (yaw + side)).abs() < 1e-6, "{pose:?}");
                assert_eq!(p.get(if right { "left_arm" } else { "right_arm" })[3], 0.0);
            }
        }
    }
    /// `HumanoidModel.setupAnim`: `AnimationUtils.bobModelPart` leaves the arm
    /// holding a spyglass still, and bobs the other one.
    #[test]
    fn a_spyglass_arm_keeps_still_while_the_other_bobs() {
        let mut p = Poses::from_entries(
            ["head", "right_arm", "left_arm"]
                .into_iter()
                .map(|n| (n, [0.0; 9])),
        );
        let s = State {
            pos: 0.0,
            speed: 0.0,
            age: 5.0,
            y_rot: 0.0,
            x_rot: 0.0,
            swing: 0.0,
            baby: false,
            partial: 0.0,
        };
        humanoid(&mut p, &s, &Hum::new(ArmPose::Spyglass, ArmPose::Empty));
        // The pose alone, the head looking straight: no bob on the pitch or the roll.
        assert_eq!(p.get("right_arm")[3], -1.919_862_2);
        assert_eq!(p.get("right_arm")[5], 0.0);
        // The empty left arm takes the bob, a roll and a pitch.
        assert!(
            p.get("left_arm")[5].abs() > 0.09,
            "{}",
            p.get("left_arm")[5]
        );
        assert_ne!(p.get("left_arm")[3], 0.0);
    }

    /// EndermanModel.setupAnim (#4565): humanoid_pub forwards isPassenger so the
    /// riding leg y/z survive; only xRot is halved and clamped to ±0.4 after.
    #[test]
    fn a_seated_enderman_keeps_the_riding_leg_twist() {
        use super::super::enderman;
        use super::super::{Mob, Species};
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = Species::Enderman;
        let mut seated = Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0);
        seated.extra.passenger = true;
        let state = State {
            pos: 0.0,
            speed: 0.0,
            age: 0.0,
            y_rot: 0.0,
            x_rot: 0.0,
            swing: 0.0,
            baby: false,
            partial: 0.0,
        };
        let mut poses = Poses::from_entries(
            [
                "head",
                "hat",
                "body",
                "right_arm",
                "left_arm",
                "right_leg",
                "left_leg",
            ]
            .into_iter()
            .map(|n| (n, [0.0; 9])),
        );
        enderman::anim(&seated, &state, &mut poses);
        let right = *poses.get("right_leg");
        let left = *poses.get("left_leg");
        assert!((right[3] - (-0.4)).abs() < 1e-5, "right xRot {}", right[3]);
        assert!((left[3] - (-0.4)).abs() < 1e-5, "left xRot {}", left[3]);
        assert!(
            (right[4] - PI / 10.0).abs() < 1e-5,
            "right yRot {}",
            right[4]
        );
        assert!(
            (left[4] - (-PI / 10.0)).abs() < 1e-5,
            "left yRot {}",
            left[4]
        );
        assert!(
            (right[5] - 0.078_539_82).abs() < 1e-5,
            "right zRot {}",
            right[5]
        );
        assert!(
            (left[5] - (-0.078_539_82)).abs() < 1e-5,
            "left zRot {}",
            left[5]
        );
    }

    #[test]
    fn flight_slows_limbs_and_sets_the_head_pose() {
        let state = State {
            pos: 0.0,
            speed: 1.0,
            age: 0.0,
            y_rot: 0.0,
            x_rot: 0.0,
            swing: 0.0,
            baby: false,
            partial: 0.0,
        };
        let make = || {
            Poses::from_entries(
                [
                    "head",
                    "right_arm",
                    "left_arm",
                    "right_leg",
                    "left_leg",
                    "body",
                ]
                .into_iter()
                .map(|n| (n, [0.0; 9])),
            )
        };
        let mut ground = make();
        let mut flight = make();
        let mut h = Hum::new(ArmPose::Empty, ArmPose::Empty);
        humanoid(&mut ground, &state, &h);
        h.fall_flying = true;
        h.fly_speed_scale = 8.0;
        humanoid(&mut flight, &state, &h);
        assert_eq!(flight.get("head")[3], -std::f32::consts::FRAC_PI_4);
        assert_eq!(flight.get("right_leg")[3], ground.get("right_leg")[3] / 8.0);
        // THROW_TRIDENT: the arm goes up over the head, and zombie arms leave it there.
        let mut throw = make();
        let mut h = Hum::new(ArmPose::ThrowTrident, ArmPose::Item);
        h.zombie = Some(true);
        humanoid(&mut throw, &state, &h);
        let still = (state.pos * 0.6662 + PI).mcos() * 2.0 * 0.5;
        assert_eq!(throw.get("right_arm")[3], still * 0.5 - PI);
        assert_eq!(throw.get("right_arm")[4], 0.0);
        assert_eq!(throw.get("left_arm")[3], -PI / 1.5);
    }

    /// HumanoidModel.setupAnim's crouch branch, vanilla and 1.8.9: the body
    /// pitches and the arms drop the same either way; vanilla sinks the
    /// body, arms and head, 1.8.9 raises the legs and drops the head a
    /// little. Standing takes neither, legacy flag or not.
    #[test]
    fn the_legacy_crouch_pose_raises_the_legs_instead_of_sinking_the_body() {
        let state = State {
            pos: 0.0,
            speed: 0.0,
            age: 0.0,
            y_rot: 0.0,
            x_rot: 0.0,
            swing: 0.0,
            baby: false,
            partial: 0.0,
        };
        let make = || {
            Poses::from_entries(
                [
                    "head",
                    "body",
                    "right_arm",
                    "left_arm",
                    "right_leg",
                    "left_leg",
                ]
                .into_iter()
                .map(|n| (n, [0.0; 9])),
            )
        };
        let crouched = |legacy: bool| {
            let mut p = make();
            let mut h = Hum::new(ArmPose::Empty, ArmPose::Empty);
            h.crouching = true;
            h.legacy_crouch = legacy;
            humanoid(&mut p, &state, &h);
            p
        };
        let mut vanilla = crouched(false);
        assert_eq!(vanilla.get("body")[3], 0.5);
        assert_eq!(vanilla.get("body")[1], 3.2);
        assert_eq!(vanilla.get("head")[1], 4.2);
        assert_eq!(vanilla.get("right_arm")[1], 3.2);
        assert_eq!(vanilla.get("right_arm")[3], 0.4);
        assert_eq!(vanilla.get("right_leg")[1], 0.0);
        assert_eq!(vanilla.get("right_leg")[2], 4.0);
        let mut legacy = crouched(true);
        assert_eq!(legacy.get("body")[3], 0.5);
        assert_eq!(legacy.get("body")[1], 0.0);
        assert_eq!(legacy.get("head")[1], 1.0);
        assert_eq!(legacy.get("right_arm")[1], 0.0);
        assert_eq!(legacy.get("right_arm")[3], 0.4);
        assert_eq!(legacy.get("right_leg")[1], -3.0);
        assert_eq!(legacy.get("left_leg")[1], -3.0);
        assert_eq!(legacy.get("right_leg")[2], 4.0);
        let mut standing = make();
        let mut h = Hum::new(ArmPose::Empty, ArmPose::Empty);
        h.legacy_crouch = true;
        humanoid(&mut standing, &state, &h);
        assert_eq!(standing.get("body")[1], 0.0);
        assert_eq!(standing.get("right_leg")[1], 0.0);
        assert_eq!(standing.get("right_leg")[2], 0.0);
    }

    #[test]
    fn swimming_strokes_the_arms_and_kicks() {
        let state = State {
            pos: 7.0,
            speed: 1.0,
            age: 0.0,
            y_rot: 0.0,
            x_rot: 30.0,
            swing: 0.0,
            baby: false,
            partial: 0.0,
        };
        let make = || {
            Poses::from_entries(
                ["head", "right_arm", "left_arm", "right_leg", "left_leg"]
                    .into_iter()
                    .map(|n| (n, [0.0; 9])),
            )
        };
        let same_angle = |a: f32, b: f32| ((a - b + PI).rem_euclid(PI * 2.0) - PI).abs() < 1e-5;
        let mut h = Hum::new(ArmPose::Empty, ArmPose::Empty);
        h.swim = 1.0;
        let mut p = make();
        humanoid(&mut p, &state, &h);
        // Mid-stroke: both arms sweep out from overhead by the quadratic.
        let stroke = 1.870_796_4 * (-65.0 * 7.0 + 49.0) / (-65.0 * 14.0 + 196.0);
        assert_eq!(p.get("right_arm")[5], PI - stroke);
        assert!(same_angle(p.get("left_arm")[5], PI + stroke));
        assert_eq!(p.get("right_arm")[4], PI);
        assert!(same_angle(p.get("head")[3], -std::f32::consts::FRAC_PI_4));
        assert!(same_angle(
            p.get("right_leg")[3],
            0.3 * (7.0f32 * 0.333_333_34).mcos()
        ));
        // Using an item keeps the arms; a swing frees its own arm only.
        let mut using = make();
        h.using_item = true;
        humanoid(&mut using, &state, &h);
        assert_eq!(using.get("right_arm")[4], 0.0);
        h.using_item = false;
        h.swing_right_arm = Some(true);
        let mut swinging = make();
        humanoid(
            &mut swinging,
            &State {
                swing: 0.5,
                ..state
            },
            &h,
        );
        assert!(swinging.get("right_arm")[4] < 1.0);
        assert!(same_angle(swinging.get("left_arm")[4], PI));
        // A STAB swing turns that arm's pitch alone, by the spear's curve.
        let mut stabbing = make();
        h.swim = 0.0;
        h.stab = true;
        let mut still = make();
        humanoid(
            &mut still,
            &state,
            &Hum::new(ArmPose::Empty, ArmPose::Empty),
        );
        let stab = State {
            swing: 0.2,
            ..state
        };
        humanoid(&mut stabbing, &stab, &h);
        let arm_pitch = crate::spear::third_person_attack_arm(0.2);
        assert!(same_angle(
            stabbing.get("right_arm")[3],
            still.get("right_arm")[3] + arm_pitch
        ));
        assert_eq!(stabbing.get("left_arm")[3], still.get("left_arm")[3]);
        // Out of the pose nothing changes.
        let mut dry = make();
        humanoid(&mut dry, &state, &Hum::new(ArmPose::Empty, ArmPose::Empty));
        assert_eq!(dry.get("head")[3], 30.0f32.to_radians());
    }

    #[test]
    fn walk_position_triples_for_babies() {
        // WalkAnimationState.position(partial) = (position - speed * (1 - partial)) * scale.
        let mut m = player();
        m.limb_position = 2.0;
        m.limb_speed = 0.5;
        assert!(!m.is_baby());
        assert_eq!(walk_position(&m, 0.5), 1.75);
        m.extra.age = -100;
        assert!(m.is_baby());
        assert_eq!(walk_position(&m, 0.5), 5.25);
    }

    /// A player: a humanoid model with a shield in its main hand.
    fn player() -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.anim = Anim::Humanoid { zombie_arms: false };
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    #[test]
    fn a_raised_shield_holds_the_arm_across_the_body() {
        // AvatarRenderer.getArmPose: the used item's use animation decides
        // the arm's pose, and a shield (an item with `blocks_attacks`) uses
        // the BLOCK animation, so the arm is held up across the body
        // (#2289).
        let state = State {
            pos: 0.0,
            speed: 0.0,
            age: 0.0,
            y_rot: 0.0,
            x_rot: 0.0,
            swing: 0.0,
            baby: false,
            partial: 0.0,
        };
        let mut p = Poses::from_entries(
            ["head", "right_arm", "left_arm"]
                .into_iter()
                .map(|n| (n, [0.0; 9])),
        );
        let mut m = player();
        m.extra.set_slot_id(
            horizon_items::equipment::MAINHAND,
            Some("minecraft:shield".into()),
        );
        m.extra.using_item = 20;
        m.extra.use_animation = UseAnimation::Block;
        setup(&m, &state, &mut p, &HashMap::new());
        // HumanoidModel.setupAnim's BLOCK pose.
        assert!((p.get("right_arm")[3] + 0.942_477_9).abs() < 1e-6);
        assert!((p.get("right_arm")[4] + FRAC_PI_6).abs() < 1e-6);
        // An item that does not block attacks leaves the arm holding it.
        let mut m = player();
        m.extra.set_slot_id(
            horizon_items::equipment::MAINHAND,
            Some("minecraft:stick".into()),
        );
        m.extra.using_item = 20;
        let mut p = Poses::from_entries(
            ["head", "right_arm", "left_arm"]
                .into_iter()
                .map(|n| (n, [0.0; 9])),
        );
        setup(&m, &state, &mut p, &HashMap::new());
        assert!((p.get("right_arm")[3] + PI / 10.0).abs() < 1e-6);
    }

    #[test]
    fn a_brush_being_used_sweeps_the_arm_lower_than_a_plain_item() {
        // AvatarRenderer.getArmPose: a brush being used is the BRUSH pose, and
        // HumanoidModel.poseRightArm drops that arm twice as far as ITEM
        // (#4273: brushing had no third-person arm pose at all).
        let state = State {
            pos: 0.0,
            speed: 0.0,
            age: 0.0,
            y_rot: 0.0,
            x_rot: 0.0,
            swing: 0.0,
            baby: false,
            partial: 0.0,
        };
        let make = || {
            Poses::from_entries(
                ["head", "right_arm", "left_arm"]
                    .into_iter()
                    .map(|n| (n, [0.0; 9])),
            )
        };
        let mut m = player();
        m.extra
            .set_slot_id(horizon_items::equipment::MAINHAND, Some("ruby:wand".into()));
        m.extra.using_item = 20;
        // A content item's consumable names the animation, not its id.
        m.extra.use_animation = UseAnimation::Brush;
        let mut p = make();
        setup(&m, &state, &mut p, &HashMap::new());
        // HumanoidModel.setupAnim's BRUSH pose.
        assert!((p.get("right_arm")[3] + PI / 5.0).abs() < 1e-6);
        assert_eq!(p.get("right_arm")[4], 0.0);
        // An item with no use animation keeps the ITEM pose: BRUSH cannot leak.
        let mut m = player();
        m.extra.set_slot_id(
            horizon_items::equipment::MAINHAND,
            Some("minecraft:stick".into()),
        );
        m.extra.using_item = 20;
        let mut p = make();
        setup(&m, &state, &mut p, &HashMap::new());
        assert!((p.get("right_arm")[3] + PI / 10.0).abs() < 1e-6);
        assert_eq!(p.get("right_arm")[4], 0.0);
        // AvatarRenderer.getArmPose builds the pose per hand: brushing with the
        // brush in the off hand is BRUSH on the left arm, and the main hand
        // keeps its ITEM pose (the two must not swap).
        let mut m = player();
        m.extra.set_slot_id(
            horizon_items::equipment::MAINHAND,
            Some("minecraft:stick".into()),
        );
        m.extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("minecraft:brush".into()),
        );
        m.extra.using_item = 20;
        m.extra.using_off_hand = true;
        m.extra.use_animation = UseAnimation::Brush;
        let mut p = make();
        setup(&m, &state, &mut p, &HashMap::new());
        assert!((p.get("left_arm")[3] + PI / 5.0).abs() < 1e-6);
        assert_eq!(p.get("left_arm")[4], 0.0);
        assert!((p.get("right_arm")[3] + PI / 10.0).abs() < 1e-6);
        assert_eq!(p.get("right_arm")[4], 0.0);
    }

    #[test]
    fn a_declared_arm_pose_replaces_the_pose_the_held_item_gives() {
        let state = State {
            pos: 0.0,
            speed: 0.0,
            age: 0.0,
            y_rot: 0.0,
            x_rot: 0.0,
            swing: 0.0,
            baby: false,
            partial: 0.0,
        };
        let make = || {
            Poses::from_entries(
                ["head", "right_arm", "left_arm", "right_leg", "left_leg"]
                    .into_iter()
                    .map(|n| (n, [0.0; 9])),
            )
        };
        let mut m = player();
        m.extra.set_slot_id(
            horizon_items::equipment::MAINHAND,
            Some("ruby:skillet".into()),
        );
        // A held item with no declaration keeps the ITEM pose.
        let mut p = make();
        setup(&m, &state, &mut p, &HashMap::new());
        assert!((p.get("right_arm")[3] + PI / 10.0).abs() < 1e-6);
        // HumanoidModel.setupAnim's BRUSH pose, though nothing is being used.
        m.extra.held_arm_pose[0] = Some(ArmPose::Brush);
        let mut p = make();
        setup(&m, &state, &mut p, &HashMap::new());
        assert!((p.get("right_arm")[3] + PI / 5.0).abs() < 1e-6);
        // The off hand's declaration poses the left arm, and the main hand keeps its own.
        m.extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("ruby:skillet".into()),
        );
        m.extra.held_arm_pose = [None, Some(ArmPose::Brush)];
        let mut p = make();
        setup(&m, &state, &mut p, &HashMap::new());
        assert!((p.get("left_arm")[3] + PI / 5.0).abs() < 1e-6);
        assert!((p.get("right_arm")[3] + PI / 10.0).abs() < 1e-6);
    }

    #[test]
    fn humanoid_mob_item_poses_reach_both_arms_and_ignore_empty_hands() {
        let state = State {
            pos: 0.0,
            speed: 0.0,
            age: 0.0,
            y_rot: 0.0,
            x_rot: 0.0,
            swing: 0.0,
            baby: false,
            partial: 0.0,
        };
        for (anim, pose, expected) in [
            (Anim::Zombie, ArmPose::ThrowTrident, -PI),
            (Anim::Drowned, ArmPose::ThrowTrident, -PI),
            (Anim::ZombieVillager, ArmPose::ThrowTrident, -PI),
            (Anim::ZombifiedPiglin, ArmPose::ThrowTrident, -PI),
            (Anim::Skeleton, ArmPose::Brush, -PI / 5.0),
            (Anim::Piglin, ArmPose::Brush, -PI / 5.0),
        ] {
            let mut m = player();
            Arc::make_mut(&mut m.kind).anim = anim;
            m.extra.set_main_hand(Some("minecraft:stick".into()));
            m.extra.held_arm_pose = [Some(pose), None];
            for left in [false, true] {
                m.extra.main_hand_left = left;
                // The test model only needs these parts; no prepared assets or GPU.
                let mut p = Poses::from_entries(
                    [
                        "head",
                        "body",
                        "right_arm",
                        "left_arm",
                        "right_leg",
                        "left_leg",
                    ]
                    .into_iter()
                    .map(|part| (part, [0.0; 9])),
                );
                setup(&m, &state, &mut p, &HashMap::new());
                let arm = if left { "left_arm" } else { "right_arm" };
                assert!((p.get(arm)[3] - expected).abs() < 1e-6, "{anim:?} {left}");
            }
            m.extra.set_main_hand(None);
            assert_eq!(
                humanoid_arm_poses(&m, m.extra.held_arm_pose, 0.0),
                [ArmPose::Empty; 2]
            );
        }
    }

    #[test]
    fn a_humanoid_mobs_two_handed_item_pose_keeps_vanillas_other_arm() {
        let mut m = player();
        Arc::make_mut(&mut m.kind).anim = Anim::Skeleton;
        m.extra.set_main_hand(Some("minecraft:stick".into()));
        m.extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("minecraft:stick".into()),
        );
        m.extra.held_arm_pose = [Some(ArmPose::Bow), Some(ArmPose::Brush)];
        assert_eq!(
            humanoid_arm_poses(&m, m.extra.held_arm_pose, 0.0),
            [ArmPose::Bow, ArmPose::Empty]
        );
        for left in [false, true] {
            m.extra.main_hand_left = left;
            let mut p = Poses::from_entries(
                [
                    "head",
                    "body",
                    "right_arm",
                    "left_arm",
                    "right_leg",
                    "left_leg",
                ]
                .into_iter()
                .map(|part| (part, [0.0; 9])),
            );
            let state = State {
                pos: 0.0,
                speed: 0.0,
                age: 0.0,
                y_rot: 0.0,
                x_rot: 0.0,
                swing: 0.0,
                baby: false,
                partial: 0.0,
            };
            setup(&m, &state, &mut p, &HashMap::new());
            for arm in ["right_arm", "left_arm"] {
                assert!((p.get(arm)[3] + PI / 2.0).abs() < 1e-6);
            }
            assert!((p.get("right_arm")[4] - if left { -0.5 } else { -0.1 }).abs() < 1e-6);
            assert!((p.get("left_arm")[4] - if left { 0.1 } else { 0.5 }).abs() < 1e-6);
        }
    }

    /// ModelPart.createPartLookup fills the name map with putIfAbsent, so of two
    /// parts sharing a name the first registered keeps it, not the last.
    #[test]
    fn a_name_two_parts_share_belongs_to_the_first() {
        let child = |xrot: f32| Part {
            name: "leg".into(),
            pose: [0.0, 0.0, 0.0, xrot, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: Vec::new(),
        };
        let root = Part {
            name: "root".into(),
            pose: [0.0; 9],
            polygons: Vec::new(),
            children: vec![child(0.5), child(-0.5)],
        };
        let mut p = Poses::new(&root);
        assert_eq!(p.get("leg")[3], 0.5);
    }
}
