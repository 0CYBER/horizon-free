//! What a mod put under the crosshair (`client_crosshair`) in place of `Minecraft.hitResult`.
use super::{Game, Hit, client_targeting::Pick, remote_vehicles::PickKind};
use mod_api::{BlockPos, CrosshairTarget, EntityRef};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) enum CrosshairAnswer {
    /// While a mod is asked: the entities as if no block were in the way.
    Through,
    /// Nothing: a miss.
    Miss,
    Block(Hit),
    /// An entity, and the point on it the crosshair's ray goes to.
    Entity(EntityRef, [f64; 3]),
}

impl Game<'_> {
    /// `Minecraft.pick`, once more as a mod leaves it (`client_crosshair`): at a tick's pick and
    /// before a frame's outline. Its answer stays until the next one is asked.
    pub(super) fn ask_crosshair(&mut self) {
        self.crosshair_answer.set(None);
        if !mod_api::__private::listened(mod_api::HookId::ClientCrosshair)
            || !self.native_window()
            || self.title.is_some()
            || self.player.is_none()
            || self.forced_hit.is_some()
            || self.guest_use.is_some()
            || self.lan_acting.is_some()
            || self.remote_camera_id().is_some()
        {
            return;
        }
        let block = self.pick().and_then(|hit| self.crosshair_block(&hit));
        let own = self.own_crosshair(block);
        self.crosshair_answer.set(Some(CrosshairAnswer::Through));
        // As far as the game itself looks for an entity in front of a block.
        let reach = (self.entity_interaction_range()).max(self.block_interaction_range());
        let entity = self.crosshair.with_reach(reach, || self.crosshair_target());
        self.crosshair_answer.set(None);
        let mut target = own;
        self.native_client_crosshair(block, entity, &mut target);
        if target == own {
            return;
        }
        let answer = match target {
            None => Some(CrosshairAnswer::Miss),
            Some(CrosshairTarget::Block { pos, hit, .. }) => self.crosshair_block_answer(pos, &hit),
            Some(CrosshairTarget::Entity { entity, point }) => {
                self.crosshair_entity_answer(entity, point)
            }
            Some(_) => None,
        };
        self.crosshair_answer.set(answer);
    }

    /// What the tick's clicks act on without a mod's answer: the held item's `attack_range`
    /// before the plain pick, and nothing where an entity out of reach hides the block.
    fn own_crosshair(&self, block: Option<CrosshairTarget>) -> Option<CrosshairTarget> {
        let shown = |target| match target {
            Some(CrosshairTarget::Block { .. }) if self.entity_hides_block() => None,
            target => target,
        };
        if self.targeting().entity.is_none()
            && let Some(range) = self.active_attack_range()
            && let Some(ranged) = self.attack_range_pick(&range)
        {
            // As the clicks take it: another kind of entity in front of the mob wins.
            let Some(pick) = self.crosshair_entity_with_mob(true, || ranged) else {
                return shown(block);
            };
            let point = match pick.kind {
                PickKind::Mob(index) => {
                    let at = self.mobs[index].position;
                    let [x, y, z] = pick.location;
                    [x + at.x, y + at.y, z + at.z]
                }
                _ => {
                    let (eye, look) = self.aim()?;
                    std::array::from_fn(|i| eye[i] + look[i] * pick.distance)
                }
            };
            return Some(CrosshairTarget::Entity {
                entity: self.entity(pick.id as u32)?,
                point,
            });
        }
        shown(self.crosshair_target())
    }

    /// `hit` as a mod reads it.
    pub(super) fn crosshair_block(&self, hit: &Hit) -> Option<CrosshairTarget> {
        use crate::game::api_values::TryIntoApi;
        Some(CrosshairTarget::Block {
            pos: BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
            state: self
                .world
                .block(hit.pos[0], hit.pos[1], hit.pos[2])
                .try_into_api()
                .ok()?,
            hit: hit.native(),
        })
    }

    /// A block a mod aimed at: loaded, not air, hit by one of its faces at a point the server
    /// takes (`handleUseItemOn`: within a block of the centre on each axis) and in block reach.
    fn crosshair_block_answer(
        &self,
        pos: BlockPos,
        hit: &mod_api::BlockHit,
    ) -> Option<CrosshairAnswer> {
        let cell = [pos.x, pos.y, pos.z];
        let (eye, _) = self.view_aim()?;
        let near = (0..3).all(|i| (hit.point[i] - f64::from(cell[i]) - 0.5).abs() < 1.000_000_1);
        let distance: f64 = (0..3).map(|i| (hit.point[i] - eye[i]).powi(2)).sum();
        let face: i64 = hit.face.iter().map(|v| i64::from(*v).abs()).sum();
        let allowed = near
            && face == 1
            && distance <= self.block_interaction_range().powi(2)
            && self.world.loaded(pos.x, pos.z)
            && !self.res.facts().is_air(self.crosshair_state(cell));
        allowed.then_some(CrosshairAnswer::Block(Hit {
            pos: cell,
            face: hit.face,
            point: hit.point,
            inside: hit.inside,
        }))
    }

    /// An entity a mod aimed at, by the nearest point of its box to `point`: one the ray from
    /// the eyes there picks, blocks aside, so pickable, in entity reach and not the player's
    /// own vehicle or passenger.
    fn crosshair_entity_answer(
        &self,
        entity: EntityRef,
        point: [f64; 3],
    ) -> Option<CrosshairAnswer> {
        if self.entity(entity.id()) != Some(entity) || !point.iter().all(|v| v.is_finite()) {
            return None;
        }
        let bounds = self.entity_bounding_box(entity).or_else(|| {
            self.tracked_special_box(entity.id() as i32).map(|b| {
                let (a, b) = (b.min_position(), b.max_position());
                [[a.x, a.y, a.z], [b.x, b.y, b.z]]
            })
        })?;
        // A hair inside the box: a ray to its very edge can pass it by.
        let point = std::array::from_fn(|i| {
            let [low, high] = [bounds[0][i], bounds[1][i]];
            let middle = f64::midpoint(low, high);
            (point[i].max((low + 1e-6).min(middle))).min((high - 1e-6).max(middle))
        });
        let answer = CrosshairAnswer::Entity(entity, point);
        self.crosshair_answer.set(Some(answer));
        let picked = self.crosshair_target();
        self.crosshair_answer.set(None);
        matches!(picked, Some(CrosshairTarget::Entity { entity: e, .. }) if e == entity)
            .then_some(answer)
    }

    /// What `pick` finds along the view itself, for what no answer moves (a spear's jab).
    pub(super) fn without_crosshair_answer<T>(&mut self, pick: impl FnOnce(&Self) -> T) -> T {
        if self.crosshair_answer.get().is_none() {
            return pick(self);
        }
        let answer = self.crosshair_answer.take();
        let block = self.crosshair.block.replace(Pick::Live);
        let mob = std::mem::replace(&mut self.crosshair.mob, Pick::Live);
        let picked = pick(self);
        self.crosshair_answer.set(answer);
        self.crosshair.block.set(block);
        self.crosshair.mob = mob;
        picked
    }

    /// The block pick a mod's answer gives, `None` without an answer.
    pub(super) fn crosshair_answer_hit(&self) -> Option<Option<Hit>> {
        self.crosshair_answer.get().map(|answer| match answer {
            CrosshairAnswer::Block(hit) => Some(hit),
            _ => None,
        })
    }

    /// Whether a mod aimed the crosshair past the entity `id`: at a block, another entity or
    /// nothing.
    pub(super) fn crosshair_skips(&self, id: u32) -> bool {
        match self.crosshair_answer.get() {
            None | Some(CrosshairAnswer::Through) => false,
            Some(CrosshairAnswer::Entity(entity, _)) => entity.id() != id,
            Some(CrosshairAnswer::Miss | CrosshairAnswer::Block(_)) => true,
        }
    }

    pub(super) fn crosshair_answer_is(&self, entity: EntityRef) -> bool {
        matches!(self.crosshair_answer.get(), Some(CrosshairAnswer::Entity(e, _)) if e == entity)
    }

    /// The part of `mobs` the crosshair may pick from.
    pub(super) fn crosshair_mobs(&self) -> Range<usize> {
        match self.crosshair_answer.get() {
            None | Some(CrosshairAnswer::Through) => 0..self.mobs.len(),
            Some(CrosshairAnswer::Entity(entity, _)) => self
                .mobs
                .iter()
                .position(|m| m.id == entity.id())
                .map_or(0..0, |i| i..i + 1),
            Some(CrosshairAnswer::Miss | CrosshairAnswer::Block(_)) => 0..0,
        }
    }

    /// The way from `eye` to the point a mod aimed at, `None` without one or with the eyes on it.
    pub(super) fn crosshair_direction(&self, eye: [f64; 3]) -> Option<[f64; 3]> {
        let Some(CrosshairAnswer::Entity(_, point)) = self.crosshair_answer.get() else {
            return None;
        };
        let way: [f64; 3] = std::array::from_fn(|i| point[i] - eye[i]);
        let length = way.iter().map(|v| v * v).sum::<f64>().sqrt();
        (length > 1e-6).then(|| way.map(|v| v / length))
    }
}
