//! Hunger and regeneration over the resident player's actual health, damage,
//! attribute and exhaustion storage. Starvation borrows the same FoodData that
//! is mid-tick, preserving damage callbacks and the following timer reset.
use crate::{
    Result,
    health::{
        Attributes, DamageLevel, Environment, HealthEvent, HealthResources, HealthRules, State,
        Updates,
    },
    motion::{MotionEvent, PlayerMotion},
};
use horizon_world::native_load_context::LoopContext;
use horizon_world::{
    food::{Difficulty, FoodData, FoodWorld},
    player_health::{PlayerAttributeHealth, PlayerFloatIds},
    server_player_combat::ServerPlayerCombat,
    synced_floats::SyncedFloats,
};

/// A living entity is about to heal. Mods may change the amount or cancel.
/// `entity` identifies the affected entity and `living` lends a read-only live view of it.
#[inline(never)]
pub fn native_living_heal(
    context: &LoopContext,
    entity: u32,
    living: &dyn mod_api::LivingEntityView,
    amount: &mut f32,
    cancel: &mut bool,
) {
    crate::native_client_hooks::living_heal(context, entity, living, amount, cancel);
}

/// A living entity healed by `amount` for `cause` (`living_heal_cause`, listen only).
#[inline(never)]
pub fn native_living_heal_cause(context: &LoopContext, entity: u32, cause: &str, amount: f32) {
    crate::native_client_hooks::living_heal_cause(context, entity, cause, amount);
}

impl PlayerMotion {
    /// Player.causeFoodExhaustion: creative and spectator abilities suppress
    /// exhaustion from movement, attacks and effects.
    pub fn cause_food_exhaustion(&mut self, amount: f32) {
        if !self.invulnerable && !self.spectator {
            self.health.food.add_exhaustion(amount);
        }
    }

    /// ServerPlayer.tickRegeneration, dispatched from Player.aiStep before
    /// inventory and living movement. The separately invoked food tick follows
    /// movement in ServerPlayer.doTick.
    pub fn peaceful_regeneration(
        &mut self,
        context: &LoopContext,
        rules: HealthRules,
    ) -> Result<()> {
        if !crate::gameplay_knobs::peaceful_regeneration_applies(rules.difficulty)
            || !rules.natural_regeneration
        {
            return Ok(());
        }
        if self.health.tick_count % 20 == 0 {
            let health = self.health.health();
            let maximum = self.attribute("minecraft:max_health")? as f32;
            if health < maximum {
                let mut amount = 1.0;
                let mut cancel = false;
                let view = crate::health::LiveEntityView::player(self, None);
                native_living_heal(
                    context,
                    self.entity_id as u32,
                    &view,
                    &mut amount,
                    &mut cancel,
                );
                if !cancel {
                    let h = &mut self.health;
                    let mut observer = Updates(&mut self.events);
                    PlayerAttributeHealth::new(
                        &mut self.attributes,
                        &mut h.data,
                        h.ids,
                        h.dead,
                        &mut observer,
                    )?
                    .heal(amount)?;
                    native_living_heal_cause(
                        context,
                        self.entity_id as u32,
                        "regeneration",
                        amount,
                    );
                }
            }
            let saturation = self.health.food.saturation;
            if saturation < 20.0 {
                self.health.food.saturation = saturation + 1.0;
            }
        }
        if self.health.tick_count % 10 == 0 && self.health.food.needs_food() {
            self.health.food.food = self.health.food.food.wrapping_add(1);
        }
        Ok(())
    }
    /// Whether `FoodData.tick` would do nothing but `timer = 0` this tick: no exhaustion to pay (at most 4),
    /// food left (the starvation branch is for food at 0 or below), and no healing to count (natural
    /// regeneration off, or the health not below a maximum that is current: its attribute instance is not
    /// dirty, so `can_heal_naturally`'s read recomputes nothing, or the health at 0 or below or NaN, which
    /// `can_heal_naturally` answers false before it reads the maximum). False whenever the full tick has
    /// anything to do or to read.
    fn food_tick_idle(&self, rules: HealthRules) -> bool {
        let food = &self.health.food;
        // `exhaustion > 4.0` is false for NaN too, as in `FoodData::tick`.
        if food.exhaustion > 4.0 || food.food <= 0 {
            return false;
        }
        if !rules.natural_regeneration {
            return true;
        }
        let Ok(health) = self.health.data.get(self.health.ids.health) else {
            return false;
        };
        if health <= 0.0 || health.is_nan() {
            return true;
        }
        self.attributes
            .clean_value_of("minecraft:max_health")
            .is_some_and(|max| {
                // Incomparable (a NaN maximum) is not Less, as `can_heal_naturally`'s `<` answers false there.
                health.partial_cmp(&(max as f32)) != Some(std::cmp::Ordering::Less)
            })
    }
    /// `FoodData.tick` in `level`, where starvation hurts.
    pub fn food_tick(
        &mut self,
        context: &LoopContext,
        level: &mut DamageLevel<'_>,
        resources: &HealthResources,
        rules: HealthRules,
    ) -> Result<()> {
        if self.client_side {
            return Ok(());
        }
        if self.food_tick_idle(rules) {
            self.health.food.timer = 0;
            return Ok(());
        }
        self.food_tick_full(context, level, resources, rules)
    }
    /// `food_tick` without the idle shortcut (the reference a test compares it with).
    pub(crate) fn food_tick_full(
        &mut self,
        context: &LoopContext,
        level: &mut DamageLevel<'_>,
        resources: &HealthResources,
        rules: HealthRules,
    ) -> Result<()> {
        let victim = self.victim();
        let h = &mut self.health;
        let mut world = TickWorld {
            context,
            level: level.reborrow(),
            entity: self.entity_id,
            victim,
            resources,
            rules,
            invulnerable: self.invulnerable || self.spectator,
            client_loaded: self.client_loaded,
            attributes: &mut self.attributes,
            data: &mut h.data,
            ids: h.ids,
            hurt: &mut h.hurt,
            hurt_animation_time: &mut h.hurt_animation_time,
            dead: &mut h.dead,
            sync_velocity: &mut h.sync_velocity,
            totem_ready: &mut h.totem_ready,
            totem_off_hand: h.totem_off_hand,
            totem_used: &mut h.totem_used,
            totem_item: &mut h.totem_item,
            game_time: h.game_time,
            events: &mut self.events,
            status: &self.status,
            random: &mut self.random,
            shoulders_to_remove: false,
        };
        let result = h.food.tick(&mut world);
        // `FoodData.tick`'s starvation `hurtServer` reached offset 48:
        // record it on the body for the game's shoulder step this tick
        // (the food tick runs after that tick's shoulder poll).
        let shoulders = world.shoulders_to_remove;
        result?;
        if shoulders {
            self.shoulder_removal_pending = true;
        }
        Ok(())
    }
}
struct TickWorld<'a> {
    context: &'a LoopContext,
    level: DamageLevel<'a>,
    entity: i32,
    victim: crate::health::Victim,
    resources: &'a HealthResources,
    rules: HealthRules,
    invulnerable: bool,
    client_loaded: bool,
    attributes: &'a mut Attributes,
    data: &'a mut SyncedFloats,
    ids: PlayerFloatIds,
    hurt: &'a mut State,
    hurt_animation_time: &'a mut i32,
    dead: &'a mut bool,
    sync_velocity: &'a mut bool,
    /// Hand death-protection state for the starvation hurt, as ordinary hits
    /// read it (`PlayerHealth.totem_ready`/`totem_off_hand`): a hand-held
    /// protector fires `living_use_totem`, and only empty hands reach the
    /// `living_death_protection` fallback.
    totem_ready: &'a mut bool,
    totem_off_hand: bool,
    /// Where a fired protector is handed back, as ordinary hits do.
    totem_used: &'a mut bool,
    totem_item: &'a mut Option<crate::items::ItemStack>,
    game_time: i64,
    events: &'a mut Vec<MotionEvent>,
    /// Resistance, fire resistance and armor protection (effects.rs): the
    /// starvation hurt is a `LivingEntity.hurtServer` like any other, so its
    /// `onMobHurt` (Infested) and magic absorb see them.
    /// Borrowed: the food tick runs for every player every tick, and only
    /// a starvation hurt needs its own copy.
    status: &'a crate::effects::StatusFlags,
    random: &'a mut horizon_core::random::EntityRandom,
    /// A starvation hurt reached `removeEntitiesOnShoulder` (offset 48).
    shoulders_to_remove: bool,
}
impl FoodWorld for TickWorld<'_> {
    type Error = Box<dyn std::error::Error>;
    type Level = ();
    fn level(&mut self, _: &mut FoodData) -> Result<()> {
        Ok(())
    }
    fn difficulty(&mut self, _: (), _: &mut FoodData) -> Result<Difficulty> {
        Ok(crate::gameplay_knobs::food_difficulty(
            self.rules.difficulty,
        ))
    }
    fn natural_regeneration(&mut self, _: (), _: &mut FoodData) -> Result<bool> {
        Ok(self.rules.natural_regeneration)
    }
    fn can_heal_naturally(&mut self, _: &mut FoodData) -> Result<bool> {
        let health = self
            .data
            .get(self.ids.health)
            .expect("validated health field");
        if health <= 0.0 || health.is_nan() {
            return Ok(false);
        }
        let max_health = self
            .attributes
            .value_of(
                "minecraft:max_health",
                horizon_world::attribute_map::ValueKind::Computed,
            )
            .map_err(|e| std::io::Error::other(format!("player health attribute lookup: {e:?}")))?
            as f32;
        Ok(health < max_health)
    }
    fn heal_naturally(&mut self, _: &mut FoodData, mut amount: f32) -> Result<()> {
        let mut cancel = false;
        let health = self
            .data
            .get(self.ids.health)
            .expect("validated health field");
        let absorption = self
            .data
            .get(self.ids.absorption)
            .expect("validated absorption field");
        let view = crate::health::LiveEntityView::player_parts(
            self.entity as u32,
            health,
            absorption,
            self.attributes,
            &self.status.active_effects,
        );
        native_living_heal(
            self.context,
            self.entity as u32,
            &view,
            &mut amount,
            &mut cancel,
        );
        if cancel {
            return Ok(());
        }
        let mut observer = Updates(self.events);
        PlayerAttributeHealth::new(
            self.attributes,
            self.data,
            self.ids,
            *self.dead,
            &mut observer,
        )?
        .heal_naturally(amount)?;
        native_living_heal_cause(self.context, self.entity as u32, "satiated", amount);
        Ok(())
    }
    fn health(&mut self, _: &mut FoodData) -> Result<f32> {
        Ok(self
            .data
            .get(self.ids.health)
            .expect("validated health field"))
    }
    fn hurt_starvation(&mut self, _: (), food: &mut FoodData, amount: f32) -> Result<()> {
        let id = self
            .resources
            .damage
            .id("minecraft:starve")
            .expect("validated starvation source");
        let mut environment = Environment {
            level: self.level.reborrow(),
            invulnerability_checked: None,
            can_harm_player: true,
            entity: self.entity,
            victim: self.victim,
            causing: 0,
            invulnerable: self.invulnerable,
            permanently_invulnerable: false,
            invulnerable_time: false,
            creative_source: false,
            client_loaded: self.client_loaded,
            rules: self.rules,
            source: self
                .resources
                .damage
                .source::<()>(id, None, None, None)
                .expect("validated starvation source"),
            weapon: None,
            random: self.random,
            living_cause: false,
            events: self.events,
            dead: self.dead,
            sync_velocity: self.sync_velocity,
            game_time: self.game_time,
            status: std::borrow::Cow::Owned(self.status.clone()),
            helmet: false,
            blocking: None,
            blocked: 0.0,
            shield_damage: 0,
            blocking_item_used: false,
            fully_blocked: false,
            block_sound: false,
            knocked: false,
            totem: *self.totem_ready,
            totem_off_hand: self.totem_off_hand,
            totem_fired: false,
            totem_item: None,
            canceled: false,
            dealt: 0.0,
            shoulders_to_remove: false,
        };
        let hurt =
            ServerPlayerCombat::new(self.attributes, self.data, food, self.ids, &mut environment)?
                .hurt(self.hurt, amount)?;
        // Offset 48 precedes the refusal inside `super.hurtServer`, so the
        // record stands whether or not this hurt landed.
        let shoulders = environment.shoulders_to_remove;
        if shoulders {
            self.shoulders_to_remove = true;
        }
        if hurt {
            environment
                .events
                .push(MotionEvent::Health(HealthEvent::StarvationDamage(amount)));
            *self.hurt_animation_time = self.hurt.hurt_time;
        }
        if environment.totem_fired {
            *self.totem_used = true;
            *self.totem_item = environment.totem_item.take();
            *self.totem_ready = false;
        }
        Ok(())
    }
}
