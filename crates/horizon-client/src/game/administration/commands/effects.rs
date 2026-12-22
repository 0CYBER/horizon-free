//! `/effect` (EffectCommands) and `/enchant` (EnchantCommand).
use super::{Arg, CommandError, Context, Game, R, Target, err, texts};
use horizon_client::{
    brewing::{self, namespaced},
    effects::EffectInstance,
    items::ItemStack,
    mobs::finalize,
    text::{self, Style, Text},
};

/// `CommandResponseTracker` over targets (26.4): every selected target is
/// tracked with the count of effects applied to (or removed from) it; the
/// total is the command's result, and the success messages and the failure
/// dispatch (`ElementType.NON_ZERO` for feedback, `ANY` for the give/clear
/// errors) read the tracked and the non-zero counts from it.
#[derive(Default)]
struct Tracker {
    total: i32,
    tracked: Vec<(Target, i32)>,
}
impl Tracker {
    fn track(&mut self, t: Target, value: i32) {
        self.total += value;
        self.tracked.push((t, value));
    }
    fn nonzero_count(&self) -> usize {
        self.tracked.iter().filter(|(_, v)| *v != 0).count()
    }
    /// The only target with a non-zero value, when exactly one has one.
    fn only_nonzero(&self) -> Option<(Target, i32)> {
        let mut changed = self.tracked.iter().filter(|(_, v)| *v != 0);
        match (changed.next(), changed.next()) {
            (Some(&(t, v)), None) => Some((t, v)),
            _ => None,
        }
    }
}
/// What `EnchantCommand.enchant` did to one living entity's main hand item.
enum HandEnchant {
    Applied,
    Itemless,
    /// `getHoverName().getString()` of the refused item.
    Incompatible(String),
}
impl Game<'_> {
    /// `EnchantCommand.enchant`'s check-and-apply step on one held stack:
    /// `canEnchant` and `isEnchantmentCompatible` against what it already
    /// carries, then `item.enchant(enchantment, level)`.
    fn enchant_stack(&self, stack: &mut ItemStack, id: &str, level: i32) -> HandEnchant {
        if stack.is_empty() {
            return HandEnchant::Itemless;
        }
        let e = &self.stations().enchantments;
        let compatible = e.can_enchant(self.items(), id, &stack.item)
            && stack
                .crafting_enchantments()
                .iter()
                .all(|(other, _)| e.compatible(other, id));
        if !compatible {
            // getHoverName().getString(): the custom or item name, no brackets.
            return HandEnchant::Incompatible(
                stack
                    .custom_name()
                    .unwrap_or_else(|| self.pack.names.item(&stack.item).to_string()),
            );
        }
        stack.enchant(id, level.max(0) as u32);
        HandEnchant::Applied
    }
    /// `EnchantCommand.enchant`'s body for the player in place: `getMainHandItem()`,
    /// `canEnchant` and `isEnchantmentCompatible` against what it already carries, then
    /// `item.enchant(enchantment, level)`.
    fn enchant_main_hand(&mut self, id: &str, level: i32) -> HandEnchant {
        let Some(mut stack) = self.inventory.get(self.selected).cloned().flatten() else {
            return HandEnchant::Itemless;
        };
        let outcome = self.enchant_stack(&mut stack, id, level);
        if matches!(outcome, HandEnchant::Applied) {
            self.inventory[self.selected] = Some(stack);
        }
        outcome
    }
    fn apply_enchant_outcome(
        &self,
        t: Target,
        outcome: HandEnchant,
        single: bool,
        tracker: &mut Tracker,
    ) -> R<()> {
        match outcome {
            HandEnchant::Applied => tracker.track(t, 1),
            HandEnchant::Itemless if single => {
                return Err(err(
                    "commands.enchant.failed.itemless",
                    &[&self.target_name(t).plain()],
                ));
            }
            HandEnchant::Incompatible(item) if single => {
                return Err(err("commands.enchant.failed.incompatible", &[&item]));
            }
            _ => {}
        }
        Ok(())
    }
    /// `ResourceOrTagArgument.getResourceOrTag`'s iterable (26.4): one
    /// effect, or a `minecraft:mob_effect` tag's effects (unknown entries
    /// drop out, as an unbound holder set's would). An empty tag gives an
    /// empty list, which the commands refuse with
    /// `commands.effect.no_effects`.
    fn effect_args(&mut self, ctx: &Context) -> R<Vec<&'static brewing::EffectDef>> {
        let Some(Arg::Resource(id)) = ctx.get("effect").cloned() else {
            return Err(err("argument.resource.invalid_type", &[]));
        };
        if let Some(tag) = id.strip_prefix('#') {
            let mut out: Vec<&'static brewing::EffectDef> = Vec::new();
            for entry in self.tag_entries("mob_effect", tag) {
                if let Some(def) = brewing::effect(&entry)
                    && !out.iter().any(|have| have.id == def.id)
                {
                    out.push(def);
                }
            }
            Ok(out)
        } else {
            brewing::effect(&id).map(|def| vec![def]).ok_or_else(|| {
                err(
                    "argument.resource.not_found",
                    &[&id, &"minecraft:mob_effect"],
                )
            })
        }
    }
    /// The executing entity for argument-less forms (`getEntityOrException`).
    fn living_targets(&mut self, ctx: &Context) -> R<Vec<Target>> {
        if ctx.get("targets").is_some() {
            self.entities(ctx, "targets", false)
        } else {
            Ok(vec![self.implied(false)?])
        }
    }
    /// `EffectCommands.giveEffect` (26.4): every effect of the
    /// resource-or-tag is tried on every target, each success counting
    /// toward that target's tracked value.
    pub(super) fn cmd_effect_give(&mut self, ctx: &Context) -> R<i32> {
        let effects = self.effect_args(ctx)?;
        if effects.is_empty() {
            return Err(err("commands.effect.no_effects", &[]));
        }
        let seconds = if ctx.has("infinite") {
            Some(-1)
        } else {
            Self::int(ctx, "seconds")
        };
        let amplifier = Self::int(ctx, "amplifier").unwrap_or(0);
        let particles = !matches!(ctx.get("hideParticles"), Some(Arg::Bool(true)));
        let mut tracker = Tracker::default();
        for t in self.living_targets(ctx)? {
            let mut applied = 0;
            for effect in &effects {
                // computeDurationInTicks
                let duration = match seconds {
                    Some(s) if effect.instant => s,
                    Some(-1) => -1,
                    Some(s) => s * 20,
                    None if effect.instant => 1,
                    None => 600,
                };
                let changed = match t {
                    Target::Player | Target::Guest(_) => {
                        // `new MobEffectInstance(effect, duration, amplifier, false, particles)`.
                        let instance = EffectInstance::new(effect.id, duration, amplifier)
                            .with_flags(false, particles);
                        self.for_player(t, |g| g.add_player_effect_by(instance, "command"))
                            .unwrap_or(false)
                    }
                    Target::Mob(id) => {
                        let kind = self
                            .mobs
                            .iter()
                            .find(|m| m.id == id && !m.removed)
                            .map(|m| m.kind.id.clone());
                        let name = namespaced(effect.id);
                        // `LivingEntity.addEffect` refuses what the mob cannot
                        // be affected by.
                        if kind.is_none()
                            || !self.can_be_affected(
                                Some(id as i32),
                                kind.as_deref().unwrap_or_default(),
                                name,
                            )
                        {
                            false
                        } else {
                            match self.mobs.iter_mut().find(|m| m.id == id) {
                                Some(m) => {
                                    let new = !m.has_effect(name);
                                    // `new MobEffectInstance(effect, duration, amplifier, false, particles)`.
                                    let changed = m.add_effect_with(
                                        name, duration, amplifier, false, particles,
                                    );
                                    if new
                                        && changed
                                        && let Some(sound) =
                                            super::super::potions::sound_on_added(name)
                                    {
                                        let at = [m.position.x, m.position.y, m.position.z];
                                        self.audio.play(sound, Some(at), 1.0, 1.0);
                                    }
                                    self.mod_effect_added(name, Some(id as i32), amplifier, new);
                                    self.effect_added_detail(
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
                        let name = namespaced(effect.id);
                        let Some(index) = self.armor_stands.iter().position(|a| a.id == stand_id)
                        else {
                            continue;
                        };
                        if !self.can_be_affected(
                            Some(stand_id as i32),
                            "minecraft:armor_stand",
                            name,
                        ) {
                            false
                        } else {
                            let incoming = EffectInstance::new(name, duration, amplifier)
                                .with_flags(false, particles);
                            let (changed, new, at) = {
                                let stand = &mut self.armor_stands[index];
                                let new = !stand.effects.iter().any(|e| e.id == name);
                                let changed = stand.add_effect(name, incoming);
                                (
                                    changed,
                                    new,
                                    [stand.position.x, stand.position.y, stand.position.z],
                                )
                            };
                            // `LivingEntity.onEffectAdded` / `onEffectUpdated`: the stand's effect
                            // attribute modifiers follow the add (a hidden-only update changes none).
                            // An accepted absorption give also reconciles when the active instance is
                            // unchanged: vanilla's addEffect fires onEffectStarted on every accepted
                            // give, topping the amount up to the incoming grant.
                            let absorption_grant =
                                (name == "minecraft:absorption").then_some(amplifier);
                            if changed || absorption_grant.is_some() {
                                self.sync_stand_effect_modifiers(stand_id, absorption_grant);
                            }
                            if new
                                && changed
                                && let Some(sound) = super::super::potions::sound_on_added(name)
                            {
                                self.audio.play(sound, Some(at), 1.0, 1.0);
                            }
                            self.mod_effect_added(name, Some(stand_id as i32), amplifier, new);
                            self.effect_added_detail(
                                name,
                                Some(stand_id as i32),
                                amplifier,
                                duration,
                                new,
                                "command",
                            );
                            changed
                        }
                    }
                    _ => false,
                };
                if changed {
                    applied += 1;
                }
            }
            tracker.track(t, applied);
        }
        if tracker.total == 0 {
            // `ERROR_DISPATCH_GIVE` over every tracked target, with the
            // requested effect count as its argument.
            let requested = effects.len();
            return Err(CommandError::new(if tracker.tracked.len() == 1 {
                Text::translate(
                    "commands.effect.give.failed.single",
                    &[
                        Text::literal(requested.to_string()),
                        self.target_name(tracker.tracked[0].0),
                    ],
                )
            } else {
                Text::translate(
                    "commands.effect.give.failed.multiple",
                    &texts(&[
                        Text::literal(requested.to_string()),
                        Text::literal(tracker.tracked.len().to_string()),
                    ]),
                )
            }));
        }
        // The success messages report effect counts now (26.4): the total
        // applied, and the one (single) or number of (multiple) targets
        // that received any.
        let message = match tracker.only_nonzero() {
            Some((one, value)) if tracker.nonzero_count() == 1 => Text::translate(
                "commands.effect.give.success.single",
                &[Text::literal(value.to_string()), self.target_name(one)],
            ),
            _ => Text::translate(
                "commands.effect.give.success.multiple",
                &texts(&[
                    Text::literal(tracker.total.to_string()),
                    Text::literal(tracker.nonzero_count().to_string()),
                ]),
            ),
        };
        self.feedback(message);
        Ok(tracker.total)
    }
    /// `EffectCommands.clearEffects` / `clearEffect` (26.4): the specific
    /// form removes every effect of the resource-or-tag from every target,
    /// counting each removal, like `giveEffect` counts each application.
    pub(super) fn cmd_effect_clear(&mut self, ctx: &Context) -> R<i32> {
        let effects = if ctx.get("effect").is_some() {
            Some(self.effect_args(ctx)?)
        } else {
            None
        };
        if let Some(effects) = &effects
            && effects.is_empty()
        {
            return Err(err("commands.effect.no_effects", &[]));
        }
        let mut tracker = Tracker::default();
        for t in self.living_targets(ctx)? {
            let removed = match (&effects, t) {
                (None, Target::Player | Target::Guest(_)) => {
                    if self
                        .for_player(t, |g| g.remove_player_effects(None))
                        .unwrap_or(false)
                    {
                        1
                    } else {
                        0
                    }
                }
                (Some(effects), Target::Player | Target::Guest(_)) => effects
                    .iter()
                    .filter(|e| {
                        self.for_player(t, |g| g.remove_player_effects(Some(e.index)))
                            .unwrap_or(false)
                    })
                    .count()
                    as i32,
                (None, Target::Mob(id)) => match self.mobs.iter_mut().find(|m| m.id == id) {
                    Some(m) => {
                        if m.retain_effects(|_| false) {
                            1
                        } else {
                            0
                        }
                    }
                    None => 0,
                },
                (Some(effects), Target::Mob(id)) => {
                    let mut removed = 0;
                    for e in effects {
                        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                            && m.retain_effects(|x| x.id != namespaced(e.id))
                        {
                            removed += 1;
                        }
                    }
                    removed
                }
                (None, Target::Stand(id)) => {
                    let removed = match self.armor_stands.iter_mut().find(|a| a.id == id) {
                        Some(a) => i32::from(a.retain_effects(|_| false)),
                        None => 0,
                    };
                    // `LivingEntity.onEffectsRemoved`: the removed effects' attribute modifiers
                    // leave the stand's map with them.
                    if removed != 0 {
                        self.sync_stand_effect_modifiers(id, None);
                    }
                    removed
                }
                (Some(effects), Target::Stand(id)) => {
                    let mut removed = 0;
                    for e in effects {
                        let name = namespaced(e.id);
                        if let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id)
                            && a.retain_effects(|x| x.id != name)
                        {
                            removed += 1;
                        }
                    }
                    if removed != 0 {
                        self.sync_stand_effect_modifiers(id, None);
                    }
                    removed
                }
                _ => 0,
            };
            tracker.track(t, removed);
        }
        if tracker.total == 0 {
            return Err(match &effects {
                None => err("commands.effect.clear.everything.failed", &[]),
                Some(_) if tracker.tracked.len() == 1 => CommandError::new(Text::translate(
                    "commands.effect.clear.specific.failed.single",
                    &[self.target_name(tracker.tracked[0].0)],
                )),
                Some(_) => CommandError::new(Text::translate(
                    "commands.effect.clear.specific.failed.multiple",
                    &[Text::literal(tracker.tracked.len().to_string())],
                )),
            });
        }
        let message = match (&effects, tracker.only_nonzero()) {
            (None, Some((one, _))) if tracker.nonzero_count() == 1 => Text::translate(
                "commands.effect.clear.everything.success.single",
                &[self.target_name(one)],
            ),
            (None, _) => Text::translate(
                "commands.effect.clear.everything.success.multiple",
                &[Text::literal(tracker.nonzero_count().to_string())],
            ),
            (Some(_), Some((one, value))) if tracker.nonzero_count() == 1 => Text::translate(
                "commands.effect.clear.specific.success.single",
                &[Text::literal(value.to_string()), self.target_name(one)],
            ),
            (Some(_), _) => Text::translate(
                "commands.effect.clear.specific.success.multiple",
                &texts(&[
                    Text::literal(tracker.total.to_string()),
                    Text::literal(tracker.nonzero_count().to_string()),
                ]),
            ),
        };
        self.feedback(message);
        Ok(tracker.total)
    }
    /// `EnchantCommand.enchant`: the main hand item of any living entity
    /// (a mob's main hand, or the player's selected slot), every player the
    /// selector returns in place or another server player (`for_player`).
    pub(super) fn cmd_enchant(&mut self, ctx: &Context) -> R<i32> {
        let Some(Arg::Resource(id)) = ctx.get("enchantment").cloned() else {
            return Ok(0);
        };
        let level = Self::int(ctx, "level").unwrap_or(1);
        let enchantments = &self.stations().enchantments;
        let Some(def) = enchantments.get(&id) else {
            return Err(err(
                "argument.resource.not_found",
                &[&id, &"minecraft:enchantment"],
            ));
        };
        let max = def.max_level as i32;
        if level > max {
            return Err(err("commands.enchant.failed.level", &[&level, &max]));
        }
        let targets = self.entities(ctx, "targets", false)?;
        let single = targets.len() == 1;
        let mut tracker = Tracker::default();
        for t in targets {
            match t {
                Target::Player | Target::Guest(_) => {
                    // `getMainHandItem()` of that player: theirs, with their state in place.
                    if let Some(outcome) = self.for_player(t, |g| g.enchant_main_hand(&id, level)) {
                        self.apply_enchant_outcome(t, outcome, single, &mut tracker)?;
                    }
                }
                Target::Mob(mob) => {
                    let Some(index) = self.mobs.iter().position(|m| m.id == mob && !m.removed)
                    else {
                        continue;
                    };
                    let outcome = match finalize::item_stack(&self.mobs[index], finalize::MAINHAND)
                    {
                        None => HandEnchant::Itemless,
                        Some(mut stack) => {
                            let outcome = self.enchant_stack(&mut stack, &id, level);
                            if matches!(outcome, HandEnchant::Applied) {
                                finalize::set_item_stack(
                                    &mut self.mobs[index],
                                    finalize::MAINHAND,
                                    stack,
                                );
                            }
                            outcome
                        }
                    };
                    self.apply_enchant_outcome(t, outcome, single, &mut tracker)?;
                }
                Target::Stand(stand) => {
                    let Some(index) = self.armor_stands.iter().position(|a| a.id == stand) else {
                        continue;
                    };
                    let outcome = match self.armor_stands[index]
                        .equipment
                        .get(finalize::MAINHAND)
                        .cloned()
                    {
                        None => HandEnchant::Itemless,
                        Some(mut stack) => {
                            let outcome = self.enchant_stack(&mut stack, &id, level);
                            if matches!(outcome, HandEnchant::Applied) {
                                self.armor_stands[index]
                                    .equipment
                                    .set(finalize::MAINHAND, Some(stack));
                            }
                            outcome
                        }
                    };
                    self.apply_enchant_outcome(t, outcome, single, &mut tracker)?;
                }
                _ if single => {
                    return Err(err(
                        "commands.enchant.failed.entity",
                        &[&self.target_name(t).plain()],
                    ));
                }
                _ => {}
            }
        }
        let (name, curse) = self
            .res
            .stations()
            .enchantments
            .full_name(&id, level.max(0) as u32);
        let style = Style {
            color: Some(if curse { text::RED } else { text::GRAY }),
            ..Style::default()
        };
        let full = Text::styled(name, style);
        if tracker.total == 0 {
            return Err(err("commands.enchant.failed", &[]));
        }
        let message = match tracker.only_nonzero() {
            Some((one, _)) if tracker.nonzero_count() == 1 => Text::translate(
                "commands.enchant.success.single",
                &[full, self.target_name(one)],
            ),
            _ => Text::translate(
                "commands.enchant.success.multiple",
                &texts(&[full, Text::literal(tracker.nonzero_count().to_string())]),
            ),
        };
        self.feedback(message);
        Ok(tracker.total)
    }
}

#[cfg(test)]
#[path = "enchant_mob_tests.rs"]
mod enchant_mob_tests;
