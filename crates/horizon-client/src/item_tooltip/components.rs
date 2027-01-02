// Component-specific item tooltip formatters (potions, banners, maps, books, adventure predicates, etc.).
/// The attribute modifiers a mob effect adds per amplifier level
/// (`MobEffects`): attribute, amount, operation id. The gameplay table
/// (`effects::effect_modifier`) is the one source for them.
fn effect_modifier(effect: &str) -> Option<(&'static str, f64, usize)> {
    let (attribute, _, amount, operation) = crate::effects::effect_modifier(effect)?;
    let operation = match operation {
        "add_value" => 0,
        "add_multiplied_base" => 1,
        "add_multiplied_total" => 2,
        _ => return None,
    };
    Some((
        attribute.trim_start_matches("minecraft:"),
        amount,
        operation,
    ))
}

/// `BundleItem.getTooltipImage`: the contents grid of a bundle, or None when
/// the stack is not one or `minecraft:tooltip_display` hides
/// `minecraft:bundle_contents` - the image is that component's tooltip
/// detail, so a display that hides the component hides the grid too.
pub fn bundle_tooltip(
    items: &Items,
    stack: &ItemStack,
    x: f32,
    y: f32,
    box_width: f32,
    description_lines: usize,
) -> Option<TooltipLayout> {
    tooltip_display(stack, items.get(&stack.item))
        .shows("minecraft:bundle_contents")
        .then(|| crate::bundle::tooltip_layout(items, stack, x, y, box_width, description_lines))
        .flatten()
}

/// Whether `stack` is a hive item whose own data leaves it the default of component `id`.
fn is_beehive_with_default(stack: &ItemStack, id: &str) -> bool {
    matches!(&*stack.item, "minecraft:beehive" | "minecraft:bee_nest") && !removes(stack, id)
}

/// Whether `stack` removes its item's component `id` (a `!id` entry).
fn removes(stack: &ItemStack, id: &str) -> bool {
    stack
        .data()
        .is_some_and(|d| d.other(&format!("!{id}")).is_some())
}

/// `InstrumentComponent.addToTooltip`: the instrument's description. A goat
/// horn without the component has the item's default, the ponder horn.
pub fn instrument_line(
    stack: &ItemStack,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if !display.shows("minecraft:instrument") {
        return None;
    }
    let id = match stack.data().and_then(|d| d.other("minecraft:instrument")) {
        Some(Tag::String(id)) => id.to_string_lossy(),
        // An inline instrument carries its own description.
        Some(inline) => {
            return inline
                .get("description")
                .map(|d| crate::entity_nbt::name_text(d).plain());
        }
        None if &*stack.item == "minecraft:goat_horn"
            && !removes(stack, "minecraft:instrument") =>
        {
            "minecraft:ponder_goat_horn".to_owned()
        }
        None => return None,
    };
    let key = format!("instrument.{}", id.replacen(':', ".", 1));
    Some(translate(&key).unwrap_or(key))
}

/// `TropicalFish.COMMON_VARIANTS`: pattern, base colour and pattern colour of
/// the 22 named fish (`entity.minecraft.tropical_fish.predefined.<index>`).
const COMMON_TROPICAL_FISH: [(&str, &str, &str); 22] = [
    ("stripey", "orange", "gray"),
    ("flopper", "gray", "gray"),
    ("flopper", "gray", "blue"),
    ("clayfish", "white", "gray"),
    ("sunstreak", "blue", "gray"),
    ("kob", "orange", "white"),
    ("spotty", "pink", "light_blue"),
    ("blockfish", "purple", "yellow"),
    ("clayfish", "white", "red"),
    ("spotty", "white", "yellow"),
    ("glitter", "white", "gray"),
    ("clayfish", "white", "orange"),
    ("dasher", "cyan", "pink"),
    ("brinely", "lime", "light_blue"),
    ("betty", "red", "white"),
    ("snooper", "gray", "red"),
    ("blockfish", "red", "white"),
    ("flopper", "white", "yellow"),
    ("kob", "red", "white"),
    ("sunstreak", "gray", "white"),
    ("dasher", "cyan", "yellow"),
    ("flopper", "yellow", "yellow"),
];

/// `TropicalFish.Pattern.addToTooltip`: a bucket of tropical fish names a
/// common variant, or else shows the pattern and then the base colour (with
/// the pattern colour when it differs), all in italic gray. Only a stack that
/// has the pattern component shows it.
pub fn tropical_fish_lines(stack: &ItemStack, display: &TooltipDisplay) -> Vec<Text> {
    if !display.shows("minecraft:tropical_fish/pattern") {
        return Vec::new();
    }
    let Some(data) = stack.data() else {
        return Vec::new();
    };
    let name = |key: &str, default: &'static str| match data.other(key) {
        Some(Tag::String(s)) => s
            .to_string_lossy()
            .trim_start_matches("minecraft:")
            .to_owned(),
        _ => default.to_owned(),
    };
    let Some(Tag::String(pattern)) = data.other("minecraft:tropical_fish/pattern") else {
        return Vec::new();
    };
    let pattern = pattern
        .to_string_lossy()
        .trim_start_matches("minecraft:")
        .to_owned();
    let base = name("minecraft:tropical_fish/base_color", "white");
    let color = name("minecraft:tropical_fish/pattern_color", "white");
    let styled = |t: Text| t.italic().with_color(GRAY);
    let common = COMMON_TROPICAL_FISH
        .iter()
        .position(|(p, b, c)| *p == pattern && *b == base && *c == color);
    if let Some(index) = common {
        let key = format!("entity.minecraft.tropical_fish.predefined.{index}");
        return vec![styled(Text::translate(&key, &[]))];
    }
    let mut colors = Text::translate(&format!("color.minecraft.{base}"), &[]);
    if base != color {
        colors = colors
            .append(", ")
            .append(Text::translate(&format!("color.minecraft.{color}"), &[]));
    }
    vec![
        styled(Text::translate(
            &format!("entity.minecraft.tropical_fish.type.{pattern}"),
            &[],
        )),
        styled(colors),
    ]
}

/// `MapId.addToTooltip`: a map whose data is not known (`map` is `None`, else
/// its `locked` flag and `scale`) reads "Unknown Map"; a known one gives its
/// id (unless it has a custom name or is to be locked or scaled), "Locked"
/// when it is or is being locked, and with advanced tooltips its scale (a
/// copy being scaled one up, at most 4) and level.
pub fn map_id_lines(
    stack: &ItemStack,
    display: &TooltipDisplay,
    advanced: bool,
    map: Option<(bool, u8)>,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    let Some(id) = stack.data().and_then(|d| d.map_id) else {
        return Vec::new();
    };
    if !display.shows("minecraft:map_id") {
        return Vec::new();
    }
    let text = |key: &str, fallback: &str| translate(key).unwrap_or_else(|| fallback.to_owned());
    let Some((locked, scale)) = map else {
        return vec![text("filled_map.unknown", "Unknown Map")];
    };
    // MapPostProcessing: 0 lock, 1 scale.
    let post = stack.data().and_then(|d| d.map_post_processing);
    let mut lines = Vec::new();
    if stack.custom_name().is_none() && post.is_none() {
        lines.push(text("filled_map.id", "ID #%s").replacen("%s", &id.to_string(), 1));
    }
    if locked || post == Some(0) {
        lines.push(text("filled_map.locked", "Locked"));
    }
    if advanced {
        let scale = (scale + u8::from(post == Some(1))).min(4);
        lines.push(text("filled_map.scale", "Scaling at 1:%s").replacen(
            "%s",
            &(1u32 << scale).to_string(),
            1,
        ));
        lines.push(
            text("filled_map.level", "(Level %s/%s)")
                .replacen("%s", &scale.to_string(), 1)
                .replacen("%s", "4", 1),
        );
    }
    lines
}

/// `Bees.addToTooltip`: how many bees a hive item holds (a hive item without
/// the component has the item's default, none).
pub fn bees_line(
    stack: &ItemStack,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if !display.shows("minecraft:bees") {
        return None;
    }
    let bees = match stack.data().and_then(|d| d.other("minecraft:bees")) {
        Some(Tag::List(bees)) => bees.len(),
        Some(_) => return None,
        None if is_beehive_with_default(stack, "minecraft:bees") => 0,
        None => return None,
    };
    let text =
        translate("container.beehive.bees").unwrap_or_else(|| "container.beehive.bees".into());
    Some(
        text.replacen("%s", &bees.to_string(), 1)
            .replacen("%s", "3", 1),
    )
}

/// `SeededContainerLoot.addToTooltip`: the contents of a seeded container stay
/// unknown until it is opened. Vanilla's `en_us` has no line for
/// `item.container.loot_table.unknown`, so an untranslated key shows as
/// itself, as every other component line here falls back.
pub fn container_loot_line(
    stack: &ItemStack,
    info: Option<&ItemInfo>,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    (display.shows("minecraft:container_loot")
        && stack.carries_component(info, "minecraft:container_loot"))
    .then(|| {
        translate("item.container.loot_table.unknown")
            .unwrap_or_else(|| "item.container.loot_table.unknown".into())
    })
}

/// `TypedEntityData.addToTooltip` for a spawn egg: in Peaceful, the red
/// "Disabled in Peaceful" under an egg whose entity type is not allowed there
/// (`EntityType.isAllowedInPeaceful`). The type is the one in the egg's
/// `entity_data` component, else the egg's own (`zombie_spawn_egg`), as
/// `block_entity_item::entity_data_type` reads it. `allowed_in_peaceful` answers for an
/// entity type id; one it does not know is allowed.
pub fn spawn_egg_peaceful_line(
    stack: &ItemStack,
    info: Option<&ItemInfo>,
    peaceful: bool,
    display: &TooltipDisplay,
    allowed_in_peaceful: &dyn Fn(&str) -> bool,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if !peaceful || !display.shows("minecraft:entity_data") {
        return None;
    }
    // `TypedEntityData.addToTooltip`: effective `entity_data`, or none when removed.
    let id = crate::block_entity_item::entity_data_type_with(stack, info)?;
    (!allowed_in_peaceful(&id)).then(|| {
        translate("item.spawn_egg.peaceful").unwrap_or_else(|| "item.spawn_egg.peaceful".into())
    })
}

/// `BlockItemStateProperties.addToTooltip`: a hive item's honey level (a hive
/// item without the component has the item's default, 0).
pub fn honey_line(
    stack: &ItemStack,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if !display.shows("minecraft:block_state") {
        return None;
    }
    let level = match stack.data().and_then(|d| d.other("minecraft:block_state")) {
        Some(Tag::Compound(state)) => {
            match state.get(&horizon_core::nbt::JavaString::from("honey_level")) {
                Some(Tag::String(level)) => level.to_string_lossy().parse::<u32>().ok()?,
                _ => return None,
            }
        }
        Some(_) => return None,
        None if is_beehive_with_default(stack, "minecraft:block_state") => 0,
        None => return None,
    };
    let text =
        translate("container.beehive.honey").unwrap_or_else(|| "container.beehive.honey".into());
    Some(
        text.replacen("%s", &level.to_string(), 1)
            .replacen("%s", "5", 1),
    )
}

/// `WrittenBookContent.addToTooltip`: "by <author>" and the generation.
pub fn written_book_lines(
    stack: &ItemStack,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    let text = |key: &str| translate(key).unwrap_or_else(|| key.to_owned());
    let Some(book) = stack
        .data()
        .and_then(|d| d.written.as_ref())
        .filter(|_| display.shows("minecraft:written_book_content"))
    else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if !horizon_core::java_character::is_blank(&book.author) {
        lines.push(
            crate::text::format_translation(
                &text("book.byAuthor"),
                &[crate::text::Text::literal(&book.author)],
            )
            .plain(),
        );
    }
    lines.push(text(&format!("book.generation.{}", book.generation)));
    lines
}

/// `JukeboxPlayable.addToTooltip`: the song's description.
pub fn jukebox_line(
    stack: &ItemStack,
    info: Option<&ItemInfo>,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    const JUKEBOX_PLAYABLE: &str = "minecraft:jukebox_playable";
    if !display.shows(JUKEBOX_PLAYABLE) {
        return None;
    }
    let song = match stack.data().and_then(|data| data.other(JUKEBOX_PLAYABLE)) {
        Some(Tag::String(song)) => song.to_string_lossy(),
        // An inline song carries its own description.
        Some(inline) => {
            return inline
                .get("description")
                .map(|d| crate::entity_nbt::name_text(d).plain());
        }
        None if crate::item_data::ingredient_components::removed(stack, JUKEBOX_PLAYABLE) => {
            return None;
        }
        None => info?.jukebox_song.clone()?,
    };
    let key = format!("jukebox_song.{}", song.replacen(':', ".", 1));
    Some(translate(&key).unwrap_or(key))
}

/// `DyedItemColor.addToTooltip`: "Dyed" (italic, the flag), or with advanced
/// tooltips the colour's hex code.
pub fn dyed_line(
    stack: &ItemStack,
    display: &TooltipDisplay,
    advanced: bool,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<(String, bool)> {
    let rgb = stack.data()?.dyed_color?;
    if !display.shows("minecraft:dyed_color") {
        return None;
    }
    let text = |key: &str| translate(key).unwrap_or_else(|| key.to_owned());
    Some(if advanced {
        let hex = format!("#{:06X}", rgb & 0xFF_FFFF);
        (text("item.color").replacen("%s", &hex, 1), false)
    } else {
        (text("item.dyed"), true)
    })
}

/// `ItemStack.UNBREAKABLE_TOOLTIP`.
pub fn unbreakable_line(
    stack: &ItemStack,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    (stack.data()?.other("minecraft:unbreakable").is_some()
        && display.shows("minecraft:unbreakable"))
    .then(|| translate("item.unbreakable").unwrap_or_else(|| "item.unbreakable".into()))
}

/// `ItemStack.DISABLED_ITEM_TOOLTIP` for a player: red, when the level's
/// enabled features do not cover the item's required features. Every item
/// in 26.3 requires the vanilla set alone (the `Item.Properties` default;
/// block items and spawn eggs inherit their block's and entity type's,
/// which are the same set), and an empty enabled list is that default, as
/// Horizon reads it elsewhere (`FeatureFlags`, the LAN feature sync). The
/// caller answers the player half of vanilla's condition: a crossbow's
/// projectile and the search trees take their details with none.
pub fn disabled_line(
    enabled_features: &[String],
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let vanilla_enabled = enabled_features.is_empty()
        || enabled_features
            .iter()
            .any(|f| f == "minecraft:vanilla" || f == "vanilla");
    (!vanilla_enabled).then(|| translate("item.disabled").unwrap_or_else(|| "item.disabled".into()))
}

/// `ItemStack.INTANGIBLE_TOOLTIP`: creative ammo and a multishot crossbow's extra arrows
/// (`ProjectileWeaponItem.useAmmo`), gray.
pub fn intangible_line(
    stack: &ItemStack,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    (stack.data()?.other(crate::arrows::INTANGIBLE).is_some()
        && display.shows(crate::arrows::INTANGIBLE))
    .then(|| translate("item.intangible").unwrap_or_else(|| "item.intangible".into()))
}

/// `PotDecorations.addToTooltip`: unless every side is unset (`PotDecorations.EMPTY`), an empty
/// line, then the hover name of each side that is set, front, left, right and back, gray. A
/// decorated pot whose patch leaves the component out has its type's
/// `PotDecorations.allBrick`, which the stack data elides; one whose patch removes it has none.
pub fn pot_decoration_lines(
    stack: &ItemStack,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    if !display.shows("minecraft:pot_decorations") {
        return Vec::new();
    }
    let data = stack.data();
    let brick = ItemStack::new("minecraft:brick", 1);
    // Stored back, left, right, front.
    let [back, left, right, front] = match data.and_then(|d| d.pot_decorations.as_deref()) {
        Some(sides) => sides.each_ref().map(Option::as_ref),
        None if &*stack.item == "minecraft:decorated_pot"
            && !data.is_some_and(|d| d.other("!minecraft:pot_decorations").is_some()) =>
        {
            [Some(&brick); 4]
        }
        None => return Vec::new(),
    };
    let sides = [front, left, right, back];
    if sides.iter().all(Option::is_none) {
        return Vec::new();
    }
    let mut lines = vec![String::new()];
    lines.extend(sides.into_iter().flatten().map(|s| name_line(s, translate)));
    lines
}

/// `ResolvableProfile.Dynamic.addToTooltip`: `component.profile.dynamic`, gray. `CODEC` and
/// `ResolvableProfile.create` make a `Dynamic` profile of a bare name, or of a partial profile
/// with a name or an id but not both and no properties; a full one (`STORED_GAME_PROFILE`: id
/// and name) or any other partial is `Static`, which prints nothing.
pub fn dynamic_profile_line(
    stack: &ItemStack,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let dynamic = match stack.data()?.other("minecraft:profile")? {
        Tag::String(_) => true,
        profile @ Tag::Compound(_) => {
            let no_properties = match profile.get("properties") {
                None => true,
                Some(Tag::List(list)) => list.is_empty(),
                Some(Tag::Compound(map)) => map.is_empty(),
                Some(_) => false,
            };
            no_properties && profile.get("name").is_some() != profile.get("id").is_some()
        }
        _ => false,
    };
    (dynamic && display.shows("minecraft:profile")).then(|| {
        translate("component.profile.dynamic").unwrap_or_else(|| "component.profile.dynamic".into())
    })
}

/// `SignText.createTooltip` for `component` (`minecraft:sign_text_front` under
/// `sign.front_text`, `minecraft:sign_text_back` under `sign.back_text`): unless the side is
/// `SignText.EMPTY` (four empty lines, black, not glowing), the gray title and then each of its
/// four messages after two spaces, in the message's own style.
pub fn sign_text_lines(
    stack: &ItemStack,
    component: &str,
    title_key: &str,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<(Text, u32)> {
    let Some(raw) = stack.data().and_then(|d| d.other(component)) else {
        return Vec::new();
    };
    if !display.shows(component) {
        return Vec::new();
    }
    let side = crate::block_entity_nbt::sign_side(Some(raw));
    let lines = |key: &str| match side.get(key) {
        Some(Tag::List(list)) => Some(list.as_slice()),
        _ => None,
    };
    let blank = |list: Option<&[Tag]>| {
        list.is_none_or(|l| {
            l.iter()
                .all(|m| matches!(m, Tag::String(s) if s.to_string_lossy().is_empty()))
        })
    };
    let messages = lines("messages").unwrap_or_default();
    let empty = blank(Some(messages))
        && blank(lines("filtered_messages"))
        && matches!(side.get("color"), Some(Tag::String(c)) if c.to_string_lossy() == "black")
        && matches!(side.get("has_glowing_text"), Some(Tag::Byte(0)));
    if empty {
        return Vec::new();
    }
    let title = translate(title_key).unwrap_or_else(|| title_key.to_owned());
    let mut out = vec![(Text::legacy(&title), rgba(170, 170, 170, 255))];
    for message in messages {
        let text = crate::entity_nbt::name_text(message).resolve_legacy();
        out.push((Text::literal("  ").append(text), u32::MAX));
    }
    out
}

/// `SulfurCubeContent.addToTooltip`: `entity.minecraft.sulfur_cube.content` with the absorbed
/// block's hover name, gray and italic, on a bucket of sulfur cube.
pub fn sulfur_cube_line(
    stack: &ItemStack,
    display: &TooltipDisplay,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<Text> {
    let content = stack.data()?.other("minecraft:sulfur_cube_content")?;
    if !display.shows("minecraft:sulfur_cube_content") {
        return None;
    }
    let block = crate::item_data::template_from(content)?;
    let template = translate("entity.minecraft.sulfur_cube.content")
        .unwrap_or_else(|| "entity.minecraft.sulfur_cube.content".into());
    let name = Text::literal(name_line(&block, translate));
    Some(
        crate::text::format_translation(&template, &[name])
            .with_color(GRAY)
            .italic(),
    )
}

/// `ItemStack.addDetailsToTooltip`'s adventure lines, `can_break` then
/// `can_place_on`: each shown one adds an empty line, its gray header
/// (`AdventureModePredicate.CAN_BREAK_HEADER` / `CAN_PLACE_HEADER`) and
/// `AdventureModePredicate.computeTooltip`: `item.canUse.unknown` in gray when
/// some predicate names no blocks, else every distinct block of the
/// predicates' holder sets by its name (`Block.getName`) in dark gray.
/// `tag_blocks` lists the blocks of a block tag.
pub fn adventure_lines(
    stack: &ItemStack,
    display: &TooltipDisplay,
    tag_blocks: &dyn Fn(&str) -> Vec<String>,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, u32)> {
    let text = |key: &str| translate(key).unwrap_or_else(|| key.to_owned());
    let namespaced = |id: &str| {
        if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        }
    };
    let (gray, dark_gray) = (rgba(170, 170, 170, 255), rgba(85, 85, 85, 255));
    let mut lines = Vec::new();
    for (component, header) in [
        ("minecraft:can_break", "item.canBreak"),
        ("minecraft:can_place_on", "item.canPlace"),
    ] {
        let Some(tag) = stack.data().and_then(|d| d.other(component)) else {
            continue;
        };
        if !display.shows(component) {
            continue;
        }
        lines.push((String::new(), u32::MAX));
        lines.push((text(header), gray));
        let predicates: Vec<&Tag> = match tag {
            Tag::List(list) => list.iter().collect(),
            single => vec![single],
        };
        if predicates.iter().any(|p| p.get("blocks").is_none()) {
            lines.push((text("item.canUse.unknown"), gray));
            continue;
        }
        let mut blocks: Vec<String> = Vec::new();
        for p in predicates {
            let ids = match p.get("blocks") {
                Some(Tag::String(entry)) => {
                    let entry = entry.to_string_lossy();
                    match entry.strip_prefix('#') {
                        Some(tag) => tag_blocks(&namespaced(tag)),
                        None => vec![namespaced(&entry)],
                    }
                }
                Some(Tag::List(entries)) => entries
                    .iter()
                    .filter_map(|e| match e {
                        Tag::String(id) => Some(namespaced(&id.to_string_lossy())),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            for id in ids {
                if !blocks.contains(&id) {
                    blocks.push(id);
                }
            }
        }
        for id in blocks {
            lines.push((
                text(&format!("block.{}", id.replacen(':', ".", 1))),
                dark_gray,
            ));
        }
    }
    lines
}

/// `OminousBottleAmplifier.addToTooltip`: the effect the bottle gives,
/// `MobEffectInstance(BAD_OMEN, 120000, amplifier)`, listed as
/// `PotionContents.addPotionTooltip` lists it, in the colour of Bad Omen's
/// category (NEUTRAL, blue). An ominous bottle without the component has the
/// item's default amplifier, 0. The duration counts at `tick_rate`
/// (`TooltipContext.tickRate`).
pub fn ominous_bottle_line(
    stack: &ItemStack,
    display: &TooltipDisplay,
    tick_rate: f32,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Option<(String, u32)> {
    const BAD_OMEN_TICKS: i32 = 120_000;
    let amplifier = stack.data().and_then(|d| d.ominous_amplifier).or_else(|| {
        (&*stack.item == "minecraft:ominous_bottle"
            && !removes(stack, "minecraft:ominous_bottle_amplifier"))
        .then_some(0)
    })?;
    if !display.shows("minecraft:ominous_bottle_amplifier") {
        return None;
    }
    use crate::text::format_translation;
    let text = |key: &str, fallback: &str| translate(key).unwrap_or_else(|| fallback.to_owned());
    // PotionContents.getPotionDescription.
    let mut line = Text::literal(text(
        "effect.minecraft.bad_omen",
        "effect.minecraft.bad_omen",
    ));
    if amplifier > 0 {
        let potency = translate(&format!("potion.potency.{amplifier}"))
            .unwrap_or_else(|| crate::enchant::level_name(u32::from(amplifier) + 1));
        line = format_translation(
            &text("potion.withAmplifier", "%s %s"),
            &[line, Text::literal(potency)],
        );
    }
    let duration = Text::literal(crate::brewing::format_tick_duration(
        BAD_OMEN_TICKS,
        tick_rate,
    ));
    let line = format_translation(&text("potion.withDuration", "%s (%s)"), &[line, duration]);
    Some((line.plain(), rgba(85, 85, 255, 255)))
}

/// `PotionContents.addPotionTooltip`'s attribute block: an empty line, "When
/// Applied:" and the modifiers of the potion's effects (blue for a gain, red
/// for a loss); nothing for a potion whose effects add none.
pub fn potion_modifier_lines(
    stack: &ItemStack,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, u32)> {
    if !is_potion_item(&stack.item) {
        return Vec::new();
    }
    let effects = crate::brewing::contents_effects(stack);
    effect_modifier_lines(
        effects
            .iter()
            .map(|(effect, _, amplifier)| (*effect, *amplifier)),
        translate,
    )
}

/// `addPotionTooltip`'s attribute block for (effect id, amplifier) entries.
fn effect_modifier_lines<'a>(
    effects: impl IntoIterator<Item = (&'a str, i32)>,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, u32)> {
    let applied: Vec<(String, u32)> = effects
        .into_iter()
        .flat_map(|(effect, amplifier)| {
            let vanilla = effect_modifier(effect.trim_start_matches("minecraft:"));
            let declared = if vanilla.is_none() {
                crate::brewing::mod_effect_modifiers(effect)
            } else {
                &[]
            };
            let scale = (amplifier + 1) as f64;
            vanilla
                .into_iter()
                .chain(declared.iter().filter_map(|m| {
                    let op = match m.operation {
                        "add_value" => 0,
                        "add_multiplied_base" => 1,
                        "add_multiplied_total" => 2,
                        _ => return None,
                    };
                    Some((m.attribute.trim_start_matches("minecraft:"), m.amount, op))
                }))
                .filter_map(move |(attribute, amount, operation)| {
                    let amount = amount * scale;
                    let line = modifier_line(
                        translate,
                        attribute,
                        amount,
                        operation,
                        false,
                        Display::Ranged,
                    )?;
                    let color = if amount > 0.0 {
                        rgba(85, 85, 255, 255)
                    } else {
                        rgba(255, 85, 85, 255)
                    };
                    Some((line, color))
                })
        })
        .collect();
    if applied.is_empty() {
        return applied;
    }
    let mut lines = vec![
        (String::new(), u32::MAX),
        (
            translate("potion.whenDrank").unwrap_or_else(|| "potion.whenDrank".into()),
            rgba(170, 0, 170, 255),
        ),
    ];
    lines.extend(applied);
    lines
}

/// `SuspiciousStewEffects.addToTooltip`: only with the creative tooltip flag,
/// the stew's effects as `PotionContents.addPotionTooltip` lists them (each in
/// its `MobEffectCategory` colour, "No Effects" for none), then their
/// attribute modifiers. The durations count at `tick_rate`
/// (`TooltipContext.tickRate`).
pub fn stew_lines(
    stack: &ItemStack,
    creative: bool,
    display: &TooltipDisplay,
    tick_rate: f32,
    translate: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, u32)> {
    let effects = stack.data().map_or(&[][..], |d| &d.stew_effects[..]);
    // The component is the item's default (empty) on a suspicious stew.
    if !creative
        || (effects.is_empty()
            && (&*stack.item != "minecraft:suspicious_stew"
                || removes(stack, "minecraft:suspicious_stew_effects")))
        || !display.shows("minecraft:suspicious_stew_effects")
    {
        return Vec::new();
    }
    if effects.is_empty() {
        let none = translate("effect.none").unwrap_or_else(|| "No Effects".into());
        return vec![(none, rgba(170, 170, 170, 255))];
    }
    // `Entry.createEffectInstance`: amplifier 0.
    let entries = effects.iter().map(|(id, duration)| (&**id, *duration, 0));
    let mut lines: Vec<(String, u32)> =
        crate::brewing::effect_lines(entries, 1.0, tick_rate, translate)
            .into_iter()
            .map(|(line, category)| {
                // MobEffectCategory.getTooltipFormatting: harmful red, else blue.
                let color = match category {
                    crate::brewing::Category::Harmful => rgba(255, 85, 85, 255),
                    _ => rgba(85, 85, 255, 255),
                };
                (line, color)
            })
            .collect();
    lines.extend(effect_modifier_lines(
        effects.iter().map(|(id, _)| (&**id, 0)),
        translate,
    ));
    lines
}
