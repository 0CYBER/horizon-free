//! `entity_size` (`EntityEvent.Size`): vanilla's `Entity.refreshDimensions` lets a listener
//! change the size it just computed, whenever the pose changes and from the constructor.
//! Horizon computes an entity's size from its state (`Mob::dims`, per-family `dims`) and keeps
//! a player's in its body (`PlayerMotion::refresh_dimensions`), so the hook is asked here
//! instead: a pass tells it each entity whose pose or vanilla size changed since it was last
//! asked (or that was never asked, the constructor's call), and keeps the answer on the entity
//! (`pose::SizeAnswer`) for as long as that pose and vanilla size hold. On the server, mobs and
//! armor stands are asked before and after their ticks (and a mob in its own tick, where
//! `Mob::refresh_dimensions_after` runs), the other simulated entity families
//! before theirs, a guest's body once per server tick, and on a client its own body after its
//! tick and tracked client copies at vanilla's refresh moments (construction before
//! `entity_constructing`, synced data updates, and client ticks). A mod that changes the size
//! another way calls `EntityRef::refresh_dimensions` (`entity_refresh_dimensions`), which asks
//! again at once, as vanilla's `Entity.refreshDimensions` does.

use super::Game;
use super::commands::Target;
use horizon_client::entities::ArmorStand;
use horizon_client::motion::PlayerMotion;
use horizon_client::pose::{Dimensions, SizeAnswer};
use horizon_client::projectiles::{Projectile, ProjectileKind};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::entity_data::Value;
use mod_api::{EntityRef, Pose};

/// Bound checked before an entity_size answer is stored on either copy.
pub(super) const MAX_SIZE: f32 = 32.0;

/// `EntityDimensions.makeBoundingBox(Vec3)`: centred horizontally on `position`,
/// rising `height` from `position.y`.
pub(in crate::game) fn make_bounding_box(position: Vec3, width: f32, height: f32) -> Aabb {
    let half = f64::from(width) / 2.0;
    Aabb::new(
        Vec3::new(position.x - half, position.y, position.z - half),
        Vec3::new(
            position.x + half,
            position.y + f64::from(height),
            position.z + half,
        ),
    )
}

/// Vanilla `[width, height, eye_height]` of an armor stand in `pose`:
/// `LivingEntity.SLEEPING_DIMENSIONS`, `ArmorStand.MARKER_DIMENSIONS`,
/// `ArmorStand.BABY_DIMENSIONS`, or the adult type dimensions scaled by `minecraft:scale`.
pub(in crate::game) fn armor_stand_vanilla_dims(a: &ArmorStand, pose: Pose) -> [f32; 3] {
    if pose == Pose::Sleeping {
        return [0.2, 0.2, 0.2];
    }
    if a.marker {
        return [0.0, 0.0, 0.0];
    }
    if a.small {
        [0.25 * a.scale, 0.9875 * a.scale, 0.9875 * a.scale]
    } else {
        [0.5 * a.scale, 1.975 * a.scale, 1.7775 * a.scale]
    }
}

/// Vanilla `[width, height, eye_height]` of a `minecraft:interaction` entity.
pub(in crate::game) fn interaction_vanilla_dims(width: f32, height: f32) -> [f32; 3] {
    let w = width.max(0.0);
    let h = height.max(0.0);
    [w, h, h * 0.85]
}

/// Vanilla `[width, height, eye_height]` of a `minecraft:area_effect_cloud` entity.
pub(in crate::game) fn cloud_vanilla_dims(radius: f32) -> [f32; 3] {
    [radius.max(0.0) * 2.0, 0.5, 0.425]
}

/// Retain the projectile's own anchor (`AbstractWindCharge.makeBoundingBox` lowers it).
fn projectile_box(p: &Projectile, answer: Option<[f32; 3]>) -> Aabb {
    let bounds = p.bounds();
    let Some([width, height, _]) = answer else {
        return bounds;
    };
    let mut origin = p.position;
    origin.y = bounds.min_position().y;
    make_bounding_box(origin, width, height)
}

/// Vanilla `[width, height, eye_height]` of a simulated projectile kind.
pub(in crate::game) fn projectile_vanilla_dims(kind: &ProjectileKind) -> [f32; 3] {
    match kind {
        ProjectileKind::Arrow { .. } | ProjectileKind::Trident { .. } => [0.5, 0.5, 0.13],
        ProjectileKind::Snowball
        | ProjectileKind::IceBall
        | ProjectileKind::Egg
        | ProjectileKind::EnderPearl
        | ProjectileKind::LlamaSpit
        | ProjectileKind::Potion { .. }
        | ProjectileKind::ExperienceBottle
        | ProjectileKind::Thrown(_) => [0.25, 0.25, 0.2125],
        ProjectileKind::SmallFireball
        | ProjectileKind::ShulkerBullet { .. }
        | ProjectileKind::WitherSkull { .. } => [0.3125, 0.3125, 0.265_625],
        ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge => [0.3125, 0.3125, 0.0],
        ProjectileKind::LargeFireball { .. } | ProjectileKind::DragonFireball => [1.0, 1.0, 0.85],
    }
}

impl Game<'_> {
    /// The answer `entity_size` gives for an entity whose vanilla size in `pose` is `vanilla`,
    /// asked now. `previous` is the answer it had (its size is the `old_size` the hook sees).
    /// `None`: no world is open.
    fn entity_size_answer(
        &self,
        id: u32,
        pose: Pose,
        vanilla: [f32; 3],
        previous: Option<SizeAnswer>,
    ) -> Option<SizeAnswer> {
        self.entity_size_answer_from(id, pose, vanilla, previous, |entity, old, size| {
            self.native_entity_size(entity, pose, old, size);
        })
    }

    /// [`Self::entity_size_answer`] with the listeners told by `tell`, which is given the entity,
    /// its old size and the size to change.
    pub(super) fn entity_size_answer_from(
        &self,
        id: u32,
        pose: Pose,
        vanilla: [f32; 3],
        previous: Option<SizeAnswer>,
        tell: impl FnOnce(EntityRef, [f32; 3], &mut [f32; 3]),
    ) -> Option<SizeAnswer> {
        let entity = EntityRef::new(self.native_lifecycle.epoch()?, id);
        // `getOldSize`: the size it had (the last answer's, or vanilla's on the first ask).
        let old = previous.map_or(vanilla, |answer| answer.effective());
        let mut size = vanilla;
        tell(entity, old, &mut size);
        // Bound mod answers once, before collision/pathfinding consume them. 32 blocks
        // exceeds even the dragon's natural width (16), while capping a path node's
        // bounding-box scan at 33^3 cells and keeping integer extents representable.
        // Invalid answers retain vanilla size, just like non-finite answers.
        let usable = size
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0 && *v <= MAX_SIZE);
        Some(SizeAnswer {
            pose,
            vanilla,
            size: (usable && size != vanilla).then_some(size),
        })
    }

    /// Ask `entity_size` for an entity whose vanilla size in `pose` is `vanilla`, unless
    /// `previous` was already asked for both. `None`: nothing to ask, keep `previous`.
    fn ask_entity_size(
        &self,
        id: u32,
        pose: Pose,
        vanilla: [f32; 3],
        previous: Option<SizeAnswer>,
    ) -> Option<SizeAnswer> {
        if previous.is_some_and(|answer| answer.asked(pose, vanilla)) {
            return None;
        }
        self.entity_size_answer(id, pose, vanilla, previous)
    }

    /// The server's mobs whose pose or size changed since they were last asked.
    pub(super) fn native_mob_sizes(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        for i in 0..self.mobs.len() {
            self.ask_mob_size(i);
        }
    }

    fn ask_mob_size(&mut self, i: usize) {
        let m = &self.mobs[i];
        let (id, pose, vanilla, previous) = (m.id, m.pose(), m.vanilla_dims(), m.size_answer);
        if let Some(answer) = self.ask_entity_size(id, pose, vanilla, previous)
            && let Some(m) = self.mobs.get_mut(i)
            && m.id == id
        {
            m.size_answer = Some(answer);
        }
    }

    /// `Entity.refreshDimensions` for the mob at `i`, whose vanilla size has just changed: the
    /// `entity_size` hook answers for the new size, and a mob left bigger than `old_w` by `old_h`
    /// is fudged.
    pub(in crate::game) fn mob_size_changed(&mut self, i: usize, old_w: f64, old_h: f64) {
        if mod_api::__private::listened(mod_api::HookId::EntitySize) {
            self.ask_mob_size(i);
        }
        self.fudge_grown_mob(i, old_w, old_h);
    }

    /// Ask `entity_size` for every server entity in a `JoinList` whose standing vanilla size
    /// changed since it was last asked.
    fn ask_list_sizes<T>(
        &mut self,
        list: impl Fn(&Self) -> &[T],
        read: impl Fn(&T) -> (u32, [f32; 3], Option<SizeAnswer>),
        write: impl Fn(&mut Self, usize, SizeAnswer),
    ) {
        if !self.is_logical_server() || !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        let len = list(self).len();
        for i in 0..len {
            let (id, vanilla, previous) = read(&list(self)[i]);
            if id == 0 {
                continue;
            }
            if let Some(answer) = self.ask_entity_size(id, Pose::Standing, vanilla, previous)
                && list(self).get(i).is_some_and(|e| read(e).0 == id)
            {
                write(self, i, answer);
            }
        }
    }

    pub(super) fn native_item_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.dropped,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.dropped.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_orb_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.orbs,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.orbs.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_boat_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.boats,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.boats.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_cart_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.carts,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.carts.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_projectile_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.creatures.projectiles,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| {
                g.creatures
                    .projectiles
                    .update(i, |e| e.size_answer = Some(answer))
            },
        );
    }

    pub(super) fn native_armor_stand_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.armor_stands,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| {
                g.armor_stands.update(i, |e| {
                    e.size_answer = Some(answer);
                    // A new box can reach fluid without changing the section stamp.
                    e.rest = None;
                })
            },
        );
    }

    pub(super) fn native_tnt_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.tnts,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.tnts.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_falling_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.falling,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.falling.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    /// Experience orbs, primed TNT and falling blocks, before `run_ordered_ticks`.
    pub(super) fn native_ordered_entity_sizes(&mut self) {
        if !self.is_logical_server() || !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        self.native_orb_sizes();
        self.native_tnt_sizes();
        self.native_falling_sizes();
    }

    pub(super) fn native_rocket_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.rockets,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.rockets.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_trident_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.tridents,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.tridents.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_painting_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.paintings,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.paintings.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_item_frame_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.item_frames,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.item_frames.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_cushion_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.cushions,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.cushions.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    /// A body's pose or size changed since it was last asked: ask, and size it by the answer.
    fn ask_body_size(
        &self,
        id: u32,
        body: &horizon_client::motion::PlayerMotion,
    ) -> Option<SizeAnswer> {
        let vanilla = body.pose.dimensions(body.scale).to_array();
        self.ask_entity_size(id, body.pose.into(), vanilla, body.size_answer)
    }

    fn apply_body_size(body: &mut PlayerMotion, answer: SizeAnswer) {
        body.size_answer = Some(answer);
        body.dimensions = Dimensions::from_array(answer.effective());
    }

    /// `Entity.refreshDimensions` for a mod (`EntityRef::refresh_dimensions`): asks
    /// `entity_size` again even though the pose and vanilla size did not change (a form change
    /// may have changed the answer the cache holds), then applies it as vanilla does. A mob
    /// whose box grew is moved to a free spot (`fudgePositionAfterSizeChange`); a player only
    /// re-centres its box (`reapplyPosition`), which its derived box already does, so it keeps
    /// its feet. False for another kind, a stale handle, or on a client.
    pub(super) fn entity_refresh_dimensions(&mut self, entity: EntityRef) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        let id = entity.id();
        match target {
            Target::Mob(_) => self.refresh_mob_dimensions(id),
            Target::Player | Target::Guest(_) => self.refresh_player_dimensions(id, target),
            _ => false,
        }
    }

    /// `refreshDimensions` for a mob: the new answer sizes its box, and a grown one is fudged.
    fn refresh_mob_dimensions(&mut self, id: u32) -> bool {
        let Some(i) = self.mobs.iter().position(|m| m.id == id) else {
            return false;
        };
        let (pose, vanilla, previous) = (
            self.mobs[i].pose(),
            self.mobs[i].vanilla_dims(),
            self.mobs[i].size_answer,
        );
        let (old_w, old_h, _) = self.mobs[i].dims();
        let Some(answer) = self.entity_size_answer(id, pose, vanilla, previous) else {
            return false;
        };
        let Some(m) = self.mobs.get_mut(i).filter(|m| m.id == id) else {
            return false;
        };
        m.size_answer = Some(answer);
        let (new_w, new_h, _) = m.dims();
        if new_w > old_w || new_h > old_h {
            self.fudge_grown_mob(i, old_w, old_h);
        }
        true
    }

    /// Vanilla's `fudgePositionAfterSizeChange` for the mob at `i`, which just grew from
    /// `old_w` by `old_h`. `mob_world_base` borrows the game, so the list is set aside for the
    /// move; it keeps its identity (a `JoinList` moved out and back).
    fn fudge_grown_mob(&mut self, i: usize, old_w: f64, old_h: f64) {
        let id = self.mobs[i].id;
        let from = self.mobs[i].position;
        let mut mobs = std::mem::take(&mut self.mobs);
        let to = {
            let world = self.mob_world_base(&[]);
            mobs[i].refresh_dimensions_after(&world, old_w, old_h);
            mobs[i].position
        };
        self.mobs = mobs;
        if to != from {
            self.entity_section_moved(id, Some([from.x, from.y, from.z]), [to.x, to.y, to.z]);
        }
    }

    /// `refreshDimensions` for the host's own player or a guest: the body's new answer sizes
    /// it. A player is never fudged (vanilla's `refreshDimensions` excludes `Player`), and
    /// its box is derived from the position, so it keeps its feet.
    fn refresh_player_dimensions(&mut self, id: u32, target: Target) -> bool {
        if target == Target::Player {
            let Some(answer) = self
                .player
                .as_ref()
                .and_then(|body| self.refresh_body_size(id, body))
            else {
                return false;
            };
            if let Some(body) = self.player.as_mut() {
                Self::apply_body_size(body, answer);
                return true;
            }
            return false;
        }
        let Target::Guest(conn) = target else {
            return false;
        };
        let answer = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .and_then(|guest| guest.motion.as_deref())
            .and_then(|body| self.refresh_body_size(id, body));
        let Some(answer) = answer else {
            return false;
        };
        let Some(body) = self
            .lan
            .as_mut()
            .and_then(|host| host.hub.guests.motion_mut(conn))
        else {
            return false;
        };
        Self::apply_body_size(body, answer);
        true
    }

    /// The answer `entity_size` gives for a body, asked now (see [`Self::entity_size_answer`]).
    fn refresh_body_size(&self, id: u32, body: &PlayerMotion) -> Option<SizeAnswer> {
        let vanilla = body.pose.dimensions(body.scale).to_array();
        self.entity_size_answer(id, body.pose.into(), vanilla, body.size_answer)
    }

    /// The client's own body, after its tick (`LocalPlayer.tick` set its pose).
    pub(super) fn native_local_player_size(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        let Some(id) = self.remote.as_ref().map(|remote| remote.entity_id as u32) else {
            return;
        };
        let Some(answer) = self
            .player
            .as_ref()
            .and_then(|body| self.ask_body_size(id, body))
        else {
            return;
        };
        if let Some(body) = self.player.as_mut() {
            Self::apply_body_size(body, answer);
        }
    }

    /// Each guest's body on the server, once a tick.
    pub(super) fn native_guest_sizes(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let asked: Vec<(u32, SizeAnswer)> = host
            .hub
            .guests
            .as_slice()
            .iter()
            .filter_map(|guest| {
                let body = guest.motion.as_deref()?;
                Some((
                    guest.conn,
                    self.ask_body_size(guest.entity_id as u32, body)?,
                ))
            })
            .collect();
        for (conn, answer) in asked {
            if let Some(body) = self
                .lan
                .as_mut()
                .and_then(|host| host.hub.guests.motion_mut(conn))
            {
                Self::apply_body_size(body, answer);
            }
        }
    }

    /// Standing vanilla dimensions `[width, height, eye_height]` of `kind` from
    /// `entity-types.json` (falling back to loaded mob types or avatar dimensions).
    pub(super) fn client_type_vanilla_dims(&self, kind: &str) -> Option<[f32; 3]> {
        if let Some(dims) =
            super::entity_type_rows::entity_type_rows(&self.options.resources).dimensions(kind)
        {
            return Some(dims);
        }
        if kind == "minecraft:player" {
            return Some(Dimensions::avatar(Pose::Standing, 1.0).to_array());
        }
        self.res
            .mob_types()
            .get(kind)
            .map(|t| [t.width as f32, t.height as f32, t.eye_height as f32])
    }

    /// Live vanilla dimensions of a non-mob tracked client copy in `pose`.
    fn client_non_mob_vanilla_dims(&self, id: u32, kind: &str, pose: Pose) -> Option<[f32; 3]> {
        if let Some(a) = self.armor_stands.iter().find(|a| a.id == id) {
            return Some(armor_stand_vanilla_dims(a, pose));
        }
        if let Some(i) = self.interactions.get(&(id as i32)) {
            return Some(interaction_vanilla_dims(i.width, i.height));
        }
        if let Some(c) = self.potions.clouds.iter().find(|c| c.id == id) {
            return Some(cloud_vanilla_dims(c.radius));
        }
        self.client_type_vanilla_dims(kind)
    }

    /// `Entity` constructor's `EntityEvent.Size` before `entity_constructing` on a client
    /// copy (`AddEntity`): asks with `Pose::Standing` and the type's default dimensions.
    pub(in crate::game) fn native_client_entity_constructing_size(
        &self,
        id: i32,
        kind: &str,
    ) -> Option<SizeAnswer> {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return None;
        }
        let id = u32::try_from(id).ok()?;
        let vanilla = self.client_type_vanilla_dims(kind)?;
        self.ask_entity_size(id, Pose::Standing, vanilla, None)
    }

    /// Keeps the constructor's `entity_size` answer on the newly spawned client copy.
    pub(in crate::game) fn store_client_entity_size(
        &mut self,
        id: i32,
        answer: Option<SizeAnswer>,
    ) {
        let Some(answer) = answer else {
            return;
        };
        if let Some(m) = self.mob_index.get_mut(&mut self.mobs, id as u32) {
            m.size_answer = Some(answer);
        } else if let Some(t) = self.remote.as_mut().and_then(|r| r.entities.get_mut(&id)) {
            t.size_answer = Some(answer);
        }
    }

    /// `Entity.onSyncedDataUpdated`: updates a tracked non-mob copy's synched pose and asks
    /// `entity_size` for any tracked client copy (other than the local player) whose pose or
    /// vanilla dimensions changed with this `SetEntityData` packet.
    pub(in crate::game) fn native_client_entity_data_size(
        &mut self,
        id: i32,
        values: &[(u8, i32, Value)],
    ) {
        if let Some(pose) = values
            .iter()
            .rev()
            .find_map(|(idx, _, val)| match (idx, val) {
                (6, Value::Id(pose)) => Some(Pose::from_id(*pose)),
                _ => None,
            })
            && let Some(t) = self.remote.as_mut().and_then(|r| r.entities.get_mut(&id))
        {
            t.pose = pose;
        }
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        if self.remote.as_ref().is_none_or(|r| r.entity_id == id) {
            return;
        }
        let Ok(uid) = u32::try_from(id) else {
            return;
        };
        if let Some(i) = self.mobs.iter().position(|m| m.id == uid) {
            self.native_client_mob_size_at(i);
            return;
        }
        let answer = self.remote.as_ref().and_then(|r| {
            let t = r.entities.get(&id)?;
            let vanilla = self.client_non_mob_vanilla_dims(uid, &t.kind, t.pose)?;
            self.ask_entity_size(uid, t.pose, vanilla, t.size_answer)
        });
        if let Some(answer) = answer
            && let Some(t) = self.remote.as_mut().and_then(|r| r.entities.get_mut(&id))
        {
            t.size_answer = Some(answer);
        }
    }

    /// Client-side tick refresh for one remote mob (`LivingEntity.tick`'s scale refresh,
    /// `Shulker.tick`'s lid peek, `PolarBear.tick`'s rearing).
    pub(in crate::game) fn native_client_mob_size_at(&mut self, i: usize) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        let Some(m) = self.mobs.get(i) else {
            return;
        };
        let (id, pose, vanilla, previous) = (m.id, m.pose(), m.vanilla_dims(), m.size_answer);
        if let Some(answer) = self.ask_entity_size(id, pose, vanilla, previous)
            && let Some(m) = self.mobs.get_mut(i)
            && m.id == id
        {
            m.size_answer = Some(answer);
        }
    }

    /// Client-side tick refresh for remote armor stands (`LivingEntity.tick`'s scale refresh).
    pub(in crate::game) fn native_client_armor_stand_sizes(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        for i in 0..self.armor_stands.len() {
            let id = self.armor_stands[i].id;
            let answer = self.remote.as_ref().and_then(|r| {
                let t = r.entities.get(&(id as i32))?;
                let vanilla = armor_stand_vanilla_dims(&self.armor_stands[i], t.pose);
                self.ask_entity_size(id, t.pose, vanilla, t.size_answer)
            });
            if let Some(answer) = answer
                && let Some(t) = self
                    .remote
                    .as_mut()
                    .and_then(|r| r.entities.get_mut(&(id as i32)))
            {
                t.size_answer = Some(answer);
            }
        }
    }

    /// The `entity_size` answer for a tracked non-mob client copy `id`, if it still holds for
    /// its synched pose and `vanilla` dimensions. `None` on a logical server or when vanilla
    /// dimensions apply.
    pub(in crate::game) fn client_copy_answer(
        &self,
        id: u32,
        vanilla: [f32; 3],
    ) -> Option<[f32; 3]> {
        let tracked = self.remote.as_ref()?.entities.get(&(id as i32))?;
        tracked.size_answer?.holds(tracked.pose, vanilla)
    }

    /// Bounding box of a tracked non-mob client copy at `position`, adopting its `entity_size`
    /// answer while it holds for `vanilla`, else `default`.
    pub(in crate::game) fn client_copy_box(
        &self,
        id: u32,
        position: Vec3,
        vanilla: [f32; 3],
        default: Aabb,
    ) -> Aabb {
        match self.client_copy_answer(id, vanilla) {
            Some([w, h, _]) => make_bounding_box(position, w, h),
            None => default,
        }
    }

    pub(in crate::game) fn client_boat_bounds(&self, b: &super::boats::Boat) -> Aabb {
        let h = super::boats::HEIGHT as f32;
        self.client_copy_box(
            b.id,
            b.position,
            [super::boats::WIDTH as f32, h, h],
            b.bounds(),
        )
    }

    pub(in crate::game) fn client_cart_bounds(&self, c: &super::minecarts::Minecart) -> Aabb {
        let (w, h) = (
            super::minecarts::WIDTH as f32,
            super::minecarts::HEIGHT as f32,
        );
        self.client_copy_box(c.id, c.position, [w, h, h * 0.85], c.bounds())
    }

    pub(in crate::game) fn client_armor_stand_bounds(&self, a: &ArmorStand) -> Aabb {
        let pose = self
            .remote
            .as_ref()
            .and_then(|r| r.entities.get(&(a.id as i32)))
            .map_or(Pose::Standing, |t| t.pose);
        let vanilla = armor_stand_vanilla_dims(a, pose);
        self.client_copy_box(a.id, a.position, vanilla, a.bounds())
    }

    pub(in crate::game) fn client_interaction_bounds(
        &self,
        id: u32,
        i: &super::interactions::RemoteInteraction,
    ) -> Aabb {
        self.client_copy_box(
            id,
            i.position,
            interaction_vanilla_dims(i.width, i.height),
            i.bounds(),
        )
    }

    pub(in crate::game) fn client_projectile_bounds(&self, p: &Projectile) -> Aabb {
        let answer = self.client_copy_answer(p.id, projectile_vanilla_dims(&p.kind));
        projectile_box(p, answer)
    }

    pub(in crate::game) fn client_crystal_bounds(&self, c: &super::dragon::Crystal) -> Aabb {
        let p = c.position;
        let default = Aabb::new(
            Vec3::new(p.x - 1.0, p.y, p.z - 1.0),
            Vec3::new(p.x + 1.0, p.y + 2.0, p.z + 1.0),
        );
        self.client_copy_box(c.id, p, [2.0, 2.0, 1.7], default)
    }

    pub(in crate::game) fn client_falling_block_bounds(&self, f: &super::FallingBlock) -> Aabb {
        self.client_copy_box(f.id, f.position, f.vanilla_dims(), f.bounds())
    }

    /// Bounding box of any non-mob tracked client copy by entity id, for `entity_bounding_box`.
    pub(in crate::game) fn client_copy_bounds_for_id(&self, id: u32) -> Option<Aabb> {
        let tracked = self.remote.as_ref()?.entities.get(&(id as i32))?;
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            return Some(self.client_boat_bounds(b));
        }
        if let Some(c) = self.carts.iter().find(|c| c.id == id) {
            return Some(self.client_cart_bounds(c));
        }
        if let Some(a) = self.armor_stands.iter().find(|a| a.id == id) {
            return Some(self.client_armor_stand_bounds(a));
        }
        if let Some(i) = self.interactions.get(&(id as i32)) {
            return Some(self.client_interaction_bounds(id, i));
        }
        if let Some(c) = self.potions.clouds.iter().find(|c| c.id == id) {
            let pos = Vec3::new(c.at[0], c.at[1], c.at[2]);
            let vanilla = cloud_vanilla_dims(c.radius);
            let [w, h, _] = self.client_copy_answer(id, vanilla).unwrap_or(vanilla);
            return Some(make_bounding_box(pos, w, h));
        }
        if let Some(c) = self.crystals.iter().find(|c| c.id == id) {
            return Some(self.client_crystal_bounds(c));
        }
        if let Some(item) = self.dropped.iter().find(|d| d.id == id) {
            return Some(self.client_copy_box(
                item.id,
                item.position,
                [0.25, 0.25, 0.2125],
                item.bounds(),
            ));
        }
        if let Some(o) = self.orbs.iter().find(|o| o.id == id) {
            return Some(self.client_copy_box(o.id, o.position, [0.5, 0.5, 0.425], o.bounds()));
        }
        if let Some(f) = self.falling.iter().find(|f| f.id == id) {
            return Some(self.client_falling_block_bounds(f));
        }
        if let Some(t) = self.tnts.iter().find(|t| t.id == id) {
            return Some(self.client_copy_box(t.id, t.position, [0.98, 0.98, 0.15], t.bounds()));
        }
        if let Some(p) = self.creatures.projectiles.iter().find(|p| p.id == id) {
            return Some(self.client_projectile_bounds(p));
        }
        if let Some(t) = self.tridents.iter().find(|t| t.id == id) {
            return Some(self.client_copy_box(t.id, t.position, [0.5, 0.5, 0.13], t.bounds()));
        }
        if let Some(r) = self.rockets.iter().find(|r| r.id == id) {
            return Some(self.client_copy_box(r.id, r.position, [0.25, 0.25, 0.2125], r.bounds()));
        }
        // Any other tracked non-mob copy with a holding size answer (displays, markers, etc.).
        let vanilla = self.client_non_mob_vanilla_dims(id, &tracked.kind, tracked.pose)?;
        let [w, h, _] = tracked.size_answer?.holds(tracked.pose, vanilla)?;
        // Hanging entities derive their box from the attachment and facing, not feet.
        let position = match tracked.kind.as_str() {
            "minecraft:painting" | "minecraft:item_frame" | "minecraft:glow_item_frame" => {
                return None;
            }
            "minecraft:fishing_bobber" => self
                .hook
                .iter()
                .find(|h| h.id == id)
                .map(|h| h.position)
                .or_else(|| {
                    self.remote_hooks
                        .iter()
                        .find(|h| h.id == id)
                        .map(|h| h.position)
                }),
            "minecraft:eye_of_ender" => self
                .end
                .eyes_tracked()
                .find(|e| e.0 == id)
                .map(|(_, [x, y, z], _, _)| Vec3::new(x, y, z)),
            "minecraft:ender_dragon" => self.dragon.get(id).map(|d| d.position),
            _ => self
                .potions
                .thrown
                .iter()
                .find(|t| t.id == id)
                .map(|t| t.position),
        };
        let [x, y, z] = tracked.position;
        Some(make_bounding_box(
            position.unwrap_or_else(|| Vec3::new(x, y, z)),
            w,
            h,
        ))
    }

    /// Eye height of a non-mob tracked client copy when its `entity_size` answer holds.
    pub(in crate::game) fn client_copy_eye_height_for_id(&self, id: u32) -> Option<f64> {
        let tracked = self.remote.as_ref()?.entities.get(&(id as i32))?;
        let vanilla = self.client_non_mob_vanilla_dims(id, &tracked.kind, tracked.pose)?;
        let [_, _, eye] = tracked.size_answer?.holds(tracked.pose, vanilla)?;
        Some(f64::from(eye))
    }
}

#[cfg(test)]
#[path = "entity_sizes/tests.rs"]
mod tests;
