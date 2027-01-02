use crate::game::{Game, commands::Target};
use horizon_client::{
    brewing::{self, namespaced},
    command::{CommandError, Context},
    effects::EffectInstance,
    mobs::finalize,
    text::Text,
};
use horizon_gameplay::commands::{
    effects::{EffectsHost, HandEnchant},
    host::{CommandHost, R},
};

/// The game with the entities `/effect` or `/enchant` acts on.
pub(in crate::game) struct EffectsTargets<'a, 'g> {
    pub(in crate::game) game: &'a mut Game<'g>,
    pub(in crate::game) targets: Vec<Target>,
}

impl<'a, 'g> EffectsTargets<'a, 'g> {
    pub(in crate::game) fn new(game: &'a mut Game<'g>) -> Self {
        Self {
            game,
            targets: Vec::new(),
        }
    }
    /// Run `f` in the level of the `index`th target when that is not the level in place.
    fn elsewhere<R>(
        &mut self,
        index: usize,
        f: impl FnOnce(&mut EffectsTargets) -> R,
    ) -> Option<R> {
        let target = self.targets[index];
        self.game.in_other_level(target, |game| {
            f(&mut EffectsTargets {
                game,
                targets: vec![target],
            })
        })
    }
}

impl CommandHost for EffectsTargets<'_, '_> {
    fn error(&self, key: &str, args: &[&dyn std::fmt::Display]) -> CommandError {
        <Game as CommandHost>::error(self.game, key, args)
    }
    fn feedback(&mut self, message: Text) {
        Game::feedback(self.game, message);
    }
    fn feedback_unbroadcast(&mut self, message: Text) {
        Game::feedback_unbroadcast(self.game, message);
    }
}

impl EffectsHost for EffectsTargets<'_, '_> {
    fn tag_entries(&self, registry: &str, tag: &str) -> Vec<String> {
        self.game.tag_entries(registry, tag)
    }
    fn select_living_targets(&mut self, ctx: &Context) -> R<usize> {
        self.targets = if ctx.get("targets").is_some() {
            self.game.entities(ctx, "targets", false)?
        } else {
            vec![self.game.implied(false)?]
        };
        Ok(self.targets.len())
    }
    fn select_enchant_targets(&mut self, ctx: &Context) -> R<usize> {
        self.targets = self.game.entities(ctx, "targets", false)?;
        Ok(self.targets.len())
    }
    fn target_name(&mut self, index: usize) -> Text {
        let t = self.targets[index];
        self.game.where_held(t, |g| g.target_name(t))
    }
    fn give_effect(
        &mut self,
        index: usize,
        effect_id: &'static str,
        duration: i32,
        amplifier: i32,
        particles: bool,
    ) -> bool {
        if let Some(done) = self.elsewhere(index, |host| {
            host.give_effect(0, effect_id, duration, amplifier, particles)
        }) {
            return done;
        }
        let t = self.targets[index];
        match t {
            Target::Player | Target::Guest(_) => {
                // `new MobEffectInstance(effect, duration, amplifier, false, particles)`.
                let instance = EffectInstance::new(effect_id, duration, amplifier)
                    .with_flags(false, particles);
                self.game
                    .for_player(t, |g| g.add_player_effect_by(instance, "command"))
                    .unwrap_or(false)
            }
            Target::Mob(id) => {
                let kind = self
                    .game
                    .mobs
                    .iter()
                    .find(|m| m.id == id && !m.removed && !m.refuses_every_effect())
                    .map(|m| m.kind.id.clone());
                let name = namespaced(effect_id);
                if kind.is_none()
                    || !self.game.can_be_affected(
                        Some(id as i32),
                        kind.as_deref().unwrap_or_default(),
                        name,
                    )
                {
                    false
                } else {
                    match self.game.mobs.iter_mut().find(|m| m.id == id) {
                        Some(m) => {
                            let new = !m.has_effect(name);
                            let changed =
                                m.add_effect_with(name, duration, amplifier, false, particles);
                            if new
                                && changed
                                && let Some(sound) = crate::game::potions::sound_on_added(name)
                            {
                                let at = [m.position.x, m.position.y, m.position.z];
                                self.game.audio.play(sound, Some(at), 1.0, 1.0);
                            }
                            self.game
                                .mod_effect_added(name, Some(id as i32), amplifier, new);
                            self.game.effect_added_detail(
                                name,
                                Some(id as i32),
                                amplifier,
                                duration,
                                new,
                                "command",
                            );
                            changed
                        }
                        None => false,
                    }
                }
            }
            Target::Stand(stand_id) => {
                let name = namespaced(effect_id);
                let Some(idx) = self.game.armor_stands.iter().position(|a| a.id == stand_id) else {
                    return false;
                };
                if !self
                    .game
                    .can_be_affected(Some(stand_id as i32), "minecraft:armor_stand", name)
                {
                    return false;
                }
                let incoming =
                    EffectInstance::new(name, duration, amplifier).with_flags(false, particles);
                let (changed, new, at) = {
                    let stand = &mut self.game.armor_stands[idx];
                    let new = !stand.effects.iter().any(|e| e.id == name);
                    let changed = stand.add_effect(name, incoming);
                    (
                        changed,
                        new,
                        [stand.position.x, stand.position.y, stand.position.z],
                    )
                };
                let absorption_grant = (name == "minecraft:absorption").then_some(amplifier);
                if changed || absorption_grant.is_some() {
                    self.game
                        .sync_stand_effect_modifiers(stand_id, absorption_grant);
                }
                if new
                    && changed
                    && let Some(sound) = crate::game::potions::sound_on_added(name)
                {
                    self.game.audio.play(sound, Some(at), 1.0, 1.0);
                }
                self.game
                    .mod_effect_added(name, Some(stand_id as i32), amplifier, new);
                self.game.effect_added_detail(
                    name,
                    Some(stand_id as i32),
                    amplifier,
                    duration,
                    new,
                    "command",
                );
                changed
            }
            _ => false,
        }
    }
    fn clear_all_effects(&mut self, index: usize) -> bool {
        if let Some(done) = self.elsewhere(index, |host| host.clear_all_effects(0)) {
            return done;
        }
        let t = self.targets[index];
        match t {
            Target::Player | Target::Guest(_) => self
                .game
                .for_player(t, |g| g.remove_player_effects(None))
                .unwrap_or(false),
            Target::Mob(id) => self
                .game
                .mobs
                .iter_mut()
                .find(|m| m.id == id)
                .is_some_and(|m| m.retain_effects(|_| false)),
            Target::Stand(id) => {
                let removed = self
                    .game
                    .armor_stands
                    .iter_mut()
                    .find(|a| a.id == id)
                    .is_some_and(|a| a.retain_effects(|_| false));
                if removed {
                    self.game.sync_stand_effect_modifiers(id, None);
                }
                removed
            }
            _ => false,
        }
    }
    fn clear_effects(&mut self, index: usize, effects: &[&'static brewing::EffectDef]) -> i32 {
        if let Some(done) = self.elsewhere(index, |host| host.clear_effects(0, effects)) {
            return done;
        }
        let t = self.targets[index];
        match t {
            Target::Player | Target::Guest(_) => effects
                .iter()
                .filter(|e| {
                    self.game
                        .for_player(t, |g| g.remove_player_effects(Some(e.index)))
                        .unwrap_or(false)
                })
                .count() as i32,
            Target::Mob(id) => {
                let mut removed = 0;
                for e in effects {
                    if let Some(m) = self.game.mobs.iter_mut().find(|m| m.id == id)
                        && m.retain_effects(|x| x.id != namespaced(e.id))
                    {
                        removed += 1;
                    }
                }
                removed
            }
            Target::Stand(id) => {
                let mut removed = 0;
                for e in effects {
                    let name = namespaced(e.id);
                    if let Some(a) = self.game.armor_stands.iter_mut().find(|a| a.id == id)
                        && a.retain_effects(|x| x.id != name)
                    {
                        removed += 1;
                    }
                }
                // `LivingEntity.onEffectsRemoved`: reconcile modifiers once after all
                // requested effects are removed so intermediate states cannot clamp health.
                if removed != 0 {
                    self.game.sync_stand_effect_modifiers(id, None);
                }
                removed
            }
            _ => 0,
        }
    }
    fn enchantment_max_level(&self, id: &str) -> Option<i32> {
        self.game
            .stations()
            .enchantments
            .get(id)
            .map(|def| def.max_level as i32)
    }
    fn enchantment_full_name(&self, id: &str, level: u32) -> (String, bool) {
        self.game.res.stations().enchantments.full_name(id, level)
    }
    fn enchant_target(&mut self, index: usize, id: &str, level: i32) -> Option<HandEnchant> {
        if let Some(done) = self.elsewhere(index, |host| host.enchant_target(0, id, level)) {
            return done;
        }
        let t = self.targets[index];
        match t {
            Target::Player | Target::Guest(_) => {
                self.game.for_player(t, |g| g.enchant_main_hand(id, level))
            }
            Target::Mob(mob) => {
                let idx = self
                    .game
                    .mobs
                    .iter()
                    .position(|m| m.id == mob && !m.removed)?;
                let outcome = match finalize::item_stack(&self.game.mobs[idx], finalize::MAINHAND) {
                    None => HandEnchant::Itemless,
                    Some(mut stack) => {
                        let outcome = self.game.enchant_stack(&mut stack, id, level);
                        if matches!(outcome, HandEnchant::Applied) {
                            finalize::set_item_stack(
                                &mut self.game.mobs[idx],
                                finalize::MAINHAND,
                                stack,
                            );
                        }
                        outcome
                    }
                };
                Some(outcome)
            }
            Target::Stand(stand) => {
                let idx = self.game.armor_stands.iter().position(|a| a.id == stand)?;
                let outcome = match self.game.armor_stands[idx]
                    .equipment
                    .get(finalize::MAINHAND)
                    .cloned()
                {
                    None => HandEnchant::Itemless,
                    Some(mut stack) => {
                        let outcome = self.game.enchant_stack(&mut stack, id, level);
                        if matches!(outcome, HandEnchant::Applied) {
                            self.game.armor_stands[idx]
                                .equipment
                                .set(finalize::MAINHAND, Some(stack));
                        }
                        outcome
                    }
                };
                Some(outcome)
            }
            _ => Some(HandEnchant::NonLiving),
        }
    }
}
