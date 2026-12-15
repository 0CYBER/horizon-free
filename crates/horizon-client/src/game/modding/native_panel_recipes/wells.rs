use super::{WELL_TEXT_WIDTH, browser_stack};
use crate::game::native_panel::BrowserTooltip;
use horizon_client::items::ItemStack;
use mod_api::Stack as BrowserStack;

/// A fluid well as it is drawn: its look and its texts, made once when the
/// page is set.
#[derive(Clone, Debug)]
pub(super) struct Well {
    /// The fluid the well shows, for its tooltip.
    pub(super) stack: mod_api::FluidStack,
    /// The fluid's atlas sprite; none draws a flat square of the tint.
    pub(super) sprite: Option<String>,
    pub(super) tint: u32,
    /// "250 mB", under the well.
    pub(super) amount: String,
    /// The fluid's name and amount, for the widget list.
    pub(super) label: String,
}

impl Well {
    pub(super) fn new(fluid: &mod_api::FluidStack) -> Self {
        let id = mod_api::__private::fluid_identity_name(fluid.fluid);
        let look = horizon_client::mod_content::fluid_look(&id);
        let tint = fluid_tint(&id, look.as_ref().and_then(|l| l.tint));
        let amount = format!("{} mB", fluid.amount);
        let name = if fluid.key().is_some() {
            horizon_client::fluid_tooltip::fluid_name(&id)
        } else {
            horizon_client::lang::get("horizon.fluid.unknown")
        };
        Self {
            stack: fluid.clone(),
            sprite: look.and_then(|l| l.sprite),
            tint,
            label: format!("{name} {amount}"),
            amount,
        }
    }
}

/// Resolved icon of a generic extra recipe well.
#[derive(Clone, Debug)]
pub(super) enum ExtraWellIcon {
    Item(Option<(BrowserStack, ItemStack)>),
    Fluid {
        stack: mod_api::FluidStack,
        sprite: Option<String>,
        tint: u32,
    },
    Sprite {
        name: String,
        tint: u32,
    },
}

/// A generic extra input or output well resolved once when the page is set.
#[derive(Clone, Debug)]
pub(super) struct ExtraWell {
    pub(super) icon: ExtraWellIcon,
    /// Compact width-fitted amount text under the well (empty when `amount == 0`).
    pub(super) amount: String,
    /// Exact formatted amount text (empty when `amount == 0`).
    pub(super) exact_amount: String,
    /// Custom tooltip lines from `RecipeWell::tooltip` (empty => icon fallback).
    pub(super) tooltip: Vec<(horizon_client::text::Text, u32)>,
    /// Preformatted widget label.
    pub(super) label: String,
}

impl ExtraWell {
    pub(super) fn new(
        items: &horizon_client::items::Items,
        well: &mod_api::RecipeWell,
        display_item: &impl Fn(&str) -> String,
        measure_width: &impl Fn(&str) -> f32,
    ) -> Self {
        let unit = if !well.unit.is_empty() {
            well.unit.as_str()
        } else if matches!(well.icon, mod_api::WellIcon::Fluid(_)) {
            "mB"
        } else {
            ""
        };
        let exact_amount = if well.amount == 0 {
            String::new()
        } else if unit.is_empty() {
            well.amount.to_string()
        } else {
            format!("{} {unit}", well.amount)
        };
        let amount = if well.amount == 0 {
            String::new()
        } else {
            fit_well_amount(
                well.amount,
                unit,
                &exact_amount,
                WELL_TEXT_WIDTH,
                measure_width,
            )
        };
        let tooltip: Vec<(horizon_client::text::Text, u32)> = well
            .tooltip
            .iter()
            .filter_map(|line| {
                use crate::game::api_values::TryIntoEngine;
                line.try_into_engine(&()).ok().map(|t| (t, u32::MAX))
            })
            .collect();
        let icon = match &well.icon {
            mod_api::WellIcon::Item(stack) => ExtraWellIcon::Item(
                browser_stack(items, stack).map(|resolved| (stack.clone(), resolved)),
            ),
            mod_api::WellIcon::Fluid(fluid) => {
                let id = mod_api::__private::fluid_identity_name(fluid.fluid);
                let look = horizon_client::mod_content::fluid_look(&id);
                let tint = fluid_tint(&id, look.as_ref().and_then(|l| l.tint));
                ExtraWellIcon::Fluid {
                    stack: fluid.clone(),
                    sprite: look.and_then(|l| l.sprite),
                    tint,
                }
            }
            mod_api::WellIcon::Sprite { name, tint } => ExtraWellIcon::Sprite {
                name: name.clone(),
                tint: *tint,
            },
            _ => ExtraWellIcon::Sprite {
                name: String::new(),
                tint: 0xFF9A9A9A,
            },
        };
        let label = if let Some((first, _)) = tooltip.first() {
            let plain = first.plain();
            if !plain.is_empty() {
                plain
            } else {
                default_extra_well_label(&icon, &exact_amount, display_item)
            }
        } else {
            default_extra_well_label(&icon, &exact_amount, display_item)
        };
        Self {
            icon,
            amount,
            exact_amount,
            tooltip,
            label,
        }
    }

    pub(super) fn clickable(&self) -> bool {
        !matches!(self.icon, ExtraWellIcon::Item(None))
    }

    pub(super) fn click_stack(&self) -> Option<BrowserStack> {
        match &self.icon {
            ExtraWellIcon::Item(Some((sent, _))) => Some(sent.clone()),
            _ => None,
        }
    }

    pub(super) fn pointed_stack(&self) -> Option<(BrowserStack, ItemStack)> {
        match &self.icon {
            ExtraWellIcon::Item(Some((sent, stack))) => Some((sent.clone(), stack.clone())),
            _ => None,
        }
    }

    pub(super) fn tooltip_value(&self) -> Option<BrowserTooltip> {
        if !self.tooltip.is_empty() {
            return Some(BrowserTooltip::Lines(self.tooltip.clone()));
        }
        match &self.icon {
            ExtraWellIcon::Item(Some((_, stack))) => Some(BrowserTooltip::Stack(stack.clone())),
            ExtraWellIcon::Item(None) => None,
            ExtraWellIcon::Fluid { stack, .. } => Some(BrowserTooltip::Fluid(stack.clone())),
            ExtraWellIcon::Sprite { .. } => (!self.exact_amount.is_empty())
                .then(|| BrowserTooltip::Text(self.exact_amount.clone())),
        }
    }
}

fn default_extra_well_label(
    icon: &ExtraWellIcon,
    exact_amount: &str,
    display_item: &impl Fn(&str) -> String,
) -> String {
    match icon {
        ExtraWellIcon::Item(Some((_, stack))) => {
            let name = display_item(&stack.item);
            if exact_amount.is_empty() {
                name
            } else {
                format!("{name} {exact_amount}")
            }
        }
        ExtraWellIcon::Item(None) => exact_amount.to_owned(),
        ExtraWellIcon::Fluid { stack, .. } => {
            let id = mod_api::__private::fluid_identity_name(stack.fluid);
            let name = if stack.key().is_some() {
                horizon_client::fluid_tooltip::fluid_name(&id)
            } else {
                horizon_client::lang::get("horizon.fluid.unknown")
            };
            if exact_amount.is_empty() {
                name
            } else {
                format!("{name} {exact_amount}")
            }
        }
        ExtraWellIcon::Sprite { name, .. } => {
            if exact_amount.is_empty() {
                name.clone()
            } else {
                exact_amount.to_owned()
            }
        }
    }
}

/// Fit a well's under-slot amount inside `max_width` GUI pixels using compact
/// SI suffixes when needed, while hover preserves the exact value.
fn fit_well_amount(
    amount: i64,
    unit: &str,
    exact: &str,
    max_width: f32,
    measure_width: &impl Fn(&str) -> f32,
) -> String {
    if measure_width(exact) <= max_width {
        return exact.to_owned();
    }
    let sign = if amount < 0 { "-" } else { "" };
    let abs = amount.unsigned_abs();
    const SCALES: [(u64, &str); 6] = [
        (1_000_000_000_000_000_000, "E"),
        (1_000_000_000_000_000, "P"),
        (1_000_000_000_000, "T"),
        (1_000_000_000, "G"),
        (1_000_000, "M"),
        (1_000, "k"),
    ];
    let mut candidates = Vec::with_capacity(6);
    if !unit.is_empty() {
        candidates.push(format!("{amount}{unit}"));
    }
    if let Some((div, suffix)) = SCALES.iter().copied().find(|&(d, _)| abs >= d) {
        let whole = abs / div;
        let tenth = ((abs % div) * 10) / div;
        let with_decimal = if whole < 10 && tenth > 0 {
            Some(format!("{sign}{whole}.{tenth}{suffix}"))
        } else {
            None
        };
        let integer = format!("{sign}{whole}{suffix}");
        if let Some(dec) = with_decimal {
            if unit.is_empty() {
                candidates.push(dec);
            } else {
                candidates.push(format!("{dec} {unit}"));
                candidates.push(format!("{dec}{unit}"));
            }
        }
        if unit.is_empty() {
            candidates.push(integer);
        } else {
            candidates.push(format!("{integer} {unit}"));
            candidates.push(format!("{integer}{unit}"));
        }
    }
    for candidate in &candidates {
        if measure_width(candidate) <= max_width {
            return candidate.clone();
        }
    }
    let fallback = candidates.last().map_or(exact, String::as_str);
    let ellipsis_w = measure_width("...");
    let mut out = String::new();
    for ch in fallback.chars() {
        out.push(ch);
        if measure_width(&out) + ellipsis_w > max_width {
            out.pop();
            break;
        }
    }
    if out.is_empty() {
        fallback.chars().take(1).collect()
    } else {
        out.push_str("...");
        out
    }
}

/// A fluid's colour: its look's tint, else vanilla water's and lava's, else grey.
pub(in crate::game) fn fluid_tint(fluid: &str, look: Option<u32>) -> u32 {
    look.unwrap_or(match fluid {
        "minecraft:water" => 0xFF3F76E4,
        "minecraft:lava" => 0xFFFF6A00,
        _ => 0xFF9A9A9A,
    })
}
