use super::*;

impl PlayerMotion {
    pub(super) fn contact_body(&self) -> mod_api::SweptEntity {
        mod_api::SweptEntity::new(
            self.position,
            self.old_position,
            self.velocity,
            self.pose == crate::pose::Pose::Crouching,
            self.shift_key_down,
            self.fall_distance,
            true,
        )
    }

    /// `ServerGamePacketListenerImpl.handleMovePlayer`: the movement the client
    /// sent is the server copy's own delta movement. A glide's wall hit reads it
    /// as the speed the glide had (`LivingEntity.handleFallFlyingCollisions`'s
    /// moveHorLength); a copy whose travels start from its own last velocity
    /// otherwise keeps a few hundredths there, and no hit reaches the damage.
    pub fn carry_client_movement(&mut self, movement: Vec3) {
        if self.fall_flying {
            self.velocity = movement;
        }
    }
    /// `Player.isSweepAttack`, using the resident player's known horizontal velocity.
    pub fn is_sweep_attack(&self, strength: f32, critical: bool, sword: bool) -> bool {
        let movement = self.velocity;
        let limit = f64::from(self.speed) * 2.5;
        strength > 0.9
            && !critical
            && !self.sprinting
            && self.ground.on_ground
            && movement.x * movement.x + movement.z * movement.z < limit * limit
            && sword
    }
    /// Restore login state once; a later respawn starts with fresh health and food.
    pub fn load_saved_state_once(
        &mut self,
        pending: &mut bool,
        level: &crate::save::Level,
    ) -> Result<()> {
        if std::mem::take(pending) {
            let extra = level.player_extra.as_ref();
            self.fire_ticks = extra
                .and_then(|t| crate::save::number(t.get("Fire")))
                .unwrap_or(-20) as i32;
            self.air = extra
                .and_then(|t| crate::save::number(t.get("Air")))
                .unwrap_or(300) as i32;
            // Entity.saveWithoutId's `Invulnerable` flag and its
            // `invulnerable_time` window (arismoko/horizon#916).
            self.health.permanently_invulnerable = extra
                .and_then(|t| crate::save::number(t.get("Invulnerable")))
                .is_some_and(|v| v != 0);
            self.health.invulnerable_time = extra
                .and_then(|t| crate::save::number(t.get("invulnerable_time")))
                .unwrap_or(0) as i32;
            self.health.hurt.hurt_time = extra
                .and_then(|t| crate::save::number(t.get("HurtTime")))
                .unwrap_or(0) as i32;
            self.fall_distance = level.fall_distance;
            // ServerPlayer.readAdditionalSaveData:
            // `getBooleanOr("spawn_extra_particles_on_fall", false)` (byte
            // value), so a launch saved mid-flight still throws its extra
            // fall particles.
            self.spawn_extra_particles_on_fall = level
                .player_fall_particles
                .or_else(|| {
                    extra.map(|t| crate::entity_nbt::flag(t, "spawn_extra_particles_on_fall"))
                })
                .unwrap_or(false);
            // LivingEntity.readAdditionalSaveData: the impulse context, so a launch
            // saved mid-air still measures its fall from the impact point.
            self.impulse = crate::save::saved_impulse(extra);
            // LivingEntity.readAdditionalSaveData applies the saved attributes
            // before it reads the health (a raised max_health keeps its hearts).
            self.apply_saved_attributes(extra.and_then(|t| t.get("attributes")))?;
            self.set_health(level.health, false)?;
            // LivingEntity.readAdditionalSaveData: internalSetAbsorptionAmount.
            self.internal_set_absorption(level.absorption)?;
            self.health.food.food = level.food;
            self.health.food.saturation = level.saturation;
            self.health.food.exhaustion = level.food_exhaustion;
            self.health.food.timer = level.food_tick_timer;
            self.flying = level.flying;
        }
        Ok(())
    }
    pub fn set_remaining_fire_ticks(&mut self, ticks: i32) {
        self.fire_ticks = if self.invulnerable {
            ticks.min(1)
        } else {
            ticks
        };
    }
    pub fn ignite_for_ticks(&mut self, ticks: i32) -> Result<()> {
        let scaled = (f64::from(ticks) * self.attribute("minecraft:burning_time")?).ceil() as i32;
        self.set_remaining_fire_ticks(self.fire_ticks.max(scaled));
        self.ticks_frozen = 0;
        Ok(())
    }

    pub fn new(resources: &MotionResources, position: Vec3) -> Result<Self> {
        // Process-owned identities determine native collection callback order.
        // Differential fixtures can replay a reference process's identities.
        let hashes: Vec<_> = resources
            .attributes
            .attributes()
            .enumerate()
            .map(|(i, _)| i as i32)
            .collect();
        let mut identity = 0i32;
        let next: Box<dyn horizon_world::attributes::live::Identities> = Box::new(move || {
            identity = identity.wrapping_add(1);
            identity
        });
        Self::with_attribute_identities(resources, position, &hashes, next)
    }

    /// LivingEntity.aiStep: speeds too small to matter stop.
    pub(super) fn drop_tiny_velocity(&mut self) {
        let v = &mut self.velocity;
        if v.x * v.x + v.z * v.z < 9.0e-6 {
            (v.x, v.z) = (0.0, 0.0);
        }
        if v.y.abs() < 0.003 {
            v.y = 0.0;
        }
    }
    /// `Entity.getTicksRequiredToFreeze`.
    pub const TICKS_REQUIRED_TO_FREEZE: i32 = 140;
    /// `Entity.getPercentFrozen`.
    pub fn percent_frozen(&self) -> f32 {
        self.ticks_frozen.min(Self::TICKS_REQUIRED_TO_FREEZE) as f32
            / Self::TICKS_REQUIRED_TO_FREEZE as f32
    }
    /// `Entity.isFullyFrozen`.
    pub fn is_fully_frozen(&self) -> bool {
        self.ticks_frozen >= Self::TICKS_REQUIRED_TO_FREEZE
    }
    /// `LivingEntity.canFreeze`: not a spectator, no freeze-immune armor, and
    /// not on fire (`Entity.canFreeze`).
    pub fn can_freeze(&self) -> bool {
        !self.spectator && !self.freeze_immune && self.fire_ticks <= 0
    }
    /// What powder snow's contextual collision asks of the player.
    pub fn powder_snow_subject(&self) -> crate::collisions::PowderSnowSubject<'static> {
        crate::collisions::PowderSnowSubject {
            fall_distance: self.fall_distance,
            leather_boots: self.leather_boots,
            ..Default::default()
        }
    }
    /// `LivingEntity.tryAddFrost`: the frozen slowdown, on anything but air.
    pub(super) fn try_add_frost(&mut self, on_air: bool) -> Result<()> {
        if on_air || self.ticks_frozen <= 0 {
            return Ok(());
        }
        let Some(key) = self.attributes.key("minecraft:movement_speed") else {
            return Ok(());
        };
        let Some(handle) = self
            .attributes
            .get_instance(Some(key))
            .map_err(attribute_error)?
        else {
            return Ok(());
        };
        let slow = -0.05f32 * self.percent_frozen();
        let modifier = Modifier::new(
            "minecraft:powder_snow",
            f64::from(slow),
            Operation::AddValue,
        )?;
        self.attributes
            .edit(&handle, |value, observer| {
                value.add_transient(modifier, observer)
            })
            .map_err(attribute_error)?;
        Ok(())
    }
    pub fn bounds(&self) -> Aabb {
        self.dimensions.bounds(self.position)
    }
    /// [`Self::attribute`] without the error and without `&mut`: the computed value, None when the
    /// body has no such attribute.
    pub fn attribute_value(&self, name: &str) -> Option<f64> {
        self.attributes.value_of(name, ValueKind::Computed).ok()
    }
    /// The computed value of the movement attribute `name`. A read: `&self`, so a caller that
    /// looks at a body it only has shared access to (the guest list's rows) need not edit it.
    pub fn attribute(&self, name: &str) -> Result<f64> {
        let key = self
            .attributes
            .key(name)
            .ok_or_else(|| format!("missing movement attribute {name}"))?;
        Ok(self
            .attributes
            .value(Some(key), ValueKind::Computed)
            .map_err(attribute_error)?)
    }
    /// `ServerPlayer.updatePlayerAttributes`: keep the creative reach bonuses
    /// on the live instances, alongside equipment and command modifiers.
    pub fn update_creative_reach(&mut self, creative: bool) {
        for (attribute, id, amount) in [
            (
                "minecraft:block_interaction_range",
                "minecraft:creative_mode_block_range",
                0.5,
            ),
            (
                "minecraft:entity_interaction_range",
                "minecraft:creative_mode_entity_range",
                2.0,
            ),
        ] {
            let Some(key) = self.attributes.key(attribute) else {
                continue;
            };
            // getAttribute creates the instance, a creative player's or not.
            if !matches!(self.attributes.get_instance(Some(key.clone())), Ok(Some(_))) {
                continue;
            }
            let has = self.attributes.has_modifier(Some(key), id).unwrap_or(false);
            if has != creative {
                let _ = self.set_modifier(attribute, id, amount, "add_value", creative);
            }
        }
    }

    /// Add (or remove) a transient attribute modifier, e.g. from equipment
    /// (`LivingEntity.collectEquipmentChanges` applying item modifiers).
    pub fn set_modifier(
        &mut self,
        attribute: &str,
        id: &str,
        amount: f64,
        operation: &str,
        present: bool,
    ) -> Result<()> {
        self.set_modifier_unclamped(attribute, id, amount, operation, present)?;
        if matches!(
            attribute,
            "minecraft:max_health" | "minecraft:max_absorption"
        ) {
            self.clamp_health_to_max()?;
        }
        Ok(())
    }
    /// `set_modifier` without the max_health clamp, for a remove-all/re-add
    /// batch that ends with one `clamp_health_to_max` (vanilla only removes
    /// the modifiers that really went away, so the hearts must survive it).
    pub fn set_modifier_unclamped(
        &mut self,
        attribute: &str,
        id: &str,
        amount: f64,
        operation: &str,
        present: bool,
    ) -> Result<()> {
        crate::living_attributes::set_modifier(
            &mut self.attributes,
            attribute,
            id,
            amount,
            operation,
            present,
        )
    }
    /// `LivingEntity.onAttributeUpdated`: a health above the new `max_health`
    /// drops to it (#8573: health_boost ending at 24/24 leaves 20), and golden
    /// hearts above the new `max_absorption` drop to that. Without anything
    /// that raises it that maximum is 0, so Absorption takes its hearts along.
    pub fn clamp_health_to_max(&mut self) -> Result<()> {
        let max = self.attribute("minecraft:max_health")? as f32;
        if self.health.health() > max {
            self.set_health(max, false)?;
        }
        let max = self.attribute("minecraft:max_absorption")? as f32;
        if self.health.absorption() > max {
            self.set_health(max, true)?;
        }
        Ok(())
    }
    /// `AttributeMap.pack` in `AttributeInstance.Packed.LIST_CODEC`'s form: the
    /// player's `attributes` list (LivingEntity.addAdditionalSaveData), each
    /// instance's id, base and permanent modifiers.
    pub fn saved_attributes(&self) -> horizon_core::nbt::Tag {
        self.packed_attributes(true)
    }
    /// `ServerPlayer.restoreFrom`: the attributes a player's new body takes
    /// over from the old one. A body that comes back from a death takes the
    /// base values only (`assignBaseValues`); the same player in another
    /// level (`ServerPlayer.teleport`) is the same entity, with its permanent
    /// modifiers too (`restoreAll`, `assignPermanentModifiers`). A scale of
    /// 0.1 is still 0.1 after a respawn or a trip through a portal (#3684).
    pub fn carried_attributes(&self, restore_all: bool) -> horizon_core::nbt::Tag {
        self.packed_attributes(restore_all)
    }
    pub(super) fn packed_attributes(&self, modifiers: bool) -> horizon_core::nbt::Tag {
        horizon_core::nbt::Tag::List(crate::living_attributes::pack(&self.attributes, modifiers))
    }
    /// `AttributeMap.apply` of a saved `attributes` list
    /// (LivingEntity.readAdditionalSaveData): each known attribute takes its
    /// saved base and permanent modifiers; unknown ones are skipped.
    pub fn apply_saved_attributes(&mut self, saved: Option<&horizon_core::nbt::Tag>) -> Result<()> {
        crate::living_attributes::apply_saved(&mut self.attributes, saved)
    }
    pub(super) fn movement_speed_instance(
        &mut self,
    ) -> Result<Option<horizon_world::attributes::live::Handle>> {
        let key = self
            .attributes
            .key("minecraft:movement_speed")
            .ok_or("missing movement speed")?;
        Ok(self
            .attributes
            .get_instance(Some(key))
            .map_err(attribute_error)?)
    }

    /// `Player.readAdditionalSaveData`: the movement speed's base is the abilities' walking speed.
    pub fn set_walking_speed_base(&mut self, speed: f32) -> Result<()> {
        let handle = self
            .movement_speed_instance()?
            .ok_or("player has no movement speed")?;
        self.attributes
            .edit(&handle, |value, observer| {
                value.set_base_value(f64::from(speed), observer)
            })
            .map_err(attribute_error)?;
        Ok(())
    }
    pub fn set_sprinting(&mut self, sprinting: bool) -> Result<()> {
        self.sprinting = sprinting;
        self.set_sprint_modifier(sprinting)
    }
    /// The movement speed's `minecraft:sprinting` modifier alone, the flag left as it is:
    /// `ClientPacketListener.handleUpdateAttributes` takes the server's modifiers as sent, so a
    /// client can sprint without it.
    pub fn set_sprint_modifier(&mut self, sprinting: bool) -> Result<()> {
        let handle = self
            .movement_speed_instance()?
            .ok_or("player has no movement speed")?;
        let modifier = Modifier::new(
            "minecraft:sprinting",
            f64::from(0.3_f32),
            Operation::AddMultipliedTotal,
        )?;
        self.attributes
            .edit(&handle, |value, observer| {
                value.remove(modifier.id(), observer)?;
                if sprinting {
                    value.add_transient(modifier, observer)?;
                }
                Ok(())
            })
            .map_err(attribute_error)?;
        Ok(())
    }
    /// Whether the movement speed has the `minecraft:sprinting` modifier.
    pub fn has_sprint_modifier(&self) -> bool {
        let Some(key) = self.attributes.key("minecraft:movement_speed") else {
            return false;
        };
        self.attributes
            .lookup(Some(&key))
            .and_then(|h| self.attributes.instance(&h).ok())
            .is_some_and(|i| {
                i.modifiers()
                    .iter()
                    .any(|m| m.id() == "minecraft:sprinting")
            })
    }
    /// Local input sprint phase (`LocalPlayer.aiStep`'s sprint decisions).
    /// Vehicle bindings remain separate; hunger, flight, water, collision, the
    /// item in use and blindness use this actor's actual state.
    pub fn sprint_input_tick(&mut self, keys: crate::sprint::Keys) -> Result<()> {
        self.sprint_input_tick_with_window(keys, 7)
    }
    /// The same phase with Java's `Options.sprintWindow` value.
    pub fn sprint_input_tick_with_window(
        &mut self,
        keys: crate::sprint::Keys,
        sprint_window: i32,
    ) -> Result<()> {
        let conditions = self.sprint_conditions();
        self.run_sprint_tick(keys, conditions, sprint_window)
    }
    /// The same phase for a passenger: `LocalPlayer.isSprintingPossible` asks the
    /// vehicle's `canSprint` and this client's authority there, not food.
    pub fn sprint_input_tick_riding(
        &mut self,
        keys: crate::sprint::Keys,
        sprint_window: i32,
        vehicle_can_sprint: bool,
        vehicle_local: bool,
    ) -> Result<()> {
        let conditions = crate::sprint::Conditions {
            passenger: true,
            vehicle_can_sprint,
            vehicle_local,
            ..self.sprint_conditions()
        };
        self.run_sprint_tick(keys, conditions, sprint_window)
    }
    pub(super) fn sprint_conditions(&self) -> crate::sprint::Conditions {
        self.sprint_conditions_for_swim(
            self.fluids.was_touching_water,
            self.is_under_water(),
            self.is_eye_in_fluid(WATER),
        )
    }
    pub(super) fn sprint_conditions_for_swim(
        &self,
        in_water: bool,
        was_under_water: bool,
        swimmable_eye: bool,
    ) -> crate::sprint::Conditions {
        crate::sprint::Conditions {
            sprinting: self.sprinting,
            mobility_restricted: self.mobility_restricted,
            enough_food: self.health.food.has_enough_food(),
            may_fly: self.may_fly,
            flying: self.flying,
            // Entity.isInShallowWater calls LocalPlayer.isUnderWater (previous eyes).
            shallow_water: in_water && !was_under_water,
            fall_flying: self.fall_flying,
            on_ground: self.ground.on_ground,
            horizontal_collision: self.collision.horizontal,
            minor_horizontal_collision: self.collision.minor,
            slow_item: self.item_use_slows_sprint,
            moving_slowly: self.moving_slowly_in(in_water),
            in_water,
            // LocalPlayer.canStartSprinting checks isEyeInFluid(SWIMMABLE) now.
            under_water: swimmable_eye,
            swimming: self.swimming,
            ..Default::default()
        }
    }
    pub(super) fn run_sprint_tick(
        &mut self,
        keys: crate::sprint::Keys,
        conditions: crate::sprint::Conditions,
        sprint_window: i32,
    ) -> Result<()> {
        // The sprint setter edits attributes and flags, independent of local
        // keyboard history. Retain the input prefix even if that setter fails.
        let mut state = self.sprint_input;
        let result = state.tick(keys, conditions, sprint_window.clamp(0, 10), |value| {
            self.set_sprinting(value)
        });
        self.sprint_input = state;
        result
    }
    pub(super) fn remove_frost(&mut self) -> Result<()> {
        // Native removeFrost obtains the instance even when no modifier exists.
        // Pure value lookup would miss lazy creation and its pending updates.
        if let Some(handle) = self.movement_speed_instance()? {
            self.attributes
                .edit(&handle, |value, observer| {
                    value.remove("minecraft:powder_snow", observer)
                })
                .map_err(attribute_error)?;
        }
        Ok(())
    }
}
