use super::*;

#[test]
fn overriding_blink_changes_only_heart_sprites_and_keeps_damage_history() {
    let mut vanilla = HealthHud {
        last_health: 20,
        display_health: 20,
        last_health_time: 1_950,
        health_blink_time: 19,
        ..HealthHud::default()
    };
    let mut suppressed = vanilla.clone();
    let inputs = HealthInputs {
        tick: 10,
        millis: 2_000,
        health: 15.0,
        max_health: 20.0,
        absorption: 0.0,
        armor: 6,
        food: 18,
        saturation: 5.0,
        kind: HeartKind::Normal,
        regeneration: false,
        hunger: false,
        hardcore: false,
        damage_cooldown: true,
        air: 300,
        max_air: 300,
        under_water: false,
        vehicle_hearts: 0,
    };
    // A new hit updates the timer, but the frame uses the blink from before the update.
    assert!(vanilla.heart_blink(inputs.tick));
    let expected = vanilla.layout(&inputs, 320, 240);
    let actual = suppressed.layout_with_heart_blink(&inputs, 320, 240, false);

    let is_heart = |draw: &&GuiDraw| matches!(draw, GuiDraw::Sprite { sprite, .. } if sprite.starts_with("hud/heart/"));
    let is_blink = |draw: &GuiDraw| matches!(draw, GuiDraw::Sprite { sprite, .. } if sprite.starts_with("hud/heart/") && sprite.ends_with("_blinking"));
    assert!(expected.iter().any(is_blink));
    assert!(!actual.iter().any(is_blink));
    assert!(
        expected
            .iter()
            .filter(|draw| !is_heart(draw))
            .eq(actual.iter().filter(|draw| !is_heart(draw)))
    );
    assert_eq!(suppressed.last_health, 15);
    assert_eq!(suppressed.display_health, 20);
    assert_eq!(suppressed.last_health_time, 2_000);
    assert_eq!(suppressed.health_blink_time, 30);
    assert!(suppressed.heart_blink(15));
}

#[test]
fn status_layout_controls_food_air_rows_and_experience_level() {
    let inputs = HealthInputs {
        tick: 28,
        millis: 12_345,
        health: 20.0,
        max_health: 20.0,
        absorption: 0.0,
        armor: 0,
        food: 20,
        saturation: 5.0,
        kind: HeartKind::Normal,
        regeneration: false,
        hunger: false,
        hardcore: false,
        damage_cooldown: false,
        air: 150,
        max_air: 300,
        under_water: true,
        vehicle_hearts: 15,
    };
    let at = |draw: &GuiDraw, name: &str, y: i32| matches!(draw, GuiDraw::Sprite { sprite, y: sy, .. } if sprite == name && *sy == y);
    // The vanilla wrapper at h = 240: no food while a vehicle health row
    // shows, and 15 vehicle hearts (2 rows) lift the air row 10px above
    // the air line at 191.
    let mut vanilla = HealthHud::default();
    let mut draws = Vec::new();
    vanilla.layout_into_with_heart_blink(&inputs, 427, 240, false, &mut draws);
    assert!(!draws.iter().any(|d| at(d, "hud/food_empty", 201)));
    assert!(draws.iter().any(|d| at(d, "hud/air", 181)));
    // A layout keeping food while riding and counting no vehicle hearts
    // for the air row: food returns on the base line (201), and the air
    // row sits on the line below the food row's (191).
    let layout = HudStatusLayout {
        vehicle_health_offset: 0,
        show_food_while_riding: true,
        air_vehicle_health_hearts: 0,
        contextual_bar: ContextualBar::Experience,
        show_experience_level: true,
    };
    let mut hud = HealthHud::default();
    let mut draws = Vec::new();
    hud.layout_into_with_heart_blink_and_status(&inputs, 427, 240, false, &layout, &mut draws);
    assert!(draws.iter().any(|d| at(d, "hud/food_empty", 201)));
    assert!(draws.iter().any(|d| at(d, "hud/air", 191)));
    assert!(!draws.iter().any(|d| at(d, "hud/air", 181)));
    // The numeric experience level is drawn only when the layout allows
    // it; the bar itself is drawn either way.
    let width = |s: &str| (s.len() * 6) as i32;
    let mut shown = Vec::new();
    experience_colored_into_with_level(
        [None, None],
        427,
        240,
        0.5,
        7,
        true,
        true,
        &width,
        &mut shown,
    );
    assert!(shown.iter().any(|d| matches!(d, GuiDraw::Text { .. })));
    let mut hidden = Vec::new();
    experience_colored_into_with_level(
        [None, None],
        427,
        240,
        0.5,
        7,
        true,
        false,
        &width,
        &mut hidden,
    );
    assert!(!hidden.iter().any(|d| matches!(d, GuiDraw::Text { .. })));
    assert!(
        hidden
            .iter()
            .any(|d| at(d, "hud/experience_bar_background", 211))
    );
}
