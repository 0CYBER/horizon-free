//! Extras keybind (`shaderPackKey`) that turns the active shader pack off or restores the
//! remembered one (`lastShaderPack`).

use super::Game;
use super::shader_packs::{active_pack, dev_pack};
use horizon_client::mod_list::ModList;
use horizon_client::text::Text;

/// What pressing the Extras shader pack toggle key should do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ShaderToggle {
    /// `HORIZON_SHADER_PACK` is set: the developer override wins and the key does nothing.
    DevOverride,
    /// Turn the active pack off and remember it.
    TurnOff { pack: String },
    /// Restore the remembered pack.
    TurnOn { pack: String },
    /// The remembered pack's owning native mod is disabled; do not turn it on.
    ModOff { pack: String },
    /// Nothing active and nothing usable remembered; show a hint (and clear stale memory if
    /// `clear_last` is set).
    Hint { clear_last: bool },
}

/// Pure decision for the Extras shader pack toggle key.
pub(super) fn plan_shader_toggle(
    current_pick: &str,
    last_pick: &str,
    dev_override: bool,
    installed: impl FnOnce(&str) -> bool,
    mod_disabled: impl FnOnce(&str) -> bool,
) -> ShaderToggle {
    if dev_override {
        return ShaderToggle::DevOverride;
    }
    if !current_pick.is_empty() {
        return ShaderToggle::TurnOff {
            pack: current_pick.to_owned(),
        };
    }
    if last_pick.is_empty() {
        return ShaderToggle::Hint { clear_last: false };
    }
    if !installed(last_pick) {
        return ShaderToggle::Hint { clear_last: true };
    }
    if mod_disabled(last_pick) {
        return ShaderToggle::ModOff {
            pack: last_pick.to_owned(),
        };
    }
    ShaderToggle::TurnOn {
        pack: last_pick.to_owned(),
    }
}

fn is_pack_installed(dir: &std::path::Path, key: &str) -> bool {
    horizon_client::shader_pack_list::resolve(dir, key)
        .1
        .exists()
}

fn is_pack_mod_disabled(dir: &std::path::Path, key: &str, mods: &ModList) -> bool {
    if active_pack(key, mods).is_empty() {
        return true;
    }
    let (_, path) = horizon_client::shader_pack_list::resolve(dir, key);
    path.file_name()
        .is_some_and(|f| active_pack(&f.to_string_lossy(), mods).is_empty())
}

fn pack_display_name(dir: &std::path::Path, key: &str) -> String {
    let (_, path) = horizon_client::shader_pack_list::resolve(dir, key);
    if horizon_shader_api::package::is_pack(&path)
        && let Ok(manifest) = horizon_shader_api::Pack::read_manifest(&path)
        && !manifest.name.is_empty()
    {
        return manifest.name;
    }
    key.to_owned()
}

/// Applies the shader pack toggle to `settings`. Returns `(settings_changed, chat_message)`.
pub(super) fn apply_shader_toggle(
    settings: &mut horizon_client::settings::Settings,
    dir: &std::path::Path,
    dev_override: bool,
) -> (bool, Option<Text>) {
    let decision = plan_shader_toggle(
        &settings.horizon.shader_pack,
        &settings.extras.last_shader_pack,
        dev_override,
        |key| is_pack_installed(dir, key),
        |key| is_pack_mod_disabled(dir, key, &settings.mods),
    );
    match decision {
        ShaderToggle::DevOverride => (false, None),
        ShaderToggle::TurnOff { pack } => {
            let name = pack_display_name(dir, &pack);
            settings.set_shader_pick(String::new());
            (
                true,
                Some(Text::tr("horizon.shaders.toggled_off", &[&name])),
            )
        }
        ShaderToggle::TurnOn { pack } => {
            let (resolved, _) = horizon_client::shader_pack_list::resolve(dir, &pack);
            let name = pack_display_name(dir, &resolved);
            settings.set_shader_pick(resolved);
            (true, Some(Text::tr("horizon.shaders.toggled_on", &[&name])))
        }
        ShaderToggle::ModOff { pack } => {
            let name = pack_display_name(dir, &pack);
            (false, Some(Text::tr("horizon.shaders.mod_off", &[&name])))
        }
        ShaderToggle::Hint { clear_last } => {
            if clear_last {
                settings.extras.last_shader_pack.clear();
            }
            (
                clear_last,
                Some(Text::translate("horizon.shaders.none_picked", &[])),
            )
        }
    }
}

impl Game<'_> {
    /// The Extras shader pack toggle key (`shaderPackKey`), from play: turns the picked pack off
    /// or restores the remembered one (`lastShaderPack`).
    pub(super) fn shader_pack_key_press(&mut self, name: &str) -> bool {
        // Without `horizon-extras` there is no Extras page to rebind the key on, so
        // the key does nothing at all (`docs/forking.md`).
        if !cfg!(feature = "horizon-extras") {
            return false;
        }
        if self.screen != super::Screen::Playing
            || self.settings.extras.shader_pack_key != name
            || name == "key.keyboard.unknown"
        {
            return false;
        }
        let dir = Self::shader_packs_dir();
        let (changed, message) =
            apply_shader_toggle(&mut self.settings, &dir, dev_pack().is_some());
        if changed {
            self.settings.save(&Self::options_path());
        }
        if changed && self.renderer.is_some() && self.pack_reload.is_none() {
            self.shader_toggle_pending = true;
            if self
                .shader_reload_overlay
                .as_ref()
                .is_none_or(|o| o.is_finished())
            {
                let spec = self.reload_transition_spec().for_shader_compile();
                self.shader_reload_overlay = Some(
                    horizon_client::level_loading::ReloadOverlay::with_spec(spec),
                );
            }
        }
        if let Some(message) = message {
            self.system_message(message);
        }
        true
    }
}

#[cfg(test)]
mod toggle_tests {
    use super::{ShaderToggle, apply_shader_toggle, plan_shader_toggle};
    use horizon_client::mod_list::{Installed, NativePage};
    use horizon_client::settings::Settings;

    #[test]
    fn plan_covers_off_on_mod_off_hints_and_dev_override() {
        assert_eq!(
            plan_shader_toggle("PackA.zip", "", true, |_| true, |_| false),
            ShaderToggle::DevOverride
        );
        assert_eq!(
            plan_shader_toggle("PackA.zip", "", false, |_| true, |_| false),
            ShaderToggle::TurnOff {
                pack: "PackA.zip".into()
            }
        );
        assert_eq!(
            plan_shader_toggle("", "PackA.zip", false, |_| true, |_| false),
            ShaderToggle::TurnOn {
                pack: "PackA.zip".into()
            }
        );
        assert_eq!(
            plan_shader_toggle("", "native-visuals", false, |_| true, |_| true),
            ShaderToggle::ModOff {
                pack: "native-visuals".into()
            }
        );
        assert_eq!(
            plan_shader_toggle("", "", false, |_| false, |_| false),
            ShaderToggle::Hint { clear_last: false }
        );
        assert_eq!(
            plan_shader_toggle("", "Removed.zip", false, |_| false, |_| false),
            ShaderToggle::Hint { clear_last: true }
        );
    }

    #[test]
    fn toggle_shares_memory_with_menu_and_handles_rapid_double_press() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("PackA/shaders")).unwrap();
        let mut s = Settings::default();
        // Menu selects PackA through the shared setter.
        s.set_shader_pick("PackA".into());

        // First press turns it off and remembers it.
        let (changed, msg) = apply_shader_toggle(&mut s, dir.path(), false);
        assert!(changed);
        assert!(msg.is_some());
        assert!(s.horizon.shader_pack.is_empty());
        assert_eq!(s.extras.last_shader_pack, "PackA");

        // Second press (even immediately) restores PackA.
        let (changed, msg) = apply_shader_toggle(&mut s, dir.path(), false);
        assert!(changed);
        assert!(msg.is_some());
        assert_eq!(s.horizon.shader_pack, "PackA");
        assert_eq!(s.extras.last_shader_pack, "PackA");

        // Dev override makes the key a no-op.
        let (changed, msg) = apply_shader_toggle(&mut s, dir.path(), true);
        assert!(!changed);
        assert!(msg.is_none());
        assert_eq!(s.horizon.shader_pack, "PackA");
    }

    #[test]
    fn removed_pack_clears_memory_and_disabled_mod_pack_stays_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.extras.last_shader_pack = "DeletedPack.zip".into();

        // Missing pack shows hint and clears stale last_shader_pack.
        let (changed, msg) = apply_shader_toggle(&mut s, dir.path(), false);
        assert!(changed);
        assert!(msg.is_some());
        assert!(s.horizon.shader_pack.is_empty());
        assert!(s.extras.last_shader_pack.is_empty());

        // Pack owned by a disabled native mod reports mod_off without activating it.
        let owned = "native-visuals_mod";
        let pack_dir = dir.path().join(owned);
        std::fs::create_dir_all(&pack_dir).unwrap();
        std::fs::write(
            pack_dir.join(horizon_shader_api::MANIFEST),
            "schema = 1\nid = \"visuals\"\nname = \"Visuals\"\nversion = \"1\"\napi = \"0.2\"\n[[post]]\nfile = \"p.wgsl\"\n",
        )
        .unwrap();
        s.mods.installed.push(Installed {
            id: "visuals_mod".into(),
            title: "Visuals Mod".into(),
            description: String::new(),
            problem: None,
            dev: false,
            native: Some(NativePage::default()),
        });
        s.mods.disabled.insert("visuals_mod".into());
        s.extras.last_shader_pack = "horizon:visuals".into();

        let (changed, msg) = apply_shader_toggle(&mut s, dir.path(), false);
        assert!(!changed);
        assert!(msg.is_some());
        assert!(s.horizon.shader_pack.is_empty());
        assert_eq!(s.extras.last_shader_pack, "horizon:visuals");
    }

    /// A playing game with PackA picked, its settings saved into a scratch
    /// player folder (a toggle press saves them).
    fn with_toggle_game(test: impl FnOnce(&mut crate::game::Game<'_>)) {
        use crate::game::{Screen, game_tests::tests::server_game};
        let scratch =
            std::env::temp_dir().join(format!("horizon-shader-toggle-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        if horizon_client::logging::player_dir_override().is_none() {
            horizon_client::logging::set_player_dir(scratch.clone());
        }
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.screen = Screen::Playing;
        game.settings.set_shader_pick("PackA".into());
        test(&mut game);
        // The scratch folder is left: the player folder is set once for the
        // process, and removing it here could take it from a parallel test.
    }

    /// The toggle key is read from the physical press, before vanilla
    /// translation, and only on a press: with inventory rebound to R and the
    /// toggle on inventory's old key E, physical E toggles (a held key's
    /// repeats do not), and physical R opens the inventory instead of
    /// toggling.
    #[test]
    #[ignore = "daily"]
    fn a_physical_press_toggles_once_and_a_translated_press_does_not() {
        use winit::keyboard::KeyCode;
        with_toggle_game(|game| {
            game.settings.keys.set("key.inventory", "key.keyboard.r");
            game.settings.extras.shader_pack_key = "key.keyboard.e".into();

            game.mapped_key_event(KeyCode::KeyE, true, false).unwrap();
            assert!(
                game.settings.horizon.shader_pack.is_empty(),
                "the physical press turns the pack off"
            );
            assert_eq!(game.settings.extras.last_shader_pack, "PackA");
            // A held key's repeats toggle nothing.
            game.mapped_key_event(KeyCode::KeyE, true, true).unwrap();
            assert!(
                game.settings.horizon.shader_pack.is_empty(),
                "a repeat toggled the pack back on"
            );
            game.mapped_key_event(KeyCode::KeyE, false, false).unwrap();

            // Physical R translates to inventory's old E: the inventory
            // opens, and the pack stays off.
            game.mapped_key_event(KeyCode::KeyR, true, false).unwrap();
            assert!(
                matches!(
                    game.screen,
                    crate::game::Screen::Inventory | crate::game::Screen::Creative
                ),
                "the translated press opened the inventory"
            );
            assert!(
                game.settings.horizon.shader_pack.is_empty(),
                "a translated press toggled the pack"
            );
            game.mapped_key_event(KeyCode::KeyR, false, false).unwrap();
        });
    }

    /// Bound to a mouse button, the toggle fires on the captured press
    /// without taking the button's mappings; an uncaptured press only
    /// grabs the pointer, and a release toggles nothing.
    #[test]
    #[ignore = "daily"]
    fn a_mouse_bound_press_toggles_and_keeps_the_buttons_mappings() {
        use winit::event::{DeviceId, ElementState, MouseButton, WindowEvent};
        use winit::event_loop::ControlFlow;
        use winit::keyboard::KeyCode;

        struct Loop;
        impl crate::game::event_loop::EventLoopCtl for Loop {
            fn exit(&self) {}
            fn set_control_flow(&self, _: ControlFlow) {}
        }

        with_toggle_game(|game| {
            game.settings.extras.shader_pack_key = "key.mouse.7".into();
            // The same button drives a vanilla mapping too.
            game.settings.keys.set("key.forward", "key.mouse.7");
            let mouse = |state| WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button: MouseButton::Other(6),
            };

            // Uncaptured, the press only takes the pointer.
            game.handle_window_event_inner(&Loop, mouse(ElementState::Pressed));
            assert_eq!(
                game.settings.horizon.shader_pack, "PackA",
                "an uncaptured press toggled the pack"
            );

            // Captured, the press toggles and its mapping still runs.
            game.captured = true;
            game.handle_window_event_inner(&Loop, mouse(ElementState::Pressed));
            assert!(
                game.settings.horizon.shader_pack.is_empty(),
                "the press turns the pack off"
            );
            assert_eq!(game.settings.extras.last_shader_pack, "PackA");
            assert!(
                game.keys.raw(&KeyCode::KeyW),
                "the button's other mapping still ran"
            );

            game.handle_window_event_inner(&Loop, mouse(ElementState::Released));
            assert!(
                game.settings.horizon.shader_pack.is_empty(),
                "a release toggled the pack"
            );
            assert!(!game.keys.raw(&KeyCode::KeyW));
        });
    }
}
