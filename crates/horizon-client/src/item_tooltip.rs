//! Item tooltip formatting: equipment modifiers with a player's base values,
//! and lines without player context for the recipe book and creative search trees.
use crate::text::{GRAY, Text};
use crate::{
    bundle::TooltipLayout,
    enchant::Enchantments,
    hud::rgba,
    items::{ItemInfo, ItemStack, Items},
};
use horizon_core::nbt::Tag;
use horizon_world::attributes::{Display, Sentiment, Tooltip};
use mod_api::TooltipPlacement;
pub use mod_api::item::item_tooltip::TooltipDisplay;
/// Borrow the engine's modelled visibility without allocating an API stack.
/// `info` is the stack's item, whose default applies when the stack has none of its own.
pub fn tooltip_display<'a>(stack: &'a ItemStack, info: Option<&'a ItemInfo>) -> TooltipDisplay<'a> {
    TooltipDisplay::from_component(
        stack.tooltip_display(info),
        stack.data().is_some_and(|data| data.ominous_banner),
    )
}

fn is_potion_item(item: &str) -> bool {
    item.ends_with("potion") || item == "minecraft:tipped_arrow"
}

/// `PlayerHeadItem.getName`: a player head whose profile has a name is titled
/// after it.
pub struct PlayerHeadName(String);

impl PlayerHeadName {
    /// The title as `getName`'s `%s's Head` translation.
    pub fn title(&self, translate: &dyn Fn(&str) -> Option<String>) -> String {
        translate("block.minecraft.player_head.named")
            .unwrap_or_else(|| "%s's Head".to_owned())
            .replacen("%s", &self.0, 1)
    }
    /// The title as a component, for command feedback.
    pub fn text(&self) -> crate::text::Text {
        crate::text::Text::translate(
            "block.minecraft.player_head.named",
            &[crate::text::Text::literal(self.0.clone())],
        )
    }
}

/// The name in a player head's `minecraft:profile`, if it has one.
pub fn player_head_name(stack: &ItemStack) -> Option<PlayerHeadName> {
    if &*stack.item != "minecraft:player_head" {
        return None;
    }
    Some(PlayerHeadName(stack.profile_name()?))
}

/// The name line of `stack`, as the item's translation or, for potions and
/// smithing templates, its name component gives it.
pub fn name_line(stack: &ItemStack, translate: &dyn Fn(&str) -> Option<String>) -> String {
    let (namespace, path) = stack
        .item
        .split_once(':')
        .unwrap_or(("minecraft", &stack.item));
    if let Some(name) = stack.custom_name() {
        return name.to_owned();
    }
    // A potion's or tipped arrow's own name comes before its `item_name`.
    let contents = crate::brewing::contents_name_key(stack);
    // `ItemStack.getHoverName`: a written book's title, when it has one.
    if let Some(title) = stack
        .data()
        .and_then(|d| d.written.as_ref())
        .map(|w| w.title.as_str())
        .filter(|t| !horizon_core::java_character::is_blank(t))
    {
        return title.to_owned();
    }
    if contents.is_none()
        && let Some(name) = stack.item_name()
    {
        return name;
    }
    if stack.data().is_some_and(|d| d.ominous_banner) {
        return translate("block.minecraft.ominous_banner")
            .unwrap_or_else(|| "Ominous Banner".to_owned());
    }
    if let Some(head) = player_head_name(stack) {
        return head.title(translate);
    }
    let key = if contents.is_some() {
        contents
    } else if let Some(pattern) = path.strip_suffix("_armor_trim_smithing_template") {
        Some(format!("trim_pattern.minecraft.{pattern}"))
    } else if path == "netherite_upgrade_smithing_template" {
        Some("upgrade.minecraft.netherite_upgrade".to_owned())
    } else if path.ends_with("_banner_pattern") {
        // The item name component of the pattern items that have one.
        Some(format!("item.minecraft.{path}.new"))
    } else if &*stack.item == "minecraft:shield"
        && let Some(color) = stack.data().and_then(|d| d.base_color.as_deref())
    {
        // `ShieldItem.getName`: the banner's base colour names the shield.
        Some(format!("item.minecraft.shield.{color}"))
    } else {
        None
    };
    // `Item.getDescriptionId`: `Util.makeDescriptionId("item", id)`, or the
    // block's for a block item, in the item's own namespace.
    let id = format!("{namespace}.{}", path.replace('/', "."));
    key.and_then(|k| translate(&k))
        .or_else(|| translate(&format!("item.{id}")))
        .or_else(|| translate(&format!("block.{id}")))
        .unwrap_or_else(|| path.replace('_', " "))
}

/// ItemStack.getRarity: the stack's `minecraft:rarity` (the item's default
/// unless a command or server set it; the ominous banner's uncommon), then
/// the enchantment upgrade.
pub fn rarity<'a>(stack: &ItemStack, default: &'a str) -> &'a str {
    let set = match stack.data().and_then(|d| d.other("minecraft:rarity")) {
        Some(Tag::String(s)) => match &*s.to_string_lossy() {
            "common" => Some("common"),
            "uncommon" => Some("uncommon"),
            "rare" => Some("rare"),
            "epic" => Some("epic"),
            _ => None,
        },
        _ => None,
    };
    let rarity = if let Some(set) = set {
        set
    } else if stack
        .data()
        .is_some_and(|data| data.other("!minecraft:rarity").is_some())
    {
        "common"
    } else if stack.data().is_some_and(|data| data.ominous_banner) {
        "uncommon"
    } else {
        default
    };
    horizon_items::properties::ItemRarity::of(rarity, !stack.enchantments().is_empty()).as_str()
}

/// `ItemStack.components.size()`: the item's default components with the
/// stack's own changes applied.
pub fn component_count(stack: &ItemStack, info: Option<&ItemInfo>) -> usize {
    let mut keys: std::collections::HashSet<String> = info
        .map(|i| i.components.iter().cloned().collect())
        .unwrap_or_default();
    if let Some(Tag::Compound(patch)) = crate::item_data::components_tag(stack.damage, stack.data())
    {
        for key in patch.keys() {
            let key = key.to_string_lossy();
            match key.strip_prefix('!') {
                Some(removed) => keys.remove(removed),
                None => keys.insert(key),
            };
        }
    }
    keys.len()
}

/// Where each component detail of a tooltip starts, for the placements of the appenders a mod
/// registered. Recorded only when some appender is registered: otherwise it is empty.
pub struct DetailMarks {
    /// Each detail's component and the line it starts at, in the order they are listed.
    starts: Option<Vec<(&'static str, usize)>>,
    /// The line the details end at, before the durability and advanced lines.
    finish: usize,
}

impl DetailMarks {
    /// Marks for one tooltip; `registered` is whether any appender is registered.
    pub fn new(registered: bool) -> Self {
        Self {
            starts: registered.then(Vec::new),
            finish: 0,
        }
    }
    /// The detail of component `component` starts before line `at`.
    pub fn start(&mut self, component: &'static str, at: usize) {
        if let Some(starts) = &mut self.starts {
            starts.push((component, at));
        }
    }
    /// The details end before line `at`.
    pub fn end(&mut self, at: usize) {
        self.finish = at;
    }
}

/// The line and logical component boundary for a placement, with a rank at the same boundary.
fn anchor(
    placement: &TooltipPlacement,
    starts: &[(&str, usize)],
    end: usize,
) -> (usize, usize, u8) {
    let start_of = |id: &str| starts.iter().position(|(component, _)| *component == id);
    match placement {
        TooltipPlacement::BeforeAll => (starts.first().map_or(end, |s| s.1), 0, 0),
        TooltipPlacement::Before(id) => {
            let i = start_of(id.as_str()).unwrap_or(starts.len());
            (starts.get(i).map_or(end, |s| s.1), i, 1)
        }
        TooltipPlacement::After(id) => {
            let i = start_of(id.as_str()).map_or(starts.len(), |i| i + 1);
            (starts.get(i).map_or(end, |s| s.1), i, 0)
        }
        TooltipPlacement::AfterAll => (end, starts.len(), 2),
    }
}

/// `RegisterTooltipAppendersEvent`: adds the lines of each registered appender where its
/// placement puts them. `registered` yields (component, placement, its mod enabled, appender) in
/// registration order; an appender is asked only for a stack that carries its component and
/// whose tooltip `display` shows it.
pub fn add_appender_lines<'a, A: ?Sized + 'a>(
    lines: &mut Vec<(Text, u32)>,
    marks: &DetailMarks,
    stack: &ItemStack,
    info: Option<&ItemInfo>,
    append: impl Fn(&A, &ItemStack, &mut Vec<(Text, u32)>),
    registered: impl Iterator<Item = (&'a str, &'a TooltipPlacement, bool, &'a A)>,
) {
    let starts = marks.starts.as_deref().unwrap_or(&[]);
    let display = tooltip_display(stack, info);
    let mut added = Vec::new();
    for (seq, (component, placement, enabled, appender)) in registered.enumerate() {
        if !enabled || !display.shows(component) || !stack.carries_component(info, component) {
            continue;
        }
        let mut out = Vec::new();
        append(appender, stack, &mut out);
        let (at, boundary, rank) = anchor(placement, starts, marks.finish);
        added.push((at, boundary, rank, seq, out));
    }
    if added.is_empty() {
        return;
    }
    added.sort_by_key(|(at, boundary, rank, seq, _)| (*at, *boundary, *rank, *seq));
    let mut added = added.into_iter().peekable();
    let mut merged = Vec::with_capacity(lines.len());
    for (index, line) in std::mem::take(lines).into_iter().enumerate() {
        while let Some((_, _, _, _, out)) = added.next_if(|(at, ..)| *at <= index) {
            merged.extend(out);
        }
        merged.push(line);
    }
    merged.extend(added.flat_map(|(.., out)| out));
    *lines = merged;
}

/// `SmithingTemplateItem.appendHoverText`: the template's kind, what it applies to
/// and its ingredients (gray titles over blue descriptions); none for other items.
pub fn smithing_template_lines(
    stack: &ItemStack,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, u32)> {
    let path = stack.item.trim_start_matches("minecraft:");
    if !path.ends_with("_smithing_template") {
        return Vec::new();
    }
    let text = |key: &str| translate(key).unwrap_or_else(|| key.to_owned());
    let kind = if path == "netherite_upgrade_smithing_template" {
        "netherite_upgrade"
    } else {
        "armor_trim"
    };
    let (title, description) = (rgba(170, 170, 170, 255), rgba(85, 85, 255, 255));
    let described = |what: &str| {
        let key = format!("item.minecraft.smithing_template.{kind}.{what}");
        (format!(" {}", text(&key)), description)
    };
    vec![
        (text("item.minecraft.smithing_template"), title),
        (String::new(), u32::MAX),
        (text("item.minecraft.smithing_template.applies_to"), title),
        described("applies_to"),
        (text("item.minecraft.smithing_template.ingredients"), title),
        described("ingredients"),
    ]
}

/// `DiscFragmentItem.appendHoverText`: the gray "Music Disc - 5" line; none for
/// other items.
pub fn disc_fragment_line(
    stack: &ItemStack,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if &*stack.item != "minecraft:disc_fragment_5" {
        return None;
    }
    let key = "item.minecraft.disc_fragment_5.desc";
    Some(translate(key).unwrap_or_else(|| key.to_owned()))
}

/// The enchantment components in `ItemStack.addDetailsToTooltip` order.
pub fn enchantment_lines(
    stack: &ItemStack,
    display: &TooltipDisplay,
    enchantments: &Enchantments,
) -> Vec<(String, bool)> {
    let mut lines = Vec::new();
    if display.shows("minecraft:stored_enchantments") {
        lines.extend(enchantments.tooltip(stack.stored_enchantments()));
    }
    if display.shows("minecraft:enchantments") {
        lines.extend(enchantments.tooltip(stack.enchantments()));
    }
    lines
}

/// The lines of `stack` below its name that its components give, in
/// `ItemStack.addDetailsToTooltip` order. `style` answers each attribute's declared tooltip
/// style, as [`attribute_tooltip`]'s does.
pub fn detail_lines(
    stack: &ItemStack,
    info: Option<&ItemInfo>,
    attributes: &dyn AttributeTooltipListener,
    enchantments: &Enchantments,
    translate: &dyn Fn(&str) -> Option<String>,
    style: &dyn Fn(&str) -> Option<AttributeStyle>,
) -> Vec<String> {
    let text = |key: &str| translate(key).unwrap_or_else(|| key.to_owned());
    let path = stack.item.trim_start_matches("minecraft:");
    // `SessionSearchTrees` builds these with `TooltipContext.of(registries)`,
    // whose tick rate is 20 whatever `/tick rate` says.
    const SEARCH_TICK_RATE: f32 = 20.0;
    let mut lines = Vec::new();
    lines.extend(
        smithing_template_lines(stack, translate)
            .into_iter()
            .map(|l| l.0),
    );
    lines.extend(disc_fragment_line(stack, translate));
    let display = tooltip_display(stack, info);
    lines.extend(bees_line(stack, &display, translate));
    lines.extend(honey_line(stack, &display, translate));
    let data = stack.data();
    lines.extend(pot_decoration_lines(stack, &display, translate));
    lines.extend(firework_lines(stack, info, translate));
    // PotionContents.addToTooltip: the effects, then their attribute modifiers.
    if is_potion_item(&stack.item) {
        let scale = match path {
            "lingering_potion" => 0.25,
            "tipped_arrow" => 0.125,
            _ => 1.0,
        };
        lines.extend(
            crate::brewing::tooltip(stack, scale, SEARCH_TICK_RATE, translate)
                .into_iter()
                .map(|l| l.0),
        );
        lines.extend(
            potion_modifier_lines(stack, translate)
                .into_iter()
                .map(|l| l.0),
        );
    }
    lines.extend(jukebox_line(stack, info, &display, translate));
    // Trim.addToTooltip.
    if let Some((material, pattern)) = data
        .and_then(|d| d.trim.as_ref())
        .and_then(crate::item_data::trim::named)
    {
        let short = |s: &str| s.trim_start_matches("minecraft:").to_owned();
        lines.push(text("item.minecraft.smithing_template.upgrade"));
        lines.push(format!(
            " {}",
            text(&format!("trim_pattern.minecraft.{}", short(pattern)))
        ));
        lines.push(format!(
            " {}",
            text(&format!("trim_material.minecraft.{}", short(material)))
        ));
    }
    lines.extend(
        enchantment_lines(stack, &display, enchantments)
            .into_iter()
            .map(|(text, _)| text),
    );
    lines.extend(dyed_line(stack, &display, false, translate).map(|l| l.0));
    let modifiers =
        crate::item_attributes::attribute_modifiers_or(stack, info.map_or(&[], |i| &i.modifiers));
    // Recipe search has no player, no advanced flag and no creative slot.
    let ctx = AttributeTooltipContext {
        player_base: None,
        advanced: false,
        creative: false,
    };
    let (modifier_lines, added) = attribute_tooltip(
        stack, &modifiers, &ctx,
        // The search text lists attribute lines whatever the stack's display says, as before.
        true, attributes, translate, style,
    );
    lines.extend(modifier_lines.into_iter().map(|(line, _)| line));
    lines.extend(added.into_iter().map(|(text, _)| text.plain()));
    lines.extend(ominous_bottle_line(stack, &display, SEARCH_TICK_RATE, translate).map(|l| l.0));
    lines
}

/// `Fireworks.addToTooltip` (a rocket's flight duration, its explosions with
/// runs of equal ones counted) and `FireworkExplosion.addToTooltip` (a
/// star's), unless the stack's tooltip display hides them. A rocket without
/// the component has the item's default: flight duration 1, no explosions.
pub fn firework_lines(
    stack: &ItemStack,
    info: Option<&ItemInfo>,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    use crate::particles::FireworkExplosion;
    let text = |key: &str| translate(key).unwrap_or_else(|| key.to_owned());
    let shape = |e: &FireworkExplosion| {
        text(&format!(
            "item.minecraft.firework_star.shape.{}",
            e.shape.name()
        ))
    };
    // FireworkExplosion.appendColors: dye names (getColorName), comma-separated.
    let colors = |colors: &[u32]| {
        colors
            .iter()
            .map(|c| {
                match crate::particles::DYE_FIREWORK_COLORS
                    .iter()
                    .find(|(_, firework)| firework == c)
                {
                    Some((name, _)) => text(&format!("item.minecraft.firework_star.{name}")),
                    None => text("item.minecraft.firework_star.custom_color"),
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    // FireworkExplosion.addAdditionalTooltip.
    let details = |e: &FireworkExplosion, indent: &str, lines: &mut Vec<String>| {
        if !e.colors.is_empty() {
            lines.push(format!("{indent}{}", colors(&e.colors)));
        }
        if !e.fade.is_empty() {
            let fade = text("item.minecraft.firework_star.fade_to");
            lines.push(format!("{indent}{fade} {}", colors(&e.fade)));
        }
        if e.trail {
            lines.push(format!(
                "{indent}{}",
                text("item.minecraft.firework_star.trail")
            ));
        }
        if e.twinkle {
            lines.push(format!(
                "{indent}{}",
                text("item.minecraft.firework_star.flicker")
            ));
        }
    };
    let display = tooltip_display(stack, info);
    let data = stack.data();
    let mut lines = Vec::new();
    let fireworks = match data.and_then(|d| d.fireworks.as_ref()) {
        Some((flight, explosions)) => Some((*flight, explosions.as_slice())),
        None => (&*stack.item == "minecraft:firework_rocket"
            && !removes(stack, "minecraft:fireworks"))
        .then_some((1, &[][..])),
    };
    if let Some((flight, explosions)) = fireworks
        && display.shows("minecraft:fireworks")
    {
        if flight > 0 {
            lines.push(
                text("item.minecraft.firework_rocket.flight_duration").replacen(
                    "%s",
                    &flight.to_string(),
                    1,
                ),
            );
        }
        // Fireworks.addExplosionTooltip for each run of equal explosions.
        for run in explosions.chunk_by(|a, b| a == b) {
            let e = &run[0];
            lines.push(if run.len() == 1 {
                text("item.minecraft.firework_rocket.single_star").replacen("%s", &shape(e), 1)
            } else {
                text("item.minecraft.firework_rocket.multiple_stars")
                    .replacen("%s", &run.len().to_string(), 1)
                    .replacen("%s", &shape(e), 1)
            });
            details(e, "  ", &mut lines);
        }
    }
    if let Some(e) = data.and_then(|d| d.firework_explosion.as_ref())
        && display.shows("minecraft:firework_explosion")
    {
        lines.push(shape(e));
        details(e, "", &mut lines);
    }
    lines
}

/// `ItemContainerContents.addToTooltip`: "count x name" for the first five
/// stacks, by slot, then how many more there are (an italic line).
pub fn container_lines(
    stack: &ItemStack,
    name: &dyn Fn(&ItemStack) -> String,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    let Some(data) = stack.data() else {
        return Vec::new();
    };
    let mut slots: Vec<&(u8, ItemStack)> = data.container.iter().collect();
    slots.sort_by_key(|(slot, _)| *slot);
    let count = translate("item.container.item_count").unwrap_or_else(|| "%s x %s".into());
    let mut lines: Vec<String> = slots
        .iter()
        .take(5)
        .map(|(_, s)| horizon_protocol::text::format_java(&count, &[s.count.to_string(), name(s)]))
        .collect();
    if slots.len() > 5 {
        let more =
            translate("item.container.more_items").unwrap_or_else(|| "and %s more...".into());
        lines.push(horizon_protocol::text::format_java(
            &more,
            &[(slots.len() - 5).to_string()],
        ));
    }
    lines
}

/// Every line of `stack`'s tooltip, name first. `style` is as [`detail_lines`]'s.
/// The lines are the search trees' (`SessionSearchTrees.getTooltipLines`), so
/// literal `§` codes in a custom name or lore are stripped as
/// `ChatFormatting.stripFormatting` strips them.
pub fn lines(
    stack: &ItemStack,
    info: Option<&ItemInfo>,
    attributes: &dyn AttributeTooltipListener,
    enchantments: &Enchantments,
    translate: &dyn Fn(&str) -> Option<String>,
    style: &dyn Fn(&str) -> Option<AttributeStyle>,
) -> Vec<String> {
    let mut lines = vec![name_line(stack, translate)];
    if tooltip_display(stack, info).shows("minecraft:lore") {
        lines.extend(lore_search_lines(stack));
    }
    lines.extend(detail_lines(
        stack,
        info,
        attributes,
        enchantments,
        translate,
        style,
    ));
    lines
        .into_iter()
        .map(|l| crate::clipboard::strip_formatting(&l))
        .collect()
}

/// The lore lines as `Component.getString` gives them, for the search trees:
/// the component text before any legacy resolution, so `strip_formatting`
/// in [`lines`] sees the same codes vanilla's does (an invalid `§z` and a
/// trailing lone `§` stay). A string entry is that literal itself; a
/// component entry keeps its `§` codes in its spans until stripped.
fn lore_search_lines(stack: &ItemStack) -> Vec<String> {
    let Some(raw) = stack.data().and_then(|d| d.other("minecraft:lore")) else {
        return Vec::new();
    };
    let plain = |entry: &Tag| match entry {
        Tag::String(s) => s.to_string_lossy(),
        t => crate::entity_nbt::name_text(t).plain(),
    };
    match raw {
        Tag::List(entries) => entries.iter().map(plain).collect(),
        Tag::Compound(_) | Tag::String(_) => vec![plain(raw)],
        _ => Vec::new(),
    }
}

/// `ItemLore.addToTooltip`: each lore component under dark purple italic, with
/// the component's own styles (including explicit `false`) winning on children.
pub fn lore_texts(stack: &ItemStack) -> Vec<crate::text::Text> {
    let Some(raw) = stack.data().and_then(|d| d.other("minecraft:lore")) else {
        return Vec::new();
    };
    let base = crate::text::Style {
        color: Some(crate::text::DARK_PURPLE),
        italic: Some(true),
        ..Default::default()
    };
    let lines: &[Tag] = match raw {
        Tag::List(entries) => entries,
        Tag::Compound(_) | Tag::String(_) => std::slice::from_ref(raw),
        _ => return Vec::new(),
    };
    lines
        .iter()
        .map(|entry| {
            crate::entity_nbt::name_text(entry)
                .resolve_legacy()
                .with_style(&base)
        })
        .collect()
}

/// Preserve child colours and explicit styles in the stored hover name.
/// A custom name inherits italic from `ItemStack.getStyledHoverName`.
pub fn styled_name(stack: &ItemStack, fallback: impl FnOnce() -> String) -> crate::text::Text {
    if let Some(component) = stack.data().and_then(|d| d.custom_name.as_ref()) {
        return crate::entity_nbt::name_text(component).with_style(&crate::text::Style {
            italic: Some(true),
            ..Default::default()
        });
    }
    // `ItemStack.getHoverName`: a written book's title beats its item_name,
    // as in `name_line`.
    if let Some(title) = stack
        .data()
        .and_then(|d| d.written.as_ref())
        .map(|w| w.title.as_str())
        .filter(|t| !horizon_core::java_character::is_blank(t))
    {
        return crate::text::Text::literal(title);
    }
    // A potion or tipped arrow is named by its contents, not its `item_name`.
    if crate::brewing::contents_name_key(stack).is_none()
        && let Some(name) = stack.item_name_text()
    {
        return name;
    }
    crate::text::Text::untrusted_legacy(&fallback())
}

include!("item_tooltip/attributes.rs");
include!("item_tooltip/components.rs");

#[cfg(test)]
mod tests;

#[cfg(test)]
mod stack_modifier_tests;
