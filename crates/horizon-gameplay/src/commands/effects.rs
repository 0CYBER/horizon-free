//! `/effect` (`EffectCommands`) and `/enchant` (`EnchantCommand`).

use super::host::{CommandHost, R, int};
use horizon_client::{
    brewing,
    command::{Arg, CommandError, Context},
    text::{self, Style, Text},
};

/// `CommandResponseTracker` over target indices (26.4): every selected target is
/// tracked with the count of effects applied to (or removed from) it; the
/// total is the command's result, and the success messages and the failure
/// dispatch (`ElementType.NON_ZERO` for feedback, `ANY` for the give/clear
/// errors) read the tracked and the non-zero counts from it.
#[derive(Default)]
struct Tracker {
    total: i32,
    tracked: Vec<(usize, i32)>,
}

impl Tracker {
    fn track(&mut self, index: usize, value: i32) {
        self.total += value;
        self.tracked.push((index, value));
    }
    fn nonzero_count(&self) -> usize {
        self.tracked.iter().filter(|(_, v)| *v != 0).count()
    }
    /// The only target with a non-zero value, when exactly one has one.
    fn only_nonzero(&self) -> Option<(usize, i32)> {
        let mut changed = self.tracked.iter().filter(|(_, v)| *v != 0);
        match (changed.next(), changed.next()) {
            (Some(&(t, v)), None) => Some((t, v)),
            _ => None,
        }
    }
}

/// What `EnchantCommand.enchant` did to one target entity's main hand item.
pub enum HandEnchant {
    Applied,
    Itemless,
    /// `getHoverName().getString()` of the refused item.
    Incompatible(String),
    /// Target is not a living entity capable of holding an item.
    NonLiving,
}

/// What `/effect` and `/enchant` need from the game. Targets stay on the host
/// and are addressed by index so `Target` never crosses this trait.
pub trait EffectsHost: CommandHost {
    /// Tag entries for `(registry, tag)`.
    fn tag_entries(&self, registry: &str, tag: &str) -> Vec<String>;
    /// Resolves `targets` or the implied executing entity for `/effect`, keeping targets on the host.
    fn select_living_targets(&mut self, ctx: &Context) -> R<usize>;
    /// Resolves `targets` for `/enchant`, keeping targets on the host.
    fn select_enchant_targets(&mut self, ctx: &Context) -> R<usize>;
    /// Display name of the `index`th selected target.
    fn target_name(&self, index: usize) -> Text;
    /// Applies one effect instance to the `index`th target; returns true if changed.
    fn give_effect(
        &mut self,
        index: usize,
        effect_id: &'static str,
        duration: i32,
        amplifier: i32,
        particles: bool,
    ) -> bool;
    /// Removes all effects from the `index`th target; returns true if any were removed.
    fn clear_all_effects(&mut self, index: usize) -> bool;
    /// Removes every effect in `effects` from the `index`th target, reconciling
    /// modifiers once after all removals; returns how many effects were removed.
    fn clear_effects(&mut self, index: usize, effects: &[&'static brewing::EffectDef]) -> i32;
    /// Maximum level of enchantment `id`, or `None` if unknown.
    fn enchantment_max_level(&self, id: &str) -> Option<i32>;
    /// Full display name and whether `id` is a curse.
    fn enchantment_full_name(&self, id: &str, level: u32) -> (String, bool);
    /// Attempts to enchant the `index`th target's main hand item; `None` if the entity no longer exists.
    fn enchant_target(&mut self, index: usize, id: &str, level: i32) -> Option<HandEnchant>;
}

/// `ResourceOrTagArgument.getResourceOrTag`'s iterable (26.4): one
/// effect, or a `minecraft:mob_effect` tag's effects (unknown entries
/// drop out, as an unbound holder set's would). An empty tag gives an
/// empty list, which the commands refuse with
/// `commands.effect.no_effects`.
fn effect_args(host: &dyn EffectsHost, ctx: &Context) -> R<Vec<&'static brewing::EffectDef>> {
    let Some(Arg::Resource(id)) = ctx.get("effect").cloned() else {
        return Err(host.error("argument.resource.invalid_type", &[]));
    };
    if let Some(tag) = id.strip_prefix('#') {
        let mut out: Vec<&'static brewing::EffectDef> = Vec::new();
        for entry in host.tag_entries("mob_effect", tag) {
            if let Some(def) = brewing::effect(&entry)
                && !out.iter().any(|have| have.id == def.id)
            {
                out.push(def);
            }
        }
        Ok(out)
    } else {
        brewing::effect(&id).map(|def| vec![def]).ok_or_else(|| {
            host.error(
                "argument.resource.not_found",
                &[&id, &"minecraft:mob_effect"],
            )
        })
    }
}

/// `EffectCommands.giveEffect` (26.4): every effect of the
/// resource-or-tag is tried on every target, each success counting
/// toward that target's tracked value.
pub fn effect_give(host: &mut dyn EffectsHost, ctx: &Context) -> R<i32> {
    let effects = effect_args(host, ctx)?;
    if effects.is_empty() {
        return Err(host.error("commands.effect.no_effects", &[]));
    }
    let seconds = if ctx.has("infinite") {
        Some(-1)
    } else {
        int(ctx, "seconds")
    };
    let amplifier = int(ctx, "amplifier").unwrap_or(0);
    let particles = !matches!(ctx.get("hideParticles"), Some(Arg::Bool(true)));
    let count = host.select_living_targets(ctx)?;
    let mut tracker = Tracker::default();
    for index in 0..count {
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
            if host.give_effect(index, effect.id, duration, amplifier, particles) {
                applied += 1;
            }
        }
        tracker.track(index, applied);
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
                    host.target_name(tracker.tracked[0].0),
                ],
            )
        } else {
            Text::translate(
                "commands.effect.give.failed.multiple",
                &[
                    Text::literal(requested.to_string()),
                    Text::literal(tracker.tracked.len().to_string()),
                ],
            )
        }));
    }
    // The success messages report effect counts now (26.4): the total
    // applied, and the one (single) or number of (multiple) targets
    // that received any.
    let message = match tracker.only_nonzero() {
        Some((one, value)) if tracker.nonzero_count() == 1 => Text::translate(
            "commands.effect.give.success.single",
            &[Text::literal(value.to_string()), host.target_name(one)],
        ),
        _ => Text::translate(
            "commands.effect.give.success.multiple",
            &[
                Text::literal(tracker.total.to_string()),
                Text::literal(tracker.nonzero_count().to_string()),
            ],
        ),
    };
    host.feedback(message);
    Ok(tracker.total)
}

/// `EffectCommands.clearEffects` / `clearEffect` (26.4): the specific
/// form removes every effect of the resource-or-tag from every target,
/// counting each removal, like `giveEffect` counts each application.
pub fn effect_clear(host: &mut dyn EffectsHost, ctx: &Context) -> R<i32> {
    let effects = if ctx.get("effect").is_some() {
        Some(effect_args(host, ctx)?)
    } else {
        None
    };
    if let Some(effects) = &effects
        && effects.is_empty()
    {
        return Err(host.error("commands.effect.no_effects", &[]));
    }
    let count = host.select_living_targets(ctx)?;
    let mut tracker = Tracker::default();
    for index in 0..count {
        let removed = match &effects {
            None => i32::from(host.clear_all_effects(index)),
            Some(effects) => host.clear_effects(index, effects),
        };
        tracker.track(index, removed);
    }
    if tracker.total == 0 {
        return Err(match &effects {
            None => host.error("commands.effect.clear.everything.failed", &[]),
            Some(_) if tracker.tracked.len() == 1 => CommandError::new(Text::translate(
                "commands.effect.clear.specific.failed.single",
                &[host.target_name(tracker.tracked[0].0)],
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
            &[host.target_name(one)],
        ),
        (None, _) => Text::translate(
            "commands.effect.clear.everything.success.multiple",
            &[Text::literal(tracker.nonzero_count().to_string())],
        ),
        (Some(_), Some((one, value))) if tracker.nonzero_count() == 1 => Text::translate(
            "commands.effect.clear.specific.success.single",
            &[Text::literal(value.to_string()), host.target_name(one)],
        ),
        (Some(_), _) => Text::translate(
            "commands.effect.clear.specific.success.multiple",
            &[
                Text::literal(tracker.total.to_string()),
                Text::literal(tracker.nonzero_count().to_string()),
            ],
        ),
    };
    host.feedback(message);
    Ok(tracker.total)
}

/// `EnchantCommand.enchant`: the main hand item of any living entity.
pub fn enchant(host: &mut dyn EffectsHost, ctx: &Context) -> R<i32> {
    let Some(Arg::Resource(id)) = ctx.get("enchantment").cloned() else {
        return Ok(0);
    };
    // EnchantCommand.register resolves the selector before enchant checks the level.
    let count = host.select_enchant_targets(ctx)?;
    let level = int(ctx, "level").unwrap_or(1);
    let Some(max) = host.enchantment_max_level(&id) else {
        return Err(host.error(
            "argument.resource.not_found",
            &[&id, &"minecraft:enchantment"],
        ));
    };
    if level > max {
        return Err(host.error("commands.enchant.failed.level", &[&level, &max]));
    }
    let single = count == 1;
    let mut tracker = Tracker::default();
    for index in 0..count {
        let Some(outcome) = host.enchant_target(index, &id, level) else {
            continue;
        };
        match outcome {
            HandEnchant::Applied => tracker.track(index, 1),
            HandEnchant::Itemless if single => {
                return Err(host.error(
                    "commands.enchant.failed.itemless",
                    &[&host.target_name(index).plain()],
                ));
            }
            HandEnchant::Incompatible(item) if single => {
                return Err(host.error("commands.enchant.failed.incompatible", &[&item]));
            }
            HandEnchant::NonLiving if single => {
                return Err(host.error(
                    "commands.enchant.failed.entity",
                    &[&host.target_name(index).plain()],
                ));
            }
            _ => {}
        }
    }
    let (name, curse) = host.enchantment_full_name(&id, level.max(0) as u32);
    let style = Style {
        color: Some(if curse { text::RED } else { text::GRAY }),
        ..Style::default()
    };
    let full = Text::styled(name, style);
    if tracker.total == 0 {
        return Err(host.error("commands.enchant.failed", &[]));
    }
    let message = match tracker.only_nonzero() {
        Some((one, _)) if tracker.nonzero_count() == 1 => Text::translate(
            "commands.enchant.success.single",
            &[full, host.target_name(one)],
        ),
        _ => Text::translate(
            "commands.enchant.success.multiple",
            &[full, Text::literal(tracker.nonzero_count().to_string())],
        ),
    };
    host.feedback(message);
    Ok(tracker.total)
}
