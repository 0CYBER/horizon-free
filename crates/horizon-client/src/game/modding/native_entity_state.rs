//! An entity's state flags for native server mods, through an `EntityRef`
//! (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387): sneaking and
//! sprinting, water and lava, fire and air, silence, invisibility and pose.
//! Players and mobs have them all; the other kinds have the ones Horizon
//! keeps for them (an armor stand's fire and invisibility, an item's fire),
//! and `None` for the rest, as for a stale handle. Secondary use also reads
//! the local client's live semantic sneak state; the other flags are server-only.
//! Ticks lived (`Entity.tickCount`) are read for players, mobs, items, orbs and minecarts.
use super::{Game, commands::Target};
use horizon_client::mobs::{Mob, Species, sync};
use horizon_client::motion::PlayerMotion;
use horizon_client::pose::Pose;
use mod_api::EntityRef;

/// `Pose`'s serialized names by id (`Pose.STANDING` is 0).
pub(super) const POSES: [&str; 18] = [
    "standing",
    "fall_flying",
    "sleeping",
    "swimming",
    "spin_attack",
    "crouching",
    "long_jumping",
    "dying",
    "croaking",
    "using_tongue",
    "sitting",
    "roaring",
    "sniffing",
    "emerging",
    "digging",
    "sliding",
    "shooting",
    "inhaling",
];

/// `Entity.getMaxAirSupply`: a dolphin's 4800, an axolotl's 6000, else 300.
pub(super) fn max_air(species: Option<Species>) -> i32 {
    match species {
        Some(Species::Dolphin) => 4800,
        Some(Species::Axolotl) => horizon_client::mobs::axolotl::MAX_AIR,
        _ => 300,
    }
}

/// A player's pose as `Pose` names it.
fn player_pose(pose: Pose) -> &'static str {
    match pose {
        Pose::Standing => "standing",
        Pose::Crouching => "crouching",
        Pose::Swimming => "swimming",
        Pose::FallFlying => "fall_flying",
        Pose::SpinAttack => "spin_attack",
        Pose::Sleeping => "sleeping",
    }
}

/// The player movement pose for one of the six avatar poses; `None` for mob-only poses.
fn avatar_pose(pose: mod_api::Pose) -> Option<Pose> {
    Some(match pose {
        mod_api::Pose::Standing => Pose::Standing,
        mod_api::Pose::Crouching => Pose::Crouching,
        mod_api::Pose::Swimming => Pose::Swimming,
        mod_api::Pose::FallFlying => Pose::FallFlying,
        mod_api::Pose::SpinAttack => Pose::SpinAttack,
        mod_api::Pose::Sleeping => Pose::Sleeping,
        _ => return None,
    })
}

/// What a handle names, as the flags read it.
enum Body<'a> {
    Player(&'a PlayerMotion),
    Mob(&'a Mob),
    Other,
}

impl Game<'_> {
    /// The player's body or the mob a handle names, or its target.
    fn native_entity_body(&self, entity: EntityRef) -> Option<Body<'_>> {
        self.native_target_body(self.native_entity_target(entity)?)
    }

    /// The server's entity, or on a client the local player's own body (`LocalPlayer`).
    /// None on a client for any other entity.
    fn native_own_state_body(&self, entity: EntityRef) -> Option<Body<'_>> {
        if self.is_logical_server() {
            return self.native_entity_body(entity);
        }
        match self.native_client_entity_target(entity)? {
            Target::Player => Some(Body::Player(self.player.as_ref()?)),
            _ => None,
        }
    }

    fn native_target_body(&self, target: Target) -> Option<Body<'_>> {
        Some(match target {
            Target::Player => Body::Player(self.player.as_ref()?),
            Target::Guest(conn) => Body::Player(self.command_guest(conn)?.motion.as_deref()?),
            Target::Mob(id) => Body::Mob(self.mobs.iter().find(|m| m.id == id)?),
            _ => Body::Other,
        })
    }
    /// `isSecondaryUseActive`: the local client's live semantic sneak state (not the
    /// physical key binding or last tick's crouching pose); the server's shift-key flag.
    /// False for non-player entities, None for a stale or unreachable handle.
    pub(super) fn entity_is_shift_key_down(&self, entity: EntityRef) -> Option<bool> {
        if !self.is_logical_server() {
            return Some(match self.native_client_entity_target(entity)? {
                Target::Player => self.keys.held(horizon_client::actions::Action::Sneak),
                _ => false,
            });
        }
        Some(match self.native_entity_body(entity)? {
            Body::Player(p) => p.shift_key_down,
            _ => false,
        })
    }
    /// Whether the entity crouches (`Entity.isCrouching`: the crouching
    /// pose, or a fox's own flag).
    pub(super) fn entity_is_crouching(&self, entity: EntityRef) -> Option<bool> {
        Some(match self.native_own_state_body(entity)? {
            Body::Player(p) => player_pose(p.pose) == "crouching",
            Body::Mob(m) => m.is_crouching(),
            Body::Other => false,
        })
    }
    /// Whether the entity sits, by its own vanilla test (`Mob::sitting`),
    /// on either side. `None` for kinds without a sitting test (players
    /// included) and for stale handles.
    pub(super) fn entity_is_sitting(&self, entity: EntityRef) -> Option<bool> {
        let Target::Mob(id) = self.native_entity_read_target(entity)? else {
            return None;
        };
        self.mobs
            .iter()
            .find(|m| m.id == id && !m.removed)?
            .sitting()
    }
    /// Whether the entity touched water at its last fluid update
    /// (`Entity.isInWater`): players and mobs.
    pub(super) fn entity_is_in_water(&self, entity: EntityRef) -> Option<bool> {
        match self.native_own_state_body(entity)? {
            Body::Player(p) => Some(p.fluids.was_touching_water),
            Body::Mob(m) => Some(m.fluids.in_water),
            Body::Other => None,
        }
    }
    /// Whether the entity's eyes are submerged in water (`Entity.isUnderWater`:
    /// `isEyeInFluid(WATER) && isInWater()`): players and mobs.
    pub(super) fn entity_is_under_water(&self, entity: EntityRef) -> Option<bool> {
        use horizon_client::motion::WATER;
        match self.native_target_body(self.native_entity_read_target(entity)?)? {
            Body::Player(p) => Some(p.is_eye_in_fluid(WATER) && p.fluids.was_touching_water),
            Body::Mob(m) => Some(m.fluids.eye_in_water && m.fluids.in_water),
            Body::Other => None,
        }
    }
    /// Whether the entity is on fire (`Entity.isOnFire`): not fire-immune, not
    /// overridden false (`WitherSkull`, `ShulkerBullet`), and either burning
    /// (`fire_ticks > 0`) or carrying the client's synced on-fire flag. A
    /// charged blaze is on fire too (`Blaze.isOnFire`).
    /// Every entity kind answers on a server; on a remote client, only the
    /// local player's own fire state is available (`None` for any other entity).
    pub(super) fn entity_is_on_fire(&self, entity: EntityRef) -> Option<bool> {
        let target = self.native_entity_read_target(entity)?;
        if self.remote.is_some() {
            if !matches!(target, Target::Player) {
                return None;
            }
            let p = self.player.as_ref()?;
            return Some(p.fire_ticks > 0 || self.remote.as_ref().is_some_and(|r| r.own_on_fire));
        }
        if let Target::Mob(id) = target {
            return Some(self.mobs.iter().find(|m| m.id == id)?.is_on_fire_by_type());
        }
        Some(self.read_entity_base(target)?.is_on_fire())
    }
    /// `Entity.isValid`: the entity is in the level and not removed. A stale handle, a mob queued for
    /// removal and a frame or painting that is gone are not valid.
    pub(super) fn entity_is_valid(&self, entity: EntityRef) -> bool {
        match self.native_entity_target(entity) {
            Some(super::commands::Target::Mob(id)) => {
                self.mobs.iter().any(|m| m.id == id && !m.removed)
            }
            Some(super::commands::Target::Frame(id)) => self.item_frames.iter().any(|f| f.id == id),
            Some(super::commands::Target::Painting(id)) => {
                self.paintings.iter().any(|p| p.id == id)
            }
            Some(_) => true,
            None => false,
        }
    }
    /// Whether the entity is in lava (`Entity.isInLava`): players and mobs.
    pub(super) fn entity_is_in_lava(&self, entity: EntityRef) -> Option<bool> {
        match self.native_own_state_body(entity)? {
            Body::Player(p) => Some(p.is_in_lava()),
            Body::Mob(m) => Some(m.fluids.in_lava),
            Body::Other => None,
        }
    }
    /// The fluids the entity touched at its last fluid update, each with how deep its box is in
    /// it (`IEntityExtension.getFluidTypeHeight`), highest first; empty in no fluid. Players and
    /// mobs: water and lava, the fluids Horizon's entity update tracks. On a client these
    /// are the predicted local player's state or the displayed entity's last fluid update.
    pub(super) fn entity_fluid_heights(&self, entity: EntityRef) -> Option<Vec<(String, f64)>> {
        use horizon_client::motion::{LAVA, WATER};
        Some(
            match self.native_target_body(self.native_entity_read_target(entity)?)? {
                Body::Player(p) => touched_fluids(
                    (p.fluid_height(WATER), p.fluids.was_touching_water),
                    (p.fluid_height(LAVA), p.is_in_lava()),
                ),
                Body::Mob(m) => touched_fluids(
                    (m.fluids.water, m.fluids.in_water),
                    (m.fluids.lava, m.fluids.in_lava),
                ),
                Body::Other => return None,
            },
        )
    }
    /// The fluid at the entity's eyes from its last fluid update
    /// (`IEntityExtension.getFirstEyeInFluidType`): water or lava, none in air. Players and mobs.
    /// On a client this reads its own cached fluid update, without sampling the world again.
    pub(super) fn entity_eye_fluid(&self, entity: EntityRef) -> Option<Option<String>> {
        use horizon_client::motion::{LAVA, WATER};
        Some(
            match self.native_target_body(self.native_entity_read_target(entity)?)? {
                Body::Player(p) => eye_fluid(p.is_eye_in_fluid(WATER), p.is_eye_in_fluid(LAVA)),
                Body::Mob(m) => eye_fluid(m.fluids.eye_in_water, m.fluids.eye_in_lava),
                Body::Other => return None,
            },
        )
    }
    /// Whether the entity's type never burns (`EntityType.fireImmune`):
    /// answers for every entity kind on a server.
    pub(super) fn entity_fire_immune(&self, entity: EntityRef) -> Option<bool> {
        let target = self.native_entity_target(entity)?;
        Some(self.read_entity_base(target)?.fire_immune)
    }
    /// The ticks the entity burns for (`Entity.getRemainingFireTicks`):
    /// answers for every entity kind on a server.
    pub(super) fn entity_fire_ticks(&self, entity: EntityRef) -> Option<i32> {
        let target = self.native_entity_target(entity)?;
        Some(self.read_entity_base(target)?.state.fire_ticks)
    }
    /// `Entity.getPortalCooldown`: a player's own portal state, the falling
    /// block's, a pearl's End gateway state, or the level's for the other
    /// kinds its portal walk carries (zero when it keeps no state for one).
    pub(super) fn entity_portal_cooldown(&self, entity: EntityRef) -> Option<i32> {
        let id = match self.native_entity_target(entity)? {
            // The acting guest's state is in place for its turn (`enter_guest`).
            Target::Player => return Some(self.portals.player.cooldown),
            Target::Guest(conn) => {
                let play = self.lan.as_ref()?.play.get(&conn);
                return Some(play.map_or(0, |p| p.portal.cooldown));
            }
            Target::Falling(id) => {
                return Some(self.falling.iter().find(|f| f.id == id)?.portal.cooldown);
            }
            Target::Projectile(id) => {
                let p = self.creatures.projectiles.iter().find(|p| p.id == id)?;
                if matches!(
                    p.kind,
                    horizon_client::projectiles::ProjectileKind::EnderPearl
                ) {
                    return Some(self.pearl_portal_cooldown(id));
                }
                if !super::nether_portal::is_arrow(p)
                    && !super::nether_portal::is_portal_projectile(p)
                {
                    return None;
                }
                id
            }
            Target::Mob(id)
            | Target::Item(id)
            | Target::Orb(id)
            | Target::Boat(id)
            | Target::Cart(id)
            | Target::Tnt(id)
            | Target::Rocket(id)
            | Target::Trident(id) => id,
            _ => return None,
        };
        Some(self.portals.entities.get(&id).map_or(0, |p| p.cooldown))
    }
    /// `Entity.setPortalCooldown`: writes the value `entity_portal_cooldown`
    /// reads, where that read keeps it — the level's portal state for the
    /// kinds its portal walk carries (mobs, items, experience orbs, boats,
    /// minecarts, primed TNT, fireworks, tridents, arrows and the other
    /// projectiles a chunk saves). Server-only; a negative value or a
    /// client-side write is refused. A positive value blocks portal entry on
    /// the next tick (and is refilled while the entity stands in a portal);
    /// 0 lets it enter at once. The write refuses a player, an acting guest,
    /// a falling block and an ender pearl: their cooldown lives in a store of
    /// its own (the player and guest portal states, the falling block's saved
    /// field, an End gateway traveller) that this write does not own, so it
    /// needs its own owner decision before it can reach them. False for a kind
    /// the read refuses or a stale handle.
    pub(super) fn entity_set_portal_cooldown(&mut self, entity: EntityRef, ticks: i32) -> bool {
        if ticks < 0 || !self.is_logical_server() {
            return false;
        }
        match self.native_entity_target(entity) {
            Some(Target::Projectile(id)) => {
                let Some(projectile) = self.creatures.projectiles.iter().find(|p| p.id == id)
                else {
                    return false;
                };
                if matches!(
                    projectile.kind,
                    horizon_client::projectiles::ProjectileKind::EnderPearl
                ) || (!super::nether_portal::is_arrow(projectile)
                    && !super::nether_portal::is_portal_projectile(projectile))
                {
                    return false;
                }
                self.portals.entities.entry(id).or_default().cooldown = ticks;
                true
            }
            Some(Target::Mob(id))
            | Some(Target::Item(id))
            | Some(Target::Orb(id))
            | Some(Target::Boat(id))
            | Some(Target::Cart(id))
            | Some(Target::Tnt(id))
            | Some(Target::Rocket(id))
            | Some(Target::Trident(id)) => {
                self.portals.entities.entry(id).or_default().cooldown = ticks;
                true
            }
            _ => false,
        }
    }
    /// Sets the remaining fire ticks (`Entity.setRemainingFireTicks`).
    pub(super) fn entity_set_remaining_fire_ticks(
        &mut self,
        entity: EntityRef,
        ticks: i32,
    ) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        self.update_entity_base(target, |state| state.fire_ticks = ticks)
    }
    /// Clears positive fire ticks while retaining fire immunity (`Entity.clearFire`).
    pub(super) fn entity_clear_fire(&mut self, entity: EntityRef) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        self.update_entity_base(target, |state| state.fire_ticks = state.fire_ticks.min(0))
    }
    /// The entity's air (`Entity.getAirSupply`): players and mobs.
    pub(super) fn entity_air_supply(&self, entity: EntityRef) -> Option<i32> {
        match self.native_own_state_body(entity)? {
            Body::Player(p) => Some(p.air),
            Body::Mob(m) => Some(m.air),
            Body::Other => None,
        }
    }
    /// Sets the entity's air (`Entity.setAirSupply`).
    pub(super) fn entity_set_air_supply(&mut self, entity: EntityRef, air: i32) -> bool {
        match self.native_entity_target(entity) {
            Some(Target::Player) => match self.player.as_mut() {
                Some(player) => {
                    player.air = air;
                    true
                }
                None => false,
            },
            Some(Target::Guest(conn)) => match self
                .lan
                .as_mut()
                .and_then(|lan| lan.hub.guests.motion_mut(conn))
            {
                Some(player) => {
                    player.air = air;
                    true
                }
                None => false,
            },
            Some(Target::Mob(id)) => match self.mobs.iter_mut().find(|mob| mob.id == id) {
                Some(mob) => {
                    mob.air = air;
                    mob.needs_sync = true;
                    true
                }
                None => false,
            },
            _ => false,
        }
    }
    /// The most air the entity holds (`Entity.getMaxAirSupply`): 300, a
    /// dolphin's 4800, an axolotl's 6000.
    pub(super) fn entity_max_air_supply(&self, entity: EntityRef) -> Option<i32> {
        match self.native_own_state_body(entity)? {
            Body::Mob(m) => Some(max_air(Some(m.species()))),
            _ => Some(max_air(None)),
        }
    }
    /// Whether the entity makes no sounds (`Entity.isSilent`, its `Silent` tag).
    pub(super) fn entity_is_silent(&self, entity: EntityRef) -> Option<bool> {
        let target = self.native_entity_target(entity)?;
        Some(self.read_entity_base(target)?.state.silent)
    }
    /// Silences the entity or lets it make sounds again (`Entity.setSilent`).
    pub(super) fn entity_set_silent(&mut self, entity: EntityRef, silent: bool) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        self.update_entity_base(target, |state| state.silent = silent)
    }
    /// Whether the entity's model is hidden (`Entity.isInvisible`): the
    /// invisibility effect on a player or a mob, a mob's, armor stand's,
    /// item frame's or glow item frame's flag.
    pub(super) fn entity_is_invisible(&self, entity: EntityRef) -> Option<bool> {
        match self.native_entity_target(entity)? {
            Target::Player => Some(self.potions.effects.get("invisibility").is_some()),
            Target::Guest(conn) => Some(
                self.command_guest(conn)?
                    .effects
                    .get("invisibility")
                    .is_some(),
            ),
            Target::Mob(id) => {
                let m = self.mobs.iter().find(|m| m.id == id)?;
                Some(m.is_invisible())
            }
            Target::Stand(id) => Some(self.armor_stands.iter().find(|s| s.id == id)?.invisible),
            Target::Frame(id) => Some(self.item_frames.iter().find(|f| f.id == id)?.invisible),
            _ => None,
        }
    }
    /// Sets the entity's frozen ticks (`Entity.setTicksFrozen`).
    pub(super) fn entity_set_ticks_frozen(&mut self, entity: EntityRef, ticks: i32) -> bool {
        match self.native_entity_target(entity) {
            Some(Target::Player) => self.player.as_mut().is_some_and(|p| {
                p.ticks_frozen = ticks;
                true
            }),
            Some(Target::Guest(conn)) => self
                .lan
                .as_mut()
                .and_then(|lan| lan.hub.guests.motion_mut(conn))
                .is_some_and(|p| {
                    p.ticks_frozen = ticks;
                    true
                }),
            Some(Target::Mob(id)) => self.mobs.iter_mut().find(|m| m.id == id).is_some_and(|m| {
                m.ticks_frozen = ticks;
                m.needs_sync = true;
                true
            }),
            _ => false,
        }
    }
    /// Returns the entity's persistent glowing tag (`Entity.hasGlowingTag`).
    pub(super) fn entity_glowing(&self, entity: EntityRef) -> Option<bool> {
        let target = self.native_entity_target(entity)?;
        Some(self.read_entity_base(target)?.state.glowing)
    }
    /// Returns the entity's no-gravity flag (`Entity.isNoGravity`).
    pub(super) fn entity_no_gravity(&self, entity: EntityRef) -> Option<bool> {
        let target = self.native_entity_target(entity)?;
        Some(self.read_entity_base(target)?.state.no_gravity)
    }
    /// Returns the entity's frozen ticks (`Entity.getTicksFrozen`): players and mobs;
    /// `None` for other kinds or stale handles. On a client, reads the client's current
    /// value for the local player and tracked mobs (as synced and, for the local player,
    /// locally ticked between packets), which can lag or differ from the server's
    /// authoritative count.
    pub(super) fn entity_ticks_frozen(&self, entity: EntityRef) -> Option<i32> {
        match self.native_target_body(self.native_entity_read_target(entity)?)? {
            Body::Player(p) => Some(p.ticks_frozen),
            Body::Mob(m) => Some(m.ticks_frozen),
            _ => None,
        }
    }
    /// Ticks the entity has lived (`Entity.tickCount`): on a server, mobs,
    /// item entities, experience orbs, minecarts and general rows; on a
    /// client, every entity of the level it shows (tracked remote entities
    /// and the local player). Wraps as vanilla's `int` does.
    pub(super) fn entity_tick_count(&self, entity: EntityRef) -> Option<i32> {
        if !self.is_logical_server() {
            let remote = self.remote.as_ref().filter(|r| r.logged_in)?;
            (self.native_lifecycle.epoch() == Some(entity.epoch())).then_some(())?;
            let id = i32::try_from(entity.id()).ok()?;
            if id == remote.entity_id {
                return self.player.as_ref().map(|_| remote.own_tick_count);
            }
            return remote.entities.get(&id).map(|t| t.tick_count);
        }
        Some(match self.native_entity_target(entity)? {
            Target::Player => self.player.as_ref()?.health.tick_count,
            Target::Guest(conn) => {
                let guest = self.command_guest(conn)?;
                // The next body's count, in `guest_body::initialize`'s order: the
                // loaded body first, then a carried count overwriting it. A guest
                // with none of these gets its fresh body's 0 (`new_body(false)`
                // clears the carried count, so a respawned body starts at 0 too).
                guest
                    .motion
                    .as_deref()
                    .map(|m| m.health.tick_count)
                    .or(guest.carried_ticks)
                    .or_else(|| guest.loaded_body.map(|b| b.tick_count))
                    .unwrap_or(0)
            }
            Target::Mob(id) => self.mobs.iter().find(|m| m.id == id)?.age as i32,
            Target::Item(id) => self.dropped.iter().find(|i| i.id == id)?.ticks as i32,
            Target::Orb(id) => self.orbs.iter().find(|o| o.id == id)?.ticks as i32,
            Target::Cart(id) => self.carts.iter().find(|c| c.id == id)?.tick_count,
            Target::General(id) => {
                self.resident_entities
                    .general
                    .rows
                    .iter()
                    .find(|r| r.id == id)?
                    .age as i32
            }
            _ => return None,
        })
    }
    /// Sets the entity's persistent glowing tag (`Entity.setGlowingTag`).
    pub(super) fn entity_set_glowing(&mut self, entity: EntityRef, glowing: bool) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        self.update_entity_base(target, |state| state.glowing = glowing)
    }
    /// `Creeper.getSwelling`: see `EntitiesHost::entity_creeper_swelling`.
    pub(super) fn entity_creeper_swelling(&self, entity: EntityRef, partial: f32) -> Option<f32> {
        let Target::Mob(id) = self.native_entity_read_target(entity)? else {
            return None;
        };
        let mob = self
            .mobs
            .iter()
            .find(|m| m.id == id && m.species() == Species::Creeper)?;
        Some(horizon_client::mobs::render::creeper_swelling(mob, partial))
    }
    /// Explodes an entity now, as its own explosion would: primed TNT explodes where it
    /// stands with its power (`PrimedTnt.explode`), and a creeper is lit and explodes at once
    /// (`Creeper.explodeCreeper`). The entity is gone after its explosion. False for a stale
    /// handle, a kind that does not explode, or when the explosion itself fails.
    pub(super) fn entity_detonate(&mut self, entity: EntityRef) -> bool {
        match self.native_entity_target(entity) {
            Some(Target::Tnt(id)) => {
                let Some(i) = self.tnts.iter().position(|t| t.id == id) else {
                    return false;
                };
                self.explode_primed_tnt(i).is_ok()
            }
            Some(Target::Mob(id)) => {
                let mut events = Vec::new();
                let Some(mob) = self
                    .mobs
                    .iter_mut()
                    .find(|m| m.id == id && m.species() == Species::Creeper)
                else {
                    return false;
                };
                // Creeper.ignite: the fuse is lit, and the swell is at its end.
                mob.swell = mob.max_swell;
                mob.extra.flag = true;
                horizon_client::mobs::hostile::creeper_tick(mob, &mut events);
                self.mobs.retain(|m| m.id != id);
                self.last_hurt_by_player.remove(&id);
                self.handle_mob_events(events).is_ok()
            }
            _ => false,
        }
    }

    /// `PrimedTnt.setFuse` (Paper's `TNTPrimed#setFuseTicks`): the ticks left before this primed TNT
    /// explodes. False for a negative count, a stale handle or an entity that is not primed TNT.
    pub(super) fn entity_set_fuse(&mut self, entity: EntityRef, ticks: i32) -> bool {
        if ticks < 0 {
            return false;
        }
        let Some(Target::Tnt(id)) = self.native_entity_target(entity) else {
            return false;
        };
        self.tnts.iter_mut().find(|t| t.id == id).is_some_and(|t| {
            t.fuse = ticks;
            true
        })
    }
    /// Sets a declared general entity's bounding box dimensions (`width` and `height`, in blocks).
    pub(super) fn entity_set_dimensions(
        &mut self,
        entity: EntityRef,
        width: f64,
        height: f64,
    ) -> bool {
        if !width.is_finite() || !height.is_finite() || width < 0.0 || height < 0.0 {
            return false;
        }
        let Some(Target::General(id)) = self.native_entity_target(entity) else {
            return false;
        };
        self.resident_entities
            .general
            .rows
            .iter_mut()
            .find(|row| row.id == id && !row.is_collidable())
            .is_some_and(|row| {
                row.dimensions_override = Some((width, height));
                true
            })
    }

    /// Sets or clears a declared general entity's render culling box (relative to its position).
    pub(super) fn entity_set_render_bounding_box(
        &mut self,
        entity: EntityRef,
        bounds: Option<[[f64; 3]; 2]>,
    ) -> bool {
        if let Some([min, max]) = bounds {
            for axis in 0..3 {
                if min[axis].is_nan() || max[axis].is_nan() || min[axis] > max[axis] {
                    return false;
                }
            }
        }
        let Some(Target::General(id)) = self.native_entity_target(entity) else {
            return false;
        };
        self.resident_entities
            .general
            .rows
            .iter_mut()
            .find(|row| row.id == id)
            .is_some_and(|row| {
                row.render_bounds_override = bounds;
                true
            })
    }

    /// Sets whether a declared general entity is pickable by the player crosshair (`Entity.isPickable`).
    pub(super) fn entity_set_pickable(&mut self, entity: EntityRef, pickable: bool) -> bool {
        let Some(Target::General(id)) = self.native_entity_target(entity) else {
            return false;
        };
        self.resident_entities
            .general
            .rows
            .iter_mut()
            .find(|row| row.id == id)
            .is_some_and(|row| {
                row.pickable_override = Some(pickable);
                true
            })
    }

    /// Sets the entity's no-gravity flag (`Entity.setNoGravity`).
    pub(super) fn entity_set_no_gravity(&mut self, entity: EntityRef, no_gravity: bool) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        let updated = self.update_entity_base(target, |state| state.no_gravity = no_gravity);
        // A dropped item's synced data is sent again only while it needs
        // syncing, so the new flag reaches clients (both ways) instead of
        // waiting for the item to move or be picked up.
        if updated
            && let Target::Item(id) = target
            && let Some(item) = self.dropped.iter_mut().find(|i| i.id == id)
        {
            item.needs_sync = true;
        }
        updated
    }
    /// Sets the entity's shared invisibility flag (`Entity.setInvisible`) for mobs, armor stands,
    /// item frames and glow item frames. Returns false for players, guests and other kinds.
    pub(super) fn entity_set_invisible(&mut self, entity: EntityRef, invisible: bool) -> bool {
        match self.native_entity_target(entity) {
            Some(Target::Mob(id)) => self.mobs.iter_mut().find(|m| m.id == id).is_some_and(|m| {
                m.invisible = invisible;
                m.needs_sync = true;
                true
            }),
            Some(Target::Stand(id)) => self
                .armor_stands
                .iter_mut()
                .find(|s| s.id == id)
                .is_some_and(|s| {
                    s.invisible = invisible;
                    true
                }),
            Some(Target::Frame(id)) => {
                let Some(frame) = self.item_frames.iter_mut().find(|f| f.id == id) else {
                    return false;
                };
                frame.invisible = invisible;
                let pos = frame.pos;
                self.world.modified.insert((pos[0] >> 4, pos[2] >> 4));
                true
            }
            _ => false,
        }
    }
    /// The entity's pose (`Entity.getPose`) as `Pose` names it: `standing`,
    /// `crouching`, `swimming`, `sleeping`, a warden's `roaring`... Kinds
    /// with no pose stand.
    pub(super) fn entity_pose(&self, entity: EntityRef) -> Option<&'static str> {
        Some(match self.native_own_state_body(entity)? {
            Body::Player(p) => player_pose(p.pose),
            Body::Mob(m) => POSES.get(usize::from(sync::pose_id(m))).copied()?,
            Body::Other => POSES[0],
        })
    }
    /// Sets the entity's pose (`Entity.setPose`), refreshing dimensions and marking mobs for sync.
    pub(super) fn entity_set_pose(
        &mut self,
        entity: EntityRef,
        pose: mod_api::Pose,
        hold: bool,
    ) -> bool {
        if !self.is_logical_server() {
            return false;
        }
        match self.native_entity_target(entity) {
            Some(Target::Player) => {
                let Some(avatar) = avatar_pose(pose) else {
                    return false;
                };
                self.player
                    .as_mut()
                    .is_some_and(|p| p.set_held_pose(avatar, hold).is_ok())
            }
            Some(Target::Guest(conn)) => {
                let Some(avatar) = avatar_pose(pose) else {
                    return false;
                };
                self.lan
                    .as_mut()
                    .and_then(|lan| lan.hub.guests.motion_mut(conn))
                    .is_some_and(|p| p.set_held_pose(avatar, hold).is_ok())
            }
            Some(Target::Mob(id)) => {
                let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) else {
                    return false;
                };
                if matches!(
                    mob.species(),
                    Species::Warden
                        | Species::Breeze
                        | Species::Camel
                        | Species::CamelHusk
                        | Species::Sniffer
                        | Species::Mannequin
                ) || matches!(&*mob.kind.id, "minecraft:player" | "minecraft:mannequin")
                    || horizon_client::mobs::villager::sleeping(mob)
                {
                    return false;
                }
                sync::set_pose(mob, pose.id() as u8);
                mob.needs_sync = true;
                true
            }
            _ => false,
        }
    }
    /// `Entity.getPistonPushReaction`: reads the live `Entity` body on either
    /// logical side (including an armor stand's live marker flag and a general
    /// row's catalog reaction), falling back to vanilla's non-body overrides
    /// and the general-type catalog for tracked rows without a simulated body.
    pub(super) fn entity_piston_push_reaction(
        &self,
        entity: EntityRef,
    ) -> Option<mod_api::PushReaction> {
        use super::entity::{Entity as _, entity_lists_of, for_each_entity};
        if let Some(target) = self.native_entity_read_target(entity) {
            return match target {
                Target::Mob(id)
                | Target::Item(id)
                | Target::Orb(id)
                | Target::Projectile(id)
                | Target::Stand(id)
                | Target::Boat(id)
                | Target::Cart(id)
                | Target::Tnt(id)
                | Target::Falling(id)
                | Target::Rocket(id)
                | Target::Trident(id)
                | Target::General(id) => {
                    for_each_entity!(entity_lists_of!(self), body => {
                        if body.id() == id {
                            return Some(world_push_reaction_to_api(body.get_piston_push_reaction()));
                        }
                    });
                    None
                }
                Target::Spawner(_) | Target::Cloud(_) => Some(mod_api::PushReaction::IgnoreEntity),
                Target::Other(id) => {
                    let other = self.others.iter().find(|o| o.id == id)?;
                    Some(push_reaction_for_non_body_kind(&other.kind))
                }
                Target::Player
                | Target::Guest(_)
                | Target::Frame(_)
                | Target::Painting(_)
                | Target::Cushion(_)
                | Target::Knot(_)
                | Target::Crystal(_)
                | Target::Dragon(_)
                | Target::DragonPart(_)
                | Target::Fangs(_)
                | Target::Hook(_) => Some(mod_api::PushReaction::PushPull),
            };
        }
        let (kind, _) = self.native_client_tracked(entity)?;
        Some(push_reaction_for_non_body_kind(kind))
    }
    /// Whether the entity is an instance of vanilla's `HangingEntity`:
    /// paintings, item frames and glow item frames (`true`); leash knots,
    /// cushions and all other entities (`false`).
    pub(super) fn entity_is_hanging(&self, entity: EntityRef) -> Option<bool> {
        if let Some(target) = self.native_entity_read_target(entity) {
            return match target {
                Target::Frame(_) | Target::Painting(_) => Some(true),
                Target::Other(id) => {
                    let other = self.others.iter().find(|o| o.id == id)?;
                    Some(is_hanging_kind(&other.kind))
                }
                _ => Some(false),
            };
        }
        let (kind, _) = self.native_client_tracked(entity)?;
        Some(is_hanging_kind(kind))
    }
    /// Locates a live mob by id without scanning `self.mobs` when the resident
    /// table or client mob index already points to its row.
    fn native_mob_by_id(&self, id: u32) -> Option<&Mob> {
        use horizon_client::join_seq::residency::Kind;
        if let Some(at) = self
            .resident_entities
            .table
            .try_borrow_mut()
            .ok()
            .and_then(|mut table| table.peek_location(id))
            && at.owner.kind == Kind::Mob
            && at.owner.dimension == self.dim.key()
            && let Some(index) = self.mobs.locate(at.join)
        {
            let mob = &self.mobs[index];
            if mob.id == id {
                return (!mob.removed).then_some(mob);
            }
        }
        if let Some(index) = self.mob_index.cached(&self.mobs, id) {
            let mob = &self.mobs[index];
            return (!mob.removed).then_some(mob);
        }
        self.mobs.iter().find(|m| m.id == id && !m.removed)
    }
    /// The living entity's main arm (`LivingEntity.getMainArm`).
    pub(super) fn entity_main_arm(&self, entity: EntityRef) -> Option<mod_api::MainHand> {
        let hand_from_left = |left: bool| {
            if left {
                mod_api::MainHand::Left
            } else {
                mod_api::MainHand::Right
            }
        };
        if !self.is_logical_server() {
            return match self.native_client_entity_target(entity)? {
                Target::Player => Some(hand_from_left(self.settings.main_hand_left)),
                Target::Mob(id) => Some(hand_from_left(self.native_mob_by_id(id)?.main_arm_left())),
                Target::Stand(_) | Target::Dragon(_) => Some(mod_api::MainHand::Right),
                _ => None,
            };
        }
        match self.native_entity_target(entity)? {
            Target::Player => {
                if let Some(conn) = self.lan_acting {
                    Some(crate::game::lan::main_hand(
                        self.command_guest(conn)?.info.main_hand,
                    ))
                } else {
                    self.player.as_ref()?;
                    Some(hand_from_left(self.settings.main_hand_left))
                }
            }
            Target::Guest(conn) => Some(crate::game::lan::main_hand(
                self.command_guest(conn)?.info.main_hand,
            )),
            Target::Mob(id) => Some(hand_from_left(self.native_mob_by_id(id)?.main_arm_left())),
            Target::Stand(_) | Target::Dragon(_) => Some(mod_api::MainHand::Right),
            _ => None,
        }
    }
}

fn world_push_reaction_to_api(
    reaction: horizon_world::level::data::PushReaction,
) -> mod_api::PushReaction {
    use horizon_world::level::data::PushReaction as World;
    match reaction {
        World::PushPull => mod_api::PushReaction::PushPull,
        World::Push => mod_api::PushReaction::Push,
        World::Popped => mod_api::PushReaction::Popped,
        World::Immoveable => mod_api::PushReaction::Immoveable,
        World::IgnoreEntity => mod_api::PushReaction::IgnoreEntity,
    }
}

/// Vanilla's `Entity.getPistonPushReaction` for entity kinds with no
/// piston-pushed `Entity` body, plus the general-type catalog for tracked
/// general rows without a simulated body.
fn push_reaction_for_non_body_kind(kind: &str) -> mod_api::PushReaction {
    let catalog = super::general::general_type_catalog();
    if let Some(slot) = catalog.slot(kind) {
        return catalog.push_reaction(slot);
    }
    match kind {
        "minecraft:area_effect_cloud"
        | "minecraft:block_display"
        | "minecraft:item_display"
        | "minecraft:text_display"
        | "minecraft:interaction"
        | "minecraft:marker"
        | "minecraft:ominous_item_spawner" => mod_api::PushReaction::IgnoreEntity,
        _ => mod_api::PushReaction::PushPull,
    }
}

/// Vanilla's `instanceof HangingEntity`: `Painting`, `ItemFrame` and `GlowItemFrame`.
/// `LeashFenceKnotEntity` and `Cushion` extend `BlockAttachedEntity` directly.
fn is_hanging_kind(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:painting" | "minecraft:item_frame" | "minecraft:glow_item_frame"
    )
}

/// `(fluid, height)` for each fluid `(height, touched)` the entity touched, highest first;
/// water before lava at the same height (`getMaxHeightFluidType`'s order).
fn touched_fluids(water: (f64, bool), lava: (f64, bool)) -> Vec<(String, f64)> {
    let mut heights: Vec<(String, f64)> = [("minecraft:water", water), ("minecraft:lava", lava)]
        .into_iter()
        .filter(|(_, (_, touched))| *touched)
        .map(|(fluid, (height, _))| (fluid.to_owned(), height))
        .collect();
    // A stable sort keeps water first in a tie.
    heights.sort_by(|a, b| b.1.total_cmp(&a.1));
    heights
}

/// The first fluid at the eyes: water, then lava, as the trackers are kept.
fn eye_fluid(water: bool, lava: bool) -> Option<String> {
    let fluid = if water {
        Some("minecraft:water")
    } else {
        lava.then_some("minecraft:lava")
    };
    fluid.map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::super::{
        native_client_session::tests::logged_client,
        native_entity_refs::tests::{with_client_game, with_game},
        native_guest_turn_tests::with_guests,
    };
    use super::*;
    use horizon_client::{
        entities::ArmorStand,
        items::ItemStack,
        projectiles::{Projectile, ProjectileKind},
    };
    use horizon_core::geometry::Vec3;
    use mod_api::{MainHand, WorldEpoch};

    /// The reads' order: highest first, water before lava in a tie, an untouched fluid left
    /// out even with a height, and nothing for an entity in neither.
    #[test]
    fn fluid_reads_list_the_touched_fluids_highest_first() {
        let (water, lava) = ("minecraft:water".to_owned(), "minecraft:lava".to_owned());
        assert_eq!(
            touched_fluids((0.5, true), (1.25, true)),
            [(lava.clone(), 1.25), (water.clone(), 0.5)]
        );
        assert_eq!(
            touched_fluids((0.75, true), (0.75, true)),
            [(water.clone(), 0.75), (lava.clone(), 0.75)]
        );
        assert_eq!(
            touched_fluids((0.4, true), (0.2, false)),
            [(water.clone(), 0.4)]
        );
        assert!(touched_fluids((0.0, false), (0.0, false)).is_empty());
        assert_eq!(eye_fluid(true, true), Some(water));
        assert_eq!(eye_fluid(false, true), Some(lava));
        assert_eq!(eye_fluid(false, false), None);
    }

    #[test]
    fn main_hand_maps_vanilla_arm_ids() {
        assert_eq!(crate::game::lan::main_hand(0), MainHand::Left);
        assert_eq!(crate::game::lan::main_hand(1), MainHand::Right);
        assert_eq!(crate::game::lan::main_hand(2), MainHand::Left);
        assert_eq!(crate::game::lan::main_hand(-1), MainHand::Left);
    }

    #[test]
    #[ignore = "daily"]
    fn a_client_reads_the_main_arm_the_server_sent() {
        use horizon_protocol::{
            entity_data::{Value, serializer},
            packets::play::{self, Clientbound as C},
        };

        with_client_game(|game| {
            let _server = logged_client(game);
            // The own-player resolver needs the local body `logged_client` omits.
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let local_id = game.remote.as_ref().unwrap().entity_id as u32;
            let local = game.entity(local_id).unwrap();
            game.settings.main_hand_left = false;
            assert_eq!(local.main_arm(game), Some(MainHand::Right));
            game.settings.main_hand_left = true;
            assert_eq!(local.main_arm(game), Some(MainHand::Left));

            let entity_type_id = |game: &Game<'_>, name: &str| {
                game.remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:entity_type")
                    .and_then(|ids| ids.id(name))
                    .unwrap()
            };
            let zombie_kind = entity_type_id(game, "minecraft:zombie");
            let player_kind = entity_type_id(game, "minecraft:player");
            let orb_kind = entity_type_id(game, "minecraft:experience_orb");

            game.handle_packet(C::AddEntity(play::AddEntity {
                id: 41,
                uuid: 41,
                kind: zombie_kind,
                position: [1.0, 64.0, 1.0],
                velocity: [0.0, 0.0, 0.0],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
            // A player AddEntity is refused until player info registers its
            // UUID in the roster (`tab_players`), and with the client's own (42).
            game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                actions: 1,
                entries: vec![play::PlayerInfo {
                    uuid: 44,
                    name: Some("Remote".into()),
                    listed: Some(false),
                    ..Default::default()
                }],
            }))
            .unwrap();
            game.handle_packet(C::AddEntity(play::AddEntity {
                id: 42,
                uuid: 44,
                kind: player_kind,
                position: [2.0, 64.0, 1.0],
                velocity: [0.0, 0.0, 0.0],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
            game.handle_packet(C::AddEntity(play::AddEntity {
                id: 43,
                uuid: 43,
                kind: orb_kind,
                position: [3.0, 64.0, 1.0],
                velocity: [0.0, 0.0, 0.0],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();

            let zombie = game.entity(41).unwrap();
            let remote_player = game.entity(42).unwrap();
            let orb = game.entity(43).unwrap();
            assert_eq!(zombie.main_arm(game), Some(MainHand::Right));
            assert_eq!(remote_player.main_arm(game), Some(MainHand::Right));
            assert_eq!(orb.main_arm(game), None);

            // Zombie: DATA_MOB_FLAGS_ID bit 2 (left-handed).
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 41,
                values: vec![(15, serializer::BYTE, Value::Byte(2))],
            }))
            .unwrap();
            assert_eq!(zombie.main_arm(game), Some(MainHand::Left));
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 41,
                values: vec![(15, serializer::BYTE, Value::Byte(0))],
            }))
            .unwrap();
            assert_eq!(zombie.main_arm(game), Some(MainHand::Right));

            // Remote player: DATA_PLAYER_MAIN_HAND (0 = left, 1 = right).
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 42,
                values: vec![(15, serializer::HUMANOID_ARM, Value::Id(0))],
            }))
            .unwrap();
            assert_eq!(remote_player.main_arm(game), Some(MainHand::Left));
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 42,
                values: vec![(15, serializer::HUMANOID_ARM, Value::Id(1))],
            }))
            .unwrap();
            assert_eq!(remote_player.main_arm(game), Some(MainHand::Right));

            // Untracked handle returns None.
            let untracked = EntityRef::new(local.epoch(), 9999);
            assert_eq!(untracked.main_arm(game), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_server_reads_the_reported_main_hand_and_the_left_handed_flag() {
        with_guests(|game| {
            let guest_entity_id = game.lan.as_ref().unwrap().hub.guests[0].entity_id as u32;
            let guest_ref = game.entity(guest_entity_id).unwrap();

            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.info.main_hand = 0);
            assert_eq!(guest_ref.main_arm(game), Some(MainHand::Left));
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.info.main_hand = 1);
            assert_eq!(guest_ref.main_arm(game), Some(MainHand::Right));

            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut zombie = Mob::new(201, kind, Vec3::new(0.0, 64.0, 0.0), 0.0);
            zombie.extra.left_handed = false;
            game.mobs.push(zombie);
            let zombie_ref = game.entity(201).unwrap();
            assert_eq!(zombie_ref.main_arm(game), Some(MainHand::Right));
            game.mobs.last_mut().unwrap().extra.left_handed = true;
            assert_eq!(zombie_ref.main_arm(game), Some(MainHand::Left));

            let stale = EntityRef::new(zombie_ref.epoch(), 99999);
            assert_eq!(stale.main_arm(game), None);
        });
    }

    #[test]
    fn poses_keep_vanillas_ids() {
        assert_eq!(POSES[usize::from(sync::SITTING)], "sitting");
        assert_eq!(POSES[usize::from(sync::INHALING)], "inhaling");
        for pose in [
            Pose::Standing,
            Pose::Crouching,
            Pose::Swimming,
            Pose::FallFlying,
            Pose::SpinAttack,
            Pose::Sleeping,
        ] {
            let id = POSES.iter().position(|p| *p == player_pose(pose));
            assert_eq!(id.map(|i| Pose::from_id(i as i32)), Some(pose));
        }
        for id in 0..=17 {
            assert_eq!(mod_api::Pose::from_id(id).id(), id);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn mob_setters_update_stored_state() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(42, kind, Vec3::ZERO, 0.0));
            let entity = game.entity(42).unwrap();
            assert!(entity.set_air_supply(game, -7));
            assert_eq!(game.mobs[0].air, -7);
            assert!(entity.set_remaining_fire_ticks(game, 37));
            assert_eq!(game.mobs[0].fire_ticks, 37);
            assert!(entity.clear_fire(game));
            assert_eq!(game.mobs[0].fire_ticks, 0);
            assert!(game.entity_set_remaining_fire_ticks(entity, -12));
            assert!(game.entity_clear_fire(entity));
            assert_eq!(game.mobs[0].fire_ticks, -12);
            assert!(entity.set_ticks_frozen(game, 31));
            assert_eq!(game.mobs[0].ticks_frozen, 31);
            assert!(entity.set_invisible(game, true));
            assert!(game.mobs[0].invisible);
            game.mobs[0].add_effect("minecraft:invisibility", 100, 0);
            assert!(entity.set_invisible(game, false));
            assert_eq!(entity.is_invisible(game), Some(false));
            assert!(entity.set_glowing(game, true));
            assert!(game.mobs[0].glowing);
            assert!(entity.set_no_gravity(game, true));
            assert!(game.mobs[0].no_gravity);
            assert!(game.mobs[0].needs_sync);
        });
    }

    fn with_player(test: impl FnOnce(&mut Game<'_>, EntityRef)) {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let player = game.entity(20).unwrap();
            test(game, player);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn fire_ticks_reads_supported_entities_and_refuses_others() {
        with_player(|game, player| {
            game.player.as_mut().unwrap().fire_ticks = 0;
            assert_eq!(player.fire_ticks(game), Some(0));
            game.player.as_mut().unwrap().fire_ticks = -12;
            assert_eq!(player.fire_ticks(game), Some(-12));

            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(42, kind, Vec3::ZERO, 0.0));
            game.mobs[0].fire_ticks = 37;
            let mob = game.entity(42).unwrap();
            assert_eq!(mob.fire_ticks(game), Some(37));

            game.armor_stands.push(ArmorStand::new(43, Vec3::ZERO, 0.0));
            game.armor_stands[0].fire_ticks = 23;
            let stand = game.entity(43).unwrap();
            assert_eq!(stand.fire_ticks(game), Some(23));

            game.spawn_item(ItemStack::new("minecraft:stone", 1), [0.0; 3], [0.0; 3], 0);
            game.dropped[0].fire_ticks = 19;
            let item = game.entity(game.dropped[0].id).unwrap();
            assert_eq!(item.fire_ticks(game), Some(19));

            game.boats.push(super::super::boats::Boat::new(
                44,
                "oak".into(),
                Vec3::ZERO,
                0.0,
            ));
            let boat = game.entity(44).unwrap();
            assert_eq!(boat.fire_ticks(game), Some(0));
            assert!(boat.set_remaining_fire_ticks(game, 15));
            assert_eq!(boat.fire_ticks(game), Some(15));
            let stale = EntityRef::new(WorldEpoch::new(mob.epoch().get() + 1), mob.id());
            assert_eq!(stale.fire_ticks(game), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn tick_count_reads_supported_entities_and_refuses_others() {
        use super::super::minecarts::{CartKind, Minecart};
        use horizon_client::entities::ExperienceOrb;
        use horizon_client::lan::guest::SavedBody;

        with_guests(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
            let player = game.entity(20).unwrap();
            game.player.as_mut().unwrap().health.tick_count = 314;
            assert_eq!(player.tick_count(game), Some(314));

            let (acting, parked) = (game.entity(12).unwrap(), game.entity(13).unwrap());
            // Acting guest reads its live body's tick_count during its turn and after leaving.
            game.as_guest(12, |game| {
                game.player.as_mut().unwrap().health.tick_count = 88;
                assert_eq!(acting.tick_count(game), Some(88));
            })
            .unwrap();
            assert_eq!(acting.tick_count(game), Some(88));
            assert_eq!(player.tick_count(game), Some(314));

            // Parking a guest into SavedBody preserves tick_count while parked and after swap-in.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| {
                    let mut motion = PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
                    motion.health.tick_count = 512;
                    g.loaded_body = Some(SavedBody::of(&motion));
                    g.motion = None;
                })
                .unwrap();
            assert_eq!(parked.tick_count(game), Some(512));
            game.as_guest(13, |game| {
                assert_eq!(parked.tick_count(game), Some(512));
                game.player.as_mut().unwrap().health.tick_count = 513;
                assert_eq!(parked.tick_count(game), Some(513));
            })
            .unwrap();
            assert_eq!(parked.tick_count(game), Some(513));

            // With no live body, a carried count wins over the loaded body (the
            // order `guest_body::initialize` applies them in), and a guest with
            // neither reads its fresh body's 0.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| {
                    let mut motion = PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
                    motion.health.tick_count = 512;
                    g.loaded_body = Some(SavedBody::of(&motion));
                    g.carried_ticks = Some(600);
                    g.motion = None;
                })
                .unwrap();
            assert_eq!(parked.tick_count(game), Some(600));
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| {
                    g.loaded_body = None;
                    g.carried_ticks = None;
                    g.motion = None;
                })
                .unwrap();
            assert_eq!(parked.tick_count(game), Some(0));

            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(42, kind, Vec3::ZERO, 0.0));
            game.mobs[0].age = 2401;
            game.mobs[0].extra.age = -24000;
            let mob = game.entity(42).unwrap();
            assert_eq!(mob.tick_count(game), Some(2401));

            game.spawn_item(ItemStack::new("minecraft:stone", 1), [0.0; 3], [0.0; 3], 0);
            game.dropped[0].ticks = 77;
            game.dropped[0].age = 5000;
            let item = game.entity(game.dropped[0].id).unwrap();
            assert_eq!(item.tick_count(game), Some(77));

            game.orbs.push(ExperienceOrb {
                attachment_lifetime: Default::default(),
                fall_distance: 0.0,
                rotation: [0.0, 0.0],
                join: Default::default(),
                section_order: 0,
                id: 43,
                position: Vec3::ZERO,
                previous: Vec3::ZERO,
                velocity: Vec3::ZERO,
                value: 7,
                age: 600,
                on_ground: true,
                support: Default::default(),
                count: 1,
                fire_ticks: 0,
                ticks: 21,
                health: 5,
                air: 300,
                no_gravity: true,
                following: None,
                first_tick: false,
                size_answer: None,
            });
            let orb = game.entity(43).unwrap();
            assert_eq!(orb.tick_count(game), Some(21));

            game.carts
                .push(Minecart::new(44, CartKind::Rideable, Vec3::ZERO));
            game.carts.update(0, |c| c.tick_count = 5);
            let cart = game.entity(44).unwrap();
            assert_eq!(cart.tick_count(game), Some(5));

            game.boats.push(super::super::boats::Boat::new(
                45,
                "oak".into(),
                Vec3::ZERO,
                0.0,
            ));
            let boat = game.entity(45).unwrap();
            assert_eq!(boat.tick_count(game), None);
            let stale = EntityRef::new(WorldEpoch::new(mob.epoch().get() + 1), mob.id());
            assert_eq!(stale.tick_count(game), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_reads_simulated_kinds_and_refuses_others() {
        use super::super::{
            Dim, FallingBlock, boats::Boat, fireworks::Rocket, minecarts::CartKind,
            minecarts::Minecart, trident::ThrownTrident,
        };
        use horizon_client::entities::ExperienceOrb;
        use horizon_core::position::BlockPos;

        with_guests(|game| {
            // Players keep their own state: in place during their turn, beside the hub otherwise.
            let host = game.lan.as_mut().unwrap();
            host.play.entry(12).or_default().portal.cooldown = 7;
            host.play.entry(13).or_default().portal.cooldown = 4;
            game.portals.player.cooldown = 99;
            let (acting, other) = (game.entity(12).unwrap(), game.entity(13).unwrap());
            assert_eq!(acting.portal_cooldown(game), Some(7));
            game.as_guest(12, |game| {
                assert_eq!(acting.portal_cooldown(game), Some(7));
                assert_eq!(other.portal_cooldown(game), Some(4));
            })
            .unwrap();
            assert_eq!(acting.portal_cooldown(game), Some(7));
            assert_eq!(other.portal_cooldown(game), Some(4));

            // A mob counts down from `setPortalCooldown`'s 300 as the level ticks.
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs.push(Mob::new(40, kind, Vec3::ZERO, 0.0));
            let mob = game.entity(40).unwrap();
            assert_eq!(mob.portal_cooldown(game), Some(0));
            game.set_portal_cooldown(40);
            assert_eq!(mob.portal_cooldown(game), Some(300));
            game.handle_entity_portals();
            assert_eq!(mob.portal_cooldown(game), Some(299));

            // The other kinds the level carries through portals.
            game.spawn_item(ItemStack::new("minecraft:stone", 1), [0.0; 3], [0.0; 3], 0);
            let item = game.dropped[0].id;
            game.orbs.push(ExperienceOrb {
                attachment_lifetime: Default::default(),
                fall_distance: 0.0,
                rotation: [0.0, 0.0],
                join: Default::default(),
                section_order: 0,
                no_gravity: false,
                id: 41,
                position: Vec3::ZERO,
                previous: Vec3::ZERO,
                velocity: Vec3::ZERO,
                value: 1,
                age: 0,
                on_ground: false,
                support: Default::default(),
                count: 1,
                fire_ticks: 0,
                ticks: 0,
                health: 5,
                air: 300,
                following: None,
                first_tick: false,
                size_answer: None,
            });
            game.boats
                .push(Boat::new(42, "oak".into(), Vec3::ZERO, 0.0));
            game.carts
                .push(Minecart::new(43, CartKind::Rideable, Vec3::ZERO));
            game.add_primed_tnt(BlockPos::new(0, 64, 0), 0.0, 80, None, None);
            let tnt = game.tnts[0].id;
            let arrow = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::ZERO,
                None,
            );
            game.add_projectile(arrow);
            let arrow = game.creatures.projectiles[0].id;
            game.add_projectile(Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None));
            let snowball = game.creatures.projectiles[1].id;
            game.add_projectile(Projectile::new(
                ProjectileKind::WindCharge,
                Vec3::ZERO,
                None,
            ));
            let charge = game.creatures.projectiles[2].id;
            game.rockets
                .push(Rocket::remote(44, Vec3::ZERO, Vec3::ZERO));
            game.tridents
                .push(ThrownTrident::remote(45, Vec3::ZERO, 0.0, 0.0));
            // Entity defaults to 300; VehicleEntity overrides it to 10 and
            // Projectile to 2 (`getDimensionChangingDelay` in vanilla 26.3).
            for (id, delay) in [
                (item, 300),
                (41, 300),
                (42, 10),
                (43, 10),
                (tnt, 300),
                (arrow, 2),
                (snowball, 2),
                (charge, 2),
                (44, 2),
                (45, 2),
            ] {
                let entity = game.entity(id).unwrap();
                assert_eq!(entity.portal_cooldown(game), Some(0), "entity {id}");
                game.set_portal_cooldown(id);
                assert_eq!(entity.portal_cooldown(game), Some(delay), "entity {id}");
            }

            // A falling block keeps its own, as its save does.
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sand")
                .unwrap();
            game.next_entity += 1;
            let falling = game.next_entity;
            game.falling.push(Box::new(FallingBlock {
                on_ground: false,
                support: Default::default(),
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                id: falling,
                state,
                start_pos: BlockPos::default(),
                position: Vec3::ZERO,
                previous: Vec3::ZERO,
                velocity: Vec3::ZERO,
                age: 0,
                no_gravity: false,
                portal: horizon_client::nether_portal::PortalState {
                    cooldown: 25,
                    process: None,
                },
                drop_item: false,
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                touched_water: false,
                damage: horizon_client::falling_block::Damage::falling(false, false),
                saved: None,
                size_answer: None,
            }));
            let falling = game.entity(falling).unwrap();
            assert_eq!(falling.portal_cooldown(game), Some(25));

            // No portal cooldown: an armor stand, a stale handle, a parked level.
            game.armor_stands.push(ArmorStand::new(46, Vec3::ZERO, 0.0));
            let stand = game.entity(46).unwrap();
            assert_eq!(stand.portal_cooldown(game), None);
            let stale = EntityRef::new(WorldEpoch::new(mob.epoch().get() + 1), mob.id());
            assert_eq!(stale.portal_cooldown(game), None);
            game.enter_level(Dim::Nether).unwrap();
            assert_eq!(mob.portal_cooldown(game), None);
            game.enter_level(Dim::Overworld).unwrap();
            assert_eq!(mob.portal_cooldown(game), Some(299));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_blocks_entry_and_counts_down() {
        use horizon_client::chunk::Chunk;
        use std::sync::Arc;

        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.settings.simulation_distance = 4;
            game.settings.render_distance = 12;
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let portal = registry.default_state("minecraft:nether_portal").unwrap();
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)).unwrap());
            for z in [8, 12] {
                game.world.set(0, 63, z, stone).unwrap();
            }
            game.world.set(0, 64, 8, portal).unwrap();
            game.world.set(0, 65, 8, portal).unwrap();
            game.mobs
                .push(Mob::new(40, zombie, Vec3::new(0.5, 64.0, 8.5), 0.0));
            game.load_ticking_neighbourhood(0, 0);
            game.update_chunk_tickets();
            assert!(
                game.entity_ticking_area()(0, 8),
                "the mob's chunk ticks entities"
            );
            let mob = game.entity(40).unwrap();

            // A written positive value blocks the portal: the mob stays, and
            // standing in the portal refills the countdown.
            assert!(mob.set_portal_cooldown(game, 40));
            assert_eq!(mob.portal_cooldown(game), Some(40));
            game.find_entity_portals();
            game.handle_entity_portals();
            assert!(
                game.mobs.iter().any(|m| m.id == 40),
                "the mob stays in its portal"
            );
            let held = mob.portal_cooldown(game).unwrap();
            assert_eq!(
                held,
                horizon_client::nether_portal::ENTITY_DELAY - 1,
                "standing in the portal refills the cooldown before the tick"
            );

            // Out of the portal, the value counts down one per tick.
            game.mobs.iter_mut().find(|m| m.id == 40).unwrap().position =
                Vec3::new(0.5, 64.0, 12.5);
            game.handle_entity_portals();
            assert_eq!(mob.portal_cooldown(game), Some(held - 1));

            // A negative value is refused and leaves the value alone.
            assert!(!mob.set_portal_cooldown(game, -1));
            assert_eq!(mob.portal_cooldown(game), Some(held - 1));

            // 0 lets it enter on the next tick.
            game.mobs.iter_mut().find(|m| m.id == 40).unwrap().position = Vec3::new(0.5, 64.0, 8.5);
            assert!(mob.set_portal_cooldown(game, 0));
            assert_eq!(mob.portal_cooldown(game), Some(0));
            game.find_entity_portals();
            game.handle_entity_portals();
            assert!(
                !game.mobs.iter().any(|m| m.id == 40),
                "0 lets the mob through"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_is_refused_for_a_player() {
        with_player(|game, player| {
            game.portals.player.cooldown = 7;
            assert!(!player.set_portal_cooldown(game, 40));
            assert_eq!(game.portals.player.cooldown, 7);
            assert_eq!(player.portal_cooldown(game), Some(7));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_is_refused_for_an_acting_guest() {
        with_guests(|game| {
            let host = game.lan.as_mut().unwrap();
            host.play.entry(12).or_default().portal.cooldown = 7;
            let guest = game.entity(12).unwrap();
            assert!(!guest.set_portal_cooldown(game, 40));
            assert_eq!(
                game.lan
                    .as_ref()
                    .unwrap()
                    .play
                    .get(&12)
                    .unwrap()
                    .portal
                    .cooldown,
                7
            );
            assert_eq!(guest.portal_cooldown(game), Some(7));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_is_refused_for_a_falling_block() {
        use super::super::FallingBlock;
        use horizon_client::nether_portal::PortalState;
        use horizon_core::position::BlockPos;

        with_game(|game| {
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sand")
                .unwrap();
            game.next_entity += 1;
            let id = game.next_entity;
            game.falling.push(Box::new(FallingBlock {
                on_ground: false,
                support: Default::default(),
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                id,
                state,
                start_pos: BlockPos::default(),
                position: Vec3::ZERO,
                previous: Vec3::ZERO,
                velocity: Vec3::ZERO,
                age: 0,
                no_gravity: false,
                portal: PortalState {
                    cooldown: 25,
                    process: None,
                },
                drop_item: false,
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                touched_water: false,
                damage: horizon_client::falling_block::Damage::falling(false, false),
                saved: None,
                size_answer: None,
            }));
            let falling = game.entity(id).unwrap();
            assert!(!falling.set_portal_cooldown(game, 40));
            assert_eq!(
                game.falling
                    .iter()
                    .find(|f| f.id == id)
                    .unwrap()
                    .portal
                    .cooldown,
                25
            );
            assert_eq!(falling.portal_cooldown(game), Some(25));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_is_refused_on_a_client() {
        use super::super::execution_role::ExecutionRole;
        use horizon_protocol::connection::Pipe;

        with_game(|game| {
            game.options.execution_role = ExecutionRole::Client;
            game.options.dedicated = None;
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "PortalWriteTest").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.spawn_entity(15, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);
            // A handle this client really shows, so the refusal is the client
            // side's and not a fabricated id that never resolved.
            let entity = game.entity(15).unwrap();
            assert!(
                entity.position(game).is_some(),
                "the handle is live on this client"
            );
            assert!(!entity.set_portal_cooldown(game, 5));
            assert!(!entity.set_portal_cooldown(game, 0));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_reaches_an_item() {
        with_game(|game| {
            game.spawn_item(ItemStack::new("minecraft:stone", 1), [0.0; 3], [0.0; 3], 0);
            let item = game.entity(game.dropped[0].id).unwrap();
            assert!(item.set_portal_cooldown(game, 40));
            assert_eq!(item.portal_cooldown(game), Some(40));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_reaches_an_arrow() {
        with_game(|game| {
            game.add_projectile(Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::ZERO,
                None,
            ));
            let arrow = game.entity(game.creatures.projectiles[0].id).unwrap();
            assert!(arrow.set_portal_cooldown(game, 40));
            assert_eq!(arrow.portal_cooldown(game), Some(40));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_is_refused_for_a_non_portal_projectile() {
        with_game(|game| {
            // A drowned's trident: no chunk saves it and no portal sends it on.
            let kind = ProjectileKind::Trident { critical: false };
            game.add_projectile(Projectile::new(kind, Vec3::ZERO, None));
            let trident = game.entity(game.creatures.projectiles[0].id).unwrap();
            assert!(!trident.set_portal_cooldown(game, 40));
            assert_eq!(trident.portal_cooldown(game), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn player_invisibility_write_is_refused() {
        with_player(|game, player| assert!(!player.set_invisible(game, true)));
    }

    #[test]
    #[ignore = "daily"]
    fn player_glowing_and_no_gravity_writes_update_server_state() {
        with_player(|game, player| {
            assert_eq!(player.glowing(game), Some(false));
            assert!(player.set_glowing(game, true));
            assert_eq!(player.glowing(game), Some(true));
            assert_eq!(player.no_gravity(game), Some(false));
            assert!(player.set_no_gravity(game, true));
            assert_eq!(player.no_gravity(game), Some(true));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_no_gravity_write_updates_server_state() {
        with_guests(|game| {
            let guest = game.entity(12).unwrap();
            game.as_guest(12, |game| {
                assert_eq!(guest.no_gravity(game), Some(false));
                assert!(guest.set_no_gravity(game, true));
                assert_eq!(guest.no_gravity(game), Some(true));
            })
            .unwrap();
            let stored = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert!(stored.motion.as_ref().unwrap().no_gravity);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn dropped_item_no_gravity_reads_writes_and_stops_falling() {
        with_player(|game, _player| {
            let start_y = 10.0;
            game.spawn_item(
                ItemStack::new("minecraft:stone", 1),
                [0.5, start_y, 0.5],
                [0.0; 3],
                40,
            );
            let item = game.entity(game.dropped[0].id).unwrap();
            assert_eq!(item.no_gravity(game), Some(false));

            game.dropped[0].needs_sync = false;
            assert!(item.set_no_gravity(game, true));
            assert!(game.dropped[0].no_gravity);
            assert!(game.dropped[0].needs_sync);
            assert_eq!(item.no_gravity(game), Some(true));

            for _ in 0..5 {
                game.tick_items();
            }
            assert_eq!(game.dropped[0].position.y, start_y);
            assert_eq!(game.dropped[0].velocity.y, 0.0);

            game.dropped[0].needs_sync = false;
            assert!(item.set_no_gravity(game, false));
            assert!(!game.dropped[0].no_gravity);
            assert!(game.dropped[0].needs_sync);
            assert_eq!(item.no_gravity(game), Some(false));

            for _ in 0..5 {
                game.tick_items();
            }
            assert!(game.dropped[0].position.y < start_y);

            // A stale handle still answers nothing and writes nothing.
            let stale = EntityRef::new(WorldEpoch::new(item.epoch().get() + 1), item.id());
            assert_eq!(stale.no_gravity(game), None);
            assert!(!stale.set_no_gravity(game, true));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn player_frozen_write_updates_server_state() {
        with_player(|game, player| {
            assert!(player.set_ticks_frozen(game, 53));
            assert_eq!(game.player.as_ref().unwrap().ticks_frozen, 53);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn secondary_use_reads_reachable_client_handles_and_keeps_server_flags() {
        use super::super::execution_role::ExecutionRole;
        use horizon_protocol::connection::Pipe;

        use winit::keyboard::KeyCode;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.execution_role = ExecutionRole::Client;
            game.options.dedicated = None;
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "SneakReadTest").unwrap();
            // The joined client's state; the local-player and entity constructors must both
            // resolve it, not just a hand-built entity id accepted by an unreachable stub.
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let local = game.local_player().unwrap();
            let entity = game.entity(7).unwrap();
            assert_eq!(local.entity(), entity);
            game.keys.insert(KeyCode::ShiftLeft);
            assert!(!game.player.as_ref().unwrap().shift_key_down);
            assert_eq!(entity.is_shift_key_down(game), Some(true));
            game.keys.clear();
            game.player.as_mut().unwrap().shift_key_down = true;
            assert_eq!(
                entity.is_shift_key_down(game),
                Some(false),
                "live secondary use, not last tick's body flag"
            );
            let stale = EntityRef::new(WorldEpoch::new(0), 7);
            assert_eq!(stale.is_shift_key_down(game), None);
            game.remote.as_mut().unwrap().logged_in = false;
            assert!(game.local_player().is_none());
            assert_eq!(entity.is_shift_key_down(game), None);
        });
        with_player(|game, player| {
            game.keys.clear();
            game.player.as_mut().unwrap().shift_key_down = true;
            assert_eq!(
                player.is_shift_key_down(game),
                Some(true),
                "server keeps its semantic entity flag"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_fluid_reads_use_cached_local_and_tracked_bodies() {
        use horizon_protocol::packets::play;

        with_client_game(|game| {
            let _server = logged_client(game);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let local = game.entity(7).unwrap();
            let host = &*game as &dyn mod_api::ClientHost;
            assert_eq!(local.fluid_heights(host), Some(Vec::new()));
            assert_eq!(local.eye_fluid(host), Some(None));

            game.spawn_entity(15, 15, "minecraft:zombie", [2.0, 0.0, 0.0], [0.0; 3]);
            let zombie = game.entity(15).unwrap();
            // No water or lava in the world: these answers must come from the last
            // client fluid update, without a fresh world query or a server body.
            for (water, lava, eye_water, eye_lava, expected, eye) in [
                (
                    0.75,
                    0.0,
                    true,
                    false,
                    vec![("minecraft:water".to_owned(), 0.75)],
                    Some("minecraft:water"),
                ),
                (
                    0.0,
                    0.5,
                    false,
                    false,
                    vec![("minecraft:lava".to_owned(), 0.5)],
                    None,
                ),
                (
                    0.25,
                    1.5,
                    false,
                    true,
                    vec![
                        ("minecraft:lava".to_owned(), 1.5),
                        ("minecraft:water".to_owned(), 0.25),
                    ],
                    Some("minecraft:lava"),
                ),
                (0.0, 0.0, false, false, Vec::new(), None),
            ] {
                let fluids = &mut game.mobs.iter_mut().find(|m| m.id == 15).unwrap().fluids;
                fluids.water = water;
                fluids.lava = lava;
                fluids.in_water = water > 0.0;
                fluids.in_lava = lava > 0.0;
                fluids.eye_in_water = eye_water;
                fluids.eye_in_lava = eye_lava;
                let host = &*game as &dyn mod_api::ClientHost;
                assert_eq!(zombie.fluid_heights(host), Some(expected));
                assert_eq!(zombie.eye_fluid(host), Some(eye.map(str::to_owned)));
            }
            game.spawn_entity(16, 16, "minecraft:armor_stand", [2.0, 0.0, 0.0], [0.0; 3]);
            let stand = game.entity(16).unwrap();
            let host = &*game as &dyn mod_api::ClientHost;
            assert_eq!(stand.fluid_heights(host), None);
            assert_eq!(stand.eye_fluid(host), None);
            let stale = EntityRef::new(WorldEpoch::new(0), 15);
            assert_eq!(stale.fluid_heights(host), None);
            assert_eq!(stale.eye_fluid(host), None);
            game.handle_packet(play::Clientbound::RemoveEntities(play::RemoveEntities {
                ids: vec![15],
            }))
            .unwrap();
            assert_eq!(
                zombie.fluid_heights(&*game as &dyn mod_api::ClientHost),
                None
            );
            assert_eq!(zombie.eye_fluid(&*game as &dyn mod_api::ClientHost), None);
            game.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(
                local.fluid_heights(&*game as &dyn mod_api::ClientHost),
                None
            );
            assert_eq!(local.eye_fluid(&*game as &dyn mod_api::ClientHost), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn ticks_frozen_reads_synced_client_values_and_keeps_server_values() {
        use horizon_protocol::entity_data::Value;
        use horizon_protocol::packets::play;

        with_client_game(|game| {
            let _server = logged_client(game);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let local = game.entity(7).unwrap();
            game.spawn_entity(15, 15, "minecraft:zombie", [2.0, 0.0, 0.0], [0.0; 3]);
            let zombie = game.entity(15).unwrap();
            game.spawn_entity(16, 16, "minecraft:armor_stand", [2.0, 0.0, 0.0], [0.0; 3]);
            let stand = game.entity(16).unwrap();

            game.handle_packet(play::Clientbound::SetEntityData(play::SetEntityData {
                id: 7,
                values: vec![(7, 1, Value::Int(45))],
            }))
            .unwrap();
            game.handle_packet(play::Clientbound::SetEntityData(play::SetEntityData {
                id: 15,
                values: vec![(7, 1, Value::Int(90))],
            }))
            .unwrap();

            let host = &*game as &dyn mod_api::ClientHost;
            assert_eq!(local.ticks_frozen(host), Some(45));
            assert_eq!(zombie.ticks_frozen(host), Some(90));
            assert_eq!(stand.ticks_frozen(host), None);
            let stale = EntityRef::new(WorldEpoch::new(0), 15);
            assert_eq!(stale.ticks_frozen(host), None);

            // Local prediction thaws the local player between packets (the
            // passenger/on-foot motion tick), and the client read follows that
            // current value rather than a synced-only snapshot.
            game.player.as_mut().unwrap().ticks_frozen = 43;
            let host = &*game as &dyn mod_api::ClientHost;
            assert_eq!(local.ticks_frozen(host), Some(43));

            game.handle_packet(play::Clientbound::RemoveEntities(play::RemoveEntities {
                ids: vec![15],
            }))
            .unwrap();
            assert_eq!(
                zombie.ticks_frozen(&*game as &dyn mod_api::ClientHost),
                None
            );
            game.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(local.ticks_frozen(&*game as &dyn mod_api::ClientHost), None);
        });

        with_player(|game, player| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(42, kind, Vec3::ZERO, 0.0));
            let zombie = game.entity(42).unwrap();
            assert!(player.set_ticks_frozen(game, 53));
            assert!(zombie.set_ticks_frozen(game, 110));
            let host = &*game as &dyn mod_api::ServerHost;
            assert_eq!(player.ticks_frozen(host), Some(53));
            assert_eq!(zombie.ticks_frozen(host), Some(110));
        });
    }

    #[test]
    fn max_air_follows_the_species() {
        assert_eq!(max_air(None), 300);
        assert_eq!(max_air(Some(Species::Dolphin)), 4800);
        assert_eq!(max_air(Some(Species::Axolotl)), 6000);
        assert_eq!(max_air(Some(Species::Zombie)), 300);
    }

    #[test]
    fn non_body_piston_reaction_and_hanging_kind_follow_vanilla_and_general_catalog() {
        use super::super::entity::Entity as _;
        use mod_api::PushReaction;

        // Consumed by tools/test_entity_piston_parity.py, in oracle order.
        fn report(kind: &str, reaction: PushReaction) {
            let name = kind.strip_prefix("minecraft:").unwrap();
            let reaction = match reaction {
                PushReaction::PushPull => "PUSH_PULL",
                PushReaction::IgnoreEntity => "IGNORE_ENTITY",
                other => panic!("unexpected {other:?} for {kind}"),
            };
            println!("piston: {name} {reaction} {}", is_hanging_kind(kind));
        }
        for kind in [
            "minecraft:area_effect_cloud",
            "minecraft:block_display",
            "minecraft:item_display",
            "minecraft:text_display",
            "minecraft:interaction",
            "minecraft:marker",
            "minecraft:ominous_item_spawner",
        ] {
            assert_eq!(
                push_reaction_for_non_body_kind(kind),
                PushReaction::IgnoreEntity,
                "{kind}"
            );
            assert!(!is_hanging_kind(kind), "{kind}");
            report(kind, push_reaction_for_non_body_kind(kind));
        }
        for kind in [
            "minecraft:painting",
            "minecraft:item_frame",
            "minecraft:glow_item_frame",
        ] {
            assert_eq!(
                push_reaction_for_non_body_kind(kind),
                PushReaction::PushPull,
                "{kind}"
            );
            assert!(is_hanging_kind(kind), "{kind}");
            report(kind, push_reaction_for_non_body_kind(kind));
        }
        for kind in ["minecraft:leash_knot", "minecraft:cushion", "minecraft:pig"] {
            assert_eq!(
                push_reaction_for_non_body_kind(kind),
                PushReaction::PushPull,
                "{kind}"
            );
            assert!(!is_hanging_kind(kind), "{kind}");
            report(kind, push_reaction_for_non_body_kind(kind));
        }
        let mut stand = ArmorStand::new(41, Vec3::ZERO, 0.0);
        for marker in [false, true, false] {
            stand.marker = marker;
            let reaction = world_push_reaction_to_api(stand.get_piston_push_reaction());
            if !marker {
                assert_eq!(
                    reaction,
                    push_reaction_for_non_body_kind("minecraft:armor_stand")
                );
            }
            report("minecraft:armor_stand", reaction);
        }
        let default_row = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "testmod".into(),
            id: "testmod:default_row".into(),
            ..Default::default()
        };
        let ignored_row = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "testmod".into(),
            id: "testmod:ignored_row".into(),
            push_reaction: PushReaction::IgnoreEntity,
            ..Default::default()
        };
        super::super::general::with_test_general_catalog(&[default_row, ignored_row], || {
            assert_eq!(
                push_reaction_for_non_body_kind("testmod:default_row"),
                PushReaction::PushPull
            );
            assert_eq!(
                push_reaction_for_non_body_kind("testmod:ignored_row"),
                PushReaction::IgnoreEntity
            );
            assert!(!is_hanging_kind("testmod:ignored_row"));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_piston_push_reaction_and_is_hanging_server_general_and_stale() {
        use super::super::general::{
            GeneralEntityRecord, GeneralTypeEnvelope, with_test_general_catalog,
        };
        use mod_api::PushReaction;

        let default_decl = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "testmod".into(),
            id: "testmod:pushable".into(),
            ..Default::default()
        };
        let ignored_decl = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "testmod".into(),
            id: "testmod:anchored".into(),
            push_reaction: PushReaction::IgnoreEntity,
            ..Default::default()
        };

        with_test_general_catalog(&[default_decl, ignored_decl], || {
            with_game(|game| {
                game.options.dedicated = Some(Vec::new());
                game.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
                );

                // Mob: PushPull, not hanging.
                let zombie_kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                game.mobs.push(Mob::new(40, zombie_kind, Vec3::ZERO, 0.0));
                let zombie = game.entity(40).unwrap();
                assert_eq!(
                    zombie.piston_push_reaction(game),
                    Some(PushReaction::PushPull)
                );
                assert_eq!(zombie.is_hanging(game), Some(false));

                // Armor stand: live marker flag toggles PushPull <-> IgnoreEntity.
                game.armor_stands.push(ArmorStand::new(41, Vec3::ZERO, 0.0));
                let stand = game.entity(41).unwrap();
                assert_eq!(
                    stand.piston_push_reaction(game),
                    Some(PushReaction::PushPull)
                );
                assert_eq!(stand.is_hanging(game), Some(false));
                game.armor_stands[0].marker = true;
                assert_eq!(
                    stand.piston_push_reaction(game),
                    Some(PushReaction::IgnoreEntity)
                );
                assert_eq!(stand.is_hanging(game), Some(false));

                // Painting, item frame, glow item frame: PushPull, hanging.
                // Pushed directly (as in native_hanging_tests): a bare
                // `/summon` of a hanging entity needs a solid block behind
                // it (`ItemFrame.survives`) and a facing in its NBT.
                game.item_frames.push(horizon_client::entities::ItemFrame {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    size_answer: None,
                    id: 42,
                    pos: [1, 64, 1],
                    facing: 3,
                    glow: false,
                    item: None,
                    rotation: 0,
                    drop_chance: 1.0,
                    fixed: false,
                    invisible: false,
                    custom_name: None,
                    random: horizon_core::random::EntityRandom::own(
                        horizon_core::random::LegacyRandom::new(0),
                    ),
                    check_interval: 0,
                });
                game.item_frames.push(horizon_client::entities::ItemFrame {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    size_answer: None,
                    id: 43,
                    pos: [2, 64, 1],
                    facing: 3,
                    glow: true,
                    item: None,
                    rotation: 0,
                    drop_chance: 1.0,
                    fixed: false,
                    invisible: false,
                    custom_name: None,
                    random: horizon_core::random::EntityRandom::own(
                        horizon_core::random::LegacyRandom::new(0),
                    ),
                    check_interval: 0,
                });
                game.paintings.push(horizon_client::entities::Painting {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    size_answer: None,
                    id: 44,
                    pos: [3, 64, 1],
                    facing: 0,
                    variant: "minecraft:kebab".into(),
                    width: 1,
                    height: 1,
                    check_interval: 0,
                });
                game.next_entity = game.next_entity.max(44);
                for id in [
                    game.item_frames[0].id,
                    game.item_frames[1].id,
                    game.paintings[0].id,
                ] {
                    let h = game.entity(id).unwrap();
                    assert_eq!(h.piston_push_reaction(game), Some(PushReaction::PushPull));
                    assert_eq!(h.is_hanging(game), Some(true));
                }

                // Cushion: PushPull, NOT hanging. Pushed directly like the
                // hanging entities above: it is block-attached too.
                game.cushions.push(horizon_client::entities::Cushion {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    size_answer: None,
                    id: 45,
                    position: Vec3::new(4.5, 64.0, 1.5),
                    pos: [4, 64, 1],
                    yaw: 0.0,
                    color: 0,
                    check_interval: 0,
                    custom_name: None,
                });
                game.next_entity = game.next_entity.max(48);
                let cushion = game.entity(game.cushions[0].id).unwrap();
                assert_eq!(
                    cushion.piston_push_reaction(game),
                    Some(PushReaction::PushPull)
                );
                assert_eq!(cushion.is_hanging(game), Some(false));

                // AreaEffectCloud, OminousItemSpawner, Marker, TextDisplay: IgnoreEntity, not hanging.
                // Direct pushes and an NBT spawn, as above: `/summon` does
                // not land in this fixture's empty chunk.
                game.breath_clouds.push(super::super::dragon::Breath {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: 46,
                    at: [6.0, 64.0, 1.0],
                    motion: [0.0; 3],
                    radius: 3.0,
                    age: 0,
                    duration: 100,
                    from_dragon: false,
                    victims: Vec::new(),
                    potion: None,
                });
                let cloud = game.entity(game.breath_clouds[0].id).unwrap();
                assert_eq!(
                    cloud.piston_push_reaction(game),
                    Some(PushReaction::IgnoreEntity)
                );
                assert_eq!(cloud.is_hanging(game), Some(false));

                assert!(
                    game.spawn_entity_from_nbt(
                        horizon_client::entity_nbt::ominous_item_spawner_to_nbt(
                            &horizon_client::items::ItemStack::new("minecraft:air", 1),
                            Vec3::new(7.0, 64.0, 1.0),
                            0,
                            [7, 6, 5, 4],
                            None,
                        )
                    )
                    .is_some()
                );
                let spawner = game.entity(game.ominous_spawners[0].id).unwrap();
                assert_eq!(
                    spawner.piston_push_reaction(game),
                    Some(PushReaction::IgnoreEntity)
                );
                assert_eq!(spawner.is_hanging(game), Some(false));

                for (id, kind) in [(47, "minecraft:marker"), (48, "minecraft:text_display")] {
                    game.others.push(super::super::commands::OtherEntity {
                        attachment_lifetime: Default::default(),
                        knot_check: None,
                        eye: None,
                        join: Default::default(),
                        item_transformation: None,
                        interaction: None,
                        id,
                        kind: kind.into(),
                        position: Vec3::new(8.0, 64.0, 1.0),
                        yaw: 0.0,
                        pitch: 0.0,
                    });
                }
                for other in &game.others {
                    let h = game.entity(other.id).unwrap();
                    assert_eq!(
                        h.piston_push_reaction(game),
                        Some(PushReaction::IgnoreEntity)
                    );
                    assert_eq!(h.is_hanging(game), Some(false));
                }

                // General entity rows: default PushPull and catalog IgnoreEntity.
                let load_row = |game: &mut Game<'_>, kind: &str, uuid: [i32; 4]| {
                    let record = GeneralEntityRecord {
                        position: [4.5, 64.0, 4.5],
                        velocity: [0.0; 3],
                        rotation: [0.0, 0.0],
                        uuid,
                        base: Default::default(),
                        custom_name: None,
                        custom_name_visible: false,
                        envelope: GeneralTypeEnvelope {
                            type_key: kind.to_owned(),
                            payload_version: 1,
                            payload_bytes: Vec::new(),
                        },
                        passengers: Vec::new(),
                    };
                    game.load_general_tree(record.to_tag(), &mut None).unwrap();
                    game.resident_entities.general.rows.last().unwrap().id
                };
                let pushable_id = load_row(game, "testmod:pushable", [1, 2, 3, 4]);
                let anchored_id = load_row(game, "testmod:anchored", [1, 2, 3, 5]);
                let pushable = game.entity(pushable_id).unwrap();
                let anchored = game.entity(anchored_id).unwrap();
                assert_eq!(
                    pushable.piston_push_reaction(game),
                    Some(PushReaction::PushPull)
                );
                assert_eq!(pushable.is_hanging(game), Some(false));
                assert_eq!(
                    anchored.piston_push_reaction(game),
                    Some(PushReaction::IgnoreEntity)
                );
                assert_eq!(anchored.is_hanging(game), Some(false));

                // Stale handle (wrong epoch) returns None.
                let stale = EntityRef::new(WorldEpoch::new(0), 40);
                assert_eq!(stale.piston_push_reaction(game), None);
                assert_eq!(stale.is_hanging(game), None);

                // No restricted-scope block here: these reads delegate to
                // `native_entity_target`, whose tick-item narrowing
                // (`scoped_native_entity_target`) only refuses entities with a
                // pending tick proposal, exactly as for every sibling read.
            });
        });
    }
}

#[cfg(test)]
mod detonate_tests {
    use super::super::native_entity_refs::tests::with_game;
    use horizon_client::mobs::Mob;
    use horizon_core::geometry::Vec3;

    #[test]
    #[ignore = "daily"]
    fn entity_detonate_explodes_primed_tnt_and_refuses_a_zombie() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let id = game.take_entity_id();
            game.tnts.push(super::super::tnt::PrimedTnt {
                ticks: 0,
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                id,
                position: Vec3::ZERO,
                previous: Vec3::ZERO,
                velocity: Vec3::ZERO,
                fuse: 80,
                on_ground: false,
                support: Default::default(),
                in_water: false,
                stuck: Vec3::ZERO,
                fall_distance: 0.0,
                owner: None,
                guest: None,
                primer: None,
                no_gravity: false,
                power: 4.0,
                used_portal: false,
                block_state: None,
                size_answer: None,
            });
            game.native_joins_flush(false, 0);
            game.native_joins_flush(false, 0);
            let id = game.tnts.last().unwrap().id;
            let entity = game.entity(id).unwrap();
            assert!(game.entity_detonate(entity));
            assert!(game.tnts.is_empty());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(42, kind, Vec3::ZERO, 0.0));
            let zombie = game.entity(42).unwrap();
            assert!(!game.entity_detonate(zombie));
            assert_eq!(game.mobs.len(), 1);
        });
    }
}

#[cfg(test)]
mod creeper_swelling_tests {
    use super::super::{
        native_client_session::tests::logged_client,
        native_entity_refs::tests::{with_client_game, with_game},
    };
    use horizon_client::mobs::{Mob, Species};
    use horizon_core::geometry::Vec3;

    /// Entities 41, a creeper, and 43, a zombie, are in `game`.
    fn check(game: &mut super::super::Game<'_>) {
        let entity = game.entity(41).unwrap();
        assert_eq!(game.entity_creeper_swelling(entity, 1.0), Some(0.0));
        let mob = game
            .mobs
            .iter_mut()
            .find(|m| m.species() == Species::Creeper)
            .unwrap();
        (mob.max_swell, mob.previous_swell, mob.swell) = (30, 13, 15);
        assert_eq!(game.entity_creeper_swelling(entity, 0.5), Some(0.5));
        let zombie = game.entity(43).unwrap();
        assert_eq!(game.entity_creeper_swelling(zombie, 1.0), None);
        game.mobs.clear();
        assert_eq!(game.entity_creeper_swelling(entity, 1.0), None);
    }

    #[test]
    #[ignore = "daily"]
    fn entity_creeper_swelling_reads_a_creeper_on_the_server() {
        with_game(|game| {
            for (id, name) in [(41, "minecraft:creeper"), (43, "minecraft:zombie")] {
                let kind = game.res.mob_types().get(name).unwrap().clone();
                game.mobs.push(Mob::new(id, kind, Vec3::ZERO, 0.0));
            }
            check(game);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_creeper_swelling_reads_a_creeper_on_a_client() {
        use horizon_protocol::packets::play::{self, Clientbound as C};

        with_client_game(|game| {
            let _server = logged_client(game);
            for (id, name) in [(41, "minecraft:creeper"), (43, "minecraft:zombie")] {
                let kind = game
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:entity_type")
                    .and_then(|ids| ids.id(name))
                    .unwrap();
                game.handle_packet(C::AddEntity(play::AddEntity {
                    id,
                    uuid: id as u128,
                    kind,
                    position: [1.0, 64.0, 1.0],
                    velocity: [0.0, 0.0, 0.0],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }))
                .unwrap();
            }
            check(game);
        });
    }
}

#[cfg(test)]
mod fuse_tests {
    use super::super::native_entity_refs::tests::with_game;
    use horizon_core::geometry::Vec3;

    #[test]
    #[ignore = "daily"]
    fn entity_set_fuse_writes_primed_tnt_and_refuses_a_negative_count() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let id = game.take_entity_id();
            game.tnts.push(super::super::tnt::PrimedTnt {
                ticks: 0,
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                id,
                position: Vec3::ZERO,
                previous: Vec3::ZERO,
                velocity: Vec3::ZERO,
                fuse: 80,
                on_ground: false,
                support: Default::default(),
                in_water: false,
                stuck: Vec3::ZERO,
                fall_distance: 0.0,
                owner: None,
                guest: None,
                primer: None,
                no_gravity: false,
                power: 4.0,
                used_portal: false,
                block_state: None,
                size_answer: None,
            });
            game.native_joins_flush(false, 0);
            game.native_joins_flush(false, 0);
            let id = game.tnts.last().unwrap().id;
            let entity = game.entity(id).unwrap();
            assert!(game.entity_set_fuse(entity, 37));
            assert_eq!(game.tnts.last().unwrap().fuse, 37);
            assert!(!game.entity_set_fuse(entity, -1));
            assert_eq!(game.tnts.last().unwrap().fuse, 37);
        });
    }

    #[test]
    fn entity_is_on_fire_and_is_under_water_read_entity_state() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        let zombie_kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let blaze_kind = game.res.mob_types().get("minecraft:blaze").unwrap().clone();
        let mut zombie =
            horizon_client::mobs::Mob::new(101, zombie_kind, Vec3::new(0.0, 64.0, 0.0), 0.0);
        zombie.fire_ticks = 40;
        zombie.fluids.in_water = true;
        zombie.fluids.eye_in_water = false;
        let mut blaze =
            horizon_client::mobs::Mob::new(102, blaze_kind, Vec3::new(2.0, 64.0, 0.0), 0.0);
        blaze.fire_ticks = 40;
        blaze.fluids.in_water = true;
        blaze.fluids.eye_in_water = true;
        game.mobs.push(zombie);
        game.mobs.push(blaze);

        let zombie_ref = game.entity(101).unwrap();
        let blaze_ref = game.entity(102).unwrap();

        assert_eq!(zombie_ref.is_on_fire(&game), Some(true));
        assert_eq!(blaze_ref.is_on_fire(&game), Some(false));
        assert_eq!(zombie_ref.is_under_water(&game), Some(false));
        assert_eq!(blaze_ref.is_under_water(&game), Some(true));
    }
}

#[cfg(test)]
mod pose_tests {
    use super::super::native_entity_refs::tests::{bind_local_player, with_game};
    use super::super::native_guest_turn_tests::with_guests;
    use horizon_client::entities::ArmorStand;
    use horizon_client::lan::hub::guest_body;
    use horizon_client::mobs::{Mob, sync};
    use horizon_client::motion::PlayerMotion;
    use horizon_client::pose::Pose as PlayerPose;
    use horizon_core::geometry::Vec3;
    use horizon_protocol::entity_data::{Value, serializer};
    use mod_api::{EntityRef, Pose, WorldEpoch};

    /// Some types override what these reads name: a charged blaze is on fire
    /// though it is fire-immune, a fox crouches by its own flag and keeps its
    /// pose, and a panda is aggressive by its gene, whatever the mob flag says.
    #[test]
    #[ignore = "daily"]
    fn fire_crouch_and_anger_follow_the_types_that_answer_for_themselves() {
        with_game(|game| {
            for (id, kind) in [(43, "blaze"), (44, "fox"), (45, "panda")] {
                let kind = game.res.mob_types()[&*format!("minecraft:{kind}")].clone();
                game.mobs.push(Mob::new(id, kind, Vec3::ZERO, 0.0));
            }
            let reads = |game: &crate::game::Game<'_>| {
                let entity = |id| game.entity(id).unwrap();
                [
                    entity(43).is_on_fire(game),
                    entity(44).is_crouching(game),
                    game.mob(entity(45)).unwrap().is_aggressive(game),
                ]
                .map(Option::unwrap)
            };
            game.mobs[0].fire_ticks = 100;
            game.mobs[2].ai.aggressive = true;
            assert_eq!(reads(game), [false; 3]);
            game.mobs[0].fire_ticks = 0;
            game.mobs[0].extra.flag = true;
            game.mobs[1].extra.ints[0] |= horizon_client::mobs::fox::CROUCHING;
            game.mobs[2].ai.aggressive = false;
            game.mobs[2].extra.variant = horizon_client::mobs::panda::AGGRESSIVE;
            assert_eq!(reads(game), [true; 3]);
            assert_eq!(game.entity(44).unwrap().pose(game), Some("standing"));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn set_pose_updates_mob_pose_dimensions_and_sync_and_refuses_unsupported() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let cow_kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            let mut cow = Mob::new(42, cow_kind.clone(), Vec3::ZERO, 0.0);
            cow.needs_sync = false;
            game.mobs.push(cow);
            let cow_ref = game.entity(42).unwrap();

            // Standing cow: 0.9 x 1.4, eyes 1.3.
            assert_eq!(cow_ref.pose(game), Some("standing"));
            let [w, h] = cow_ref.dimensions(game).unwrap();
            assert!((w - 0.9).abs() < 1e-5 && (h - 1.4).abs() < 1e-5);
            assert!((cow_ref.eye_height(game).unwrap() - 1.3).abs() < 1e-5);

            // Set crouching: pose and crouching predicate follow, sync flagged.
            assert!(cow_ref.set_pose(game, Pose::Crouching, false));
            assert_eq!(cow_ref.pose(game), Some("crouching"));
            assert_eq!(cow_ref.is_crouching(game), Some(true));
            assert_eq!(sync::pose_id(&game.mobs[0]), sync::CROUCHING);
            assert!(game.mobs[0].needs_sync);

            // Set sleeping: dimensions shrink to 0.2 x 0.2, eyes 0.2.
            game.mobs[0].needs_sync = false;
            assert!(cow_ref.set_pose(game, Pose::Sleeping, false));
            assert_eq!(cow_ref.pose(game), Some("sleeping"));
            let [w, h] = cow_ref.dimensions(game).unwrap();
            assert!((w - 0.2).abs() < 1e-5 && (h - 0.2).abs() < 1e-5);
            assert!((cow_ref.eye_height(game).unwrap() - 0.2).abs() < 1e-5);
            assert_eq!(sync::pose_id(&game.mobs[0]), sync::SLEEPING);
            assert!(game.mobs[0].needs_sync);

            // Applying synced DATA_POSE to a client mob reproduces pose and sleeping box.
            let mut client_cow = Mob::new(42, cow_kind, Vec3::ZERO, 0.0);
            let values = [(
                6u8,
                serializer::POSE,
                Value::Id(i32::from(sync::pose_id(&game.mobs[0]))),
            )];
            crate::game::remote_mob_data::apply(
                &mut client_cow,
                &values,
                &horizon_protocol::registry::Builtin::default(),
                0,
            );
            assert_eq!(client_cow.pose(), Pose::Sleeping);
            let (cw, ch, ce) = client_cow.dims();
            assert!((cw - 0.2).abs() < 1e-5 && (ch - 0.2).abs() < 1e-5 && (ce - 0.2).abs() < 1e-5);

            // Back to standing restores cow dimensions.
            assert!(cow_ref.set_pose(game, Pose::Standing, false));
            assert_eq!(cow_ref.pose(game), Some("standing"));
            let [w, h] = cow_ref.dimensions(game).unwrap();
            assert!((w - 0.9).abs() < 1e-5 && (h - 1.4).abs() < 1e-5);

            // Refused species: warden, breeze, camel, sniffer, sleeping villager, mannequin.
            for (id, kind_id, pose) in [
                (43, "minecraft:warden", Pose::Sleeping),
                (44, "minecraft:breeze", Pose::Sleeping),
                (45, "minecraft:camel", Pose::Sleeping),
                (46, "minecraft:mannequin", Pose::Sleeping),
                (49, "minecraft:sniffer", Pose::Digging),
            ] {
                let kind = game.res.mob_types().get(kind_id).unwrap().clone();
                game.mobs.push(Mob::new(id, kind, Vec3::ZERO, 0.0));
                let r = game.entity(id).unwrap();
                assert!(!r.set_pose(game, pose, false), "should refuse {kind_id}");
            }
            let villager_kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let mut villager = Mob::new(47, villager_kind, Vec3::ZERO, 0.0);
            villager.extra.ints[1] = 1; // sleeping in bed
            game.mobs.push(villager);
            let villager_ref = game.entity(47).unwrap();
            assert!(!villager_ref.set_pose(game, Pose::Standing, false));

            // Refused non-mob kind (armor stand) and stale handle.
            game.armor_stands.push(ArmorStand::new(48, Vec3::ZERO, 0.0));
            let stand_ref = game.entity(48).unwrap();
            assert!(!stand_ref.set_pose(game, Pose::Crouching, false));

            let stale = EntityRef::new(WorldEpoch::new(999_999), 42);
            assert!(!stale.set_pose(game, Pose::Sleeping, false));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn set_pose_updates_player_and_guest_pose_and_hold_survives_turn() {
        with_guests(|game| {
            // Host player: set swimming with hold, read back pose & dimensions.
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            bind_local_player(game, 20, 123);
            let host_ref = game.entity(20).unwrap();

            assert!(host_ref.set_pose(game, Pose::Swimming, true));
            assert_eq!(host_ref.pose(game), Some("swimming"));
            // The host player's dimensions are its server body's (`EntityRef::dimensions`
            // reads the client copy's box, which this fixture has no remote for).
            let p = game.player.as_ref().unwrap();
            assert!(
                (p.dimensions.width - 0.6).abs() < 1e-5 && (p.dimensions.height - 0.6).abs() < 1e-5
            );
            assert!((host_ref.eye_height(game).unwrap() - 0.4).abs() < 1e-5);
            assert!(game.player.as_ref().unwrap().held_pose);

            // Mob-only poses are refused on players without disturbing state.
            assert!(!host_ref.set_pose(game, Pose::Roaring, true));
            assert!(!host_ref.set_pose(game, Pose::Sitting, false));
            assert!(!host_ref.set_pose(game, Pose::Dying, false));
            assert_eq!(host_ref.pose(game), Some("swimming"));
            assert!(game.player.as_ref().unwrap().held_pose);

            // Stale handle is refused.
            let stale = EntityRef::new(WorldEpoch::new(999_999), 20);
            assert!(!stale.set_pose(game, Pose::Crouching, true));

            // Guest player: give guest 12 a live PlayerMotion body.
            let body = Box::new(PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0)).unwrap());
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.motion = Some(body))
                .unwrap();
            let guest_ref = game.entity(12).unwrap();

            assert!(guest_ref.set_pose(game, Pose::Swimming, true));
            assert_eq!(guest_ref.pose(game), Some("swimming"));
            let [w, h] = guest_ref.dimensions(game).unwrap();
            assert!((w - 0.6).abs() < 1e-5 && (h - 0.6).abs() < 1e-5);
            assert!((guest_ref.eye_height(game).unwrap() - 0.4).abs() < 1e-5);
            {
                let g = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                assert_eq!(g.pose(), PlayerPose::Swimming);
                assert_eq!(guest_body(g).held_pose, Some(PlayerPose::Swimming));
            }

            // Sleeping pose updates box to 0.2 x 0.2, eyes 0.2.
            assert!(guest_ref.set_pose(game, Pose::Sleeping, true));
            let [w, h] = guest_ref.dimensions(game).unwrap();
            assert!((w - 0.2).abs() < 1e-5 && (h - 0.2).abs() < 1e-5);
            assert!((guest_ref.eye_height(game).unwrap() - 0.2).abs() < 1e-5);
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guest(12).unwrap().pose(),
                PlayerPose::Sleeping
            );

            // Hold lives on PlayerMotion, so it survives moving the body across a guest turn.
            let taken = game
                .lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.motion.take())
                .unwrap()
                .unwrap();
            assert!(taken.held_pose);
            assert_eq!(taken.pose, PlayerPose::Sleeping);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.motion = Some(taken))
                .unwrap();

            // Releasing the hold (hold = false) sets the new pose and clears held_pose.
            assert!(guest_ref.set_pose(game, Pose::Crouching, false));
            assert_eq!(guest_ref.pose(game), Some("crouching"));
            let [w, h] = guest_ref.dimensions(game).unwrap();
            assert!((w - 0.6).abs() < 1e-5 && (h - 1.5).abs() < 1e-5);
            {
                let g = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                assert!(!g.motion.as_ref().unwrap().held_pose);
                assert_eq!(guest_body(g).held_pose, None);
            }
        });
    }
}

#[cfg(test)]
mod sitting_tests {
    use super::super::{
        native_client_session::tests::logged_client,
        native_entity_refs::tests::{with_client_game, with_game},
    };
    use horizon_client::mobs::{Mob, camel, fox, panda};
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    use horizon_protocol::packets::play;
    use mod_api::EntityRef;

    #[test]
    #[ignore = "daily"]
    fn entity_is_sitting_reads_each_mobs_own_test_on_server_and_client() {
        with_game(|game| {
            let spawn = |game: &mut super::Game<'_>, id: u32, kind_id: &str| {
                let kind = game.res.mob_types().get(kind_id).unwrap().clone();
                game.mobs.push(Mob::new(id, kind, Vec3::ZERO, 0.0));
                game.entity(id).unwrap()
            };
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            super::super::native_entity_refs::tests::bind_local_player(game, 10, 123);
            let player = game.entity(10).unwrap();
            let wolf = spawn(game, 11, "minecraft:wolf");
            let fox_ref = spawn(game, 12, "minecraft:fox");
            let panda_ref = spawn(game, 13, "minecraft:panda");
            let camel_ref = spawn(game, 14, "minecraft:camel");
            let cow = spawn(game, 15, "minecraft:cow");

            let host = &*game as &dyn mod_api::ServerHost;
            assert_eq!(player.is_sitting(host), None);
            assert_eq!(cow.is_sitting(host), None);
            for handle in [wolf, fox_ref, panda_ref, camel_ref] {
                assert_eq!(handle.is_sitting(host), Some(false));
            }

            // Fox crouching is not sitting.
            game.mobs
                .iter_mut()
                .find(|m| m.id == 12)
                .unwrap()
                .extra
                .ints[0] = fox::CROUCHING;
            assert_eq!(
                fox_ref.is_sitting(&*game as &dyn mod_api::ServerHost),
                Some(false)
            );

            // Set each species' own sitting flag.
            game.mobs
                .iter_mut()
                .find(|m| m.id == 11)
                .unwrap()
                .extra
                .sitting_pose = true;
            game.mobs
                .iter_mut()
                .find(|m| m.id == 12)
                .unwrap()
                .extra
                .ints[0] = fox::SITTING;
            panda::set_flags(
                game.mobs.iter_mut().find(|m| m.id == 13).unwrap(),
                panda::FLAG_SIT,
            );
            game.mobs
                .iter_mut()
                .find(|m| m.id == 14)
                .unwrap()
                .extra
                .camel_sitting = true;

            let host = &*game as &dyn mod_api::ServerHost;
            for handle in [wolf, fox_ref, panda_ref, camel_ref] {
                assert_eq!(handle.is_sitting(host), Some(true));
            }
            let stale = EntityRef::new(mod_api::WorldEpoch::new(0), 11);
            assert_eq!(stale.is_sitting(host), None);

            // A removal-queued mob is stale on the server too.
            game.mobs.iter_mut().find(|m| m.id == 11).unwrap().removed = true;
            assert_eq!(wolf.is_sitting(&*game as &dyn mod_api::ServerHost), None);
        });

        with_client_game(|game| {
            let _server = logged_client(game);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let local = game.entity(7).unwrap();
            game.spawn_entity(21, 21, "minecraft:wolf", [1.0, 0.0, 0.0], [0.0; 3]);
            game.spawn_entity(22, 22, "minecraft:fox", [2.0, 0.0, 0.0], [0.0; 3]);
            game.spawn_entity(23, 23, "minecraft:panda", [3.0, 0.0, 0.0], [0.0; 3]);
            game.spawn_entity(24, 24, "minecraft:camel", [4.0, 0.0, 0.0], [0.0; 3]);
            game.spawn_entity(25, 25, "minecraft:cow", [5.0, 0.0, 0.0], [0.0; 3]);
            let wolf = game.entity(21).unwrap();
            let fox_ref = game.entity(22).unwrap();
            let panda_ref = game.entity(23).unwrap();
            let camel_ref = game.entity(24).unwrap();
            let cow = game.entity(25).unwrap();

            let host = &*game as &dyn mod_api::ClientHost;
            assert_eq!(local.is_sitting(host), None);
            assert_eq!(cow.is_sitting(host), None);
            for handle in [wolf, fox_ref, panda_ref, camel_ref] {
                assert_eq!(handle.is_sitting(host), Some(false));
            }

            game.mobs
                .iter_mut()
                .find(|m| m.id == 21)
                .unwrap()
                .extra
                .sitting_pose = true;
            game.mobs
                .iter_mut()
                .find(|m| m.id == 22)
                .unwrap()
                .extra
                .ints[0] = fox::SITTING;
            panda::set_flags(
                game.mobs.iter_mut().find(|m| m.id == 23).unwrap(),
                panda::FLAG_SIT,
            );
            camel::set_synced_pose_tick(game.mobs.iter_mut().find(|m| m.id == 24).unwrap(), -1);

            let host = &*game as &dyn mod_api::ClientHost;
            for handle in [wolf, fox_ref, panda_ref, camel_ref] {
                assert_eq!(handle.is_sitting(host), Some(true));
            }
            let stale = EntityRef::new(mod_api::WorldEpoch::new(0), 21);
            assert_eq!(stale.is_sitting(host), None);

            game.handle_packet(play::Clientbound::RemoveEntities(play::RemoveEntities {
                ids: vec![21],
            }))
            .unwrap();
            assert_eq!(wolf.is_sitting(&*game as &dyn mod_api::ClientHost), None);
        });
    }
}
