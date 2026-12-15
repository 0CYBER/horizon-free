//! `/effect` (EffectCommands) and `/enchant` (EnchantCommand).
use super::{Arg, Context, Game, R, Target, err, texts};
use horizon_client::{
    brewing::{self, namespaced},
    effects::EffectInstance,
    items::ItemStack,
    mobs::finalize,
    text::{self, Style, Text},
};

/// `CommandResponseTracker` over targets: elements with a non-zero result.
#[derive(Default)]
struct Tracker {
    total: i32,
    changed: Vec<Target>,
}
impl Tracker {
    fn track(&mut self, t: Target, changed: bool) {
        if changed {
            self.total += 1;
            self.changed.push(t);
        }
    }
}
fn effect_name(id: &str) -> Text {
    Text::translate(&brewing::description_id(id), &[])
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
            HandEnchant::Applied => tracker.track(t, true),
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
    fn effect_arg(ctx: &Context) -> R<&'static brewing::EffectDef> {
        let Some(Arg::Resource(id)) = ctx.get("effect") else {
            return Err(err("argument.resource.invalid_type", &[]));
        };
        brewing::effect(id).ok_or_else(|| {
            err(
                "argument.resource.not_found",
                &[id, &"minecraft:mob_effect"],
            )
        })
    }
    /// The executing entity for argument-less forms (`getEntityOrException`).
    fn living_targets(&mut self, ctx: &Context) -> R<Vec<Target>> {
        if ctx.get("targets").is_some() {
            self.entities(ctx, "targets", false)
        } else {
            Ok(vec![self.implied(false)?])
        }
    }
    /// `EffectCommands.giveEffect`.
    pub(super) fn cmd_effect_give(&mut self, ctx: &Context) -> R<i32> {
        let effect = Self::effect_arg(ctx)?;
        let seconds = if ctx.has("infinite") {
            Some(-1)
        } else {
            Self::int(ctx, "seconds")
        };
        let amplifier = Self::int(ctx, "amplifier").unwrap_or(0);
        let particles = !matches!(ctx.get("hideParticles"), Some(Arg::Bool(true)));
        // computeDurationInTicks
        let duration = match seconds {
            Some(s) if effect.instant => s,
            Some(-1) => -1,
            Some(s) => s * 20,
            None if effect.instant => 1,
            None => 600,
        };
        let mut tracker = Tracker::default();
        for t in self.living_targets(ctx)? {
            let changed = match t {
                Target::Player | Target::Guest(_) => {
                    // `new MobEffectInstance(effect, duration, amplifier, false, particles)`.
                    let instance = EffectInstance::new(effect.id, duration, amplifier)
                        .with_flags(false, particles);
                    self.for_player(t, |g| g.add_player_effect_by(instance, "command"))
                        .unwrap_or(false)
                }
                Target::Mob(id) => {
                    let Some(kind) = self
                        .mobs
                        .iter()
                        .find(|m| m.id == id && !m.removed)
                        .map(|m| m.kind.id.clone())
                    else {
                        tracker.track(t, false);
                        continue;
                    };
                    let name = namespaced(effect.id);
                    // `LivingEntity.addEffect` refuses what the mob cannot
                    // be affected by.
                    if !self.can_be_affected(Some(id as i32), &kind, name) {
                        false
                    } else {
                        match self.mobs.iter_mut().find(|m| m.id == id) {
                            Some(m) => {
                                let new = !m.has_effect(name);
                                // `new MobEffectInstance(effect, duration, amplifier, false, particles)`.
                                let changed =
                                    m.add_effect_with(name, duration, amplifier, false, particles);
                                if new
                                    && changed
                                    && let Some(sound) = super::super::potions::sound_on_added(name)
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
                    let Some(index) = self.armor_stands.iter().position(|a| a.id == stand_id) else {
                        tracker.track(t, false);
                        continue;
                    };
                    if !self.can_be_affected(Some(stand_id as i32), "minecraft:armor_stand", name) {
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
                _ => continue,
            };
            tracker.track(t, changed);
        }
        let message = match tracker.changed.as_slice() {
            [] => return Err(err("commands.effect.give.failed", &[])),
            [one] => Text::translate(
                "commands.effect.give.success.single",
                &[
                    effect_name(effect.id),
                    self.target_name(*one),
                    Text::literal((duration / 20).to_string()),
                ],
            ),
            many => Text::translate(
                "commands.effect.give.success.multiple",
                &texts(&[
                    effect_name(effect.id),
                    Text::literal(many.len().to_string()),
                    Text::literal((duration / 20).to_string()),
                ]),
            ),
        };
        self.feedback(message);
        Ok(tracker.total)
    }
    /// `EffectCommands.clearEffects` / `clearEffect`.
    pub(super) fn cmd_effect_clear(&mut self, ctx: &Context) -> R<i32> {
        let effect = if ctx.get("effect").is_some() {
            Some(Self::effect_arg(ctx)?)
        } else {
            None
        };
        let mut tracker = Tracker::default();
        for t in self.living_targets(ctx)? {
            let changed = match (t, effect) {
                (Target::Player | Target::Guest(_), None) => self
                    .for_player(t, |g| g.remove_player_effects(None))
                    .unwrap_or(false),
                (Target::Player | Target::Guest(_), Some(e)) => self
                    .for_player(t, |g| g.remove_player_effects(Some(e.index)))
                    .unwrap_or(false),
                (Target::Mob(id), e) => match self.mobs.iter_mut().find(|m| m.id == id) {
                    Some(m) => m.retain_effects(|x| e.is_some_and(|e| x.id != namespaced(e.id))),
                    None => false,
                },
                (Target::Stand(id), e) => match self.armor_stands.iter_mut().find(|a| a.id == id) {
                    Some(a) => {
                        let before = a.effects.len();
                        a.effects
                            .retain(|x| e.is_some_and(|e| x.id != namespaced(e.id)));
                        if e.is_none() {
                            a.hidden_effects.clear();
                        } else if let Some(e) = e {
                            let name = namespaced(e.id);
                            a.hidden_effects.retain(|h| *h != name);
                        }
                        a.effects.len() != before
                    }
                    None => false,
                },
                _ => continue,
            };
            tracker.track(t, changed);
        }
        let message = match (tracker.changed.as_slice(), effect) {
            ([], None) => return Err(err("commands.effect.clear.everything.failed", &[])),
            ([], Some(_)) => return Err(err("commands.effect.clear.specific.failed", &[])),
            ([one], None) => Text::translate(
                "commands.effect.clear.everything.success.single",
                &[self.target_name(*one)],
            ),
            (many, None) => Text::translate(
                "commands.effect.clear.everything.success.multiple",
                &[Text::literal(many.len().to_string())],
            ),
            ([one], Some(e)) => Text::translate(
                "commands.effect.clear.specific.success.single",
                &[effect_name(e.id), self.target_name(*one)],
            ),
            (many, Some(e)) => Text::translate(
                "commands.effect.clear.specific.success.multiple",
                &texts(&[effect_name(e.id), Text::literal(many.len().to_string())]),
            ),
        };
        self.feedback(message);
        Ok(tracker.total)
    }
    /// `EnchantCommand.enchant`: every living entity the selector returns
    /// (the player in place, another server player via `for_player`, a mob via
    /// `finalize::item_stack` / `set_item_stack`, or an armor stand).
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
        let message = match tracker.changed.as_slice() {
            [] => return Err(err("commands.enchant.failed", &[])),
            [one] => Text::translate(
                "commands.enchant.success.single",
                &[full, self.target_name(*one)],
            ),
            many => Text::translate(
                "commands.enchant.success.multiple",
                &texts(&[full, Text::literal(many.len().to_string())]),
            ),
        };
        self.feedback(message);
        Ok(tracker.total)
    }
}

#[cfg(test)]
#[path = "enchant_mob_tests.rs"]
mod enchant_mob_tests;
