//! An entity's motion and shape for native server mods, through an
//! `EntityRef` (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387):
//! velocity, ground, box, eyes and view. They read the entity a handle names
//! as `native_entity_refs.rs` finds it, and return `None` (or `false`) for a
//! stale handle. On a client (API @API:client_entity_refs@) they read the
//! entities the server shows the window, and nothing moves one.
use super::entity::{Entity as _, EntityHandle, with_entity, with_entity_mut};
use super::{Game, commands::Target};
use horizon_client::mobs::riders::attachment_points as points;
use horizon_core::geometry::{Aabb, Axis, Vec3};
use horizon_core::position::BlockPos;
use horizon_gameplay::minecarts::PASSENGER_Y;
use mod_api::{ClipBlock, ClipFluid, ClipHit, EntityAttachment, EntityRef};

/// `Entity.calculateViewVector` for a look turned `pitch_offset` degrees down: the unit
/// vector along `yaw` and `pitch + pitch_offset`.
fn turned_view_vector(yaw: f32, pitch: f32, pitch_offset: f32) -> [f64; 3] {
    let v = horizon_world::view_direction::view_vector(pitch + pitch_offset, yaw);
    [v.x, v.y, v.z]
}

/// `Entity.getOnPos()`: the supporting block when there is one, else the block `1.0E-5F`
/// under the feet at `position`.
pub(super) fn on_block_position(support: Option<BlockPos>, position: Vec3) -> [i32; 3] {
    match support {
        Some(p) => [p.x, p.y, p.z],
        None => [
            position.x.floor() as i32,
            (position.y - f64::from(1.0e-5_f32)).floor() as i32,
            position.z.floor() as i32,
        ],
    }
}

/// The end of a ray `distance` blocks from `from` along the unit vector `look`
/// (`from.add(look.scale(distance))`).
fn ray_end(from: [f64; 3], look: [f64; 3], distance: f64) -> [f64; 3] {
    std::array::from_fn(|i| from[i] + look[i] * distance)
}

fn pick_vector([yaw, pitch]: [f32; 2], head_yaw: Option<f32>) -> [f64; 3] {
    turned_view_vector(head_yaw.unwrap_or(yaw), pitch, 0.0)
}

fn corners(b: Aabb) -> [[f64; 3]; 2] {
    let axes = [Axis::X, Axis::Y, Axis::Z];
    [axes.map(|a| b.min(a)), axes.map(|a| b.max(a))]
}

impl Game<'_> {
    /// The simulated entity (one of the shared entity walk's lists) with `id`.
    /// The resident table already knows which list holds the id and the entity's join number, so the
    /// list is searched by that number (a binary search) instead of every list being walked: a mod
    /// that asks `velocity()` of each of 300 projectiles walked every entity 300 times a tick. An id
    /// the table does not place in a list of the walk (another level, a kind the walk does not hold,
    /// a lifted or extracted list, a table that is busy) takes the walk, so the answer is the same.
    pub(super) fn native_walk_entity(&self, id: u32) -> Option<EntityHandle> {
        if let Some(h) = self.indexed_walk_entity(id) {
            debug_assert_eq!(Some(h), self.linear_walk_entity(id));
            return Some(h);
        }
        self.linear_walk_entity(id)
    }
    /// [`Self::native_walk_entity`] the long way: a walk over every list.
    pub(super) fn linear_walk_entity(&self, id: u32) -> Option<EntityHandle> {
        self.entity_handles()
            .find(|h| with_entity!(self, *h, e => e.id() == id))
    }
    /// The handle of the entity `id` through the resident table, or None when the table cannot say (the walk
    /// then decides). Only the list the table names is searched, and the id found there must be `id`. The table is
    /// only read (`EntityTable::peek_location`): a place that does not hold sends the caller to the walk and retires
    /// nothing, so a read through a mod's `EntityRef` changes no row of the table (the walk it replaces changed none).
    pub(in crate::game) fn indexed_walk_entity(&self, id: u32) -> Option<EntityHandle> {
        let at = self
            .resident_entities
            .table
            .try_borrow_mut()
            .ok()?
            .peek_location(id)?;
        // Another level's entity, or a kind the walk does not hold: the walk answers.
        if at.owner.dimension != self.dim.key() {
            return None;
        }
        self.resident_handle_at(at, id)
    }
    /// The handle of entity `id` at the place the resident table files it (`at`, in the level in place): the owning
    /// list's join search, and the id found there must be `id`. None for a kind the walk does not hold, and for a place
    /// that does not hold it. Reads the lists only, never the table.
    pub(in crate::game) fn resident_handle_at(
        &self,
        at: horizon_client::join_seq::residency::table::Location,
        id: u32,
    ) -> Option<EntityHandle> {
        use horizon_client::join_seq::residency::Kind;
        let join = at.join;
        macro_rules! in_list {
            ($list:expr, $kind:ident) => {{
                let i = $list.locate(join)?;
                ($list[i].id == id).then_some(EntityHandle::$kind(i))
            }};
        }
        match at.owner.kind {
            Kind::Mob => in_list!(self.mobs, Mob),
            Kind::Item => in_list!(self.dropped, Item),
            Kind::Boat => in_list!(self.boats, Boat),
            Kind::Cart => in_list!(self.carts, Cart),
            Kind::Stand => in_list!(self.armor_stands, ArmorStand),
            Kind::Tnt => in_list!(self.tnts, Tnt),
            Kind::Falling => in_list!(self.falling, Falling),
            Kind::Orb => in_list!(self.orbs, Orb),
            Kind::Projectile => in_list!(self.creatures.projectiles, Projectile),
            Kind::Rocket => in_list!(self.rockets, Rocket),
            Kind::Trident => in_list!(self.tridents, Trident),
            Kind::General => in_list!(self.resident_entities.general.rows, General),
            _ => None,
        }
    }
    /// This window's own player, when a client's target names it.
    fn native_client_player(&self, t: Target) -> Option<&horizon_client::motion::PlayerMotion> {
        self.remote.as_ref()?;
        (t == Target::Player).then_some(())?;
        self.player.as_ref()
    }
    /// The server's copy of the player a target names.
    pub(super) fn native_target_guest(
        &self,
        t: Target,
    ) -> Option<&horizon_client::lan::guest::Guest> {
        match t {
            Target::Player => self.command_guest(self.lan_acting?),
            Target::Guest(conn) => self.command_guest(conn),
            _ => None,
        }
    }
    /// The entity's velocity in blocks a tick (`Entity.getDeltaMovement`). A
    /// player's is the move its client last reported (`getKnownMovement`); an
    /// entity Horizon doesn't simulate (a display, a painting) has none, so
    /// zero. On a client, another entity's is the motion the server last
    /// sent it (`Entity.lerpMotion`). API 379.
    pub(super) fn entity_velocity(&self, entity: EntityRef) -> Option<[f64; 3]> {
        if let Some((id, write)) = self.native_lifecycle.entity_sections.player_write
            && id == entity.id()
            && self.native_lifecycle.epoch() == Some(entity.epoch())
        {
            return Some([write.velocity.x, write.velocity.y, write.velocity.z]);
        }
        let t = self.native_entity_read_target(entity)?;
        if !self.is_logical_server() {
            // The client's copy: its own player's motion, and the motion the
            // server sent for an entity it tracks.
            let v = match t {
                Target::Player => self.player.as_ref()?.velocity,
                _ => match self.native_walk_entity(entity.id()) {
                    Some(h) => with_entity!(self, h, e => e.velocity()),
                    None => Vec3::ZERO,
                },
            };
            return Some([v.x, v.y, v.z]);
        }
        if let Some(g) = self.native_target_guest(t) {
            return Some(std::array::from_fn(|i| {
                g.position[i] - g.previous_position[i]
            }));
        }
        let v = match self.native_walk_entity(entity.id()) {
            Some(h) => with_entity!(self, h, e => e.velocity()),
            None => Vec3::ZERO,
        };
        Some([v.x, v.y, v.z])
    }
    /// `Entity.getKnownSpeed`, in blocks a tick: a player's reported move; a
    /// vehicle with a live controlling player, that player's; else what the
    /// entity moved in its last tick (`computeSpeed`: position minus the
    /// previous tick's). Every list the walk keeps has a previous position.
    /// A frame, painting, crystal, spawner, cloud, fangs or marker never
    /// moves, so zero; the dragon uses its own previous position.
    pub(super) fn native_entity_known_speed(&self, entity: EntityRef) -> Option<Vec3> {
        let t = self.native_entity_target(entity)?;
        if let Some(g) = self.native_target_guest(t) {
            let [x, y, z] = g.known_movement;
            return Some(Vec3::new(x, y, z));
        }
        if matches!(t, Target::Player) {
            return Some(self.known_player_movement());
        }
        if let Some(rider) = self.native_controlling_player(t, entity) {
            return self.native_entity_known_speed(rider);
        }
        if let Target::Dragon(id) = t {
            let d = self.dragon.get(id)?;
            return Some(d.position.subtract(d.previous));
        }
        Some(match self.native_walk_entity(entity.id()) {
            Some(h) => with_entity!(self, h, e => e.position().subtract(e.previous_position())),
            None => Vec3::ZERO,
        })
    }
    /// Whether `Entity.getControllingPassenger` can be a player: a boat's
    /// first passenger, or a mount's rider as `equine::controlled` decides
    /// (saddled; a pig or strider's rider holding the stick; a harnessed
    /// happy ghast), the rule the mount code steers by.
    fn native_steered(&self, t: Target) -> bool {
        match t {
            Target::Boat(_) => true,
            Target::Mob(id) => self
                .mobs
                .iter()
                .any(|m| m.id == id && horizon_client::mobs::equine::controlled(m)),
            _ => false,
        }
    }
    /// `Entity.getControllingPassenger` when it is a player.
    fn native_controlling_player(&self, t: Target, entity: EntityRef) -> Option<EntityRef> {
        let steered = self.native_steered(t);
        let first = *self.entity_passengers(entity).ok_or(()).ok()?.first()?;
        let player = matches!(
            self.native_entity_target(first)?,
            Target::Player | Target::Guest(_)
        );
        (steered && player).then_some(first)
    }
    /// Sets the entity's velocity (`Entity.setDeltaMovement`); clients see it
    /// as they see the entity move. False for a player (its client moves
    /// it), an entity Horizon doesn't simulate, a value that isn't finite,
    /// or on a client. API 379.
    pub(super) fn entity_set_velocity(&mut self, entity: EntityRef, velocity: [f64; 3]) -> bool {
        if self.remote.is_some()
            || !velocity.iter().all(|v| v.is_finite())
            || self.native_entity_target(entity).is_none()
        {
            return false;
        }
        let Some(h) = self.native_walk_entity(entity.id()) else {
            return false;
        };
        let [x, y, z] = velocity;
        with_entity_mut!(self, h, e => *e.velocity_mut() = Vec3::new(x, y, z));
        if let EntityHandle::Mob(i) = h {
            self.mobs[i].needs_sync = true;
        }
        true
    }
    /// `Entity.resetFallDistance`: how far the entity has fallen is forgotten, so its next
    /// landing hurts it as a step does (a fan's or a launcher's push, a mod's soft block).
    /// Players too, the acting one and guests. False for a stale handle or an entity not in
    /// the level in place; true for a kind that keeps no fall distance, which has none to forget.
    pub(super) fn entity_reset_fall_distance(&mut self, entity: EntityRef) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        if matches!(target, Target::Player | Target::Guest(_)) {
            let motion = match target {
                Target::Player => self.player.as_mut(),
                Target::Guest(conn) => self
                    .lan
                    .as_mut()
                    .and_then(|host| host.hub.guests.motion_mut(conn)),
                _ => None,
            };
            let Some(motion) = motion else {
                return false;
            };
            motion.fall_distance = 0.0;
            return true;
        }
        let Some(h) = self.native_walk_entity(entity.id()) else {
            return false;
        };
        with_entity_mut!(self, h, e => e.reset_fall_distance());
        true
    }
    /// Sets whether a server player or guest is swimming (`Entity.setSwimming`): the flag
    /// the next water update reads, as `Player` keeps it. False for a mob or another kind,
    /// and for a stale handle.
    pub(super) fn entity_set_swimming(&mut self, entity: EntityRef, swimming: bool) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        let motion = match target {
            Target::Player => self.player.as_mut(),
            Target::Guest(conn) => self
                .lan
                .as_mut()
                .and_then(|host| host.hub.guests.motion_mut(conn)),
            _ => None,
        };
        let Some(motion) = motion else {
            return false;
        };
        motion.swimming = swimming;
        true
    }

    /// Sets `Entity.fallDistance` of a server player, guest or mob, as Paper's
    /// `Entity#setFallDistance` does. False for another kind, a client, a stale handle, or a
    /// value that is not finite.
    pub(super) fn entity_set_fall_distance(&mut self, entity: EntityRef, distance: f64) -> bool {
        if !distance.is_finite() {
            return false;
        }
        match self.native_entity_target(entity) {
            Some(Target::Mob(id)) => self.mobs.iter_mut().find(|m| m.id == id).is_some_and(|m| {
                m.fall_distance = distance;
                true
            }),
            Some(target @ (Target::Player | Target::Guest(_))) => {
                let motion = match target {
                    Target::Player => self.player.as_mut(),
                    Target::Guest(conn) => self
                        .lan
                        .as_mut()
                        .and_then(|host| host.hub.guests.motion_mut(conn)),
                    _ => None,
                };
                motion.is_some_and(|motion| {
                    motion.fall_distance = distance;
                    true
                })
            }
            _ => false,
        }
    }
    /// Whether the entity stands on a block (`Entity.onGround`).
    /// Whether the entity stands on a block (`Entity.onGround`). API
    /// 379.
    pub(super) fn entity_on_ground(&self, entity: EntityRef) -> Option<bool> {
        if let Some((id, write)) = self.native_lifecycle.entity_sections.player_write
            && id == entity.id()
            && self.native_lifecycle.epoch() == Some(entity.epoch())
        {
            return Some(write.on_ground);
        }
        let t = self.native_entity_target(entity)?;
        if let Some(p) = self.native_client_player(t) {
            return Some(p.ground.on_ground);
        }
        if let Some(g) = self.native_target_guest(t) {
            return Some(g.on_ground);
        }
        Some(
            self.native_walk_entity(entity.id())
                .is_some_and(|h| with_entity!(self, h, e => e.on_ground())),
        )
    }
    /// Whether the living entity collided horizontally on its last move
    /// (`Entity.horizontalCollision`).
    pub(super) fn entity_horizontal_collision(&self, entity: EntityRef) -> Option<bool> {
        let t = self.native_entity_target(entity)?;
        if let Some(g) = self.native_target_guest(t) {
            return Some(if t == Target::Player {
                self.player.as_ref()?.collision.horizontal
            } else {
                g.horizontal_collision
            });
        }
        match t {
            Target::Player => Some(self.player.as_ref()?.collision.horizontal),
            Target::Mob(id) => Some(
                self.mobs
                    .iter()
                    .find(|m| m.id == id && !m.removed)?
                    .horizontal_collision,
            ),
            _ => None,
        }
    }
    /// Whether the living entity collided vertically on its last move
    /// (`Entity.verticalCollision`).
    pub(super) fn entity_vertical_collision(&self, entity: EntityRef) -> Option<bool> {
        let t = self.native_entity_target(entity)?;
        if let Some(g) = self.native_target_guest(t) {
            return Some(if t == Target::Player {
                self.player.as_ref()?.collision.vertical
            } else {
                g.vertical_collision
            });
        }
        match t {
            Target::Player => Some(self.player.as_ref()?.collision.vertical),
            Target::Mob(id) => Some(
                self.mobs
                    .iter()
                    .find(|m| m.id == id && !m.removed)?
                    .vertical_collision,
            ),
            _ => None,
        }
    }
    /// Whether the living entity collided vertically from above a surface on
    /// its last move (`Entity.verticalCollisionBelow`).
    pub(super) fn entity_vertical_collision_below(&self, entity: EntityRef) -> Option<bool> {
        let t = self.native_entity_target(entity)?;
        if let Some(g) = self.native_target_guest(t) {
            return Some(if t == Target::Player {
                self.player.as_ref()?.collision.below
            } else {
                g.vertical_collision_below
            });
        }
        match t {
            Target::Player => Some(self.player.as_ref()?.collision.below),
            Target::Mob(id) => Some(
                self.mobs
                    .iter()
                    .find(|m| m.id == id && !m.removed)?
                    .vertical_collision_below,
            ),
            _ => None,
        }
    }
    /// How many blocks the living entity has fallen (`Entity.fallDistance`).
    pub(super) fn entity_fall_distance(&self, entity: EntityRef) -> Option<f64> {
        let t = self.native_entity_target(entity)?;
        match t {
            Target::Player => Some(self.player.as_ref()?.fall_distance),
            Target::Guest(conn) => {
                let g = self.command_guest(conn)?;
                Some(
                    g.motion
                        .as_deref()
                        .map(|m| m.fall_distance)
                        .or_else(|| g.loaded_body.map(|b| b.fall_distance))
                        .unwrap_or(0.0),
                )
            }
            Target::Mob(id) => Some(
                self.mobs
                    .iter()
                    .find(|m| m.id == id && !m.removed)?
                    .fall_distance,
            ),
            _ => None,
        }
    }
    /// The entity's box (`Entity.getBoundingBox`): its lowest and highest
    /// corner. Tracked client copies include End crystals and resized displays.
    /// A dragon part has its own box. None if no box is available. API 379.
    pub(super) fn entity_bounding_box(&self, entity: EntityRef) -> Option<[[f64; 3]; 2]> {
        if !self.is_logical_server() {
            if let Some(bounds) = self.native_client_display_bounds(entity) {
                return Some(corners(bounds));
            }
            if let Some(bounds) = self.native_client_tracked_bounds(entity) {
                return Some(corners(bounds));
            }
        }
        let t = self.native_entity_read_target(entity)?;
        // The player in place: a client's own, or on the server the player whose turn runs. That
        // player's body is in `self.player` for the turn, so its guest record holds none and would
        // give a standing box at scale 1 whatever its pose and scale.
        if t == Target::Player
            && let Some(p) = &self.player
        {
            return Some(corners(p.bounds()));
        }
        if let Some(g) = self.native_target_guest(t) {
            return Some(corners(g.bounds()));
        }
        if let Some(h) = self.native_walk_entity(entity.id()) {
            return Some(corners(with_entity!(self, h, e => e.bounds())));
        }
        let (lo, hi) = match t {
            Target::Other(id) => {
                let entity = self.others.iter().find(|entity| entity.id == id)?;
                return entity.display_bounds().map(corners);
            }
            Target::DragonPart(id) => {
                let (dragon, part) = self.resident_dragon_part(id)?;
                return Some(corners(dragon.part_geometry(part).1));
            }
            Target::Frame(id) => self.item_frames.iter().find(|f| f.id == id)?.bounds(),
            Target::Painting(id) => self.paintings.iter().find(|p| p.id == id)?.bounds(),
            _ => return None,
        };
        Some([lo, hi])
    }
    /// The height of the entity's eyes above its feet (`Entity.getEyeHeight`).
    /// API 379.
    pub(super) fn entity_eye_height(&self, entity: EntityRef) -> Option<f64> {
        if !self.is_logical_server()
            && let Some(eye) = self.native_client_tracked_eye_height(entity)
        {
            return Some(eye);
        }
        Some(self.target_eye_height(self.native_entity_read_target(entity)?))
    }
    /// Where the entity's eyes are (`Entity.getEyePosition`). API
    /// 379.
    pub(super) fn entity_eye_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        let [x, y, z] = self.entity_position(entity)?;
        Some([x, y + self.entity_eye_height(entity)?, z])
    }
    /// `Entity.getAttachments().getNullable(attachment, index, getYRot())`.
    pub(super) fn entity_attachment_point(
        &self,
        entity: EntityRef,
        attachment: EntityAttachment,
        index: u32,
    ) -> Option<[f64; 3]> {
        let Some(target) = self.native_entity_read_target(entity) else {
            // A client's copy of a kind this client doesn't simulate (a display, a marker). The
            // points of such a size are above each other, so its yaw doesn't move them.
            let (kind, _) = self.native_client_tracked(entity)?;
            let height = self.attachment_height(entity, kind)?;
            return (index == 0).then(|| points::fallback(attachment, height));
        };
        let point = match target {
            Target::Mob(id) => {
                let mob = self.mobs.iter().find(|m| m.id == id && !m.removed)?;
                points::mob_point(mob, attachment, index as usize)?
            }
            _ if index > 0 => return None,
            Target::Player | Target::Guest(_) => {
                let (pose, scale) = self.native_player_pose_and_scale(entity)?;
                let [low, high] = self.entity_bounding_box(entity)?;
                points::avatar_point(attachment, pose.into(), (high[1] - low[1]) as f32, scale)
            }
            // `EntityTypes`: `.passengerAttachments(3.0F)` and every minecart's `0.1875F`.
            Target::Dragon(_) if attachment == EntityAttachment::Passenger => [0.0, 3.0, 0.0],
            Target::Cart(_) if attachment == EntityAttachment::Passenger => [0.0, PASSENGER_Y, 0.0],
            // `EnderDragonPart.getDimensions`: each part has its own size, not its type's.
            Target::DragonPart(_) => {
                let [low, high] = self.entity_bounding_box(entity)?;
                points::fallback(attachment, (high[1] - low[1]) as f32)
            }
            _ => {
                let other = self.others.iter().find(|o| target == Target::Other(o.id));
                let height = match other.and_then(|o| o.interaction.as_ref()) {
                    Some(interaction) => interaction.seat_size()[1],
                    None => self.attachment_height(entity, &self.target_type_cow(target))?,
                };
                points::fallback(attachment, height)
            }
        };
        let [yaw, _] = self.entity_rotation(entity)?;
        Some(points::turned(point, yaw))
    }
    /// `EntityDimensions.height` of an entity's current size: its box's, or its type's where the
    /// box isn't the size (hanging entities) or isn't kept (markers, End crystals, the dragon).
    fn attachment_height(&self, entity: EntityRef, kind: &str) -> Option<f32> {
        let hangs = matches!(
            kind,
            "minecraft:item_frame" | "minecraft:glow_item_frame" | "minecraft:painting"
        );
        if !hangs && let Some([low, high]) = self.entity_bounding_box(entity) {
            return Some((high[1] - low[1]) as f32);
        }
        self.client_type_vanilla_dims(kind)
            .map(|[_, height, _]| height)
    }
    /// The unit vector the entity looks along (`Entity.getViewVector`, from
    /// its pitch and yaw). API 379.
    pub(super) fn entity_view_vector(&self, entity: EntityRef) -> Option<[f64; 3]> {
        let [yaw, pitch] = self.entity_rotation(entity)?;
        Some(turned_view_vector(yaw, pitch, 0.0))
    }
    /// The unit vector that points up out of the entity's head
    /// (`Entity.getUpVector`): its view vector turned a quarter of a turn
    /// toward the zenith.
    pub(super) fn entity_up_vector(&self, entity: EntityRef) -> Option<[f64; 3]> {
        let [yaw, pitch] = self.entity_rotation(entity)?;
        Some(turned_view_vector(yaw, pitch, -90.0))
    }
    /// `Entity.mainSupportingBlockPos` of an entity on the ground: a player's, guest's, or
    /// nonliving body's retained support (never rescanning collisions), or the one
    /// `Entity.checkSupportingBlock` finds under the box of a standing mob or armor stand.
    fn native_supporting_block(&self, entity: EntityRef, t: Target) -> Option<BlockPos> {
        if t == Target::Player
            && let Some(player) = &self.player
        {
            return player.ground.supporting_block;
        }
        if let Some(g) = self.native_target_guest(t) {
            return g.motion.as_deref().and_then(|m| m.ground.supporting_block);
        }
        if !self.entity_on_ground(entity)? {
            return None;
        }
        let handle = self.native_walk_entity(entity.id())?;
        if !matches!(handle, EntityHandle::Mob(_) | EntityHandle::ArmorStand(_)) {
            return with_entity!(self, handle, e => e.move_support());
        }
        let (position, bounds) = with_entity!(self, handle, e => (e.position(), e.bounds()));
        self.supporting_block(position, bounds)
    }
    /// The block the entity stands on (`Entity.getOnPos`). API 379.
    pub(super) fn entity_on_block(&self, entity: EntityRef) -> Option<[i32; 3]> {
        if let Some(t) = self.native_entity_target(entity) {
            let [x, y, z] = self.entity_position(entity)?;
            return Some(on_block_position(
                self.native_supporting_block(entity, t),
                Vec3::new(x, y, z),
            ));
        }
        // A player body (the integrated host, or the acting guest swapped into
        // it) and hub guests also answer through their retained motion, as
        // `PlayerRef::on_block` reads them, when no resident row names the
        // handle. The epoch and entity id must name that body.
        if self.native_lifecycle.epoch() == Some(entity.epoch()) {
            if let Some(p) = &self.player
                && u32::try_from(p.entity_id).ok() == Some(entity.id())
            {
                return Some(on_block_position(p.ground.supporting_block, p.position));
            }
            if let Some(host) = &self.lan
                && let Ok(id) = i32::try_from(entity.id())
                && let Some(g) = host.hub.guests.iter().find(|g| g.entity_id == id)
            {
                return Some(on_block_position(
                    g.motion.as_deref().and_then(|m| m.ground.supporting_block),
                    Vec3::new(g.position[0], g.position[1], g.position[2]),
                ));
            }
        }
        None
    }
    pub(super) fn entity_pick(&self, entity: EntityRef, distance: f64) -> Option<ClipHit> {
        self.entity_pick_with_fluids(entity, distance, false)
    }
    /// View vector used by `Entity.pick`: living entities use head yaw
    /// (`LivingEntity.getViewYRot(1.0F)`), non-living entities use entity yaw.
    fn entity_pick_view_vector(&self, entity: EntityRef) -> Option<[f64; 3]> {
        let target = self.native_entity_read_target(entity)?;
        let rotation = self.target_rotation(target);
        let head = match target {
            Target::Mob(id) => self.mob_by_id(id).map(|mob| mob.head_yaw),
            Target::Player | Target::Guest(_) => {
                self.native_target_guest(target).map(|guest| guest.head_yaw)
            }
            _ => None,
        };
        Some(pick_vector(rotation, head))
    }
    /// What the entity looks at within `distance` blocks of its eyes: `Entity.pick(distance,
    /// 1.0F, includeFluids)` along its view vector, outlines and optional fluids.
    pub(super) fn entity_pick_with_fluids(
        &self,
        entity: EntityRef,
        distance: f64,
        include_fluids: bool,
    ) -> Option<ClipHit> {
        if !distance.is_finite() {
            return None;
        }
        let from = self.entity_eye_position(entity)?;
        let to = ray_end(from, self.entity_pick_view_vector(entity)?, distance);
        let fluids = if include_fluids {
            ClipFluid::Any
        } else {
            ClipFluid::None
        };
        let outcome = self.level_clip_typed(
            self.entity_level(entity)?,
            from,
            to,
            ClipBlock::Outline,
            fluids,
            mod_api::CollisionContext::Entity(entity),
        );
        Self::clip_outcome_to_legacy_hit(outcome, from, to)
    }
    /// The square of the distance from the entity's feet to `pos`
    /// (`Entity.distanceToSqr`). API 379.
    pub(super) fn entity_distance_to_sqr(&self, entity: EntityRef, pos: [f64; 3]) -> Option<f64> {
        let p = self.entity_position(entity)?;
        let [dx, dy, dz] = std::array::from_fn(|i| p[i] - pos[i]);
        Some(dx * dx + dy * dy + dz * dz)
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::geometry::{Aabb, Vec3};
    use mod_api::EntityRef;

    fn assert_near(got: [f64; 3], want: [f64; 3]) {
        for i in 0..3 {
            assert!((got[i] - want[i]).abs() < 1.0e-4, "{got:?} is not {want:?}");
        }
    }

    /// Unit vectors worked out by hand from `Entity.calculateViewVector`
    /// (`x = -sin(yaw) cos(pitch)`, `y = -sin(pitch)`, `z = cos(yaw) cos(pitch)`),
    /// the look turned 90 degrees up for the up vector.
    #[test]
    fn the_up_vector_tilts_with_the_look() {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        // Level and facing south: straight up.
        assert_near(super::turned_view_vector(0.0, 0.0, -90.0), [0.0, 1.0, 0.0]);
        // Looking down 45 degrees, the top of the head leans forward (south).
        assert_near(
            super::turned_view_vector(0.0, 45.0, -90.0),
            [0.0, half, half],
        );
        // The same look facing west (yaw 90): forward is -x.
        assert_near(
            super::turned_view_vector(90.0, 45.0, -90.0),
            [-half, half, 0.0],
        );
        // Looking straight up, the head's top points back (north when facing south).
        assert_near(
            super::turned_view_vector(0.0, -90.0, -90.0),
            [0.0, 0.0, -1.0],
        );
        // No turn is the view vector itself: south, and down 30 degrees.
        assert_near(super::turned_view_vector(0.0, 0.0, 0.0), [0.0, 0.0, 1.0]);
        assert_near(
            super::turned_view_vector(0.0, 30.0, 0.0),
            [0.0, -0.5, 3.0_f64.sqrt() / 2.0],
        );
    }

    #[test]
    fn on_block_is_the_support_else_the_cell_just_under_the_feet() {
        use horizon_core::position::BlockPos;
        let feet = Vec3::new(0.9, 65.0, -0.2);
        // A support wins even where it is not under the feet's own column.
        assert_eq!(
            super::on_block_position(Some(BlockPos::new(1, 64, -1)), feet),
            [1, 64, -1]
        );
        // None: the cell under the feet; a hair under, so the block of a flush stand.
        assert_eq!(super::on_block_position(None, feet), [0, 64, -1]);
        assert_eq!(
            super::on_block_position(None, Vec3::new(0.5, 65.5, 0.5)),
            [0, 65, 0]
        );
    }

    #[test]
    fn a_pick_ray_ends_a_distance_along_the_look() {
        let look = super::pick_vector([90.0, 0.0], Some(0.0));
        assert_near(look, [0.0, 0.0, 1.0]);
        if let Ok(expected) = std::env::var("HORIZON_PICK_VECTOR") {
            let mut xyz = expected.split_whitespace();
            assert_near(
                look,
                std::array::from_fn(|_| xyz.next().unwrap().parse().unwrap()),
            );
        }
        assert_eq!(
            super::ray_end([1.0, 2.0, 3.0], [0.0, -1.0, 0.0], 4.5),
            [1.0, -2.5, 3.0]
        );
        assert_eq!(
            super::ray_end([1.0, 2.0, 3.0], [0.6, 0.0, 0.8], 0.0),
            [1.0, 2.0, 3.0]
        );
        // Negative finite distances cast along `-view_vector`.
        assert_eq!(
            super::ray_end([1.0, 2.0, 3.0], [0.0, -1.0, 0.0], -2.5),
            [1.0, 4.5, 3.0]
        );
    }

    #[test]
    #[ignore = "daily"]
    fn on_block_picks_the_support_nearest_the_entity_and_pick_clips_blocks() {
        use super::super::native_entity_refs::tests::with_game;
        use horizon_client::{chunk::Chunk, mobs::Mob};
        use mod_api::BlockFace;
        use std::sync::Arc;
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            // A zombie 0.6 wide straddling x = 1: its box is over blocks 0 and 1.
            let mut zombie = Mob::new(40, kind, Vec3::new(0.9, 65.0, 0.5), 0.0);
            zombie.on_ground = true;
            game.mobs.push(zombie);
            let entity = game.entity(40).unwrap();
            // Only block 1 is under the box: it supports, not the block of the feet's own column.
            game.world.set(1, 64, 0, stone).unwrap();
            assert_eq!(game.entity_on_block(entity), Some([1, 64, 0]));
            // With both, the one whose centre is nearest the feet: 0.4 against 0.6 away.
            game.world.set(0, 64, 0, stone).unwrap();
            assert_eq!(game.entity_on_block(entity), Some([0, 64, 0]));
            game.mobs[0].position = Vec3::new(1.1, 65.0, 0.5);
            assert_eq!(game.entity_on_block(entity), Some([1, 64, 0]));
            // Off the ground there is no support: the cell under the feet.
            game.mobs[0].position = Vec3::new(0.9, 65.0, 0.5);
            game.mobs[0].on_ground = false;
            assert_eq!(game.entity_on_block(entity), Some([0, 64, 0]));
            let air = game
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();
            game.world.set(0, 64, 0, air).unwrap();
            game.mobs[0].on_ground = true;
            assert_eq!(game.entity_on_block(entity), Some([1, 64, 0]));

            // Facing south (yaw 0) level, the eyes see a block two cells ahead.
            game.mobs[0].position = Vec3::new(0.5, 65.0, 0.5);
            let eyes = game.entity_eye_position(entity).unwrap();
            let wall = [0, eyes[1].floor() as i32, 2];
            game.world.set(wall[0], wall[1], wall[2], stone).unwrap();
            let hit = game.entity_pick(entity, 3.0).unwrap();
            assert!(!hit.miss);
            assert_eq!(hit.block, wall);
            assert_eq!(hit.face, BlockFace::North);
            assert_near(hit.location, [0.5, eyes[1], 2.0]);
            // Too short a ray misses, as does one over an empty column.
            assert!(game.entity_pick(entity, 1.0).unwrap().miss);
            game.mobs[0].position = Vec3::new(5.5, 65.0, 0.5);
            assert!(game.entity_pick(entity, 3.0).unwrap().miss);
            // Looking straight down from the stand hits the top of its support.
            game.mobs[0].position = Vec3::new(1.5, 65.0, 0.5);
            game.mobs[0].head_pitch = 90.0;
            let down = game.entity_pick(entity, 3.0).unwrap();
            assert_eq!((down.block, down.face), ([1, 64, 0], BlockFace::Up));
            assert_near(down.location, [1.5, 65.0, 0.5]);
            // Negative finite distance casts along -view_vector (upward when looking down).
            let up = game.entity_pick(entity, -1.0).unwrap();
            assert!(up.miss);
            // Head yaw drives living entity pick even when body yaw differs.
            game.mobs[0].position = Vec3::new(0.5, 65.0, 0.5);
            game.mobs[0].yaw = 90.0;
            game.mobs[0].head_yaw = 0.0;
            game.mobs[0].head_pitch = 0.0;
            let head_hit = game.entity_pick(entity, 3.0).unwrap();
            assert!(!head_hit.miss);
            assert_eq!(head_hit.block, wall);
            // Looking down 45 degrees tilts the up vector forward.
            game.mobs[0].yaw = 0.0;
            game.mobs[0].head_pitch = 45.0;
            assert_near(
                game.entity_up_vector(entity).unwrap(),
                [
                    0.0,
                    std::f64::consts::FRAC_1_SQRT_2,
                    std::f64::consts::FRAC_1_SQRT_2,
                ],
            );
            // A non-finite distance or stale handle returns nothing.
            assert!(game.entity_pick(entity, f64::NAN).is_none());
            assert!(game.entity_pick(entity, f64::INFINITY).is_none());
            let stale = EntityRef::new(mod_api::WorldEpoch::new(entity.epoch().get() + 1), 40);
            assert!(game.entity_pick(stale, 3.0).is_none());
            assert!(game.entity_on_block(stale).is_none());
            assert!(game.entity_up_vector(stale).is_none());
        });
    }

    #[test]
    fn corners_are_lowest_then_highest() {
        let b = Aabb::new(Vec3::new(1.0, 2.0, 3.0), Vec3::new(4.0, 5.0, 6.0));
        assert_eq!(super::corners(b), [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
    }

    /// `/attribute @s minecraft:scale base set 2` makes a player's box 1.2 wide and 3.6 high
    /// (`Avatar.POSES` standing, 0.6 x 1.8, times the scale). The server reads that box
    /// during the player's own turn too, when the body is out of the guest record.
    #[test]
    #[ignore = "daily"]
    fn the_server_reads_the_acting_players_own_box() {
        use horizon_client::motion::PlayerMotion;
        fn size(game: &super::super::Game<'_>, player: EntityRef) -> [f64; 3] {
            let [lo, hi] = game.entity_bounding_box(player).unwrap();
            std::array::from_fn(|i| hi[i] - lo[i])
        }
        super::super::native_entity_refs::tests::with_game(|game| {
            let player = super::super::native_player_death::tests::add_guest(game).entity();
            let mut motion = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap();
            let k = motion.attributes.key("minecraft:scale").unwrap();
            let h = motion.attributes.get_instance(Some(k)).unwrap().unwrap();
            motion
                .attributes
                .edit(&h, |a, o| a.set_base_value(2.0, o))
                .unwrap();
            motion.refresh_dimensions().unwrap();
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(1, |g| g.motion = Some(Box::new(motion)))
                .unwrap();

            assert_near(size(game, player), [1.2, 3.6, 1.2]);
            game.as_guest(1, |game| {
                assert_eq!(
                    game.native_entity_target(player),
                    Some(super::super::commands::Target::Player)
                );
                assert_near(size(game, player), [1.2, 3.6, 1.2]);
            })
            .unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn reset_fall_distance_forgets_a_fall_for_mobs_carts_and_players() {
        use super::super::minecarts::{CartKind, Minecart};
        use horizon_client::mobs::Mob;
        fn fake_fall<'a>(game: &'a mut super::super::Game<'_>) -> &'a mut f64 {
            let host = game.lan.as_mut().unwrap();
            let conn = host.hub.guests.iter().find(|g| g.uuid == 2).unwrap().conn;
            &mut host
                .hub
                .guests
                .motion_mut(conn)
                .expect("a fake has a motion")
                .fall_distance
        }
        super::super::native_entity_refs::tests::with_game(|game| {
            super::super::bossbars::audience_tests::add_real_and_fake(game);
            game.options.dedicated = Some(Vec::new());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut zombie = Mob::new(40, kind, Vec3::ZERO, 0.0);
            zombie.fall_distance = 12.0;
            game.mobs.push(zombie);
            let mut cart = Minecart::new(41, CartKind::Rideable, Vec3::ZERO);
            cart.fall_distance = 7.0;
            game.carts.push(cart);
            let (zombie, cart) = (game.entity(40).unwrap(), game.entity(41).unwrap());
            assert!(game.entity_reset_fall_distance(zombie));
            assert!(game.entity_reset_fall_distance(cart));
            assert_eq!(game.mobs[0].fall_distance, 0.0);
            assert_eq!(game.carts[0].fall_distance, 0.0);
            // A player: the fake guest's own motion.
            let level = game.level(game.dim.id()).unwrap();
            let fake = game.fake_player(level, 2, "fake").unwrap().entity();
            *fake_fall(game) = 9.0;
            assert!(game.entity_reset_fall_distance(fake));
            assert_eq!(*fake_fall(game), 0.0);
            // An entity that is gone: nothing.
            game.mobs.clear();
            assert!(!game.entity_reset_fall_distance(zombie));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_set_swimming_writes_a_players_flag_and_refuses_a_mob() {
        fn fake_swimming<'a>(game: &'a mut super::super::Game<'_>) -> &'a mut bool {
            let host = game.lan.as_mut().unwrap();
            let conn = host.hub.guests.iter().find(|g| g.uuid == 2).unwrap().conn;
            &mut host
                .hub
                .guests
                .motion_mut(conn)
                .expect("a fake has a motion")
                .swimming
        }
        super::super::native_entity_refs::tests::with_game(|game| {
            super::super::bossbars::audience_tests::add_real_and_fake(game);
            game.options.dedicated = Some(Vec::new());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            use horizon_client::mobs::Mob;
            game.mobs.push(Mob::new(40, kind, Vec3::ZERO, 0.0));
            // A mob refuses: its swim is its own AI's.
            assert!(!game.entity_set_swimming(game.entity(40).unwrap(), true));
            // A fake guest takes the flag, then gives it up.
            let level = game.level(game.dim.id()).unwrap();
            let fake = game.fake_player(level, 2, "fake").unwrap().entity();
            assert!(game.entity_set_swimming(fake, true));
            assert!(*fake_swimming(game));
            assert!(game.entity_set_swimming(fake, false));
            assert!(!*fake_swimming(game));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_set_fall_distance_writes_a_mob_or_guest_and_refuses_the_rest() {
        fn fake_fall<'a>(game: &'a mut super::super::Game<'_>) -> &'a mut f64 {
            let host = game.lan.as_mut().unwrap();
            let conn = host.hub.guests.iter().find(|g| g.uuid == 2).unwrap().conn;
            &mut host
                .hub
                .guests
                .motion_mut(conn)
                .expect("a fake has a motion")
                .fall_distance
        }
        super::super::native_entity_refs::tests::with_game(|game| {
            super::super::bossbars::audience_tests::add_real_and_fake(game);
            game.options.dedicated = Some(Vec::new());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            use horizon_client::mobs::Mob;
            game.mobs.push(Mob::new(40, kind, Vec3::ZERO, 0.0));
            let zombie = game.entity(40).unwrap();
            assert!(game.entity_set_fall_distance(zombie, 3.5));
            assert_eq!(game.mobs[0].fall_distance, 3.5);
            // A value that is not finite is refused and changes nothing.
            assert!(!game.entity_set_fall_distance(zombie, f64::NAN));
            assert_eq!(game.mobs[0].fall_distance, 3.5);
            // A fake guest's own motion takes the value.
            let level = game.level(game.dim.id()).unwrap();
            let fake = game.fake_player(level, 2, "fake").unwrap().entity();
            assert!(game.entity_set_fall_distance(fake, 9.0));
            assert_eq!(*fake_fall(game), 9.0);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn player_set_sneaking_sets_a_guests_shift_key() {
        fn fake_shift<'a>(game: &'a mut super::super::Game<'_>) -> &'a mut bool {
            let host = game.lan.as_mut().unwrap();
            let conn = host.hub.guests.iter().find(|g| g.uuid == 2).unwrap().conn;
            &mut host
                .hub
                .guests
                .motion_mut(conn)
                .expect("a fake has a motion")
                .shift_key_down
        }
        super::super::native_entity_refs::tests::with_game(|game| {
            super::super::bossbars::audience_tests::add_real_and_fake(game);
            game.options.dedicated = Some(Vec::new());
            // A fake guest crouches, then stands.
            let level = game.level(game.dim.id()).unwrap();
            let fake = game.fake_player(level, 2, "fake").unwrap();
            let guest_sneaking = |game: &mut super::super::Game<'_>| {
                let host = game.lan.as_mut().unwrap();
                host.hub
                    .guests
                    .iter()
                    .find(|g| g.uuid == 2)
                    .unwrap()
                    .sneaking
            };
            assert!(game.player_set_sneaking(fake, true));
            assert!(*fake_shift(game));
            assert!(guest_sneaking(game));
            assert!(game.player_set_sneaking(fake, false));
            assert!(!*fake_shift(game));
            assert!(!guest_sneaking(game));
            // The acting guest (swapped in) moves its record too, not only the body.
            let conn = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.uuid == 2)
                .unwrap()
                .conn;
            assert!(
                game.as_guest(conn, |g| {
                    assert!(g.player_set_sneaking(fake, true));
                    guest_sneaking(g)
                })
                .unwrap()
            );
            assert!(
                guest_sneaking(game),
                "the record keeps the acting guest's sneak"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn only_a_mount_its_rider_controls_takes_the_riders_speed() {
        use super::super::commands::Target;
        use horizon_client::mobs::{Mob, equine::Rider};
        super::super::native_entity_refs::tests::with_game(|game| {
            for (id, name) in [(30, "minecraft:horse"), (31, "minecraft:pig")] {
                let kind = game.res.mob_types().get(name).unwrap().clone();
                let mut m = Mob::new(id, kind, Vec3::ZERO, 0.0);
                m.rider = Some(Rider::default());
                game.mobs.push(m);
            }
            // A horse being broken in, unsaddled: its own speed (AbstractHorse.java:962).
            assert!(!game.native_steered(Target::Mob(30)));
            game.mobs[0].extra.set_saddled(true);
            assert!(game.native_steered(Target::Mob(30)));
            // A saddled pig whose rider holds no stick (Pig.java:97-100).
            game.mobs[1].extra.set_saddled(true);
            assert!(!game.native_steered(Target::Mob(31)));
            game.mobs[1].rider.as_mut().unwrap().steer = true;
            assert!(game.native_steered(Target::Mob(31)));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_collision_flags_and_fall_distance_follow_a_mobs_last_move() {
        use super::super::native_entity_refs::tests::with_game;
        use horizon_client::{
            chunk::Chunk,
            health::{DamageHooks, DamageLevel, LentLevel},
            mobs::Mob,
        };
        use horizon_world::move_gate::MoveGate;
        use std::sync::Arc;

        with_game(|game| {
            if !game.world.chunks.contains_key(&(0, 0)) {
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            }
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            for x in 0..=3 {
                for z in 0..=2 {
                    game.world.set(x, 63, z, stone).unwrap();
                }
            }
            for y in 64..=66 {
                for z in 0..=2 {
                    game.world.set(2, y, z, stone).unwrap();
                }
            }
            for x in 0..=1 {
                for z in 0..=2 {
                    game.world.set(x, 67, z, stone).unwrap();
                }
            }

            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(40, kind, Vec3::new(1.5, 64.0, 1.5), 0.0));
            let zombie = game.entity(40).unwrap();
            assert_eq!(zombie.horizontal_collision(game), Some(false));
            assert_eq!(zombie.vertical_collision(game), Some(false));
            assert_eq!(zombie.vertical_collision_below(game), Some(false));
            assert_eq!(zombie.fall_distance(game), Some(0.0));

            let step_mob =
                |game: &mut super::super::Game<'_>, pos: Vec3, vel: Vec3, on_ground: bool| {
                    game.mobs[0].position = pos;
                    game.mobs[0].velocity = vel;
                    game.mobs[0].on_ground = on_ground;
                    let mut mobs = std::mem::take(&mut game.mobs);
                    let mut lent = LentLevel::take(&mut game.world);
                    let mut gate = MoveGate::new();
                    {
                        let w = game.mob_world_base(&[]);
                        let mut level = DamageLevel::lent(
                            &game.world,
                            &game.pack.assets.registry,
                            &mut lent,
                            None,
                            None,
                            &DamageHooks::NONE,
                        );
                        mobs[0].do_move(&w, &mut level, &mut Vec::new(), &mut gate);
                    }
                    lent.give_back(&mut game.world);
                    game.mobs = mobs;
                };

            // Horizontal move into wall at x = 2: horizontalCollision without vertical collision.
            step_mob(
                game,
                Vec3::new(1.5, 64.0, 1.5),
                Vec3::new(0.5, 0.0, 0.0),
                true,
            );
            assert_eq!(zombie.horizontal_collision(game), Some(true));
            assert_eq!(zombie.vertical_collision(game), Some(false));
            assert_eq!(zombie.vertical_collision_below(game), Some(false));
            assert_eq!(
                game.entity_horizontal_collision(zombie),
                zombie.horizontal_collision(game)
            );
            assert_eq!(
                game.entity_vertical_collision(zombie),
                zombie.vertical_collision(game)
            );
            assert_eq!(
                game.entity_vertical_collision_below(zombie),
                zombie.vertical_collision_below(game)
            );
            assert_eq!(
                game.entity_fall_distance(zombie),
                zombie.fall_distance(game)
            );

            // Upward move into ceiling at y = 67: verticalCollision = true, verticalCollisionBelow = false.
            step_mob(
                game,
                Vec3::new(0.5, 64.8, 1.5),
                Vec3::new(0.0, 0.5, 0.0),
                false,
            );
            assert_eq!(zombie.horizontal_collision(game), Some(false));
            assert_eq!(zombie.vertical_collision(game), Some(true));
            assert_eq!(zombie.vertical_collision_below(game), Some(false));

            // Open-air fall accumulates fallDistance and clears collision flags.
            step_mob(
                game,
                Vec3::new(0.5, 75.0, 0.5),
                Vec3::new(0.0, -0.5, 0.0),
                false,
            );
            assert_eq!(zombie.horizontal_collision(game), Some(false));
            assert_eq!(zombie.vertical_collision(game), Some(false));
            assert_eq!(zombie.vertical_collision_below(game), Some(false));
            let fell = zombie.fall_distance(game).unwrap();
            assert!((fell - 0.5).abs() < 1e-6, "got {fell}");

            // Landing on floor sets verticalCollisionBelow and resets fallDistance to 0.
            step_mob(
                game,
                Vec3::new(0.5, 64.2, 1.5),
                Vec3::new(0.0, -0.5, 0.0),
                false,
            );
            assert_eq!(zombie.vertical_collision(game), Some(true));
            assert_eq!(zombie.vertical_collision_below(game), Some(true));
            assert_eq!(zombie.fall_distance(game), Some(0.0));

            // `noPhysics` clears all three collision flags (`Entity.move`).
            assert!(zombie.set_no_physics(game, true));
            step_mob(
                game,
                Vec3::new(1.5, 64.0, 1.5),
                Vec3::new(0.5, -0.5, 0.0),
                false,
            );
            assert_eq!(zombie.horizontal_collision(game), Some(false));
            assert_eq!(zombie.vertical_collision(game), Some(false));
            assert_eq!(zombie.vertical_collision_below(game), Some(false));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_collision_flags_and_fall_distance_follow_a_players_last_accepted_move() {
        use super::super::native_guest_turn_tests::with_guests;
        use horizon_client::{chunk::Chunk, lan::guest::InboxItem};
        use horizon_protocol::packets::play::{self, Serverbound as S};
        use mod_api::{Flow, Hooks, PlayerMoveEvent, ServerHost};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        struct VetoHook(Arc<AtomicBool>);
        #[mod_api::__subscriptions]
        impl Hooks for VetoHook {
            fn player_move(&self, _: &mut dyn ServerHost, _: &mut PlayerMoveEvent) -> Flow {
                if self.0.load(Ordering::Relaxed) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
        }

        let cancel_moves = Arc::new(AtomicBool::new(false));
        let mods = vec![mod_api::ModEntry::new(
            "veto_coll",
            Box::new(VetoHook(cancel_moves.clone())),
        )]
        .into();

        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                if !game.world.chunks.contains_key(&(0, 0)) {
                    game.world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                }
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                for x in 2..=6 {
                    for z in 4..=6 {
                        game.world.set(x, 63, z, stone).unwrap();
                    }
                }

                let start = [3.0, 66.0, 5.0];
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.ticks = 10;
                hub.update_guest(13, |g| {
                    g.position = start;
                    g.first_good = start;
                    g.on_ground = false;
                    g.load_timeout = 0;
                    g.level_entered = 0;
                    g.last_reported = (start, [0.0, 0.0]);
                    g.loaded = true;
                });

                let player = game.entity(13).unwrap();
                assert_eq!(player.horizontal_collision(game), Some(false));
                assert_eq!(player.vertical_collision(game), Some(false));
                assert_eq!(player.vertical_collision_below(game), Some(false));
                assert_eq!(player.fall_distance(game), Some(0.0));

                let send_move = |game: &mut super::super::Game<'_>, pos: [f64; 3], flags: u8| {
                    game.lan.as_mut().unwrap().hub.ticks += 1;
                    game.lan.as_mut().unwrap().hub.update_guest(13, |g| {
                        g.inbox.push_back(InboxItem::Packet(
                            S::MovePlayerPos(play::MovePlayerPos {
                                x: pos[0],
                                y: pos[1],
                                z: pos[2],
                                flags,
                            }),
                            None,
                        ));
                        g.inbox.push_back(InboxItem::Packet(
                            S::ClientTickEnd(horizon_protocol::packets::Empty),
                            None,
                        ));
                    });
                    game.level_pass.packets_drained = false;
                    game.tick_lan_packets();
                    game.tick_guests();
                };

                // Open-air fall accumulates `fall_distance` and clears collision flags.
                send_move(game, [3.0, 65.2, 5.0], 0);
                assert_eq!(player.horizontal_collision(game), Some(false));
                assert_eq!(player.vertical_collision(game), Some(false));
                assert_eq!(player.vertical_collision_below(game), Some(false));
                assert!((player.fall_distance(game).unwrap() - 0.8).abs() < 1e-6);

                // Landing onto y = 64 with a colliding downward delta within `1e-7` sets
                // `verticalCollision` + `verticalCollisionBelow` and resets `fall_distance`
                // (`ServerGamePacketListenerImpl` + `Entity.move`).
                send_move(game, [3.0, 64.6, 5.0], 0);
                send_move(game, [3.0, 64.0 - 5.0e-8, 5.0], 1);
                assert_eq!(player.horizontal_collision(game), Some(false));
                assert_eq!(player.vertical_collision(game), Some(true));
                assert_eq!(player.vertical_collision_below(game), Some(true));
                assert_eq!(player.fall_distance(game), Some(0.0));

                // Horizontal-only move with packet `horizontalCollision` bit (flags = 1 | 2):
                // `horizontal_collision` becomes true and `vertical_collision*` stay preserved
                // (`ServerPlayer.isLocalInstanceAuthoritative() == false`).
                send_move(game, [3.2, 64.0 - 5.0e-8, 5.0], 3);
                assert_eq!(player.horizontal_collision(game), Some(true));
                assert_eq!(player.vertical_collision(game), Some(true));
                assert_eq!(player.vertical_collision_below(game), Some(true));

                // Vetoed move (`Flow::Cancel`) does not alter the last accepted flags.
                cancel_moves.store(true, Ordering::Relaxed);
                send_move(game, [3.2, 64.4, 5.0], 0);
                cancel_moves.store(false, Ordering::Relaxed);
                assert_eq!(player.horizontal_collision(game), Some(true));
                assert_eq!(player.vertical_collision(game), Some(true));
                assert_eq!(player.vertical_collision_below(game), Some(true));

                // While swapped in as the acting guest, the same values are read live from `PlayerMotion`.
                assert!(game.entity_set_fall_distance(player, 4.25));
                let during_turn = game
                    .as_guest(13, |g| {
                        (
                            player.horizontal_collision(g),
                            player.vertical_collision(g),
                            player.vertical_collision_below(g),
                            player.fall_distance(g),
                        )
                    })
                    .unwrap();
                assert_eq!(
                    during_turn,
                    (Some(true), Some(true), Some(true), Some(4.25))
                );

                // Spectator mode (`noPhysics`) moves freely through stone and clears
                // `vertical_collision*` (`Entity.move`), while `horizontal_collision` follows
                // `packet.horizontalCollision()` (`setOnGroundWithMovement`).
                game.lan.as_mut().unwrap().hub.update_guest(13, |g| {
                    g.awaiting_teleport = None;
                    g.game_mode = 3;
                });
                send_move(game, [3.4, 63.5, 5.0], 0);
                assert_eq!(player.horizontal_collision(game), Some(false));
                assert_eq!(player.vertical_collision(game), Some(false));
                assert_eq!(player.vertical_collision_below(game), Some(false));

                // Respawn clears stale collision flags (`PlayerList.respawn`).
                game.lan.as_mut().unwrap().hub.update_guest(13, |g| {
                    g.dead = true;
                    g.health = 0.0;
                    g.horizontal_collision = true;
                    g.vertical_collision = true;
                    g.vertical_collision_below = true;
                });
                game.guest_respawn(13);
                assert_eq!(player.horizontal_collision(game), Some(false));
                assert_eq!(player.vertical_collision(game), Some(false));
                assert_eq!(player.vertical_collision_below(game), Some(false));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_collision_flags_and_fall_distance_return_none_for_missing_non_living_and_client() {
        use super::super::dragon::Dragon;
        use super::super::execution_role::ExecutionRole;
        use super::super::native_entity_refs::tests::with_game;
        use horizon_client::{
            entities::{ArmorStand, ItemEntity},
            items::ItemStack,
            mobs::Mob,
            motion::PlayerMotion,
        };
        use horizon_protocol::connection::Pipe;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());

            // Non-living and non-Mob/non-Player entities return `None`.
            game.dropped.push(ItemEntity::new(
                111,
                ItemStack::new("minecraft:stone", 1),
                Vec3::ZERO,
                Vec3::ZERO,
                0.0,
            ));
            game.armor_stands
                .push(ArmorStand::new(112, Vec3::ZERO, 0.0));
            let mut dragon = Dragon::new(Vec3::new(0.0, 80.0, 0.0), 0.0, 0);
            dragon.id = 200;
            game.dragon.replace(dragon);

            for id in [111, 112, 200] {
                let handle = game.entity(id).unwrap();
                assert_eq!(handle.horizontal_collision(game), None);
                assert_eq!(handle.vertical_collision(game), None);
                assert_eq!(handle.vertical_collision_below(game), None);
                assert_eq!(handle.fall_distance(game), None);
            }

            // Stale / removed mob handles return `None`.
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(40, kind, Vec3::ZERO, 0.0));
            let zombie = game.entity(40).unwrap();
            assert_eq!(zombie.horizontal_collision(game), Some(false));
            game.mobs.clear();
            assert_eq!(zombie.horizontal_collision(game), None);
            assert_eq!(zombie.vertical_collision(game), None);
            assert_eq!(zombie.vertical_collision_below(game), None);
            assert_eq!(zombie.fall_distance(game), None);

            // Client side: server-only reads return `None`.
            game.options.execution_role = ExecutionRole::Client;
            game.options.dedicated = None;
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "CollisionClient").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let local = game.entity(7).unwrap();
            assert_eq!(local.horizontal_collision(game), None);
            assert_eq!(local.vertical_collision(game), None);
            assert_eq!(local.vertical_collision_below(game), None);
            assert_eq!(local.fall_distance(game), None);
        });
    }
}
