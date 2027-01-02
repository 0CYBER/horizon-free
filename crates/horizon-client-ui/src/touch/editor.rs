//! The layout editor's logic (Android touch input, part 6a): selection, drag,
//! size, opacity, remove and restore, palette, scheme and resets, as pure
//! operations over the player's saved [`Settings`]. The canvas screen (part
//! 11c) draws what this selects and feeds it pointer points; nothing here
//! reads input or draws.
//!
//! Hard rule: the editor edits the player's own settings, never the merged
//! feed play draws from. Mod buttons are not in this file's [`Settings`] at
//! all, so they can neither be moved nor written into the player's file.
use super::TouchControls;
use super::layout::{self, Control, Mode, Placement, Settings};

/// What the editor has selected: a built-in control, or one of the player's
/// own custom buttons by index. Mod buttons never appear here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    BuiltIn(Control),
    Custom(usize),
}

/// The editor's state: the selection and the drag in flight.
#[derive(Clone, Copy, Debug)]
pub struct Editor {
    pub selected: Selection,
    /// The held selection and the offset from the pointer to its centre, so
    /// the control does not jump to the finger on grab.
    drag: Option<(Selection, [f32; 2])>,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            selected: Selection::BuiltIn(Control::Jump),
            drag: None,
        }
    }
}

/// Effective placements, exactly as play draws them: mirrored, scaled by
/// `button_scale`, kept on screen, factory special cases included.
fn controls(settings: &Settings, aspect: f32) -> TouchControls {
    let mut controls = TouchControls::with_settings(settings.clone());
    controls.viewport((aspect * 720.0) as u32, 720);
    controls
}

impl Editor {
    /// Where a selection is drawn on a surface `aspect` wide.
    pub fn placement(&self, settings: &Settings, aspect: f32, of: Selection) -> Option<Placement> {
        let controls = controls(settings, aspect);
        match of {
            Selection::BuiltIn(c) => Some(controls.placement(c)),
            Selection::Custom(i) => {
                (i < settings.custom_buttons.len()).then(|| controls.custom_placement(i))
            }
        }
    }

    /// The palette: every built-in and every player custom, with the saved
    /// visibility truth (`Settings::visible`, not live play state).
    pub fn palette(&self, settings: &Settings) -> Vec<(Selection, String, bool)> {
        let mut rows: Vec<_> = Control::ALL
            .into_iter()
            .map(|c| {
                (
                    Selection::BuiltIn(c),
                    c.name().to_owned(),
                    settings.visible(c),
                )
            })
            .collect();
        rows.extend(settings.custom_buttons.iter().enumerate().map(|(i, b)| {
            (
                Selection::Custom(i),
                b.label(),
                b.layouts[settings.mode.index()].opacity > 0.0,
            )
        }));
        rows
    }

    /// Moves the selection through the palette, wrapping; hidden controls
    /// stay reachable this way.
    pub fn select_step(&mut self, settings: &Settings, step: isize) {
        let palette = self.palette(settings);
        let at = palette
            .iter()
            .position(|(s, _, _)| *s == self.selected)
            .unwrap_or(0) as isize;
        let next = (at + step).rem_euclid(palette.len() as isize) as usize;
        self.selected = palette[next].0;
    }

    /// A pointer lands: the topmost visible control under it becomes the
    /// selection and starts dragging, or the already-selected hidden control
    /// does (its ghost). Returns whether a drag started.
    pub fn begin_drag(&mut self, settings: &Settings, aspect: f32, point: [f32; 2]) -> bool {
        let hit = |of: Selection| {
            self.placement(settings, aspect, of)
                .is_some_and(|p| layout::contains(p.rect(aspect), point))
        };
        let picked = if hit(self.selected) {
            Some(self.selected)
        } else {
            (0..settings.custom_buttons.len())
                .rev()
                .map(Selection::Custom)
                .find(|&s| hit(s))
                .or_else(|| {
                    Control::ALL
                        .into_iter()
                        .rev()
                        .filter(|&c| settings.visible(c))
                        .map(Selection::BuiltIn)
                        .find(|&s| hit(s))
                })
        };
        match picked {
            Some(of) => {
                let centre = self.placement(settings, aspect, of).unwrap().center;
                self.selected = of;
                self.drag = Some((of, [centre[0] - point[0], centre[1] - point[1]]));
                true
            }
            None => false,
        }
    }

    /// The pointer moves: the held control follows with its grab offset.
    /// Write-back inverts the left-handed mirror and writes through the
    /// D-pad jump/sneak slot, so the saved row is the one play reads. The
    /// first drag of a factory-spread or factory-repositioned button
    /// materializes its effective centre as the saved centre.
    pub fn drag_to(&mut self, settings: &mut Settings, aspect: f32, point: [f32; 2]) {
        let Some((of, offset)) = self.drag else {
            return;
        };
        let mut centre = [point[0] + offset[0], point[1] + offset[1]];
        centre[0] = centre[0].clamp(0.025, 0.975);
        centre[1] = centre[1].clamp(0.025, 0.975);
        if settings.left_handed {
            centre[0] = 1.0 - centre[0];
        }
        let mode = settings.mode.index();
        match of {
            Selection::BuiltIn(c) => {
                let slot = settings.slot(c);
                // Factory top-row buttons on portrait surfaces: detect the
                // exact factory state and shrink the size so the button does
                // not grow on first drag.
                let (factory_size, is_factory_top) = {
                    let row = &settings.layouts[mode][slot];
                    let is_factory_top = aspect < 1.0
                        && row.center[1] == 0.055
                        && row.size == 0.075
                        && matches!(row.center[0], 0.42 | 0.46 | 0.50 | 0.54 | 0.58);
                    (row.size, is_factory_top)
                };
                settings.layouts[mode][slot].center = centre;
                if is_factory_top {
                    settings.layouts[mode][slot].size = factory_size.min(aspect * 0.12);
                }
            }
            Selection::Custom(i) => {
                if let Some(button) = settings.custom_buttons.get_mut(i) {
                    button.layouts[mode].center = centre;
                }
            }
        }
    }

    /// The pointer lifts. Returns whether a drag was in flight (the caller
    /// saves then, not per move).
    pub fn end_drag(&mut self) -> bool {
        self.drag.take().is_some()
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    fn placement_mut<'a>(&self, settings: &'a mut Settings) -> Option<&'a mut Placement> {
        let mode = settings.mode.index();
        match self.selected {
            Selection::BuiltIn(c) => {
                let slot = settings.slot(c);
                Some(&mut settings.layouts[mode][slot])
            }
            Selection::Custom(i) => settings
                .custom_buttons
                .get_mut(i)
                .map(|b| &mut b.layouts[mode]),
        }
    }

    /// Scales the selection's saved size by `factor`, in the saved range.
    pub fn resize(&mut self, settings: &mut Settings, factor: f32) {
        if let Some(p) = self.placement_mut(settings) {
            p.size = (p.size * factor).clamp(0.01, 0.45);
        }
    }

    /// Steps the selection's opacity, floored at 0.1 in the editor so a
    /// control can never be edited into invisibility; a saved 0 stays legal
    /// in the file and the palette can still raise it.
    pub fn opacity_step(&mut self, settings: &mut Settings, delta: f32) {
        if let Some(p) = self.placement_mut(settings) {
            p.opacity = (p.opacity + delta).clamp(0.1, 1.0);
        }
    }

    /// Remove or restore a built-in: `HIDDEN`, or back to following the
    /// scheme. Customs have no visibility flag; deleting is 6b's verb, and
    /// [`Self::delete_custom`] covers a player's own button here.
    ///
    /// SHOWN overrides a scheme-hidden default: calling visible on a control
    /// that is scheme-hidden will force it SHOWN, and toggling again forces
    /// HIDDEN. The safeguard ensures at least one of Pause and Settings
    /// remains visible.
    pub fn toggle_visible(&mut self, settings: &mut Settings) {
        if let Selection::BuiltIn(c) = self.selected {
            // Keep at least one of Pause and the Touch (Settings) button
            // visible, or play has no way back to pause or this editor.
            let other = match c {
                Control::Pause => Some(Control::Settings),
                Control::Settings => Some(Control::Pause),
                _ => None,
            };
            if let Some(other) = other
                && settings.visible(c)
                && !settings.visible(other)
            {
                return;
            }
            settings.button_visibility[c as usize] = if settings.visible(c) {
                layout::HIDDEN
            } else {
                layout::SHOWN
            };
        }
    }

    /// Deletes the selected player custom button, if one is selected.
    pub fn delete_custom(&mut self, settings: &mut Settings) -> bool {
        let Selection::Custom(i) = self.selected else {
            return false;
        };
        if i >= settings.custom_buttons.len() {
            return false;
        }
        settings.custom_buttons.remove(i);
        self.selected = Selection::BuiltIn(Control::Jump);
        true
    }

    /// The selected control back to its factory placement and visibility.
    pub fn reset_selected(&mut self, settings: &mut Settings) {
        let factory = Settings::default();
        let mode = settings.mode.index();
        match self.selected {
            Selection::BuiltIn(c) => {
                let slot = settings.slot(c);
                settings.layouts[mode][slot] = factory.layouts[mode][slot];
                settings.button_visibility[c as usize] = layout::FOLLOW_SCHEME;
            }
            Selection::Custom(i) => {
                if let Some(button) = settings.custom_buttons.get_mut(i) {
                    let place = super::CustomButton::new(button.key.clone(), i).layouts[mode];
                    button.layouts[mode] = place;
                }
            }
        }
    }

    /// The current scheme's row back to factory; other rows and customs stay.
    pub fn reset_mode(&mut self, settings: &mut Settings) {
        let factory = Settings::default();
        let mode = settings.mode.index();
        settings.layouts[mode] = factory.layouts[mode];
    }

    /// Every built-in back to factory, visibility included. Custom buttons
    /// are kept: deleting them is a separate, scarier action.
    pub fn reset_all(&mut self, settings: &mut Settings) {
        let factory = Settings::default();
        settings.layouts = factory.layouts;
        settings.button_visibility = factory.button_visibility;
    }

    /// Adds a player custom button, grid-placed and selected. Refuses at
    /// the 32 cap, returning false so the canvas can say so visibly.
    pub fn add_custom(&mut self, settings: &mut Settings) -> bool {
        if settings.custom_buttons.len() >= 32 {
            return false;
        }
        let index = settings.custom_buttons.len();
        settings.custom_buttons.push(super::CustomButton::new(
            crate::touch::UNASSIGNED.into(),
            index,
        ));
        self.selected = Selection::Custom(index);
        true
    }

    /// Sets the selected custom button's key token, validated first:
    /// unassigned, a raw `key.keyboard.*` name, or `action:<mapping>`.
    /// Mouse tokens are rejected, as `valid_token` rejects them on load.
    pub fn set_custom_key(&mut self, settings: &mut Settings, token: &str) -> bool {
        let Selection::Custom(i) = self.selected else {
            return false;
        };
        if !super::CustomButton::valid_token(token) {
            return false;
        }
        match settings.custom_buttons.get_mut(i) {
            Some(button) => {
                button.key = token.to_owned();
                button.label = None;
                true
            }
            None => false,
        }
    }

    /// The next of the four schemes; edits then apply to that row only.
    pub fn cycle_scheme(&mut self, settings: &mut Settings) {
        let at = Mode::SCHEMES
            .iter()
            .position(|&(mode, split, _)| mode == settings.mode && split == settings.split_controls)
            .unwrap_or(0);
        let (mode, split, _) = Mode::SCHEMES[(at + 1) % Mode::SCHEMES.len()];
        settings.mode = mode;
        settings.split_controls = split;
    }
}

/// The key picker's rows: unassigned first, then every mapping the action
/// route can actually dispatch as an `action:` token grouped by category
/// order (debug mappings are left out except the overlay, since the rest
/// would fire their default key instead), then every raw key. Labels are
/// display names; tokens are what `set_custom_key` validates.
pub fn picker_entries() -> Vec<(String, String)> {
    let mut rows = vec![(
        crate::touch::UNASSIGNED.to_owned(),
        crate::lang::get("horizon.touch.editor.unassigned"),
    )];
    for category in crate::keybinds::CATEGORIES {
        for (name, _, cat) in crate::keybinds::all_mappings() {
            if *cat == category
                && crate::gamepad::route(name).is_some()
                && (*cat != "debug" || *name == "key.debug.overlay")
            {
                rows.push((
                    format!("action:{name}"),
                    crate::text::Text::translate(name, &[]).plain(),
                ));
            }
        }
    }
    for key in crate::keybinds::all_keys() {
        if key != crate::touch::UNASSIGNED {
            rows.push((key.to_owned(), crate::keybinds::display_name(key).plain()));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::touch::CustomButton;

    const ASPECT: f32 = 16.0 / 9.0;

    #[test]
    fn drag_moves_centre_with_grab_offset_and_clamps() {
        let mut s = Settings::default();
        let mut e = Editor::default();
        let home = e
            .placement(&s, ASPECT, Selection::BuiltIn(Control::Jump))
            .unwrap();
        assert!(e.begin_drag(&s, ASPECT, home.center));
        e.drag_to(&mut s, ASPECT, [0.5, 0.5]);
        assert!(e.end_drag());
        let moved = s.layouts[0][Control::Jump as usize].center;
        assert!((moved[0] - 0.5).abs() < 0.001 && (moved[1] - 0.5).abs() < 0.001);
        // Dragging off the surface clamps instead of losing the button.
        assert!(e.begin_drag(&s, ASPECT, [0.5, 0.5]));
        e.drag_to(&mut s, ASPECT, [2.0, -1.0]);
        assert_eq!(s.layouts[0][Control::Jump as usize].center, [0.975, 0.025]);
    }

    #[test]
    fn mirror_and_slot_write_back_to_the_saved_row() {
        let mut s = Settings {
            left_handed: true,
            ..Settings::default()
        };
        let mut e = Editor::default();
        let shown = e
            .placement(&s, ASPECT, Selection::BuiltIn(Control::Jump))
            .unwrap();
        assert!(shown.center[0] < 0.5, "mirrored to the left");
        assert!(e.begin_drag(&s, ASPECT, shown.center));
        e.drag_to(&mut s, ASPECT, [0.2, 0.7]);
        // Saved unmirrored: play mirrors it back to where the finger put it.
        assert!((s.layouts[0][Control::Jump as usize].center[0] - 0.8).abs() < 0.001);

        let mut s = Settings {
            mode: Mode::Dpad,
            swap_jump_sneak: true,
            ..Settings::default()
        };
        let shown = e
            .placement(&s, ASPECT, Selection::BuiltIn(Control::Jump))
            .unwrap();
        assert!(e.begin_drag(&s, ASPECT, shown.center));
        e.drag_to(&mut s, ASPECT, [0.6, 0.6]);
        let row = s.layouts[Mode::Dpad.index()];
        assert!((row[Control::Sneak as usize].center[0] - 0.6).abs() < 0.001);
    }

    #[test]
    fn size_opacity_remove_restore_and_palette() {
        let mut s = Settings::default();
        let mut e = Editor::default();
        e.resize(&mut s, 10.0);
        assert_eq!(s.layouts[0][Control::Jump as usize].size, 0.45);
        e.opacity_step(&mut s, -10.0);
        assert_eq!(s.layouts[0][Control::Jump as usize].opacity, 0.1);
        e.toggle_visible(&mut s);
        assert!(!s.visible(Control::Jump));
        // The palette still lists it, and stepping reaches it hidden.
        assert!(
            e.palette(&s)
                .iter()
                .any(|(sel, _, vis)| { *sel == Selection::BuiltIn(Control::Jump) && !vis })
        );
        e.toggle_visible(&mut s);
        assert!(s.visible(Control::Jump));
    }

    #[test]
    fn resets_keep_customs_and_other_rows() {
        let mut s = Settings::default();
        s.custom_buttons
            .push(CustomButton::new("key.keyboard.z".into(), 0));
        s.layouts[0][0].center = [0.5, 0.5];
        s.layouts[1][0].center = [0.5, 0.5];
        s.button_visibility[0] = layout::HIDDEN;
        let mut e = Editor::default();
        e.reset_mode(&mut s);
        assert_ne!(s.layouts[0][0].center, [0.5, 0.5]);
        assert_eq!(s.layouts[1][0].center, [0.5, 0.5]);
        e.reset_all(&mut s);
        assert_eq!(s.layouts, Settings::default().layouts);
        assert_eq!(
            s.button_visibility,
            [layout::FOLLOW_SCHEME; layout::CONTROLS]
        );
        assert_eq!(s.custom_buttons.len(), 1, "customs survive reset-all");
    }

    #[test]
    fn scheme_cycles_and_customs_drag_and_delete() {
        let mut s = Settings::default();
        s.custom_buttons
            .push(CustomButton::new("key.keyboard.z".into(), 0));
        let mut e = Editor::default();
        for _ in 0..4 {
            e.cycle_scheme(&mut s);
        }
        assert_eq!((s.mode, s.split_controls), (Mode::Crosshair, false));
        e.selected = Selection::Custom(0);
        let shown = e.placement(&s, ASPECT, Selection::Custom(0)).unwrap();
        assert!(e.begin_drag(&s, ASPECT, shown.center));
        e.drag_to(&mut s, ASPECT, [0.3, 0.3]);
        assert!((s.custom_buttons[0].layouts[0].center[0] - 0.3).abs() < 0.001);
        assert!(e.delete_custom(&mut s));
        assert!(s.custom_buttons.is_empty());
    }

    #[test]
    fn add_custom_caps_at_32_and_key_tokens_validate() {
        let mut s = Settings::default();
        let mut e = Editor::default();
        assert!(e.add_custom(&mut s));
        assert_eq!(e.selected, Selection::Custom(0));
        assert_eq!(s.custom_buttons[0].key, crate::touch::UNASSIGNED);
        assert!(e.set_custom_key(&mut s, "action:key.jump"));
        assert!(e.set_custom_key(&mut s, "key.keyboard.z"));
        assert!(
            !e.set_custom_key(&mut s, "key.mouse.left"),
            "mouse rejected"
        );
        assert!(!e.set_custom_key(&mut s, "action:no-such-action"));
        assert_eq!(s.custom_buttons[0].key, "key.keyboard.z");
        // Escape in capture means unassigned, which validates.
        assert!(e.set_custom_key(&mut s, crate::touch::UNASSIGNED));
        while e.add_custom(&mut s) {}
        assert_eq!(s.custom_buttons.len(), 32, "cap refusal is visible");
        // Every picker row validates, unassigned first.
        let rows = picker_entries();
        assert_eq!(rows[0].0, crate::touch::UNASSIGNED);
        assert!(rows.iter().all(|(t, _)| CustomButton::valid_token(t)));
        assert!(rows.iter().any(|(t, _)| t == "action:key.jump"));
        assert!(rows.iter().any(|(t, _)| t == "key.keyboard.z"));
    }

    #[test]
    fn picker_lists_only_dispatchable_mappings() {
        let rows = picker_entries();
        assert!(rows.iter().any(|(t, _)| t == "action:key.debug.overlay"));
        for hidden in [
            "action:key.debug.reloadChunk",
            "action:key.debug.clearChat",
            "action:key.debug.reloadResourcePacks",
        ] {
            assert!(
                !rows.iter().any(|(t, _)| t == hidden),
                "{hidden} must not be listed"
            );
        }
        for (token, _) in &rows {
            if let Some(name) = token.strip_prefix("action:") {
                assert!(
                    crate::gamepad::route(name).is_some(),
                    "{name} has no gamepad route"
                );
            }
        }
    }

    #[test]
    fn edits_round_trip_through_save_and_load() {
        let mut s = Settings::default();
        let mut e = Editor::default();
        let home = e
            .placement(&s, ASPECT, Selection::BuiltIn(Control::Jump))
            .unwrap();
        assert!(e.begin_drag(&s, ASPECT, home.center));
        e.drag_to(&mut s, ASPECT, [0.44, 0.55]);
        e.end_drag();
        s.sanitize();
        let file = std::env::temp_dir().join(format!("horizon-editor-{}.json", std::process::id()));
        s.save(&file).unwrap();
        let read = Settings::load(&file);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read, s);
    }

    #[test]
    fn pause_and_touch_cannot_both_hide() {
        let mut s = Settings::default();
        let mut e = Editor {
            selected: Selection::BuiltIn(Control::Pause),
            ..Editor::default()
        };
        e.toggle_visible(&mut s);
        assert_eq!(s.button_visibility[Control::Pause as usize], layout::HIDDEN);
        e.selected = Selection::BuiltIn(Control::Settings);
        e.toggle_visible(&mut s);
        assert_ne!(
            s.button_visibility[Control::Settings as usize],
            layout::HIDDEN,
            "the last of Pause and Touch stays visible"
        );
        e.selected = Selection::BuiltIn(Control::Pause);
        e.toggle_visible(&mut s);
        e.selected = Selection::BuiltIn(Control::Settings);
        e.toggle_visible(&mut s);
        assert_eq!(
            s.button_visibility[Control::Settings as usize],
            layout::HIDDEN
        );
    }

    #[test]
    fn show_overrides_a_scheme_hidden_default() {
        // Settings defaults: Editor selected BuiltIn(Control::Offhand).
        let mut s = Settings::default();
        let mut e = Editor {
            selected: Selection::BuiltIn(Control::Offhand),
            ..Editor::default()
        };
        assert!(
            !s.visible(Control::Offhand),
            "Offhand is scheme-hidden by default when offhand_button is false"
        );
        e.toggle_visible(&mut s);
        assert!(
            s.visible(Control::Offhand),
            "Offhand becomes visible after toggle"
        );
        assert_eq!(
            s.button_visibility[Control::Offhand as usize],
            layout::SHOWN,
            "flag is now SHOWN"
        );
        e.toggle_visible(&mut s);
        assert!(
            !s.visible(Control::Offhand),
            "Offhand is hidden again after second toggle"
        );
    }

    #[test]
    fn first_drag_of_a_factory_top_button_keeps_its_drawn_size() {
        let mut s = Settings {
            button_scale: 2.0,
            ..Default::default()
        };
        let mut e = Editor {
            selected: Selection::BuiltIn(Control::Chat),
            ..Editor::default()
        };
        let effective = e
            .placement(&s, 0.5, Selection::BuiltIn(Control::Chat))
            .unwrap();
        assert!(
            (effective.size - 0.12).abs() < 0.001,
            "effective size should be approx 0.12: got {:.3}",
            effective.size
        );
        assert!(
            e.begin_drag(&s, 0.5, effective.center),
            "begin_drag should succeed"
        );
        e.drag_to(&mut s, 0.5, effective.center);
        e.end_drag();
        let after = e
            .placement(&s, 0.5, Selection::BuiltIn(Control::Chat))
            .unwrap();
        assert!(
            (after.size - effective.size).abs() < 0.001,
            "size should be preserved after drag: {:.3} vs {:.3}",
            after.size,
            effective.size
        );
        assert!(
            (after.center[0] - effective.center[0]).abs() < 0.001,
            "centre x should be preserved: {:.3} vs {:.3}",
            after.center[0],
            effective.center[0]
        );
        assert!(
            (after.center[1] - effective.center[1]).abs() < 0.001,
            "centre y should be preserved: {:.3} vs {:.3}",
            after.center[1],
            effective.center[1]
        );

        // Narrower still, the materialized size is below the old saved
        // floor: sanitizing on save must not grow it back.
        let mut s = Settings {
            button_scale: 2.0,
            ..Default::default()
        };
        let effective = e
            .placement(&s, 0.3, Selection::BuiltIn(Control::Chat))
            .unwrap();
        assert!((effective.size - 0.072).abs() < 0.001);
        assert!(e.begin_drag(&s, 0.3, effective.center));
        e.drag_to(&mut s, 0.3, effective.center);
        e.end_drag();
        s.sanitize();
        let after = e
            .placement(&s, 0.3, Selection::BuiltIn(Control::Chat))
            .unwrap();
        assert!(
            (after.size - effective.size).abs() < 0.001,
            "narrow size should survive sanitize: {:.3} vs {:.3}",
            after.size,
            effective.size
        );
    }
}
