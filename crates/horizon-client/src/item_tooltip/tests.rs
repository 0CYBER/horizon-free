use super::*;
use horizon_world::loot::PackOverlay;
use std::sync::Arc;

#[test]
fn disc_fragment_shows_music_disc_line_first() {
    let enchantments = Enchantments::default();
    let translate =
        |k: &str| (k == "item.minecraft.disc_fragment_5.desc").then(|| "Music Disc - 5".to_owned());
    let stack = ItemStack::new("minecraft:disc_fragment_5", 1);
    assert_eq!(
        disc_fragment_line(&stack, &translate).as_deref(),
        Some("Music Disc - 5")
    );
    let lines = detail_lines(
        &stack,
        None,
        &NoAttributeListener,
        &enchantments,
        &translate,
        &|_| None,
    );
    assert_eq!(lines.first().map(String::as_str), Some("Music Disc - 5"));
    let other = ItemStack::new("minecraft:stick", 1);
    assert_eq!(disc_fragment_line(&other, &translate), None);
    assert!(
        !detail_lines(
            &other,
            None,
            &NoAttributeListener,
            &enchantments,
            &translate,
            &|_| None,
        )
        .iter()
        .any(|l| l == "Music Disc - 5")
    );
}

/// `ItemStack.addToTooltip` reads the stack's own component: one the stack removes has no line,
/// though its item has it by default.
#[test]
fn a_removed_component_has_no_line() {
    let lines = |item: &str, removed: Option<&str>| {
        let mut stack = ItemStack::new(item, 1);
        if let Some(id) = removed {
            stack
                .data_mut()
                .set_other(id, Some(Tag::compound(Vec::<(&str, Tag)>::new())));
        }
        let display = tooltip_display(&stack, None);
        let translate = |_: &str| None;
        [
            instrument_line(&stack, &display, &translate).is_some(),
            bees_line(&stack, &display, &translate).is_some(),
            honey_line(&stack, &display, &translate).is_some(),
            ominous_bottle_line(&stack, &display, 20.0, &translate).is_some(),
            !stew_lines(&stack, true, &display, 20.0, &translate).is_empty(),
            !firework_lines(&stack, None, &translate).is_empty(),
        ]
    };
    let (horn, hive) = ("minecraft:goat_horn", "minecraft:beehive");
    let only = |shown: &[usize]| std::array::from_fn(|i| shown.contains(&i));
    assert_eq!(lines(hive, None), only(&[1, 2]));
    assert_eq!(lines(hive, Some("!minecraft:bees")), only(&[2]));
    assert_eq!(lines(hive, Some("!minecraft:block_state")), only(&[1]));
    for (item, id, line) in [
        (horn, "!minecraft:instrument", 0),
        (
            "minecraft:ominous_bottle",
            "!minecraft:ominous_bottle_amplifier",
            3,
        ),
        (
            "minecraft:suspicious_stew",
            "!minecraft:suspicious_stew_effects",
            4,
        ),
        ("minecraft:firework_rocket", "!minecraft:fireworks", 5),
    ] {
        assert_eq!(lines(item, None), only(&[line]), "{item}");
        assert_eq!(lines(item, Some(id)), only(&[]), "{item}");
    }
}

#[test]
fn styled_name_keeps_gradient_spans_and_explicit_italic() {
    let component = Tag::compound([
        ("text", Tag::String("".into())),
        (
            "extra",
            Tag::List(vec![
                Tag::compound([
                    ("text", Tag::String("A".into())),
                    ("color", Tag::String("#ff0000".into())),
                    ("italic", Tag::Byte(0)),
                ]),
                Tag::compound([
                    ("text", Tag::String("B".into())),
                    ("color", Tag::String("#0000ff".into())),
                ]),
            ]),
        ),
    ]);
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().custom_name = Some(component);
    let text = styled_name(&stack, || "unused".into());
    assert_eq!(text.plain(), "AB");
    assert_eq!(text.spans[0].style.color, Some(0xff0000));
    assert_eq!(text.spans[1].style.color, Some(0x0000ff));
    assert!(!text.spans[0].style.is_italic());
    assert!(text.spans[1].style.is_italic());
}

#[test]
fn tooltip_lines_strip_literal_section_codes() {
    // `SessionSearchTrees.getTooltipLines` maps each line through
    // `ChatFormatting.stripFormatting`: valid codes (colour, `§r`, an
    // uppercase decoration) go, an invalid `§z` and a trailing lone `§`
    // stay.
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().custom_name = Some(Tag::compound([(
        "text",
        Tag::String("§aRed§r Blade §z§".into()),
    )]));
    stack.data_mut().set_other(
        "minecraft:lore",
        Some(Tag::List(vec![
            Tag::String("§cSharp §Kedge".into()),
            // Invalid and trailing codes in lore stay, in string and in
            // component form alike (no legacy resolution runs first).
            Tag::String("§zY§".into()),
            Tag::compound([("text", Tag::String("§zY§".into()))]),
        ])),
    );
    let lines = lines(
        &stack,
        None,
        &NoAttributeListener,
        &Enchantments::default(),
        &|_| None,
        &|_| None,
    );
    assert_eq!(lines[0], "Red Blade §z§");
    assert_eq!(lines[1], "Sharp edge");
    assert_eq!(lines[2], "§zY§");
    assert_eq!(lines[3], "§zY§");
}

#[test]
fn lore_retains_translation_component() {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().set_other(
        "minecraft:lore",
        Some(Tag::List(vec![Tag::compound([
            ("translate", Tag::String("example.lore".into())),
            ("with", Tag::List(vec![Tag::String("argument".into())])),
        ])])),
    );
    let lines = lore_texts(&stack);
    // Decoding canonicalizes string arguments to literal text components.
    assert_eq!(
        lines[0].component(),
        serde_json::json!({
            "translate": "example.lore",
            "with": [{"text": "argument"}],
            "color": "dark_purple",
            "italic": true
        })
    );
    assert_eq!(
        lines[0].spans.last().unwrap().style.color,
        Some(crate::text::DARK_PURPLE)
    );
}

#[test]
fn lore_keeps_component_colours_under_dark_purple_italic() {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().set_other(
        "minecraft:lore",
        Some(Tag::List(vec![
            Tag::compound([
                ("text", Tag::String("Gold line".into())),
                ("color", Tag::String("gold".into())),
                ("italic", Tag::Byte(0)),
            ]),
            Tag::String("Plain lore".into()),
        ])),
    );
    let lines = lore_texts(&stack);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].plain(), "Gold line");
    assert_eq!(lines[0].spans[0].style.color, Some(crate::text::GOLD));
    assert!(!lines[0].spans[0].style.is_italic());
    assert_eq!(lines[1].plain(), "Plain lore");
    assert_eq!(
        lines[1].spans[0].style.color,
        Some(crate::text::DARK_PURPLE)
    );
    assert!(lines[1].spans[0].style.is_italic());
    assert!(tooltip_display(&stack, None).shows("minecraft:lore"));
    stack.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([(
            "hidden_components",
            Tag::List(vec![Tag::String("minecraft:lore".into())]),
        )])),
    );
    assert!(!tooltip_display(&stack, None).shows("minecraft:lore"));
}

#[test]
fn tooltip_display_controls_name_and_component_visibility() {
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    let display = tooltip_display(&stack, None);
    assert!(display.name_visible(false));
    assert!(display.shows("minecraft:attribute_modifiers"));

    stack.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([(
            "hidden_components",
            Tag::List(vec![Tag::String("minecraft:attribute_modifiers".into())]),
        )])),
    );
    let display = tooltip_display(&stack, None);
    assert!(display.name_visible(false));
    assert!(!display.shows("minecraft:attribute_modifiers"));
    assert!(display.shows("minecraft:enchantments"));

    stack.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([("hide_tooltip", Tag::Byte(1))])),
    );
    let display = tooltip_display(&stack, None);
    assert!(!display.name_visible(false));
    assert!(display.name_visible(true));
    assert!(!display.shows("minecraft:attribute_modifiers"));
}

/// An item that declares `minecraft:tooltip_display` hides those lines on every stack of it.
#[test]
fn an_items_default_tooltip_display_hides_its_lines() {
    let root = std::env::temp_dir().join(format!("horizon-default-display-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{"test:bag":{"minecraft:tooltip_display":{"hidden_components":["minecraft:lore"]}},
            "test:secret":{"minecraft:tooltip_display":{"hide_tooltip":true}}}"#,
    )
    .unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let items = Items::catalog(&root, &horizon_world::loot::PackOverlay::NONE, &defaults).unwrap();
    std::fs::remove_dir_all(&root).unwrap();

    let bag = ItemStack::new("test:bag", 1);
    let display = tooltip_display(&bag, items.get(&bag.item));
    assert!(!display.shows("minecraft:lore"));
    assert!(display.shows("minecraft:enchantments"));
    assert!(display.name_visible(false));

    let secret = ItemStack::new("test:secret", 1);
    assert!(!tooltip_display(&secret, items.get(&secret.item)).name_visible(false));
}

/// `BundleItem.getTooltipImage` is a tooltip detail of
/// `minecraft:bundle_contents`, so a `minecraft:tooltip_display` that
/// hides the component - or the whole tooltip - takes the contents grid
/// with it. The draw path asks for the grid through the same function.
#[test]
fn a_bundle_contents_grid_follows_the_tooltip_display() {
    // The grid is `BundleItem`'s: the table knows the bundle item.
    let mut items = Items::for_tests(Default::default());
    Arc::make_mut(&mut items.items).insert(
        "minecraft:bundle".into(),
        crate::items::ItemInfo {
            bundle: true,
            max_stack: 1,
            ..Default::default()
        },
    );
    let mut bundle = ItemStack::new("minecraft:bundle", 1);
    bundle.data_mut().bundle_contents = vec![ItemStack::new("minecraft:stone", 3)];
    assert!(bundle_tooltip(&items, &bundle, 0.0, 0.0, 96.0, 2).is_some());
    // A stack that is not a bundle has no grid.
    let stone = ItemStack::new("minecraft:stone", 1);
    assert!(bundle_tooltip(&items, &stone, 0.0, 0.0, 96.0, 2).is_none());
    // A display that hides the contents component hides the grid.
    bundle.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([(
            "hidden_components",
            Tag::List(vec![Tag::String("minecraft:bundle_contents".into())]),
        )])),
    );
    assert!(bundle_tooltip(&items, &bundle, 0.0, 0.0, 96.0, 2).is_none());
    // So does one that hides the whole tooltip.
    bundle.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([("hide_tooltip", Tag::Byte(1))])),
    );
    assert!(bundle_tooltip(&items, &bundle, 0.0, 0.0, 96.0, 2).is_none());
    // A component the display does not name leaves the grid alone.
    bundle.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([(
            "hidden_components",
            Tag::List(vec![Tag::String("minecraft:lore".into())]),
        )])),
    );
    assert!(bundle_tooltip(&items, &bundle, 0.0, 0.0, 96.0, 2).is_some());
}

#[test]
fn stew_effects_show_only_with_the_creative_flag() {
    let translate = |key: &str| {
        Some(
            match key {
                "effect.minecraft.fire_resistance" => "Fire Resistance",
                "effect.minecraft.weakness" => "Weakness",
                "effect.minecraft.saturation" => "Saturation",
                "effect.none" => "No Effects",
                "potion.whenDrank" => "When Applied:",
                "attribute.modifier.take.0" => "-%s %s",
                "attribute.name.attack_damage" => "Attack Damage",
                _ => return None,
            }
            .to_owned(),
        )
    };
    let (blue, red) = (rgba(85, 85, 255, 255), rgba(255, 85, 85, 255));
    let lines = |stack: &ItemStack, creative: bool| {
        stew_lines(
            stack,
            creative,
            &tooltip_display(stack, None),
            20.0,
            &translate,
        )
    };
    let mut stew = ItemStack::new("minecraft:suspicious_stew", 1);
    // The item's default, an empty list.
    assert_eq!(
        lines(&stew, true),
        [("No Effects".to_owned(), rgba(170, 170, 170, 255))]
    );
    stew.data_mut().stew_effects = vec![
        (Arc::from("minecraft:fire_resistance"), 60),
        (Arc::from("minecraft:weakness"), 140),
        (Arc::from("minecraft:saturation"), 7),
    ];
    assert!(lines(&stew, false).is_empty());
    assert_eq!(
        lines(&stew, true),
        [
            ("Fire Resistance (00:03)".to_owned(), blue),
            ("Weakness (00:07)".to_owned(), red),
            // 20 ticks or less: no duration.
            ("Saturation".to_owned(), blue),
            (String::new(), u32::MAX),
            ("When Applied:".to_owned(), rgba(170, 0, 170, 255)),
            ("-4 Attack Damage".to_owned(), red),
        ]
    );
    assert!(lines(&ItemStack::new("minecraft:bowl", 1), true).is_empty());
}

/// `PotionContents.addPotionTooltip` collects the attribute modifiers of
/// every effect, the stack's custom ones included.
#[test]
fn a_custom_effects_attribute_modifier_is_listed() {
    let translate = |key: &str| match key {
        "potion.whenDrank" => Some("When Applied:".to_owned()),
        "attribute.modifier.plus.0" => Some("+%s %s".to_owned()),
        "attribute.name.attack_damage" => Some("Attack Damage".to_owned()),
        _ => None,
    };
    let mut potion = ItemStack::new("minecraft:potion", 1);
    assert!(potion_modifier_lines(&potion, &translate).is_empty());
    potion.data_mut().potion_extra = vec![(
        "custom_effects".into(),
        Tag::List(vec![Tag::compound([
            ("id", Tag::String("minecraft:strength".into())),
            ("duration", Tag::Int(600)),
        ])]),
    )];
    let lines: Vec<_> = potion_modifier_lines(&potion, &translate)
        .into_iter()
        .map(|l| l.0)
        .collect();
    assert_eq!(lines, ["", "When Applied:", "+3 Attack Damage"]);
}

/// `MobEffect.createModifiers` covers haste, mining fatigue, health boost,
/// absorption and unluck too, each scaled by its amplifier.
#[test]
fn every_modifier_bearing_effect_is_listed_on_a_potion() {
    let translate = |key: &str| match key {
        "potion.whenDrank" => Some("When Applied:".to_owned()),
        "attribute.modifier.plus.0" => Some("+%s %s".to_owned()),
        "attribute.modifier.take.0" => Some("-%s %s".to_owned()),
        "attribute.modifier.plus.2" => Some("+%s%% %s".to_owned()),
        "attribute.modifier.take.2" => Some("-%s%% %s".to_owned()),
        "attribute.name.attack_speed" => Some("Attack Speed".to_owned()),
        "attribute.name.max_health" => Some("Max Health".to_owned()),
        "attribute.name.max_absorption" => Some("Max Absorption".to_owned()),
        "attribute.name.luck" => Some("Luck".to_owned()),
        _ => None,
    };
    let custom = |id: &str, amplifier: i32| {
        Tag::compound([
            ("id", Tag::String(id.into())),
            ("duration", Tag::Int(600)),
            ("amplifier", Tag::Int(amplifier)),
        ])
    };
    let mut potion = ItemStack::new("minecraft:potion", 1);
    potion.data_mut().potion_extra = vec![(
        "custom_effects".into(),
        Tag::List(vec![
            custom("minecraft:haste", 1),
            custom("minecraft:mining_fatigue", 0),
            custom("minecraft:health_boost", 0),
            custom("minecraft:absorption", 2),
            custom("minecraft:unluck", 0),
        ]),
    )];
    let (blue, red) = (rgba(85, 85, 255, 255), rgba(255, 85, 85, 255));
    assert_eq!(
        potion_modifier_lines(&potion, &translate),
        [
            (String::new(), u32::MAX),
            ("When Applied:".to_owned(), rgba(170, 0, 170, 255)),
            ("+20% Attack Speed".to_owned(), blue),
            ("-10% Attack Speed".to_owned(), red),
            ("+4 Max Health".to_owned(), blue),
            ("+12 Max Absorption".to_owned(), blue),
            ("-1 Luck".to_owned(), red),
        ]
    );
}

#[test]
fn ominous_bottle_lists_bad_omen_at_its_amplifier_for_100_minutes() {
    let enchantments = Enchantments::default();
    let lang = |key: &str| {
        Some(
            match key {
                "effect.minecraft.bad_omen" => "Bad Omen",
                "potion.withAmplifier" => "%s %s",
                "potion.withDuration" => "%s (%s)",
                "potion.potency.3" => "IV",
                _ => return None,
            }
            .to_owned(),
        )
    };
    let duration = crate::brewing::format_tick_duration(120_000, 20.0);
    let blue = rgba(85, 85, 255, 255);
    // The item's default amplifier, 0: no potency.
    let mut bottle = ItemStack::new("minecraft:ominous_bottle", 1);
    let line = |s: &ItemStack| ominous_bottle_line(s, &tooltip_display(s, None), 20.0, &lang);
    assert_eq!(
        line(&bottle),
        Some((format!("Bad Omen ({duration})"), blue))
    );
    bottle.data_mut().ominous_amplifier = Some(3);
    assert_eq!(
        line(&bottle),
        Some((format!("Bad Omen IV ({duration})"), blue))
    );
    assert!(
        lines(
            &bottle,
            None,
            &NoAttributeListener,
            &enchantments,
            &lang,
            &|_| None
        )
        .contains(&format!("Bad Omen IV ({duration})")),
        "{:?}",
        lines(
            &bottle,
            None,
            &NoAttributeListener,
            &enchantments,
            &lang,
            &|_| None
        )
    );
    // A numbered template, as some languages write it.
    let numbered = |key: &str| match key {
        "potion.withDuration" => Some("%2$s: %1$s".to_owned()),
        other => lang(other),
    };
    assert_eq!(
        ominous_bottle_line(&bottle, &tooltip_display(&bottle, None), 20.0, &numbered).map(|l| l.0),
        Some(format!("{duration}: Bad Omen IV"))
    );
    bottle.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([(
            "hidden_components",
            Tag::List(vec![Tag::String(
                "minecraft:ominous_bottle_amplifier".into(),
            )]),
        )])),
    );
    assert_eq!(line(&bottle), None);
    assert_eq!(line(&ItemStack::new("minecraft:glass_bottle", 1)), None);
}

#[test]
fn ominous_banner_keeps_its_default_hidden_pattern_tooltip() {
    let mut banner = crate::mobs::raider::ominous_banner();
    let display = tooltip_display(&banner, None);
    assert!(!display.shows("minecraft:banner_patterns"));

    banner.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::Compound(Default::default())),
    );
    let display = tooltip_display(&banner, None);
    assert!(display.shows("minecraft:banner_patterns"));
}

#[test]
fn ominous_banner_name_and_rarity_use_the_stack() {
    let translate = |key: &str| match key {
        "block.minecraft.ominous_banner" => Some("Ominous Banner".to_owned()),
        "block.minecraft.white_banner" => Some("White Banner".to_owned()),
        _ => None,
    };
    let mut banner = crate::mobs::raider::ominous_banner();
    assert_eq!(name_line(&banner, &translate), "Ominous Banner");
    assert_eq!(name_line(&banner, &|_| None), "Ominous Banner");
    assert_eq!(rarity(&banner, "common"), "uncommon");
    banner.data_mut().custom_name = Some(Tag::String("Captain's Standard".into()));
    assert_eq!(name_line(&banner, &translate), "Captain's Standard");
    let mut custom_item = ItemStack::new("minecraft:diamond_sword", 1);
    custom_item.data_mut().other.push((
        "minecraft:item_name".into(),
        Tag::String("Excalibur".into()),
    ));
    assert_eq!(name_line(&custom_item, &translate), "Excalibur");
    custom_item.data_mut().custom_name = Some(Tag::String("Custom Blade".into()));
    assert_eq!(name_line(&custom_item, &translate), "Custom Blade");
    banner.enchant("minecraft:unbreaking", 1);
    assert_eq!(rarity(&banner, "common"), "rare");
    let plain = ItemStack::new("minecraft:white_banner", 1);
    assert_eq!(name_line(&plain, &translate), "White Banner");
    assert_eq!(rarity(&plain, "common"), "common");
}

/// `/give @a stick[rarity=epic,enchantments={aqua_affinity:1}]`: the
/// stack's rarity wins over the item's, and stays epic when enchanted.
#[test]
fn a_stacks_rarity_component_sets_its_rarity() {
    let mut stick = ItemStack::new("minecraft:stick", 1);
    stick
        .data_mut()
        .other
        .push(("minecraft:rarity".into(), Tag::String("epic".into())));
    assert_eq!(rarity(&stick, "common"), "epic");
    stick.enchant("minecraft:aqua_affinity", 1);
    assert_eq!(rarity(&stick, "common"), "epic");
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    sword
        .data_mut()
        .other
        .push(("minecraft:rarity".into(), Tag::String("uncommon".into())));
    sword.enchant("minecraft:sharpness", 1);
    assert_eq!(rarity(&sword, "common"), "rare");
}

#[test]
fn lore_texts_handles_compound_lists() {
    // Direct command components from issue #6405
    let cmd = r#"[custom_name=[{"text":"Simple Custom Name","italic":false}],lore=[[{"text":"Simple Custom Lore","italic":false}]],rarity=epic,enchantments={aqua_affinity:1},unbreakable={}]"#;
    let comp = horizon_items::item_data::command_components(cmd).unwrap();
    let (damage, extra) = horizon_items::item_data::decode_components(Some(&comp));
    let stack = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: "minecraft:stick".into(),
        count: 1,
        damage,
        extra,
    };
    assert_eq!(rarity(&stack, "common"), "epic");
    let name = styled_name(&stack, || "fallback".into());
    assert_eq!(name.plain(), "Simple Custom Name");
    assert_eq!(name.spans[0].style.italic, Some(false));

    let lore = lore_texts(&stack);
    assert_eq!(lore.len(), 1);
    assert_eq!(lore[0].plain(), "Simple Custom Lore");
    assert_eq!(lore[0].spans[0].style.italic, Some(false));
    assert_eq!(lore[0].spans[0].style.color, Some(crate::text::DARK_PURPLE));
    assert!(tooltip_display(&stack, None).shows("minecraft:lore"));
}

/// `PotionItem.getName`: the hotbar's and the tooltip's name of a potion
/// with an `item_name` is its contents', and an arrow's the same.
#[test]
fn a_potion_with_an_item_name_is_named_by_its_contents() {
    let comp = horizon_items::item_data::command_components(
        r#"[item_name="Bottle",potion_contents={potion:"minecraft:long_swiftness"}]"#,
    )
    .unwrap();
    let (damage, extra) = horizon_items::item_data::decode_components(Some(&comp));
    let mut stack = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: "minecraft:potion".into(),
        count: 1,
        damage,
        extra,
    };
    let translate = |key: &str| match key {
        "item.minecraft.potion.effect.swiftness" => Some("Potion of Swiftness".to_owned()),
        "item.minecraft.tipped_arrow.effect.swiftness" => Some("Arrow of Swiftness".to_owned()),
        _ => None,
    };
    let name = styled_name(&stack, || name_line(&stack, &translate));
    assert_eq!(name.plain(), "Potion of Swiftness");
    stack.item = "minecraft:tipped_arrow".into();
    assert_eq!(name_line(&stack, &translate), "Arrow of Swiftness");
    // Any other item keeps its item_name.
    stack.item = "minecraft:stick".into();
    assert_eq!(styled_name(&stack, || "fallback".into()).plain(), "Bottle");
}

#[test]
fn name_line_translates_items_of_any_namespace() {
    let translate = |key: &str| match key {
        "item.example.ruby" => Some("Ruby".to_owned()),
        "block.example.ruby_block" => Some("Block of Ruby".to_owned()),
        "item.example.tools.chisel" => Some("Chisel".to_owned()),
        "item.minecraft.diamond" => Some("Diamond".to_owned()),
        _ => None,
    };
    let name = |id: &str| name_line(&ItemStack::new(id, 1), &translate);
    // `Util.makeDescriptionId`: the item's own namespace, `/` as `.`.
    assert_eq!(name("example:ruby"), "Ruby");
    assert_eq!(name("example:ruby_block"), "Block of Ruby");
    assert_eq!(name("example:tools/chisel"), "Chisel");
    assert_eq!(name("minecraft:diamond"), "Diamond");
    // No translation: the path, as the creative names fall back to.
    assert_eq!(name("example:raw_ruby"), "raw ruby");
}

/// `ItemStack.getHoverName`: a written book's non-blank title is its
/// name line (the sulfur cube line reads the absorbed stack's name the
/// same way); a blank title falls back to the item's name.
#[test]
fn name_line_reads_a_written_books_title() {
    let translate = |key: &str| match key {
        "item.minecraft.written_book" => Some("Written Book".to_owned()),
        _ => None,
    };
    let book = |title: &str| {
        crate::item_data::parse_stack(&format!(
            r#"{{id:"minecraft:written_book",count:1,components:{{"minecraft:written_book_content":{{title:"{title}",author:"A"}}}}}}"#
        ))
        .unwrap()
        .unwrap()
    };
    assert_eq!(name_line(&book("Log"), &translate), "Log");
    assert_eq!(name_line(&book(" "), &translate), "Written Book");
    assert_eq!(name_line(&book(""), &translate), "Written Book");
    // The title beats an item_name on both name paths alike.
    let labelled = crate::item_data::parse_stack(
        r#"{id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{title:"Log",author:"A"},"minecraft:item_name":"Label"}}"#,
    )
    .unwrap()
    .unwrap();
    assert_eq!(name_line(&labelled, &translate), "Log");
    assert_eq!(
        styled_name(&labelled, || name_line(&labelled, &translate)).plain(),
        "Log"
    );
}

/// The English lines of the components #20672 found missing.
fn component_lang(key: &str) -> Option<String> {
    Some(
        match key {
            "item.minecraft.brick" => "Brick",
            "item.minecraft.angler_pottery_sherd" => "Angler Pottery Sherd",
            "item.minecraft.skull_pottery_sherd" => "Skull Pottery Sherd",
            "item.intangible" => "Intangible",
            "item.disabled" => "Disabled item",
            "component.profile.dynamic" => "Dynamic",
            "sign.front_text" => "Front Text:",
            "sign.back_text" => "Back Text:",
            "entity.minecraft.sulfur_cube.content" => "Contains: %s",
            "block.minecraft.stone" => "Stone",
            _ => return None,
        }
        .to_owned(),
    )
}

fn snbt(text: &str) -> Tag {
    crate::command::snbt::parse_fully(text).unwrap()
}

#[test]
fn pot_decorations_list_the_set_sides_front_left_right_back() {
    let lines = |stack: &ItemStack| {
        pot_decoration_lines(stack, &tooltip_display(stack, None), &component_lang)
    };
    // The item's default: four bricks.
    let plain = ItemStack::new("minecraft:decorated_pot", 1);
    assert_eq!(lines(&plain), ["", "Brick", "Brick", "Brick", "Brick"]);
    // Stored back, left, right, front; a side left out prints nothing.
    let mut crafted = ItemStack::new("minecraft:decorated_pot", 1);
    let sherd = |id: &str| Some(ItemStack::new(id, 1));
    crafted.data_mut().pot_decorations = Some(Box::new([
        sherd("minecraft:skull_pottery_sherd"),
        None,
        sherd("minecraft:brick"),
        sherd("minecraft:angler_pottery_sherd"),
    ]));
    assert_eq!(
        lines(&crafted),
        ["", "Angler Pottery Sherd", "Brick", "Skull Pottery Sherd"]
    );
    // `PotDecorations.EMPTY`, and a patch that removes the component.
    crafted.data_mut().pot_decorations = Some(Box::new([None, None, None, None]));
    assert!(lines(&crafted).is_empty());
    let mut removed = ItemStack::new("minecraft:decorated_pot", 1);
    removed.data_mut().set_other(
        "!minecraft:pot_decorations",
        Some(Tag::Compound(Default::default())),
    );
    assert!(lines(&removed).is_empty());
}

#[test]
fn an_intangible_projectile_says_so() {
    let arrow = ItemStack::new("minecraft:arrow", 1);
    assert_eq!(
        intangible_line(&arrow, &tooltip_display(&arrow, None), &component_lang),
        None
    );
    let arrow = crate::arrows::drawn_ammo(&arrow, true);
    assert_eq!(
        intangible_line(&arrow, &tooltip_display(&arrow, None), &component_lang).as_deref(),
        Some("Intangible")
    );
}

#[test]
fn a_seeded_container_loot_says_its_contents_are_unknown() {
    let line = |stack: &ItemStack, info: Option<&ItemInfo>| {
        container_loot_line(stack, info, &tooltip_display(stack, None), &component_lang)
    };
    let plain = ItemStack::new("minecraft:chest", 1);
    assert_eq!(line(&plain, None), None);
    let mut seeded = ItemStack::new("minecraft:chest", 1);
    seeded.data_mut().set_other(
        "minecraft:container_loot",
        Some(snbt(
            r#"{loot_table:"minecraft:chests/simple_dungeon",seed:7L}"#,
        )),
    );
    // Vanilla's en_us carries no translation for this key, so the line
    // is the key itself; a translation, when one exists, is the line.
    assert_eq!(
        line(&seeded, None).as_deref(),
        Some("item.container.loot_table.unknown")
    );
    assert_eq!(
        container_loot_line(&seeded, None, &tooltip_display(&seeded, None), &|key| {
            (key == "item.container.loot_table.unknown").then_some("Unknown".to_owned())
        })
        .as_deref(),
        Some("Unknown")
    );
    // The item's default component shows it too, unless a patch removes it.
    let info = ItemInfo {
        components: vec!["minecraft:container_loot".to_owned()],
        ..Default::default()
    };
    assert_eq!(
        line(&plain, Some(&info)).as_deref(),
        Some("item.container.loot_table.unknown")
    );
    let mut removed = ItemStack::new("minecraft:chest", 1);
    removed.data_mut().set_other(
        "!minecraft:container_loot",
        Some(Tag::Compound(Default::default())),
    );
    assert_eq!(line(&removed, Some(&info)), None);
    // A tooltip display hiding the component hides its line.
    seeded.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([(
            "hidden_components",
            Tag::List(vec![Tag::String("minecraft:container_loot".into())]),
        )])),
    );
    assert_eq!(line(&seeded, None), None);
}

#[test]
fn a_disabled_item_needs_a_level_without_the_vanilla_features() {
    let line = |features: &[&str]| {
        disabled_line(
            &features.iter().map(|f| f.to_string()).collect::<Vec<_>>(),
            &component_lang,
        )
    };
    // No list names the vanilla default, as Horizon reads an empty one.
    assert_eq!(line(&[]), None);
    assert_eq!(line(&["minecraft:vanilla"]), None);
    assert_eq!(
        line(&["minecraft:vanilla", "minecraft:redstone_experiments"]),
        None
    );
    assert_eq!(
        line(&["minecraft:trade_rebalance"]).as_deref(),
        Some("Disabled item")
    );
    // Without a translation the key itself is the line.
    assert_eq!(
        disabled_line(&["minecraft:trade_rebalance".to_owned()], &|_| None).as_deref(),
        Some("item.disabled")
    );
}

#[test]
fn only_a_dynamic_profile_says_dynamic() {
    let line = |profile: Tag| {
        let mut head = ItemStack::new("minecraft:player_head", 1);
        head.data_mut()
            .set_other("minecraft:profile", Some(profile));
        dynamic_profile_line(&head, &tooltip_display(&head, None), &component_lang)
    };
    let dynamic = Some("Dynamic".to_owned());
    assert_eq!(line(Tag::String("Notch".into())), dynamic);
    assert_eq!(line(snbt(r#"{name:"Notch"}"#)), dynamic);
    assert_eq!(line(snbt("{id:[I;1,2,3,4]}")), dynamic);
    // A full profile, a partial one with properties, and an empty one are static.
    assert_eq!(line(snbt(r#"{name:"Notch",id:[I;1,2,3,4]}"#)), None);
    assert_eq!(
        line(snbt(
            r#"{name:"Notch",properties:[{name:"textures",value:"e30="}]}"#
        )),
        None
    );
    assert_eq!(line(snbt("{}")), None);
}

#[test]
fn sign_text_lists_a_side_unless_it_is_empty() {
    let lines = |front: &str| {
        let mut sign = ItemStack::new("minecraft:oak_sign", 1);
        sign.data_mut()
            .set_other("minecraft:sign_text_front", Some(snbt(front)));
        sign_text_lines(
            &sign,
            "minecraft:sign_text_front",
            "sign.front_text",
            &tooltip_display(&sign, None),
            &component_lang,
        )
        .into_iter()
        .map(|(text, _)| text.plain())
        .collect::<Vec<_>>()
    };
    assert_eq!(
        lines(r#"{messages:["Hello",{text:"there"},"",""]}"#),
        ["Front Text:", "  Hello", "  there", "  ", "  "]
    );
    // A dyed side with no words isn't `SignText.EMPTY`.
    assert_eq!(
        lines(r#"{messages:["","","",""],color:"red"}"#),
        ["Front Text:", "  ", "  ", "  ", "  "]
    );
    assert!(lines(r#"{messages:["","","",""]}"#).is_empty());
    assert!(lines(r#"{messages:["",{text:""},"",""],color:"black"}"#).is_empty());
}

#[test]
fn a_sulfur_cube_bucket_names_its_block() {
    let mut bucket = ItemStack::new("minecraft:sulfur_cube_bucket", 1);
    bucket.data_mut().set_other(
        "minecraft:sulfur_cube_content",
        Some(snbt(r#"{id:"minecraft:stone"}"#)),
    );
    let line = sulfur_cube_line(&bucket, &tooltip_display(&bucket, None), &component_lang);
    assert_eq!(line.map(|t| t.plain()).as_deref(), Some("Contains: Stone"));
}

#[test]
fn player_head_names_use_the_profile() {
    let translate = |key: &str| match key {
        "block.minecraft.player_head.named" => Some("%s's Head".to_owned()),
        "block.minecraft.player_head" => Some("Player Head".to_owned()),
        _ => None,
    };
    let mut named = ItemStack::new("minecraft:player_head", 1);
    named
        .data_mut()
        .set_other("minecraft:profile", Some(Tag::String("Notch".into())));
    assert_eq!(name_line(&named, &translate), "Notch's Head");

    let mut compound = ItemStack::new("minecraft:player_head", 1);
    compound.data_mut().set_other(
        "minecraft:profile",
        Some(Tag::compound([("name", Tag::String("Notch".into()))])),
    );
    assert_eq!(name_line(&compound, &translate), "Notch's Head");

    let mut id_only = ItemStack::new("minecraft:player_head", 1);
    id_only.data_mut().set_other(
        "minecraft:profile",
        Some(Tag::compound([("id", Tag::IntArray(vec![1, 2, 3, 4]))])),
    );
    assert_eq!(name_line(&id_only, &translate), "Player Head");

    named.data_mut().custom_name = Some(Tag::String("Trophy".into()));
    assert_eq!(name_line(&named, &translate), "Trophy");
}

#[test]
fn container_lines_list_five_stacks_then_how_many_more() {
    let mut chest = ItemStack::new("minecraft:chest", 1);
    for slot in [9u8, 1, 2, 3, 4, 5, 6] {
        chest
            .data_mut()
            .container
            .push((slot, ItemStack::new("minecraft:stone", u32::from(slot))));
    }
    let lang = |k: &str| {
        Some(
            match k {
                "item.container.item_count" => "%s x %s",
                "item.container.more_items" => "and %s more...",
                _ => return None,
            }
            .to_owned(),
        )
    };
    let name = |s: &ItemStack| s.item.trim_start_matches("minecraft:").to_owned();
    assert_eq!(
        container_lines(&chest, &name, &lang),
        [
            "1 x stone",
            "2 x stone",
            "3 x stone",
            "4 x stone",
            "5 x stone",
            "and 2 more..."
        ]
    );
    assert!(container_lines(&ItemStack::new("minecraft:chest", 1), &name, &lang).is_empty());
    // German writes the count after the name: "%2$s× %1$s".
    let german = |k: &str| match k {
        "item.container.item_count" => Some("%2$s× %1$s".to_owned()),
        other => lang(other),
    };
    assert_eq!(container_lines(&chest, &name, &german)[0], "stone× 1");
}

#[test]
fn fireworks_use_loaded_tooltip_translations() {
    let root = std::env::temp_dir().join(format!(
        "horizon-firework-tooltip-language-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    let dir = root.join("assets/minecraft/lang");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("en_us.json"),
        serde_json::to_vec(&serde_json::json!({
            "item.minecraft.firework_rocket.flight_duration": "Flight Duration: %s",
            "item.minecraft.firework_rocket.multiple_stars": "%s x %s",
            "item.minecraft.firework_star.shape.small_ball": "Small Ball",
            "item.minecraft.firework_star.red": "Red",
            "item.minecraft.firework_star.custom_color": "Custom",
            "item.minecraft.firework_star.fade_to": "Fade to",
            "item.minecraft.firework_star.trail": "Trail",
            "item.minecraft.firework_star.flicker": "Twinkle",
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let enchantments = crate::enchant::Enchantments::load(&root, &defaults).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let translate = |key: &str| enchantments.translate(key).map(str::to_owned);
    let mut rocket = ItemStack::new("minecraft:firework_rocket", 1);
    assert_eq!(
        firework_lines(&rocket, None, &translate),
        ["Flight Duration: 1"]
    );
    let explosion = crate::particles::FireworkExplosion {
        colors: vec![0xB3312C],
        fade: vec![0x123456],
        trail: true,
        twinkle: true,
        ..Default::default()
    };
    rocket.data_mut().fireworks = Some((3, vec![explosion.clone(), explosion.clone()]));
    assert_eq!(
        firework_lines(&rocket, None, &translate),
        [
            "Flight Duration: 3",
            "2 x Small Ball",
            "  Red",
            "  Fade to Custom",
            "  Trail",
            "  Twinkle",
        ]
    );
    let mut star = ItemStack::new("minecraft:firework_star", 1);
    star.data_mut().firework_explosion = Some(explosion);
    assert_eq!(
        firework_lines(&star, None, &translate),
        ["Small Ball", "Red", "Fade to Custom", "Trail", "Twinkle"]
    );
}

include!("tests_attributes.rs");
