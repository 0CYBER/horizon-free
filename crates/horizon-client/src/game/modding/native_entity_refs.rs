//! Entity and level handles for native server mods (docs/modding/src/how-to/native-mods.md,
//! "Entity and level handles", #7387): `entity(id)` turns an event's
//! entity id into an `EntityRef`, and each `native_entity_*` helper reads the
//! entity a handle names. They read where the world is simulated: on a client,
//! with no world open, or for a handle of an earlier open, they return `None`,
//! except the reads marked side `both` (`entity`, `level`, `entity_position`,
//! `entity_rotation`, `entity_velocity`), which on a client answer from its own
//! copy: the local player and the entities the server told it of, in the level
//! it shows. The entities are those of the level in place (the one a hook runs
//! in) and the server's players, whatever their level.
#[path = "native_entity_refs/death_loot.rs"]
mod death_loot;
#[cfg(test)]
#[path = "native_entity_refs/display_query_tests.rs"]
mod display_query_tests;
#[path = "native_entity_refs/dragon_parts_table.rs"]
pub(in crate::game) mod dragon_parts_table;
#[path = "native_entity_refs/dragon_query.rs"]
mod dragon_query;
#[path = "native_entity_refs/roll_loot.rs"]
mod roll_loot;
#[cfg(test)]
#[path = "native_entity_refs/roll_loot_tests.rs"]
mod roll_loot_tests;
#[path = "native_entity_refs/save_lending.rs"]
mod save_lending;
use super::{
    Dim, Game,
    commands::Target,
    entity::{Entity as _, entity_lists_of, for_each_entity},
    transactions::After,
};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_items::items::ItemStack;
use horizon_world::registry::BlockStateId;
use mod_api::{
    BlockFace, BlockShapeKind, BlockUpdateFlags, ClipBlock, ClipFluid, ClipHit, CollisionContext,
    DimensionKey, EntityRayHit, EntityRef, LevelRef, NeighbourUpdate,
};

/// The engine's direction of a mod API block face.
pub(super) fn block_face_direction(face: BlockFace) -> horizon_core::geometry::Direction {
    use horizon_core::geometry::Direction;
    match face {
        BlockFace::Down => Direction::Down,
        BlockFace::Up => Direction::Up,
        BlockFace::North => Direction::North,
        BlockFace::South => Direction::South,
        BlockFace::West => Direction::West,
        BlockFace::East => Direction::East,
        _ => unreachable!("BlockFace: unhandled variant"),
    }
}

/// `ProjectileUtil.getEntityHitResult`'s test on each candidate: its box grown by `margin`
/// and clipped against the segment. Every hit, nearest first; a segment that starts inside a
/// box does not hit it (`AABB.clip`).
fn entity_ray_hits(
    from: [f64; 3],
    to: [f64; 3],
    margin: f64,
    candidates: impl IntoIterator<Item = (EntityRef, [[f64; 3]; 2])>,
) -> Vec<EntityRayHit> {
    let start = Vec3::new(from[0], from[1], from[2]);
    let end = Vec3::new(to[0], to[1], to[2]);
    let mut hits: Vec<EntityRayHit> = candidates
        .into_iter()
        .filter_map(|(entity, [lo, hi])| {
            let grown = Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )
            .inflate(Vec3::new(margin, margin, margin));
            let at = grown.clip(start, end)?;
            let location = [at.x, at.y, at.z];
            let distance = (0..3)
                .map(|i| (location[i] - from[i]).powi(2))
                .sum::<f64>()
                .sqrt();
            Some(EntityRayHit {
                entity,
                location,
                distance,
            })
        })
        .collect();
    hits.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    hits
}

impl Game<'_> {
    /// An entity tracked by the remote client but absent from local entity lists.
    pub(super) fn native_client_tracked(&self, entity: EntityRef) -> Option<(&str, [f64; 3])> {
        let remote = self.remote.as_ref()?;
        if !remote.logged_in || self.native_lifecycle.epoch() != Some(entity.epoch()) {
            return None;
        }
        remote.tracked_entity(super::entity_id_to_wire(entity.id()))
    }

    /// Project the exact hitbox walk, using this client's entity epoch and packet state.
    pub(super) fn native_debug_hitboxes(
        &self,
        alpha: f32,
        hitboxes: &mut Vec<mod_api::DebugEntityHitbox>,
    ) {
        let remote = self.remote.as_ref().filter(|r| r.has_level());
        let epoch = self.native_lifecycle.epoch();
        let kind_name = |id: i32| {
            let remote = remote?;
            if id == remote.entity_id {
                return Some("minecraft:player");
            }
            remote.tracked_entity(id).map(|(kind, _)| kind)
        };
        let visible_entity = |id: i32| Some((EntityRef::new(epoch?, id as u32), kind_name(id)?));
        let handle = |id| visible_entity(id).map(|(entity, _)| entity);
        let type_key = mod_api::__private::resolved_entity_type_key;
        self.for_each_debug_hitbox(alpha, |id, projectile, parent, shape| {
            let id = id as i32;
            let mut hitbox = mod_api::DebugEntityHitbox::from_box(shape.position, shape.bounds);
            if let Some(parent) = parent {
                hitbox.part_of = handle(parent as i32);
                hitbox.entity = hitbox
                    .part_of
                    .map(|parent| EntityRef::new(parent.epoch(), id as u32));
            } else {
                if let Some((entity, kind)) = visible_entity(id) {
                    hitbox.entity = Some(entity);
                    hitbox.kind = type_key(kind);
                }
                hitbox.eye_height = f64::from(shape.eye);
                let [x, y, z] = shape.position;
                hitbox.eye = Some([x, y + hitbox.eye_height, z]);
                hitbox.look = Some(horizon_client::gizmos::view_vector(
                    shape.view.0,
                    shape.view.1,
                ));
                hitbox.living = shape.living;
                hitbox.seat = remote
                    .and_then(|r| {
                        if id == r.entity_id {
                            self.riding
                        } else {
                            r.passenger_vehicles
                                .get(&(id as u32))
                                .map(|seat| seat.vehicle)
                        }
                    })
                    .and_then(|vehicle| {
                        let offset = shape
                            .vehicle_attachment
                            .filter(|&(seated_in, _)| seated_in == vehicle)
                            .map_or(0.0, |(_, offset)| offset);
                        Some((handle(vehicle as i32)?, [x, y + offset, z]))
                    });
                hitbox.projectile = projectile;
                if projectile
                    && let Some((owner, kind)) = remote
                        .and_then(|r| r.tracked_projectile_owner(id))
                        .and_then(visible_entity)
                {
                    hitbox.projectile_owner = Some(owner);
                    hitbox.projectile_owner_kind = type_key(kind);
                }
            }
            hitboxes.push(hitbox);
        });
    }

    /// The tracked display's position at the current interpolation tick.
    fn native_client_display_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        let id = super::entity_id_to_wire(entity.id());
        let display = self.text_displays.get(&id)?;
        self.native_client_tracked(entity)?;
        Some(display.position().to_array())
    }

    /// The live client box of a tracked display, which is held outside the entity lists.
    pub(super) fn native_client_display_bounds(&self, entity: EntityRef) -> Option<Aabb> {
        let [x, y, z] = self.native_client_display_position(entity)?;
        let position = Vec3::new(x, y, z);
        // The dimensions of all three display types are zero unless `entity_size` resized them.
        // Width and height metadata enlarge only the renderer's culling box.
        Some(self.client_copy_box(
            entity.id(),
            position,
            [0.0, 0.0, 0.0],
            Aabb::new(position, position),
        ))
    }

    /// The live client box of any tracked non-mob copy, honouring its `entity_size` answer.
    pub(super) fn native_client_tracked_bounds(&self, entity: EntityRef) -> Option<Aabb> {
        self.native_client_tracked(entity)?;
        self.client_copy_bounds_for_id(entity.id())
    }

    /// The live client eye height of a tracked non-mob copy when its `entity_size` answer holds.
    pub(super) fn native_client_tracked_eye_height(&self, entity: EntityRef) -> Option<f64> {
        self.native_client_tracked(entity)?;
        self.client_copy_eye_height_for_id(entity.id())
    }

    /// What a handle names now, or None for a stale or foreign one.
    pub(super) fn native_entity_target(&self, entity: EntityRef) -> Option<Target> {
        if self.block_entity_tick_items.is_some() {
            return self.scoped_native_entity_target(entity);
        }
        self.unscoped_native_entity_target(entity)
    }
    /// What a handle names on a client: the local player, or an entity the
    /// server told this client of (`ClientLevel.getEntity`, whose entities are
    /// the ones the server tracks to it). None for a stale handle, with no
    /// login, or for an entity the client doesn't have.
    pub(super) fn native_client_entity_target(&self, entity: EntityRef) -> Option<Target> {
        let remote = self.remote.as_ref().filter(|r| r.logged_in)?;
        (self.native_lifecycle.epoch() == Some(entity.epoch())).then_some(())?;
        let id = super::entity_id_to_wire(entity.id());
        if id == remote.entity_id {
            return self.player.as_ref().map(|_| Target::Player);
        }
        // A removed mob is not found: `level_entity` checks the row it locates. It never
        // finds a dragon part, so asking it first changes nothing and costs most ids one lookup.
        if remote.tracked(id).is_some()
            && let Some(target) = self.level_entity(id)
        {
            return Some(target);
        }
        // The server tracks the dragon alone; its parts are the client's own copies of it.
        self.level_dragon_part(entity.id())
    }
    /// What a handle names for a read that works on both sides: the server's
    /// entity (`native_entity_target`) or, on a client, its own copy of it.
    pub(super) fn native_entity_read_target(&self, entity: EntityRef) -> Option<Target> {
        if self.is_logical_server() {
            self.native_entity_target(entity)
        } else {
            self.native_client_entity_target(entity)
        }
    }
    /// The entity `id` (the id events carry) as a handle for the `entity_*`
    /// methods: None with no world open, or for no such entity in the level
    /// in place or among the server's players. On a client (API
    /// @API:client_entity_refs@), any entity the server shows this window,
    /// this window's own player included. API 373.
    pub(super) fn entity(&self, id: u32) -> Option<EntityRef> {
        let entity = EntityRef::new(self.native_lifecycle.epoch()?, id);
        if self.constructing_kind(entity).is_some() {
            return Some(entity);
        }
        (self.native_entity_read_target(entity).is_some()
            || self.native_client_tracked(entity).is_some())
        .then_some(entity)
    }
    fn entity_by_uuid_in_dimension(
        &self,
        epoch: mod_api::WorldEpoch,
        dimension: DimensionKey,
        uuid: mod_api::EntityUuid,
    ) -> Option<EntityRef> {
        let uuid = horizon_client::lan::playerdata::uuid_ints(uuid.0);
        let mut after = None;
        loop {
            let id = self
                .resident_entities
                .table
                .borrow_mut()
                .level_uuid_candidate(dimension, uuid, after)?;
            let entity = EntityRef::new(epoch, id.get());
            if self
                .native_entity_target(entity)
                .is_some_and(|target| self.resident_source_target_visible(dimension, target))
            {
                return Some(entity);
            }
            // A queued departure can overlap a replacement with the same UUID.
            after = Some(id);
        }
    }
    pub(super) fn entity_by_uuid(&self, uuid: mod_api::EntityUuid) -> Option<EntityRef> {
        if !self.is_logical_server() {
            return None;
        }
        let epoch = self.native_lifecycle.epoch()?;
        self.entity_by_uuid_in_dimension(epoch, self.dim.key(), uuid)
    }
    pub(super) fn level_entity_by_uuid(
        &self,
        level: LevelRef,
        uuid: mod_api::EntityUuid,
    ) -> Option<EntityRef> {
        if !self.is_logical_server()
            || !self.level_handle_current(level)
            || level.dimension() != self.dim.key()
        {
            return None;
        }
        self.entity_by_uuid_in_dimension(level.epoch(), level.dimension(), uuid)
    }
    /// Whether the entity is made of parts that are entities of their own
    /// (`Entity.isMultipartEntity`): the dragon, not one of its parts.
    pub(super) fn entity_is_multipart(&self, entity: EntityRef) -> Option<bool> {
        Some(matches!(
            self.native_entity_read_target(entity)?,
            Target::Dragon(_)
        ))
    }
    /// The entities a multipart entity is made of (`Entity.getParts`), in
    /// `getSubEntities` order, each resolved as any handle is (`entity`): the dragon's
    /// parts have the eight ids after its own. Empty for any other entity.
    pub(super) fn entity_parts(&self, entity: EntityRef) -> Option<Vec<EntityRef>> {
        let Target::Dragon(id) = self.native_entity_read_target(entity)? else {
            return Some(Vec::new());
        };
        (1..=8)
            .map(|offset| self.entity(id.checked_add(offset)?))
            .collect()
    }
    /// The item stack middle-clicking the entity produces (`Entity.getPickResult`),
    /// on either side, without range checks. None for players, kinds without a pick
    /// result, or a stale handle.
    pub(super) fn entity_pick_result(
        &self,
        entity: EntityRef,
    ) -> Option<horizon_client::items::ItemStack> {
        let id = match self.native_entity_read_target(entity)? {
            Target::Player | Target::Guest(_) => return None,
            _ => i32::try_from(entity.id()).ok()?,
        };
        self.pick_result_of(id)
    }
    /// The level `dimension` (`minecraft:the_nether`) as a handle: on a client,
    /// the level it shows, whatever the server calls it, or one the server opened
    /// for viewing (`client_level_key`). None with no world open, or for a
    /// dimension the server hasn't loaded. API 373.
    pub(super) fn level(&self, dimension: &str) -> Option<LevelRef> {
        let epoch = self.native_lifecycle.epoch()?;
        if !self.is_logical_server() {
            return Some(LevelRef::new(epoch, self.client_level_key(dimension)?));
        }
        let dim = std::iter::once(self.dim)
            .chain(self.levels.parked_dims())
            .find(|d| d.id() == dimension)?;
        Some(self.level_ref(epoch, dim.key()))
    }
    /// The client level in place as a handle: the level this window shows and
    /// ticks. None before login, while reconfiguring, or with no world open.
    pub(super) fn native_client_level(&self) -> Option<LevelRef> {
        let epoch = self.native_lifecycle.epoch()?;
        let remote = self.remote.as_ref().filter(|r| r.has_level())?;
        Some(LevelRef::new(epoch, remote.level_key))
    }
    /// The name of a dimension's key.
    pub(in crate::game) fn dimension_key_id(&self, key: DimensionKey) -> Option<String> {
        mod_api::__private::dimension_id(key).map(str::to_owned)
    }
    /// The key of the level in place: on a client the level it shows, which
    /// `Dim` may have no name for.
    pub(super) fn native_level_key(&self) -> DimensionKey {
        self.remote
            .as_ref()
            .map_or_else(|| self.dim.key(), |r| r.level_key)
    }
    /// Loaded server levels, in vanilla dimension order. Empty without a server world.
    pub(super) fn native_list_levels(&self) -> Vec<LevelRef> {
        if !self.is_logical_server() || self.native_lifecycle.epoch().is_none() {
            return Vec::new();
        }
        self.loaded_dims()
            .into_iter()
            .filter_map(|dim| self.level(dim.id()))
            .collect()
    }
    /// All lookup members of the active server level, without spatial filtering.
    /// Parts are not lookup members. Refuses remote, stale and parked levels.
    pub(super) fn level_all_entities(&self, level: LevelRef) -> Option<Vec<EntityRef>> {
        if self.block_entity_tick_items.is_some() {
            return self.scoped_level_all_entities(level);
        }
        self.unscoped_level_all_entities(level)
    }
    /// Entities whose bounding boxes intersect this box (`Level.getEntities`).
    /// Face-only contact does not intersect; spectator players are excluded.
    /// Returns None for a stale handle or a parked level: its entity handles
    /// cannot resolve until the level is in place, and for a bound that is not
    /// finite (NaN or infinite). A minimum above its maximum is the same box
    /// with the two swapped, as vanilla's `AABB`. On a client, see
    /// `client_entities_in`. The walk
    /// is in entity-list order followed by players; each overlap requires a
    /// handle lookup, so cost grows with the box's contents. Tridents cannot
    /// yet resolve; item frames and paintings follow the listed entities, then
    /// displays, the dragon, players, and the dragon's parts (`Level.getEntities`).
    /// During `hears_projectile_impacts`, the projectile list is taken out of
    /// the game and is not visible; it is restored for `projectile_impact`.
    pub(super) fn level_entities_in(
        &self,
        level: LevelRef,
        min: [f64; 3],
        max: [f64; 3],
    ) -> Option<Vec<EntityRef>> {
        if !self.level_handle_current(level) || !min.iter().chain(&max).all(|v| v.is_finite()) {
            return None;
        }
        let bounds = Aabb::new(
            Vec3::new(min[0], min[1], min[2]),
            Vec3::new(max[0], max[1], max[2]),
        );
        if !self.is_logical_server() {
            return self.client_entities_in(level, bounds);
        }
        if level.dimension() != self.dim.key() {
            return None;
        }
        let mut ids = self.listed_entities_in(bounds);
        self.append_hanging_query_ids(bounds, &mut ids);
        ids.extend(self.others.iter().filter_map(|entity| {
            (entity.id != 0 && bounds.intersects(entity.display_bounds()?)).then_some(entity.id)
        }));
        self.append_dragon_query_ids(bounds, false, &mut ids);
        ids.extend(
            self.fishing_hooks_here()
                .filter(|(hook, _)| bounds.intersects(hook.bounds()))
                .map(|(hook, _)| hook.id()),
        );
        for guest in self.lan.iter().flat_map(|h| &h.hub.guests) {
            if !guest.participates_in_player_simulation()
                || !guest.placed
                || guest.dimension != level.dimension_id()
            {
                continue;
            }
            let body = if self.lan_acting == Some(guest.conn)
                && let Some(player) = &self.player
            {
                if self.mode_id() == 3 {
                    continue;
                }
                player.bounds()
            } else {
                if guest.game_mode == 3 {
                    continue;
                }
                guest.bounds()
            };
            if bounds.intersects(body) {
                ids.push(super::wire_entity_id_to_u32(guest.entity_id));
            }
        }
        self.append_dragon_query_ids(bounds, true, &mut ids);
        Some(
            ids.into_iter()
                .map(|id| EntityRef::new(level.epoch(), id))
                .filter(|handle| self.native_entity_target(*handle).is_some())
                .collect(),
        )
    }
    /// The entity lists' entities whose boxes meet `bounds`, in list order.
    fn listed_entities_in(&self, bounds: Aabb) -> Vec<u32> {
        macro_rules! scan {
            ($lists:expr, $ids:expr) => {
                for_each_entity!($lists, entity => {
                    // The join flush assigns zero IDs later; a handle could alias another entity.
                    if entity.id() != 0 && !entity.is_removed() && bounds.intersects(entity.bounds()) {
                        $ids.push(entity.id());
                    }
                });
            };
        }
        let all = entity_lists_of!(self);
        // The primed TNT and the dropped items, which can number in the tens of thousands, come from their lists'
        // cell grids: only those whose position is within reach of the box are looked at, each checked as the
        // walk checks it, and they stand in the list order between the lists before and after theirs
        let grid = |lo: Vec3, hi: Vec3| {
            let (lo, hi) = ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
            Some((
                self.dropped.grid_indices(
                    lo,
                    hi,
                    horizon_client::entities::ItemEntity::WIDTH + 0.02,
                )?,
                self.tnts
                    .grid_indices(lo, hi, horizon_gameplay::tnt::PrimedTnt::SIZE + 0.02)?,
            ))
        };
        let candidates = grid(bounds.min_position(), bounds.max_position());
        let mut ids = Vec::new();
        let Some((items, tnts)) = candidates else {
            scan!(all, ids);
            return ids;
        };
        // Mobs before the items; boats, carts and armor stands between the items and the TNT; falling blocks,
        // orbs, projectiles, rockets, tridents and general rows after the TNT.
        let (mut head, mut middle, mut tail) = (all, all, all);
        head.dropped = &[];
        head.boats = &[];
        head.carts = &[];
        head.armor_stands = &[];
        head.tnts = &[];
        head.falling = &[];
        head.orbs = &[];
        head.projectiles = &[];
        head.rockets = &[];
        head.tridents = &[];
        head.general = &[];
        middle.mobs = &[];
        middle.dropped = &[];
        middle.tnts = &[];
        middle.falling = &[];
        middle.orbs = &[];
        middle.projectiles = &[];
        middle.rockets = &[];
        middle.tridents = &[];
        middle.general = &[];
        tail.mobs = &[];
        tail.dropped = &[];
        tail.boats = &[];
        tail.carts = &[];
        tail.armor_stands = &[];
        tail.tnts = &[];
        scan!(head, ids);
        for i in items {
            let entity = &self.dropped[i];
            if entity.id() != 0 && !entity.is_removed() && bounds.intersects(entity.bounds()) {
                ids.push(entity.id());
            }
        }
        scan!(middle, ids);
        for i in tnts {
            let entity = &self.tnts[i];
            if entity.id() != 0 && !entity.is_removed() && bounds.intersects(entity.bounds()) {
                ids.push(entity.id());
            }
        }
        scan!(tail, ids);
        ids
    }
    /// `ClientLevel.getEntities` for `level_entities_in`: tracked entities,
    /// item frames and paintings, displays by id, the dragon, local player
    /// (unless spectating), and dragon parts. None before login or wrong level.
    fn client_entities_in(&self, level: LevelRef, bounds: Aabb) -> Option<Vec<EntityRef>> {
        let remote = self.remote.as_ref().filter(|r| r.logged_in)?;
        if level.dimension() != self.native_level_key() {
            return None;
        }
        let mut ids = if remote.entities.values().any(|t| t.size_answer.is_some()) {
            let all = entity_lists_of!(self);
            let mut ids = Vec::new();
            for_each_entity!(all, entity => {
                if entity.id() != 0 && !entity.is_removed() {
                    let entity_bounds = self
                        .client_copy_bounds_for_id(entity.id())
                        .unwrap_or_else(|| entity.bounds());
                    if bounds.intersects(entity_bounds) {
                        ids.push(entity.id());
                    }
                }
            });
            ids
        } else {
            self.listed_entities_in(bounds)
        };
        self.append_hanging_query_ids(bounds, &mut ids);
        let first_display = ids.len();
        ids.extend(self.text_displays.keys().filter_map(|&id| {
            if id == 0 {
                return None;
            }
            let id = super::wire_entity_id_to_u32(id);
            let handle = EntityRef::new(level.epoch(), id);
            bounds
                .intersects(self.native_client_display_bounds(handle)?)
                .then_some(id)
        }));
        ids[first_display..].sort_unstable();
        self.append_dragon_query_ids(bounds, false, &mut ids);
        if self.mode_id() != 3
            && let Some(player) = &self.player
            && bounds.intersects(player.bounds())
        {
            ids.push(super::wire_entity_id_to_u32(remote.entity_id));
        }
        self.append_dragon_query_ids(bounds, true, &mut ids);
        Some(
            ids.into_iter()
                .map(|id| EntityRef::new(level.epoch(), id))
                .filter(|handle| {
                    self.native_entity_read_target(*handle).is_some()
                        || self.native_client_display_position(*handle).is_some()
                })
                .collect(),
        )
    }
    /// Every entity the segment `from`..`to` passes through, nearest first, each box grown by
    /// `margin` (`ProjectileUtil.getEntityHitResult`'s test, without its filter: the caller
    /// takes the first hit it accepts). `exclude` is skipped. None for a bad margin or point,
    /// and where `level_entities_in` is None.
    pub(super) fn level_ray_trace_entities(
        &self,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        margin: f64,
        exclude: Option<EntityRef>,
    ) -> Option<Vec<EntityRayHit>> {
        if !(margin.is_finite() && margin >= 0.0 && from.iter().chain(&to).all(|v| v.is_finite())) {
            return None;
        }
        // Every box the grown test can hit meets the segment's own box grown the same way.
        let min = std::array::from_fn(|i| from[i].min(to[i]) - margin);
        let max = std::array::from_fn(|i| from[i].max(to[i]) + margin);
        let candidates = self.level_entities_in(level, min, max)?;
        Some(entity_ray_hits(
            from,
            to,
            margin,
            candidates
                .into_iter()
                .filter(|entity| Some(*entity) != exclude)
                .filter_map(|entity| Some((entity, self.entity_bounding_box(entity)?))),
        ))
    }
}

include!("native_entity_refs/level_block_ops.rs");
include!("native_entity_refs/tick_item_read.rs");
include!("native_entity_refs/tick_item_selector.rs");

#[cfg(test)]
mod ray_tests {
    use super::*;

    fn entity(id: u32) -> EntityRef {
        EntityRef::new(mod_api::WorldEpoch::new(1), id)
    }

    /// A unit box with its lowest corner at `x` on the x axis, around the ray along x.
    fn at(x: f64) -> [[f64; 3]; 2] {
        [[x, -0.5, -0.5], [x + 1.0, 0.5, 0.5]]
    }

    #[test]
    fn hits_come_nearest_first_where_the_ray_enters_each_box() {
        let hits = entity_ray_hits(
            [0.0; 3],
            [10.0, 0.0, 0.0],
            0.0,
            [
                (entity(1), at(6.0)),
                (entity(2), at(2.0)),
                (entity(3), at(20.0)),
            ],
        );
        let order: Vec<_> = hits.iter().map(|h| h.entity).collect();
        assert_eq!(
            order,
            [entity(2), entity(1)],
            "the box past the segment's end is not hit"
        );
        for (hit, x) in hits.iter().zip([2.0, 6.0]) {
            assert!((hit.location[0] - x).abs() < 1e-9 && hit.location[1] == 0.0);
            assert!((hit.distance - x).abs() < 1e-9);
        }
    }

    #[test]
    fn the_margin_grows_every_box_and_a_start_inside_one_misses_it() {
        // 0.3 above the ray: missed without a margin, hit with one.
        let above = [[3.0, 0.8, -0.5], [4.0, 1.8, 0.5]];
        let to = [10.0, 0.0, 0.0];
        assert!(entity_ray_hits([0.0; 3], to, 0.0, [(entity(1), above)]).is_empty());
        let grown = entity_ray_hits([0.0; 3], to, 1.0, [(entity(1), above)]);
        assert_eq!(grown.len(), 1);
        assert!(
            (grown[0].location[0] - 2.0).abs() < 1e-9,
            "entered at the grown box's face"
        );
        // `AABB.clip` from inside finds no entry, as for a projectile still in its shooter.
        assert!(entity_ray_hits([0.5, 0.0, 0.0], to, 0.0, [(entity(1), at(0.0))]).is_empty());
    }
}

#[cfg(test)]
#[path = "native_entity_refs/tests.rs"]
pub(super) mod tests;

#[cfg(test)]
#[path = "native_entity_refs/restitution_replay_tests.rs"]
mod restitution_replay_tests;

#[cfg(test)]
#[path = "native_entity_refs/sculk_teleport_tests.rs"]
mod sculk_teleport_tests;

/// `BlockState.isFaceSturdy(level, pos, face, support)` of `state` at `pos` in `world`: the
/// exported support cache, or the dynamic shape (with the block entity) where the cache cannot
/// answer. None for an unsupported state or a shape query error.
pub(in crate::game) fn face_sturdy_in(
    world: &horizon_client::world::World,
    behaviours: &horizon_world::level::Behaviours,
    collision: &horizon_world::block_collision::BlockCollisionRegistry,
    state: BlockStateId,
    pos: [i32; 3],
    face: BlockFace,
    support: mod_api::SupportType,
) -> Option<bool> {
    let direction = block_face_direction(face);
    let b = behaviours;
    if !b.has_cached_support(state) {
        use horizon_client::collisions::SceneCollisions;
        use horizon_world::{block_support::SupportType, dynamic_support::DynamicSupport};
        let binding = collision;
        let dynamic = DynamicSupport::of(binding.registry(), state).ok()??;
        let mut scene = SceneCollisions {
            world,
            binding,
            subject: None,
        };
        let support = match support {
            mod_api::SupportType::Full => SupportType::Full,
            mod_api::SupportType::Center => SupportType::Center,
            mod_api::SupportType::Rigid => SupportType::Rigid,
            _ => unreachable!("mod_api::SupportType: unhandled variant"),
        };
        return dynamic
            .is_face_sturdy(&mut scene, pos, direction, support)
            .ok();
    }
    Some(match support {
        mod_api::SupportType::Full => b.is_face_sturdy(state, direction),
        mod_api::SupportType::Center => b.is_face_sturdy_center(state, direction),
        mod_api::SupportType::Rigid => b.is_face_sturdy_rigid(state, direction),
        _ => unreachable!("mod_api::SupportType: unhandled variant"),
    })
}
