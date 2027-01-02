//! Firework rocket state (`FireworkRocketEntity`): the fields, loading from and saving to NBT, the
//! 1.15 horizontal acceleration and 0.04 lift of one move, and the item's default flight. Launching,
//! blasts and the client explosion stay in `horizon-client`.
use horizon_client::{
    collisions::SceneCollisions, entity_nbt::RocketNbt, items::ItemStack, mobs::Who,
    particles::FireworkExplosion,
};
use horizon_core::geometry::{Aabb, Vec3};

pub struct Rocket {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    /// `Entity.yRot` and `xRot` (`/tp`, `/data get ... Rotation`).
    pub rotation: [f32; 2],
    /// When it joined its list (`horizon_client::join_seq`); set by the list.
    pub join: horizon_client::join_seq::JoinSeq,
    /// Its entity id: from the entity counter on the server, the server's on
    /// a client.
    pub id: u32,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    pub life: i32,
    pub lifetime: i32,
    pub explosions: Vec<FireworkExplosion>,
    /// Boosting the player (attachedToEntity).
    pub attached: bool,
    /// On a server, the guest (by connection) who launched it, or whom it
    /// boosts: `owner`'s `Who::Player` then means them, not the host.
    pub guest: Option<u32>,
    /// `Projectile.getOwner`: the player who launched it, credited with
    /// what its blast hurts.
    pub owner: Option<Who>,
    /// `Projectile.getOwner` when `owner` can't name it: the UUID of an owner
    /// that is neither a player nor a mob.
    pub owner_uuid: Option<[i32; 4]>,
    /// `Projectile.leftOwner`: until then it can't hit its owner.
    pub left_owner: bool,
    /// `DATA_ATTACHED_TO_TARGET`: the server entity the rocket follows;
    /// boosting happens when it is the local player.
    pub attached_to: Option<u32>,
    /// `DATA_SHOT_AT_ANGLE` (dispensers, crossbows): constant velocity.
    pub angled: bool,
    /// `DATA_ID_FIREWORKS_ITEM`: the stack it was launched from.
    pub item: ItemStack,
    /// `Entity.random`: what a mod's `Projectile.deflect` draws from.
    pub random: horizon_core::random::EntityRandom,
    /// `Entity.onGround`: whether its last move was stopped going down (or
    /// the one it was loaded with, until it moves).
    pub on_ground: bool,
    pub support: horizon_world::ground_support::GroundState,
    /// `Entity.horizontalCollision`: whether the last move was stopped on X
    /// or Z. `FireworkRocketEntity.tick` uses it to drop horizontal thrust.
    pub horizontal_collision: bool,
    /// `Projectile.hasBeenShot`: its first tick posts `projectile_shoot`.
    pub has_been_shot: bool,
    /// `Projectile.canBreak`: the decoded adventure-mode break predicate,
    /// kept from its save; a launched rocket takes none from its stack.
    pub can_break: Option<horizon_core::nbt::Tag>,
    /// `Entity.isSilent`: no launch sound.
    pub silent: bool,
    /// `Entity.remainingFireTicks`: the saved `Fire`.
    pub fire_ticks: i32,
    /// `Entity.fallDistance`.
    pub fall_distance: f64,
    /// `Entity.stuckSpeedMultiplier`: a cobweb or powder snow it went through
    /// slows its next move.
    pub stuck: Vec3,
    /// `Entity.wasTouchingWater`: entering water splashes.
    pub was_touching_water: bool,
    /// `Entity.firstTick`: no splash on the tick it appears in water.
    pub first_tick: bool,
    /// `Projectile.lastDeflectedBy`: the mob that last turned this rocket.
    /// A second hit on that same mob neither deflects again nor runs
    /// `onHit`. Not saved.
    pub last_deflected_by: Option<u32>,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims` and `bounds` use it while it holds.
    pub size_answer: Option<horizon_client::pose::SizeAnswer>,
}
impl Rocket {
    /// A rocket a server sent (`handleAddEntity`): placed and moved by it.
    pub fn remote(id: u32, position: Vec3, velocity: Vec3) -> Self {
        let item = ItemStack::new("minecraft:firework_rocket", 1);
        let (_, explosions) = fireworks_of(&item);
        Self {
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            id,
            position,
            previous: position,
            velocity,
            life: 0,
            lifetime: i32::MAX,
            explosions,
            attached: false,
            guest: None,
            owner: None,
            owner_uuid: None,
            left_owner: false,
            attached_to: None,
            angled: false,
            item,
            random: horizon_client::projectiles::unique_random(position),
            on_ground: false,
            support: Default::default(),
            horizontal_collision: false,
            // The server posts the shot.
            has_been_shot: true,
            can_break: None,
            silent: false,
            fire_ticks: 0,
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            was_touching_water: false,
            first_tick: true,
            last_deflected_by: None,
            size_answer: None,
        }
    }
    /// `Projectile.setOwner`; the UUID is kept only for an owner `who` can't name.
    pub fn set_owner(&mut self, who: Option<Who>, uuid: Option<[i32; 4]>, guest: Option<u32>) {
        (self.owner, self.guest) = (who, guest);
        self.owner_uuid = uuid.filter(|_| who.is_none());
    }
    /// `FireworkRocketEntity.addAdditionalSaveData`; the owner when it is
    /// `player`, or an entity that is neither a player nor a mob.
    pub fn to_nbt(
        &self,
        uuid: [i32; 4],
        player: Option<[i32; 4]>,
        raw: Option<&horizon_core::nbt::Tag>,
    ) -> horizon_core::nbt::Tag {
        horizon_client::entity_nbt::firework_rocket_to_nbt(
            &horizon_client::entity_nbt::RocketSave {
                rotation: self.rotation,
                position: self.position,
                motion: self.velocity,
                life: self.life,
                lifetime: self.lifetime,
                item: &self.item,
                angled: self.angled,
                owner: if matches!(self.owner, Some(Who::Player)) {
                    player
                } else {
                    self.owner_uuid
                },
                left_owner: self.left_owner,
                on_ground: self.on_ground,
                has_been_shot: self.has_been_shot,
                can_break: self.can_break.as_ref(),
                fire_ticks: self.fire_ticks,
                fall_distance: self.fall_distance,
            },
            uuid,
            raw,
        )
    }
    /// A rocket loaded from its NBT (`/summon`, a saved chunk).
    pub fn from_nbt(r: RocketNbt) -> Self {
        let item = r
            .item
            .unwrap_or_else(|| ItemStack::new("minecraft:firework_rocket", 1));
        let (_, explosions) = fireworks_of(&item);
        Self {
            attachment_lifetime: Default::default(),
            rotation: r.rotation,
            join: Default::default(),
            id: 0,
            position: r.position,
            previous: r.position,
            velocity: r.motion,
            life: r.life,
            lifetime: r.lifetime,
            explosions,
            attached: false,
            guest: None,
            owner: r.owner,
            owner_uuid: r.owner_uuid.filter(|_| r.owner.is_none()),
            left_owner: r.left_owner,
            attached_to: None,
            angled: r.angled,
            item,
            random: horizon_client::projectiles::unique_random(r.position),
            on_ground: r.on_ground,
            support: Default::default(),
            horizontal_collision: false,
            has_been_shot: r.has_been_shot,
            can_break: r.can_break,
            silent: r.silent,
            fire_ticks: r.fire_ticks,
            fall_distance: r.fall_distance,
            stuck: Vec3::ZERO,
            was_touching_water: false,
            first_tick: true,
            last_deflected_by: None,
            size_answer: None,
        }
    }
    /// `Entity.load` over a live rocket (`/data merge`, `/data modify`) keeps
    /// its identity, random and boost target. Apply the saved fields directly
    /// so the edit does not take a seed from the next entity.
    pub fn load_nbt(&mut self, loaded: RocketNbt) {
        self.rotation = loaded.rotation;
        self.has_been_shot = loaded.has_been_shot;
        self.can_break = loaded.can_break;
        self.silent = loaded.silent;
        self.fire_ticks = loaded.fire_ticks;
        self.position = loaded.position;
        self.previous = loaded.position;
        self.velocity = loaded.motion;
        self.life = loaded.life;
        self.lifetime = loaded.lifetime;
        self.item = loaded
            .item
            .unwrap_or_else(|| ItemStack::new("minecraft:firework_rocket", 1));
        self.explosions = fireworks_of(&self.item).1;
        self.angled = loaded.angled;
        self.left_owner = loaded.left_owner;
        self.on_ground = loaded.on_ground;
        if !self.on_ground {
            self.support = Default::default();
        }
        self.fall_distance = loaded.fall_distance;
    }
    /// One tick of a server's client: the rocket flies on by itself between
    /// the server's updates (a rocket that follows an entity is placed by the
    /// caller).
    pub fn remote_step(
        &mut self,
        scene: &mut SceneCollisions,
        context: &horizon_world::native_load_context::LoopContext,
    ) {
        self.previous = self.position;
        if self.attached_to.is_none() {
            let _ = self.free_flight(scene, context);
        }
        self.life += 1;
    }
    /// The end of `Projectile.shoot`: yaw and pitch are set straight from the
    /// shot's motion (the old rotation follows, as `rotation` is the old one
    /// on the next tick).
    pub fn turn_to_shot(&mut self) {
        let v = self.velocity;
        let horizontal = (v.x * v.x + v.z * v.z).sqrt();
        let atan2 = horizon_core::geometry::trig::atan2_degrees;
        self.rotation = [atan2(v.x, v.z), atan2(v.y, horizontal)];
    }
    /// `Projectile.updateRotation`: a fifth of the way from `old` (yaw,
    /// pitch) toward its motion's direction, the short way round.
    pub fn update_rotation(&mut self, old: [f32; 2]) {
        let v = self.velocity;
        let horizontal = (v.x * v.x + v.z * v.z).sqrt();
        let atan2 = horizon_core::geometry::trig::atan2_degrees;
        self.rotation = [
            horizon_client::arrows::lerp_rotation(old[0], atan2(v.x, v.z)),
            horizon_client::arrows::lerp_rotation(old[1], atan2(v.y, horizontal)),
        ];
    }
    /// `FireworkRocketEntity.tick`: horizontal thrust is 1.0 while the
    /// previous move hit a wall, otherwise 1.15.
    pub fn horizontal_acceleration(&self) -> f64 {
        if self.horizontal_collision { 1.0 } else { 1.15 }
    }
    /// The move of a rocket attached to no entity: sped up and rising, or an
    /// angled one's own motion.
    pub fn next_motion(&self) -> Vec3 {
        if self.angled {
            self.velocity
        } else {
            Vec3::new(
                self.velocity.x * self.horizontal_acceleration(),
                self.velocity.y + 0.04,
                self.velocity.z * self.horizontal_acceleration(),
            )
        }
    }
    /// Vanilla `[width, height, eye_height]` (`EntityType.FIREWORK_ROCKET`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [0.25_f32, 0.25_f32, 0.25_f32 * 0.85_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    /// `EntityType.FIREWORK_ROCKET`: 0.25 x 0.25, or the `entity_size` answer while it holds.
    pub fn bounds(&self) -> Aabb {
        Self::bounds_for_dims(self.position, self.dims())
    }
    /// Box at `position` with dimensions `dims` (`[width, height, eye_height]`).
    pub fn bounds_for_dims(position: Vec3, dims: [f32; 3]) -> Aabb {
        let h = f64::from(dims[0]) / 2.0;
        Aabb::new(
            Vec3::new(position.x - h, position.y, position.z - h),
            Vec3::new(
                position.x + h,
                position.y + f64::from(dims[1]),
                position.z + h,
            ),
        )
    }
    /// Vanilla [`Self::bounds`] at `position`.
    pub fn bounds_at(position: Vec3) -> Aabb {
        let h = 0.125;
        Aabb::new(
            Vec3::new(position.x - h, position.y, position.z - h),
            Vec3::new(position.x + h, position.y + 2.0 * h, position.z + h),
        )
    }
    /// `FireworkRocketEntity.tick` for a rocket attached to no entity: speed
    /// up (an angled one keeps its motion) and rise, then move (`Entity.move`:
    /// a cobweb or powder snow scales this move only). Returns where it moved
    /// from, the move it asked for and the one it made.
    pub fn free_flight(
        &mut self,
        scene: &mut SceneCollisions,
        context: &horizon_world::native_load_context::LoopContext,
    ) -> Option<(Vec3, Vec3, Vec3)> {
        let bounds = self.bounds();
        let motion = self.next_motion();
        let mut wanted = motion;
        if self.stuck.length_squared() > 1.0e-7 {
            wanted = Vec3::new(
                wanted.x * self.stuck.x,
                wanted.y * self.stuck.y,
                wanted.z * self.stuck.z,
            );
            self.stuck = Vec3::ZERO;
        }
        let from = self.position;
        let mut gate = horizon_client::move_gate::armed(
            context,
            self.id,
            "minecraft:firework_rocket",
            horizon_world::entity_move::MoverType::SelfMovement,
            wanted,
        );
        if gate.skipped() {
            return None;
        }
        let wanted = gate.delta();
        let Ok(moved) =
            horizon_client::move_gate::scene_resolve(&mut gate, scene, bounds, wanted, 0.0, false)
        else {
            return None;
        };
        let horizontal = (moved.x - wanted.x).abs() > 1e-7 || (moved.z - wanted.z).abs() > 1e-7;
        self.horizontal_collision = horizontal;
        if horizon_client::entities::move_applies(wanted, moved) {
            self.position = self.position.add_vector(moved);
        }
        if wanted.y != 0.0 || context.side() == horizon_world::native_load_context::LoopSide::Server
        {
            self.on_ground = wanted.y < 0.0 && moved.y != wanted.y;
            horizon_client::entities::check_body_support(
                scene,
                self.position,
                self.bounds(),
                self.on_ground,
                Some(moved),
                None,
                &mut self.support,
            );
        }
        // `setDeltaMovement(movement2)`: the accelerated motion, restored
        // even when the move hit a wall, so its 1.15 factor is not lost.
        self.velocity = motion;
        Some((from, wanted, moved))
    }
    /// `Projectile.hitTargetOrDeflectSelf` on a breeze hit:
    /// `ProjectileDeflection.REVERSE` (one draw from this rocket's random,
    /// the yaw turning with it) turns the rocket back once per deflector —
    /// a repeat hit on the same breeze changes nothing and draws nothing.
    /// Returns the degrees `REVERSE` adds to the yaw when it deflects.
    pub fn deflect_reverse(&mut self, by: u32) -> Option<f32> {
        if self.last_deflected_by == Some(by) {
            return None;
        }
        let (velocity, rotation) = horizon_client::projectiles::Turn::Reverse.apply(
            self.velocity,
            [1.0; 3],
            &mut self.random,
        )?;
        self.velocity = velocity;
        self.last_deflected_by = Some(by);
        Some(rotation)
    }
    /// Position and motion (the dispenser parity fixture).
    pub fn motion(&self) -> (Vec3, Vec3) {
        (self.position, self.velocity)
    }
}
pub fn fireworks_of(stack: &ItemStack) -> (u8, Vec<FireworkExplosion>) {
    let data = stack.data();
    if let Some(fireworks) = data.and_then(|d| d.fireworks.clone()) {
        return fireworks;
    }
    // FireworkRocketEntity: no component adds no flight. The item's default: flight 1, no
    // explosions.
    let removed = data.is_some_and(|d| d.other("!minecraft:fireworks").is_some());
    (u8::from(!removed), Vec::new())
}
horizon_client::impl_joined!(Rocket);
horizon_mod_runtime::impl_attachment_lifetime!(Rocket);
impl horizon_client::entity_rules::EntityRules for Rocket {}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;

    #[test]
    fn a_rocket_without_its_component_adds_no_flight() {
        let mut stack = ItemStack::new("minecraft:firework_rocket", 1);
        assert_eq!(fireworks_of(&stack).0, 1);
        stack.data_mut().set_other(
            "!minecraft:fireworks",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(fireworks_of(&stack).0, 0);
        // Set again after the removal.
        stack.data_mut().fireworks = Some((3, Vec::new()));
        assert_eq!(fireworks_of(&stack).0, 3);
    }
}
