//! Entity reads from mobs lent to an AI goal or target-change callback.
//!
//! These use the mob in hand or the disjoint live loan; a snapshot does not
//! carry these fields and must not be mistaken for a live entity.
use super::super::{
    native_entity_moves::facing,
    native_entity_sounds::hostile_species,
    native_entity_state::{POSES, max_air},
};
use super::{GoalCx, Resolved};
use crate::mobs::Mob;
use mod_api::{EntityRef, MobCategory};

impl GoalCx<'_, '_> {
    /// The entity's known UUID inside a goal: a mob of the tick (the ticking
    /// mob, a live loan, a snapshot row, the dragon) answers from the game's
    /// own UUID table by entity id, since the taken mob list cannot resolve
    /// through the game host; the player the tick sees answers its captured
    /// identity. A mob with no saved or minted UUID reads None, and the read
    /// never mints one.
    pub(super) fn r_entity_known_uuid(&self, entity: EntityRef) -> Option<u128> {
        match self.resolve(entity)? {
            Resolved::Own | Resolved::Live(_) | Resolved::Seen(_) | Resolved::Dragon(_) => {
                self.w.goal_host?.mob_known_uuid(entity.id())
            }
            Resolved::Player => self
                .w
                .selected_player_identity()
                .map(|(words, _)| horizon_client::lan::playerdata::ints_uuid(words)),
            Resolved::Unavailable => None,
        }
    }

    pub(super) fn r_entity_tags(&self, entity: EntityRef) -> Option<Vec<String>> {
        self.w.goal_host?.mob_tags(self.entity_mob(entity)?)
    }

    pub(super) fn r_entity_name(&self, entity: EntityRef) -> Option<String> {
        Some(
            self.w
                .goal_host?
                .mob_name(self.entity_mob(entity)?, self.m, self.w),
        )
    }

    pub(super) fn r_entity_added_to_level(&self, entity: EntityRef) -> bool {
        match (self.w.goal_host, self.entity_mob(entity)) {
            (Some(host), Some(mob)) => host.mob_added_to_level(mob),
            _ => false,
        }
    }

    pub(super) fn r_entity_portal_cooldown(&self, entity: EntityRef) -> Option<i32> {
        Some(
            self.w
                .goal_host?
                .mob_portal_cooldown(self.entity_mob(entity)?),
        )
    }

    pub(super) fn r_entity_invulnerable_to_damage(
        &self,
        entity: EntityRef,
        damage_type: &str,
    ) -> Option<bool> {
        Some(
            self.w
                .goal_host?
                .mob_invulnerable_to_damage(self.entity_mob(entity)?, damage_type),
        )
    }
    pub(super) fn entity_mob(&self, entity: EntityRef) -> Option<&Mob> {
        match self.resolve(entity)? {
            Resolved::Own => Some(self.m),
            Resolved::Live(mob) => Some(mob),
            _ => None,
        }
    }

    pub(super) fn r_entity_custom_name(
        &self,
        entity: EntityRef,
    ) -> Result<Option<mod_api::Text>, mod_api::TextFormError> {
        use super::super::api_values::TryIntoApi;
        match self.entity_mob(entity).and_then(Mob::display_custom_name) {
            Some(text) => text.try_into_api().map(Some),
            None => Ok(None),
        }
    }

    pub(super) fn r_entity_custom_name_visible(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.name_visible)
    }

    pub(super) fn r_entity_classification(&self, entity: EntityRef) -> Option<MobCategory> {
        Some(match self.entity_mob(entity)?.category() {
            "monster" => MobCategory::Monster,
            "creature" => MobCategory::Creature,
            "ambient" => MobCategory::Ambient,
            "axolotls" => MobCategory::Axolotls,
            "underground_water_creature" => MobCategory::UndergroundWaterCreature,
            "water_creature" => MobCategory::WaterCreature,
            "water_ambient" => MobCategory::WaterAmbient,
            _ => MobCategory::Misc,
        })
    }

    pub(super) fn r_entity_permanently_invulnerable(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.invulnerable_flag)
    }

    pub(super) fn r_entity_invulnerable_time(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.invulnerable_time)
    }

    pub(super) fn r_entity_damage_cooldown_time(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.invulnerable)
    }

    pub(super) fn r_entity_hurt_time(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.hurt_time)
    }

    pub(super) fn r_entity_horizontal_collision(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.horizontal_collision)
    }

    pub(super) fn r_entity_vertical_collision(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.vertical_collision)
    }

    pub(super) fn r_entity_vertical_collision_below(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.vertical_collision_below)
    }

    pub(super) fn r_entity_fall_distance(&self, entity: EntityRef) -> Option<f64> {
        Some(self.entity_mob(entity)?.fall_distance)
    }

    pub(super) fn r_entity_invulnerable_to_piercing_weapon(
        &self,
        entity: EntityRef,
    ) -> Option<bool> {
        Some(self.entity_mob(entity)?.is_invulnerable())
    }

    pub(super) fn r_entity_no_physics(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity).map(|mob| mob.no_physics)
    }

    pub(super) fn r_entity_spectator(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity).map(|_| false)
    }

    pub(super) fn r_entity_is_shift_key_down(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity).map(|_| false)
    }

    pub(super) fn r_entity_is_sprinting(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.extra.sprinting)
    }

    pub(super) fn r_entity_is_in_water(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.fluids.in_water)
    }

    pub(super) fn r_entity_is_in_lava(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.fluids.in_lava)
    }

    pub(super) fn r_entity_fire_immune(&self, entity: EntityRef) -> Option<bool> {
        Some(crate::mobs::spawn_rules::fire_immune(
            self.entity_mob(entity)?.species(),
        ))
    }

    pub(super) fn r_entity_fire_ticks(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.fire_ticks)
    }

    pub(super) fn r_entity_air_supply(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.air)
    }

    pub(super) fn r_entity_max_air_supply(&self, entity: EntityRef) -> Option<i32> {
        Some(max_air(Some(self.entity_mob(entity)?.species())))
    }

    pub(super) fn r_entity_is_silent(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.silent)
    }

    pub(super) fn r_entity_glowing(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.glowing)
    }

    pub(super) fn r_entity_no_gravity(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.no_gravity)
    }

    pub(super) fn r_entity_ticks_frozen(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.ticks_frozen)
    }

    pub(super) fn r_entity_tick_count(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.age as i32)
    }

    pub(super) fn r_entity_is_invisible(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.is_invisible())
    }
    pub(super) fn r_entity_is_multipart(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity).map(|_| false)
    }

    pub(super) fn r_entity_parts(&self, entity: EntityRef) -> Option<Vec<EntityRef>> {
        self.entity_mob(entity).map(|_| Vec::new())
    }

    pub(super) fn r_entity_dimensions(&self, entity: EntityRef) -> Option<[f64; 2]> {
        let bounds = self.entity_mob(entity)?.bounds();
        use horizon_core::geometry::Axis;
        Some([
            bounds.max(Axis::X) - bounds.min(Axis::X),
            bounds.max(Axis::Y) - bounds.min(Axis::Y),
        ])
    }
    pub(super) fn r_entity_direction(&self, entity: EntityRef) -> Option<&'static str> {
        Some(facing(self.entity_mob(entity)?.yaw))
    }

    pub(super) fn r_entity_pose(&self, entity: EntityRef) -> Option<&'static str> {
        POSES
            .get(usize::from(crate::mobs::sync::pose_id(
                self.entity_mob(entity)?,
            )))
            .copied()
    }

    pub(super) fn r_entity_main_arm(&self, entity: EntityRef) -> Option<mod_api::MainHand> {
        Some(if self.entity_mob(entity)?.main_arm_left() {
            mod_api::MainHand::Left
        } else {
            mod_api::MainHand::Right
        })
    }

    pub(super) fn r_entity_is_crouching(&self, entity: EntityRef) -> Option<bool> {
        Some(self.r_entity_pose(entity)? == "crouching")
    }

    pub(super) fn r_entity_is_sitting(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity)?.sitting()
    }

    pub(super) fn r_entity_view_vector(&self, entity: EntityRef) -> Option<[f64; 3]> {
        let mob = self.entity_mob(entity)?;
        let v = horizon_world::view_direction::view_vector(mob.head_pitch, mob.yaw);
        Some([v.x, v.y, v.z])
    }

    pub(super) fn r_entity_up_vector(&self, entity: EntityRef) -> Option<[f64; 3]> {
        let mob = self.entity_mob(entity)?;
        let v = horizon_world::view_direction::view_vector(mob.head_pitch - 90.0, mob.yaw);
        Some([v.x, v.y, v.z])
    }

    pub(super) fn r_entity_level(&self, entity: EntityRef) -> Option<mod_api::LevelRef> {
        self.entity_mob(entity)?;
        self.host.level(self.w.level.id())
    }

    pub(super) fn r_entity_vehicle(&self, entity: EntityRef) -> Option<EntityRef> {
        let id = self.entity_mob(entity)?.extra.mount?;
        self.lookup_entity(id).or_else(|| self.host.entity(id))
    }

    pub(super) fn r_entity_is_passenger(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity)?;
        Some(self.r_entity_vehicle(entity).is_some())
    }
    pub(super) fn r_entity_sound_source(&self, entity: EntityRef) -> Option<mod_api::SoundSource> {
        let mob = self.entity_mob(entity)?;
        let evil = mob.species() == crate::mobs::Species::Rabbit
            && mob.extra.variant == crate::mobs::rabbit::EVIL;
        Some(if evil || hostile_species(mob.species()) {
            mod_api::SoundSource::Hostile
        } else {
            mod_api::SoundSource::Neutral
        })
    }

    pub(super) fn r_entity_leash_holder(&self, entity: EntityRef) -> Option<mod_api::LeashHolder> {
        let mob = self.entity_mob(entity)?;
        if mob.extra.leash_pending.is_some() {
            return None;
        }
        use crate::mobs::leash::Holder;
        Some(match mob.extra.leash {
            None => mod_api::LeashHolder::Unleashed,
            Some(Holder::Knot(pos)) => mod_api::LeashHolder::Knot(pos),
            Some(Holder::Mob(id) | Holder::Boat(id)) => mod_api::LeashHolder::Entity(
                self.lookup_entity(id).or_else(|| self.host.entity(id))?,
            ),
            Some(Holder::Player) => {
                let uuid = horizon_client::lan::playerdata::ints_uuid(mob.extra.leash_player?);
                mod_api::LeashHolder::Entity(
                    self.lookup_player(uuid)
                        .or_else(|| self.host.player(uuid))?
                        .entity(),
                )
            }
        })
    }

    pub(super) fn r_entity_pick(
        &self,
        entity: EntityRef,
        distance: f64,
    ) -> Option<mod_api::ClipHit> {
        self.r_entity_pick_with_fluids(entity, distance, false)
    }
    pub(super) fn r_entity_pick_with_fluids(
        &self,
        entity: EntityRef,
        distance: f64,
        include_fluids: bool,
    ) -> Option<mod_api::ClipHit> {
        if !distance.is_finite() {
            return None;
        }
        let mob = self.entity_mob(entity)?;
        let from = [mob.position.x, mob.eye_y(), mob.position.z];
        let look = horizon_world::view_direction::view_vector(mob.head_pitch, mob.head_yaw);
        let to = [
            from[0] + look.x * distance,
            from[1] + look.y * distance,
            from[2] + look.z * distance,
        ];
        let level = self.host.level(self.w.level.id())?;
        let fluids = if include_fluids {
            mod_api::ClipFluid::Any
        } else {
            mod_api::ClipFluid::None
        };
        self.w.goal_host?.mob_pick(mob, level, from, to, fluids)
    }
}
