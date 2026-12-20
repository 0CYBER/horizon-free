//! `entity_size` (`EntityEvent.Size`): vanilla's `Entity.refreshDimensions` lets a listener
//! change the size it just computed, whenever the pose changes and from the constructor.
//! Horizon computes an entity's size from its state (`Mob::dims`, per-family `dims`) and keeps
//! a player's in its body (`PlayerMotion::refresh_dimensions`), so the hook is asked here
//! instead: a pass tells it each entity whose pose or vanilla size changed since it was last
//! asked (or that was never asked, the constructor's call), and keeps the answer on the entity
//! (`pose::SizeAnswer`) for as long as that pose and vanilla size hold. On the server, mobs and
//! armor stands are asked before and after their ticks, the other simulated entity families
//! before theirs, a guest's body once per server tick, and on a client its own body after its
//! tick and tracked client copies at vanilla's refresh moments (construction before
//! `entity_constructing`, synced data updates, and client ticks).

use super::Game;
use horizon_client::entities::ArmorStand;
use horizon_client::pose::{Dimensions, SizeAnswer};
use horizon_client::projectiles::{Projectile, ProjectileKind};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::entity_data::Value;
use mod_api::{EntityRef, Pose};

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
        let entity = EntityRef::new(self.native_lifecycle.epoch()?, id);
        // `getOldSize`: the size it had (the last answer's, or vanilla's on the first ask).
        let old = previous.map_or(vanilla, |answer| answer.effective());
        let mut size = vanilla;
        self.native_entity_size(entity, pose, old, &mut size);
        // Bound mod answers once, before collision/pathfinding consume them. 32 blocks
        // exceeds even the dragon's natural width (16), while capping a path node's
        // bounding-box scan at 33^3 cells and keeping integer extents representable.
        // Invalid answers retain vanilla size, just like non-finite answers.
        let usable = size
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0 && *v <= 32.0);
        Some(SizeAnswer {
            pose,
            vanilla,
            size: (usable && size != vanilla).then_some(size),
        })
    }

    /// The server's mobs whose pose or size changed since they were last asked.
    pub(super) fn native_mob_sizes(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        for i in 0..self.mobs.len() {
            let m = &self.mobs[i];
            let (id, pose, vanilla, previous) = (m.id, m.pose(), m.vanilla_dims(), m.size_answer);
            if let Some(answer) = self.ask_entity_size(id, pose, vanilla, previous)
                && let Some(m) = self.mobs.get_mut(i)
                && m.id == id
            {
                m.size_answer = Some(answer);
            }
        }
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

    fn apply_body_size(body: &mut horizon_client::motion::PlayerMotion, answer: SizeAnswer) {
        body.size_answer = Some(answer);
        body.dimensions = Dimensions::from_array(answer.effective());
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
    fn client_type_vanilla_dims(&self, kind: &str) -> Option<[f32; 3]> {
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
            "minecraft:ender_dragon" => self
                .dragon
                .as_ref()
                .filter(|d| d.id == id)
                .map(|d| d.position),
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
mod tests {
    use crate::game::native_entity_refs::tests::with_game;
    use mod_api::{EntitySizeEvent, Hooks, Host, Pose};
    use std::sync::{Arc, Mutex};

    type Calls = Arc<Mutex<Vec<(Pose, [f32; 3], [f32; 3])>>>;

    struct Grow(Calls);

    #[mod_api::__subscriptions]
    impl Hooks for Grow {
        fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push((event.pose, event.old_size, *event.size));
            event.size[0] *= 2.0;
            event.size[1] *= 2.0;
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_listeners_size_sizes_the_mobs_box_until_vanilla_changes_it() {
        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "grow",
            Box::new(Grow(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let id = game
                    .spawn_mob_spawned(
                        "cow",
                        [1.0, 70.0, 3.0],
                        crate::game::creatures::SpawnSite::Plain,
                    )
                    .unwrap();
                let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                let vanilla = game.mobs[i].vanilla_dims();
                game.native_mob_sizes();
                let grown = [vanilla[0] * 2.0, vanilla[1] * 2.0, vanilla[2]];
                let m = &game.mobs[i];
                assert_eq!((m.width(), m.height()), (grown[0], grown[1]));
                assert_eq!(m.eye_height(), f64::from(vanilla[2]));
                assert!((m.bounds().size().y - f64::from(grown[1])).abs() < 1e-9);
                // Asked once for a pose and vanilla size, from the constructor's.
                game.native_mob_sizes();
                assert_eq!(
                    calls.lock().unwrap().as_slice(),
                    &[(m_pose(game, i), vanilla, vanilla)]
                );
                // Grown down to a baby: asked again, from the size it had.
                horizon_client::mobs::finalize::set_baby(&mut game.mobs[i], true);
                game.native_mob_sizes();
                let calls = calls.lock().unwrap();
                assert_eq!(calls.len(), 2);
                assert_eq!(calls[1].1, grown);
                assert_eq!(calls[1].2, game.mobs[i].vanilla_dims());
            })
        });
    }

    struct SetSize(Arc<Mutex<[f32; 3]>>);

    #[mod_api::__subscriptions]
    impl Hooks for SetSize {
        fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
            *event.size = *self.0.lock().unwrap();
        }
    }

    #[test]
    #[ignore = "daily"]
    fn invalid_size_answers_leave_the_mobs_default_box() {
        let size = Arc::new(Mutex::new([1.0; 3]));
        let mods = vec![mod_api::ModEntry::new(
            "set_size",
            Box::new(SetSize(size.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let id = game
                    .spawn_mob_spawned(
                        "cow",
                        [1.0, 70.0, 3.0],
                        crate::game::creatures::SpawnSite::Plain,
                    )
                    .unwrap();
                let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                let vanilla = game.mobs[i].vanilla_dims();
                let default_dims = game.mobs[i].dims();
                for invalid in [
                    f32::NAN,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    -1.0,
                    32.001,
                    1e30,
                ] {
                    for axis in 0..3 {
                        let mut answer = vanilla;
                        answer[axis] = invalid;
                        *size.lock().unwrap() = answer;
                        game.mobs[i].size_answer = None;
                        game.native_mob_sizes();
                        let mob = &game.mobs[i];
                        assert_eq!(mob.size_answer.unwrap().effective(), vanilla, "{answer:?}");
                        assert_eq!(mob.dims(), default_dims, "{answer:?}");
                    }
                }
                // The reported crash input must never become a pathfinding extent.
                *size.lock().unwrap() = [1e30; 3];
                game.mobs[i].size_answer = None;
                game.native_mob_sizes();
                assert_eq!(game.mobs[i].dims(), default_dims);
                // Both endpoints are valid: zero-size entities are vanilla too.
                for accepted in [0.0, 32.0] {
                    *size.lock().unwrap() = [accepted; 3];
                    game.mobs[i].size_answer = None;
                    game.native_mob_sizes();
                    assert_eq!(
                        game.mobs[i].dims(),
                        (accepted.into(), accepted.into(), accepted.into())
                    );
                }
                *size.lock().unwrap() = [0.0; 3];
                game.mobs[i].size_answer = None;
                for _ in 0..4 {
                    game.native_mob_sizes();
                    let mob = &game.mobs[i];
                    let path_mob = mob.path_mob(&game.motion.attributes, 2);
                    assert_eq!((path_mob.width, path_mob.height), (0.0, 0.0));
                    let world = game.mob_world_base(&[]);
                    assert!(world.no_collision(mob.bounds()));
                    use horizon_client::mobs::path::{Evaluator, Finder};
                    for evaluator in [Evaluator::Walk, Evaluator::Swim { breach: true }] {
                        let finder = Finder::new(&world, &path_mob, evaluator);
                        let _ = finder.walk_path_type(1, 70, 3);
                        let _ = finder.find(&[[3, 70, 3]], 8.0, 0, 32);
                    }
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn partial_collision_sizes_complete_navigation() {
        // Resource loading and the shared mod fixture lock are not navigation.
        // Start the deadline only once the fixture is ready, while keeping it
        // outside the worker so a saturated collision loop still fails boundedly.
        let (ready, started) = std::sync::mpsc::channel();
        let (done, result) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let size = Arc::new(Mutex::new([0.0; 3]));
            let mods = vec![mod_api::ModEntry::new(
                "set_size",
                Box::new(SetSize(size.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_game(|game| {
                    ready.send(()).unwrap();
                    use horizon_client::mobs::path::{Evaluator, Finder, PathType};
                    game.world
                        .chunks
                        .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
                    let registry = &game.pack.assets.registry;
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    let fence = registry.default_state("minecraft:oak_fence").unwrap();
                    for x in 0..4 {
                        for z in 0..4 {
                            game.world.set(x, 69, z, stone).unwrap();
                        }
                    }
                    game.world.set(0, 70, 0, fence).unwrap();
                    // At the block corner, even subnormal widths remain represented
                    // in the box's x/z extents; the fence post is not on the route.
                    let id = game
                        .spawn_mob_spawned(
                            "cow",
                            [0.0, 70.0, 0.0],
                            crate::game::creatures::SpawnSite::Plain,
                        )
                        .unwrap();
                    let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                    let vanilla = game.mobs[i].vanilla_dims();
                    for answer in [[0.0; 3], [1e-30; 3], [1e-45; 3], vanilla] {
                        *size.lock().unwrap() = answer;
                        game.mobs[i].size_answer = None;
                        game.native_mob_sizes();
                        let mut mob = game.mobs[i].path_mob(&game.motion.attributes, 2);
                        mob.on_ground = true;
                        let world = game.mob_world_base(&[]);
                        let finder = Finder::new(&world, &mob, Evaluator::Walk);
                        assert_eq!(finder.walk_path_type(0, 70, 0), PathType::Fence);
                        let path = finder.find(&[[2, 70, 0]], 8.0, 0, 32);
                        assert!(path.is_some(), "{answer:?}");
                    }
                    let id = game
                        .spawn_mob_spawned(
                            "silverfish",
                            [0.99, 70.0, 0.921591],
                            crate::game::creatures::SpawnSite::Plain,
                        )
                        .unwrap();
                    let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                    game.mobs[i].extra.model_scale = 0.0625;
                    *size.lock().unwrap() = game.mobs[i].vanilla_dims();
                    game.native_mob_sizes();
                    let mut mob = game.mobs[i].path_mob(&game.motion.attributes, 2);
                    mob.on_ground = true;
                    assert!((mob.width - 0.025).abs() < 1e-8);
                    assert!((mob.height - 0.01875).abs() < 1e-8);
                    let world = game.mob_world_base(&[]);
                    let finder = Finder::new(&world, &mob, Evaluator::Walk);
                    assert_eq!(finder.walk_path_type(0, 70, 0), PathType::Fence);
                    assert!(finder.find(&[[-1, 70, 0]], 8.0, 0, 32).is_some());
                });
            });
            done.send(()).unwrap();
        });
        started.recv().expect("navigation fixture must initialize");
        result
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("partial-collision navigation must finish within 30 seconds");
        worker.join().unwrap();
    }

    fn m_pose(game: &crate::game::Game<'_>, i: usize) -> Pose {
        game.mobs[i].pose()
    }

    #[test]
    fn resized_wind_charges_keep_their_lowered_bottom() {
        use super::{Projectile, ProjectileKind, Vec3, projectile_box};

        for kind in [ProjectileKind::WindCharge, ProjectileKind::BreezeWindCharge] {
            let charge = Projectile::new(kind, Vec3::new(1.0, 65.0, 2.0), None);
            let bounds = projectile_box(&charge, Some([1.5, 2.0, 0.0]));
            let bottom = 65.0 - f64::from(0.15_f32);
            assert_eq!(bounds.min_position().components(), [0.25, bottom, 1.25]);
            assert_eq!(
                bounds.max_position().components(),
                [1.75, bottom + 2.0, 2.75]
            );
        }
    }

    #[test]
    fn falling_block_vanilla_eye_matches_f32_product_for_size_answer_holds() {
        let construction_vanilla = [0.98_f32, 0.98_f32, 0.98_f32 * 0.85_f32];
        let answer = super::SizeAnswer {
            pose: Pose::Standing,
            vanilla: construction_vanilla,
            size: Some([1.96, 1.96, 1.666]),
        };
        assert_eq!(
            answer.holds(Pose::Standing, construction_vanilla),
            Some([1.96, 1.96, 1.666])
        );
        // The decimal literal 0.833f32 is 1 ulp below 0.98f32 * 0.85f32 and must not be used.
        assert_ne!(0.833_f32, 0.98_f32 * 0.85_f32);
    }

    #[test]
    fn non_mob_vanilla_dimension_helpers_match_vanilla() {
        use super::{
            armor_stand_vanilla_dims, cloud_vanilla_dims, interaction_vanilla_dims,
            make_bounding_box,
        };
        let mut stand =
            horizon_client::entities::ArmorStand::new(1, horizon_core::geometry::Vec3::ZERO, 0.0);
        assert_eq!(
            armor_stand_vanilla_dims(&stand, Pose::Standing),
            [0.5, 1.975, 1.7775]
        );
        stand.small = true;
        assert_eq!(
            armor_stand_vanilla_dims(&stand, Pose::Standing),
            [0.25, 0.9875, 0.9875]
        );
        stand.scale = 2.0;
        assert_eq!(
            armor_stand_vanilla_dims(&stand, Pose::Standing),
            [0.5, 1.975, 1.975]
        );
        stand.marker = true;
        assert_eq!(
            armor_stand_vanilla_dims(&stand, Pose::Standing),
            [0.0, 0.0, 0.0]
        );
        assert_eq!(
            armor_stand_vanilla_dims(&stand, Pose::Sleeping),
            [0.2, 0.2, 0.2]
        );
        assert_eq!(interaction_vanilla_dims(2.0, 4.0), [2.0, 4.0, 3.4]);
        assert_eq!(interaction_vanilla_dims(-1.0, -2.0), [0.0, 0.0, 0.0]);
        assert_eq!(cloud_vanilla_dims(3.0), [6.0, 0.5, 0.425]);
        let bb = make_bounding_box(horizon_core::geometry::Vec3::new(1.0, 64.0, 2.0), 2.0, 3.0);
        assert_eq!(bb.min_position().components(), [0.0, 64.0, 1.0]);
        assert_eq!(bb.max_position().components(), [2.0, 67.0, 3.0]);
    }

    fn with_logged_in_client(f: impl FnOnce(&mut crate::game::Game<'_>)) {
        use horizon_protocol::packets::play::{self, Clientbound as C};
        with_game(|game| {
            let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(pipe, "Steve").unwrap();
            game.handle_packet(C::Login(play::Login {
                player_id: 7,
                hardcore: false,
                levels: vec!["minecraft:overworld".into()],
                max_players: 20,
                chunk_radius: 8,
                simulation_distance: 8,
                reduced_debug_info: false,
                show_death_screen: true,
                limited_crafting: false,
                spawn: play::SpawnInfo {
                    dimension_type: 0,
                    dimension: "minecraft:overworld".into(),
                    game_type: 0,
                    previous_game_type: None,
                    flat: false,
                    last_death: None,
                    portal_cooldown: 0,
                    sea_level: 63,
                },
                online_mode: false,
                enforces_secure_chat: false,
            }))
            .unwrap();
            game.handle_packet(C::PlayerPosition(play::PlayerPosition {
                teleport: 1,
                position: [0.5, 65.0, 0.5],
                delta: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                relatives: 0,
            }))
            .unwrap();
            f(game);
        });
    }

    fn add_entity_packet(
        game: &crate::game::Game<'_>,
        id: i32,
        kind: &str,
        position: [f64; 3],
    ) -> horizon_protocol::packets::play::Clientbound {
        let builtin = &game.remote.as_ref().unwrap().builtin;
        let kind_id = builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id(kind)
            .unwrap();
        horizon_protocol::packets::play::Clientbound::AddEntity(
            horizon_protocol::packets::play::AddEntity {
                id,
                uuid: id as u128,
                kind: kind_id,
                position,
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            },
        )
    }

    #[test]
    #[ignore = "daily"]
    fn a_client_copy_is_sized_before_entity_constructing() {
        use horizon_protocol::entity_data::{Value, serializer};
        use horizon_protocol::packets::play::{self, Clientbound as C};

        struct OrderHook {
            events: Arc<Mutex<Vec<&'static str>>>,
            calls: Calls,
        }

        #[mod_api::__subscriptions]
        impl Hooks for OrderHook {
            fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
                self.events.lock().unwrap().push("entity_size");
                self.calls
                    .lock()
                    .unwrap()
                    .push((event.pose, event.old_size, *event.size));
                event.size[0] *= 2.0;
                event.size[1] *= 2.0;
            }

            fn entity_constructing(
                &self,
                _: mod_api::HostSide<'_>,
                _: &mut mod_api::EntityConstructingEvent,
            ) {
                self.events.lock().unwrap().push("entity_constructing");
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "order",
            Box::new(OrderHook {
                events: events.clone(),
                calls: calls.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_logged_in_client(|game| {
                let pkt = add_entity_packet(game, 50, "minecraft:cow", [2.0, 65.0, 2.0]);
                game.handle_packet(pkt).unwrap();
                assert_eq!(
                    events.lock().unwrap().as_slice(),
                    &["entity_size", "entity_constructing"]
                );
                let cow = game.mobs.iter().find(|m| m.id == 50).unwrap();
                let vanilla = cow.vanilla_dims();
                assert_eq!(cow.width(), vanilla[0] * 2.0);
                assert_eq!(cow.height(), vanilla[1] * 2.0);
                let entity = game.entity(50).unwrap();
                let bb = game.entity_bounding_box(entity).unwrap();
                assert!(((bb[1][1] - bb[0][1]) - f64::from(vanilla[1] * 2.0)).abs() < 1e-6);
                // Re-sending the same standing pose must not ask again.
                game.handle_packet(C::SetEntityData(play::SetEntityData {
                    id: 50,
                    values: vec![(6, serializer::POSE, Value::Id(0))],
                }))
                .unwrap();
                assert_eq!(calls.lock().unwrap().len(), 1);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_client_copy_is_sized_by_its_synched_pose_not_its_bed() {
        use horizon_protocol::entity_data::{Value, serializer};
        use horizon_protocol::packets::play::{self, Clientbound as C};

        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "grow",
            Box::new(Grow(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_logged_in_client(|game| {
                let pkt = add_entity_packet(game, 51, "minecraft:villager", [3.0, 65.0, 3.0]);
                game.handle_packet(pkt).unwrap();
                assert_eq!(calls.lock().unwrap().len(), 1);
                // SLEEPING_POS_ID (index 14) moves the villager without changing DATA_POSE.
                game.handle_packet(C::SetEntityData(play::SetEntityData {
                    id: 51,
                    values: vec![(
                        14,
                        serializer::OPTIONAL_BLOCK_POS,
                        Value::OptPos(Some([3, 65, 3])),
                    )],
                }))
                .unwrap();
                assert_eq!(calls.lock().unwrap().len(), 1);
                // DATA_POSE = Sleeping (2) refreshes dimensions and asks again.
                game.handle_packet(C::SetEntityData(play::SetEntityData {
                    id: 51,
                    values: vec![(6, serializer::POSE, Value::Id(2))],
                }))
                .unwrap();
                let calls = calls.lock().unwrap();
                assert_eq!(calls.len(), 2);
                assert_eq!(calls[1].0, Pose::Sleeping);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_client_copy_takes_a_new_scale_at_its_tick() {
        use horizon_protocol::packets::play::{self, Clientbound as C};

        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "grow",
            Box::new(Grow(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_logged_in_client(|game| {
                let pkt = add_entity_packet(game, 52, "minecraft:cow", [4.0, 65.0, 4.0]);
                game.handle_packet(pkt).unwrap();
                assert_eq!(calls.lock().unwrap().len(), 1);
                let scale_attr = game
                    .motion
                    .attributes
                    .id("minecraft:scale")
                    .unwrap()
                    .registry_id();
                for base in [1.5, 2.0] {
                    game.handle_packet(C::UpdateAttributes(play::UpdateAttributes {
                        id: 52,
                        values: vec![play::AttributeSnapshot {
                            attribute: scale_attr,
                            base,
                            modifiers: Vec::new(),
                        }],
                    }))
                    .unwrap();
                }
                // Two scale updates before a tick do not ask immediately.
                assert_eq!(calls.lock().unwrap().len(), 1);
                game.tick_remote_entities(true);
                // Asked once at the tick for the final scale (2.0).
                assert_eq!(calls.lock().unwrap().len(), 2);
                let cow = game.mobs.iter().find(|m| m.id == 52).unwrap();
                let vanilla = cow.vanilla_dims();
                assert_eq!(cow.width(), vanilla[0] * 2.0);
                assert_eq!(cow.height(), vanilla[1] * 2.0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_floor_shulkers_client_copy_asks_as_its_lid_moves() {
        use horizon_protocol::entity_data::{Value, serializer};
        use horizon_protocol::packets::play::{self, Clientbound as C};

        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "grow",
            Box::new(Grow(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_logged_in_client(|game| {
                let pkt = add_entity_packet(game, 53, "minecraft:shulker", [5.0, 65.0, 5.0]);
                game.handle_packet(pkt).unwrap();
                assert_eq!(calls.lock().unwrap().len(), 1);
                // Shulker.DATA_PEEK_ID (17) sets the target peek; the lid opens on tick.
                game.handle_packet(C::SetEntityData(play::SetEntityData {
                    id: 53,
                    values: vec![(17, serializer::BYTE, Value::Byte(100))],
                }))
                .unwrap();
                assert_eq!(calls.lock().unwrap().len(), 1);
                game.tick_remote_entities(true);
                assert!(calls.lock().unwrap().len() >= 2);
                let shulker = game.mobs.iter().find(|m| m.id == 53).unwrap();
                let vanilla = shulker.vanilla_dims();
                assert!(vanilla[1] > 1.0);
                assert_eq!(shulker.height(), vanilla[1] * 2.0);
                let size = shulker.bounds().size();
                assert!((size.x - f64::from(vanilla[0] * 2.0)).abs() < 1e-6);
                assert!((size.y - f64::from(vanilla[1] * 2.0)).abs() < 1e-6);
                assert!((size.z - f64::from(vanilla[0] * 2.0)).abs() < 1e-6);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_copies_of_other_kinds_ask_and_take_the_answer() {
        use horizon_protocol::entity_data::{Value, serializer};
        use horizon_protocol::packets::play::{self, Clientbound as C};

        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "grow",
            Box::new(Grow(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_logged_in_client(|game| {
                // Boat
                let boat_pkt = add_entity_packet(game, 60, "minecraft:oak_boat", [2.0, 65.0, 0.0]);
                game.handle_packet(boat_pkt).unwrap();
                let boat = game.boats.iter().find(|b| b.id == 60).unwrap();
                let boat_bb = game.client_boat_bounds(boat);
                assert!((boat_bb.size().x - super::super::boats::WIDTH * 2.0).abs() < 1e-4);
                assert!((boat_bb.size().y - super::super::boats::HEIGHT * 2.0).abs() < 1e-4);

                // Minecart
                let cart_pkt = add_entity_packet(game, 61, "minecraft:minecart", [4.0, 65.0, 0.0]);
                game.handle_packet(cart_pkt).unwrap();
                let cart = game.carts.iter().find(|c| c.id == 61).unwrap();
                let cart_bb = game.client_cart_bounds(cart);
                assert!((cart_bb.size().x - super::super::minecarts::WIDTH * 2.0).abs() < 1e-4);

                // Armor stand: normal, then small via DATA_CLIENT_FLAGS (15)
                let stand_pkt =
                    add_entity_packet(game, 62, "minecraft:armor_stand", [6.0, 65.0, 0.0]);
                game.handle_packet(stand_pkt).unwrap();
                let stand = game.armor_stands.iter().find(|a| a.id == 62).unwrap();
                assert!(
                    (game.client_armor_stand_bounds(stand).size().y - 1.975 * 2.0).abs() < 1e-4
                );
                game.handle_packet(C::SetEntityData(play::SetEntityData {
                    id: 62,
                    values: vec![(15, serializer::BYTE, Value::Byte(1))],
                }))
                .unwrap();
                let stand = game.armor_stands.iter().find(|a| a.id == 62).unwrap();
                assert!(
                    (game.client_armor_stand_bounds(stand).size().y - 0.9875 * 2.0).abs() < 1e-4
                );

                // Interaction: DATA_WIDTH (8) and DATA_HEIGHT (9)
                let int_pkt =
                    add_entity_packet(game, 63, "minecraft:interaction", [8.0, 65.0, 0.0]);
                game.handle_packet(int_pkt).unwrap();
                game.handle_packet(C::SetEntityData(play::SetEntityData {
                    id: 63,
                    values: vec![
                        (8, serializer::FLOAT, Value::Float(1.5)),
                        (9, serializer::FLOAT, Value::Float(2.5)),
                    ],
                }))
                .unwrap();
                let interaction = game.interactions.get(&63).unwrap();
                let int_bb = game.client_interaction_bounds(63, interaction);
                assert!((int_bb.size().x - 3.0).abs() < 1e-4);
                assert!((int_bb.size().y - 5.0).abs() < 1e-4);
                let entity = game.entity(63).unwrap();
                let api_bb = game.entity_bounding_box(entity).unwrap();
                assert!(((api_bb[1][1] - api_bb[0][1]) - 5.0).abs() < 1e-4);

                for (id, kind) in [
                    (65, "minecraft:wind_charge"),
                    (66, "minecraft:breeze_wind_charge"),
                ] {
                    let packet = add_entity_packet(game, id, kind, [9.0, 65.0, 0.0]);
                    game.handle_packet(packet).unwrap();
                    let bb = game.client_copy_bounds_for_id(id as u32).unwrap();
                    assert_eq!(bb.min_position().y, 65.0 - f64::from(0.15_f32));
                    assert_eq!(bb.size().y, 0.625);
                }

                // AreaEffectCloud: DATA_RADIUS (8)
                let cloud_pkt =
                    add_entity_packet(game, 64, "minecraft:area_effect_cloud", [10.0, 65.0, 0.0]);
                game.handle_packet(cloud_pkt).unwrap();
                game.handle_packet(C::SetEntityData(play::SetEntityData {
                    id: 64,
                    values: vec![(8, serializer::FLOAT, Value::Float(2.0))],
                }))
                .unwrap();
                let cloud_bb = game.client_copy_bounds_for_id(64).unwrap();
                assert!((cloud_bb.size().x - 8.0).abs() < 1e-4);
                assert!((cloud_bb.size().y - 1.0).abs() < 1e-4);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn every_simulated_entity_family_takes_a_listeners_size() {
        use horizon_client::{
            entities::{ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting},
            items::ItemStack,
            projectiles::{Projectile, ProjectileKind},
        };
        use horizon_core::{geometry::Vec3, position::BlockPos, random::EntityRandom};
        use horizon_gameplay::{
            boats::Boat,
            fireworks::Rocket,
            minecarts::{CartKind, Minecart},
            tnt::PrimedTnt,
            trident::ThrownTrident,
        };

        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "grow",
            Box::new(Grow(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let mut next_id = 10_000u32;
                let mut alloc = || {
                    next_id += 1;
                    next_id
                };
                let at = Vec3::new(4.0, 70.0, 4.0);
                let entity_ref = |game: &crate::game::Game<'_>, id: u32| {
                    mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), id)
                };
                let assert_box_size = |game: &crate::game::Game<'_>, id: u32, w: f32, h: f32| {
                    let [lo, hi] = game.entity_bounding_box(entity_ref(game, id)).unwrap();
                    assert!(
                        ((hi[0] - lo[0]) - f64::from(w)).abs() < 1e-6,
                        "id={id} width got {} expected {w}",
                        hi[0] - lo[0]
                    );
                    assert!(
                        ((hi[1] - lo[1]) - f64::from(h)).abs() < 1e-6,
                        "id={id} height got {} expected {h}",
                        hi[1] - lo[1]
                    );
                };

                // 1. Dropped item
                let item_id = alloc();
                game.dropped.push(ItemEntity {
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    join: Default::default(),
                    section_order: 0,
                    health: 5,
                    fire_ticks: 0,
                    id: item_id,
                    stack: ItemStack::new("minecraft:stone", 1),
                    thrower: None,
                    target: None,
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    on_ground: true,
                    fall_distance: 0.0,
                    age: 0,
                    pickup_delay: 0,
                    bob_offset: 0.0,
                    ticks: 0,
                    needs_sync: false,
                    stuck: Vec3::ZERO,
                    was_touching_water: false,
                    no_gravity: false,
                    vertical_collision: false,
                    horizontal_collision: false,
                    random: EntityRandom::own(horizon_client::random_source::entity()),
                    support: Default::default(),
                    size_answer: None,
                });
                let item_vanilla = game.dropped.last().unwrap().vanilla_dims();
                game.native_item_sizes();
                assert_box_size(game, item_id, item_vanilla[0] * 2.0, item_vanilla[1] * 2.0);
                // Re-asking with same vanilla size does not re-fire.
                let before = calls.lock().unwrap().len();
                game.native_item_sizes();
                assert_eq!(calls.lock().unwrap().len(), before);

                // 2. Experience orb
                let orb_id = alloc();
                game.orbs.push(ExperienceOrb {
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    join: Default::default(),
                    section_order: 0,
                    id: orb_id,
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    value: 1,
                    age: 0,
                    on_ground: true,
                    count: 1,
                    ticks: 0,
                    health: 5,
                    air: 300,
                    no_gravity: false,
                    following: None,
                    first_tick: false,
                    fire_ticks: 0,
                    fall_distance: 0.0,
                    support: Default::default(),
                    size_answer: None,
                });
                let orb_vanilla = game.orbs.last().unwrap().vanilla_dims();
                game.native_orb_sizes();
                assert_box_size(game, orb_id, orb_vanilla[0] * 2.0, orb_vanilla[1] * 2.0);

                // 3. Boat (including picking via boat_hit)
                let boat_id = alloc();
                game.boats.push(Boat::new(boat_id, "oak".into(), at, 0.0));
                let boat_vanilla = game.boats.last().unwrap().vanilla_dims();
                game.native_boat_sizes();
                assert_box_size(game, boat_id, boat_vanilla[0] * 2.0, boat_vanilla[1] * 2.0);

                // 4. Minecart
                let cart_id = alloc();
                game.carts
                    .push(Minecart::new(cart_id, CartKind::Rideable, at));
                let cart_vanilla = game.carts.last().unwrap().vanilla_dims();
                game.native_cart_sizes();
                assert_box_size(game, cart_id, cart_vanilla[0] * 2.0, cart_vanilla[1] * 2.0);

                // 5. Projectile (large fireball — also pickable via redirectable_hit)
                let proj_id = alloc();
                let mut proj =
                    Projectile::new(ProjectileKind::LargeFireball { power: 1 }, at, None);
                proj.id = proj_id;
                let proj_vanilla = proj.vanilla_dims();
                game.creatures.projectiles.push(proj);
                game.native_projectile_sizes();
                assert_box_size(game, proj_id, proj_vanilla[0] * 2.0, proj_vanilla[1] * 2.0);

                // 6. Armor stand + reverting when vanilla size changes (`small` toggled)
                let stand_id = alloc();
                game.armor_stands.push(ArmorStand::new(stand_id, at, 0.0));
                let stand_vanilla = game.armor_stands.last().unwrap().vanilla_dims();
                game.native_armor_stand_sizes();
                assert_box_size(
                    game,
                    stand_id,
                    stand_vanilla[0] * 2.0,
                    stand_vanilla[1] * 2.0,
                );
                let stand_idx = game.armor_stands.len() - 1;
                game.armor_stands.update(stand_idx, |s| s.small = true);
                let small_vanilla = game.armor_stands[stand_idx].vanilla_dims();
                assert_ne!(small_vanilla, stand_vanilla);
                // Before the next pass, changing vanilla size reverts to the new vanilla box.
                assert_box_size(game, stand_id, small_vanilla[0], small_vanilla[1]);
                // Next pass asks again with the new vanilla size.
                game.native_armor_stand_sizes();
                assert_box_size(
                    game,
                    stand_id,
                    small_vanilla[0] * 2.0,
                    small_vanilla[1] * 2.0,
                );

                // 7. Primed TNT
                let tnt_id = alloc();
                game.tnts.push(PrimedTnt {
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    join: Default::default(),
                    id: tnt_id,
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    fuse: 80,
                    on_ground: true,
                    fall_distance: 0.0,
                    stuck: Vec3::ZERO,
                    in_water: false,
                    owner: None,
                    guest: None,
                    primer: None,
                    no_gravity: false,
                    power: 4.0,
                    used_portal: false,
                    block_state: None,
                    ticks: 0,
                    support: Default::default(),
                    size_answer: None,
                });
                let tnt_vanilla = game.tnts.last().unwrap().vanilla_dims();
                game.native_tnt_sizes();
                assert_box_size(game, tnt_id, tnt_vanilla[0] * 2.0, tnt_vanilla[1] * 2.0);

                // 8. Falling block
                let falling_id = alloc();
                let sand = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sand")
                    .unwrap();
                game.falling.push(crate::game::FallingBlock {
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    join: Default::default(),
                    id: falling_id,
                    state: sand,
                    start_pos: BlockPos::new(4, 70, 4),
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    age: 0,
                    no_gravity: false,
                    portal: Default::default(),
                    drop_item: true,
                    fall_distance: 0.0,
                    on_ground: false,
                    stuck: Vec3::ZERO,
                    damage: Default::default(),
                    saved: None,
                    support: Default::default(),
                    size_answer: None,
                });
                let falling_vanilla = game.falling.last().unwrap().vanilla_dims();
                game.native_falling_sizes();
                assert_box_size(
                    game,
                    falling_id,
                    falling_vanilla[0] * 2.0,
                    falling_vanilla[1] * 2.0,
                );

                // 9. Firework rocket
                let rocket_id = alloc();
                game.rockets.push(Rocket::remote(rocket_id, at, Vec3::ZERO));
                let rocket_vanilla = game.rockets.last().unwrap().vanilla_dims();
                game.native_rocket_sizes();
                assert_box_size(
                    game,
                    rocket_id,
                    rocket_vanilla[0] * 2.0,
                    rocket_vanilla[1] * 2.0,
                );

                // 10. Thrown trident
                let trident_id = alloc();
                game.tridents
                    .push(ThrownTrident::remote(trident_id, at, 0.0, 0.0));
                let trident_vanilla = game.tridents.last().unwrap().vanilla_dims();
                game.native_trident_sizes();
                assert_box_size(
                    game,
                    trident_id,
                    trident_vanilla[0] * 2.0,
                    trident_vanilla[1] * 2.0,
                );

                // 11. Painting
                let painting_id = alloc();
                game.paintings.push(Painting {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: painting_id,
                    pos: [4, 70, 4],
                    facing: 0,
                    variant: "minecraft:kebab".into(),
                    width: 1,
                    height: 1,
                    check_interval: 0,
                    size_answer: None,
                });
                let painting_vanilla = game.paintings.last().unwrap().vanilla_dims();
                game.native_painting_sizes();
                assert_box_size(
                    game,
                    painting_id,
                    painting_vanilla[0] * 2.0,
                    painting_vanilla[1] * 2.0,
                );

                // 12. Item frame
                let frame_id = alloc();
                game.item_frames.push(ItemFrame {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: frame_id,
                    pos: [5, 70, 4],
                    facing: 3,
                    glow: false,
                    item: None,
                    rotation: 0,
                    drop_chance: 1.0,
                    fixed: false,
                    invisible: false,
                    check_interval: 0,
                    custom_name: None,
                    random: EntityRandom::own(horizon_client::random_source::entity()),
                    size_answer: None,
                });
                let frame_vanilla = game.item_frames.last().unwrap().vanilla_dims();
                game.native_item_frame_sizes();
                assert_box_size(
                    game,
                    frame_id,
                    frame_vanilla[0] * 2.0,
                    frame_vanilla[1] * 2.0,
                );

                // 13. Cushion
                let cushion_id = alloc();
                game.cushions.push(Cushion {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: cushion_id,
                    position: at,
                    pos: [4, 70, 4],
                    yaw: 0.0,
                    color: 0,
                    check_interval: 0,
                    custom_name: None,
                    size_answer: None,
                });
                let cushion_vanilla = game.cushions.last().unwrap().vanilla_dims();
                game.native_cushion_sizes();
                let (lo, hi) = game.cushions.last().unwrap().bounds();
                assert!(((hi[0] - lo[0]) - f64::from(cushion_vanilla[0] * 2.0)).abs() < 1e-6);
                assert!(((hi[1] - lo[1]) - f64::from(cushion_vanilla[1] * 2.0)).abs() < 1e-6);
            });
        });
    }
}
