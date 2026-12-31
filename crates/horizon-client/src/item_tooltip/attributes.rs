// Equipment and item attribute modifier tooltip formatting.
const SLOT_GROUPS: [&str; 11] = [
    "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
    "saddle",
];

/// `ItemAttributeModifiers.ATTRIBUTE_MODIFIER_FORMAT`, `DecimalFormat("#.##")`
/// of a positive amount (half-even on the exact value). Infinity reads as the
/// infinity sign, NaN as `NaN`, and a negative that rounds to zero keeps its sign.
fn format_amount(value: f64) -> String {
    if value.is_infinite() {
        return if value > 0.0 { "\u{221e}" } else { "-\u{221e}" }.to_owned();
    }
    let text = format!("{:.2}", value);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `ItemAttributeModifiers.Display.Default.apply`: a modifier's line, none
/// for a zero amount on ordinary numeric attributes.
/// `operation` is the modifier's operation id (0: added value, 1 and 2:
/// multiplied); `display` is how the attribute reads its amounts (NeoForge's
/// `IAttributeExtension.toValueComponent`).
fn modifier_line(
    translate: &dyn Fn(&str) -> Option<String>,
    attribute: &str,
    amount: f64,
    operation: usize,
    total: bool,
    display: Display,
) -> Option<String> {
    let text = |key: &str| translate(key).unwrap_or_else(|| key.to_owned());
    let name = || {
        crate::text::Text::literal(text(&format!(
            "attribute.name.{}",
            attribute.replace(':', ".")
        )))
    };
    if display == Display::Boolean {
        let state = if amount.is_nan() {
            "invalid"
        } else if total {
            if amount > 0.0 { "enabled" } else { "disabled" }
        } else if operation == 0 && amount > 0.0 {
            "enabled"
        } else if operation == 2 && amount.trunc() == -1.0 {
            "disabled"
        } else {
            "invalid"
        };
        let key = format!("horizon.attribute.modifier.{state}");
        return Some(crate::text::format_translation(&text(&key), &[name()]).plain());
    }
    // `PercentageAttribute`: an added value reads as a percentage too.
    let percent = display == Display::Percentage && operation == 0;
    let scale = match operation {
        0 if percent => 100.0,
        0 if attribute == "knockback_resistance" => 10.0,
        0 => 1.0,
        _ => 100.0,
    };
    let (kind, shown) = if total {
        ("equals", amount * scale)
    } else if amount > 0.0 {
        ("plus", amount * scale)
    } else if amount < 0.0 {
        ("take", -amount * scale)
    } else if amount.is_nan() {
        // A NaN modifier uses the decrease layout, whose key carries the minus.
        ("take", amount)
    } else {
        return None;
    };
    // A percentage reads through the multiplied operations' percent translation.
    let form = if percent { 1 } else { operation };
    // TranslatableContents: `%s` and numbered `%1$s` arguments, `%%` a percent sign.
    Some(
        crate::text::format_translation(
            &text(&format!("attribute.modifier.{kind}.{form}")),
            &[crate::text::Text::literal(format_amount(shown)), name()],
        )
        .plain(),
    )
}

/// `Attribute.getStyle`: the colour of a line for an attribute whose value
/// rises or falls. Gravity, scale and the waypoint ranges are neutral, burning
/// time and fall damage are negative, every other attribute is positive; a
/// mod's declared attribute answers its own sentiment, positive by default.
fn attribute_color(attribute: &str, rises: bool, sentiment: Sentiment) -> u32 {
    let (blue, red, grey) = (
        rgba(85, 85, 255, 255),
        rgba(255, 85, 85, 255),
        rgba(170, 170, 170, 255),
    );
    match attribute {
        "burning_time" | "fall_damage_multiplier" => {
            if rises {
                red
            } else {
                blue
            }
        }
        "gravity" | "scale" | "waypoint_transmit_range" | "waypoint_receive_range" => grey,
        _ => match sentiment {
            Sentiment::Positive => {
                if rises {
                    blue
                } else {
                    red
                }
            }
            Sentiment::Neutral => grey,
            Sentiment::Negative => {
                if rises {
                    red
                } else {
                    blue
                }
            }
        },
    }
}

/// What listeners hid from a stack's attribute lines (`GatherSkippedAttributeTooltipsEvent`):
/// every modifier, the modifiers with these ids, or those in these slot groups.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttributeFilter {
    /// Hide every attribute line.
    pub skip_all: bool,
    /// Modifier ids to hide; a bare name is `minecraft:`'s.
    pub ids: Vec<String>,
    /// `EquipmentSlotGroup` names to hide (`mainhand`, `armor`, `any`...).
    pub groups: Vec<String>,
}

impl AttributeFilter {
    /// Whether the modifier `id` in slot group `group` is hidden.
    pub fn skips(&self, id: &str, group: &str) -> bool {
        let qualified = |name: &str| {
            if name.contains(':') {
                name.to_owned()
            } else {
                format!("minecraft:{name}")
            }
        };
        self.skip_all
            || self.groups.iter().any(|g| g == group)
            || self.ids.iter().any(|i| qualified(i) == qualified(id))
    }
}

/// The context an attribute tooltip is built in (NeoForge's `AttributeTooltipContext`): the
/// player's attack damage and speed bases, none for recipe-search text, which has no player, and
/// the tooltip's `TooltipFlag`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeTooltipContext {
    /// The local player's base attack damage and attack speed; none without a player.
    pub player_base: Option<[f64; 2]>,
    /// F3+H advanced tooltips.
    pub advanced: bool,
    /// A creative tab's own slot.
    pub creative: bool,
}

/// What one attribute's lines take from the game: its declared tooltip style (colour, display,
/// base modifier), and the player's base value of it for the base modifier's total line, none
/// without a player.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AttributeStyle {
    pub tooltip: Tooltip,
    pub player_base: Option<f64>,
}

/// What mods change about a stack's attribute lines. The game answers it by firing the
/// `gather_skipped_attribute_tooltips` and `add_attribute_tooltips` hooks; a builder with no game
/// to ask (the creative search cache) uses [`NoAttributeListener`].
pub trait AttributeTooltipListener {
    /// The modifiers to leave out.
    fn skipped(&self, _stack: &ItemStack, _ctx: &AttributeTooltipContext) -> AttributeFilter {
        AttributeFilter::default()
    }
    /// The lines to add right after the attribute lines. `shown` is whether the stack's
    /// `minecraft:tooltip_display` shows the attribute modifiers at all.
    fn extra(
        &self,
        _stack: &ItemStack,
        _ctx: &AttributeTooltipContext,
        _shown: bool,
    ) -> Vec<(Text, u32)> {
        Vec::new()
    }
}

/// An [`AttributeTooltipListener`] that changes nothing.
pub struct NoAttributeListener;
impl AttributeTooltipListener for NoAttributeListener {}

/// The one attribute tooltip builder both routes use (the ordinary item tooltip and the recipe
/// book's search text): the filtered modifier lines when `shown`, then the lines listeners add,
/// even when the display hides the modifiers (`AddAttributeTooltipsEvent.shouldShow`). Returns the
/// modifier lines and the added ones, in order.
pub fn attribute_tooltip(
    stack: &ItemStack,
    modifiers: &[horizon_items::item_data::ModifierRow],
    ctx: &AttributeTooltipContext,
    shown: bool,
    listener: &dyn AttributeTooltipListener,
    translate: &dyn Fn(&str) -> Option<String>,
    style: &dyn Fn(&str) -> Option<AttributeStyle>,
) -> (Vec<(String, u32)>, Vec<(Text, u32)>) {
    let lines = if shown {
        let filter = listener.skipped(stack, ctx);
        attribute_lines_filtered(
            modifiers,
            ctx.player_base,
            &filter,
            ctx.advanced,
            translate,
            style,
        )
    } else {
        Vec::new()
    };
    (lines, listener.extra(stack, ctx, shown))
}

/// `ItemStack.addAttributeTooltips`: slot groups, colors and optional player
/// attack damage/speed bases. Recipe search has no player context.
pub fn attribute_lines(
    modifiers: &[horizon_items::item_data::ModifierRow],
    player_base: Option<[f64; 2]>,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, u32)> {
    attribute_lines_filtered(
        modifiers,
        player_base,
        &AttributeFilter::default(),
        false,
        translate,
        &|_| None,
    )
}

/// [`attribute_lines`] without the modifiers `filter` hides; a slot group with nothing left shows
/// no heading. Each attribute reads as its `style` says; `advanced` (F3+H) follows a mod
/// attribute's line with its modifier id (NeoForge's `IAttributeExtension.getDebugInfo`).
pub fn attribute_lines_filtered(
    modifiers: &[horizon_items::item_data::ModifierRow],
    player_base: Option<[f64; 2]>,
    filter: &AttributeFilter,
    advanced: bool,
    translate: &dyn Fn(&str) -> Option<String>,
    style: &dyn Fn(&str) -> Option<AttributeStyle>,
) -> Vec<(String, u32)> {
    let mut lines = Vec::new();
    for group in SLOT_GROUPS {
        let mut first = true;
        for horizon_items::item_data::ModifierRow {
            attribute,
            id: modifier,
            amount,
            operation,
            slot,
            ..
        } in modifiers
        {
            if slot != group || filter.skips(modifier, slot) || *amount == 0.0 {
                continue;
            }
            if std::mem::take(&mut first) {
                lines.push((String::new(), u32::MAX));
                lines.push((
                    translate(&format!("item.modifiers.{group}"))
                        .unwrap_or_else(|| format!("item.modifiers.{group}")),
                    rgba(170, 170, 170, 255),
                ));
            }
            let id = match operation.as_str() {
                "add_multiplied_base" => 1,
                "add_multiplied_total" => 2,
                _ => 0,
            };
            let path = attribute.strip_prefix("minecraft:").unwrap_or(attribute);
            let style = style(attribute).unwrap_or_default();
            let declared_base = style.tooltip.base_modifier.as_deref() == Some(modifier.as_str());
            let base = player_base
                .and_then(|[damage, speed]| match modifier.as_str() {
                    "minecraft:base_attack_damage" => Some(damage),
                    "minecraft:base_attack_speed" => Some(speed),
                    _ => None,
                })
                .or(player_base.and(style.player_base).filter(|_| declared_base));
            if let Some(line) = modifier_line(
                translate,
                path,
                amount + base.unwrap_or(0.0),
                id,
                base.is_some(),
                style.tooltip.display,
            ) {
                let (line, color) = if base.is_some() {
                    (format!(" {line}"), rgba(0, 170, 0, 255))
                } else {
                    (
                        line,
                        attribute_color(path, *amount > 0.0, style.tooltip.sentiment),
                    )
                };
                lines.push((line, color));
                if advanced && path.contains(':') {
                    lines.push((format!("  {modifier}"), rgba(85, 85, 85, 255)));
                }
            }
        }
    }
    lines
}
