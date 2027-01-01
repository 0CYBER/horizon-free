#[test]
fn amounts_use_two_decimals_at_most() {
    assert_eq!(format_amount(8.0), "8");
    assert_eq!(format_amount(3.2000000953674316), "3.2");
    assert_eq!(format_amount(2.8200000524520874), "2.82");
    assert_eq!(format_amount(0.125), "0.12");
    assert_eq!(format_amount(0.375), "0.38");
}

#[test]
fn extreme_amounts_print_as_the_reference_does() {
    let lang = |k: &str| {
        Some(
            match k {
                "attribute.modifier.plus.0" => "+%s %s",
                "attribute.modifier.take.0" => "-%s %s",
                "attribute.modifier.equals.0" => "%s %s",
                "attribute.modifier.plus.1" => "+%s%% %s",
                "attribute.modifier.take.1" => "-%s%% %s",
                "attribute.modifier.equals.1" => "%s%% %s",
                "attribute.name.armor" => "Armor",
                "attribute.name.speed" => "Speed",
                _ => return None,
            }
            .to_owned(),
        )
    };
    let line = |attribute, amount, total, display| {
        modifier_line(&lang, attribute, amount, 0, total, display)
    };
    let plain = |amount, total| line("armor", amount, total, Display::Ranged);
    let percent = |amount, total| line("speed", amount, total, Display::Percentage);
    let cases = [
        (f64::INFINITY, false, "+\u{221e} Armor", "+\u{221e}% Speed"),
        (
            f64::NEG_INFINITY,
            false,
            "-\u{221e} Armor",
            "-\u{221e}% Speed",
        ),
        (f64::INFINITY, true, "\u{221e} Armor", "\u{221e}% Speed"),
        (
            f64::NEG_INFINITY,
            true,
            "-\u{221e} Armor",
            "-\u{221e}% Speed",
        ),
        (f64::NAN, false, "-NaN Armor", "-NaN% Speed"),
        (f64::NAN, true, "NaN Armor", "NaN% Speed"),
        (-0.001, true, "-0 Armor", "-0.1% Speed"),
        (-0.00001, true, "-0 Armor", "-0% Speed"),
        (-0.0, true, "-0 Armor", "-0% Speed"),
    ];
    for (amount, total, want_plain, want_percent) in cases {
        assert_eq!(
            plain(amount, total).as_deref(),
            Some(want_plain),
            "{amount} {total}"
        );
        assert_eq!(
            percent(amount, total).as_deref(),
            Some(want_percent),
            "{amount} {total}"
        );
    }
    // A zero amount, either sign, is no line when it is not a total.
    assert_eq!(plain(-0.0, false), None);
}

#[test]
fn equipment_attributes_use_player_totals_and_slot_group_colors() {
    let modifiers = [
        ("attack_damage", "base_attack_damage", 6.0, "mainhand"),
        ("attack_speed", "base_attack_speed", -2.4, "mainhand"),
        ("armor", "armor", 3.0, "head"),
    ]
    .map(|(attribute, id, amount, slot)| {
        horizon_items::item_data::ModifierRow::new(
            &format!("minecraft:{attribute}"),
            &format!("minecraft:{id}"),
            amount,
            "add_value",
            slot,
        )
    });
    let root = std::env::temp_dir().join(format!(
        "horizon-tooltip-language-{}-{}",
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
            "item.modifiers.mainhand": "When in Main Hand:",
            "item.modifiers.head": "When on Head:",
            "attribute.modifier.equals.0": "%s %s",
            "attribute.modifier.plus.0": "+%s %s",
            "attribute.modifier.take.0": "-%s %s",
            "attribute.name.attack_damage": "Attack Damage",
            "attribute.name.attack_speed": "Attack Speed",
            "attribute.name.armor": "Armor",
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let enchantments = crate::enchant::Enchantments::load(&root, &defaults).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let lang = |key: &str| enchantments.translate(key).map(str::to_owned);
    let green = rgba(0, 170, 0, 255);
    let gray = rgba(170, 170, 170, 255);
    let blue = rgba(85, 85, 255, 255);
    let red = rgba(255, 85, 85, 255);
    assert_eq!(
        attribute_lines(&modifiers, Some([1.0, 4.0]), &lang),
        [
            (String::new(), u32::MAX),
            ("When in Main Hand:".into(), gray),
            (" 7 Attack Damage".into(), green),
            (" 1.6 Attack Speed".into(), green),
            (String::new(), u32::MAX),
            ("When on Head:".into(), gray),
            ("+3 Armor".into(), blue),
        ]
    );
    let recipe = attribute_lines(&modifiers, None, &lang);
    assert_eq!(recipe[2], ("+6 Attack Damage".into(), blue));
    assert_eq!(recipe[3], ("-2.4 Attack Speed".into(), red));
    let custom_base = attribute_lines(&modifiers, Some([2.0, 6.0]), &lang);
    assert_eq!(custom_base[2].0, " 8 Attack Damage");
    assert_eq!(custom_base[3].0, " 3.6 Attack Speed");
    assert_eq!(
        modifier_line(&lang, "attack_damage", 0.0, 0, true, Display::Ranged).as_deref(),
        Some("0 Attack Damage")
    );
}

/// A declared attribute reads as its display says (`PercentageAttribute`, `BooleanAttribute`),
/// its base modifier reads as the green total with a player and as a plain line without one,
/// and F3+H follows a mod attribute's line with its modifier id.
#[test]
fn a_declared_attribute_reads_as_its_display_and_base_modifier() {
    use horizon_items::item_data::ModifierRow;
    let rows = [
        ("mymod:swim", "mymod:boots", 0.05),
        ("mymod:glide", "mymod:wings", 1.0),
        ("mymod:mana", "mymod:base_mana", 5.0),
        ("mymod:glide", "mymod:clipped", 0.0),
    ]
    .map(|(attribute, id, amount)| {
        ModifierRow::new(attribute, id, amount, "add_value", "mainhand")
    });
    let lang = |key: &str| {
        Some(
            match key {
                "item.modifiers.mainhand" => "When in Main Hand:",
                "attribute.modifier.plus.0" => "+%s %s",
                "attribute.modifier.plus.1" => "+%s%% %s",
                "attribute.modifier.equals.0" => "%s %s",
                "horizon.attribute.modifier.enabled" => "%s: Enabled",
                "horizon.attribute.modifier.disabled" => "%s: Disabled",
                "attribute.name.mymod.swim" => "Swim Speed",
                "attribute.name.mymod.glide" => "Gliding",
                "attribute.name.mymod.mana" => "Mana",
                _ => return None,
            }
            .to_owned(),
        )
    };
    let style = |attribute: &str| {
        let (display, base_modifier) = match attribute {
            "mymod:swim" => (Display::Percentage, None),
            "mymod:glide" => (Display::Boolean, None),
            "mymod:mana" => (Display::Ranged, Some("mymod:base_mana".to_owned())),
            _ => return None,
        };
        Some(AttributeStyle {
            tooltip: Tooltip {
                display,
                base_modifier,
                ..Tooltip::default()
            },
            player_base: Some(10.0),
        })
    };
    let lines = |player: Option<[f64; 2]>, advanced: bool| -> Vec<(String, u32)> {
        let filter = AttributeFilter::default();
        attribute_lines_filtered(&rows, player, &filter, advanced, &lang, &style)
            .into_iter()
            .skip(2)
            .collect()
    };
    let (blue, green, debug) = (
        rgba(85, 85, 255, 255),
        rgba(0, 170, 0, 255),
        rgba(85, 85, 85, 255),
    );
    assert_eq!(
        lines(Some([1.0, 4.0]), false),
        [
            ("+5% Swim Speed".to_owned(), blue),
            ("Gliding: Enabled".to_owned(), blue),
            (" 15 Mana".to_owned(), green),
        ]
    );
    // Recipe search has no player: the base modifier is a plain line.
    assert_eq!(lines(None, false)[2], ("+5 Mana".to_owned(), blue));
    let advanced = lines(None, true);
    assert_eq!(advanced.len(), 6);
    assert_eq!(advanced[1], ("  mymod:boots".to_owned(), debug));
}

/// A Percentage attribute's added value reads through the percent translation, whatever
/// its word order, and Boolean modifiers use enabled, disabled or invalid instead of numbers.
#[test]
fn a_percentage_reads_through_the_percent_translation_and_booleans_name_their_state() {
    let lang = |key: &str| {
        Some(
            match key {
                "attribute.modifier.plus.1" => "%2$s: +%1$s%%",
                "attribute.modifier.take.1" => "%2$s: -%1$s%%",
                "horizon.attribute.modifier.disabled" => "%s: Disabled",
                "horizon.attribute.modifier.enabled" => "%s: Enabled",
                "horizon.attribute.modifier.invalid" => "%s: not valid",
                "attribute.name.mymod.swim" => "Swim Speed",
                "attribute.name.mymod.glide" => "Gliding",
                _ => return None,
            }
            .to_owned(),
        )
    };
    let line =
        |attribute, amount, display| modifier_line(&lang, attribute, amount, 0, false, display);
    assert_eq!(
        line("mymod:swim", 0.05, Display::Percentage).as_deref(),
        Some("Swim Speed: +5%")
    );
    assert_eq!(
        line("mymod:swim", -0.5, Display::Percentage).as_deref(),
        Some("Swim Speed: -50%")
    );
    assert_eq!(line("mymod:swim", 0.0, Display::Percentage), None);
    for (amount, operation, expected) in [
        (1.0, 0, "Gliding: Enabled"),
        (0.0, 0, "Gliding: not valid"),
        (-1.0, 0, "Gliding: not valid"),
        (-1.0, 2, "Gliding: Disabled"),
        (-1.5, 2, "Gliding: Disabled"),
        (-1.99, 2, "Gliding: Disabled"),
        (0.5, 2, "Gliding: not valid"),
        (0.5, 1, "Gliding: not valid"),
        (f64::NAN, 0, "Gliding: not valid"),
    ] {
        assert_eq!(
            modifier_line(
                &lang,
                "mymod:glide",
                amount,
                operation,
                false,
                Display::Boolean
            )
            .as_deref(),
            Some(expected)
        );
    }
}

/// The recipe book's search text reads each attribute as its declared style says.
#[test]
fn the_search_text_reads_declared_attribute_styles() {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    let row = |attribute: &str, amount: f64| {
        Tag::compound([
            ("type", Tag::String(attribute.into())),
            ("id", Tag::String("mymod:charm".into())),
            ("amount", Tag::Double(amount.to_bits())),
            ("operation", Tag::String("add_value".into())),
            ("slot", Tag::String("mainhand".into())),
        ])
    };
    stack.data_mut().set_other(
        "minecraft:attribute_modifiers",
        Some(Tag::List(vec![
            row("mymod:swim", 0.05),
            row("mymod:glide", 0.0),
        ])),
    );
    let lang = |key: &str| {
        Some(
            match key {
                "attribute.modifier.plus.0" => "+%s %s",
                "attribute.modifier.plus.1" => "+%s%% %s",
                "horizon.attribute.modifier.disabled" => "%s: Disabled",
                "attribute.name.mymod.swim" => "Swim Speed",
                "attribute.name.mymod.glide" => "Gliding",
                _ => return None,
            }
            .to_owned(),
        )
    };
    let style = |attribute: &str| {
        let display = match attribute {
            "mymod:swim" => Display::Percentage,
            "mymod:glide" => Display::Boolean,
            _ => return None,
        };
        Some(AttributeStyle {
            tooltip: Tooltip {
                display,
                ..Tooltip::default()
            },
            player_base: None,
        })
    };
    let enchantments = Enchantments::default();
    let search = |style: &dyn Fn(&str) -> Option<AttributeStyle>| {
        lines(
            &stack,
            None,
            &NoAttributeListener,
            &enchantments,
            &lang,
            style,
        )
    };
    let styled = search(&style);
    assert!(styled.iter().any(|l| l == "+5% Swim Speed"), "{styled:?}");
    assert!(!styled.iter().any(|l| l.contains("Gliding")), "{styled:?}");
    // Without the catalog both read as plain numbers, as before.
    let plain = search(&|_| None);
    assert!(plain.iter().any(|l| l == "+0.05 Swim Speed"), "{plain:?}");
    assert!(!plain.iter().any(|l| l.contains("Gliding")), "{plain:?}");
}

fn sword_rows() -> Vec<horizon_items::item_data::ModifierRow> {
    use horizon_items::item_data::ModifierRow;
    vec![
        ModifierRow::new(
            "minecraft:attack_damage",
            "minecraft:base_attack_damage",
            6.0,
            "add_value",
            "mainhand",
        ),
        ModifierRow::new(
            "minecraft:attack_speed",
            "minecraft:base_attack_speed",
            -2.4,
            "add_value",
            "mainhand",
        ),
        ModifierRow::new("minecraft:armor", "mod:plating", 3.0, "add_value", "head"),
    ]
}

#[test]
fn a_filter_hides_modifiers_by_id_group_or_all_and_drops_empty_headings() {
    let rows = sword_rows();
    let lang = |key: &str| Some(key.to_owned());
    let text = |filter: &AttributeFilter| -> Vec<String> {
        attribute_lines_filtered(&rows, None, filter, false, &lang, &|_| None)
            .into_iter()
            .map(|(line, _)| line)
            .collect()
    };
    let all = text(&AttributeFilter::default());
    assert_eq!(all.len(), 7, "two headings, three modifiers, two blanks");
    assert_eq!(
        all,
        text(&AttributeFilter {
            ids: vec!["mod:nothing".into()],
            ..Default::default()
        }),
        "an id no modifier has hides nothing"
    );
    // A bare name is `minecraft:`'s.
    let no_damage = text(&AttributeFilter {
        ids: vec!["base_attack_damage".into()],
        ..Default::default()
    });
    assert_eq!(no_damage.len(), 6);
    assert!(!no_damage.iter().any(|l| l.contains("attack_damage")));
    // Hiding a group takes its heading with it.
    let no_head = text(&AttributeFilter {
        groups: vec!["head".into()],
        ..Default::default()
    });
    assert!(!no_head.iter().any(|l| l.contains("item.modifiers.head")));
    assert!(
        no_head
            .iter()
            .any(|l| l.contains("item.modifiers.mainhand"))
    );
    assert_eq!(no_head.len(), 4);
    assert!(
        text(&AttributeFilter {
            skip_all: true,
            ..Default::default()
        })
        .is_empty()
    );
}

/// Answers the two questions as a mod's two hooks would.
struct Hide(AttributeFilter, Vec<(&'static str, u32)>);
impl AttributeTooltipListener for Hide {
    fn skipped(&self, _: &ItemStack, _: &AttributeTooltipContext) -> AttributeFilter {
        // Only a shown display gathers skips; the second case below hides the modifiers.
        assert_ne!(
            self.0,
            AttributeFilter::default(),
            "gather asked with nothing shown"
        );
        self.0.clone()
    }
    fn extra(&self, _: &ItemStack, ctx: &AttributeTooltipContext, shown: bool) -> Vec<(Text, u32)> {
        assert!(ctx.player_base.is_none());
        assert_eq!(shown, self.0 != AttributeFilter::default());
        self.1.iter().map(|&(t, c)| (Text::legacy(t), c)).collect()
    }
}

#[test]
fn the_builder_filters_then_adds_even_when_the_display_hides_the_modifiers() {
    let rows = sword_rows();
    let lang = |key: &str| Some(key.to_owned());
    let stack = ItemStack::new("minecraft:diamond_sword", 1);
    let ctx = AttributeTooltipContext {
        player_base: None,
        advanced: false,
        creative: false,
    };
    let (lines, added) = attribute_tooltip(
        &stack,
        &rows,
        &ctx,
        true,
        &Hide(
            AttributeFilter {
                groups: vec!["mainhand".into()],
                ..Default::default()
            },
            vec![("Rune: fire", 7)],
        ),
        &lang,
        &|_| None,
    );
    assert_eq!(lines.len(), 3, "only the head modifier is left");
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].1, 7);
    // The display hides the modifiers: no gather, but the lines are still asked for.
    let (lines, added) = attribute_tooltip(
        &stack,
        &rows,
        &ctx,
        false,
        &Hide(AttributeFilter::default(), vec![("note", u32::MAX)]),
        &lang,
        &|_| None,
    );
    assert!(lines.is_empty());
    assert_eq!(added.len(), 1);
}

#[test]
#[ignore = "daily"]
fn equipment_attributes_with_prepared_items_and_language() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
    );
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let items = crate::items::Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    let enchantments = crate::enchant::Enchantments::load(&root, &defaults).unwrap();
    let translate = |key: &str| enchantments.translate(key).map(str::to_owned);
    for (item, expected) in [
        (
            "minecraft:diamond_sword",
            [
                "",
                "When in Main Hand:",
                " 7 Attack Damage",
                " 1.6 Attack Speed",
            ],
        ),
        (
            "minecraft:diamond_helmet",
            ["", "When on Head:", "+3 Armor", "+2 Armor Toughness"],
        ),
    ] {
        let info = items.get(item).unwrap();
        let lines = attribute_lines(&info.modifiers, Some([1.0, 4.0]), &translate);
        assert_eq!(
            lines
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<Vec<_>>(),
            expected,
            "{item}"
        );
    }
}

#[test]
fn modifier_lines_follow_the_sign_and_operation() {
    let lang = |k: &str| {
        Some(
            match k {
                "attribute.modifier.plus.2" => "+%s%% %s",
                "attribute.modifier.take.2" => "-%s%% %s",
                "attribute.name.movement_speed" => "Speed",
                _ => return None,
            }
            .to_owned(),
        )
    };
    assert_eq!(
        modifier_line(&lang, "movement_speed", 0.2, 2, false, Display::Ranged).as_deref(),
        Some("+20% Speed")
    );
    assert_eq!(
        modifier_line(&lang, "movement_speed", -0.6, 2, false, Display::Ranged).as_deref(),
        Some("-60% Speed")
    );
    assert_eq!(
        modifier_line(&lang, "movement_speed", 0.0, 2, false, Display::Ranged),
        None
    );
}

#[test]
fn test_russian_wooden_sword_modifiers() {
    let lang = |k: &str| {
        Some(
            match k {
                "attribute.modifier.equals.0" => "%2$s: %1$s",
                "attribute.modifier.plus.0" => "%2$s: +%1$s",
                "attribute.modifier.take.0" => "%2$s: -%1$s",
                "attribute.modifier.equals.2" => "%2$s: %1$s%%",
                "attribute.modifier.plus.2" => "%2$s: +%1$s%%",
                "attribute.modifier.take.2" => "%2$s: -%1$s%%",
                "attribute.name.attack_damage" => "Урон при атаке",
                "attribute.name.attack_speed" => "Скорость атаки",
                "attribute.name.movement_speed" => "Скорость",
                _ => return None,
            }
            .to_owned(),
        )
    };
    assert_eq!(
        modifier_line(&lang, "attack_damage", 4.0, 0, true, Display::Ranged).as_deref(),
        Some("Урон при атаке: 4")
    );
    assert_eq!(
        modifier_line(&lang, "attack_speed", 1.6, 0, true, Display::Ranged).as_deref(),
        Some("Скорость атаки: 1.6")
    );
    assert_eq!(
        modifier_line(&lang, "movement_speed", -0.6, 2, false, Display::Ranged).as_deref(),
        Some("Скорость: -60%")
    );
}
#[test]
fn modifier_lines_support_positional_format() {
    let lang = |k: &str| {
        Some(
            match k {
                "attribute.modifier.equals.0" => "%2$s: %1$s",
                "attribute.modifier.plus.2" => "+%1$s%% %2$s",
                "attribute.name.attack_damage" => "Damage",
                _ => return None,
            }
            .to_owned(),
        )
    };
    assert_eq!(
        modifier_line(&lang, "attack_damage", 5.0, 0, true, Display::Ranged).as_deref(),
        Some("Damage: 5")
    );
    assert_eq!(
        modifier_line(&lang, "attack_damage", 0.2, 2, false, Display::Ranged).as_deref(),
        Some("+20% Damage")
    );
}

#[test]
fn a_spawn_egg_of_a_monster_says_so_in_peaceful() {
    let lang =
        |k: &str| (k == "item.spawn_egg.peaceful").then(|| "Disabled in Peaceful".to_owned());
    let monsters = |id: &str| !matches!(id, "minecraft:zombie" | "minecraft:creeper");
    let line = |s: &ItemStack, peaceful| {
        spawn_egg_peaceful_line(
            s,
            None,
            peaceful,
            &tooltip_display(s, None),
            &monsters,
            &lang,
        )
    };
    let zombie = ItemStack::new("minecraft:zombie_spawn_egg", 1);
    assert_eq!(line(&zombie, true).as_deref(), Some("Disabled in Peaceful"));
    // Not in Peaceful, or an egg of a mob that is allowed there, or no egg.
    assert_eq!(line(&zombie, false), None);
    assert_eq!(
        line(&ItemStack::new("minecraft:pig_spawn_egg", 1), true),
        None
    );
    assert_eq!(line(&ItemStack::new("minecraft:stone", 1), true), None);
    // The entity data's type wins over the egg's own.
    let mut pig = ItemStack::new("minecraft:pig_spawn_egg", 1);
    pig.data_mut().set_other(
        "minecraft:entity_data",
        Some(Tag::compound([(
            "id",
            Tag::String("minecraft:creeper".into()),
        )])),
    );
    assert_eq!(line(&pig, true).as_deref(), Some("Disabled in Peaceful"));
    // Any item with the component, and an id without its namespace.
    let mut stand = ItemStack::new("minecraft:armor_stand", 1);
    stand.data_mut().set_other(
        "minecraft:entity_data",
        Some(Tag::compound([("id", Tag::String("zombie".into()))])),
    );
    assert_eq!(line(&stand, true).as_deref(), Some("Disabled in Peaceful"));
}

/// An appender that adds its own name, so the order of the lines shows.
struct Named(&'static str);
impl Named {
    fn append(&self, _: &ItemStack, lines: &mut Vec<(Text, u32)>) {
        lines.push((Text::literal(self.0), u32::MAX));
    }
}

#[test]
fn empty_component_boundaries_keep_builder_order() {
    let mut marks = DetailMarks::new(true);
    for id in [
        "minecraft:tropical_fish/pattern",
        "minecraft:instrument",
        "minecraft:map_id",
        "minecraft:bees",
        "minecraft:container",
        "minecraft:banner_patterns",
        "minecraft:written_book_content",
        "minecraft:charged_projectiles",
        "minecraft:fireworks",
        "minecraft:potion_contents",
        "minecraft:jukebox_playable",
        "minecraft:trim",
        "minecraft:stored_enchantments",
        "minecraft:enchantments",
        "minecraft:dyed_color",
        "minecraft:lore",
        "minecraft:attribute_modifiers",
        "minecraft:unbreakable",
        "minecraft:ominous_bottle_amplifier",
        "minecraft:suspicious_stew_effects",
        "minecraft:block_state",
        "minecraft:entity_data",
        "minecraft:block_entity_data",
    ] {
        marks.start(id, 1);
    }
    marks.end(1);
    let before = TooltipPlacement::Before("minecraft:bees".into());
    let after = TooltipPlacement::After("minecraft:enchantments".into());
    let starts = marks.starts.as_deref().unwrap();
    assert!(anchor(&TooltipPlacement::BeforeAll, starts, 1) < anchor(&before, starts, 1));
    assert!(anchor(&before, starts, 1) < anchor(&after, starts, 1));
    assert!(anchor(&after, starts, 1) < anchor(&TooltipPlacement::AfterAll, starts, 1));
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack
        .data_mut()
        .set_other("test:component", Some(Tag::Int(1)));
    let names = [
        Named("after"),
        Named("before 1"),
        Named("first"),
        Named("before 2"),
        Named("last"),
    ];
    let placements = [
        &after,
        &before,
        &TooltipPlacement::BeforeAll,
        &before,
        &TooltipPlacement::AfterAll,
    ];
    let mut lines = vec![(Text::literal("name"), u32::MAX)];
    add_appender_lines(
        &mut lines,
        &marks,
        &stack,
        None,
        Named::append,
        placements
            .into_iter()
            .zip(&names)
            .map(|(placement, appender)| ("test:component", placement, true, appender as &Named)),
    );
    assert_eq!(
        lines
            .iter()
            .map(|(text, _)| text.plain())
            .collect::<Vec<_>>(),
        ["name", "first", "before 1", "before 2", "after", "last"]
    );
}

/// Two mods' appenders, before and after the details: a component's lines go where its
/// placement puts them, and only for a stack that carries the component, whose tooltip
/// shows it, and whose mod is enabled.
#[test]
fn appended_lines_go_where_their_placement_puts_them() {
    let mut lines = vec![
        (Text::literal("lore"), u32::MAX),
        (Text::literal("enchantments"), u32::MAX),
    ];
    let marks = DetailMarks {
        starts: Some(vec![("minecraft:lore", 0), ("minecraft:enchantments", 1)]),
        finish: 2,
    };
    let mut stack = ItemStack::new("minecraft:stick", 1);
    for id in [
        "mymod:charge",
        "mymod:glow",
        "mymod:hidden",
        "mymod:tail",
        "mymod:pre",
        "mymod:off",
    ] {
        stack.data_mut().set_other(id, Some(Tag::Int(1)));
    }
    stack.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([(
            "hidden_components",
            Tag::List(vec![Tag::String("mymod:hidden".into())]),
        )])),
    );
    let (after_lore, before_all, after_all, before_enchantments) = (
        TooltipPlacement::After("minecraft:lore".into()),
        TooltipPlacement::BeforeAll,
        TooltipPlacement::AfterAll,
        TooltipPlacement::Before("minecraft:enchantments".into()),
    );
    let (charge, glow, hidden, tail, pre, off, absent) = (
        Named("mod A: after lore"),
        Named("mod B: before all"),
        Named("mod A: hidden"),
        Named("mod A: after all"),
        Named("mod A: before enchantments"),
        Named("mod B: disabled"),
        Named("mod B: not carried"),
    );
    let registered = [
        ("mymod:charge", &after_lore, true, &charge as &Named),
        ("mymod:glow", &before_all, true, &glow as &Named),
        ("mymod:hidden", &after_all, true, &hidden as &Named),
        ("other:absent", &after_all, true, &absent as &Named),
        ("mymod:off", &after_all, false, &off as &Named),
        ("mymod:pre", &before_enchantments, true, &pre as &Named),
        ("mymod:tail", &after_all, true, &tail as &Named),
    ];
    add_appender_lines(
        &mut lines,
        &marks,
        &stack,
        None,
        Named::append,
        registered.into_iter(),
    );
    let texts: Vec<String> = lines.iter().map(|(text, _)| text.plain()).collect();
    assert_eq!(
        texts,
        [
            "mod B: before all",
            "lore",
            "mod A: after lore",
            "mod A: before enchantments",
            "enchantments",
            "mod A: after all",
        ]
    );
}

/// A component that only the live data sets (`map_post_processing`, which the saved form
/// leaves out) still reaches its appender.
#[test]
fn an_appender_sees_a_transient_component() {
    let mut map = ItemStack::new("minecraft:filled_map", 1);
    map.data_mut().map_post_processing = Some(1);
    let mut lines = Vec::new();
    let scale = Named("scale");
    let after_all = TooltipPlacement::AfterAll;
    add_appender_lines(
        &mut lines,
        &DetailMarks::new(true),
        &map,
        None,
        Named::append,
        [(
            "minecraft:map_post_processing",
            &after_all,
            true,
            &scale as &Named,
        )]
        .into_iter(),
    );
    let texts: Vec<String> = lines.iter().map(|(text, _)| text.plain()).collect();
    assert_eq!(texts, ["scale"]);
}
