//! Active status effects on mobs (`StoredEffect`, `Mob::add_effect*`, `Mob::apply_consume_effect`, healing).
use super::{Damage, DamageKind, Mob, Species, armor, finalize, stored_effect};
use crate::health::DamageLevel;
use horizon_core::random::RandomSource;
use horizon_world::native_load_context::LoopContext;

/// A mob's stored active effect with its registry index resolved once at creation.
#[derive(Clone, Copy, Debug)]
pub struct StoredEffect {
    pub id: &'static str,
    pub duration: i32,
    pub amplifier: i32,
    pub registry_index: Option<usize>,
    /// `MobEffectInstance.showIcon`, kept apart from the particle flag: the saved `show_icon`.
    pub show_icon: bool,
    /// Temporary slot stamp used during `tick_effects` to track this entry across callbacks.
    pub(crate) pass_slot: Option<usize>,
}
impl PartialEq for StoredEffect {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.duration == other.duration
            && self.amplifier == other.amplifier
            && self.registry_index == other.registry_index
            && self.show_icon == other.show_icon
    }
}
impl StoredEffect {
    /// `new MobEffectInstance(effect, duration, amplifier)`: its icon shows.
    pub fn new(id: &'static str, duration: i32, amplifier: i32) -> Self {
        Self {
            id,
            duration,
            amplifier,
            registry_index: horizon_client_core::potions::effect(id).map(|def| def.index),
            show_icon: true,
            pass_slot: None,
        }
    }
    /// Copy a registered instance after an update or hidden-effect promotion, without resolving again.
    pub fn from_instance(id: &'static str, instance: &crate::effects::EffectInstance) -> Self {
        Self {
            id,
            duration: instance.duration,
            amplifier: instance.amplifier,
            registry_index: instance.registry_index,
            show_icon: instance.show_icon,
            pass_slot: None,
        }
    }
}

impl Mob {
    pub fn has_effect(&self, effect: &str) -> bool {
        self.extra.effects.iter().any(|e| e.id == effect)
    }
    /// `LivingEntity.isCurrentlyGlowing`: the Glowing effect or the `Glowing` tag (on a
    /// server's client, `glowing` holds shared flag 6 instead).
    pub fn is_currently_glowing(&self) -> bool {
        self.glowing || self.has_effect("minecraft:glowing")
    }
    /// `Entity.isInvisible`: shared flag 5.
    pub fn is_invisible(&self) -> bool {
        self.invisible
    }
    pub(crate) fn bump_effects_revision(&mut self) {
        self.effects_revision = self.effects_revision.wrapping_add(1);
    }
    /// Removes effects with their attribute modifiers (`LivingEntity.onEffectsRemoved`) and
    /// schedules the effect-status update when needed.
    pub fn retain_effects(&mut self, mut keep: impl FnMut(&StoredEffect) -> bool) -> bool {
        let before = self.extra.effects.len();
        let mut boost_removed = false;
        let mut absorption_removed = false;
        let mut removed = Vec::new();
        self.extra.effects.retain(|e| {
            let keep = keep(e);
            if !keep {
                removed.push(e.id);
            }
            boost_removed |= !keep && e.id == "minecraft:health_boost";
            absorption_removed |= !keep && e.id == "minecraft:absorption";
            keep
        });
        for effect in removed {
            finalize::remove_effect_modifiers(self, effect);
        }
        if absorption_removed {
            // LivingEntity.onAttributeUpdated clamps to the remaining maximum;
            // removing Absorption does not subtract the hearts it granted.
            self.absorption = self.absorption.min(armor::max_absorption(self));
        }
        let changed = self.extra.effects.len() != before;
        if changed {
            self.bump_effects_revision();
            let effects = &self.extra.effects;
            self.extra
                .effect_chains
                .retain(|e| effects.iter().any(|x| x.id == e.id));
            self.extra
                .hidden_effects
                .retain(|e| effects.iter().any(|x| x.id == *e));
            self.extra
                .ambient_effects
                .retain(|e| effects.iter().any(|x| x.id == *e));
        }
        if boost_removed {
            finalize::health_boost_changed(self);
        }
        self.effects_dirty |= changed;
        changed
    }
    /// Loads an effect without its attribute modifiers: `LivingEntity.readAdditionalSaveData`
    /// fills `activeEffects` alone, and the saved `attributes` hold the modifiers.
    pub fn load_effect(&mut self, effect: StoredEffect) {
        self.extra.effects.retain(|e| e.id != effect.id);
        self.extra.effects.push(effect);
        self.bump_effects_revision();
        self.effects_dirty = true;
    }
    /// `LivingEntity.addEffect` of a `MobEffectInstance` with its flags: the effect as
    /// `add_effect` has it, and `MobEffectInstance.update`'s rules for the flags of one already
    /// there: it takes the new ambient flag when the new one is not ambient or the effect
    /// changed, and always the new visibility. Returns whether the active instance or its
    /// flags changed (`MobEffectInstance.update` does not count a hidden-chain-only update).
    pub fn add_effect_with(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
        ambient: bool,
        visible: bool,
    ) -> bool {
        let effect = horizon_client_core::potions::namespaced(effect);
        let incoming = crate::effects::EffectInstance::new(effect, ticks, amplifier)
            .with_flags(ambient, visible);
        self.add_effect_instance(effect, incoming)
    }

    /// Apply an already resolved effect instance through the same update path as content input.
    pub fn add_effect_instance(
        &mut self,
        effect: &'static str,
        mut incoming: crate::effects::EffectInstance,
    ) -> bool {
        // Player instances use short vanilla names; every mob chain uses its canonical name,
        // including a weaker incoming instance saved behind the active effect.
        incoming.id = effect;
        let index = self.extra.effects.iter().position(|e| e.id == effect);
        let amplifier = incoming.amplifier;
        let (stored, changed) = StoredEffect::merge(
            index.map(|i| &self.extra.effects[i]),
            incoming,
            &mut self.extra.ambient_effects,
            &mut self.extra.hidden_effects,
            &mut self.extra.effect_chains,
        );
        if let Some(i) = index {
            self.extra.effects[i] = StoredEffect {
                pass_slot: self.extra.effects[i].pass_slot,
                ..stored
            };
        } else {
            self.extra.effects.push(stored);
            self.bump_effects_revision();
        }
        if changed {
            // LivingEntity.onEffectAdded, onEffectUpdated.
            finalize::add_effect_modifiers(self, effect, stored.amplifier);
        }
        if effect == "minecraft:absorption" {
            self.absorption = self
                .absorption
                .max(4.0 * (amplifier + 1) as f32)
                .clamp(0.0, armor::max_absorption(self));
        }
        if changed && effect == "minecraft:health_boost" {
            finalize::health_boost_changed(self);
        }
        self.effects_dirty |= changed;
        changed
    }
    /// One `ConsumeEffect` of death protection or a fox's consumed item.
    /// Damage uses the owning typed level. Teleporting and sounds belong to
    /// the consumption caller; mod-defined kinds are not applied here.
    pub fn apply_consume_effect(
        &mut self,
        level: &mut DamageLevel<'_>,
        effect: &crate::items::ConsumeEffect,
    ) {
        use crate::items::ConsumeEffect;
        match effect {
            // `LivingEntity.removeAllEffects` -> `onEffectsRemoved` ->
            // `refreshDirtyAttributes` -> `onAttributeUpdated(MAX_ABSORPTION)`:
            // the absorption amount is clamped to the remaining maximum.
            ConsumeEffect::ClearAllEffects => {
                let had_absorption = self.has_effect("minecraft:absorption");
                let had_boost = self.has_effect("minecraft:health_boost");
                self.extra.effect_chains.clear();
                let removed = std::mem::take(&mut self.extra.effects);
                if !removed.is_empty() {
                    self.bump_effects_revision();
                }
                for effect in removed {
                    finalize::remove_effect_modifiers(self, effect.id);
                }
                if had_absorption {
                    self.absorption = self.absorption.min(armor::max_absorption(self));
                }
                if had_boost {
                    finalize::health_boost_changed(self);
                }
            }
            ConsumeEffect::RemoveEffects(ids) => {
                let had_absorption = self.has_effect("minecraft:absorption");
                let had_boost = self.has_effect("minecraft:health_boost");
                let mut removed = Vec::new();
                self.extra.effects.retain(|e| {
                    let held = e.id.trim_start_matches("minecraft:");
                    let named = ids
                        .iter()
                        .any(|id| id.trim_start_matches("minecraft:") == held);
                    if named {
                        removed.push(e.id);
                    }
                    !named
                });
                if !removed.is_empty() {
                    self.bump_effects_revision();
                }
                for effect in removed {
                    finalize::remove_effect_modifiers(self, effect);
                }
                self.extra
                    .effect_chains
                    .retain(|h| self.extra.effects.iter().any(|e| e.id == h.id));
                if had_absorption && !self.has_effect("minecraft:absorption") {
                    self.absorption = self.absorption.min(armor::max_absorption(self));
                }
                if had_boost && !self.has_effect("minecraft:health_boost") {
                    finalize::health_boost_changed(self);
                }
            }
            // `ApplyStatusEffectsConsumeEffect.apply`: one random draw, even at
            // probability 1.
            ConsumeEffect::ApplyEffects {
                effects,
                probability,
            } => {
                if self.random.next_float() >= *probability {
                    return;
                }
                for spec in effects {
                    let Some(def) = horizon_client_core::potions::effect(&spec.id) else {
                        continue;
                    };
                    if def.instant {
                        match def.id {
                            "instant_damage" | "instant_health" => {
                                // Java masks the shift to five bits.
                                let amp = spec.amplifier as u32;
                                if (def.id == "instant_damage") != self.kind.flags.undead {
                                    // `DamageSources.magic()` has no entities, even
                                    // inside the hit that triggered death protection.
                                    self.damage(
                                        &mut level
                                            .reborrow()
                                            .attacked_by(&crate::health::NO_ATTACK),
                                        6i32.wrapping_shl(amp) as f32,
                                        Damage::of(DamageKind::Magic),
                                    );
                                } else {
                                    let amount = 4i32.wrapping_shl(amp).max(0) as f32;
                                    // No owning loop is lent to a DamageLevel yet. Keep this
                                    // component's instant healing vanilla-only, not deferred.
                                    if self.health > 0.0 {
                                        self.health = (self.health + amount)
                                            .clamp(0.0, self.attrs.max_health);
                                    }
                                }
                            }
                            _ => {}
                        }
                    } else {
                        self.add_effect(def.id, spec.duration, spec.amplifier);
                    }
                }
            }
            _ => {}
        }
    }
    /// `LivingEntity.heal`, with the native heal hook.
    pub fn heal(&mut self, context: &LoopContext, mut amount: f32) {
        let mut cancel = false;
        let view = crate::health::LiveEntityView::mob(self, context.attributes());
        crate::hunger::native_living_heal(context, self.id, &view, &mut amount, &mut cancel);
        if !cancel && self.health > 0.0 {
            self.health = (self.health + amount).clamp(0.0, self.attrs.max_health);
            crate::hunger::native_living_heal_cause(context, self.id, "other", amount);
        }
    }
    /// `HealOrHarmMobEffect.applyInstantenousEffect`: a harming effect hurts a
    /// living mob (6 << amplifier, magic) and heals an undead one, a healing effect
    /// the reverse (4 << amplifier), both scaled by `scale`.
    pub fn apply_heal_or_harm(
        &mut self,
        context: &LoopContext,
        level: &mut DamageLevel<'_>,
        harm: bool,
        inverted: bool,
        amplifier: i32,
        scale: f64,
    ) {
        let shift = amplifier as u32;
        if harm != inverted {
            self.damage(
                level,
                (scale * f64::from(6i32.wrapping_shl(shift))) as i32 as f32,
                Damage::of(DamageKind::Magic),
            );
        } else {
            let heal = (scale * f64::from(4i32.wrapping_shl(shift).max(0))) as i32 as f32;
            self.heal(context, heal);
        }
    }
    /// `LivingEntity.canBeAffected`: whether an effect of this kind may be added at
    /// all, asked by `addEffect` before it stores anything. In 26.4 each effect that
    /// some types refuse has its own `immune_to_*` entity type tag, and the method
    /// is final: `immune_to_infested` is a silverfish, `immune_to_freezing` a polar
    /// bear, a snow golem and `#minecraft:undead`, `immune_to_oozing` a slime,
    /// `immune_to_regeneration` `#minecraft:undead`, `immune_to_poison` the undead,
    /// a spider, a cave spider and both nautiluses, `immune_to_wither` a wither and
    /// a wither skeleton, and `immune_to_weakness` a parched.
    pub fn can_be_affected(&self, effect: &'static str) -> bool {
        let effect = horizon_client_core::potions::namespaced(effect);
        let undead = self.kind.flags.undead;
        let refused = match effect {
            "minecraft:infested" => self.species() == Species::Silverfish,
            "minecraft:freezing" => {
                undead || matches!(self.species(), Species::PolarBear | Species::SnowGolem)
            }
            "minecraft:oozing" => self.species() == Species::Slime,
            "minecraft:regeneration" => undead,
            "minecraft:poison" => {
                undead
                    || matches!(
                        self.species(),
                        Species::Spider
                            | Species::CaveSpider
                            | Species::Nautilus
                            | Species::ZombieNautilus
                    )
            }
            "minecraft:wither" => {
                matches!(self.species(), Species::Wither | Species::WitherSkeleton)
            }
            "minecraft:weakness" => self.species() == Species::Parched,
            _ => false,
        };
        !refused
    }
    /// `WitherBoss.addEffect` returns false for every effect, whatever `canBeAffected` answers.
    pub fn refuses_every_effect(&self) -> bool {
        self.species() == Species::Wither
    }
    /// `LivingEntity.addEffect` of a whole `MobEffectInstance`, as a potion's contents give it
    /// (drunk, splashed or on a tipped arrow): refused where [`Mob::add_effect`] refuses, else
    /// added with the instance's own ambient, particle and icon flags.
    pub fn add_effect_from(
        &mut self,
        effect: &'static str,
        instance: crate::effects::EffectInstance,
    ) -> bool {
        let effect = horizon_client_core::potions::namespaced(effect);
        if self.refuses_every_effect() || !self.can_be_affected(effect) {
            return false;
        }
        self.add_effect_instance(effect, instance)
    }
    pub fn add_effect(&mut self, effect: &'static str, ticks: i32, amplifier: i32) {
        let effect = horizon_client_core::potions::namespaced(effect);
        // LivingEntity.addEffect: an effect the mob refuses is never added, so it
        // never joins the list the client draws or an effect tick reads.
        if self.refuses_every_effect() || !self.can_be_affected(effect) {
            return;
        }
        let had = self
            .extra
            .effects
            .iter()
            .find(|e| e.id == effect)
            .map(|e| e.show_icon);
        let ambient = self.extra.ambient_effects.contains(&effect);
        let hidden = self.extra.hidden_effects.contains(&effect);
        self.add_effect_with(effect, ticks, amplifier, false, true);
        // The basic overload changes the chain, not the existing active flags.
        if let Some(show_icon) = had {
            if let Some(e) = self.extra.effects.iter_mut().find(|e| e.id == effect) {
                e.show_icon = show_icon;
            }
            stored_effect::set_effect_flag(&mut self.extra.ambient_effects, effect, ambient);
            stored_effect::set_effect_flag(&mut self.extra.hidden_effects, effect, hidden);
        }
    }
}
