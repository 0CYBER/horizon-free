use super::*;
use horizon_client_render::touch::{
    CustomButton, Mode as LayoutMode, Placement, Settings as TouchSettings,
};
use mod_api::TouchButtonSpec;

/// The touch layout's cap on buttons, player and mod alike, as the layout's
/// `Settings::sanitize` enforces it.
const MAX_TOUCH_BUTTONS: usize = 32;

/// Helpers for native mods, kept as stable as the hook points.
impl Game<'_> {
    /// The touch layout mode the player saved; the game always loads one,
    /// defaulting when no file exists.
    pub(in crate::game) fn touch_mode(&self) -> Option<mod_api::TouchMode> {
        Some(touch_mode(self.touch_settings.mode))
    }
    /// The calling mod's touch buttons as the game merged them into the layout,
    /// with effective placements for the current mode.
    pub(in crate::game) fn touch_buttons(&self, mod_id: &str) -> Vec<mod_api::TouchButtonView> {
        let owned = &self.touch_settings;
        let declarations = mod_api::__private::touch_buttons();
        let merged = merged_touch_buttons(owned, &declarations, |owner, id| {
            self.resolve_touch_key(owner, id)
        });
        let mode = owned.mode;
        let aspect = self.touch_aspect();
        merged
            .into_iter()
            .filter(|entry| entry.owner == Some(mod_id))
            .map(|entry| {
                let spec = entry.spec.expect("a merged mod button keeps its spec");
                let placement = effective_touch_placement(&entry.button, owned, mode, aspect);
                mod_api::TouchButtonView::new(
                    spec.id.clone(),
                    entry.button.key.clone(),
                    spec.label.clone(),
                    placement,
                    entry.button.key != mod_api::TOUCH_BUTTON_UNASSIGNED,
                )
            })
            .collect()
    }
    /// A bare key id's current binding, through the calling mod's key mappings
    /// (`Parts`, shared native and wasm) and the player's saved binding for it.
    /// This is `Game::mod_key`, shared so the read and the feed below cannot
    /// drift apart.
    fn resolve_touch_key(&self, owner: &str, id: &str) -> Option<String> {
        self.mod_key(owner, id).map(|(key, _)| key)
    }
    /// The touch layout as part 11a (game wiring of the touch stack) will feed
    /// it to `TouchControls`, instead of the player's raw saved layout.
    #[allow(dead_code)] // Part 11a is the consumer; nothing calls this yet.
    pub(in crate::game) fn merged_touch_settings(&self) -> TouchSettings {
        merge_touch_settings(
            &self.touch_settings,
            &mod_api::__private::touch_buttons(),
            |owner, id| self.resolve_touch_key(owner, id),
        )
    }
    /// The touch surface's aspect (width / height): the renderer's, or 16/9 with
    /// no viewport yet, as `TouchControls::aspect` answers it.
    fn touch_aspect(&self) -> f32 {
        let [width, height] = self
            .renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height]);
        touch_aspect_for(width, height)
    }
}

/// One button of the merged touch layout: the player's own, or a mod's.
struct MergedTouchButton<'a> {
    /// The owning mod's id; `None` for the player's own buttons.
    owner: Option<&'a str>,
    /// The registered spec; `None` for the player's own buttons.
    spec: Option<&'a TouchButtonSpec>,
    /// The button as drawn: the resolved key and the placements.
    button: CustomButton,
}

/// Whether `key` is an explicit token the touch layer takes literally
/// (`key.keyboard.*` or `action:*`), rather than a mapping id to resolve.
/// The registrar resolves with the same precedence.
fn key_is_explicit_token(key: &str) -> bool {
    key.starts_with("key.keyboard.") || key.starts_with("action:")
}

/// The player's saved buttons first, then the mods' registered buttons in
/// registration order, deduplicated by key token and capped at
/// [`MAX_TOUCH_BUTTONS`], never persisted. A bare key id is resolved to the token
/// the touch layer understands by `resolve`; a button whose key cannot be
/// resolved, or whose token the layout does not know, is dropped.
fn merged_touch_buttons<'a>(
    owned: &TouchSettings,
    specs: &'a [(&'a str, TouchButtonSpec)],
    resolve: impl Fn(&str, &str) -> Option<String>,
) -> Vec<MergedTouchButton<'a>> {
    let mut merged: Vec<MergedTouchButton<'a>> = Vec::new();
    for button in &owned.custom_buttons {
        // The player's own duplicates collapse to the first, so they cannot
        // eat cap slots or block a mod button; the saved layout is untouched.
        // An unassigned button fires nothing, so it never conflicts.
        if button.key != mod_api::TOUCH_BUTTON_UNASSIGNED
            && merged.iter().any(|entry| entry.button.key == button.key)
        {
            continue;
        }
        merged.push(MergedTouchButton {
            owner: None,
            spec: None,
            button: button.clone(),
        });
    }
    for (owner, spec) in specs {
        if merged.len() >= MAX_TOUCH_BUTTONS {
            break;
        }
        // Registration refuses an out-of-range placement. Keep the same
        // invariant at the merge, so no other construction path can feed an
        // oversized or invisible mod button to the touch controls.
        if spec.check().is_err() {
            continue;
        }
        // An explicit `key.keyboard.*` or `action:*` token is taken
        // literally, even when this mod registered a mapping of that name.
        // Any other id is mapping-first: a bare id reaches its mapping even
        // when it looks like a token (say `key.zoom`), and a token-shaped id
        // is only taken as given when no mapping answers for it.
        let token = if key_is_explicit_token(&spec.key) {
            spec.key.clone()
        } else {
            match resolve(owner, &spec.key) {
                Some(token) => token,
                None if spec.key_is_token() => spec.key.clone(),
                None => continue,
            }
        };
        // The layout's backstop: a well-shaped token that names nothing is dropped.
        if !CustomButton::valid_token(&token) {
            continue;
        }
        // Two buttons firing one key would fight over it; the later one is dropped.
        // An unassigned button fires nothing, so it never conflicts.
        if token != mod_api::TOUCH_BUTTON_UNASSIGNED
            && merged.iter().any(|entry| entry.button.key == token)
        {
            continue;
        }
        let index = merged.len();
        let button = match &spec.placements {
            Some(placements) => CustomButton {
                key: token,
                layouts: [
                    to_render_placement(placements[0]),
                    to_render_placement(placements[1]),
                    to_render_placement(placements[2]),
                ],
                label: Some(spec.label.clone()),
            },
            None => {
                let mut button = CustomButton::new(token, index);
                button.label = Some(spec.label.clone());
                button
            }
        };
        merged.push(MergedTouchButton {
            owner: Some(owner),
            spec: Some(spec),
            button,
        });
    }
    merged
}

/// The player's saved layout with its custom buttons replaced by the merged
/// list (player buttons first, then mod buttons), excluding mod buttons with
/// no key: they read back as not visible, and would draw as dead squares.
/// Recomputed on every call, so rebinds and newly registered buttons are
/// picked up. Part 11a refreshes the `TouchControls` it feeds from this
/// after mod registration settles, on `set_keybind`, and on splitscreen
/// profile entry; the read re-merges every time, so it needs none of them.
fn merge_touch_settings(
    owned: &TouchSettings,
    specs: &[(&str, TouchButtonSpec)],
    resolve: impl Fn(&str, &str) -> Option<String>,
) -> TouchSettings {
    let mut settings = owned.clone();
    settings.custom_buttons = merged_touch_buttons(owned, specs, resolve)
        .into_iter()
        .filter(|entry| {
            entry.owner.is_none() || entry.button.key != mod_api::TOUCH_BUTTON_UNASSIGNED
        })
        .map(|entry| entry.button)
        .collect();
    settings
}

fn to_render_placement(placement: mod_api::TouchPlacement) -> Placement {
    let mut placement = Placement {
        center: placement.center,
        size: placement.size,
        opacity: placement.opacity,
    };
    // The same range the player's saved placements are brought into. The
    // registration check refuses anything outside it; this is the merge's
    // backstop for the size and centre.
    placement.sanitize();
    placement
}

/// The aspect for a renderer surface, mirroring `TouchControls::viewport`
/// and `TouchControls::aspect`: each dimension counts as at least one pixel,
/// and a non-positive result falls back to 16/9. A zero dimension therefore
/// cannot make the placement clamp's bounds NaN.
fn touch_aspect_for(width: u32, height: u32) -> f32 {
    let aspect = width.max(1) as f32 / height.max(1) as f32;
    if aspect > 0.0 { aspect } else { 16.0 / 9.0 }
}

/// A merged button's placement for the current mode: its saved placement,
/// mirrored for left hands, scaled by the player's button scale and kept on
/// screen, as `TouchControls` draws it.
fn effective_touch_placement(
    button: &CustomButton,
    owned: &TouchSettings,
    mode: LayoutMode,
    aspect: f32,
) -> mod_api::TouchPlacement {
    let mut placement = button.layouts[mode.index()];
    if owned.left_handed {
        placement.center[0] = 1.0 - placement.center[0];
    }
    // TouchControls::fit: shrink to the surface, then keep the centre on it.
    placement.size = (placement.size * owned.button_scale).min(aspect).min(1.0);
    let half = [placement.size / aspect / 2.0, placement.size / 2.0];
    placement.center[0] = placement.center[0].clamp(half[0], 1.0 - half[0]);
    placement.center[1] = placement.center[1].clamp(half[1], 1.0 - half[1]);
    mod_api::TouchPlacement::new(
        placement.center[0],
        placement.center[1],
        placement.size,
        placement.opacity,
    )
}

/// The mod API's mode for the layout's mode, in the same order.
fn touch_mode(mode: LayoutMode) -> mod_api::TouchMode {
    match mode {
        LayoutMode::Crosshair => mod_api::TouchMode::Crosshair,
        LayoutMode::Tap => mod_api::TouchMode::Tap,
        LayoutMode::Dpad => mod_api::TouchMode::Dpad,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player_button(key: &str) -> CustomButton {
        CustomButton {
            key: key.to_owned(),
            layouts: [Placement::new(0.5, 0.5, 0.1); 3],
            label: None,
        }
    }

    fn owned_with(buttons: Vec<CustomButton>) -> TouchSettings {
        TouchSettings {
            custom_buttons: buttons,
            ..Default::default()
        }
    }

    fn resolve_known(owner: &str, id: &str) -> Option<String> {
        // The player's current binding for the mod's mapping: rebound, not the default.
        match (owner, id) {
            ("first", "zoom") => Some("key.keyboard.x".to_owned()),
            ("first", "jump") => Some("key.keyboard.space".to_owned()),
            _ => None,
        }
    }

    #[test]
    fn player_buttons_come_first_and_mod_buttons_merge_in_order() {
        let owned = owned_with(vec![player_button("key.keyboard.p")]);
        let specs = [
            ("first", TouchButtonSpec::new("zoom", "zoom", "Zoom")),
            (
                "second",
                TouchButtonSpec::new("jump", "key.keyboard.space", "Jump"),
            ),
        ];
        let merged = merged_touch_buttons(&owned, &specs, resolve_known);
        let keys: Vec<_> = merged
            .iter()
            .map(|entry| entry.button.key.as_str())
            .collect();
        assert_eq!(
            keys,
            ["key.keyboard.p", "key.keyboard.x", "key.keyboard.space"]
        );
        assert_eq!(merged[1].owner, Some("first"));
        assert_eq!(merged[2].owner, Some("second"));
    }

    #[test]
    fn a_bare_key_resolves_to_its_current_binding() {
        let owned = owned_with(vec![]);
        let specs = [("first", TouchButtonSpec::new("zoom", "zoom", "Zoom"))];
        let merged = merged_touch_buttons(&owned, &specs, resolve_known);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].button.key, "key.keyboard.x");
    }

    #[test]
    fn a_mapping_id_that_looks_like_a_token_resolves_through_its_mapping() {
        let owned = owned_with(vec![]);
        let specs = [("first", TouchButtonSpec::new("zoom", "key.zoom", "Zoom"))];
        // The mapping lives in Parts (the `mod_key` lookup), not in the
        // installed native pages: the merge asks `resolve` before the token
        // check, so the id reaches its mapping instead of being read as a
        // literal `key.*` token and dropped as one that names nothing.
        let merged = merged_touch_buttons(&owned, &specs, |owner, id| {
            if (owner, id) == ("first", "key.zoom") {
                Some("key.keyboard.z".to_owned())
            } else {
                None
            }
        });
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].button.key, "key.keyboard.z");
    }

    #[test]
    fn an_explicit_token_stays_literal_against_a_same_named_mapping() {
        let owned = owned_with(vec![]);
        let specs = [
            (
                "first",
                TouchButtonSpec::new("jump", "key.keyboard.space", "Jump"),
            ),
            (
                "first",
                TouchButtonSpec::new("use", "action:key.use", "Use"),
            ),
        ];
        // Same-named mappings exist and would resolve elsewhere; the
        // explicit tokens are still taken literally.
        let merged = merged_touch_buttons(&owned, &specs, |_, _| Some("key.keyboard.z".to_owned()));
        let keys: Vec<_> = merged
            .iter()
            .map(|entry| entry.button.key.as_str())
            .collect();
        assert_eq!(keys, ["key.keyboard.space", "action:key.use"]);
    }

    #[test]
    fn a_button_whose_key_cannot_be_resolved_is_dropped() {
        let owned = owned_with(vec![]);
        let specs = [("first", TouchButtonSpec::new("gone", "gone", "Gone"))];
        let merged = merged_touch_buttons(&owned, &specs, resolve_known);
        assert!(merged.is_empty());
    }

    #[test]
    fn a_token_that_names_nothing_is_dropped() {
        let owned = owned_with(vec![]);
        let specs = [(
            "first",
            TouchButtonSpec::new("nope", "key.keyboard.zzz", "Nope"),
        )];
        let merged = merged_touch_buttons(&owned, &specs, resolve_known);
        assert!(merged.is_empty());
    }

    #[test]
    fn a_duplicate_key_keeps_only_the_first_button() {
        let owned = owned_with(vec![player_button("key.keyboard.x")]);
        let specs = [("first", TouchButtonSpec::new("zoom", "zoom", "Zoom"))];
        let merged = merged_touch_buttons(&owned, &specs, resolve_known);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].owner, None);
    }

    #[test]
    fn a_pair_rebound_together_drops_the_later_button() {
        let owned = owned_with(vec![]);
        let specs = [
            ("first", TouchButtonSpec::new("zoom", "zoom", "Zoom")),
            ("second", TouchButtonSpec::new("zoom", "zoom", "Zoom")),
        ];
        let merged = merged_touch_buttons(&owned, &specs, |_, _| Some("key.keyboard.x".to_owned()));
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].owner, Some("first"));
    }

    #[test]
    fn merged_settings_keep_player_buttons_first_and_drop_unassigned_mod_buttons() {
        let owned = owned_with(vec![player_button("key.keyboard.p")]);
        let specs = [
            ("first", TouchButtonSpec::new("zoom", "zoom", "Zoom")),
            (
                "second",
                TouchButtonSpec::new("spare", mod_api::TOUCH_BUTTON_UNASSIGNED, "Spare"),
            ),
        ];
        let settings = merge_touch_settings(&owned, &specs, resolve_known);
        let keys: Vec<_> = settings
            .custom_buttons
            .iter()
            .map(|button| button.key.as_str())
            .collect();
        assert_eq!(keys, ["key.keyboard.p", "key.keyboard.x"]);
        assert_eq!(settings.custom_buttons[0].label, None);
        assert_eq!(settings.custom_buttons[1].label.as_deref(), Some("Zoom"));
        assert_eq!(settings.left_handed, owned.left_handed);
    }

    #[test]
    fn unassigned_buttons_never_conflict() {
        let owned = owned_with(vec![
            player_button(mod_api::TOUCH_BUTTON_UNASSIGNED),
            player_button(mod_api::TOUCH_BUTTON_UNASSIGNED),
        ]);
        let specs = [
            (
                "first",
                TouchButtonSpec::new("spare", mod_api::TOUCH_BUTTON_UNASSIGNED, "Spare"),
            ),
            (
                "second",
                TouchButtonSpec::new("spare", mod_api::TOUCH_BUTTON_UNASSIGNED, "Spare"),
            ),
        ];
        let merged = merged_touch_buttons(&owned, &specs, resolve_known);
        assert_eq!(merged.len(), 4);
    }

    #[test]
    fn the_merge_caps_at_32_buttons() {
        let owned = owned_with(vec![]);
        // Forty distinct keys the layout knows, so only the cap drops any.
        let keys = [
            "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q",
            "r", "s", "t", "u", "v", "w", "x", "y", "z", "0", "1", "2", "3", "4", "5", "6", "7",
            "8", "9", "f1", "f2", "f3", "f4",
        ];
        let specs: Vec<(&str, TouchButtonSpec)> = keys
            .iter()
            .enumerate()
            .map(|(i, key)| {
                (
                    "first",
                    TouchButtonSpec::new(format!("b{i}"), format!("key.keyboard.{key}"), "B"),
                )
            })
            .collect();
        let merged = merged_touch_buttons(&owned, &specs, |_, _| None);
        assert_eq!(merged.len(), MAX_TOUCH_BUTTONS);
    }

    #[test]
    fn player_duplicates_collapse_before_the_cap() {
        // 32 saved entries, 30 of them distinct: the two duplicates must not
        // eat the cap slots a mod button needs.
        let keys = [
            "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q",
            "r", "s", "t", "u", "v", "w", "x", "y", "z", "0", "1", "2", "3",
        ];
        let mut buttons: Vec<CustomButton> = keys
            .iter()
            .map(|key| player_button(&format!("key.keyboard.{key}")))
            .collect();
        buttons.push(player_button("key.keyboard.a"));
        buttons.push(player_button("key.keyboard.b"));
        let owned = owned_with(buttons);
        let specs = [(
            "first",
            TouchButtonSpec::new("extra", "key.keyboard.f1", "Extra"),
        )];
        let merged = merged_touch_buttons(&owned, &specs, |_, _| None);
        assert_eq!(merged.len(), 31);
        assert_eq!(merged[30].owner, Some("first"));
        assert_eq!(merged[30].button.key, "key.keyboard.f1");
        // The saved layout itself is untouched.
        assert_eq!(owned.custom_buttons.len(), 32);
    }

    #[test]
    fn a_spec_keeps_its_placements_and_one_without_gets_a_grid_slot() {
        let owned = owned_with(vec![]);
        let placed = TouchButtonSpec::new("jump", "key.keyboard.space", "Jump").placements([
            mod_api::TouchPlacement::new(0.9, 0.8, 0.16, 0.65),
            mod_api::TouchPlacement::new(0.9, 0.8, 0.16, 0.65),
            mod_api::TouchPlacement::new(0.9, 0.78, 0.14, 0.65),
        ]);
        let unplaced = TouchButtonSpec::new("zoom", "zoom", "Zoom");
        let specs = [("first", placed), ("first", unplaced)];
        let merged = merged_touch_buttons(&owned, &specs, resolve_known);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].button.layouts[0].center, [0.9, 0.8]);
        assert_eq!(merged[0].button.layouts[2].center, [0.9, 0.78]);
        // One grid slot for all three modes, on screen.
        let slot = merged[1].button.layouts[0];
        assert_eq!(merged[1].button.layouts, [slot; 3]);
        assert!((0.0..=1.0).contains(&slot.center[0]));
        assert!((0.0..=1.0).contains(&slot.center[1]));
    }

    #[test]
    fn an_effective_placement_mirrors_for_left_hands_and_stays_on_screen() {
        let owned = TouchSettings {
            left_handed: true,
            button_scale: 1.0,
            ..Default::default()
        };
        let button = CustomButton {
            key: "key.keyboard.z".to_owned(),
            layouts: [Placement::new(0.8, 0.6, 0.2); 3],
            label: None,
        };
        let placement =
            effective_touch_placement(&button, &owned, LayoutMode::Crosshair, 16.0 / 9.0);
        assert!((placement.center[0] - 0.2).abs() < 1e-6);
        assert!((placement.center[1] - 0.6).abs() < 1e-6);
        assert_eq!(placement.size, 0.2);
        assert_eq!(placement.opacity, 0.65);

        let wide = CustomButton {
            key: "key.keyboard.z".to_owned(),
            layouts: [Placement::new(0.99, 0.5, 0.4); 3],
            label: None,
        };
        let placement = effective_touch_placement(&wide, &owned, LayoutMode::Crosshair, 16.0 / 9.0);
        // Mirrored to 0.01, then clamped to half the button's width from the edge.
        assert!((placement.center[0] - 0.1125).abs() < 1e-6);
        assert_eq!(placement.center[1], 0.5);
    }

    #[test]
    fn out_of_range_mod_placements_never_merge() {
        let owned = owned_with(vec![]);
        let placed = |id: &str, key: &str, placement| {
            (
                "first",
                TouchButtonSpec::new(id, key, "Button").placements([placement; 3]),
            )
        };
        let specs = [
            placed(
                "huge",
                "key.keyboard.a",
                mod_api::TouchPlacement::new(0.5, 0.5, 1.0, 0.65),
            ),
            placed(
                "edge",
                "key.keyboard.b",
                mod_api::TouchPlacement::new(0.0, 1.0, 0.1, 0.65),
            ),
            placed(
                "invisible",
                "key.keyboard.c",
                mod_api::TouchPlacement::new(0.5, 0.5, 0.1, 0.0),
            ),
            placed(
                "largest",
                "key.keyboard.d",
                mod_api::TouchPlacement::new(0.025, 0.975, 0.45, 1.0),
            ),
        ];
        let merged = merged_touch_buttons(&owned, &specs, resolve_known);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].button.key, "key.keyboard.d");
        assert_eq!(merged[0].button.layouts[0].center, [0.025, 0.975]);
        assert_eq!(merged[0].button.layouts[0].size, 0.45);
        assert_eq!(merged[0].button.layouts[0].opacity, 1.0);
    }

    #[test]
    fn a_zero_dimension_surface_has_a_finite_aspect() {
        assert_eq!(touch_aspect_for(1280, 720), 16.0 / 9.0);
        assert_eq!(touch_aspect_for(0, 720), 1.0 / 720.0);
        assert_eq!(touch_aspect_for(1280, 0), 1280.0);
        assert_eq!(touch_aspect_for(0, 0), 1.0);

        let owned = TouchSettings::default();
        let button = CustomButton {
            key: "key.keyboard.z".to_owned(),
            layouts: [Placement::new(0.8, 0.6, 0.2); 3],
            label: None,
        };
        let placement = effective_touch_placement(
            &button,
            &owned,
            LayoutMode::Crosshair,
            touch_aspect_for(0, 720),
        );
        assert!(placement.center.iter().all(|c| c.is_finite()));
        assert!(placement.size.is_finite());
        assert_eq!(placement.center[0], 0.5);
    }

    #[test]
    fn the_modes_map_in_order() {
        assert_eq!(
            touch_mode(LayoutMode::Crosshair),
            mod_api::TouchMode::Crosshair
        );
        assert_eq!(touch_mode(LayoutMode::Tap), mod_api::TouchMode::Tap);
        assert_eq!(touch_mode(LayoutMode::Dpad), mod_api::TouchMode::Dpad);
    }
}
