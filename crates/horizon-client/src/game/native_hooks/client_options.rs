use super::*;

/// Helpers for native mods, kept as stable as the hook points.
// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    /// A snapshot of the current graphics preferences.
    pub(in crate::game) fn graphics_options(&self) -> ClientGraphicsOptions {
        let s = &self.settings;
        ClientGraphicsOptions {
            fov: s.fov,
            render_distance: s.render_distance,
            simulation_distance: s.simulation_distance,
            brightness: s.gamma,
            max_fps: s.max_fps,
            vsync: s.vsync,
            fullscreen: s.fullscreen,
            view_bobbing: s.view_bobbing,
            smooth_lighting: s.smooth_lighting,
            particles: s.particles,
            entity_distance: s.entity_distance,
            biome_blend: s.biome_blend,
        }
    }
    /// A snapshot of the current GUI and accessibility preferences.
    pub(in crate::game) fn gui_options(&self) -> ClientGuiOptions {
        gui_options_snapshot(&self.settings)
    }
    /// The GUI scale in effect (`Window.getGuiScale`): the scale the window
    /// applies from the GUI Scale option and its size, at least 1; none on a
    /// server or when no window exists. `gui_options().gui_scale` is only the
    /// option, where 0 means automatic.
    pub(in crate::game) fn gui_scale(&self) -> Option<u32> {
        // The size the renderer applies, as the drawing code reads it: it keeps its previous
        // configuration when the window reports a size it cannot draw at.
        let framebuffer = self
            .window
            .as_ref()
            .and(self.renderer.as_ref())
            .map(|r| [r.config.width, r.config.height]);
        resolved_gui_scale(
            framebuffer,
            self.settings.gui_scale,
            self.settings.force_unicode,
        )
    }
    /// The window's framebuffer size in physical pixels (`Window.getWidth` / `getHeight`),
    /// independent of GUI scale; none on a server or when no window exists.
    pub(in crate::game) fn window_size(&self) -> Option<[u32; 2]> {
        self.native_physical_window_size()
    }
    /// Camera tilt strength when hurt (`Options.damageTiltStrength`): 0 off to
    /// 1 full vanilla tilt.
    pub(in crate::game) fn damage_tilt_strength(&self) -> f64 {
        damage_tilt_strength_snapshot(&self.settings)
    }
    /// `Options.cloudStatus`: 0 off, 1 fast, 2 fancy.
    pub(in crate::game) fn cloud_status(&self) -> i32 {
        cloud_status_of(&self.settings)
    }
    /// Sets `Options.cloudStatus`; `false`, changing nothing, for no such choice.
    pub(in crate::game) fn set_cloud_status(&mut self, status: i32) -> bool {
        let next = cloud_status_update(&self.settings, status);
        next.is_some_and(|next| self.apply_client_settings("renderClouds", next).is_ok())
    }
    /// `Options.textureFiltering`: 0 none, 1 RGSS, 2 anisotropic.
    pub(in crate::game) fn texture_filtering(&self) -> i32 {
        self.settings.file.int("textureFiltering")
    }
    /// Sets `Options.textureFiltering`; `false`, changing nothing, for no such choice.
    pub(in crate::game) fn set_texture_filtering(&mut self, filtering: i32) -> bool {
        let next = texture_filtering_update(&self.settings, filtering);
        next.is_some_and(|next| self.apply_client_settings("textureFiltering", next).is_ok())
    }
    /// `Options.darkMojangStudiosBackground`: the dark loading screen theme.
    pub(in crate::game) fn dark_mojang_studios_background(&self) -> bool {
        dark_mojang_studios_background_snapshot(&self.settings)
    }
    /// Whether the Toggle Attack option is on (`Options.toggleAttack`).
    pub(in crate::game) fn toggle_attack(&self) -> bool {
        self.settings.toggle_attack
    }
    /// Whether the Toggle Use option is on (`Options.toggleUse`).
    pub(in crate::game) fn toggle_use(&self) -> bool {
        self.settings.toggle_use
    }
    /// A snapshot of the current chat preferences.
    pub(in crate::game) fn chat_options(&self) -> ClientChatOptions {
        let s = &self.settings;
        ClientChatOptions {
            visibility: s.chat_visibility,
            colors: s.chat_colors,
            links: s.chat_links,
            opacity: s.chat_opacity,
            scale: s.chat_scale,
            width: s.chat_width,
            height_focused: s.chat_height_focused,
            height_unfocused: s.chat_height_unfocused,
            line_spacing: s.chat_line_spacing,
            delay: s.chat_delay,
        }
    }
    /// A snapshot of the current audio preferences.
    pub(in crate::game) fn audio_options(&self) -> ClientAudioOptions {
        ClientAudioOptions {
            master_volume: self.settings.master_volume,
        }
    }
    /// The player's resource packs: the selected ones from the lowest priority up, then the
    /// others by id, as `PackSelectionModel` splits them.
    pub(in crate::game) fn resource_packs(&mut self) -> Vec<ResourcePackInfo> {
        let infos = self.resource_pack_infos();
        // The server's packs lie over the player's own in the order they loaded (`startup_root`).
        let server = self.server_packs.active.iter().map(|pack| &pack.id);
        let selected: Vec<_> =
            (self.settings.resource_packs.iter().chain(server).cloned()).collect();
        resource_packs_snapshot(&infos, &selected)
    }
    /// Whether fullbright is on as the player sees it: the extra's own switch
    /// (`extras.fullbright`), unless this window's server holds it off (`fullbright_held`, a
    /// connection to another's server; #3823, #14335).
    pub(in crate::game) fn fullbright(&self) -> bool {
        self.settings.extras.fullbright && !self.settings.fullbright_held
    }
    /// Turns fullbright on or off and saves it, as the Video settings' switch does; `false`,
    /// changing nothing, where the server holds it off.
    pub(in crate::game) fn set_fullbright(&mut self, on: bool) -> bool {
        if self.settings.fullbright_held {
            return false;
        }
        self.settings.extras.fullbright = on;
        self.settings.save(&Self::options_path());
        true
    }
    /// Whether a shader pack is active in the current world (`IrisApi.isShaderPackInUse()`).
    pub(in crate::game) fn shader_pack_active(&self) -> bool {
        self.title.is_none()
            && self
                .renderer
                .as_ref()
                .is_some_and(|r| r.shader_pack_kind().is_some())
    }
    /// Applies one validated vanilla option change, as the Options screen would:
    /// only this option changes, and the normal live side effects and save run.
    pub(in crate::game) fn set_client_option(
        &mut self,
        option: ClientOption,
        value: ClientOptionValue,
    ) -> std::result::Result<(), ClientOptionError> {
        let (key, next) = client_option_update(&self.settings, option, value)?;
        self.apply_client_settings(key, next)
            .map_err(|reason| ClientOptionError::Refused(option, reason.to_string()))
    }
}

/// The live Clouds choice: the Options screen changes `clouds`, not the parsed file.
fn cloud_status_of(settings: &horizon_client::settings::Settings) -> i32 {
    match settings.clouds.as_str() {
        "false" => 0,
        "fast" => 1,
        _ => 2,
    }
}

/// The settings with just the Clouds option changed (and the preset, as the Options screen
/// marks it custom), none for no such choice.
fn cloud_status_update(
    settings: &horizon_client::settings::Settings,
    status: i32,
) -> Option<horizon_client::settings::Settings> {
    // options.txt names the cloud choices.
    let name = match status {
        0 => "false",
        1 => "fast",
        2 => "true",
        _ => return None,
    };
    let mut next = settings.with_option("renderClouds", name).ok()?;
    if cloud_status_of(&next) != cloud_status_of(settings) {
        next.graphics_preset = "custom".into();
    }
    Some(next)
}

/// As [`cloud_status_update`], for the Texture Filtering option.
fn texture_filtering_update(
    settings: &horizon_client::settings::Settings,
    filtering: i32,
) -> Option<horizon_client::settings::Settings> {
    let text = (0..3).contains(&filtering).then(|| filtering.to_string())?;
    let mut next = settings.with_option("textureFiltering", &text).ok()?;
    if next.file.int("textureFiltering") != settings.file.int("textureFiltering") {
        next.graphics_preset = "custom".into();
    }
    Some(next)
}

/// `infos` in the order [`Game::resource_packs`] gives them, for the `selected` ids: those of
/// options.txt, then the server's packs.
fn resource_packs_snapshot(
    infos: &[horizon_client::pack_screen::PackInfo],
    selected: &[String],
) -> Vec<ResourcePackInfo> {
    use crate::game::api_values::TryIntoApi;
    let model = horizon_client::packs::SelectionModel::new(
        infos.iter().map(|info| info.selectable()).collect(),
        selected,
    );
    // The model lists the selected packs as the screen does, highest priority first.
    let on = model.selected.iter().rev().map(|pack| (pack, true));
    on.chain(model.unselected.iter().map(|pack| (pack, false)))
        .filter_map(|(pack, enabled)| {
            let info = infos.iter().find(|info| info.id == pack.id)?;
            // A text too deep for the API still leaves the pack in the list, under its id.
            let text = |text: &horizon_client::text::Text| text.try_into_api().ok();
            let title = text(&info.title).unwrap_or_else(|| mod_api::Text::literal(&*info.id));
            let description = text(&info.description).unwrap_or_else(|| mod_api::Text::literal(""));
            let mut listed = ResourcePackInfo::new(&*info.id, title, description);
            listed.enabled = enabled;
            listed.required = pack.required;
            listed.compatible = pack.compatible;
            listed.hidden = info.hidden;
            Some(listed)
        })
        .collect()
}

/// The value shape a client option accepts.
#[derive(Clone, Copy)]
enum OptionKind {
    Bool,
    Int,
    Float,
    Text,
}

impl OptionKind {
    fn name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::Text => "text",
        }
    }
}

fn option_value_name(value: &ClientOptionValue) -> &'static str {
    match value {
        ClientOptionValue::Bool(_) => "bool",
        ClientOptionValue::Int(_) => "int",
        ClientOptionValue::Float(_) => "float",
        ClientOptionValue::Text(_) => "text",
    }
}

/// The `options.txt` key and value shape for one client option.
fn client_option_key(option: ClientOption) -> (&'static str, OptionKind) {
    use ClientOption::*;
    match option {
        Sensitivity => ("mouseSensitivity", OptionKind::Float),
        InvertX => ("invertXMouse", OptionKind::Bool),
        InvertY => ("invertYMouse", OptionKind::Bool),
        MouseWheelSensitivity => ("mouseWheelSensitivity", OptionKind::Float),
        DiscreteScroll => ("discrete_mouse_scroll", OptionKind::Bool),
        ToggleCrouch => ("toggleCrouch", OptionKind::Bool),
        ToggleSprint => ("toggleSprint", OptionKind::Bool),
        AutoJump => ("autoJump", OptionKind::Bool),
        Fov => ("fov", OptionKind::Float),
        RenderDistance => ("renderDistance", OptionKind::Int),
        SimulationDistance => ("simulationDistance", OptionKind::Int),
        Brightness => ("gamma", OptionKind::Float),
        MaxFps => ("maxFps", OptionKind::Int),
        Vsync => ("enableVsync", OptionKind::Bool),
        Fullscreen => ("fullscreen", OptionKind::Bool),
        ViewBobbing => ("bobView", OptionKind::Bool),
        SmoothLighting => ("ao", OptionKind::Bool),
        Particles => ("particles", OptionKind::Int),
        EntityDistance => ("entityDistanceScaling", OptionKind::Float),
        BiomeBlend => ("biomeBlendRadius", OptionKind::Int),
        GuiScale => ("guiScale", OptionKind::Int),
        AttackIndicator => ("attackIndicator", OptionKind::Int),
        MainHand => ("mainHand", OptionKind::Text),
        ReducedDebugInfo => ("reducedDebugInfo", OptionKind::Bool),
        AdvancedItemTooltips => ("advancedItemTooltips", OptionKind::Bool),
        HighContrast => ("highContrast", OptionKind::Bool),
        ShowSubtitles => ("showSubtitles", OptionKind::Bool),
        NotificationDisplayTime => ("notificationDisplayTime", OptionKind::Float),
        TextBackgroundOpacity => ("textBackgroundOpacity", OptionKind::Float),
        BackgroundForChatOnly => ("backgroundForChatOnly", OptionKind::Bool),
        MenuBlur => ("menuBackgroundBlurriness", OptionKind::Int),
        ChatVisibility => ("chatVisibility", OptionKind::Int),
        ChatColors => ("chatColors", OptionKind::Bool),
        ChatLinks => ("chatLinks", OptionKind::Bool),
        ChatOpacity => ("chatOpacity", OptionKind::Float),
        ChatScale => ("chatScale", OptionKind::Float),
        ChatWidth => ("chatWidth", OptionKind::Float),
        ChatHeightFocused => ("chatHeightFocused", OptionKind::Float),
        ChatHeightUnfocused => ("chatHeightUnfocused", OptionKind::Float),
        ChatLineSpacing => ("chatLineSpacing", OptionKind::Float),
        ChatDelay => ("chatDelay", OptionKind::Float),
        MasterVolume => ("soundCategory_master", OptionKind::Float),
    }
}

/// Checks one typed client option value and returns the settings with just that
/// option changed; the caller applies the live side effects.
fn client_option_update(
    settings: &horizon_client::settings::Settings,
    option: ClientOption,
    value: ClientOptionValue,
) -> std::result::Result<(&'static str, horizon_client::settings::Settings), ClientOptionError> {
    let (key, kind) = client_option_key(option);
    let text = match (kind, value) {
        (OptionKind::Bool, ClientOptionValue::Bool(value)) => value.to_string(),
        (OptionKind::Int, ClientOptionValue::Int(value)) => value.to_string(),
        (OptionKind::Float, ClientOptionValue::Float(value)) => {
            if !value.is_finite() {
                return Err(ClientOptionError::Refused(
                    option,
                    "expects a finite float".into(),
                ));
            }
            value.to_string()
        }
        (OptionKind::Text, ClientOptionValue::Text(value)) => value,
        (_, value) => {
            return Err(ClientOptionError::Refused(
                option,
                format!("expects {}, got {}", kind.name(), option_value_name(&value)),
            ));
        }
    };
    settings
        .with_option(key, &text)
        .map(|next| (key, next))
        .map_err(|reason| ClientOptionError::Refused(option, reason))
}

/// Convert live client settings into the API-owned GUI snapshot.
fn gui_options_snapshot(s: &horizon_client::settings::Settings) -> ClientGuiOptions {
    ClientGuiOptions {
        gui_scale: s.gui_scale,
        attack_indicator: s.attack_indicator,
        main_hand_left: s.main_hand_left,
        reduced_debug_info: s.reduced_debug_info,
        advanced_item_tooltips: s.file.bool("advancedItemTooltips"),
        high_contrast: s.high_contrast,
        show_subtitles: s.show_subtitles,
        notification_display_time: s.notification_display_time,
        text_background_opacity: s.text_background_opacity,
        background_for_chat_only: s.file.bool("backgroundForChatOnly"),
        menu_blur: s.menu_blur,
    }
}

/// The current `damageTiltStrength` option (0 off to 1 full vanilla tilt).
fn damage_tilt_strength_snapshot(s: &horizon_client::settings::Settings) -> f64 {
    s.file.double("damageTiltStrength")
}

/// The current `darkMojangStudiosBackground` option.
fn dark_mojang_studios_background_snapshot(s: &horizon_client::settings::Settings) -> bool {
    s.file.bool("darkMojangStudiosBackground")
}

/// `Window.getGuiScale` for a framebuffer (`None` without a window): the
/// window's own `GuiSize` resolution, the same one it draws with.
fn resolved_gui_scale(framebuffer: Option<[u32; 2]>, gui_scale: u32, unicode: bool) -> Option<u32> {
    framebuffer.map(|size| horizon_client::window::GuiSize::new(size, gui_scale, unicode).scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Selected packs come first, bottom first as in options.txt; one that is always on is in
    /// them without being named there, and the rest follow by id.
    #[test]
    fn resource_packs_list_the_selection_in_order_then_the_rest() {
        use horizon_client::{pack_screen::*, packs::Position, text::Style, text::Text};
        let pack = |id: &str, compat, required| PackInfo {
            id: id.into(),
            title: Text::literal(format!("Title of {id}")),
            description: Text::literal(""),
            description_style: Style::default(),
            source: Source::BuiltIn,
            compat,
            icon: None,
            required,
            position: Position::Bottom,
            fixed: required,
            hidden: id == "mod/demo:hidden",
        };
        let infos = [
            pack("mod/demo:hidden", Compat::Compatible, false),
            pack("file/B", Compat::Compatible, false),
            pack("file/Old", Compat::TooOld, false),
            pack("file/A", Compat::Compatible, false),
            pack("vanilla", Compat::Compatible, true),
        ];
        let selected = ["file/B", "file/A", "file/gone"].map(String::from);
        let listed = resource_packs_snapshot(&infos, &selected);
        let on: Vec<_> = listed.iter().map(|p| (&*p.id, p.enabled)).collect();
        assert_eq!(
            on,
            [
                ("vanilla", true),
                ("file/B", true),
                ("file/A", true),
                ("file/Old", false),
                ("mod/demo:hidden", false),
            ]
        );
        // Two packs of a server, the later one loaded over the first.
        let server = |id| PackInfo {
            position: Position::Top,
            ..pack(id, Compat::Compatible, true)
        };
        let infos_online = [server("server/2"), server("server/1"), infos[1].clone()];
        let selected = ["file/B", "server/2", "server/1"].map(String::from);
        let online = resource_packs_snapshot(&infos_online, &selected);
        let order: Vec<_> = online.iter().map(|p| &*p.id).collect();
        assert_eq!(order, ["file/B", "server/2", "server/1"]);
        assert_eq!(listed[1].title.plain(), "Title of file/B");
        let flags = |f: fn(&ResourcePackInfo) -> bool| -> Vec<&str> {
            listed.iter().filter(|p| f(p)).map(|p| &*p.id).collect()
        };
        assert_eq!(flags(|p| p.required), ["vanilla"]);
        assert_eq!(flags(|p| !p.compatible), ["file/Old"]);
        assert_eq!(flags(|p| p.hidden), ["mod/demo:hidden"]);
    }

    #[test]
    fn gui_snapshot_tracks_advanced_tooltip_toggle() {
        let mut settings = horizon_client::settings::Settings::default();
        for enabled in [false, true, false] {
            settings.file.set(
                "advancedItemTooltips",
                horizon_client::options_file::V::Bool(enabled),
            );
            assert_eq!(
                gui_options_snapshot(&settings).advanced_item_tooltips,
                enabled
            );
        }
    }

    /// The literal `Window.calculateScale` outcomes the issue asks for: the
    /// option is a maximum, and the 320x240 floor wins over it.
    #[test]
    fn gui_scale_resolves_the_option_and_the_window() {
        assert_eq!(resolved_gui_scale(Some([1280, 720]), 0, false), Some(3));
        assert_eq!(resolved_gui_scale(Some([1920, 1080]), 0, false), Some(4));
        assert_eq!(resolved_gui_scale(Some([1920, 1080]), 2, false), Some(2));
        assert_eq!(resolved_gui_scale(Some([1280, 720]), 5, false), Some(3));
        assert_eq!(resolved_gui_scale(Some([320, 240]), 0, false), Some(1));
        // The Unicode font raises an odd resolved scale by one.
        assert_eq!(resolved_gui_scale(Some([1920, 1080]), 3, true), Some(4));
    }

    /// A window the renderer did not resize (an undrawable size keeps its previous
    /// configuration) resolves from the renderer's 1280x720, not the window's own
    /// 1920x1080, which alone would give 4.
    #[test]
    fn gui_scale_follows_the_size_the_renderer_applies() {
        assert_eq!(resolved_gui_scale(Some([1280, 720]), 0, false), Some(3));
        assert_eq!(resolved_gui_scale(Some([1920, 1080]), 0, false), Some(4));
    }

    #[test]
    fn damage_tilt_strength_follows_the_option() {
        let mut settings = horizon_client::settings::Settings::default();
        assert_eq!(damage_tilt_strength_snapshot(&settings), 1.0);
        for strength in [0.0, 0.35, 1.0] {
            settings.file.set(
                "damageTiltStrength",
                horizon_client::options_file::V::Double(strength),
            );
            assert_eq!(damage_tilt_strength_snapshot(&settings), strength);
        }
    }

    #[test]
    fn dark_mojang_studios_background_follows_the_option() {
        let mut settings = horizon_client::settings::Settings::default();
        assert!(!dark_mojang_studios_background_snapshot(&settings));
        for enabled in [true, false, true] {
            settings.file.set(
                "darkMojangStudiosBackground",
                horizon_client::options_file::V::Bool(enabled),
            );
            assert_eq!(dark_mojang_studios_background_snapshot(&settings), enabled);
        }
    }

    #[test]
    fn gui_snapshot_resolves_the_text_background_as_vanilla_does() {
        let mut settings = horizon_client::settings::Settings {
            text_background_opacity: 0.65,
            ..Default::default()
        };
        for chat_only in [true, false] {
            settings.file.set(
                "backgroundForChatOnly",
                horizon_client::options_file::V::Bool(chat_only),
            );
            let snap = gui_options_snapshot(&settings);
            assert_eq!(snap.background_for_chat_only, chat_only);
            for default in [0.0, 0.25, 0.4, 0.8, 1.0] {
                let expected_opacity = if chat_only {
                    default
                } else {
                    settings.text_background_opacity
                };
                assert_eq!(snap.background_opacity(default), expected_opacity);
                assert_eq!(
                    snap.background_color(default),
                    settings.text_background(default)
                );
            }
        }
    }

    #[test]
    fn gui_scale_needs_a_window() {
        assert_eq!(resolved_gui_scale(None, 0, false), None);
        assert_eq!(resolved_gui_scale(None, 4, true), None);
    }

    #[test]
    fn clouds_and_texture_filtering_take_their_three_choices() {
        let settings = horizon_client::settings::Settings::default();
        for choice in 0..3 {
            let next = cloud_status_update(&settings, choice).unwrap();
            assert_eq!(cloud_status_of(&next), choice);
            let next = texture_filtering_update(&settings, choice).unwrap();
            assert_eq!(next.file.int("textureFiltering"), choice);
        }
        for choice in [-1, 3] {
            assert!(cloud_status_update(&settings, choice).is_none());
            assert!(texture_filtering_update(&settings, choice).is_none());
        }
    }

    #[test]
    fn a_changed_choice_reads_back_and_makes_the_preset_custom() {
        // As the Options screen leaves it: the live field changed, the parsed file not.
        let settings = horizon_client::settings::Settings {
            graphics_preset: "fancy".into(),
            clouds: "false".into(),
            ..Default::default()
        };
        assert_eq!(cloud_status_of(&settings), 0);
        let same = cloud_status_update(&settings, 0).unwrap();
        assert_eq!(same.graphics_preset, "fancy");
        let next = cloud_status_update(&settings, 2).unwrap();
        assert_eq!(cloud_status_of(&next), 2);
        assert_eq!(next.graphics_preset, "custom");
        let filtering = settings.file.int("textureFiltering");
        let same = texture_filtering_update(&settings, filtering).unwrap();
        assert_eq!(same.graphics_preset, "fancy");
        let next = texture_filtering_update(&settings, (filtering + 1) % 3).unwrap();
        assert_eq!(next.graphics_preset, "custom");
    }

    fn every_option() -> Vec<(ClientOption, ClientOptionValue)> {
        use ClientOption::*;
        use ClientOptionValue::*;
        vec![
            (Sensitivity, Float(0.5)),
            (InvertX, Bool(true)),
            (InvertY, Bool(true)),
            (MouseWheelSensitivity, Float(1.0)),
            (DiscreteScroll, Bool(true)),
            (ToggleCrouch, Bool(true)),
            (ToggleSprint, Bool(true)),
            (AutoJump, Bool(true)),
            (Fov, Float(90.0)),
            (RenderDistance, Int(12)),
            (SimulationDistance, Int(12)),
            (Brightness, Float(0.5)),
            (MaxFps, Int(120)),
            (Vsync, Bool(true)),
            (Fullscreen, Bool(false)),
            (ViewBobbing, Bool(true)),
            (SmoothLighting, Bool(true)),
            (Particles, Int(1)),
            (EntityDistance, Float(1.0)),
            (BiomeBlend, Int(2)),
            (GuiScale, Int(2)),
            (AttackIndicator, Int(1)),
            (MainHand, Text("left".into())),
            (ReducedDebugInfo, Bool(true)),
            (AdvancedItemTooltips, Bool(true)),
            (HighContrast, Bool(true)),
            (ShowSubtitles, Bool(true)),
            (NotificationDisplayTime, Float(1.0)),
            (TextBackgroundOpacity, Float(0.5)),
            (BackgroundForChatOnly, Bool(false)),
            (MenuBlur, Int(5)),
            (ChatVisibility, Int(1)),
            (ChatColors, Bool(true)),
            (ChatLinks, Bool(true)),
            (ChatOpacity, Float(1.0)),
            (ChatScale, Float(1.0)),
            (ChatWidth, Float(1.0)),
            (ChatHeightFocused, Float(1.0)),
            (ChatHeightUnfocused, Float(0.4375)),
            (ChatLineSpacing, Float(0.0)),
            (ChatDelay, Float(0.5)),
            (MasterVolume, Float(1.0)),
        ]
    }

    #[test]
    fn every_client_option_maps_to_a_distinct_vanilla_option() {
        let mut keys = std::collections::HashSet::new();
        for (option, _) in every_option() {
            let (key, _) = client_option_key(option);
            assert!(
                keys.insert(key),
                "{option:?} and another option share {key}"
            );
        }
    }

    #[test]
    fn every_client_option_accepts_its_own_value() {
        let settings = horizon_client::settings::Settings::default();
        for (option, value) in every_option() {
            assert!(
                client_option_update(&settings, option, value).is_ok(),
                "{option:?} refused its declared value"
            );
        }
    }

    #[test]
    fn valid_values_still_snap_to_their_step() {
        let settings = horizon_client::settings::Settings::default();
        let (_, max_fps) =
            client_option_update(&settings, ClientOption::MaxFps, ClientOptionValue::Int(125))
                .unwrap();
        assert_eq!(max_fps.max_fps, 120);
        let (_, entity_distance) = client_option_update(
            &settings,
            ClientOption::EntityDistance,
            ClientOptionValue::Float(0.6),
        )
        .unwrap();
        assert_eq!(entity_distance.entity_distance, 0.5);
    }

    #[test]
    fn one_option_leaves_the_others_alone() {
        let before = horizon_client::settings::Settings::default();
        let (_, after) =
            client_option_update(&before, ClientOption::Fov, ClientOptionValue::Float(90.0))
                .unwrap();
        assert_eq!(after.fov, 90.0);
        assert_eq!(after.render_distance, before.render_distance);
        assert_eq!(after.chat_scale, before.chat_scale);
    }

    #[test]
    fn refuses_wrong_types_and_out_of_range_values() {
        let settings = horizon_client::settings::Settings::default();
        assert!(matches!(
            client_option_update(&settings, ClientOption::Fov, ClientOptionValue::Bool(true)),
            Err(ClientOptionError::Refused(ClientOption::Fov, reason))
                if reason.contains("expects float, got bool")
        ));
        for (option, value) in [
            (ClientOption::Fov, ClientOptionValue::Float(f64::NAN)),
            (ClientOption::Fov, ClientOptionValue::Float(200.0)),
            (ClientOption::RenderDistance, ClientOptionValue::Int(1)),
            (ClientOption::Particles, ClientOptionValue::Int(3)),
            (
                ClientOption::MainHand,
                ClientOptionValue::Text("middle".into()),
            ),
            (ClientOption::MaxFps, ClientOptionValue::Int(261)),
            (ClientOption::EntityDistance, ClientOptionValue::Float(5.1)),
            (
                ClientOption::NotificationDisplayTime,
                ClientOptionValue::Float(10.5),
            ),
            (ClientOption::ChatDelay, ClientOptionValue::Float(6.5)),
            (
                ClientOption::MouseWheelSensitivity,
                ClientOptionValue::Float(10.5),
            ),
            (ClientOption::GuiScale, ClientOptionValue::Int(-1)),
        ] {
            assert!(
                matches!(
                    client_option_update(&settings, option, value),
                    Err(ClientOptionError::Refused(refused, _)) if refused == option
                ),
                "{option:?} accepted an invalid value"
            );
        }
        assert!(matches!(
            client_option_update(&settings, ClientOption::Fov, ClientOptionValue::Float(f64::NAN)),
            Err(ClientOptionError::Refused(ClientOption::Fov, reason))
                if reason.contains("finite")
        ));
    }

    /// A mod writing HighContrast through the API runs the same pack sync and
    /// resource reload as the Accessibility switch.
    #[test]
    #[ignore = "daily"]
    fn set_client_option_syncs_the_high_contrast_pack() {
        use crate::game::game_tests::tests::server_game;
        let scratch =
            std::env::temp_dir().join(format!("horizon-client-option-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        if horizon_client::logging::player_dir_override().is_none() {
            horizon_client::logging::set_player_dir(scratch);
        }
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.settings.high_contrast = false;
        game.settings.set_resource_packs(Vec::new());
        game.settings.file.set(
            "incompatibleResourcePacks",
            horizon_client::options_file::V::List(vec!["high_contrast".into()]),
        );
        game.ui.options.pack_selection = vec!["stale".into()];

        game.set_client_option(ClientOption::HighContrast, ClientOptionValue::Bool(true))
            .unwrap();
        assert!(game.settings.high_contrast);
        assert_eq!(game.settings.resource_packs, ["high_contrast"]);
        assert_eq!(game.ui.options.pack_selection, ["high_contrast"]);
        assert!(
            !game
                .settings
                .file
                .list("incompatibleResourcePacks")
                .contains(&"high_contrast".into())
        );
        assert!(
            game.pack_reload_busy(),
            "the pack change starts a resource reload"
        );

        game.set_client_option(ClientOption::HighContrast, ClientOptionValue::Bool(false))
            .unwrap();
        assert!(!game.settings.high_contrast);
        assert!(game.settings.resource_packs.is_empty());
        assert!(game.ui.options.pack_selection.is_empty());
    }
}
