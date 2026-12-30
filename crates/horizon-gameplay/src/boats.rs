//! `AbstractBoat`'s state and the rules that need no game: water, land and air status, seats,
//! the bubble-column wobble, saving to NBT and the wood of a boat or raft item.
use horizon_client::{
    entity_rules::EntityRules,
    items::ItemStack,
    mobs::{
        leash::{Distances, Holder, Pending},
        riders,
    },
};
use horizon_core::nbt::Tag;
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::EntityRandom,
};
use std::{f32::consts::PI, sync::Arc};

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Counts `Boat::entity_type` calls, for the test that only subscribed blocks build a boat kind.
    #[doc(hidden)]
    pub static TYPE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    InWater,
    UnderWater,
    UnderFlowingWater,
    OnLand,
    InAir,
}
#[derive(Clone, Debug)]
pub struct Boat {
    /// `Entity.xRot`: kept for `/tp` and `Rotation`; the kind turns only in yaw.
    pub pitch: f32,
    /// When it joined its list (`horizon_client::join_seq`); set by the list.
    pub join: horizon_client::join_seq::JoinSeq,
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub id: u32,
    /// Wood type (`oak`, `bamboo` for the raft).
    pub wood: Arc<str>,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    pub yaw: f32,
    pub previous_yaw: f32,
    /// `Entity.xRotO`: the pitch at the start of the tick, snapped with
    /// `previous_yaw` so a previous rotation never mixes two poses.
    pub previous_pitch: f32,
    pub delta_rotation: f32,
    pub status: Status,
    pub old_status: Status,
    /// `AbstractBoat.oldStatus` is null until the first tick has set a status.
    pub status_known: bool,
    pub water_level: f64,
    pub land_friction: f32,
    pub out_of_control: f32,
    /// `AbstractBoat.DATA_ID_BUBBLE_TIME` (synched): the ticks of `BUBBLE_TIME`
    /// left before a bubble column lifts or drags the boat; 0 when it is not
    /// over one.
    pub bubble_time: i32,
    /// `AbstractBoat.isAboveBubbleColumn`, set by `onAboveBubbleColumn` and
    /// cleared by `tickBubbleColumn` (the server's).
    pub above_bubble_column: bool,
    /// `AbstractBoat.bubbleColumnDirectionIsDown`.
    pub bubble_down: bool,
    /// The server asked a rider whose client moves it (a player) to get out:
    /// `guest_vehicle_tick` honors it (`Entity.ejectPassengers`).
    pub eject_riders: bool,
    /// `Entity.tickCount`, counted where the wobble is (a client's tick).
    pub tick_count: i32,
    /// Last tick the boat ran, including a server tick with guest-supplied movement.
    pub last_tick: Option<u64>,
    /// `AbstractBoat.bubbleMultiplier`, `bubbleAngle` and `bubbleAngleO`
    /// (a client's).
    pub bubble_multiplier: f32,
    pub bubble_angle: f32,
    pub bubble_angle_old: f32,
    pub hurt_time: i32,
    pub hurt_dir: i32,
    pub damage: f32,
    /// `Entity.remainingFireTicks` (`Fire` in its save): burning while
    /// positive, a fire block's cooldown while negative.
    pub fire_ticks: i32,
    /// `Entity.ticksFrozen` (`TicksFrozen` in its save): powder snow builds
    /// it up (`InsideBlockEffectType.FREEZE`); only a living entity melts it.
    pub ticks_frozen: i32,
    /// `Entity.noGravity` (`NoGravity` in its save).
    pub no_gravity: bool,
    pub paddles: [f32; 2],
    pub paddling: [bool; 2],
    /// Whether this boat has a player controlling its paddles.
    pub paddle_controller: bool,
    /// `getPassengers` in the order a server's last `SetPassengers` listed
    /// them (a server's client); empty where this game seats them itself.
    pub listed_passengers: Vec<u32>,
    /// left, right, up, down
    pub input: [bool; 4],
    pub on_ground: bool,
    pub support: horizon_world::ground_support::GroundState,
    /// `Entity.fallDistance`: counted by `AbstractBoat.checkFallDamage`, saved
    /// and loaded (`fall_distance`).
    pub fall_distance: f64,
    /// Last fluid sample, including water touched by a block pass since then.
    pub fall_multiplier: f64,
    /// Server-side movement records from accepted driver packets.
    pub client_moves: Option<Box<horizon_world::entity_move::MovementHistory>>,
    /// `AbstractBoat.lastYd`: the vertical velocity `checkFallDamage` saw,
    /// after the move's collisions; `getWaterLevelAbove` scans with it.
    pub last_yd: f64,
    /// `Entity.stuckSpeedMultiplier`: set where the boat sits in powder snow
    /// (`PowderSnowBlock.entityInside`) or a cobweb (`WebBlock.entityInside`),
    /// spent by the next move.
    pub stuck: Vec3,
    /// `ChestBoat`: a chest with 27 slots in the back seat.
    pub chest: bool,
    pub items: Vec<Option<ItemStack>>,
    /// `AbstractBoat.leashData`: who holds its lead (`boat_leads.rs`).
    pub leash: Option<Holder>,
    /// The player a `Holder::Player` lead is tied to (their UUID).
    pub leash_player: Option<[i32; 4]>,
    /// A holder read from a save that is not in the world yet.
    pub leash_pending: Option<Pending>,
    /// `LeashData.angularMomentum`.
    pub leash_spin: f64,
    /// Elastic and snap distances on this boat. A server mod can change them until unload.
    pub leash_distances: Distances,
    /// `Entity.tickCount`, for the 100 ticks a saved holder is waited for.
    pub age: i32,
    pub random: EntityRandom,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims` and `bounds` use it while it holds.
    pub size_answer: Option<horizon_client::pose::SizeAnswer>,
}
/// `ChestBoat.CONTAINER_SIZE`.
pub const CHEST_SLOTS: usize = 27;
/// `AbstractBoat.BUBBLE_TIME`: the ticks over a bubble column before it
/// lifts or drags the boat.
pub const BUBBLE_TIME: i32 = 60;
/// `EntityEvent` 71 and 72, which `AbstractBoat.tickBubbleColumn` broadcasts
/// for a down and an up column.
pub const BUBBLE_DOWN_EVENT: i8 = 71;
pub const BUBBLE_UP_EVENT: i8 = 72;
/// `Entity.load`'s `Fire` (a short; 0 when absent).
pub fn saved_fire(tag: &Tag) -> i32 {
    i32::from(horizon_client::save::number(tag.get("Fire")).unwrap_or(0) as i16)
}
/// `Entity.load`'s `TicksFrozen` (an int; 0 when absent).
pub fn saved_ticks_frozen(tag: &Tag) -> i32 {
    horizon_client::save::number(tag.get("TicksFrozen")).unwrap_or(0) as i32
}
/// `Entity.saveWithoutId`: `TicksFrozen` is written only while positive.
pub fn put_ticks_frozen(map: &mut horizon_core::nbt::Compound, ticks: i32) {
    if ticks > 0 {
        map.insert("TicksFrozen".into(), Tag::Int(ticks));
    } else {
        map.remove(&"TicksFrozen".into());
    }
}
pub const WIDTH: f64 = 1.375;
pub const HEIGHT: f64 = 0.5625;
impl Boat {
    /// `AbstractBoat.tick`: the hurt wobble and the damage wear off, before
    /// `Entity.baseTick` can burn the boat.
    pub fn wear_off_hurt(&mut self) {
        self.hurt_time = (self.hurt_time - 1).max(0);
        self.damage = (self.damage - 1.0).max(0.0);
    }
    /// `AbstractBoat.tick`: passengers lose control after 60 consecutive
    /// underwater ticks; any other status resets the counter.
    pub fn tick_submersion(&mut self) {
        self.out_of_control =
            if matches!(self.status, Status::UnderWater | Status::UnderFlowingWater) {
                self.out_of_control + 1.0
            } else {
                0.0
            };
    }

    pub fn new(id: u32, wood: Arc<str>, position: Vec3, yaw: f32) -> Self {
        Self {
            pitch: 0.0,
            join: Default::default(),
            attachment_lifetime: Default::default(),
            id,
            wood,
            position,
            previous: position,
            velocity: Vec3::ZERO,
            yaw,
            previous_yaw: yaw,
            previous_pitch: 0.0,
            delta_rotation: 0.0,
            status: Status::InAir,
            old_status: Status::InAir,
            status_known: false,
            water_level: 0.0,
            land_friction: 0.0,
            out_of_control: 0.0,
            bubble_time: 0,
            above_bubble_column: false,
            bubble_down: false,
            eject_riders: false,
            tick_count: 0,
            last_tick: None,
            bubble_multiplier: 0.0,
            bubble_angle: 0.0,
            bubble_angle_old: 0.0,
            hurt_time: 0,
            hurt_dir: 1,
            damage: 0.0,
            fire_ticks: 0,
            ticks_frozen: 0,
            no_gravity: false,
            paddles: [0.0; 2],
            paddling: [false; 2],
            paddle_controller: false,
            listed_passengers: Vec::new(),
            input: [false; 4],
            on_ground: false,
            support: Default::default(),
            fall_distance: 0.0,
            fall_multiplier: 1.0,
            client_moves: None,
            last_yd: 0.0,
            stuck: Vec3::ZERO,
            chest: false,
            items: Vec::new(),
            leash: None,
            leash_player: None,
            leash_pending: None,
            leash_spin: 0.0,
            leash_distances: Distances::DEFAULT,
            age: 0,
            random: EntityRandom::own(horizon_client::random_source::entity()),
            size_answer: None,
        }
    }
    /// A chest boat or chest raft.
    pub fn with_chest(mut self) -> Self {
        self.chest = true;
        self.items = vec![None; CHEST_SLOTS];
        self
    }
    /// Vanilla `[width, height, eye_height]` (`EntityType.BOAT`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [WIDTH as f32, HEIGHT as f32, HEIGHT as f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn width(&self) -> f32 {
        self.dims()[0]
    }
    pub fn height(&self) -> f32 {
        self.dims()[1]
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    pub fn bounds(&self) -> Aabb {
        self.bounds_for(self.position)
    }
    /// This boat's effective box at `p`.
    pub fn bounds_for(&self, p: Vec3) -> Aabb {
        let [width, height, _] = self.dims();
        let w = f64::from(width) / 2.0;
        Aabb::new(
            Vec3::new(p.x - w, p.y, p.z - w),
            Vec3::new(p.x + w, p.y + f64::from(height), p.z + w),
        )
    }
    /// The vanilla box of a boat whose position is `p`.
    pub fn bounds_at(p: Vec3) -> Aabb {
        let w = WIDTH / 2.0;
        Aabb::new(
            Vec3::new(p.x - w, p.y, p.z - w),
            Vec3::new(p.x + w, p.y + HEIGHT, p.z + w),
        )
    }
    /// `Entity.saveWithoutId` with `AbstractChestBoat`'s items: the loaded
    /// compound `raw` under the live fields.
    pub fn to_nbt(&self, uuid: [i32; 4], raw: Option<&Tag>) -> Tag {
        let mut tag = horizon_client::entity_nbt::boat_to_nbt(
            &self.entity_type(),
            self.position,
            self.velocity,
            [self.yaw, self.pitch],
            (self.on_ground, self.fall_distance),
            uuid,
            raw,
            self.chest.then_some(&self.items[..]),
        );
        horizon_client::entity_nbt::write_saved_flags(&mut tag, self.on_ground, self.no_gravity);
        if let Tag::Compound(map) = &mut tag {
            map.insert("Fire".into(), Tag::Short(self.fire_ticks as i16));
            put_ticks_frozen(map, self.ticks_frozen);
        }
        tag
    }
    /// The start of `Entity.move`: a boat made stuck since its last move goes its
    /// velocity times the multiplier, and its velocity and the multiplier are spent.
    pub fn take_movement(&mut self) -> Vec3 {
        if self.stuck.length_squared() <= 1.0e-7 {
            return self.velocity;
        }
        let movement = self.velocity.multiply(self.stuck);
        self.stuck = Vec3::ZERO;
        self.velocity = Vec3::ZERO;
        movement
    }
    /// `isUnderWater`; it stands in for `canAddPassenger`'s
    /// `isEyeInFluid(WATER)` too.
    pub fn under_water(&self) -> bool {
        matches!(self.status, Status::UnderWater | Status::UnderFlowingWater)
    }
    /// The boat's water status: `Entity.isInWater` as the boat tick computes
    /// it from immersion. `Leashable.angularFriction`'s `isInLiquid` also
    /// counts lava, read from the world at that call site.
    pub fn in_liquid(&self) -> bool {
        matches!(
            self.status,
            Status::InWater | Status::UnderWater | Status::UnderFlowingWater
        )
    }
    /// `getMaxPassengers`: two, one beside a chest.
    pub fn max_passengers(&self) -> usize {
        if self.chest { 1 } else { 2 }
    }
    /// `rideHeight`: a third of a boat's height, 8/9 of a raft's.
    pub fn ride_height(&self) -> f64 {
        let height = self.height();
        f64::from(if &*self.wood == "bamboo" {
            height * 0.888_888_9
        } else {
            height / 3.0
        })
    }
    /// Where the passenger at `index` of `count` stands, at the boat's current
    /// (or, with `previous`, last) place: `getPassengerAttachmentPoint`
    /// turned with the boat, less the passenger's `rider_offset`.
    pub fn seat(
        &self,
        index: usize,
        count: usize,
        animal: bool,
        rider_offset: f64,
        previous: bool,
    ) -> Vec3 {
        let mut z = if self.chest { 0.15f32 } else { 0.0 };
        if count > 1 {
            z = if index == 0 { 0.2 } else { -0.6 };
            if animal {
                z += 0.2;
            }
        }
        let (at, yaw) = if previous {
            (self.previous, self.previous_yaw)
        } else {
            (self.position, self.yaw)
        };
        riders::seat(
            [0.0, self.ride_height(), f64::from(z)],
            rider_offset,
            at,
            yaw,
        )
    }
    /// `AbstractBoat.getBubbleAngle`: the wobble, in degrees, `a` of the way
    /// from the last tick's to this one's.
    pub fn bubble_angle(&self, a: f32) -> f32 {
        self.bubble_angle_old + a * (self.bubble_angle - self.bubble_angle_old)
    }
    /// `AbstractBoat.tickBubbleColumn`: on a client, the wobble grows by 0.05 a
    /// tick while the synched bubble time runs and fades by 0.1 otherwise.
    pub fn tick_bubble_wobble(&mut self) {
        self.tick_count += 1;
        if self.bubble_time > 0 {
            self.bubble_multiplier += 0.05;
        } else {
            self.bubble_multiplier -= 0.1;
        }
        self.bubble_multiplier = self.bubble_multiplier.clamp(0.0, 1.0);
        self.bubble_angle_old = self.bubble_angle;
        self.bubble_angle =
            10.0 * (0.5 * f64::from(self.tick_count)).sin() as f32 * self.bubble_multiplier;
    }
    /// `AbstractBoat.tickBubbleColumn`'s countdown on the server: the bubble
    /// time drops while the boat stays over a column and resets when it leaves.
    /// `Some(down)` on the tick it runs out: the boat is thrown up (`false`) or
    /// pulled down (`true`).
    pub fn tick_bubble_countdown(&mut self) -> Option<bool> {
        if !self.above_bubble_column {
            self.bubble_time = 0;
        }
        if self.bubble_time <= 0 {
            return None;
        }
        self.bubble_time -= 1;
        let diff = BUBBLE_TIME - self.bubble_time - 1;
        let fired = (diff > 0 && self.bubble_time == 0).then_some(self.bubble_down);
        self.above_bubble_column = false;
        fired
    }
    /// `getRowingTime`.
    pub fn paddle_state(&self, side: usize) -> bool {
        self.paddling[side] && self.paddle_controller
    }
    pub fn rowing_time(&self, side: usize, a: f32) -> f32 {
        if self.paddle_state(side) {
            let current = self.paddles[side];
            let previous = current - PI / 8.0;
            previous + a.clamp(0.0, 1.0) * (current - previous)
        } else {
            0.0
        }
    }
}
impl Boat {
    /// The vanilla entity type id (`oak_boat`, `bamboo_chest_raft`), also
    /// the item it drops.
    pub fn entity_type(&self) -> String {
        #[cfg(any(test, feature = "test-support"))]
        TYPE_BUILDS.with(|n| n.set(n.get() + 1));
        let mut id = String::with_capacity(21 + self.wood.len());
        self.write_entity_type(&mut id);
        id
    }

    /// Append the same id to reusable storage, e.g. for per-boat shader spans.
    pub fn write_entity_type(&self, out: &mut String) {
        out.push_str("minecraft:");
        out.push_str(&self.wood);
        out.push('_');
        if self.chest {
            out.push_str("chest_");
        }
        out.push_str(if &*self.wood == "bamboo" {
            "raft"
        } else {
            "boat"
        });
    }
}
/// The wood of a boat or chest boat item or entity type, and whether it
/// carries a chest.
pub fn any_boat_wood(item: &str) -> Option<(&str, bool)> {
    let name = item.strip_prefix("minecraft:")?;
    if let Some(wood) = name
        .strip_suffix("_chest_boat")
        .or_else(|| name.strip_suffix("_chest_raft"))
    {
        return Some((wood, true));
    }
    boat_wood(item).map(|w| (w, false))
}
pub fn boat_wood(item: &str) -> Option<&str> {
    let name = item.strip_prefix("minecraft:")?;
    name.strip_suffix("_boat")
        .or_else(|| name.strip_suffix("_raft"))
        .filter(|w| !w.ends_with("_chest"))
}
impl EntityRules for Boat {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `AbstractBoat.getDefaultGravity`.
    fn get_default_gravity(&self) -> f64 {
        0.04
    }
}
impl horizon_client::join_seq::Joined for Boat {
    fn join_seq(&self) -> horizon_client::join_seq::JoinSeq {
        self.join
    }
    fn set_join_seq(&mut self, seq: horizon_client::join_seq::JoinSeq) {
        self.join = seq;
    }
    /// Boats are found by box through their list's cell grid (`join_seq/grid.rs`).
    fn grid_point(&self) -> Option<[f64; 3]> {
        Some([self.position.x, self.position.y, self.position.z])
    }
}
horizon_mod_runtime::impl_attachment_lifetime!(Boat);

/// `AbstractBoat.clampRotation` for a non-mob passenger (the player): wraps
/// the yaw offset with `Mth.wrapDegrees`, clamps to `[-105, 105]`, updates
/// `yaw` in vanilla's left-associative `(yRot + targetDelta) - delta` order,
/// and returns `targetDelta - delta` for `yRotO`.
pub fn clamp_rider_yaw(yaw: &mut f32, boat_yaw: f32) -> f32 {
    let delta = horizon_client::camera::wrap_degrees(*yaw - boat_yaw);
    let target_delta = delta.clamp(-105.0, 105.0);
    *yaw = (*yaw + target_delta) - delta;
    target_delta - delta
}

#[cfg(test)]
mod tests {
    use super::clamp_rider_yaw;

    #[test]
    fn clamp_rider_yaw_matches_vanilla_f32_rounding() {
        // Expected f32 bit patterns from vanilla AbstractBoat.clampRotation:
        //   delta = Mth.wrapDegrees(yRot - boatYRot)
        //   targetDelta = Mth.clamp(delta, -105.0F, 105.0F)
        //   yRot = (yRot + targetDelta) - delta
        //   return targetDelta - delta
        let cases: &[(f32, f32, u32, u32)] = &[
            // Just past +105°: (yaw + g) - f rounds in [128, 256) to 0x42d1ffff,
            // whereas yaw + (g - f) gives 105.0 (0x42d20000) and rem_euclid gives 0x42d20001.
            (105.0001_f32, 0.0_f32, 0x42d1_ffff, 0xb8d0_0000),
            // Mth.wrapDegrees avoids the +180/-180 precision loss of rem_euclid.
            (120.3_f32, 0.1_f32, 0x42d2_3333, 0xc173_3338),
            // Inside [-105°, 105°] with |yaw| << |delta|: g - f == 0, yet
            // (yaw + g) - f still drops low mantissa bits of yaw as vanilla does.
            (0.0001_f32, -100.0_f32, 0x38d0_0000, 0x0000_0000),
            // Exact +180° wraps to -180° in Mth.wrapDegrees, clamping toward -105°.
            (180.0_f32, 0.0_f32, 0x437f_0000, 0x4296_0000),
        ];

        for &(initial_yaw, boat_yaw, expected_yaw_bits, expected_delta_bits) in cases {
            let mut yaw = initial_yaw;
            let y_delta = clamp_rider_yaw(&mut yaw, boat_yaw);
            assert_eq!(
                yaw.to_bits(),
                expected_yaw_bits,
                "yaw mismatch for initial={initial_yaw} boat={boat_yaw}: got {yaw} (0x{:08x})",
                yaw.to_bits()
            );
            assert_eq!(
                y_delta.to_bits(),
                expected_delta_bits,
                "y_delta mismatch for initial={initial_yaw} boat={boat_yaw}: got {y_delta} (0x{:08x})",
                y_delta.to_bits()
            );
        }
    }
}

#[cfg(test)]
mod entity_size_tests {
    use super::*;
    use crate::{
        fireworks::Rocket,
        minecarts::{CartKind, Minecart},
        tnt::PrimedTnt,
        trident::ThrownTrident,
    };
    use horizon_client::pose::SizeAnswer;

    fn doubled(vanilla: [f32; 3]) -> Option<SizeAnswer> {
        Some(SizeAnswer {
            pose: mod_api::Pose::Standing,
            vanilla,
            size: Some([vanilla[0] * 2.0, vanilla[1] * 2.0, vanilla[2]]),
        })
    }

    #[test]
    fn entity_size_answer_resizes_gameplay_families_and_bounds() {
        let at = Vec3::new(1.0, 64.0, 2.0);

        let mut boat = Boat::new(1, "oak".into(), at, 0.0);
        let boat_v = boat.vanilla_dims();
        boat.size_answer = doubled(boat_v);
        let bb = boat.bounds().size();
        assert!((bb.x - f64::from(boat_v[0] * 2.0)).abs() < 1e-6);
        assert!((bb.y - f64::from(boat_v[1] * 2.0)).abs() < 1e-6);

        let mut cart = Minecart::new(2, CartKind::Rideable, at);
        let cart_v = cart.vanilla_dims();
        cart.size_answer = doubled(cart_v);
        let bb = cart.bounds().size();
        assert!((bb.x - f64::from(cart_v[0] * 2.0)).abs() < 1e-6);
        assert!((bb.y - f64::from(cart_v[1] * 2.0)).abs() < 1e-6);

        let (mut tnt, _) = PrimedTnt::new_with_uuid(3, at);
        tnt.on_ground = true;
        let tnt_v = tnt.vanilla_dims();
        tnt.size_answer = doubled(tnt_v);
        let bb = tnt.bounds().size();
        assert!((bb.x - f64::from(tnt_v[0] * 2.0)).abs() < 1e-6);
        assert!((bb.y - f64::from(tnt_v[1] * 2.0)).abs() < 1e-6);

        let mut rocket = Rocket::remote(4, at, Vec3::ZERO);
        let rocket_v = rocket.vanilla_dims();
        rocket.size_answer = doubled(rocket_v);
        let bb = rocket.bounds().size();
        assert!((bb.x - f64::from(rocket_v[0] * 2.0)).abs() < 1e-6);
        assert!((bb.y - f64::from(rocket_v[1] * 2.0)).abs() < 1e-6);

        let mut trident = ThrownTrident::remote(5, at, 0.0, 0.0);
        let trident_v = trident.vanilla_dims();
        trident.size_answer = doubled(trident_v);
        let bb = trident.bounds().size();
        assert!((bb.x - f64::from(trident_v[0] * 2.0)).abs() < 1e-6);
        assert!((bb.y - f64::from(trident_v[1] * 2.0)).abs() < 1e-6);
    }
}
